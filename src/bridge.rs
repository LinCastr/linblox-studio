use crate::ai::generate_blueprint_from_prompt;
use crate::config::AiSettings;
use crate::paths::AppPaths;
use crate::prefabs::{build_prefab_blueprint, PrefabKind};
use crate::rbxlx::{rebuild_project_from_disk, GameBlueprint, ScriptSpec};
use crate::watcher::watch_project_luau_dir;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, Notify};
use tokio::task::JoinHandle;

const MAX_STUDIO_LOGS: usize = 500;
const STUDIO_POLL_TIMEOUT_SECS: u64 = 12;
/// A playtest can close at any moment, and a command handed to it then would be lost.
pub const PLAYTEST_POLL_TIMEOUT_SECS: u64 = 1;
const STUDIO_CONNECTED_WINDOW_MS: u64 = 25_000;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Header carrying the per-install secret. Web pages cannot read the secret, and a custom header
/// makes browsers send a CORS preflight, which the bridge never approves.
pub const BRIDGE_TOKEN_HEADER: &str = "X-Linblox-Token";

/// Returns this install's bridge secret, creating it (readable only by the user) on first use.
pub fn load_or_create_bridge_token(paths: &AppPaths) -> Result<String> {
    let file = &paths.bridge_token_file;
    if let Some(token) = read_bridge_token(file) {
        return Ok(token);
    }

    let mut random = [0u8; 32];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut random))
        .context("Could not read /dev/urandom")?;
    let token: String = random.iter().map(|b| format!("{b:02x}")).collect();

    let dir = file.parent().context("Bridge token path has no parent")?;
    fs::create_dir_all(dir)?;
    let staged = dir.join(format!(
        ".bridge-token-{}-{}",
        std::process::id(),
        &token[..8]
    ));
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&staged)
        .and_then(|mut f| f.write_all(token.as_bytes()))
        .with_context(|| format!("Could not write {}", staged.display()))?;

    // `hard_link` never overwrites, so processes starting together all end up with the same token.
    let linked = fs::hard_link(&staged, file);
    if linked.is_err() && read_bridge_token(file).is_none() {
        // The file exists but is damaged, or the filesystem has no hard links.
        fs::rename(&staged, file).with_context(|| format!("Could not write {}", file.display()))?;
    }
    let _ = fs::remove_file(&staged);
    read_bridge_token(file).with_context(|| format!("Could not read {}", file.display()))
}

fn read_bridge_token(file: &Path) -> Option<String> {
    let token = fs::read_to_string(file).ok()?.trim().to_string();
    (token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())).then_some(token)
}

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
    token: Arc<str>,
    pub active_project_dir: Arc<RwLock<Option<PathBuf>>>,
    pub sync_revision: Arc<AtomicU64>,
    pub latest_blueprint: Arc<RwLock<Option<GameBlueprint>>>,
    pending_commands: Arc<Mutex<VecDeque<StudioCommand>>>,
    command_notify: Arc<Notify>,
    inflight_responses: Arc<Mutex<HashMap<u64, oneshot::Sender<StudioRpcResult>>>>,
    next_cmd_id: Arc<AtomicU64>,
    studio_logs: Arc<Mutex<VecDeque<StudioLogEntry>>>,
    last_studio_heartbeat_ms: Arc<AtomicU64>,
    /// Set while another Linblox process holds the port, and with it the connection to Studio.
    other_owner: Arc<RwLock<Option<u16>>>,
    clear_other_logs: Arc<AtomicBool>,
}

impl BridgeState {
    pub fn new(settings: AiSettings, active_project: Option<PathBuf>, token: &str) -> Self {
        Self {
            token: token.into(),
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
            other_owner: Arc::new(RwLock::new(None)),
            clear_other_logs: Arc::new(AtomicBool::new(false)),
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

    pub fn recent_studio_logs(
        &self,
        limit: usize,
        level_filter: Option<&str>,
    ) -> Vec<StudioLogEntry> {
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
        self.clear_other_logs
            .store(self.other_owner.read().unwrap().is_some(), Ordering::SeqCst);
        n
    }

    /// Dispatches an RPC command to the connected Roblox Studio plugin and awaits its response.
    pub async fn execute_studio_rpc(
        &self,
        action: String,
        params: Value,
        timeout: Duration,
    ) -> Result<StudioRpcResult> {
        let other_owner = *self.other_owner.read().unwrap();
        if let Some(port) = other_owner {
            let body = json!({
                "action": action,
                "params": params,
                "timeout_ms": timeout.as_millis() as u64,
            });
            let answer: Value = self
                .ask_owner(port, "/rpc", Some(body), timeout + Duration::from_secs(2))
                .await?;
            // Without an id, the bridge itself is answering: Studio never got the command.
            if answer.get("id").is_none() {
                return Err(anyhow!(answer["error"]
                    .as_str()
                    .unwrap_or("Studio did not answer")
                    .to_string()));
            }
            return Ok(serde_json::from_value(answer)?);
        }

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

    async fn ask_owner(
        &self,
        port: u16,
        path: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        let client = reqwest::Client::builder().timeout(timeout).build()?;
        let url = format!("http://127.0.0.1:{port}{path}");
        let request = match body {
            Some(body) => client.post(url).json(&body),
            None => client.get(url),
        };
        let answer = request
            .header(BRIDGE_TOKEN_HEADER, &*self.token)
            .send()
            .await?;
        Ok(answer.json().await?)
    }

    /// Copies what the other process knows about Studio, so this window shows the same.
    async fn mirror_owner(&self, port: u16) -> Result<()> {
        let quick = Duration::from_secs(2);
        if self.clear_other_logs.swap(false, Ordering::SeqCst) {
            self.ask_owner(port, "/studio/logs/clear", Some(json!({})), quick)
                .await?;
        }
        let status = self.ask_owner(port, "/studio/status", None, quick).await?;
        if status["connected"] == true {
            self.touch_studio_heartbeat();
        }
        let path = format!("/studio/logs?limit={MAX_STUDIO_LOGS}");
        let mut logs = self.ask_owner(port, &path, None, quick).await?;
        let entries: VecDeque<StudioLogEntry> = serde_json::from_value(logs["entries"].take())?;
        *self.studio_logs.lock().unwrap() = entries;
        Ok(())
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
/// While another Linblox process holds the port, goes through it, and takes over when it closes.
pub async fn run_bridge_server(port: u16, state: BridgeState) -> Result<()> {
    let addr = format!("127.0.0.1:{port}");
    let listener = loop {
        match TcpListener::bind(&addr).await {
            Ok(listener) => break listener,
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                let before = state.other_owner.write().unwrap().replace(port);
                if before.is_none() {
                    tracing::info!("Bridge port {addr} is in use; going through that process.");
                }
                if let Err(e) = state.mirror_owner(port).await {
                    tracing::debug!("The process on {addr} did not answer: {e:#}");
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(e) => return Err(e.into()),
        }
    };
    *state.other_owner.write().unwrap() = None;
    tracing::info!("Linblox AI & MCP Studio Bridge listening on http://{addr}");
    serve_bridge(listener, state).await
}

async fn serve_bridge(listener: TcpListener, state: BridgeState) -> Result<()> {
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
pub async fn set_remote_active_project(port: u16, token: &str, project_dir: &Path) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let url = format!("http://127.0.0.1:{port}/active-project");
    let resp = client
        .post(&url)
        .header(BRIDGE_TOKEN_HEADER, token)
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
    let mut buf = vec![0u8; MAX_HEADER_BYTES];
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
            return Ok(());
        }
    }

    let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let first_line = header_str.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = raw_target.split_once('?').unwrap_or((raw_target, ""));

    if header_value(&header_str, BRIDGE_TOKEN_HEADER) != Some(&*state.token) {
        let hint = json!({ "error": "Missing or wrong bridge token. Restart Roblox Studio through Linblox Studio to reload its plugin." });
        return write_json_response(&mut stream, 401, &hint.to_string()).await;
    }

    let content_length = header_value(&header_str, "Content-Length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY_BYTES {
        return write_json_response(&mut stream, 413, r#"{"error":"request too large"}"#).await;
    }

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
            let secs = if query == "session=play" {
                PLAYTEST_POLL_TIMEOUT_SECS
            } else {
                STUDIO_POLL_TIMEOUT_SECS
            };
            let mut byte = [0u8; 1];
            let cmd = tokio::select! {
                cmd = state.poll_next_command(Duration::from_secs(secs)) => cmd,
                // Nothing else is sent on this connection, so a read ends only when it is closed.
                _ = stream.read(&mut byte) => return Ok(()),
            };
            let payload = json!({ "command": cmd });
            write_json_response(&mut stream, 200, &payload.to_string()).await?;
        }
        ("POST", "/studio/result") => match serde_json::from_slice::<StudioRpcResult>(body) {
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
        },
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
            write_json_response(&mut stream, 200, &json!({ "entries": entries }).to_string())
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
            let timeout =
                Duration::from_millis(req.timeout_ms.unwrap_or(20_000).clamp(1_000, 60_000));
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
            let new_dir = req
                .project_dir
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from);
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
                        .join(format!("{}.server.luau", script_file_stem(&s.name))),
                    s.source,
                )?;
            }
            for c in req.client_scripts {
                fs::write(
                    target_dir
                        .join("src/client")
                        .join(format!("{}.client.luau", script_file_stem(&c.name))),
                    c.source,
                )?;
            }
            for m in req.shared_modules {
                fs::write(
                    target_dir
                        .join("src/shared")
                        .join(format!("{}.luau", script_file_stem(&m.name))),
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

fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// Studio allows any character in script names; path separators must not leave the project folder.
fn script_file_stem(name: &str) -> String {
    name.replace(['/', '\0'], "_")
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
        401 => "Unauthorized",
        404 => "Not Found",
        413 => "Payload Too Large",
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
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_TOKEN: &str = "test-token";

    async fn start_bridge() -> (String, BridgeState) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let state = BridgeState::new(AiSettings::default(), None, TEST_TOKEN);
        tokio::spawn(serve_bridge(listener, state.clone()));
        (addr, state)
    }

    async fn status_of(addr: &str, request: String) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; 256];
        let n = tokio::time::timeout(Duration::from_secs(4), stream.read(&mut buf))
            .await
            .expect("bridge should answer promptly")
            .unwrap();
        String::from_utf8_lossy(&buf[..n])
            .split(' ')
            .nth(1)
            .unwrap_or("closed")
            .to_string()
    }

    #[tokio::test]
    async fn website_cannot_queue_commands_for_studio() {
        let (addr, state) = start_bridge().await;
        let body = r#"{"action":"run_luau","params":{"code":"print(1)"},"timeout_ms":1000}"#;
        for forged in ["", "X-Linblox-Token: guess\r\n", "X-Linblox-Token:\r\n"] {
            let request = format!(
                "POST /rpc HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://evil.example\r\nContent-Type: text/plain\r\n{forged}Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
            assert_eq!(
                status_of(&addr, request).await,
                "401",
                "forged header: {forged:?}"
            );
        }
        assert_eq!(
            state.next_cmd_id.load(Ordering::SeqCst),
            1,
            "no command may be queued"
        );
    }

    #[tokio::test]
    async fn every_route_requires_the_token() {
        let (addr, _state) = start_bridge().await;
        for target in [
            "GET /health",
            "GET /studio/poll",
            "GET /studio/logs",
            "GET /sync-project",
            "GET /nope",
        ] {
            let request = format!("{target} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
            assert_eq!(status_of(&addr, request).await, "401", "{target}");
        }
        let request = format!(
            "GET /health HTTP/1.1\r\nHost: {addr}\r\nx-linblox-token: {TEST_TOKEN}\r\n\r\n"
        );
        assert_eq!(status_of(&addr, request).await, "200");
    }

    #[tokio::test]
    async fn a_closed_playtest_does_not_swallow_the_next_command() {
        let (addr, state) = start_bridge().await;
        let poll = format!(
            "GET /studio/poll HTTP/1.1\r\nHost: {addr}\r\nX-Linblox-Token: {TEST_TOKEN}\r\n\r\n"
        );
        let mut closed = TcpStream::connect(&addr).await.unwrap();
        closed.write_all(poll.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(closed);

        let mut open = TcpStream::connect(&addr).await.unwrap();
        open.write_all(poll.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        tokio::spawn(async move {
            let _ = state
                .execute_studio_rpc("undo".into(), json!({}), Duration::from_secs(3))
                .await;
        });
        let mut buf = vec![0u8; 512];
        let n = tokio::time::timeout(Duration::from_secs(2), open.read(&mut buf))
            .await
            .expect("the open session should get the command")
            .unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).contains("undo"));
    }

    #[tokio::test]
    async fn running_playtests_poll_briefly() {
        let (addr, _state) = start_bridge().await;
        let request = format!("GET /studio/poll?session=play HTTP/1.1\r\nHost: {addr}\r\nX-Linblox-Token: {TEST_TOKEN}\r\n\r\n");
        assert_eq!(status_of(&addr, request).await, "200");
    }

    #[tokio::test]
    async fn oversized_body_is_refused_before_allocating() {
        let (addr, _state) = start_bridge().await;
        let request = format!(
            "POST /rpc HTTP/1.1\r\nHost: {addr}\r\nX-Linblox-Token: {TEST_TOKEN}\r\nContent-Length: {}\r\n\r\n",
            200 * 1024 * 1024
        );
        assert_eq!(status_of(&addr, request).await, "413");
    }

    #[tokio::test]
    async fn exported_script_names_stay_inside_the_project() {
        let (addr, state) = start_bridge().await;
        let root = std::env::temp_dir().join(format!("linblox-export-{}", std::process::id()));
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        *state.active_project_dir.write().unwrap() = Some(project.clone());
        let body = r#"{"server_scripts":[{"name":"../../../escaped","source":"x"}]}"#;
        let request = format!(
            "POST /export-scripts HTTP/1.1\r\nHost: {addr}\r\nX-Linblox-Token: {TEST_TOKEN}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(status_of(&addr, request).await, "200");
        let escaped = root.join("escaped.server.luau").exists();
        let kept = fs::read_dir(project.join("src/server")).unwrap().count();
        fs::remove_dir_all(&root).unwrap();
        assert!(!escaped, "script was written outside the project");
        assert_eq!(kept, 1);
    }

    #[test]
    fn bridge_token_is_random_private_and_stable() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("linblox-token-{}", std::process::id()));
        let mut paths = AppPaths::resolve().unwrap();
        paths.bridge_token_file = root.join("a/bridge-token");
        let first = load_or_create_bridge_token(&paths).unwrap();
        let again = load_or_create_bridge_token(&paths).unwrap();
        let mode = fs::metadata(&paths.bridge_token_file).map(|m| m.permissions().mode() & 0o777);
        paths.bridge_token_file = root.join("b/bridge-token");
        let other = load_or_create_bridge_token(&paths).unwrap();
        let _ = fs::remove_dir_all(&root);

        assert_eq!(first, again);
        assert_ne!(first, other);
        assert_eq!(first.len(), 64);
        assert_eq!(mode.unwrap(), 0o600);
    }

    #[tokio::test]
    async fn rpc_command_roundtrip_delivers_result() {
        let state = BridgeState::new(AiSettings::default(), None, TEST_TOKEN);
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
            .execute_studio_rpc(
                "get_tree".into(),
                json!({ "path": "Workspace" }),
                Duration::from_secs(2),
            )
            .await
            .expect("rpc should succeed");

        studio_sim.await.unwrap();
        assert!(res.ok);
        assert_eq!(res.data["name"], "Workspace");
        assert!(state.studio_connection_status().0);
    }

    #[test]
    fn studio_log_ring_buffer_filters_by_level() {
        let state = BridgeState::new(AiSettings::default(), None, TEST_TOKEN);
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
        let state = BridgeState::new(AiSettings::default(), None, TEST_TOKEN);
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

    #[tokio::test]
    async fn a_second_window_reaches_studio_and_takes_over_when_the_first_closes() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let first = BridgeState::new(AiSettings::default(), None, TEST_TOKEN);
        let first_task = tokio::spawn(run_bridge_server(port, first.clone()));
        tokio::time::sleep(Duration::from_millis(100)).await;
        first.touch_studio_heartbeat();
        first.push_studio_logs(vec![StudioLogEntry {
            level: "output".into(),
            message: "hello".into(),
            timestamp_ms: 1,
        }]);

        let second = BridgeState::new(AiSettings::default(), None, TEST_TOKEN);
        tokio::spawn(run_bridge_server(port, second.clone()));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(second.studio_connection_status().0);
        assert_eq!(second.recent_studio_logs(10, None)[0].message, "hello");

        let answering = first.clone();
        tokio::spawn(async move {
            let cmd = answering
                .poll_next_command(Duration::from_secs(3))
                .await
                .unwrap();
            answering.complete_rpc(StudioRpcResult {
                id: cmd.id,
                ok: true,
                data: json!({ "action": cmd.action }),
                error: None,
            });
        });
        let answer = second
            .execute_studio_rpc("get_tree".into(), json!({}), Duration::from_secs(3))
            .await
            .unwrap();
        assert_eq!(answer.data["action"], "get_tree");

        first_task.abort();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let status = format!(
            "GET /studio/status HTTP/1.1\r\nHost: localhost\r\n{BRIDGE_TOKEN_HEADER}: {TEST_TOKEN}\r\n\r\n"
        );
        assert_eq!(status_of(&format!("127.0.0.1:{port}"), status).await, "200");
    }
}
