//! The daemon a bridge talks to: where its session file says it listens, and
//! one HTTP request to it.

use std::fs;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use nitpick_mcp::auth;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UnixStream};

/// Why a request got no reply.
#[derive(Debug)]
enum Failure {
    /// Nothing was sent, so sending it again cannot do anything twice.
    NotConnected(String),
    /// The daemon may have read the request, or acted on it.
    Interrupted(String),
}

#[derive(Debug, Clone)]
enum Endpoint {
    Socket(PathBuf),
    /// Daemons from before the socket publish only a loopback address.
    Loopback(SocketAddr),
}

#[derive(Debug, Clone)]
struct Session {
    endpoint: Endpoint,
    token: String,
}

/// The session file to read: always one in the runtime directory, which
/// only this user can write. The workspace's own `.nitpick/mcp-endpoint.json`
/// is not read: a checkout can ship a file of that name, and the session
/// says where the bearer token is sent.
fn session_file_path(workspace: Option<&Path>) -> PathBuf {
    match workspace {
        Some(root) => auth::workspace_session_path(root),
        None => auth::runtime_dir().join("ide-session.json"),
    }
}

/// Reads the session and the token it names, and refuses either when
/// something other than this user's daemon for this workspace wrote it.
fn read_session(root: Option<&Path>) -> Result<Session, String> {
    // The session, the token and the socket all live in the runtime
    // directory. If another user owns that directory or can write to it,
    // they could have put their own session or socket there to be handed
    // the token, so nothing is read from it.
    let runtime_dir = auth::runtime_dir();
    if fs::symlink_metadata(&runtime_dir).is_ok() && !auth::runtime_dir_is_private() {
        return Err("the runtime directory is not private to this user".to_owned());
    }
    let session_path = session_file_path(root);
    // The directory is private now, but an older version may have made it
    // open to others, and a file planted then would still be there. The
    // server's own files are this user's.
    if fs::symlink_metadata(&session_path).is_ok() && !auth::owned_by_this_user(&session_path) {
        return Err(format!(
            "{} was not written by this user",
            session_path.display()
        ));
    }
    let session_text = fs::read_to_string(&session_path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            let whose = root.map_or_else(
                || "found".to_owned(),
                |root| format!("for {}", root.display()),
            );
            format!(
                "no nitpickd session {whose} ({} does not exist); start nitpickd for this workspace, with the same XDG_RUNTIME_DIR",
                session_path.display()
            )
        } else {
            format!("could not read {}: {e}", session_path.display())
        }
    })?;
    let session = serde_json::from_str::<Value>(&session_text)
        .map_err(|_| "invalid session JSON".to_owned())?;
    let recorded = session.get("workspaceRoot").and_then(Value::as_str);
    if root.is_some_and(|root| recorded.map(Path::new) != Some(root)) {
        return Err("session belongs to a different workspace".to_owned());
    }
    Ok(Session {
        endpoint: endpoint(&session)?,
        token: token(&session, root)?,
    })
}

fn token(session: &Value, root: Option<&Path>) -> Result<String, String> {
    let token_file = session
        .get("bearerTokenFile")
        .and_then(Value::as_str)
        .map(Path::new)
        .ok_or("missing bearerTokenFile")?;
    // A workspace's session names that workspace's token and no other.
    let names_its_own_token =
        root.is_none_or(|root| token_file == auth::workspace_token_path(root));
    if token_file.parent() != Some(auth::runtime_dir().as_path())
        || !names_its_own_token
        || !auth::owned_by_this_user(token_file)
        || !token_file
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("token-") && s.ends_with(".secret"))
    {
        return Err("invalid token location".to_owned());
    }
    let token =
        fs::read_to_string(token_file).map_err(|e| format!("could not read token file: {e}"))?;
    let token = token.trim();
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid bearer token".to_owned());
    }
    Ok(token.to_owned())
}

fn endpoint(session: &Value) -> Result<Endpoint, String> {
    if let Some(socket) = session.get("unixSocket").and_then(Value::as_str) {
        let path = Path::new(socket);
        let dir = path.parent().ok_or("missing socket directory")?;
        if dir.parent() != Some(auth::runtime_dir().as_path())
            || !path.ends_with("mcp.sock")
            || !dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with("s-"))
        {
            return Err("invalid MCP socket location".to_owned());
        }
        return Ok(Endpoint::Socket(path.to_owned()));
    }
    session
        .get("httpEndpoint")
        .and_then(Value::as_str)
        .ok_or("missing MCP endpoint")?
        .strip_prefix("http://")
        .and_then(|url| url.strip_suffix("/mcp"))
        .and_then(|addr| addr.parse::<SocketAddr>().ok())
        .filter(|addr| addr.ip().is_loopback())
        .map(Endpoint::Loopback)
        .ok_or_else(|| "expected a loopback HTTP MCP endpoint".to_owned())
}

impl Session {
    async fn post(&self, body: &str) -> Result<(u16, String), Failure> {
        let unreachable = Failure::NotConnected;
        match &self.endpoint {
            Endpoint::Socket(path) => {
                // Checked at each use: the token goes to whoever listens here.
                let ours = path.parent().is_some_and(auth::owned_by_this_user)
                    && auth::owned_by_this_user(path);
                if !ours && fs::symlink_metadata(path).is_ok() {
                    return Err(unreachable("invalid MCP socket location".to_owned()));
                }
                let stream = UnixStream::connect(path)
                    .await
                    .map_err(|e| unreachable(format!("failed to connect to MCP socket: {e}")))?;
                self.post_to(stream, "localhost", body).await
            }
            Endpoint::Loopback(addr) => {
                let stream = TcpStream::connect(addr)
                    .await
                    .map_err(|e| unreachable(format!("failed to connect to {addr}: {e}")))?;
                self.post_to(stream, &addr.to_string(), body).await
            }
        }
    }

    async fn post_to(
        &self,
        mut stream: impl AsyncRead + AsyncWrite + Unpin,
        host_port: &str,
        body: &str,
    ) -> Result<(u16, String), Failure> {
        let interrupted = |e: io::Error| Failure::Interrupted(e.to_string());
        let req = format!(
            "POST /mcp HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nMCP-Protocol-Version: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.token,
            nitpick_proto::constants::MCP_VERSION_2026_07_28,
            body.len()
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(interrupted)?;
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).await.map_err(interrupted)?;
        if resp.is_empty() {
            return Err(Failure::Interrupted(
                "nitpickd stopped before it answered".to_owned(),
            ));
        }
        let raw = String::from_utf8_lossy(&resp);
        let status = raw
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or_else(|| {
                Failure::Interrupted("malformed HTTP response from nitpickd".to_owned())
            })?;
        Ok((
            status,
            raw.split_once("\r\n\r\n").map_or("", |(_, b)| b).to_owned(),
        ))
    }
}

/// The daemon of one workspace, over its restarts: each start has a socket
/// and a token of its own, so the session is read again when the one in hand
/// no longer works.
#[derive(Debug)]
pub(crate) struct Daemon {
    root: Option<PathBuf>,
    session: Mutex<Arc<Session>>,
}

impl Daemon {
    pub(crate) fn find(root: Option<PathBuf>) -> Result<Self, String> {
        let session = read_session(root.as_deref())?;
        Ok(Self {
            root,
            session: Mutex::new(Arc::new(session)),
        })
    }

    /// Sends one JSON-RPC message and returns the reply's text, or why there
    /// is none. A message the daemon may have read is never sent twice.
    pub(crate) async fn ask(&self, message: &str) -> Result<String, String> {
        let session = Arc::clone(&self.session.lock().unwrap_or_else(PoisonError::into_inner));
        let mut answer = session.post(message).await;
        if matches!(answer, Err(Failure::NotConnected(_)) | Ok((401, _))) {
            let fresh = Arc::new(read_session(self.root.as_deref())?);
            *self.session.lock().unwrap_or_else(PoisonError::into_inner) = Arc::clone(&fresh);
            answer = fresh.post(message).await;
        }
        match answer {
            Ok((200..=299, body)) if !body.trim().is_empty() => Ok(body),
            Ok((200, _)) => Err("empty response from nitpickd".to_owned()),
            // A notification: it was taken and has no reply.
            Ok((202 | 204, _)) => Ok(String::new()),
            Ok((status, body)) => {
                // A refusal written as a JSON-RPC reply is the reply.
                if serde_json::from_str::<Value>(&body).is_ok_and(|v| v["jsonrpc"].is_string()) {
                    return Ok(body);
                }
                let detail = body.trim().chars().take(300).collect::<String>();
                Err(format!("nitpickd answered HTTP {status}: {detail}"))
            }
            Err(Failure::NotConnected(why)) => {
                Err(format!("{why}; start nitpickd for this workspace"))
            }
            Err(Failure::Interrupted(why)) => Err(why),
        }
    }
}
