#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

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

async fn forward_post(session: &Value, token: &str, body: &str) -> Result<(u16, String), String> {
    if let Some(socket) = session.get("unixSocket").and_then(Value::as_str) {
        let path = std::path::Path::new(socket);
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
    let req = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nMCP-Protocol-Version: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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
            Some(value.as_str())
        }
        _ => {
            eprintln!("usage: nitpick-mcp-stdio [--workspace PATH]");
            return ExitCode::from(2);
        }
    };
    let session_path = session_file_path(ws);
    let session_text = match fs::read_to_string(&session_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!(
                "nitpick-mcp-stdio: could not read {}: {e}",
                session_path.display()
            );
            return ExitCode::FAILURE;
        }
    };
    let Ok(session) = serde_json::from_str::<Value>(&session_text) else {
        eprintln!("nitpick-mcp-stdio: invalid session JSON");
        return ExitCode::FAILURE;
    };
    if let Some(workspace) = ws {
        let root = PathBuf::from(workspace).canonicalize();
        let recorded = session
            .get("workspaceRoot")
            .and_then(Value::as_str)
            .map(PathBuf::from);
        if root.is_err() || root.ok() != recorded {
            eprintln!("nitpick-mcp-stdio: session belongs to a different workspace");
            return ExitCode::FAILURE;
        }
    }
    let Some(token_file) = session.get("bearerTokenFile").and_then(Value::as_str) else {
        eprintln!("nitpick-mcp-stdio: missing bearerTokenFile");
        return ExitCode::FAILURE;
    };
    let path = std::path::Path::new(token_file);
    if path.parent() != Some(nitpick_mcp::auth::runtime_dir().as_path())
        || path.is_symlink()
        || !path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("token-") && s.ends_with(".secret"))
    {
        eprintln!("nitpick-mcp-stdio: invalid token location");
        return ExitCode::FAILURE;
    }
    let token = match fs::read_to_string(token_file) {
        Ok(t) => t.trim().to_owned(),
        Err(e) => {
            eprintln!("nitpick-mcp-stdio: could not read token file: {e}");
            return ExitCode::FAILURE;
        }
    };

    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        eprintln!("nitpick-mcp-stdio: invalid bearer token");
        return ExitCode::FAILURE;
    }
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        // Every request gets a reply carrying its own id — including when
        // the daemon answers with an HTTP error or nothing at all, which
        // used to leave the client waiting forever.
        let request_id = serde_json::from_str::<Value>(&line)
            .ok()
            .and_then(|v| v.get("id").cloned());
        let is_notification = request_id.is_none();
        let rpc_error = |message: String| {
            json!({
                "jsonrpc": "2.0",
                "id": request_id.clone().unwrap_or(Value::Null),
                "error": { "code": -32000, "message": message }
            })
            .to_string()
        };
        let reply = match forward_post(&session, &token, &line).await {
            Ok((200, body)) if !body.trim().is_empty() => body,
            Ok((200, _)) => rpc_error("empty response from nitpickd".to_owned()),
            Ok((status, body)) => {
                let detail = body.trim().chars().take(300).collect::<String>();
                rpc_error(format!("nitpickd answered HTTP {status}: {detail}"))
            }
            Err(err) => rpc_error(err),
        };
        if is_notification {
            continue;
        }
        if writeln!(stdout, "{reply}").is_err() || stdout.flush().is_err() {
            break;
        }
    }
    ExitCode::SUCCESS
}
