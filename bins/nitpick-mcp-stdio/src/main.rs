#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn session_file_path(workspace: Option<&str>) -> PathBuf {
    if let Some(ws) = workspace {
        let local = PathBuf::from(ws).join(".nitpick").join("mcp-endpoint.json");
        if local.is_file() {
            return local;
        }
    }
    env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("nitpick")
        .join("ide-session.json")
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

async fn forward_post(endpoint: &str, token: &str, body: &str) -> Result<String, String> {
    let stripped = endpoint
        .strip_prefix("http://")
        .ok_or_else(|| "only http://127.0.0.1 endpoints supported".to_owned())?;
    let (host_port, path) = stripped
        .split_once('/')
        .map_or((stripped, "/mcp"), |(h, _p)| (h, "/mcp"));
    let _ = path;
    let mut stream = TcpStream::connect(host_port)
        .await
        .map_err(|e| format!("failed to connect to {host_port}: {e}"))?;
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
    stream.read_to_end(&mut resp).await.map_err(|e| e.to_string())?;
    let raw = String::from_utf8_lossy(&resp);
    Ok(raw.split_once("\r\n\r\n").map_or("", |(_, b)| b).to_owned())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("nitpick-mcp-stdio 0.1.0");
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

    let ws = args
        .windows(2)
        .find(|w| w[0] == "--workspace")
        .map(|w| w[1].as_str());
    let session_path = session_file_path(ws);
    let session_text = match fs::read_to_string(&session_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("nitpick-mcp-stdio: could not read {}: {e}", session_path.display());
            return ExitCode::FAILURE;
        }
    };
    let Ok(session) = serde_json::from_str::<Value>(&session_text) else {
        eprintln!("nitpick-mcp-stdio: invalid session JSON");
        return ExitCode::FAILURE;
    };
    let Some(endpoint) = session.get("httpEndpoint").and_then(Value::as_str) else {
        eprintln!("nitpick-mcp-stdio: missing httpEndpoint");
        return ExitCode::FAILURE;
    };
    let Some(token_file) = session.get("bearerTokenFile").and_then(Value::as_str) else {
        eprintln!("nitpick-mcp-stdio: missing bearerTokenFile");
        return ExitCode::FAILURE;
    };
    let token = match fs::read_to_string(token_file) {
        Ok(t) => t.trim().to_owned(),
        Err(e) => {
            eprintln!("nitpick-mcp-stdio: could not read token file: {e}");
            return ExitCode::FAILURE;
        }
    };

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match forward_post(endpoint, &token, &line).await {
            Ok(body) => body,
            Err(err) => json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32000, "message": err }
            })
            .to_string(),
        };
        if writeln!(stdout, "{reply}").is_err() || stdout.flush().is_err() {
            break;
        }
    }
    ExitCode::SUCCESS
}
