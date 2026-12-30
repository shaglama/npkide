//! Workbench-only integrated PTY terminal sessions over WebSocket.
//!
//! Security model:
//! - Session creation, listing, re-attachment ticket issuance, and termination
//!   all live behind `check_page` (requiring the per-start workbench token and
//!   matching workspace tag) and are never exposed to MCP clients or the UDS
//!   socket.
//! - The WebSocket upgrade endpoint (`GET /api/workbench/terminal/ws/:id`) sits
//!   behind `loopback_only` (validating Host and Origin) and authenticates with
//!   a constant-time verified, single-use, 30-second TTL ticket issued by the
//!   authenticated POST routes.
//!
//! A shell runs until it ends, the person kills it or `nitpickd` stops. The
//! page shows one at a time, and the others go on with what they were told.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc as sync_mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{broadcast, mpsc};

use crate::auth::{generate_ephemeral_token_hex, verify_token_constant_time};
use crate::transport::AppState;

const MAX_SESSIONS: usize = 8;
const MAX_SCROLLBACK_BYTES: usize = 256 * 1024;
const TICKET_TTL: Duration = Duration::from_secs(30);
/// How long a shell that has ended is listed once its end was shown.
const EXITED_DETACHED_TTL: Duration = Duration::from_secs(60);
/// What a program has to end by itself when its shell is killed.
const HANGUP_GRACE: Duration = Duration::from_millis(400);
/// What a shell that has ended may still have written.
const LAST_OUTPUT: Duration = Duration::from_millis(250);
const DEFAULT_COLS: u16 = 80;
const DEFAULT_ROWS: u16 = 24;

fn clamp_cols(cols: u16) -> u16 {
    cols.clamp(20, 400)
}

fn clamp_rows(rows: u16) -> u16 {
    rows.clamp(5, 120)
}

fn resolve_shell() -> String {
    if let Ok(sh) = std::env::var("SHELL") {
        let trimmed = sh.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_file() {
            return trimmed.to_owned();
        }
    }
    for candidate in ["/bin/bash", "/usr/bin/bash", "/bin/sh"] {
        if Path::new(candidate).is_file() {
            return candidate.to_owned();
        }
    }
    "/bin/sh".to_owned()
}

#[derive(Clone, Debug)]
enum TerminalEvent {
    Data(Bytes),
    Exit(Option<i32>),
    Superseded(u64),
}

#[derive(Debug)]
struct PendingTicket {
    token: String,
    expires: Instant,
}

#[derive(Debug)]
struct OutputState {
    scrollback: VecDeque<u8>,
    exited: Option<Option<i32>>,
}

struct TerminalSession {
    id: String,
    shell: String,
    cwd: PathBuf,
    size: Mutex<(u16, u16)>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    input_tx: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    killer: Mutex<Option<Box<dyn ChildKiller + Send + Sync>>>,
    /// The shell, which leads its own process group.
    pid: Option<u32>,
    /// The shell has ended, and its number may be another program's by now.
    ended: AtomicBool,
    /// A page was told that it has ended.
    end_shown: AtomicBool,
    output: Mutex<OutputState>,
    output_tx: broadcast::Sender<TerminalEvent>,
    ticket: Mutex<Option<PendingTicket>>,
    detached_since: Mutex<Option<Instant>>,
    conn_seq: AtomicU64,
}

impl std::fmt::Debug for TerminalSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalSession")
            .field("id", &self.id)
            .field("shell", &self.shell)
            .field("cwd", &self.cwd)
            .finish()
    }
}

impl TerminalSession {
    fn info(&self) -> SessionInfo {
        let (cols, rows) = self
            .size
            .lock()
            .map(|g| *g)
            .unwrap_or((DEFAULT_COLS, DEFAULT_ROWS));
        let exited = self.output.lock().ok().and_then(|o| o.exited);
        SessionInfo {
            session_id: self.id.clone(),
            shell: self.shell.clone(),
            cwd: self.cwd.display().to_string(),
            cols,
            rows,
            exited: exited.is_some(),
            exit_code: exited.flatten(),
        }
    }

    fn issue_ticket(&self) -> Result<String, String> {
        let token = generate_ephemeral_token_hex().map_err(|e| e.to_string())?;
        if let Ok(mut slot) = self.ticket.lock() {
            *slot = Some(PendingTicket {
                token: token.clone(),
                expires: Instant::now() + TICKET_TTL,
            });
        }
        Ok(token)
    }

    fn take_ticket(&self, presented: Option<&str>) -> bool {
        let Ok(mut slot) = self.ticket.lock() else {
            return false;
        };
        let Some(pending) = slot.as_ref() else {
            return false;
        };
        if Instant::now() > pending.expires {
            *slot = None;
            return false;
        }
        if !verify_token_constant_time(presented, &pending.token) {
            return false;
        }
        // Single-use: consume immediately once matched.
        *slot = None;
        true
    }

    fn resize(&self, cols: u16, rows: u16) {
        let cols = clamp_cols(cols);
        let rows = clamp_rows(rows);
        if let Ok(mut sz) = self.size.lock() {
            *sz = (cols, rows);
        }
        if let Ok(master) = self.master.lock() {
            let _ = master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
    }

    /// What was printed so far, whether the shell has ended, and what follows.
    fn subscribe_with_backlog(
        &self,
    ) -> (
        Bytes,
        Option<Option<i32>>,
        broadcast::Receiver<TerminalEvent>,
    ) {
        match self.output.lock() {
            Ok(out) => {
                let mut buf = Vec::with_capacity(out.scrollback.len());
                let (a, b) = out.scrollback.as_slices();
                buf.extend_from_slice(a);
                buf.extend_from_slice(b);
                // Its beginning was dropped, maybe in the middle of a character
                // or of a control sequence.
                if buf.len() >= MAX_SCROLLBACK_BYTES {
                    if let Some(end) = buf.iter().position(|&b| b == b'\n') {
                        buf.drain(..=end);
                    }
                }
                (Bytes::from(buf), out.exited, self.output_tx.subscribe())
            }
            Err(_) => (Bytes::new(), None, self.output_tx.subscribe()),
        }
    }

    fn input_sender(&self) -> Option<mpsc::Sender<Vec<u8>>> {
        self.input_tx.lock().ok().and_then(|g| g.clone())
    }

    fn is_expired(&self, now: Instant) -> bool {
        let detached = self.detached_since.lock().ok().and_then(|g| *g);
        detached.is_some_and(|since| {
            self.end_shown.load(Ordering::SeqCst)
                && now.saturating_duration_since(since) >= EXITED_DETACHED_TTL
        })
    }

    /// The process groups of the shell and of the program in front, which has
    /// one of its own.
    #[cfg(unix)]
    fn groups(&self) -> Vec<rustix::process::Pid> {
        if self.ended.load(Ordering::SeqCst) {
            return Vec::new();
        }
        let shell = self.pid.and_then(|pid| i32::try_from(pid).ok());
        let front = self
            .master
            .lock()
            .ok()
            .and_then(|m| m.process_group_leader());
        let mut groups: Vec<_> = [front, shell]
            .into_iter()
            .flatten()
            .filter_map(rustix::process::Pid::from_raw)
            .collect();
        groups.dedup();
        groups
    }

    /// Hangs up, as a terminal window that is closed does, and ends what does
    /// not mind that after a moment. A job that was sent to the background with
    /// `nohup` goes on.
    fn kill(session: &Arc<Self>) {
        session.detach();
        #[cfg(unix)]
        {
            use rustix::process::{kill_process_group, test_kill_process_group, Signal};
            let mut live = session.groups();
            for group in &live {
                let _ = kill_process_group(*group, Signal::HUP);
            }
            if live.is_empty() {
                session.force_kill();
                return;
            }
            let session = Arc::clone(session);
            let _ = std::thread::Builder::new()
                .name("pty-end".to_owned())
                .spawn(move || {
                    let since = Instant::now();
                    while !live.is_empty() && since.elapsed() < HANGUP_GRACE {
                        std::thread::sleep(Duration::from_millis(10));
                        live.retain(|group| test_kill_process_group(*group).is_ok());
                    }
                    for group in &live {
                        let _ = kill_process_group(*group, Signal::KILL);
                    }
                    session.force_kill();
                });
        }
        #[cfg(not(unix))]
        session.force_kill();
    }

    fn terminate(&self) {
        self.detach();
        self.force_kill();
    }

    fn detach(&self) {
        // Close stdin writer channel so the writer thread exits cleanly.
        if let Ok(mut tx) = self.input_tx.lock() {
            *tx = None;
        }
        if let Ok(mut slot) = self.ticket.lock() {
            *slot = None;
        }
        // Wake any connected WebSocket so it closes promptly.
        let seq = self.conn_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.output_tx.send(TerminalEvent::Superseded(seq));
    }

    fn force_kill(&self) {
        if let Ok(mut killer) = self.killer.lock() {
            if let Some(mut k) = killer.take() {
                if !self.ended.load(Ordering::SeqCst) {
                    let _ = k.kill();
                }
            }
        }
    }
}

/// Manages active PTY terminal sessions for one workspace daemon.
pub struct TerminalManager {
    workspace_root: PathBuf,
    sessions: Mutex<BTreeMap<String, Arc<TerminalSession>>>,
}

impl std::fmt::Debug for TerminalManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.sessions.lock().map(|s| s.len()).unwrap_or(0);
        f.debug_struct("TerminalManager")
            .field("workspace", &self.workspace_root)
            .field("sessions", &count)
            .finish()
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

impl TerminalManager {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root,
            sessions: Mutex::new(BTreeMap::new()),
        }
    }

    /// Ends every running shell, and returns once they have (called on daemon
    /// shutdown).
    pub fn shutdown_all(&self) {
        let all: Vec<Arc<TerminalSession>> = self
            .sessions
            .lock()
            .map(|mut map| {
                let drained = map.values().cloned().collect();
                map.clear();
                drained
            })
            .unwrap_or_default();
        for session in &all {
            session.detach();
        }
        #[cfg(unix)]
        {
            use rustix::process::{kill_process_group, test_kill_process_group, Signal};
            let mut live: Vec<_> = all.iter().flat_map(|s| s.groups()).collect();
            live.sort_unstable_by_key(|p| p.as_raw_nonzero());
            live.dedup();
            for group in &live {
                let _ = kill_process_group(*group, Signal::HUP);
            }
            // A group is gone when there is nobody in it to send a signal to;
            // drop it promptly so a reaped PGID is never SIGKILLed later.
            let since = Instant::now();
            while !live.is_empty() && since.elapsed() < HANGUP_GRACE {
                std::thread::sleep(Duration::from_millis(10));
                live.retain(|group| test_kill_process_group(*group).is_ok());
            }
            for group in &live {
                let _ = kill_process_group(*group, Signal::KILL);
            }
        }
        for session in all {
            session.force_kill();
        }
    }

    fn reap_stale(&self) {
        let now = Instant::now();
        let expired: Vec<Arc<TerminalSession>> = self
            .sessions
            .lock()
            .map(|mut map| {
                let keys: Vec<String> = map
                    .iter()
                    .filter(|(_, s)| s.is_expired(now))
                    .map(|(k, _)| k.clone())
                    .collect();
                keys.into_iter().filter_map(|k| map.remove(&k)).collect()
            })
            .unwrap_or_default();
        for session in expired {
            session.terminate();
        }
    }

    fn list(&self) -> Vec<SessionInfo> {
        self.reap_stale();
        self.sessions
            .lock()
            .map(|map| map.values().map(|s| s.info()).collect())
            .unwrap_or_default()
    }

    fn get(&self, id: &str) -> Option<Arc<TerminalSession>> {
        self.reap_stale();
        self.sessions
            .lock()
            .ok()
            .and_then(|map| map.get(id).cloned())
    }

    fn create(&self, cols: u16, rows: u16) -> Result<(SessionInfo, String), (StatusCode, String)> {
        self.reap_stale();
        let current_len = self.sessions.lock().map(|m| m.len()).unwrap_or(0);
        if current_len >= MAX_SESSIONS {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                format!("At most {MAX_SESSIONS} terminal sessions may be open at once."),
            ));
        }

        let cols = clamp_cols(cols);
        let rows = clamp_rows(rows);
        let shell = resolve_shell();
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Could not allocate PTY: {e}"),
                )
            })?;

        let mut cmd = CommandBuilder::new(&shell);
        cmd.cwd(&self.workspace_root);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("NITPICK_WORKSPACE", &self.workspace_root);
        cmd.env_remove("NITPICKD_UI_TOKEN");

        let mut child = pair.slave.spawn_command(cmd).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Could not start shell {shell}: {e}"),
            )
        })?;
        // Drop slave immediately in parent so master receives EOF/EIO on child exit.
        drop(pair.slave);

        let killer = child.clone_killer();
        let pid = child.process_id();
        let mut reader = pair.master.try_clone_reader().map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Could not read PTY output: {e}"),
            )
        })?;
        let mut writer = pair.master.take_writer().map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Could not write PTY input: {e}"),
            )
        })?;

        let id = generate_ephemeral_token_hex()
            .map(|h| h[..24].to_owned())
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let (output_tx, _) = broadcast::channel::<TerminalEvent>(256);
        let (input_tx, mut input_rx) = mpsc::channel::<Vec<u8>>(256);

        let session = Arc::new(TerminalSession {
            id: id.clone(),
            shell,
            cwd: self.workspace_root.clone(),
            size: Mutex::new((cols, rows)),
            master: Mutex::new(pair.master),
            input_tx: Mutex::new(Some(input_tx)),
            killer: Mutex::new(Some(killer)),
            pid,
            ended: AtomicBool::new(false),
            end_shown: AtomicBool::new(false),
            output: Mutex::new(OutputState {
                scrollback: VecDeque::new(),
                exited: None,
            }),
            output_tx,
            ticket: Mutex::new(None),
            detached_since: Mutex::new(Some(Instant::now())),
            conn_seq: AtomicU64::new(0),
        });

        let ticket = session
            .issue_ticket()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

        // Dedicated writer thread: preserves strict FIFO write ordering without
        // blocking the async Tokio runtime.
        let _ = std::thread::Builder::new()
            .name(format!("pty-in-{}", &id[..8]))
            .spawn(move || {
                while let Some(chunk) = input_rx.blocking_recv() {
                    if writer.write_all(&chunk).is_err() || writer.flush().is_err() {
                        break;
                    }
                }
            });

        // Dedicated reader thread: pushes bytes into scrollback and live
        // broadcast under one lock so attach never drops or duplicates data.
        // It drops `all_read` when nobody has the terminal open any more.
        let (all_read, read_up) = sync_mpsc::channel::<()>();
        let session_bg = Arc::clone(&session);
        let _ = std::thread::Builder::new()
            .name(format!("pty-out-{}", &id[..8]))
            .spawn(move || {
                let _all_read = all_read;
                let mut buf = [0u8; 4096];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let bytes = Bytes::copy_from_slice(&buf[..n]);
                            if let Ok(mut out) = session_bg.output.lock() {
                                for &b in &buf[..n] {
                                    if out.scrollback.len() >= MAX_SCROLLBACK_BYTES {
                                        out.scrollback.pop_front();
                                    }
                                    out.scrollback.push_back(b);
                                }
                                let _ = session_bg.output_tx.send(TerminalEvent::Data(bytes));
                            }
                        }
                    }
                }
            });

        // A job that the shell left in the background can have the terminal
        // open for long, so the end of the output is not the end of the shell.
        let session_bg = Arc::clone(&session);
        let _ = std::thread::Builder::new()
            .name(format!("pty-wait-{}", &id[..8]))
            .spawn(move || {
                let exit_code = child
                    .wait()
                    .ok()
                    .and_then(|st| i32::try_from(st.exit_code()).ok());
                session_bg.ended.store(true, Ordering::SeqCst);
                let _ = read_up.recv_timeout(LAST_OUTPUT);
                if let Ok(mut killer) = session_bg.killer.lock() {
                    *killer = None;
                }
                if let Ok(mut tx) = session_bg.input_tx.lock() {
                    *tx = None;
                }
                if let Ok(mut out) = session_bg.output.lock() {
                    out.exited = Some(exit_code);
                    let _ = session_bg.output_tx.send(TerminalEvent::Exit(exit_code));
                }
            });

        if let Ok(mut map) = self.sessions.lock() {
            if map.len() >= MAX_SESSIONS {
                TerminalSession::kill(&session);
                return Err((
                    StatusCode::TOO_MANY_REQUESTS,
                    format!("At most {MAX_SESSIONS} terminal sessions may be open at once."),
                ));
            }
            map.insert(id, Arc::clone(&session));
        }

        Ok((session.info(), ticket))
    }

    fn delete(&self, id: &str) -> bool {
        let removed = self.sessions.lock().ok().and_then(|mut map| map.remove(id));
        match removed {
            Some(session) => {
                TerminalSession::kill(&session);
                true
            }
            None => false,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionInfo {
    session_id: String,
    shell: String,
    cwd: String,
    cols: u16,
    rows: u16,
    exited: bool,
    exit_code: Option<i32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreateTerminalReq {
    #[serde(default)]
    cols: Option<u16>,
    #[serde(default)]
    rows: Option<u16>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct WsTicketQuery {
    ticket: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ClientMsg {
    Input { data: String },
    Resize { cols: u16, rows: u16 },
    Ping,
}

fn fail(status: StatusCode, error: impl Into<String>) -> Response {
    (status, Json(json!({ "error": error.into() }))).into_response()
}

pub(crate) async fn api_list_sessions(State(state): State<AppState>) -> Response {
    let sessions = state.terminal.list();
    Json(json!({ "sessions": sessions })).into_response()
}

pub(crate) async fn api_create_session(
    State(state): State<AppState>,
    body: Option<Json<CreateTerminalReq>>,
) -> Response {
    let req = body.map(|b| b.0);
    let cols = req.as_ref().and_then(|r| r.cols).unwrap_or(DEFAULT_COLS);
    let rows = req.as_ref().and_then(|r| r.rows).unwrap_or(DEFAULT_ROWS);
    let mgr = Arc::clone(&state.terminal);
    match tokio::task::spawn_blocking(move || mgr.create(cols, rows)).await {
        Ok(Ok((info, ticket))) => Json(json!({
            "sessionId": info.session_id,
            "ticket": ticket,
            "shell": info.shell,
            "cwd": info.cwd,
            "cols": info.cols,
            "rows": info.rows,
            "exited": info.exited,
            "exitCode": info.exit_code,
        }))
        .into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub(crate) async fn api_attach_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some(session) = state.terminal.get(&id) else {
        return fail(StatusCode::NOT_FOUND, "Terminal session not found");
    };
    match session.issue_ticket() {
        Ok(ticket) => {
            let info = session.info();
            Json(json!({
                "sessionId": info.session_id,
                "ticket": ticket,
                "shell": info.shell,
                "cwd": info.cwd,
                "cols": info.cols,
                "rows": info.rows,
                "exited": info.exited,
                "exitCode": info.exit_code,
            }))
            .into_response()
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub(crate) async fn api_delete_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if state.terminal.delete(&id) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        fail(StatusCode::NOT_FOUND, "Terminal session not found")
    }
}

pub(crate) async fn api_terminal_ws(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<WsTicketQuery>,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    let Some(session) = state.terminal.get(&id) else {
        return fail(
            StatusCode::UNAUTHORIZED,
            "Invalid or expired terminal ticket",
        );
    };
    if !session.take_ticket(query.ticket.as_deref()) {
        return fail(
            StatusCode::UNAUTHORIZED,
            "Invalid or expired terminal ticket",
        );
    }
    match ws {
        Ok(upgrade) => upgrade.on_upgrade(move |socket| drive_terminal_ws(socket, session)),
        Err(rejection) => rejection.into_response(),
    }
}

/// Sends all that was printed so far, for a page that begins anew: when it
/// attaches, and when it could not keep up. The page must not let a question in
/// it, such as one for the place of the cursor, be answered a second time.
async fn replay(
    socket: &mut WebSocket,
    session: &TerminalSession,
) -> Result<broadcast::Receiver<TerminalEvent>, axum::Error> {
    let (backlog, exited, rx) = session.subscribe_with_backlog();
    let note = json!({ "type": "replay" }).to_string();
    socket.send(Message::Text(note)).await?;
    socket.send(Message::Binary(backlog.to_vec())).await?;
    if let Some(code) = exited {
        send_exit(socket, session, code).await?;
    }
    Ok(rx)
}

async fn send_exit(
    socket: &mut WebSocket,
    session: &TerminalSession,
    code: Option<i32>,
) -> Result<(), axum::Error> {
    let note = json!({ "type": "exit", "code": code }).to_string();
    socket.send(Message::Text(note)).await?;
    session.end_shown.store(true, Ordering::SeqCst);
    Ok(())
}

async fn drive_terminal_ws(mut socket: WebSocket, session: Arc<TerminalSession>) {
    let my_seq = session.conn_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = session.output_tx.send(TerminalEvent::Superseded(my_seq));
    if let Ok(mut det) = session.detached_since.lock() {
        *det = None;
    }

    let Ok(mut rx) = replay(&mut socket, &session).await else {
        mark_detached(&session, my_seq);
        return;
    };

    let input_tx = session.input_sender();

    loop {
        tokio::select! {
            event = rx.recv() => {
                match event {
                    Ok(TerminalEvent::Data(bytes)) => {
                        if socket.send(Message::Binary(bytes.to_vec())).await.is_err() {
                            break;
                        }
                    }
                    Ok(TerminalEvent::Exit(code)) => {
                        if send_exit(&mut socket, &session, code).await.is_err() {
                            break;
                        }
                    }
                    Ok(TerminalEvent::Superseded(seq)) => {
                        if seq > my_seq {
                            let _ = socket.send(Message::Close(None)).await;
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // What it missed may also say that another page took over.
                        if session.conn_seq.load(Ordering::SeqCst) > my_seq {
                            let _ = socket.send(Message::Close(None)).await;
                            break;
                        }
                        match replay(&mut socket, &session).await {
                            Ok(newer) => rx = newer,
                            Err(_) => break,
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Some(tx) = &input_tx {
                            if !bytes.is_empty() {
                                let _ = tx.send(bytes).await;
                            }
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(msg) = serde_json::from_str::<ClientMsg>(&text) {
                            match msg {
                                ClientMsg::Input { data } => {
                                    if let Some(tx) = &input_tx {
                                        if !data.is_empty() {
                                            let _ = tx.send(data.into_bytes()).await;
                                        }
                                    }
                                }
                                ClientMsg::Resize { cols, rows } => {
                                    session.resize(cols, rows);
                                }
                                ClientMsg::Ping => {
                                    let _ = socket.send(Message::Text(json!({ "type": "pong" }).to_string())).await;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                }
            }
        }
    }

    mark_detached(&session, my_seq);
}

fn mark_detached(session: &TerminalSession, my_seq: u64) {
    if session.conn_seq.load(Ordering::SeqCst) == my_seq {
        if let Ok(mut det) = session.detached_since.lock() {
            *det = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{timeout, Duration};

    #[tokio::test]
    async fn pty_session_runs_commands_in_workspace_resizes_replays_scrollback_and_exits(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mgr = TerminalManager::new(root.clone());

        let (info, ticket) = mgr
            .create(80, 24)
            .map_err(|(st, msg)| format!("{st}: {msg}"))?;
        let session = mgr.get(&info.session_id).ok_or("created session missing")?;

        // Single-use ticket validates once and rejects replay.
        assert!(session.take_ticket(Some(&ticket)));
        assert!(!session.take_ticket(Some(&ticket)));

        // Resize updates tracked dimensions cleanly.
        session.resize(110, 32);
        let updated = session.info();
        assert_eq!((updated.cols, updated.rows), (110, 32));

        let (_, _, mut rx) = session.subscribe_with_backlog();
        let tx = session.input_sender().ok_or("missing input sender")?;
        // Verify cwd, echo marker, absence of NITPICKD_UI_TOKEN, and exit 0.
        let cmd = b"pwd; echo __NPK_TERM_OK__:${NITPICKD_UI_TOKEN:-UNSET}; exit 0\n";
        tx.send(cmd.to_vec()).await?;

        let mut collected = Vec::new();
        let mut exit_code: Option<Option<i32>> = None;
        timeout(Duration::from_secs(10), async {
            while exit_code.is_none() {
                match rx.recv().await {
                    Ok(TerminalEvent::Data(bytes)) => collected.extend_from_slice(&bytes),
                    Ok(TerminalEvent::Exit(code)) => exit_code = Some(code),
                    Ok(TerminalEvent::Superseded(_)) => break,
                    Err(_) => break,
                }
            }
        })
        .await?;

        let output = String::from_utf8_lossy(&collected);
        assert!(
            output.contains(&root.display().to_string()),
            "expected workspace cwd {} in PTY output: {output}",
            root.display()
        );
        assert!(
            output.contains("__NPK_TERM_OK__:UNSET"),
            "expected command output without UI token in PTY output: {output}"
        );
        assert_eq!(exit_code, Some(Some(0)));

        // Scrollback replay preserves output for reattaching clients.
        let (backlog, exited, _) = session.subscribe_with_backlog();
        let backlog_text = String::from_utf8_lossy(&backlog);
        assert!(backlog_text.contains("__NPK_TERM_OK__:UNSET"));
        assert_eq!(exited, Some(Some(0)));

        mgr.shutdown_all();
        assert!(mgr.list().is_empty());
        Ok(())
    }

    type Tested = Result<(), Box<dyn std::error::Error>>;

    fn started(mgr: &TerminalManager) -> Result<Arc<TerminalSession>, Box<dyn std::error::Error>> {
        let (info, _) = mgr
            .create(80, 24)
            .map_err(|(st, msg)| format!("{st}: {msg}"))?;
        Ok(mgr.get(&info.session_id).ok_or("no session")?)
    }

    /// Types a command and waits until the shell has printed `sign`, which must
    /// not be in the command as it is typed.
    async fn run(session: &TerminalSession, command: &str, sign: &str) -> Tested {
        let (_, _, mut rx) = session.subscribe_with_backlog();
        let tx = session.input_sender().ok_or("no input")?;
        tx.send(format!("{command}\n").into_bytes()).await?;
        let mut seen = Vec::new();
        timeout(Duration::from_secs(20), async {
            while !String::from_utf8_lossy(&seen).contains(sign) {
                if let Ok(TerminalEvent::Data(bytes)) = rx.recv().await {
                    seen.extend_from_slice(&bytes);
                }
            }
        })
        .await?;
        Ok(())
    }

    /// Only one shell is shown at a time. The others went five minutes after
    /// they were left, with whatever ran in them.
    #[tokio::test]
    async fn a_shell_out_of_view_goes_on() -> Tested {
        let dir = tempfile::tempdir()?;
        let mgr = TerminalManager::new(dir.path().canonicalize()?);
        let session = started(&mgr)?;
        let long_ago = Instant::now()
            .checked_sub(Duration::from_secs(3600))
            .ok_or("this machine was just started")?;
        let leave = || {
            if let Ok(mut since) = session.detached_since.lock() {
                *since = Some(long_ago);
            }
        };
        leave();
        assert_eq!(mgr.list().len(), 1);

        // One that ended meanwhile is there until its end was shown.
        let (_, _, mut rx) = session.subscribe_with_backlog();
        let tx = session.input_sender().ok_or("no input")?;
        tx.send(b"exit 3\n".to_vec()).await?;
        timeout(Duration::from_secs(20), async {
            while !matches!(rx.recv().await, Ok(TerminalEvent::Exit(Some(3)))) {}
        })
        .await?;
        leave();
        assert_eq!(mgr.list().len(), 1);
        session.end_shown.store(true, Ordering::SeqCst);
        assert_eq!(mgr.list().len(), 0);
        Ok(())
    }

    /// The end of the shell was told only once every job had closed the
    /// terminal.
    #[tokio::test]
    async fn a_shell_ends_though_a_job_goes_on() -> Tested {
        let dir = tempfile::tempdir()?;
        let mgr = TerminalManager::new(dir.path().canonicalize()?);
        let session = started(&mgr)?;
        let (_, _, mut rx) = session.subscribe_with_backlog();
        let tx = session.input_sender().ok_or("no input")?;
        let begun = Instant::now();
        tx.send(b"nohup sleep 30 2>&1 & exit 5\n".to_vec()).await?;
        timeout(Duration::from_secs(20), async {
            while !matches!(rx.recv().await, Ok(TerminalEvent::Exit(Some(5)))) {}
        })
        .await
        .map_err(|_| format!("no end after {:?}", begun.elapsed()))?;
        Ok(())
    }

    /// A program that does not mind a hangup outlived Kill, and `nitpickd`.
    #[cfg(unix)]
    #[tokio::test]
    async fn no_program_in_front_outlives_its_shell() -> Tested {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mgr = TerminalManager::new(root.clone());
        let stubborn = "sh -c 'trap \"\" HUP; echo $$ > pid; echo rea\"\"dy; sleep 60; sleep 60'";
        for by_shutdown in [false, true] {
            let session = started(&mgr)?;
            run(&session, stubborn, "ready").await?;
            let pid: i32 = std::fs::read_to_string(root.join("pid"))?.trim().parse()?;
            let pid = rustix::process::Pid::from_raw(pid).ok_or("no pid")?;
            assert!(rustix::process::test_kill_process(pid).is_ok());
            if by_shutdown {
                mgr.shutdown_all();
            } else {
                assert!(mgr.delete(&session.id));
            }
            let since = Instant::now();
            while rustix::process::test_kill_process(pid).is_ok() {
                assert!(
                    since.elapsed() < Duration::from_secs(10),
                    "still there, by_shutdown: {by_shutdown}"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn kill_gives_shell_sighup_grace_period() -> Tested {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mgr = TerminalManager::new(root.clone());
        let session = started(&mgr)?;
        // Replace the shell itself with one that handles HUP after a short pause.
        let cmd = "exec sh -c 'trap \"sleep 0.1; echo done > hup_ok; exit 0\" HUP; echo rea\"\"dy; sleep 60 & wait'";
        run(&session, cmd, "ready").await?;
        assert!(mgr.delete(&session.id));
        let since = Instant::now();
        while !root.join("hup_ok").exists() && since.elapsed() < Duration::from_secs(2) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            root.join("hup_ok").exists(),
            "shell was SIGKILLed before its SIGHUP handler could finish"
        );
        Ok(())
    }
}
