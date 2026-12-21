#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn session_file_path(workspace: Option<&str>) -> PathBuf {
    if let Some(ws) = workspace {
        return PathBuf::from(ws).join(".nitpick").join("mcp-endpoint.json");
    }
    nitpick_mcp::auth::runtime_dir().join("ide-session.json")
}

fn print_client_config(client: &str) {
    let cmd = match client {
        "codex" => "codex mcp add nitpick-ide -- nitpick-mcp-stdio --workspace .",
        "agy" => "agy mcp add nitpick-ide --command nitpick-mcp-stdio --args '--workspace .'",
        "muse" => "muse mcp register nitpick-ide --stdio 'nitpick-mcp-stdio --workspace .'",
        "claude" => "claude mcp add nitpick-ide -- nitpick-mcp-stdio --workspace .",
        "grok" => "grok mcp add nitpick-ide --command 'nitpick-mcp-stdio --workspace .'",
        _ => "nitpick-mcp-stdio --workspace .",
    };
    println!("{cmd}");
}

#[derive(Debug, Clone)]
struct LoadedSession {
    session: Value,
    token: String,
}

fn load_session_and_token(session_path: &Path, ws: Option<&str>) -> Result<LoadedSession, String> {
    let session_text = fs::read_to_string(session_path)
        .map_err(|e| format!("could not read {}: {e}", session_path.display()))?;
    let session = serde_json::from_str::<Value>(&session_text)
        .map_err(|_| "invalid session JSON".to_owned())?;
    if let Some(workspace) = ws {
        let root = PathBuf::from(workspace).canonicalize();
        let recorded = session
            .get("workspaceRoot")
            .and_then(Value::as_str)
            .map(PathBuf::from);
        if root.is_err() || root.ok() != recorded {
            return Err("session belongs to a different workspace".to_owned());
        }
    }
    let token_file = session
        .get("bearerTokenFile")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing bearerTokenFile".to_owned())?;
    let path = Path::new(token_file);
    if path.parent() != Some(nitpick_mcp::auth::runtime_dir().as_path())
        || path.is_symlink()
        || !path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("token-") && s.ends_with(".secret"))
    {
        return Err("invalid token location".to_owned());
    }
    let token = fs::read_to_string(token_file)
        .map_err(|e| format!("could not read token file: {e}"))?
        .trim()
        .to_owned();
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid bearer token".to_owned());
    }
    Ok(LoadedSession { session, token })
}

async fn forward_post(session: &Value, token: &str, body: &str) -> Result<(u16, String), String> {
    if let Some(socket) = session.get("unixSocket").and_then(Value::as_str) {
        let path = Path::new(socket);
        let dir = path.parent().ok_or("missing socket directory")?;
        if dir.parent() != Some(nitpick_mcp::auth::runtime_dir().as_path())
            || dir.is_symlink()
            || path.is_symlink()
            || !path.ends_with("mcp.sock")
            || !dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with("s-"))
        {
            return Err("invalid MCP socket location".to_owned());
        }
        let stream = tokio::net::UnixStream::connect(path)
            .await
            .map_err(|e| format!("failed to connect to MCP socket: {e}"))?;
        return post_to(stream, "localhost", token, body).await;
    }
    // Older daemon sessions publish only a loopback HTTP endpoint.
    let host_port = session
        .get("httpEndpoint")
        .and_then(Value::as_str)
        .ok_or("missing MCP endpoint")?
        .strip_prefix("http://")
        .and_then(|url| url.strip_suffix("/mcp"))
        .and_then(|addr| addr.parse::<SocketAddr>().ok())
        .filter(|addr| addr.ip().is_loopback())
        .ok_or("expected a loopback HTTP MCP endpoint")?;
    let stream = TcpStream::connect(host_port)
        .await
        .map_err(|e| format!("failed to connect to {host_port}: {e}"))?;
    post_to(stream, &host_port.to_string(), token, body).await
}

async fn post_to(
    mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    host_port: &str,
    token: &str,
    body: &str,
) -> Result<(u16, String), String> {
    // HTTP/1.0 avoids chunked transfer-encoding framing on responses.
    let req = format!(
        "POST /mcp HTTP/1.0\r\nHost: {host_port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nMCP-Protocol-Version: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        nitpick_proto::constants::MCP_VERSION_2026_07_28,
        body.len()
    );
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut resp = Vec::new();
    stream
        .read_to_end(&mut resp)
        .await
        .map_err(|e| e.to_string())?;
    let raw = String::from_utf8_lossy(&resp);
    let status = raw
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or("malformed HTTP response from nitpickd")?;
    Ok((
        status,
        raw.split_once("\r\n\r\n").map_or("", |(_, b)| b).to_owned(),
    ))
}

async fn forward_with_reconnect(
    shared: &Arc<Mutex<LoadedSession>>,
    session_path: &Path,
    ws: Option<&str>,
    body: &str,
) -> Result<(u16, String), String> {
    let cur = shared
        .lock()
        .map_err(|_| "session lock poisoned".to_owned())?
        .clone();
    let first = forward_post(&cur.session, &cur.token, body).await;
    let should_retry = matches!(&first, Ok((401, _)) | Err(_));
    if should_retry {
        if let Ok(fresh) = load_session_and_token(session_path, ws) {
            if let Ok(mut guard) = shared.lock() {
                *guard = fresh.clone();
            }
            return forward_post(&fresh.session, &fresh.token, body).await;
        }
    }
    first
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("nitpick-mcp-stdio {VERSION}");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("nitpick-mcp-stdio {VERSION}");
        println!("  nitpick-mcp-stdio [--workspace PATH]");
        println!("  nitpick-mcp-stdio print-config --client codex|agy|muse|claude|grok");
        return ExitCode::SUCCESS;
    }
    if args.first().map(String::as_str) == Some("print-config") {
        let client = args
            .windows(2)
            .find(|w| w[0] == "--client")
            .map_or("agy", |w| w[1].as_str());
        print_client_config(client);
        return ExitCode::SUCCESS;
    }

    let ws = match args.as_slice() {
        [] => None,
        [flag, value] if flag == "--workspace" && !value.is_empty() && !value.starts_with("--") => {
            Some(value.to_owned())
        }
        _ => {
            eprintln!("usage: nitpick-mcp-stdio [--workspace PATH]");
            return ExitCode::from(2);
        }
    };
    let session_path = Arc::new(session_file_path(ws.as_deref()));
    let loaded = match load_session_and_token(&session_path, ws.as_deref()) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("nitpick-mcp-stdio: {e}");
            return ExitCode::FAILURE;
        }
    };
    let shared_session = Arc::new(Mutex::new(loaded));
    let stdout = Arc::new(Mutex::new(io::stdout()));
    let ws = Arc::new(ws);

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut handles = Vec::new();
    while let Some(line) = rx.recv().await {
        if line.trim().is_empty() {
            continue;
        }
        let parsed = match serde_json::from_str::<Value>(&line) {
            Ok(v) => v,
            Err(err) => {
                let reply = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                })
                .to_string();
                if let Ok(mut out) = stdout.lock() {
                    if writeln!(out, "{reply}").is_err() || out.flush().is_err() {
                        break;
                    }
                }
                continue;
            }
        };
        let request_id = parsed.get("id").cloned();
        let is_notification = request_id.is_none();
        let shared = Arc::clone(&shared_session);
        let session_path = Arc::clone(&session_path);
        let ws = Arc::clone(&ws);
        let stdout = Arc::clone(&stdout);

        handles.push(tokio::spawn(async move {
            let rpc_error = |message: String| {
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id.clone().unwrap_or(Value::Null),
                    "error": { "code": -32000, "message": message }
                })
                .to_string()
            };
            let reply =
                match forward_with_reconnect(&shared, &session_path, ws.as_deref(), &line).await {
                    Ok((200, body)) if !body.trim().is_empty() => body,
                    Ok((200, _)) => rpc_error("empty response from nitpickd".to_owned()),
                    Ok((status, body)) => {
                        let detail = body.trim().chars().take(300).collect::<String>();
                        rpc_error(format!("nitpickd answered HTTP {status}: {detail}"))
                    }
                    Err(err) => rpc_error(err),
                };
            if is_notification {
                return;
            }
            if let Ok(mut out) = stdout.lock() {
                let _ = writeln!(out, "{reply}");
                let _ = out.flush();
            }
        }));
    }

    for handle in handles {
        let _ = handle.await;
    }
    ExitCode::SUCCESS
}
