use crate::bootstrap::bootstrap_and_launch;
use crate::bridge::{run_bridge_server, BridgeState};
use crate::config::AppConfig;
use crate::paths::{self_executable_path, AppPaths};
use crate::plugin::install_studio_ai_plugin;
use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

const MCP_INSTRUCTIONS: &str = concat!(
    "You are connected to Linblox Studio — a native Linux MCP bridge into Roblox Studio.\n",
    "Recommended workflow:\n",
    "1. Call `studio_status` first. If `connected` is false, call `launch_studio` (or ask the user to open a place in Roblox Studio with HTTP requests enabled for `LinbloxAI.rbxmx`).\n",
    "2. Inspect before editing: use `get_tree`, `find_instances` (by name/class/tag), `search_scripts` (grep across all scripts), and `get_instance` / `read_script`.\n",
    "3. Prefer `patch_script` for small edits to existing scripts; use `write_script` for new scripts or full rewrites. Use `create_instance`, `set_properties`, `clone_instance`, `move_instance`, `set_lighting`, or `run_luau` for 3D/UI scene changes. All mutations record Undo steps (`undo`/`redo`).\n",
    "4. Property value formats: Vector3 = [x,y,z], Color3 = [r,g,b] (0-255 or 0-1), UDim2 = [xScale,xOffset,yScale,yOffset], CFrame = [x,y,z] or [x,y,z,rxDeg,ryDeg,rzDeg], Enum = 'Neon' or 'Enum.Material.Neon'.\n",
    "5. Verify visually and at runtime: use `studio_screenshot` (with optional `camera_position` and `camera_look_at`) to inspect 3D/UI results, and `clear_console_output` -> `playtest_control` (start_play/stop) -> `get_console_output` to catch Luau runtime errors.\n",
    "6. Use `export_all_scripts` to back up all Studio scripts to Linux disk for git version control."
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
struct McpContext {
    http: reqwest::Client,
    base_url: String,
    paths: AppPaths,
    config: AppConfig,
}

/// Runs the Model Context Protocol (MCP) JSON-RPC 2.0 server over stdio.
/// Automatically ensures `LinbloxAI.rbxmx` is installed and connects to (or starts) the local Studio bridge.
pub async fn run_mcp_stdio_server(paths: &AppPaths, config: &AppConfig) -> Result<()> {
    let port = config.ai.bridge_port;
    let _ = install_studio_ai_plugin(paths, port);

    // Start an embedded bridge if port is free; if GUI/`serve` already owns it, HTTP calls forward there seamlessly.
    let bridge_state = BridgeState::new(config.ai.clone(), None);
    tokio::spawn(async move {
        let _ = run_bridge_server(port, bridge_state).await;
    });

    let ctx = McpContext {
        http: reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()?,
        base_url: format!("http://127.0.0.1:{port}"),
        paths: paths.clone(),
        config: config.clone(),
    };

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
            home.join(".gemini").join("antigravity").join("mcp_config.json"),
        ),
        (
            "Windsurf",
            home.join(".codeium").join("windsurf").join("mcp_config.json"),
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
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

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
        "studio_status" => http_get_json(&ctx.http, &format!("{}/studio/status", ctx.base_url)).await,
        "get_console_output" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100);
            let level = args
                .get("level")
                .and_then(|v| v.as_str())
                .unwrap_or("all");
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
        "export_all_scripts" => handle_export_all_scripts(ctx, &args).await,
        "get_tree"
        | "get_instance"
        | "find_instances"
        | "read_script"
        | "write_script"
        | "patch_script"
        | "search_scripts"
        | "create_instance"
        | "set_properties"
        | "clone_instance"
        | "move_instance"
        | "delete_instance"
        | "set_lighting"
        | "set_camera"
        | "undo"
        | "redo"
        | "run_luau"
        | "get_selection"
        | "set_selection"
        | "insert_asset" => call_studio_rpc(ctx, name, args).await,
        _ => Err(format!("Unknown tool: {name}")),
    }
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
        let raw_path = item.get("path").and_then(|v| v.as_str()).unwrap_or("Script");
        let class_name = item.get("class_name").and_then(|v| v.as_str()).unwrap_or("Script");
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
        fs::write(&target, source).map_err(|e| format!("Failed writing {}: {e}", target.display()))?;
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
    let captured = |mut cmd: Command| {
        cmd.status().map(|s| s.success()).unwrap_or(false) && out_path.exists()
    };

    // X11 / XWayland first: it stays current while the window is hidden, where `grim -T`
    // can return an old frame.
    if let Some(id) = find_x11_studio_window() {
        let mut import = Command::new("import");
        import.args(["-window", &id, &out_str]);
        if captured(import) {
            return Ok(json!({ "path": out_str, "method": "x11-import" }));
        }
    }

    // Native Wayland (Wine's Wayland driver) on Hyprland.
    if let Some(window) = find_hyprland_studio_window() {
        let mut grim = Command::new("grim");
        grim.args(["-T", &window.stable_id, &out_str]);
        if captured(grim) {
            return Ok(json!({
                "path": out_str,
                "window_title": window.title,
                "method": "hyprland+grim"
            }));
        }
    }

    Err("Could not capture the Roblox Studio window (is it open? needs `grim` on Hyprland, or `xdotool` and ImageMagick `import` on X11).".into())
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
        return call_studio_rpc(ctx, "playtest_status", json!({})).await;
    }

    let (hypr_mods, hypr_key, xdotool_key) = match action {
        "start_play" => ("", "F5", "F5"),
        "start_run" => ("", "F8", "F8"),
        "stop" => ("SHIFT", "F5", "shift+F5"),
        _ => return Err("action must be 'status', 'start_play', 'start_run', or 'stop'".into()),
    };

    let mut dispatched_via = None;
    if let Some(win) = find_hyprland_studio_window() {
        let target = format!("{hypr_mods},{hypr_key},address:{}", win.address);
        if let Ok(s) = Command::new("hyprctl")
            .args(["dispatch", "sendshortcut", &target])
            .status()
        {
            if s.success() {
                dispatched_via = Some(format!("hyprctl sendshortcut ({})", win.title));
            }
        }
    }

    if dispatched_via.is_none() {
        if let Ok(s) = Command::new("xdotool")
            .args(["search", "--name", "Roblox Studio", "key", xdotool_key])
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
    xdotool(&["search", "--name", "Roblox Studio"])?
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
    let out = Command::new("hyprctl").args(["clients", "-j"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let clients: Value = serde_json::from_slice(&out.stdout).ok()?;
    let text = |c: &Value, key: &str| c.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    // The largest match, so a small Studio dialog never wins over the main window.
    clients
        .as_array()?
        .iter()
        .filter(|c| {
            text(c, "title").to_ascii_lowercase().contains("roblox studio")
                || text(c, "class").to_ascii_lowercase().contains("robloxstudiobeta")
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
        assert_eq!(tools.len(), 28);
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
