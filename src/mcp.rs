use crate::bridge::{run_bridge_server, BridgeState};
use crate::config::AppConfig;
use crate::paths::{self_executable_path, AppPaths};
use crate::plugin::install_studio_ai_plugin;
use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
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

    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(30))
        .build()?;
    let base_url = format!("http://127.0.0.1:{port}");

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

        let response = handle_mcp_request(&http, &base_url, id, &req.method, &req.params).await;
        write_rpc_line(&mut stdout, &response).await?;
    }

    Ok(())
}

/// Prints a ready-to-paste MCP client configuration snippet for Claude Code, Cursor, Antigravity, etc.
pub fn print_mcp_config() -> Result<()> {
    let exe = self_executable_path()?;
    let snippet = json!({
        "mcpServers": {
            "linblox-studio": {
                "command": exe.to_string_lossy(),
                "args": ["mcp"]
            }
        }
    });
    println!("{}", serde_json::to_string_pretty(&snippet)?);
    Ok(())
}

async fn handle_mcp_request(
    http: &reqwest::Client,
    base_url: &str,
    id: Value,
    method: &str,
    params: &Value,
) -> Value {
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
                }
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

            match dispatch_tool_call(http, base_url, name, args).await {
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
    http: &reqwest::Client,
    base_url: &str,
    name: &str,
    args: Value,
) -> std::result::Result<Value, String> {
    match name {
        "studio_status" => http_get_json(http, &format!("{base_url}/studio/status")).await,
        "get_console_output" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100);
            let level = args
                .get("level")
                .and_then(|v| v.as_str())
                .unwrap_or("all");
            http_get_json(
                http,
                &format!("{base_url}/studio/logs?limit={limit}&level={level}"),
            )
            .await
        }
        "set_active_project" => {
            http_post_json(http, &format!("{base_url}/active-project"), &args).await
        }
        "get_tree"
        | "get_instance"
        | "read_script"
        | "write_script"
        | "create_instance"
        | "set_properties"
        | "delete_instance"
        | "run_luau"
        | "get_selection"
        | "set_selection"
        | "insert_asset" => {
            let body = json!({
                "action": name,
                "params": args,
                "timeout_ms": 20000
            });
            let resp = http_post_json(http, &format!("{base_url}/rpc"), &body).await?;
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
        _ => Err(format!("Unknown tool: {name}")),
    }
}

async fn http_get_json(http: &reqwest::Client, url: &str) -> std::result::Result<Value, String> {
    let resp = http
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Failed to reach Linblox Studio bridge at {url}: {e}"))?;
    let text = resp.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("Invalid JSON from bridge: {e} ({text})"))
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
    let text = resp.text().await.map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("Invalid JSON from bridge: {e} ({text})"))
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
            "description": "Create or update any Script, LocalScript, or ModuleScript anywhere in the DataModel (with Undo support).",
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
        let http = reqwest::Client::new();
        let init = handle_mcp_request(&http, "http://127.0.0.1:1", json!(1), "initialize", &json!({})).await;
        assert_eq!(init["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(init["result"]["serverInfo"]["name"], "linblox-studio");

        let list = handle_mcp_request(&http, "http://127.0.0.1:1", json!(2), "tools/list", &json!({})).await;
        let tools = list["result"]["tools"].as_array().expect("tools array");
        assert!(tools.len() >= 14);
        assert!(tools.iter().any(|t| t["name"] == "run_luau"));
        assert!(tools.iter().any(|t| t["name"] == "get_console_output"));
        assert!(tools.iter().any(|t| t["name"] == "get_tree"));
    }
}
