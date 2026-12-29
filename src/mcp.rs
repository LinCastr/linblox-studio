use crate::bootstrap::bootstrap_and_launch;
use crate::bridge::{
    load_or_create_bridge_token, run_bridge_server, BridgeState, StudioLogEntry,
    BRIDGE_TOKEN_HEADER, PLAYTEST_POLL_TIMEOUT_SECS,
};
use crate::config::AppConfig;
use crate::game_test::{summarize, Problem};
use crate::git;
use crate::history;
use crate::i18n::mark;
use crate::paths::{self_executable_path, AppPaths};
use crate::plugin::install_studio_ai_plugin;
use crate::project_files::{self, ScriptEdit};
use crate::recent;
use crate::rojo;
use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
pub const STUDIO_WINDOW_CLASS: &str = "robloxstudiobeta";
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);

const MCP_INSTRUCTIONS: &str = concat!(
    "You are connected to Linblox Studio — a native Linux MCP bridge into Roblox Studio.\n",
    "Recommended workflow:\n",
    "1. Call `studio_status` first. If `connected` is false, call `launch_studio` (or ask the user to open a place in Roblox Studio with HTTP requests enabled for `LinbloxAI.rbxmx`).\n",
    "2. Inspect before editing: use `get_tree`, `find_instances` (by name/class/tag), `search_scripts` (grep across all scripts), and `get_instance` / `read_script`.\n",
    "3. Prefer `patch_script` for small edits to existing scripts; use `write_script` for new scripts or full rewrites. Use `create_instance`, `set_properties`, `clone_instance`, `move_instance`, `set_lighting`, or `run_luau` for 3D/UI scene changes. All mutations record Undo steps (`undo`/`redo`).\n",
    "4. Property value formats: Vector3 = [x,y,z], Color3 = [r,g,b] (0-255 or 0-1), UDim2 = [xScale,xOffset,yScale,yOffset], CFrame = [x,y,z] or [x,y,z,rxDeg,ryDeg,rzDeg], Enum = 'Neon' or 'Enum.Material.Neon'.\n",
    "5. Verify visually and at runtime: use `studio_screenshot` (with optional `camera_position` and `camera_look_at`) to inspect 3D/UI results, and `clear_console_output` -> `playtest_control` (start_play/stop) -> `get_console_output` to catch Luau runtime errors. `test_game` does all of that in one step.\n",
    "6. Use `export_all_scripts` to back up all Studio scripts to Linux disk for git version control.\n",
    "7. When the place is synced from project files (Rojo), `write_script`, `patch_script`, `create_instance` and `delete_instance` also save scripts there: check `project_file` in the answer, and tell the user about any `warning` in it."
);

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Clone)]
pub struct McpContext {
    http: reqwest::Client,
    base_url: String,
    paths: AppPaths,
    config: AppConfig,
}

impl McpContext {
    pub fn new(paths: &AppPaths, config: &AppConfig) -> Result<Self> {
        let token = load_or_create_bridge_token(paths)?;
        let headers = std::iter::once((BRIDGE_TOKEN_HEADER.parse()?, token.parse()?)).collect();
        Ok(Self {
            http: reqwest::Client::builder()
                .default_headers(headers)
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(30))
                .build()?,
            base_url: format!("http://127.0.0.1:{}", config.ai.bridge_port),
            paths: paths.clone(),
            config: config.clone(),
        })
    }
}

/// Runs the Model Context Protocol (MCP) JSON-RPC 2.0 server over stdio.
/// Automatically ensures `LinbloxAI.rbxmx` is installed and connects to (or starts) the local Studio bridge.
pub async fn run_mcp_stdio_server(paths: &AppPaths, config: &AppConfig) -> Result<()> {
    let port = config.ai.bridge_port;
    let _ = install_studio_ai_plugin(paths, port);

    // Start an embedded bridge if port is free; if GUI/`serve` already owns it, HTTP calls forward there seamlessly.
    let token = load_or_create_bridge_token(paths)?;
    let bridge_state = BridgeState::new(config.ai.clone(), None, &token);
    tokio::spawn(async move {
        let _ = run_bridge_server(port, bridge_state).await;
    });

    let ctx = McpContext::new(paths, config)?;

    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                write_rpc_line(&mut stdout, &err_resp).await?;
                continue;
            }
        };

        // Notifications have no `id` and expect no response.
        let Some(id) = req.id else {
            continue;
        };

        let response = handle_mcp_request(&ctx, id, &req.method, &req.params).await;
        write_rpc_line(&mut stdout, &response).await?;
    }

    Ok(())
}

/// Returns the ready-to-paste MCP client configuration JSON snippet.
pub fn mcp_config_json() -> Result<String> {
    let exe = self_executable_path()?;
    let snippet = json!({
        "mcpServers": {
            "linblox-studio": {
                "command": exe.to_string_lossy(),
                "args": ["mcp"]
            }
        }
    });
    Ok(serde_json::to_string_pretty(&snippet)?)
}

/// Prints a ready-to-paste MCP client configuration snippet for Claude Code, Cursor, Antigravity, etc.
pub fn print_mcp_config() -> Result<()> {
    println!("{}", mcp_config_json()?);
    Ok(())
}

/// Auto-registers `linblox-studio` in detected AI coding agent MCP config files without overwriting other servers.
/// Returns the list of `(client_name, config_path)` entries updated.
pub fn auto_install_mcp_clients() -> Result<Vec<(String, PathBuf)>> {
    let exe = self_executable_path()?;
    let Some(home) = dirs::home_dir() else {
        return Ok(Vec::new());
    };

    let candidates: [(&str, PathBuf); 4] = [
        ("Cursor", home.join(".cursor").join("mcp.json")),
        (
            "Antigravity",
            home.join(".gemini")
                .join("antigravity")
                .join("mcp_config.json"),
        ),
        (
            "Windsurf",
            home.join(".codeium")
                .join("windsurf")
                .join("mcp_config.json"),
        ),
        ("Claude Code", home.join(".claude.json")),
    ];

    let mut updated = Vec::new();
    for (name, path) in candidates {
        let should_touch = path.exists()
            || path
                .parent()
                .map(|p| p != home.as_path() && p.exists())
                .unwrap_or(false);
        if should_touch {
            merge_mcp_server_into_file(&path, &exe.to_string_lossy())?;
            updated.push((name.to_string(), path));
        }
    }
    Ok(updated)
}

fn merge_mcp_server_into_file(path: &std::path::Path, exe_path: &str) -> Result<()> {
    let mut root: Value = if path.exists() {
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    };

    if !root.is_object() {
        root = json!({});
    }
    let obj = root.as_object_mut().unwrap();
    let servers = obj
        .entry("mcpServers".to_string())
        .or_insert_with(|| json!({}));
    if !servers.is_object() {
        *servers = json!({});
    }
    servers.as_object_mut().unwrap().insert(
        "linblox-studio".to_string(),
        json!({
            "command": exe_path,
            "args": ["mcp"]
        }),
    );

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, serde_json::to_string_pretty(&root)?)?;
    Ok(())
}

async fn handle_mcp_request(ctx: &McpContext, id: Value, method: &str, params: &Value) -> Value {
    match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "linblox-studio",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": MCP_INSTRUCTIONS
            }
        }),
        "ping" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": mcp_tool_definitions()
            }
        }),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            match dispatch_tool_call(ctx, name, args).await {
                Ok(data) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{
                            "type": "text",
                            "text": serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string())
                        }],
                        "isError": false
                    }
                }),
                Err(err) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{
                            "type": "text",
                            "text": err
                        }],
                        "isError": true
                    }
                }),
            }
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("Method not found: {method}")
            }
        }),
    }
}

async fn dispatch_tool_call(
    ctx: &McpContext,
    name: &str,
    args: Value,
) -> std::result::Result<Value, String> {
    match name {
        "studio_status" => {
            http_get_json(&ctx.http, &format!("{}/studio/status", ctx.base_url)).await
        }
        "get_console_output" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100);
            let level = args.get("level").and_then(|v| v.as_str()).unwrap_or("all");
            http_get_json(
                &ctx.http,
                &format!("{}/studio/logs?limit={limit}&level={level}", ctx.base_url),
            )
            .await
        }
        "clear_console_output" => {
            http_post_json(
                &ctx.http,
                &format!("{}/studio/logs/clear", ctx.base_url),
                &json!({}),
            )
            .await
        }
        "set_active_project" => {
            http_post_json(
                &ctx.http,
                &format!("{}/active-project", ctx.base_url),
                &args,
            )
            .await
        }
        "launch_studio" => handle_launch_studio(ctx, &args).await,
        "studio_screenshot" => handle_studio_screenshot(ctx, &args).await,
        "playtest_control" => handle_playtest_control(ctx, &args).await,
        "test_game" => handle_test_game(ctx, &args).await,
        "draft_update_notes" => handle_update_notes(ctx),
        "export_all_scripts" => handle_export_all_scripts(ctx, &args).await,
        "get_tree" | "get_instance" | "find_instances" | "read_script" | "write_script"
        | "patch_script" | "search_scripts" | "create_instance" | "set_properties"
        | "clone_instance" | "move_instance" | "delete_instance" | "set_lighting"
        | "set_camera" | "undo" | "redo" | "run_luau" | "get_selection" | "set_selection"
        | "insert_asset" => call_and_remember(ctx, name, args).await,
        _ => Err(format!("Unknown tool: {name}")),
    }
}

/// Calls Studio and, if the game may have changed, records how, so the user can review and undo it.
async fn call_and_remember(
    ctx: &McpContext,
    action: &str,
    params: Value,
) -> std::result::Result<Value, String> {
    if !history::changes_the_game(action) {
        return call_studio_rpc(ctx, action, params).await;
    }
    let read = |path: Value| async move {
        call_studio_rpc(ctx, "read_script", json!({ "path": path })).await
    };
    let mut known = true;
    let mut before = None;
    if let (true, Some(path)) = (history::touches_a_script(action), params.get("path")) {
        match read(path.clone()).await {
            Ok(script) => before = Some(script),
            // Any other failure says nothing about what was there, so undoing would be a guess.
            Err(e) => known = e.contains("not found"),
        }
    }
    let mut answer = call_studio_rpc(ctx, action, params.clone()).await?;
    let mut after = None;
    if let (true, Some(path)) = (
        known && history::leaves_a_script(action, &params),
        answer.get("path"),
    ) {
        after = read(path.clone()).await.ok();
        if after.is_none() {
            before = None;
        }
    }
    let change = history::Change::new(action, &params, &answer, before.as_ref(), after.as_ref());
    if let Err(e) = history::record_change(&ctx.paths, &change) {
        tracing::warn!("Could not record what the AI changed: {e:#}");
    }
    if before.is_some() || after.is_some() {
        let edit = ScriptEdit {
            path: &change.path,
            class_name: &change.class_name,
            before: change.before.as_deref(),
            after: change.after.as_deref(),
        };
        let saved = project_files::mirror(&ctx.paths, edit, |action, params| {
            call_studio_rpc(ctx, action, params)
        });
        if let (Some(saved), Some(answer)) = (saved.await, answer.as_object_mut()) {
            answer.insert("project_file".into(), saved);
        }
    } else if matches!(action, "move_instance" | "clone_instance" | "run_luau")
        && rojo::serving_project(&ctx.paths).is_some()
    {
        if let Some(answer) = answer.as_object_mut() {
            answer.insert("project_file".into(), json!({
                "warning": "This place is synced from project files. Script changes made this way stay only in Studio; use write_script or patch_script to save them in the files too.",
            }));
        }
    }
    Ok(answer)
}

async fn call_studio_rpc(
    ctx: &McpContext,
    action: &str,
    params: Value,
) -> std::result::Result<Value, String> {
    let body = json!({
        "action": action,
        "params": params,
        "timeout_ms": 20000
    });
    let resp = http_post_json(&ctx.http, &format!("{}/rpc", ctx.base_url), &body).await?;
    if resp.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        Ok(resp.get("data").cloned().unwrap_or(Value::Null))
    } else {
        let err = resp
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Studio RPC failed");
        Err(err.to_string())
    }
}

async fn handle_launch_studio(
    ctx: &McpContext,
    args: &Value,
) -> std::result::Result<Value, String> {
    let mut launch_args = Vec::new();
    if let Some(place) = args.get("place_path").and_then(|v| v.as_str()) {
        if !place.trim().is_empty() {
            launch_args.push(place.to_string());
        }
    }
    let child = bootstrap_and_launch(&ctx.paths, &ctx.config, &launch_args, None)
        .await
        .map_err(|e| format!("Failed to launch Roblox Studio: {e:#}"))?;
    Ok(json!({
        "launched": true,
        "pid": child.id(),
        "place_path": launch_args.first(),
        "note": "Studio is starting; wait a few seconds and call studio_status until connected=true."
    }))
}

async fn handle_export_all_scripts(
    ctx: &McpContext,
    args: &Value,
) -> std::result::Result<Value, String> {
    let rpc_data = call_studio_rpc(ctx, "export_all_scripts", json!({})).await?;
    let output_dir = args
        .get("output_dir")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| ctx.paths.projects_dir.join("studio-export"));

    let scripts = rpc_data
        .get("scripts")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Studio did not return scripts array".to_string())?;

    let mut written = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();
    for item in scripts {
        let raw_path = item
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("Script");
        let class_name = item
            .get("class_name")
            .and_then(|v| v.as_str())
            .unwrap_or("Script");
        let source = item.get("source").and_then(|v| v.as_str()).unwrap_or("");
        let ext = match class_name {
            "Script" => ".server.luau",
            "LocalScript" => ".client.luau",
            _ => ".luau",
        };
        let sanitized: PathBuf = raw_path
            .split('/')
            .filter(|seg| !seg.is_empty() && *seg != ".." && *seg != ".")
            .map(|seg| seg.replace(['\\', ':', '*', '?', '"', '<', '>', '|'], "_"))
            .collect();
        let mut target = output_dir.join(sanitized);
        let base_fname = target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("script")
            .to_string();
        target.set_file_name(format!("{base_fname}{ext}"));
        let mut suffix = 2usize;
        while !seen_paths.insert(target.clone()) {
            target.set_file_name(format!("{base_fname}_{suffix}{ext}"));
            suffix += 1;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed creating dir: {e}"))?;
        }
        fs::write(&target, source)
            .map_err(|e| format!("Failed writing {}: {e}", target.display()))?;
        written.push(target.to_string_lossy().to_string());
    }

    Ok(json!({
        "output_dir": output_dir.to_string_lossy(),
        "exported_count": written.len(),
        "files": written
    }))
}

async fn handle_studio_screenshot(
    ctx: &McpContext,
    args: &Value,
) -> std::result::Result<Value, String> {
    // Optionally aim Studio's viewport camera before capturing
    if args.get("camera_position").is_some() {
        let cam_params = json!({
            "position": args.get("camera_position"),
            "look_at": args.get("camera_look_at"),
            "fov": args.get("fov"),
        });
        let _ = call_studio_rpc(ctx, "set_camera", cam_params).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let shots_dir = ctx.paths.cache_dir.join("screenshots");
    fs::create_dir_all(&shots_dir).map_err(|e| format!("Failed to create screenshots dir: {e}"))?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let out_path = shots_dir.join(format!("studio-{ts}.png"));

    // Capture the window itself, never a screen region: Studio may be on a hidden
    // workspace, and a region grab would return whatever else the user has open.
    let out_str = out_path.to_string_lossy().to_string();
    let mut failures = Vec::new();

    // X11 / XWayland first: it stays current while the window is hidden, where `grim -T`
    // can return an old frame.
    if let Some(id) = find_x11_studio_window() {
        let mut import = Command::new("import");
        import.args(["-window", &id, &out_str]);
        match run_capture(import, &out_path, CAPTURE_TIMEOUT).await {
            Ok(()) => return Ok(json!({ "path": out_str, "method": "x11-import" })),
            Err(e) => failures.push(e),
        }
    } else {
        failures.push("no X11 window found (`xdotool` missing, or Studio is not open)".into());
    }

    // Native Wayland (Wine's Wayland driver) on Hyprland.
    if let Some(window) = find_hyprland_studio_window() {
        let mut grim = Command::new("grim");
        grim.args(["-T", &window.stable_id, &out_str]);
        match run_capture(grim, &out_path, CAPTURE_TIMEOUT).await {
            Ok(()) => {
                return Ok(json!({
                    "path": out_str,
                    "window_title": window.title,
                    "method": "hyprland+grim"
                }))
            }
            Err(e) => failures.push(e),
        }
    }

    Err(format!(
        "Could not capture the Roblox Studio window: {}. Make sure Studio is open and on the visible workspace, or install `xdotool` and ImageMagick to capture it while hidden.",
        failures.join("; ")
    ))
}

/// Runs a screenshot tool that writes `out_path`. `grim` waits forever for a window the compositor
/// is not drawing, which would freeze the whole MCP server.
async fn run_capture(
    mut cmd: Command,
    out_path: &Path,
    limit: Duration,
) -> std::result::Result<(), String> {
    let tool = cmd.get_program().to_string_lossy().into_owned();
    // The MCP protocol owns stdin and stdout, so the tool must not share them.
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.kill_on_drop(true);

    let failure = match tokio::time::timeout(limit, cmd.status()).await {
        Ok(Ok(status)) if status.success() && out_path.exists() => return Ok(()),
        Ok(Ok(status)) => format!("`{tool}` failed ({status})"),
        Ok(Err(e)) => format!("`{tool}` could not run ({e})"),
        Err(_) => format!("`{tool}` did not answer in {limit:?}"),
    };
    let _ = fs::remove_file(out_path);
    Err(failure)
}

async fn handle_playtest_control(
    ctx: &McpContext,
    args: &Value,
) -> std::result::Result<Value, String> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("status");

    if action == "status" {
        let mut answers = Vec::new();
        // A playtest has up to three sessions: edit, server and client.
        for _ in 0..3 {
            answers.push(call_studio_rpc(ctx, "playtest_status", json!({})).await?);
        }
        return playtest_status(answers).ok_or_else(|| "Studio did not answer".to_string());
    }

    let (hypr_mods, hypr_key, xdotool_key) = match action {
        "start_play" => ("", "F5", "F5"),
        "start_run" => ("", "F8", "F8"),
        "stop" => ("SHIFT", "F5", "shift+F5"),
        _ => return Err("action must be 'status', 'start_play', 'start_run', or 'stop'".into()),
    };

    let mut dispatched_via = send_hyprland_shortcut(hypr_mods, hypr_key);

    if dispatched_via.is_none() {
        if let Ok(s) = Command::new("xdotool")
            .args(["search", "--class", STUDIO_WINDOW_CLASS, "key", xdotool_key])
            // The MCP protocol owns stdout.
            .stdout(Stdio::null())
            .status()
        {
            if s.success() {
                dispatched_via = Some(format!("xdotool ({xdotool_key})"));
            }
        }
    }

    let Some(method) = dispatched_via else {
        return Err(
            "Could not find Roblox Studio window to send playtest shortcut (requires Hyprland `hyprctl` or X11 `xdotool`).".into(),
        );
    };

    let wait_secs = args
        .get("wait_seconds")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        .min(30);
    // Let the closing playtest's last poll end, or it could take the next command with it.
    let wait_secs = if action == "stop" {
        wait_secs.max(PLAYTEST_POLL_TIMEOUT_SECS + 1)
    } else {
        wait_secs
    };
    if wait_secs > 0 {
        tokio::time::sleep(Duration::from_secs(wait_secs)).await;
    }

    let logs = http_get_json(
        &ctx.http,
        &format!("{}/studio/logs?limit=50&level=all", ctx.base_url),
    )
    .await
    .ok();

    Ok(json!({
        "action": action,
        "dispatched_via": method,
        "waited_seconds": wait_secs,
        "recent_logs": logs.and_then(|v| v.get("entries").cloned()).unwrap_or_else(|| json!([]))
    }))
}

async fn is_playing(ctx: &McpContext) -> std::result::Result<bool, String> {
    let status = handle_playtest_control(ctx, &json!({ "action": "status" })).await?;
    Ok(status["is_running"] == json!(true))
}

/// Waits for the game to start or stop. A session that is closing may not answer, so failures are retried.
async fn wait_until_playing(ctx: &McpContext, wanted: bool, seconds: u64) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    while tokio::time::Instant::now() < deadline {
        if is_playing(ctx).await == Ok(wanted) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

/// Plays the game for a while and returns the errors and warnings it printed.
pub async fn test_game(
    ctx: &McpContext,
    seconds: u64,
) -> std::result::Result<Vec<Problem>, String> {
    if is_playing(ctx).await? {
        return Err(mark("The game is already running in Studio. Stop it and try again").into());
    }
    http_post_json(
        &ctx.http,
        &format!("{}/studio/logs/clear", ctx.base_url),
        &json!({}),
    )
    .await?;
    handle_playtest_control(ctx, &json!({ "action": "start_play" })).await?;
    if !wait_until_playing(ctx, true, 40).await {
        return Err(
            mark("The game did not start. Close any message open in Studio and try again").into(),
        );
    }
    tokio::time::sleep(Duration::from_secs(seconds)).await;
    let logs = http_get_json(
        &ctx.http,
        &format!("{}/studio/logs?limit=500&level=all", ctx.base_url),
    )
    .await;
    // The game must not stay running, whatever happened to the log.
    let mut stopped = false;
    for _ in 0..2 {
        handle_playtest_control(ctx, &json!({ "action": "stop" })).await?;
        stopped = wait_until_playing(ctx, false, 12).await;
        if stopped {
            break;
        }
    }
    if !stopped {
        return Err(
            mark("The test ended, but the game is still running. Stop it in Studio").into(),
        );
    }
    let entries: Vec<StudioLogEntry> =
        serde_json::from_value(logs?["entries"].take()).map_err(|e| e.to_string())?;
    let sourcemap = rojo::serving_project(&ctx.paths)
        .and_then(|project| rojo::sourcemap(&ctx.paths, &project).ok());
    Ok(summarize(&entries, sourcemap.as_ref()))
}

async fn handle_test_game(ctx: &McpContext, args: &Value) -> std::result::Result<Value, String> {
    let seconds = args["seconds"].as_u64().unwrap_or(15).clamp(5, 60);
    let problems = test_game(ctx, seconds).await?;
    let errors = problems.iter().filter(|p| p.is_error).count();
    Ok(json!({
        "played_seconds": seconds,
        "errors": errors,
        "warnings": problems.len() - errors,
        "problems": problems.iter().take(50).collect::<Vec<_>>(),
    }))
}

fn handle_update_notes(ctx: &McpContext) -> std::result::Result<Value, String> {
    let project = recent::current_project(&ctx.paths)
        .ok_or("No project from GitHub or a folder was opened yet")?;
    let folder = project.folder(&ctx.paths);
    let notes = git::update_notes(&folder).map_err(|e| format!("{e:#}"))?;
    Ok(json!({ "project": folder, "notes": notes }))
}

struct HyprWindow {
    address: String,
    title: String,
    stable_id: String,
}

/// The largest X window titled like Studio, so a dialog never wins over the main window.
fn find_x11_studio_window() -> Option<String> {
    let xdotool = |args: &[&str]| {
        let out = Command::new("xdotool").args(args).output().ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    xdotool(&["search", "--class", STUDIO_WINDOW_CLASS])?
        .lines()
        .max_by_key(|id| {
            let geometry = xdotool(&["getwindowgeometry", "--shell", id]).unwrap_or_default();
            let value = |key| {
                let line = geometry.lines().find_map(|l| l.strip_prefix(key));
                line.and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
            };
            value("WIDTH=") * value("HEIGHT=")
        })
        .map(String::from)
}

fn find_hyprland_studio_window() -> Option<HyprWindow> {
    let out = Command::new("hyprctl")
        .args(["clients", "-j"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    pick_studio_window(&serde_json::from_slice(&out.stdout).ok()?)
}

/// Presses a key in the Studio window without focusing it. Returns how it was sent.
pub fn send_hyprland_shortcut(mods: &str, key: &str) -> Option<String> {
    let window = find_hyprland_studio_window()?;
    let sent = if mods.is_empty() {
        send_shortcut_to(mods, key, &window.address)
    } else {
        // Every step runs even if one fails, so Shift is never left pressed.
        let steps = key_presses(mods, key);
        let ok = steps.iter().map(|(mods, key, state)| {
            dispatch_any(&key_state_dispatchers(mods, key, state, &window.address))
        });
        ok.filter(|ok| *ok).count() == steps.len()
    };
    sent.then(|| format!("hyprctl ({})", window.title))
}

pub fn send_shortcut_to(mods: &str, key: &str, address: &str) -> bool {
    dispatch_any(&shortcut_dispatchers(mods, key, address))
}

/// Runs the first dispatcher this Hyprland accepts.
fn dispatch_any(dispatchers: &[Vec<String>]) -> bool {
    // Hyprland's Lua releases replaced the old dispatcher syntax and reject it with an error code.
    dispatchers.iter().any(|args| {
        let out = Command::new("hyprctl").arg("dispatch").args(args).output();
        out.is_ok_and(|out| out.status.success())
    })
}

/// Wine ignores a modifier that is only attached to another key, so Shift is pressed by itself.
fn key_presses<'a>(mods: &'a str, key: &'a str) -> Vec<(&'a str, &'a str, &'static str)> {
    let mut steps = vec![(mods, key, "down"), (mods, key, "up")];
    if mods == "SHIFT" {
        steps.insert(0, ("", "Shift_L", "down"));
        steps.push(("", "Shift_L", "up"));
    }
    steps
}

fn key_state_dispatchers(mods: &str, key: &str, state: &str, address: &str) -> [Vec<String>; 2] {
    [
        vec!["sendkeystate".into(), format!("{mods},{key},{state},address:{address}")],
        vec![format!(
            "hl.dsp.send_key_state({{ mods = \"{mods}\", key = \"{key}\", state = \"{state}\", window = \"address:{address}\" }})"
        )],
    ]
}

/// Every open session has its own copy of the plugin and any of them may answer, so a running one
/// wins over the edit session.
fn playtest_status(answers: Vec<Value>) -> Option<Value> {
    let running = answers.iter().position(|a| a["is_running"] == json!(true));
    answers.into_iter().nth(running.unwrap_or(0))
}

fn shortcut_dispatchers(mods: &str, key: &str, address: &str) -> [Vec<String>; 2] {
    [
        vec!["sendshortcut".into(), format!("{mods},{key},address:{address}")],
        vec![format!(
            "hl.dsp.send_shortcut({{ mods = \"{mods}\", key = \"{key}\", window = \"address:{address}\" }})"
        )],
    ]
}

/// Finds Studio by its program name only. Titles are not enough: a browser tab or chat about
/// Roblox Studio would be photographed, or receive the playtest keys, instead.
fn pick_studio_window(clients: &Value) -> Option<HyprWindow> {
    let text = |c: &Value, key: &str| {
        c.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    // The largest match, so a small Studio dialog never wins over the main window.
    clients
        .as_array()?
        .iter()
        .filter(|c| {
            text(c, "class")
                .to_ascii_lowercase()
                .contains(STUDIO_WINDOW_CLASS)
        })
        .max_by_key(|c| {
            let size = c.get("size").and_then(|v| v.as_array());
            size.map(|s| s.iter().filter_map(|v| v.as_i64()).product::<i64>())
        })
        .map(|c| HyprWindow {
            address: text(c, "address"),
            title: text(c, "title"),
            stable_id: text(c, "stableId"),
        })
}

async fn http_get_json(http: &reqwest::Client, url: &str) -> std::result::Result<Value, String> {
    let resp = http
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Failed to reach Linblox Studio bridge at {url}: {e}"))?;
    parse_bridge_response(resp).await
}

async fn http_post_json(
    http: &reqwest::Client,
    url: &str,
    payload: &Value,
) -> std::result::Result<Value, String> {
    let resp = http
        .post(url)
        .json(payload)
        .send()
        .await
        .map_err(|e| format!("Failed to reach Linblox Studio bridge at {url}: {e}"))?;
    parse_bridge_response(resp).await
}

async fn parse_bridge_response(resp: reqwest::Response) -> std::result::Result<Value, String> {
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|e| format!("Invalid JSON from bridge (HTTP {status}): {e} ({text})"))?;
    if !status.is_success() {
        let err_msg = parsed
            .get("error")
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| format!("Bridge returned HTTP {status}: {text}"));
        return Err(err_msg);
    }
    Ok(parsed)
}

async fn write_rpc_line(stdout: &mut tokio::io::Stdout, value: &Value) -> Result<()> {
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    stdout.write_all(line.as_bytes()).await?;
    stdout.flush().await?;
    Ok(())
}

pub fn mcp_tool_definitions() -> Value {
    json!([
        {
            "name": "studio_status",
            "description": "Check whether Roblox Studio (LinbloxAI.rbxmx plugin) is connected to the local Linux bridge, plus active project path and buffered log count.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "launch_studio",
            "description": "Launch Roblox Studio on Linux (optionally opening a specific .rbxl or .rbxlx place file).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "place_path": { "type": "string", "description": "Optional path to a .rbxl or .rbxlx file." }
                }
            }
        },
        {
            "name": "get_tree",
            "description": "Inspect the Roblox DataModel instance hierarchy from a given path (or all main services when omitted).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional slash-separated path like 'Workspace' or 'ReplicatedStorage/Modules'." },
                    "depth": { "type": "integer", "description": "Max traversal depth (default 3)." },
                    "max_nodes": { "type": "integer", "description": "Max nodes to return (default 400)." }
                }
            }
        },
        {
            "name": "get_instance",
            "description": "Inspect properties, attributes, CollectionService tags, children, and script source (if applicable) of an instance.",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Slash-separated DataModel path (e.g. 'Workspace/SpawnLocation')." }
                }
            }
        },
        {
            "name": "find_instances",
            "description": "Search for instances anywhere in the DataModel by substring name, ClassName/IsA, and/or CollectionService tag.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional root path to restrict search." },
                    "name": { "type": "string", "description": "Case-insensitive substring match on instance Name." },
                    "class_name": { "type": "string", "description": "Exact ClassName or IsA base class (e.g. 'BasePart', 'Script', 'ProximityPrompt')." },
                    "tag": { "type": "string", "description": "CollectionService tag filter." },
                    "limit": { "type": "integer", "description": "Max matches (default 100)." }
                }
            }
        },
        {
            "name": "search_scripts",
            "description": "Grep across all Script, LocalScript, and ModuleScript sources in the place, returning path, line number, and matching text.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string", "description": "Substring to search for." },
                    "case_sensitive": { "type": "boolean", "description": "Default false." },
                    "limit": { "type": "integer", "description": "Max hits (default 80)." }
                }
            }
        },
        {
            "name": "read_script",
            "description": "Read the full Luau source code of a Script, LocalScript, or ModuleScript in Roblox Studio.",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Path to the script (e.g. 'ServerScriptService/GameManager')." }
                }
            }
        },
        {
            "name": "write_script",
            "description": "Create or overwrite any Script, LocalScript, or ModuleScript anywhere in the DataModel (with Undo support).",
            "inputSchema": {
                "type": "object",
                "required": ["path", "source"],
                "properties": {
                    "path": { "type": "string", "description": "Target path including script name (e.g. 'StarterGui/HUD/Controller')." },
                    "class_name": { "type": "string", "enum": ["Script", "LocalScript", "ModuleScript"], "description": "Defaults to 'Script'." },
                    "source": { "type": "string", "description": "Full Luau source code." },
                    "create_parents": { "type": "boolean", "description": "Auto-create missing Folder parents (default true)." }
                }
            }
        },
        {
            "name": "patch_script",
            "description": "Surgically replace an exact substring inside an existing Studio script without rewriting the entire file (with Undo support).",
            "inputSchema": {
                "type": "object",
                "required": ["path", "target", "replacement"],
                "properties": {
                    "path": { "type": "string", "description": "Script path." },
                    "target": { "type": "string", "description": "Exact existing text to replace." },
                    "replacement": { "type": "string", "description": "Replacement text." },
                    "replace_all": { "type": "boolean", "description": "Replace all occurrences (default false)." }
                }
            }
        },
        {
            "name": "create_instance",
            "description": "Create any Roblox Instance class (Part, MeshPart, Model, Folder, ScreenGui, Frame, Sound, ParticleEmitter, ProximityPrompt, RemoteEvent, etc.) with properties, attributes, and tags.",
            "inputSchema": {
                "type": "object",
                "required": ["class_name"],
                "properties": {
                    "class_name": { "type": "string", "description": "Roblox Instance ClassName." },
                    "name": { "type": "string", "description": "Instance Name." },
                    "parent": { "type": "string", "description": "Parent path (default 'Workspace')." },
                    "properties": { "type": "object", "description": "Map of property names to values (Vector3=[x,y,z], Color3=[r,g,b], UDim2=[xs,xo,ys,yo], Enum='Neon')." },
                    "attributes": { "type": "object", "description": "Optional Roblox Attributes map." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Optional CollectionService tags." },
                    "source": { "type": "string", "description": "Optional Luau source if creating a script." }
                }
            }
        },
        {
            "name": "set_properties",
            "description": "Update properties, attributes, or tags on an existing Roblox Studio instance (with Undo support).",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Instance path." },
                    "properties": { "type": "object" },
                    "attributes": { "type": "object" },
                    "tags": { "type": "array", "items": { "type": "string" } }
                }
            }
        },
        {
            "name": "clone_instance",
            "description": "Clone an existing Part, Model, UI element, or script to a target parent/position (with Undo support).",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Source instance path." },
                    "parent": { "type": "string", "description": "Optional destination parent path." },
                    "name": { "type": "string", "description": "Optional new name for the clone." },
                    "position": { "type": "array", "items": { "type": "number" }, "description": "Optional [x, y, z] world position via PivotTo." }
                }
            }
        },
        {
            "name": "move_instance",
            "description": "Reparent and/or move/rotate an instance or entire Model via PivotTo (with Undo support).",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Instance path." },
                    "new_parent": { "type": "string", "description": "Optional new parent path." },
                    "position": { "type": "array", "items": { "type": "number" }, "description": "Optional [x, y, z] position." },
                    "rotation_deg": { "type": "array", "items": { "type": "number" }, "description": "Optional [rx, ry, rz] Euler rotation in degrees." }
                }
            }
        },
        {
            "name": "delete_instance",
            "description": "Destroy an instance in Roblox Studio by path (with Undo support).",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Instance path to remove." }
                }
            }
        },
        {
            "name": "set_lighting",
            "description": "Configure Roblox Lighting service properties (ClockTime, Brightness, Ambient, OutdoorAmbient, FogEnd, FogColor, etc.).",
            "inputSchema": {
                "type": "object",
                "required": ["properties"],
                "properties": {
                    "properties": { "type": "object", "description": "Lighting properties to apply." }
                }
            }
        },
        {
            "name": "set_camera",
            "description": "Position Roblox Studio's viewport CurrentCamera (useful before taking a studio_screenshot).",
            "inputSchema": {
                "type": "object",
                "required": ["position"],
                "properties": {
                    "position": { "type": "array", "items": { "type": "number" }, "description": "[x, y, z] camera position." },
                    "look_at": { "type": "array", "items": { "type": "number" }, "description": "Optional [x, y, z] target point." },
                    "fov": { "type": "number", "description": "Optional FieldOfView (default unchanged)." }
                }
            }
        },
        {
            "name": "studio_screenshot",
            "description": "Capture a PNG screenshot of the Roblox Studio window on Linux (optionally aiming the 3D camera first) so the agent can visually inspect the scene.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "camera_position": { "type": "array", "items": { "type": "number" }, "description": "Optional [x, y, z] camera position to set before capturing." },
                    "camera_look_at": { "type": "array", "items": { "type": "number" }, "description": "Optional [x, y, z] look-at point." },
                    "fov": { "type": "number" }
                }
            }
        },
        {
            "name": "test_game",
            "description": "Play the open game for some seconds, stop it, and get the errors and warnings it printed, each once with its count and, in synced projects, its file and line. Use it after changing scripts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "seconds": { "type": "integer", "minimum": 5, "maximum": 60, "default": 15, "description": "How long to play" }
                }
            }
        },
        {
            "name": "draft_update_notes",
            "description": "Draft the update notes of the current project from its git history since the last tag, or the last week. Rewrite them for players, in their language, before showing them to the user.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "playtest_control",
            "description": "Check RunService playtest status or trigger Play (F5), Run (F8), or Stop (Shift+F5) on Roblox Studio and collect resulting Output logs.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["status", "start_play", "start_run", "stop"] },
                    "wait_seconds": { "type": "integer", "description": "Optional seconds to wait after dispatching shortcut before returning recent Output logs (0-30)." }
                }
            }
        },
        {
            "name": "undo",
            "description": "Trigger ChangeHistoryService:Undo() in Roblox Studio.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "redo",
            "description": "Trigger ChangeHistoryService:Redo() in Roblox Studio.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "run_luau",
            "description": "Execute arbitrary Luau code inside Roblox Studio edit context, capturing print/warn output and return value (with Undo support).",
            "inputSchema": {
                "type": "object",
                "required": ["code"],
                "properties": {
                    "code": { "type": "string", "description": "Luau code to run inside Studio." }
                }
            }
        },
        {
            "name": "get_console_output",
            "description": "Read recent Roblox Studio Output console logs (print, warn, error) streamed from LogService.MessageOut.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "description": "Max log lines to return (default 100)." },
                    "level": { "type": "string", "enum": ["all", "output", "info", "warn", "error"], "description": "Optional log level filter." }
                }
            }
        },
        {
            "name": "clear_console_output",
            "description": "Clear the buffered Studio Output logs on the local bridge before starting a fresh test run.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_selection",
            "description": "Get the currently selected instances in Roblox Studio.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "set_selection",
            "description": "Select one or more instances in Roblox Studio by path.",
            "inputSchema": {
                "type": "object",
                "required": ["paths"],
                "properties": {
                    "paths": { "type": "array", "items": { "type": "string" } }
                }
            }
        },
        {
            "name": "insert_asset",
            "description": "Insert a Roblox asset/model by numeric Asset ID into the place via game:GetObjects.",
            "inputSchema": {
                "type": "object",
                "required": ["asset_id"],
                "properties": {
                    "asset_id": { "type": "string", "description": "Numeric Roblox asset ID." },
                    "parent": { "type": "string", "description": "Parent path (default 'Workspace')." }
                }
            }
        },
        {
            "name": "export_all_scripts",
            "description": "Export every Script, LocalScript, and ModuleScript across all services in the current Studio place to a Linux directory preserving hierarchy.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "output_dir": { "type": "string", "description": "Target Linux directory (defaults to ~/Documents/LinbloxProjects/studio-export)." }
                }
            }
        },
        {
            "name": "set_active_project",
            "description": "Bind a Linux Linblox project directory to the live inotify watcher and Studio sync bridge.",
            "inputSchema": {
                "type": "object",
                "required": ["project_dir"],
                "properties": {
                    "project_dir": { "type": "string", "description": "Absolute path to the Linux project directory." }
                }
            }
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_presses_shift_as_a_real_key() {
        // Studio, through Wine, ignores a modifier that is only attached to F5.
        let steps = key_presses("SHIFT", "F5");
        assert_eq!(
            steps,
            [
                ("", "Shift_L", "down"),
                ("SHIFT", "F5", "down"),
                ("SHIFT", "F5", "up"),
                ("", "Shift_L", "up"),
            ]
        );
        assert_eq!(
            key_state_dispatchers("SHIFT", "F5", "down", "0x1")[1],
            ["hl.dsp.send_key_state({ mods = \"SHIFT\", key = \"F5\", state = \"down\", window = \"address:0x1\" })"]
        );
    }

    #[test]
    fn a_playtest_is_reported_even_if_the_edit_session_answers_first() {
        let edit = json!({ "is_edit": true, "is_running": false });
        let server = json!({ "is_edit": false, "is_running": true });
        assert_eq!(
            playtest_status(vec![edit.clone(), server.clone()]),
            Some(server)
        );
        assert_eq!(
            playtest_status(vec![edit.clone(), edit.clone()]),
            Some(edit)
        );
        assert_eq!(playtest_status(vec![]), None);
    }

    #[test]
    fn playtest_keys_support_both_hyprland_syntaxes() {
        let [classic, lua] = shortcut_dispatchers("SHIFT", "F5", "0xabc");
        assert_eq!(classic, ["sendshortcut", "SHIFT,F5,address:0xabc"]);
        let expected =
            r#"hl.dsp.send_shortcut({ mods = "SHIFT", key = "F5", window = "address:0xabc" })"#;
        assert_eq!(lua, [expected]);
    }

    #[test]
    fn other_apps_mentioning_roblox_studio_are_never_picked() {
        let window = |class: &str, title: &str, side: u64| json!({ "class": class, "title": title, "address": title, "stableId": "1", "size": [side, side] });
        let browser = window("firefox", "Roblox Studio help - Firefox", 2000);
        let studio = window("robloxstudiobeta.exe", "game.rbxl - Roblox Studio", 1000);
        let dialog = window("robloxstudiobeta.exe", "Migration", 300);
        let picked = pick_studio_window(&json!([browser, dialog, studio])).unwrap();
        assert_eq!(picked.title, "game.rbxl - Roblox Studio");
        assert!(pick_studio_window(&json!([browser])).is_none());
    }

    fn shell(script: &str, out: &Path) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script, "sh"]).arg(out);
        cmd
    }

    #[tokio::test]
    async fn stuck_screenshot_tool_is_stopped_and_reported() {
        let dir = std::env::temp_dir().join(format!("linblox-shot-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (out, late) = (dir.join("shot.png"), dir.join("shot.png.late"));
        let limit = Duration::from_millis(200);

        let started = std::time::Instant::now();
        let stuck = shell("printf partial > \"$1\"; sleep 1; touch \"$1.late\"", &out);
        let err = run_capture(stuck, &out, limit).await.unwrap_err();
        let elapsed = started.elapsed();
        let partial_left = out.exists();
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let kept_running = late.exists();

        let ok = run_capture(
            shell("printf png > \"$1\"", &out),
            &out,
            Duration::from_secs(5),
        )
        .await;
        let missing = run_capture(Command::new("linblox-no-such-tool"), &out, limit).await;
        fs::remove_dir_all(&dir).unwrap();

        assert!(elapsed < Duration::from_millis(900), "waited {elapsed:?}");
        assert!(
            err.contains("sh") && err.contains("did not answer"),
            "{err}"
        );
        assert!(!partial_left, "a partial image must not stay behind");
        assert!(!kept_running, "the stuck tool must be killed");
        assert_eq!(ok, Ok(()));
        assert!(missing.unwrap_err().contains("linblox-no-such-tool"));
    }

    #[tokio::test]
    async fn handles_initialize_and_tools_list() {
        let ctx = McpContext {
            http: reqwest::Client::new(),
            base_url: "http://127.0.0.1:1".into(),
            paths: AppPaths::resolve().unwrap(),
            config: AppConfig::default(),
        };
        let init = handle_mcp_request(&ctx, json!(1), "initialize", &json!({})).await;
        assert_eq!(init["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(init["result"]["serverInfo"]["name"], "linblox-studio");
        assert!(init["result"]["instructions"]
            .as_str()
            .unwrap_or("")
            .contains("studio_status"));

        let list = handle_mcp_request(&ctx, json!(2), "tools/list", &json!({})).await;
        let tools = list["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 30);
        for expected in [
            "studio_status",
            "launch_studio",
            "find_instances",
            "search_scripts",
            "patch_script",
            "clone_instance",
            "move_instance",
            "set_lighting",
            "set_camera",
            "studio_screenshot",
            "playtest_control",
            "undo",
            "redo",
            "run_luau",
            "get_console_output",
            "clear_console_output",
            "export_all_scripts",
        ] {
            assert!(
                tools.iter().any(|t| t["name"] == expected),
                "missing expected MCP tool: {expected}"
            );
        }
    }
}
