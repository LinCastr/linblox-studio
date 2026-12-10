use crate::ai::generate_blueprint_from_prompt;
use crate::config::AiSettings;
use crate::prefabs::{build_prefab_blueprint, PrefabKind};
use crate::rbxlx::{rebuild_project_from_disk, GameBlueprint, ScriptSpec};
use crate::watcher::watch_project_luau_dir;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, Notify};
use tokio::task::JoinHandle;

const MAX_STUDIO_LOGS: usize = 500;
const STUDIO_POLL_TIMEOUT_SECS: u64 = 12;
const STUDIO_CONNECTED_WINDOW_MS: u64 = 25_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCommand {
    pub id: u64,
    pub action: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioRpcResult {
    pub id: u64,
    pub ok: bool,
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioLogEntry {
    pub level: String,
    pub message: String,
    #[serde(default)]
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone)]
pub struct BridgeState {
    pub ai_settings: Arc<RwLock<AiSettings>>,
    pub active_project_dir: Arc<RwLock<Option<PathBuf>>>,
    pub sync_revision: Arc<AtomicU64>,
    pub latest_blueprint: Arc<RwLock<Option<GameBlueprint>>>,
    pending_commands: Arc<Mutex<VecDeque<StudioCommand>>>,
    command_notify: Arc<Notify>,
    inflight_responses: Arc<Mutex<HashMap<u64, oneshot::Sender<StudioRpcResult>>>>,
    next_cmd_id: Arc<AtomicU64>,
    studio_logs: Arc<Mutex<VecDeque<StudioLogEntry>>>,
    last_studio_heartbeat_ms: Arc<AtomicU64>,
}

impl BridgeState {
    pub fn new(settings: AiSettings, active_project: Option<PathBuf>) -> Self {
        Self {
            ai_settings: Arc::new(RwLock::new(settings)),
            active_project_dir: Arc::new(RwLock::new(active_project)),
            sync_revision: Arc::new(AtomicU64::new(0)),
            latest_blueprint: Arc::new(RwLock::new(None)),
            pending_commands: Arc::new(Mutex::new(VecDeque::new())),
            command_notify: Arc::new(Notify::new()),
            inflight_responses: Arc::new(Mutex::new(HashMap::new())),
            next_cmd_id: Arc::new(AtomicU64::new(1)),
            studio_logs: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STUDIO_LOGS))),
            last_studio_heartbeat_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn touch_studio_heartbeat(&self) {
        self.last_studio_heartbeat_ms
            .store(now_unix_ms(), Ordering::SeqCst);
    }

    pub fn studio_connection_status(&self) -> (bool, Option<u64>) {
        let last = self.last_studio_heartbeat_ms.load(Ordering::SeqCst);
        if last == 0 {
            return (false, None);
        }
        let age = now_unix_ms().saturating_sub(last);
        (age <= STUDIO_CONNECTED_WINDOW_MS, Some(age))
    }

    pub fn push_studio_logs(&self, entries: Vec<StudioLogEntry>) {
        let now = now_unix_ms();
        let mut guard = self.studio_logs.lock().unwrap();
        for mut e in entries {
            if e.timestamp_ms == 0 {
                e.timestamp_ms = now;
            }
            if guard.len() >= MAX_STUDIO_LOGS {
                guard.pop_front();
            }
            guard.push_back(e);
        }
    }

    pub fn recent_studio_logs(&self, limit: usize, level_filter: Option<&str>) -> Vec<StudioLogEntry> {
        let guard = self.studio_logs.lock().unwrap();
        let filtered: Vec<StudioLogEntry> = guard
            .iter()
            .filter(|e| match level_filter {
                Some(f) if !f.is_empty() && f != "all" => e.level.eq_ignore_ascii_case(f),
                _ => true,
            })
            .cloned()
            .collect();
        let start = filtered.len().saturating_sub(limit);
        filtered[start..].to_vec()
    }

    pub fn clear_studio_logs(&self) -> usize {
        let mut guard = self.studio_logs.lock().unwrap();
        let n = guard.len();
        guard.clear();
        n
    }

    /// Dispatches an RPC command to the connected Roblox Studio plugin and awaits its response.
    pub async fn execute_studio_rpc(
        &self,
        action: String,
        params: Value,
        timeout: Duration,
    ) -> Result<StudioRpcResult> {
        let id = self.next_cmd_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();

        {
            let mut inflight = self.inflight_responses.lock().unwrap();
            inflight.insert(id, tx);
        }
        {
            let mut queue = self.pending_commands.lock().unwrap();
            queue.push_back(StudioCommand { id, action, params });
        }
        self.command_notify.notify_one();

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => Ok(res),
            Ok(Err(_)) => Err(anyhow!("Studio RPC channel closed unexpectedly")),
            Err(_) => {
                self.inflight_responses.lock().unwrap().remove(&id);
                self.pending_commands.lock().unwrap().retain(|c| c.id != id);
                let (connected, _) = self.studio_connection_status();
                if connected {
                    Err(anyhow!(
                        "Timed out waiting for Roblox Studio plugin response ({}s)",
                        timeout.as_secs()
                    ))
                } else {
                    Err(anyhow!(
                        "Roblox Studio plugin is not connected. Open a place in Roblox Studio with HttpService enabled (LinbloxAI.rbxmx auto-connects on port {}).",
                        self.ai_settings.read().unwrap().bridge_port
                    ))
                }
            }
        }
    }

    /// Pops the next queued command for the Studio plugin, long-polling up to `max_wait`.
    pub async fn poll_next_command(&self, max_wait: Duration) -> Option<StudioCommand> {
        self.touch_studio_heartbeat();
        if let Some(cmd) = self.pending_commands.lock().unwrap().pop_front() {
            return Some(cmd);
        }
        let notified = self.command_notify.notified();
        let _ = tokio::time::timeout(max_wait, notified).await;
        self.touch_studio_heartbeat();
        self.pending_commands.lock().unwrap().pop_front()
    }

    pub fn complete_rpc(&self, result: StudioRpcResult) -> bool {
        self.touch_studio_heartbeat();
        let sender = self.inflight_responses.lock().unwrap().remove(&result.id);
        if let Some(tx) = sender {
            let _ = tx.send(result);
            true
        } else {
            false
        }
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Deserialize)]
struct PromptRequest {
    prompt: String,
    #[serde(default)]
    additive: bool,
}

#[derive(Debug, Deserialize)]
struct PrefabRequest {
    kind: String,
}

#[derive(Debug, Deserialize)]
struct ExportScriptsRequest {
    #[serde(default)]
    server_scripts: Vec<ScriptSpec>,
    #[serde(default)]
    client_scripts: Vec<ScriptSpec>,
    #[serde(default)]
    shared_modules: Vec<ScriptSpec>,
}

#[derive(Debug, Deserialize)]
struct RpcRequest {
    action: String,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct LogsIngestRequest {
    #[serde(default)]
    entries: Vec<StudioLogEntry>,
}

#[derive(Debug, Deserialize)]
struct ActiveProjectRequest {
    project_dir: Option<String>,
}

/// Runs the local HTTP AI, Live-Sync & Bidirectional Studio RPC Bridge (`http://127.0.0.1:<port>`).
/// Returns `Ok(true)` if bound and served, or `Ok(false)` if another bridge instance is already bound.
pub async fn run_bridge_server(port: u16, state: BridgeState) -> Result<()> {
    let addr = format!("127.0.0.1:{port}");
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("Bridge port {addr} already bound ({e}); reusing existing instance.");
            return Ok(());
        }
    };
    tracing::info!("Linblox AI & MCP Studio Bridge listening on http://{addr}");

    // Spawn supervisor that attaches kernel `inotify` watcher whenever `active_project_dir` is set.
    tokio::spawn(supervise_inotify_watcher(state.clone()));

    loop {
        let Ok((stream, _peer)) = listener.accept().await else {
            continue;
        };
        let st = state.clone();
        tokio::spawn(async move {
            let _ = handle_connection(stream, st).await;
        });
    }
}

/// Attempts to notify an already-running bridge instance on `port` to switch its active watched project.
pub async fn set_remote_active_project(port: u16, project_dir: &PathBuf) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let url = format!("http://127.0.0.1:{port}/active-project");
    let resp = client
        .post(&url)
        .json(&json!({ "project_dir": project_dir.to_string_lossy() }))
        .send()
        .await?;
    if !resp.status().is_success() {
        return Err(anyhow!(
            "Existing bridge rejected /active-project with HTTP {}",
            resp.status()
        ));
    }
    Ok(())
}

async fn supervise_inotify_watcher(state: BridgeState) {
    let mut watched_dir: Option<PathBuf> = None;
    let mut watch_task: Option<JoinHandle<()>> = None;

    loop {
        let enabled = state.ai_settings.read().unwrap().watch_live_sync;
        let desired = if enabled {
            state.active_project_dir.read().unwrap().clone()
        } else {
            None
        };

        if desired != watched_dir {
            if let Some(handle) = watch_task.take() {
                handle.abort();
            }
            watched_dir = desired.clone();

            if let Some(dir) = desired {
                let rev = state.sync_revision.clone();
                let latest = state.latest_blueprint.clone();
                watch_task = Some(tokio::spawn(async move {
                    let _ = watch_project_luau_dir(dir, rev, latest).await;
                }));
            }
        }

        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn handle_connection(mut stream: TcpStream, state: BridgeState) -> Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0usize;
    let header_end;

    loop {
        let n = stream.read(&mut buf[total..]).await?;
        if n == 0 {
            return Ok(());
        }
        total += n;
        if let Some(pos) = find_subslice(&buf[..total], b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if total >= buf.len() {
            buf.resize(buf.len() * 2, 0);
        }
    }

    let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let first_line = header_str.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = raw_target.split_once('?').unwrap_or((raw_target, ""));

    let content_length = header_str
        .lines()
        .find_map(|line| {
            let lower = line.to_ascii_lowercase();
            lower
                .strip_prefix("content-length:")
                .and_then(|v| v.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);

    let expected_total = header_end + content_length;
    if buf.len() < expected_total {
        buf.resize(expected_total, 0);
    }
    while total < expected_total {
        let n = stream.read(&mut buf[total..expected_total]).await?;
        if n == 0 {
            break;
        }
        total += n;
    }

    let body = &buf[header_end..total.min(expected_total)];

    match (method, path) {
        ("GET", "/health") => {
            let settings = state.ai_settings.read().unwrap().clone();
            let proj = state
                .active_project_dir
                .read()
                .unwrap()
                .as_ref()
                .map(|p| p.to_string_lossy().to_string());
            let (studio_connected, last_seen_ms) = state.studio_connection_status();
            let payload = json!({
                "ok": true,
                "provider": settings.provider,
                "model": settings.model,
                "watch_live_sync": settings.watch_live_sync,
                "revision": state.sync_revision.load(Ordering::SeqCst),
                "active_project": proj,
                "studio_connected": studio_connected,
                "studio_last_seen_ms": last_seen_ms,
            });
            write_json_response(&mut stream, 200, &payload.to_string()).await?;
        }
        ("GET", "/studio/status") => {
            let (connected, last_seen_ms) = state.studio_connection_status();
            let log_count = state.studio_logs.lock().unwrap().len();
            let proj = state
                .active_project_dir
                .read()
                .unwrap()
                .as_ref()
                .map(|p| p.to_string_lossy().to_string());
            let payload = json!({
                "connected": connected,
                "last_seen_ms_ago": last_seen_ms,
                "log_count": log_count,
                "active_project": proj,
                "revision": state.sync_revision.load(Ordering::SeqCst),
            });
            write_json_response(&mut stream, 200, &payload.to_string()).await?;
        }
        ("GET", "/studio/poll") => {
            let cmd = state
                .poll_next_command(Duration::from_secs(STUDIO_POLL_TIMEOUT_SECS))
                .await;
            let payload = json!({ "command": cmd });
            write_json_response(&mut stream, 200, &payload.to_string()).await?;
        }
        ("POST", "/studio/result") => {
            match serde_json::from_slice::<StudioRpcResult>(body) {
                Ok(res) => {
                    let delivered = state.complete_rpc(res);
                    write_json_response(
                        &mut stream,
                        200,
                        &json!({ "ok": true, "delivered": delivered }).to_string(),
                    )
                    .await?;
                }
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        400,
                        &json!({ "error": format!("Invalid RPC result JSON: {e}") }).to_string(),
                    )
                    .await?;
                }
            }
        }
        ("POST", "/studio/logs") => {
            state.touch_studio_heartbeat();
            match serde_json::from_slice::<LogsIngestRequest>(body) {
                Ok(req) => {
                    let count = req.entries.len();
                    state.push_studio_logs(req.entries);
                    write_json_response(
                        &mut stream,
                        200,
                        &json!({ "ok": true, "ingested": count }).to_string(),
                    )
                    .await?;
                }
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        400,
                        &json!({ "error": format!("Invalid logs JSON: {e}") }).to_string(),
                    )
                    .await?;
                }
            }
        }
        ("GET", "/studio/logs") => {
            let limit = parse_query_param(query, "limit")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(100)
                .min(MAX_STUDIO_LOGS);
            let level = parse_query_param(query, "level");
            let entries = state.recent_studio_logs(limit, level);
            write_json_response(
                &mut stream,
                200,
                &json!({ "entries": entries }).to_string(),
            )
            .await?;
        }
        ("DELETE", "/studio/logs") | ("POST", "/studio/logs/clear") => {
            let cleared = state.clear_studio_logs();
            write_json_response(
                &mut stream,
                200,
                &json!({ "ok": true, "cleared": cleared }).to_string(),
            )
            .await?;
        }
        ("POST", "/rpc") => {
            let req: RpcRequest = match serde_json::from_slice(body) {
                Ok(r) => r,
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        400,
                        &json!({ "error": format!("Invalid RPC request JSON: {e}") }).to_string(),
                    )
                    .await?;
                    return Ok(());
                }
            };
            let timeout = Duration::from_millis(req.timeout_ms.unwrap_or(20_000).clamp(1_000, 60_000));
            match state
                .execute_studio_rpc(req.action, req.params, timeout)
                .await
            {
                Ok(res) => {
                    write_json_response(&mut stream, 200, &serde_json::to_string(&res)?).await?;
                }
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        504,
                        &json!({ "ok": false, "error": format!("{e:#}") }).to_string(),
                    )
                    .await?;
                }
            }
        }
        ("POST", "/active-project") => {
            let req: ActiveProjectRequest = match serde_json::from_slice(body) {
                Ok(r) => r,
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        400,
                        &json!({ "error": format!("Invalid JSON: {e}") }).to_string(),
                    )
                    .await?;
                    return Ok(());
                }
            };
            let new_dir = req.project_dir.filter(|s| !s.trim().is_empty()).map(PathBuf::from);
            if let Some(ref dir) = new_dir {
                if let Ok((bp, _)) = rebuild_project_from_disk(dir) {
                    *state.latest_blueprint.write().unwrap() = Some(bp);
                    state.sync_revision.fetch_add(1, Ordering::SeqCst);
                }
            }
            *state.active_project_dir.write().unwrap() = new_dir.clone();
            write_json_response(
                &mut stream,
                200,
                &json!({
                    "ok": true,
                    "active_project": new_dir.map(|p| p.to_string_lossy().to_string())
                })
                .to_string(),
            )
            .await?;
        }
        ("GET", "/poll-sync") => {
            state.touch_studio_heartbeat();
            let since = parse_query_param(query, "since")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            let current_rev = state.sync_revision.load(Ordering::SeqCst);
            let bp_opt = if current_rev > since {
                state.latest_blueprint.read().unwrap().clone()
            } else {
                None
            };
            if let Some(bp) = bp_opt {
                let payload = json!({
                    "changed": true,
                    "revision": current_rev,
                    "blueprint": bp,
                });
                write_json_response(&mut stream, 200, &payload.to_string()).await?;
                return Ok(());
            }
            let payload = json!({
                "changed": false,
                "revision": current_rev,
            });
            write_json_response(&mut stream, 200, &payload.to_string()).await?;
        }
        ("POST", "/prompt") => {
            let req: PromptRequest = match serde_json::from_slice(body) {
                Ok(r) => r,
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        400,
                        &json!({"error": format!("Invalid JSON: {e}")}).to_string(),
                    )
                    .await?;
                    return Ok(());
                }
            };
            let settings = state.ai_settings.read().unwrap().clone();
            match generate_blueprint_from_prompt(&settings, &req.prompt, req.additive).await {
                Ok(bp) => {
                    let out = serde_json::to_string(&bp)?;
                    write_json_response(&mut stream, 200, &out).await?;
                }
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        500,
                        &json!({"error": format!("{e:#}")}).to_string(),
                    )
                    .await?;
                }
            }
        }
        ("POST", "/prefab") => {
            let req: PrefabRequest = match serde_json::from_slice(body) {
                Ok(r) => r,
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        400,
                        &json!({"error": format!("Invalid JSON: {e}")}).to_string(),
                    )
                    .await?;
                    return Ok(());
                }
            };
            match PrefabKind::from_slug(&req.kind) {
                Ok(kind) => {
                    let bp = build_prefab_blueprint(kind, [0.0, 0.0, -20.0], false);
                    write_json_response(&mut stream, 200, &serde_json::to_string(&bp)?).await?;
                }
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        400,
                        &json!({"error": format!("{e:#}")}).to_string(),
                    )
                    .await?;
                }
            }
        }
        ("GET", "/sync-project") => {
            let proj_opt = state.active_project_dir.read().unwrap().clone();
            let Some(proj_dir) = proj_opt else {
                write_json_response(
                    &mut stream,
                    404,
                    &json!({"error": "No active Linux project selected"}).to_string(),
                )
                .await?;
                return Ok(());
            };
            match rebuild_project_from_disk(&proj_dir) {
                Ok((bp, _rbxlx)) => {
                    *state.latest_blueprint.write().unwrap() = Some(bp.clone());
                    write_json_response(&mut stream, 200, &serde_json::to_string(&bp)?).await?;
                }
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        500,
                        &json!({"error": format!("{e:#}")}).to_string(),
                    )
                    .await?;
                }
            }
        }
        ("POST", "/export-scripts") => {
            let req: ExportScriptsRequest = serde_json::from_slice(body)?;
            let proj_opt = state.active_project_dir.read().unwrap().clone();
            let target_dir = proj_opt.unwrap_or_else(|| {
                dirs::document_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("LinbloxProjects")
                    .join("exported-place")
            });
            fs::create_dir_all(target_dir.join("src/server"))?;
            fs::create_dir_all(target_dir.join("src/client"))?;
            fs::create_dir_all(target_dir.join("src/shared"))?;

            for s in req.server_scripts {
                fs::write(
                    target_dir
                        .join("src/server")
                        .join(format!("{}.server.luau", s.name)),
                    s.source,
                )?;
            }
            for c in req.client_scripts {
                fs::write(
                    target_dir
                        .join("src/client")
                        .join(format!("{}.client.luau", c.name)),
                    c.source,
                )?;
            }
            for m in req.shared_modules {
                fs::write(
                    target_dir.join("src/shared").join(format!("{}.luau", m.name)),
                    m.source,
                )?;
            }

            write_json_response(
                &mut stream,
                200,
                &json!({"ok": true, "dir": target_dir.to_string_lossy()}).to_string(),
            )
            .await?;
        }
        _ => {
            write_json_response(&mut stream, 404, r#"{"error":"not found"}"#).await?;
        }
    }

    Ok(())
}

fn parse_query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        if k == key {
            Some(v)
        } else {
            None
        }
    })
}

async fn write_json_response(stream: &mut TcpStream, status: u16, body: &str) -> Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        504 => "Gateway Timeout",
        _ => "Internal Server Error",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rpc_command_roundtrip_delivers_result() {
        let state = BridgeState::new(AiSettings::default(), None);
        let st_studio = state.clone();

        let studio_sim = tokio::spawn(async move {
            let cmd = st_studio
                .poll_next_command(Duration::from_secs(2))
                .await
                .expect("studio should receive queued command");
            assert_eq!(cmd.action, "get_tree");
            st_studio.complete_rpc(StudioRpcResult {
                id: cmd.id,
                ok: true,
                data: json!({ "name": "Workspace", "children": 3 }),
                error: None,
            });
        });

        let res = state
            .execute_studio_rpc("get_tree".into(), json!({ "path": "Workspace" }), Duration::from_secs(2))
            .await
            .expect("rpc should succeed");

        studio_sim.await.unwrap();
        assert!(res.ok);
        assert_eq!(res.data["name"], "Workspace");
        assert!(state.studio_connection_status().0);
    }

    #[test]
    fn studio_log_ring_buffer_filters_by_level() {
        let state = BridgeState::new(AiSettings::default(), None);
        state.push_studio_logs(vec![
            StudioLogEntry {
                level: "output".into(),
                message: "hello".into(),
                timestamp_ms: 1,
            },
            StudioLogEntry {
                level: "error".into(),
                message: "attempt to index nil".into(),
                timestamp_ms: 2,
            },
        ]);

        assert_eq!(state.recent_studio_logs(10, None).len(), 2);
        let errs = state.recent_studio_logs(10, Some("error"));
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].message, "attempt to index nil");
    }

    #[tokio::test]
    async fn timed_out_rpc_is_purged_from_pending_queue() {
        let state = BridgeState::new(AiSettings::default(), None);
        let err = state
            .execute_studio_rpc(
                "create_instance".into(),
                json!({ "class_name": "Part" }),
                Duration::from_millis(40),
            )
            .await;
        assert!(err.is_err());
        assert!(state.pending_commands.lock().unwrap().is_empty());
        assert!(state.inflight_responses.lock().unwrap().is_empty());
    }
}
