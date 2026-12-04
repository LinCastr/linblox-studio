use crate::ai::generate_blueprint_from_prompt;
use crate::config::AiSettings;
use crate::rbxlx::{rebuild_project_from_disk, ScriptSpec};
use anyhow::Result;
use serde::Deserialize;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Debug, Clone)]
pub struct BridgeState {
    pub ai_settings: Arc<RwLock<AiSettings>>,
    pub active_project_dir: Arc<RwLock<Option<PathBuf>>>,
}

impl BridgeState {
    pub fn new(settings: AiSettings, active_project: Option<PathBuf>) -> Self {
        Self {
            ai_settings: Arc::new(RwLock::new(settings)),
            active_project_dir: Arc::new(RwLock::new(active_project)),
        }
    }
}

#[derive(Debug, Deserialize)]
struct PromptRequest {
    prompt: String,
    #[serde(default)]
    additive: bool,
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

/// Runs the local HTTP AI & Project Sync Bridge (`http://127.0.0.1:<port>`) consumed by `LinbloxAI.rbxmx`.
pub async fn run_bridge_server(port: u16, state: BridgeState) -> Result<()> {
    let addr = format!("127.0.0.1:{port}");
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("Bridge port {addr} already bound ({e}); reusing existing instance.");
            return Ok(());
        }
    };
    tracing::info!("Linblox AI Studio Bridge listening on http://{addr}");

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
    let path = parts.next().unwrap_or("/");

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
            let payload = json!({
                "ok": true,
                "provider": settings.provider,
                "model": settings.model,
                "active_project": proj,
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

async fn write_json_response(stream: &mut TcpStream, status: u16, body: &str) -> Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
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
