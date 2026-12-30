use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use nitpick_borrow::BorrowAnalyzer;
use nitpick_chat_store::SqliteChatStore;
use nitpick_diffopt::DiffOptRunnerService;
use nitpick_docs_index::OfflineDocsIndex;
use nitpick_failsafe::FailsafeGraphAnalyzer;
use nitpick_fmt::NitpickFormatter;
use nitpick_harness_out::OutboundHarnessService;
use nitpick_hir::WorkspaceManifestService;
use nitpick_limits::LimitRuleAnalyzer;
use nitpick_oracle::NpkcOracle;
use nitpick_pkg::PackageResolverService;
use nitpick_proto::constants::{
    MCP_ERR_UNSUPPORTED_VERSION, MCP_VERSION_2025_11_25, MCP_VERSION_2026_07_28,
};
use nitpick_proto::domain::{
    CompilerDiagnostic, LineColRange, NpkcAnalysisBundle, ShadowWorkspaceSnapshot,
};
use nitpick_proto::error::NitpickProtoError;
use nitpick_proto::ports::{
    BorrowModelPort, DiffOptRunnerPort, DocsIndexPort, FailsafeGraphPort, FormatterPort,
    LimitRulePort, OutboundHarnessPort, PackageResolverPort, SyntaxEnginePort, WorkbenchBridgePort,
    WorkspaceManifestPort, Z3VerifierPort,
};
use nitpick_syntax::SyntaxEngine;
use nitpick_wb_ipc::{StoredDiffProposal, WorkbenchStateStore};
use nitpick_z3::Z3VerifierService;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{
    generate_ephemeral_token_hex, validate_mcp_header_parity, verify_bearer_constant_time,
    verify_origin_allowed, verify_token_constant_time, workspace_tag, MCP_VERSIONS,
};
use crate::drafts::{Draft, DraftStore};
use crate::names::{api_names, fixes_by_name, range, Asked, Names, Window};
use crate::tools::{
    dispatch_tool_call, get_prompt, list_prompts_payload, list_resource_templates_payload,
    list_resources_payload, list_tools_payload, path_to_file_uri, read_resource,
};

/// Header the workbench UI sends its token in. Deliberately not the MCP
/// bearer: an MCP client must not be able to approve its own diffs.
pub const UI_TOKEN_HEADER: &str = "x-nitpick-ui-token";

/// Names the project that a page of the workbench is of, once the page knows.
pub(crate) const WORKSPACE_HEADER: &str = "x-nitpick-workspace";

#[derive(Clone)]
pub struct AppState {
    pub bearer_token: String,
    pub mcp: nitpick_proto::domain::McpServerConfig,
    /// Token for `/api/workbench/*`, injected into the served `index.html`.
    /// Separate from the MCP bearer so a connected agent cannot approve its
    /// own proposals or write files through the unauthenticated UI routes.
    pub ui_token: String,
    pub ui_dist: Option<PathBuf>,
    pub(crate) state_dir: PathBuf,
    pub syntax: Arc<SyntaxEngine>,
    pub formatter: Arc<NitpickFormatter>,
    pub manifest: Arc<WorkspaceManifestService>,
    pub pkg: Arc<PackageResolverService>,
    pub z3: Arc<Z3VerifierService>,
    pub diffopt: Arc<DiffOptRunnerService>,
    pub docs: Arc<OfflineDocsIndex>,
    pub names: Arc<Names>,
    pub drafts: Arc<DraftStore>,
    pub wb: Arc<WorkbenchStateStore>,
    pub chat: Arc<SqliteChatStore>,
    pub outbound: Arc<OutboundHarnessService>,
    pub terminal: Arc<crate::terminal::TerminalManager>,
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("workspace", &self.wb.workspace_root())
            .finish()
    }
}

impl AppState {
    // An agent can start a thread with a proposal before posting any text.
    pub(crate) fn chat_threads(
        &self,
        proposals: &[StoredDiffProposal],
    ) -> Result<Vec<String>, NitpickProtoError> {
        let mut threads = self.chat.list_threads()?;
        threads.extend(proposals.iter().filter_map(|p| p.request.thread_id.clone()));
        threads.sort();
        threads.dedup();
        Ok(threads)
    }

    /// Builds the state for the project at the given canonical path, keeping
    /// its chat history, proof cache and unsaved texts in the user's state
    /// folder.
    pub fn build(
        workspace_root: PathBuf,
        bearer_token: String,
        ui_dist: Option<PathBuf>,
    ) -> Result<Self, String> {
        // Before the state folder is made for it.
        refuse_wide_workspace(&workspace_root)?;
        let state_dir =
            crate::auth::workspace_state_dir(&workspace_root).map_err(|e| e.to_string())?;
        Self::build_with_state(workspace_root, bearer_token, ui_dist, state_dir)
    }

    /// As [`AppState::build`], with all that is kept in `state_dir`, which
    /// must be outside the checkout.
    pub fn build_with_state(
        workspace_root: PathBuf,
        bearer_token: String,
        ui_dist: Option<PathBuf>,
        state_dir: PathBuf,
    ) -> Result<Self, String> {
        refuse_wide_workspace(&workspace_root)?;
        let docs = OfflineDocsIndex::from_bundled().map_err(|e| e.to_string())?;
        let chat_db = state_dir.join("workbench.sqlite3");
        let z3_db = state_dir.join("z3_cache.sqlite3");
        for subpath in [".nitpick", ".nitpick/ide.toml"] {
            if workspace_root.join(subpath).is_symlink() {
                return Err(format!("linked workbench state path: {subpath}"));
            }
        }
        let z3 = Z3VerifierService::with_cache_file(&z3_db)
            .or_else(|_| Z3VerifierService::in_memory())
            .map_err(|e| e.to_string())?;
        let mcp = WorkspaceManifestService::new()
            .config_for_workspace(&workspace_root)
            .map_err(|e| e.to_string())?
            .mcp_server;
        let chat = SqliteChatStore::open_file(&chat_db).map_err(|e| e.to_string())?;
        // `NITPICKD_UI_TOKEN` pins the token (local development against the
        // Vite dev server, which serves its own index page); otherwise a
        // fresh random one per daemon start.
        let ui_token = match std::env::var("NITPICKD_UI_TOKEN") {
            Ok(pinned) if !pinned.is_empty() => pinned,
            _ => {
                let mut token = generate_ephemeral_token_hex().map_err(|e| e.to_string())?;
                if token == bearer_token {
                    token = generate_ephemeral_token_hex().map_err(|e| e.to_string())?;
                }
                token
            }
        };
        Ok(Self {
            mcp,
            bearer_token,
            ui_token,
            ui_dist,
            syntax: Arc::new(SyntaxEngine::new()),
            formatter: Arc::new(NitpickFormatter::new()),
            manifest: Arc::new(WorkspaceManifestService::new()),
            pkg: Arc::new(PackageResolverService::new(&workspace_root)),
            z3: Arc::new(z3),
            diffopt: Arc::new(DiffOptRunnerService::new()),
            docs: Arc::new(docs),
            names: Arc::default(),
            drafts: Arc::new(DraftStore::new(&state_dir)),
            state_dir,
            terminal: Arc::new(crate::terminal::TerminalManager::new(
                workspace_root.clone(),
            )),
            wb: Arc::new(WorkbenchStateStore::new(workspace_root)),
            chat: Arc::new(chat),
            outbound: Arc::new(OutboundHarnessService::default()),
        })
    }
}

/// Lets a request of the workbench through when it has the token and is of a
/// page of this project.
async fn check_page(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    match page_refusal(&state, req.headers()) {
        Some(refusal) => refusal,
        None => next.run(req).await,
    }
}

fn page_refusal(state: &AppState, headers: &HeaderMap) -> Option<Response> {
    let header = |name| headers.get(name).and_then(|v| v.to_str().ok());
    if !verify_token_constant_time(header(UI_TOKEN_HEADER), &state.ui_token) {
        let why = json!({ "error": "unauthorized: missing or wrong workbench token" });
        return Some((StatusCode::UNAUTHORIZED, Json(why)).into_response());
    }
    // A page outlives the daemon it came from, and another project's daemon can
    // have its address by then. What the page holds must not be written there.
    let root = state.wb.workspace_root();
    let page_of = header(WORKSPACE_HEADER)?;
    (page_of != workspace_tag(root)).then(|| {
        let root = root.display().to_string();
        let error = format!("This page is of another project. This address now serves {root}.");
        let why = json!({ "error": error, "workspaceRoot": root });
        (StatusCode::PRECONDITION_FAILED, Json(why)).into_response()
    })
}

fn mcp_routes() -> Router<AppState> {
    Router::new().route("/mcp", post(handle_mcp_post).get(handle_mcp_get_405))
}

/// The address to open the workbench at. The token rides in the fragment,
/// which a browser keeps to itself, so the page served at `/` holds no
/// secret. The page keeps the token for its tab and clears the address bar.
pub fn workbench_link(endpoint: &str, ui_token: &str) -> String {
    let mut encoded = String::with_capacity(ui_token.len());
    for byte in ui_token.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("{endpoint}/#token={encoded}")
}

/// The largest request body a route that carries source text accepts.
pub const SOURCE_BODY_LIMIT: usize = 16 * 1024 * 1024;

/// Only MCP is available over the private Unix socket. The UI and its
/// credential must stay on the separate workbench listener.
pub fn socket_router(state: AppState) -> Router {
    mcp_routes()
        .layer(axum::middleware::from_fn(loopback_only))
        .with_state(state)
}

/// Refuses to serve a folder that is no project. The workbench API and an MCP
/// client with the bearer can read any file under `root`, `~/.ssh` included.
/// `root` is canonical.
fn refuse_wide_workspace(root: &Path) -> Result<(), String> {
    match nitpick_hir::too_wide(root) {
        Some(why) => Err(format!(
            "refusing to serve {}: it {why}; open a project folder",
            root.display()
        )),
        None => Ok(()),
    }
}

pub fn build_router(state: AppState) -> Router {
    let mut app = if state.mcp.enabled
        && state.mcp.transport == nitpick_proto::domain::McpTransportMode::UdsAndLoopbackHttp
    {
        mcp_routes()
    } else {
        Router::new().route(
            "/mcp",
            axum::routing::any(|| async { StatusCode::NOT_FOUND }),
        )
    };
    if state.ui_dist.is_some() {
        // Routes that carry a file's text (analysis carries every unsaved
        // module too) take bodies up to SOURCE_BODY_LIMIT, so a file that
        // can be analyzed can also be saved and formatted. The other routes
        // keep the ordinary per-request limit.
        let source_limit = || axum::extract::DefaultBodyLimit::max(SOURCE_BODY_LIMIT);
        let api = Router::new()
            .route("/api/workbench/doctor", get(api_doctor))
            .route(
                "/api/workbench/files",
                get(api_list_files).post(api_watch_files),
            )
            .route(
                "/api/workbench/file",
                get(api_read_file)
                    .post(api_write_file)
                    .layer(source_limit()),
            )
            .route("/api/workbench/fs/mkdir", post(crate::fs_ops::api_mkdir))
            .route("/api/workbench/fs/delete", post(crate::fs_ops::api_delete))
            .route(
                "/api/workbench/fs/rename",
                post(crate::fs_ops::api_rename).layer(source_limit()),
            )
            .route(
                "/api/workbench/drafts",
                get(api_drafts)
                    .post(api_keep_draft)
                    .delete(api_forget_draft)
                    .layer(source_limit()),
            )
            .route(
                "/api/workbench/format",
                post(api_format).layer(source_limit()),
            )
            .route(
                "/api/workbench/hover",
                post(api_hover).layer(source_limit()),
            )
            .route(
                "/api/workbench/names",
                post(api_names).layer(source_limit()),
            )
            .route(
                "/api/workbench/search",
                post(crate::search::api_search).layer(source_limit()),
            )
            .route(
                "/api/workbench/analyze",
                post(api_analyze).layer(source_limit()),
            )
            .route(
                "/api/workbench/proof/:job",
                get(api_proof).delete(cancel_proof),
            )
            .route("/api/workbench/proof/repro", post(api_proof_repro))
            .route(
                "/api/workbench/borrows",
                post(api_borrows).layer(source_limit()),
            )
            .route(
                "/api/workbench/limits/eval",
                post(api_limits_eval).layer(source_limit()),
            )
            .route("/api/workbench/docs", get(api_docs_search))
            .route("/api/workbench/docs/example", get(api_docs_example))
            .route("/api/workbench/docs/section", get(api_docs_section))
            .route("/api/workbench/diffopt", post(api_diffopt))
            .route("/api/workbench/trap", post(api_trap))
            .route("/api/workbench/chat", get(api_chat_get).post(api_chat_post))
            .route(
                "/api/workbench/context",
                get(api_context_get).post(api_context_post),
            )
            .route(
                "/api/workbench/proposals/:id/approve",
                post(api_approve_proposal),
            )
            .route(
                "/api/workbench/proposals/:id/reject",
                post(api_reject_proposal),
            )
            .route(
                "/api/workbench/config",
                get(api_config_get).post(api_config_post),
            )
            .route("/api/workbench/ollama", get(api_ollama_models))
            .route(
                "/api/workbench/terminal/sessions",
                get(crate::terminal::api_list_sessions).post(crate::terminal::api_create_session),
            )
            .route(
                "/api/workbench/terminal/sessions/:id/attach",
                post(crate::terminal::api_attach_session),
            )
            .route(
                "/api/workbench/terminal/sessions/:id",
                axum::routing::delete(crate::terminal::api_delete_session),
            )
            .route(
                "/api/workbench/git/status",
                get(crate::git_ops::api_git_status),
            )
            .route("/api/workbench/git/diff", get(crate::git_ops::api_git_diff))
            .route(
                "/api/workbench/git/stage",
                post(crate::git_ops::api_git_stage),
            )
            .route(
                "/api/workbench/git/unstage",
                post(crate::git_ops::api_git_unstage),
            )
            .route(
                "/api/workbench/git/discard",
                post(crate::git_ops::api_git_discard),
            )
            .route(
                "/api/workbench/git/commit",
                post(crate::git_ops::api_git_commit),
            )
            .route(
                "/api/workbench/git/branch/switch",
                post(crate::git_ops::api_git_switch_branch),
            )
            .route(
                "/api/workbench/git/pull",
                post(crate::git_ops::api_git_pull),
            )
            .route(
                "/api/workbench/git/push",
                post(crate::git_ops::api_git_push),
            )
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                check_page,
            ));
        // WebSocket terminal endpoint authenticates with a single-use ticket
        // issued by the check_page-protected POST routes above (browsers cannot
        // attach custom headers to WebSocket upgrades) and stays behind
        // loopback_only (validating Host and Origin) and ui_dist.is_some().
        let terminal_ws = Router::new().route(
            "/api/workbench/terminal/ws/:id",
            get(crate::terminal::api_terminal_ws),
        );
        app = app.merge(api).merge(terminal_ws).fallback(handle_static_ui);
    }
    app.layer(axum::middleware::from_fn(loopback_only))
        .layer(axum::middleware::from_fn(browser_guards))
        .with_state(state)
}

/// Headers that tell a browser how far to trust what this daemon serves.
///
/// The workbench page carries the token that approves diffs and saves files.
/// Another site cannot read it, but it could show the page inside an
/// invisible frame and get a click on **Approve**; refusing to be framed
/// closes that. `nosniff` keeps a browser from running a workspace file it was
/// sent as plain bytes. Nothing here limits the page's own scripts.
async fn browser_guards(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    use axum::http::HeaderValue;
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    for (name, value) in [
        ("x-frame-options", "DENY"),
        ("content-security-policy", "frame-ancestors 'none'"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    res
}

async fn loopback_only(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let headers = req.headers();
    if headers
        .get("host")
        .is_some_and(|h| !h.to_str().is_ok_and(crate::auth::is_loopback_authority))
        || headers
            .get("origin")
            .is_some_and(|h| !h.to_str().is_ok_and(|o| verify_origin_allowed(Some(o))))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(req).await
}

async fn handle_mcp_get_405() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        "GET /mcp not supported on stateless Streamable HTTP",
    )
        .into_response()
}

async fn handle_mcp_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok());
    if !verify_bearer_constant_time(auth, &state.bearer_token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response();
    }

    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
    let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
    let tool_name = params.get("name").and_then(Value::as_str);

    let proto_hdr = headers
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok());
    let method_hdr = headers.get("mcp-method").and_then(|v| v.to_str().ok());
    let name_hdr = headers.get("mcp-name").and_then(|v| v.to_str().ok());
    if let Err((code, msg)) =
        validate_mcp_header_parity(proto_hdr, method_hdr, name_hdr, method, tool_name)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } })),
        )
            .into_response();
    }

    if method.starts_with("notifications/") && body.get("id").is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    // 2026-07-28 names the version with every request.
    if let Some(asked) = params
        .pointer("/_meta/io.modelcontextprotocol~1protocolVersion")
        .and_then(Value::as_str)
        .filter(|asked| !MCP_VERSIONS.contains(asked))
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "jsonrpc": "2.0", "id": id, "error": {
                "code": MCP_ERR_UNSUPPORTED_VERSION,
                "message": format!("unsupported MCP protocolVersion `{asked}`"),
                "data": { "supported": MCP_VERSIONS, "requested": asked },
            } })),
        )
            .into_response();
    }
    // Older versions settle on one with `initialize`: the client's own when
    // this server has it, else the newest that has this handshake.
    let version = match params.get("protocolVersion").and_then(Value::as_str) {
        None => MCP_VERSION_2026_07_28,
        Some(asked) => MCP_VERSIONS
            .into_iter()
            .find(|known| *known == asked)
            .unwrap_or(MCP_VERSION_2025_11_25),
    };
    let result: Result<Value, (i32, String)> = match method {
        "ping" => Ok(json!({})),
        "server/discover" | "initialize" => Ok(json!({
            "protocolVersion": version,
            "supportedVersions": MCP_VERSIONS,
            "serverInfo": { "name": "nitpickd", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "subscribe": false },
                "prompts": { "listChanged": false }
            }
        })),
        "tools/list" => Ok(list_tools_payload()),
        "tools/call" => {
            let tn = tool_name.unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            dispatch_tool_call(&state, tn, &args).await
        }
        "resources/list" => Ok(list_resources_payload()),
        "resources/templates/list" => Ok(list_resource_templates_payload()),
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            read_resource(&state, uri).await
        }
        "prompts/list" => Ok(list_prompts_payload()),
        "prompts/get" => {
            let pn = params.get("name").and_then(Value::as_str).unwrap_or("");
            get_prompt(pn, params.get("arguments").unwrap_or(&Value::Null))
        }
        _ => Err((-32601, format!("method not found: `{method}`"))),
    };

    match result {
        Ok(res) => (
            StatusCode::OK,
            Json(json!({ "jsonrpc": "2.0", "id": id, "result": res })),
        )
            .into_response(),
        Err((code, msg)) => (
            StatusCode::OK,
            Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } })),
        )
            .into_response(),
    }
}

// --- Local Workbench UI HTTP API (consumed by apps/nitpick-ide & browser preview) ---

async fn api_doctor() -> Response {
    match tokio::task::spawn_blocking(tool_report).await {
        Ok(report) => report.into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("doctor report failed: {e}") })),
        )
            .into_response(),
    }
}

fn tool_report() -> Json<Value> {
    let mut report = serde_json::Map::new();
    for tool in crate::doctor::probe_tools() {
        // Keep the workbench's existing field names independent of the CLI.
        let key = match tool.name {
            "ld.lld" => "ld_lld",
            "lldb-dap" => "lldb_dap",
            "ikos-analyzer" => "ikos_analyzer",
            other => other,
        };
        report.insert(
            key.to_owned(),
            json!({
                "found": tool.found, "ok": tool.working,
                "path": tool.path, "detail": tool.version,
            }),
        );
    }
    Json(Value::Object(report))
}

/// Most files the workbench's file list holds: as many of the project's own
/// kinds, and as many others.
pub(crate) const MAX_LISTED_FILES: usize = 4_000;

/// Most folders the workbench's file list holds.
const MAX_LISTED_DIRS: usize = 2_000;

/// Maximum size of a single file the editor opens over `/api/workbench/file`.
const MAX_EDITOR_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// The project's regular files and folders, sorted, and whether a limit left
/// some out.
///
/// Folders near the top are read first and hidden ones last, so what a limit
/// leaves out is deep down or in a cache, not `src/main.npk`. Nor do pictures
/// and data files, of which there can be thousands, take the place of a
/// `.npk`, `.toml` or `.md` file.
pub(crate) fn list_ws_files(root: &Path, state_dir: &Path) -> (Vec<String>, Vec<String>, bool) {
    const MAX_VISITED: usize = 20_000;
    const MAX_DEPTH: usize = 24;
    let mut files = Vec::new();
    let mut others = 0usize;
    let mut dirs = Vec::new();
    let mut visited = 0usize;
    let mut truncated = false;
    let mut folders = std::collections::VecDeque::from([(root.to_path_buf(), 0usize)]);
    let mut hidden = std::collections::VecDeque::new();
    'folders: while let Some((folder, depth)) = folders.pop_front().or_else(|| hidden.pop_front()) {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        // One folder can hold more entries than are read in all.
        let mut entries: Vec<_> = entries.flatten().take(MAX_VISITED + 1).collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        let tools_own: Vec<bool> = entries
            .iter()
            .map(|entry| {
                let name = entry.file_name();
                let beside = |other: &str| entries.iter().any(|e| e.file_name() == other);
                entry.path() == state_dir
                    || matches!(name.to_str(), Some(".git" | ".nitpick"))
                    || nitpick_hir::is_filled_by_tools(&name.to_string_lossy(), beside)
            })
            .collect();
        for (entry, tools_own) in entries.into_iter().zip(tools_own) {
            if tools_own {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if visited >= MAX_VISITED {
                truncated = true;
                break 'folders;
            }
            visited += 1;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                if let Ok(rel) = path.strip_prefix(root) {
                    if dirs.len() < MAX_LISTED_DIRS {
                        dirs.push(rel.to_string_lossy().replace('\\', "/"));
                    } else {
                        truncated = true;
                    }
                }
                if depth >= MAX_DEPTH {
                    truncated = true;
                } else if name.starts_with('.') || hidden_below(root, &folder) {
                    hidden.push_back((path, depth + 1));
                } else {
                    folders.push_back((path, depth + 1));
                }
            } else if kind.is_file() {
                let kind = path.extension().and_then(|s| s.to_str());
                if matches!(kind, Some("npk" | "toml" | "md")) {
                    if files.len() - others >= MAX_LISTED_FILES {
                        truncated = true;
                        if others >= MAX_LISTED_FILES && dirs.len() >= MAX_LISTED_DIRS {
                            break 'folders;
                        }
                        continue;
                    }
                } else if others < MAX_LISTED_FILES {
                    others += 1;
                } else {
                    truncated = true;
                    continue;
                }
                if let Ok(rel) = path.strip_prefix(root) {
                    files.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    files.sort();
    dirs.sort();
    (files, dirs, truncated)
}

/// Whether `folder` is a hidden folder of the project or lies in one.
fn hidden_below(root: &Path, folder: &Path) -> bool {
    folder.strip_prefix(root).is_ok_and(|rel| {
        rel.components()
            .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
    })
}

async fn api_list_files(State(state): State<AppState>) -> Json<Value> {
    api_watch_files(State(state), Json(WatchReq::default())).await
}

#[derive(Debug, Default, Deserialize)]
struct WatchReq {
    /// The files whose text on disk the workbench shows.
    watch: Vec<String>,
}

/// Whether nothing is at `path`, as opposed to something out of reach.
fn is_gone(path: &Path) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    path.metadata()
        .is_err_and(|e| matches!(e.kind(), NotFound | NotADirectory))
}

/// The file list, and the hash of each watched file as it is now: `null` for
/// one that is gone. One that cannot be read is left out.
async fn api_watch_files(State(state): State<AppState>, Json(req): Json<WatchReq>) -> Json<Value> {
    let root = state.wb.workspace_root().display().to_string();
    let workspace = workspace_tag(state.wb.workspace_root());
    let look = move || {
        let now = |rel: &str| match state.wb.read_buffer(rel, true) {
            Ok((_, _, sha256)) => Some(sha256.into()),
            Err(_) => {
                let path = state.wb.resolve(rel).ok()?;
                is_gone(&path).then_some(Value::Null)
            }
        };
        let on_disk: serde_json::Map<String, Value> = req
            .watch
            .iter()
            .filter_map(|rel| Some((rel.clone(), now(rel)?)))
            .collect();
        (
            list_ws_files(state.wb.workspace_root(), &state.state_dir),
            on_disk,
        )
    };
    let ((files, dirs, truncated), on_disk) =
        tokio::task::spawn_blocking(look).await.unwrap_or_default();
    Json(json!({
        "workspaceRoot": root, "workspace": workspace,
        "files": files, "dirs": dirs, "truncated": truncated, "onDisk": on_disk,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelPathQuery {
    rel_path: String,
}

async fn api_read_file(State(state): State<AppState>, Query(q): Query<RelPathQuery>) -> Response {
    let full = match state.wb.resolve(&q.rel_path) {
        Ok(p) => p,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response();
        }
    };
    if !state.wb.unsaved_buffers().contains_key(&q.rel_path) {
        if let Ok(meta) = fs::metadata(&full) {
            if meta.is_dir() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("{} is a folder", q.rel_path) })),
                )
                    .into_response();
            }
            if meta.len() > MAX_EDITOR_FILE_BYTES {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": format!("{} is larger than 4 MiB and cannot be opened in the editor", q.rel_path)
                    })),
                )
                    .into_response();
            }
        }
    }
    match state.wb.read_buffer(&q.rel_path, true) {
        Ok((content, is_dirty, sha256)) => {
            let formatted = is_formatted(&state, &q.rel_path, &content).await;
            Json(json!({
                "relPath": q.rel_path, "content": content, "isDirty": is_dirty,
                "sha256": sha256, "formatted": formatted,
            }))
            .into_response()
        }
        Err(err) => {
            let detail = err.to_string();
            let message = if detail.contains("valid UTF-8") {
                format!(
                    "{} is binary (not UTF-8 text) and cannot be opened in the editor",
                    q.rel_path
                )
            } else {
                detail
            };
            (StatusCode::BAD_REQUEST, Json(json!({ "error": message }))).into_response()
        }
    }
}

/// Whether a Nitpick file is laid out as the formatter would do it. A save
/// keeps the layout of one that is not. `None` for any other file, and where
/// the formatter or the settings cannot be asked.
async fn is_formatted(state: &AppState, rel_path: &str, content: &str) -> Option<bool> {
    if !rel_path.ends_with(".npk") {
        return None;
    }
    let root = state.wb.workspace_root().display().to_string();
    let cfg = state.manifest.load_ide_config(&root).await.ok()?.formatter;
    let whole = state.formatter.format_source(content, &cfg).ok()?;
    Some(!whole.changed)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WriteFileReq {
    rel_path: String,
    content: String,
    #[serde(default)]
    save_to_disk: bool,
    expected_base_sha256: Option<String>,
    /// The stored draft of the text that is saved, if there is one.
    draft: Option<KnownDraft>,
}

/// A stored draft as a page knows it. Another window may have replaced it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KnownDraft {
    rel_path: String,
    /// Empty when the page knows of none.
    sha256: String,
}

async fn api_write_file(State(state): State<AppState>, Json(req): Json<WriteFileReq>) -> Response {
    // A disk save must name the base it was made against (empty string for a
    // new file); without it there is no way to notice overwriting someone
    // else's on-disk change.
    if req.save_to_disk && req.expected_base_sha256.is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "expectedBaseSha256 is required to save to disk" })),
        )
            .into_response();
    }
    let sha = nitpick_wb_ipc::sha256_hex(&req.content);
    let result = if req.save_to_disk {
        state.wb.save_file(
            &req.rel_path,
            &req.content,
            req.expected_base_sha256.as_deref(),
        )
    } else {
        state.wb.set_unsaved_buffer(&req.rel_path, req.content)
    };
    if let (Ok(()), true, Ok(path)) = (&result, req.save_to_disk, state.wb.resolve(&req.rel_path)) {
        state.names.forget(&path);
        // A page that is closed right after its save must not find the text as
        // an unsaved one again. The draft of another window stays.
        if let Some(draft) = &req.draft {
            let _ = state.drafts.forget(&draft.rel_path, &draft.sha256);
        }
    }
    match result {
        Ok(()) => Json(json!({ "ok": true, "relPath": req.rel_path, "saved": req.save_to_disk, "sha256": sha })).into_response(),
        // What is there now (empty: nothing), so that the person can decide.
        Err(NitpickProtoError::DiffBaseShaMismatch { actual, .. }) => (StatusCode::CONFLICT, Json(json!({"error": format!("{} changed on disk. Copy your edits or save under a new name before reloading.", req.rel_path), "onDisk": actual}))).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

/// Does the work of a request about drafts off the threads that serve the
/// others: it waits for the disk.
async fn with_drafts<T: Send + 'static>(
    state: &AppState,
    work: impl FnOnce(&DraftStore) -> Result<T, NitpickProtoError> + Send + 'static,
) -> Result<T, Response> {
    let drafts = Arc::clone(&state.drafts);
    let done = tokio::task::spawn_blocking(move || work(&drafts)).await;
    let failed = |code, why: Value| (code, Json(why)).into_response();
    match done {
        Ok(Ok(value)) => Ok(value),
        // What is stored now (empty: nothing), so that the page can go on.
        Ok(Err(NitpickProtoError::DiffBaseShaMismatch {
            rel_path, actual, ..
        })) => {
            let error = format!("another window has unsaved changes of {rel_path}");
            let why = json!({ "error": error, "stored": actual });
            Err(failed(StatusCode::CONFLICT, why))
        }
        Ok(Err(e)) => Err(failed(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": e.to_string() }),
        )),
        Err(e) => Err(failed(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": e.to_string() }),
        )),
    }
}

/// The unsaved texts of this project that no page has saved or thrown away,
/// the one changed last first.
async fn api_drafts(State(state): State<AppState>) -> Response {
    let listed = with_drafts(&state, |drafts| {
        let all = drafts.all()?.into_iter().map(|draft| {
            json!({
                "sha256": nitpick_wb_ipc::sha256_hex(&draft.content),
                "relPath": draft.rel_path,
                "baseSha256": draft.base_sha256,
                "content": draft.content,
            })
        });
        Ok(all.collect::<Vec<Value>>())
    });
    match listed.await {
        Ok(drafts) => Json(json!({ "drafts": drafts })).into_response(),
        Err(refusal) => refusal,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeepDraftReq {
    #[serde(flatten)]
    draft: Draft,
    /// The hash of the stored draft that this one takes the place of.
    known: String,
}

async fn api_keep_draft(State(state): State<AppState>, Json(req): Json<KeepDraftReq>) -> Response {
    if let Err(e) = state.wb.resolve(&req.draft.rel_path) {
        let why = json!({ "error": e.to_string() });
        return (StatusCode::BAD_REQUEST, Json(why)).into_response();
    }
    let kept = with_drafts(&state, move |drafts| drafts.keep(&req.draft, &req.known));
    match kept.await {
        Ok(sha256) => Json(json!({ "sha256": sha256 })).into_response(),
        Err(refusal) => refusal,
    }
}

async fn api_forget_draft(
    State(state): State<AppState>,
    Query(draft): Query<KnownDraft>,
) -> Response {
    let gone = with_drafts(&state, move |drafts| {
        drafts.forget(&draft.rel_path, &draft.sha256)
    });
    match gone.await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refusal) => refusal,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FormatReq {
    content: String,
    max_width: Option<u32>,
    /// Only the lines of a selection. The answer is then what to change.
    range: Option<LineColRange>,
    /// The text is about to be saved. It stays as it is when the settings do
    /// not have files formatted then.
    #[serde(default)]
    on_save: bool,
}

async fn api_format(State(state): State<AppState>, Json(req): Json<FormatReq>) -> Response {
    let root = state.wb.workspace_root().display().to_string();
    let mut cfg = match state.manifest.load_ide_config(&root).await {
        Ok(cfg) => cfg.formatter,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": e.to_string()})),
            )
                .into_response()
        }
    };
    if let Some(width) = req.max_width {
        let range = nitpick_hir::FORMATTER_MAX_WIDTH;
        if !range.contains(&width) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!(
                    "maxWidth must be in {}..={}",
                    range.start(),
                    range.end()
                )})),
            )
                .into_response();
        }
        cfg.max_width = width;
    }
    if req.on_save && !cfg.format_on_save {
        return Json(json!({ "changed": false })).into_response();
    }
    let answer = match req.range {
        Some(range) => {
            let cst = state.syntax.parse_cst(&req.content);
            let edits = state.formatter.format_range(&cst, range, &cfg);
            edits.map(|edits| json!({ "edits": edits }))
        }
        None => {
            let whole = state.formatter.format_source(&req.content, &cfg);
            whole.map(|out| serde_json::to_value(out).unwrap_or_default())
        }
    };
    match answer {
        Ok(answer) => (StatusCode::OK, Json(answer)).into_response(),
        Err(err) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HoverReq {
    #[serde(flatten)]
    window: Window,
    /// One-based line and one-based UTF-16 column, as the editor counts.
    line: u32,
    col: u32,
}

/// What the editor shows when the pointer rests on a token: an operator's
/// row of the Operator Reference, an integer literal's value in every base,
/// how a name is declared, or what a keyword does. `sectionId` is the section
/// of the reference to read on in, where there is one. `null` in a comment,
/// in a string, and on anything nothing is known about.
async fn api_hover(State(state): State<AppState>, Json(req): Json<HoverReq>) -> Json<Value> {
    let known = tokio::task::spawn_blocking(move || known_at(&state, req)).await;
    Json(known.unwrap_or_default())
}

fn known_at(state: &AppState, req: HoverReq) -> Value {
    use nitpick_docs_index::TokenCard;
    let text = req.window.content.clone();
    let lines = nitpick_syntax::LineIndex::new(&text);
    let offset = lines.offset_utf16(req.line.saturating_sub(1), req.col.saturating_sub(1));
    match state.docs.token_card(&text, offset) {
        TokenCard::Card {
            markdown,
            section_id,
            start,
            end,
        } => json!({
            "markdown": markdown,
            "sectionId": section_id,
            "range": range(&lines, &(start..end)),
        }),
        TokenCard::Word { start, end } => {
            let name = Asked::new(state, req.window).and_then(|asked| asked.describe(offset));
            let card = text
                .get(start..end)
                .and_then(|word| state.docs.keyword_card(word))
                .filter(|_| name.as_ref().is_none_or(|name| name.entry));
            let reference = card.map(|card| card.markdown.as_str());
            let (markdown, span) = match (&name, reference) {
                (Some(name), _) => (name.markdown(reference), name.span.clone()),
                (None, Some(reference)) => (reference.to_owned(), start..end),
                (None, None) => return Value::Null,
            };
            json!({
                "markdown": markdown,
                "sectionId": card.map(|card| card.section_id),
                "range": range(&lines, &span),
            })
        }
        TokenCard::Quiet | TokenCard::Nothing => Value::Null,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnalyzeReq {
    rel_path: String,
    content: String,
    #[serde(default)]
    run_obligations: bool,
    #[serde(default)]
    module_drafts: std::collections::BTreeMap<String, String>,
    /// Opt into background verification. Old API consumers still get a final report.
    proof_tier: Option<u8>,
    /// The function whose borrows to show, or the line it is around.
    fn_name: Option<String>,
    line: Option<u32>,
    #[serde(default = "yes")]
    include_semantic_tokens: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct ProofQuery {
    /// Answer with the rows that changed after this revision, not all rows.
    since: Option<u64>,
}

async fn api_proof(
    State(state): State<AppState>,
    AxumPath(job): AxumPath<String>,
    Query(query): Query<ProofQuery>,
) -> Response {
    let report = match query.since {
        Some(since) => state
            .z3
            .progress(&job, since)
            .map(|p| Json(p).into_response()),
        None => state
            .z3
            .query_status(&job)
            .await
            .map(|r| Json(r).into_response()),
    };
    report.unwrap_or_else(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": e.to_string()})),
        )
            .into_response()
    })
}

async fn cancel_proof(State(state): State<AppState>, AxumPath(job): AxumPath<String>) -> Response {
    match state.z3.cancel_job(&job) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

async fn api_analyze(State(state): State<AppState>, Json(req): Json<AnalyzeReq>) -> Response {
    if req
        .proof_tier
        .is_some_and(|t| !req.run_obligations || !matches!(t, 1 | 2))
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"proofTier requires runObligations and tier 1 or 2"})),
        )
            .into_response();
    }
    if state.wb.resolve(&req.rel_path).is_err() || !req.rel_path.ends_with(".npk") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Expected a workspace .npk file"})),
        )
            .into_response();
    }
    let generation = match state.wb.begin_analysis() {
        Ok(generation) => generation,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response()
        }
    };
    let cst = state.syntax.parse_cst(&req.content);
    let semantic_tokens = req
        .include_semantic_tokens
        .then(|| state.syntax.semantic_tokens(&cst));
    let mut quickfixes = state.syntax.syntax_quickfixes(&cst);

    let root = state.wb.workspace_root().display().to_string();
    let config = match state.manifest.load_ide_config(&root).await {
        Ok(cfg) => cfg,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": e.to_string()})),
            )
                .into_response()
        }
    };
    // An analysis is a snapshot, not a write to the shared editor buffer.
    if req
        .module_drafts
        .keys()
        .any(|path| !path.ends_with(".npk") || state.wb.resolve(path).is_err())
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Expected workspace .npk module paths"})),
        )
            .into_response();
    }
    let window = Window::new(&req.rel_path, &req.content, &req.module_drafts);
    quickfixes.extend(fixes_by_name(&state, window).await);
    let mut unsaved = state.wb.unsaved_buffers();
    unsaved.extend(req.module_drafts);
    unsaved.insert(req.rel_path.clone(), req.content.clone());
    let oracle = NpkcOracle::new(&req.rel_path);
    let snapshot = ShadowWorkspaceSnapshot {
        workspace_root: root,
        unsaved_buffers: unsaved,
        extra_picky_no_wildx: config.toolchain.extra_picky_no_wildx,
    };
    let verify = req.run_obligations;
    let analysis = oracle.run(snapshot, verify).await;
    let mut error = None;
    let (bundle, scripts) = analysis.unwrap_or_else(|e| {
        error = Some(e.to_string());
        (NpkcAnalysisBundle::default(), Default::default())
    });
    let uri = path_to_file_uri(&state.wb.workspace_root().join(&req.rel_path));
    let analyzer = FailsafeGraphAnalyzer::with_source(&uri, &req.content);
    // Section failures are reported per section: a null pane must mean
    // "nothing to show", never "this analyzer broke".
    let mut section_errors = serde_json::Map::new();
    let failsafe = if error.is_none() {
        match analyzer.compute_failsafe_dag(&bundle, None) {
            Ok(dag) => Some(dag),
            Err(e) => {
                section_errors.insert("failsafe".to_owned(), json!(e.to_string()));
                None
            }
        }
    } else {
        None
    };
    let arm_edits = failsafe
        .as_ref()
        .and_then(|dag| analyzer.synthesize_failsafe_arms(dag, 65).ok())
        .unwrap_or_default();
    let borrow_analyzer = BorrowAnalyzer::with_source(&req.content);
    let functions = borrow_analyzer.functions();
    let target_fn = borrow_analyzer.choose_function(req.fn_name.as_deref(), req.line);
    let borrows = match borrow_analyzer.compute_borrow_swimlanes(&bundle, &req.rel_path, &target_fn)
    {
        Ok(m) => Some(m),
        Err(e) => {
            section_errors.insert("borrows".to_owned(), json!(e.to_string()));
            None
        }
    };
    let limits = match LimitRuleAnalyzer::new().analyze_rules(&cst, &bundle).await {
        Ok(r) => Some(r),
        Err(e) => {
            section_errors.insert("limits".to_owned(), json!(e.to_string()));
            None
        }
    };

    // A missing nitpick.toml simply means no package graph; a manifest that
    // fails to *parse* is a section error worth naming.
    let manifest_path = state.wb.workspace_root().join("nitpick.toml");
    let pkg_graph = if manifest_path.is_file() {
        match state
            .manifest
            .load_manifest(&manifest_path.display().to_string())
            .await
        {
            Ok(manifest) => match state.pkg.resolve_workspace(&manifest, None, true).await {
                Ok(g) => Some(g),
                Err(e) => {
                    section_errors.insert("packageGraph".to_owned(), json!(e.to_string()));
                    None
                }
            },
            Err(e) => {
                section_errors.insert("packageGraph".to_owned(), json!(e.to_string()));
                None
            }
        }
    } else {
        None
    };

    // The job is started last. Nothing waits behind it, so none is left behind
    // by a page that goes away before it has the answer.
    let mut proof_job_id = None;
    let proof_status = if !verify || !bundle.clean_exit {
        None
    } else if let Some(tier) = req.proof_tier {
        let (rlimit, timeout) = if tier == 2 {
            (config.verify.tier2_rlimit, config.verify.tier2_timeout_ms)
        } else {
            (config.verify.tier1_rlimit, config.verify.tier1_timeout_ms)
        };
        match state
            .z3
            .enqueue_batches(bundle.smt_rows, scripts, tier, rlimit, timeout)
        {
            Ok(id) => match state.z3.query_status(&id).await {
                Ok(status) => {
                    proof_job_id = Some(id);
                    Some(status)
                }
                Err(e) => {
                    error = Some(e.to_string());
                    None
                }
            },
            Err(e) => {
                error = Some(e.to_string());
                None
            }
        }
    } else {
        match state
            .z3
            .verify_batches(
                bundle.smt_rows,
                scripts,
                config.verify.tier1_rlimit,
                config.verify.tier1_timeout_ms,
            )
            .await
        {
            Ok(status) => Some(status),
            Err(e) => {
                error = Some(e.to_string());
                None
            }
        }
    };

    let mut all_diagnostics = cst.parse_errors;
    for diag in &mut all_diagnostics {
        diag.rel_path.clone_from(&req.rel_path);
    }
    for diag in bundle.diagnostics {
        if !all_diagnostics.iter().any(|d| {
            d.rel_path == diag.rel_path
                && d.code == diag.code
                && d.range.start_line == diag.range.start_line
                && d.range.start_col == diag.range.start_col
        }) {
            all_diagnostics.push(diag);
        }
    }

    let result = json!({
        "cleanExit": bundle.clean_exit,
        "analysisError": error,
        "sectionErrors": Value::Object(section_errors),
        "armEdits": arm_edits,
        "diagnostics": all_diagnostics,
        "semanticTokens": semantic_tokens,
        "quickfixes": quickfixes,
        "failsafe": failsafe,
        "borrows": borrows,
        "functions": functions,
        "limits": limits,
        "proofStatus": proof_status,
        "proofJobId": proof_job_id,
        "packageGraph": pkg_graph,
        "files": bundle.files,
    });
    // Publish a handle once. Read the live report when MCP asks, so an
    // older job being polled cannot replace a newer pane's results.
    let proof = match result["proofJobId"].as_str() {
        Some(job) => json!({ "proofJobId": job }),
        None => result["proofStatus"].clone(),
    };
    state.wb.publish_analysis(
        generation,
        [
            ("failsafe", result["failsafe"].clone()),
            ("borrows", result["borrows"].clone()),
            ("limits", result["limits"].clone()),
            ("z3", proof),
            ("diagnostics", result["diagnostics"].clone()),
        ],
    );
    Json(result).into_response()
}

#[derive(Debug, Deserialize)]
struct DocsQuery {
    q: Option<String>,
}

async fn api_docs_search(State(state): State<AppState>, Query(q): Query<DocsQuery>) -> Json<Value> {
    let query = q.q.unwrap_or_default();
    let hits = if query.trim().is_empty() {
        state
            .docs
            .search_docs("failsafe", 10)
            .await
            .unwrap_or_default()
    } else {
        state.docs.search_docs(&query, 15).await.unwrap_or_default()
    };
    Json(json!({ "hits": hits, "examples": state.docs.list_runnable_examples() }))
}

#[derive(Debug, Deserialize)]
struct SectionQuery {
    id: u32,
    /// A link in that section, to answer with the section it leads to.
    link: Option<String>,
}

/// One section of the offline reference, whole, for the Docs pane's reader.
async fn api_docs_section(
    State(state): State<AppState>,
    Query(q): Query<SectionQuery>,
) -> Response {
    let section = match &q.link {
        Some(link) => state.docs.linked_section(q.id, link),
        None => state.docs.section(q.id),
    };
    match section {
        Some(section) => (
            StatusCode::OK,
            Json(serde_json::to_value(section).unwrap_or_default()),
        )
            .into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "section not found" })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct ExampleQuery {
    id: String,
}

async fn api_docs_example(
    State(state): State<AppState>,
    Query(q): Query<ExampleQuery>,
) -> Response {
    match state.docs.load_runnable_example(&q.id) {
        Some(ex) => (
            StatusCode::OK,
            Json(serde_json::to_value(ex).unwrap_or_default()),
        )
            .into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "example not found" })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BorrowsReq {
    rel_path: String,
    content: String,
    fn_name: Option<String>,
    line: Option<u32>,
    /// What the compiler said about this content, when it was asked: its
    /// reports then replace the ones estimated from the text.
    #[serde(default)]
    clean_exit: bool,
    #[serde(default)]
    diagnostics: Vec<CompilerDiagnostic>,
}

async fn api_borrows(Json(req): Json<BorrowsReq>) -> Response {
    let analyzer = BorrowAnalyzer::with_source(&req.content);
    let functions = analyzer.functions();
    let target = analyzer.choose_function(req.fn_name.as_deref(), req.line);
    let bundle = NpkcAnalysisBundle {
        clean_exit: req.clean_exit,
        diagnostics: req.diagnostics,
        ..NpkcAnalysisBundle::default()
    };
    match analyzer.compute_borrow_swimlanes(&bundle, &req.rel_path, &target) {
        Ok(borrows) => Json(json!({ "borrows": borrows, "functions": functions })).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LimitsEvalReq {
    content: String,
    rule_name: Option<String>,
    #[serde(default)]
    samples: Vec<String>,
    sub_rule: Option<String>,
    super_rule: Option<String>,
}

async fn api_limits_eval(Json(req): Json<LimitsEvalReq>) -> Response {
    let analyzer = LimitRuleAnalyzer::from_source(&req.content);
    let evaluated = req.rule_name.as_deref().map(|rule| {
        analyzer
            .evaluate_samples(rule, &req.samples)
            .into_iter()
            .map(|(literal, ok)| json!({ "literal": literal, "ok": ok }))
            .collect::<Vec<_>>()
    });
    let subsumption = match (req.sub_rule.as_deref(), req.super_rule.as_deref()) {
        (Some(sub), Some(sup)) => match analyzer.check_rule_subsumption(sub, sup).await {
            Ok(cex) => Some(json!({
                "subRule": sub,
                "superRule": sup,
                "subsumed": cex.is_none(),
                "counterexample": cex,
            })),
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": e.to_string() })),
                )
                    .into_response()
            }
        },
        _ => None,
    };
    Json(json!({ "samples": evaluated, "subsumption": subsumption })).into_response()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProofReproReq {
    obligation_id: String,
    symbol: Option<String>,
    kind: Option<String>,
    line: Option<u32>,
    rel_path: Option<String>,
    counterexample: Option<std::collections::BTreeMap<String, String>>,
}

async fn api_proof_repro(
    State(state): State<AppState>,
    Json(req): Json<ProofReproReq>,
) -> Response {
    let code = state.z3.synthesize_repro_with_context(
        &req.obligation_id,
        req.symbol.as_deref(),
        req.kind.as_deref(),
        req.line,
        req.rel_path.as_deref(),
        req.counterexample.as_ref(),
    );
    Json(json!({ "obligationId": req.obligation_id, "code": code })).into_response()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedRunReq {
    rel_path: String,
    // Legacy comparison requests have no editor revision.
    expected_base_sha256: Option<String>,
    #[serde(default)]
    args: Vec<String>,
}

fn saved_entry(state: &AppState, req: &SavedRunReq) -> Result<PathBuf, (StatusCode, Json<Value>)> {
    let invalid = || {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Expected a saved workspace .npk file"})),
        )
    };
    let full = state.wb.resolve(&req.rel_path).map_err(|_| invalid())?;
    if !req.rel_path.ends_with(".npk") || !full.is_file() {
        return Err(invalid());
    }
    if let Some(expected) = &req.expected_base_sha256 {
        let (_, _, hash) = state
            .wb
            .read_buffer(&req.rel_path, false)
            .map_err(|_| invalid())?;
        if *expected != hash {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({"error":"File changed on disk. Reload and review it before running."})),
            ));
        }
    }
    Ok(full)
}

async fn api_trap(State(state): State<AppState>, Json(req): Json<SavedRunReq>) -> Response {
    if req.expected_base_sha256.is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Missing saved file revision"})),
        )
            .into_response();
    }
    let full = match saved_entry(&state, &req) {
        Ok(full) => full,
        Err(err) => return err.into_response(),
    };
    let no_wildx = match no_wildx_setting(&state).await {
        Ok(on) => on,
        Err(err) => return err.into_response(),
    };
    let root = state.wb.workspace_root();
    let options = nitpick_dap::trap::TraceOptions {
        no_wildx,
        folder: Some(root.to_path_buf()),
    };
    let entry = full.display().to_string();
    match nitpick_dap::trap::trap_backtrace(&entry, &req.args, &options).await {
        Ok(mut report) => {
            report.rename_files(|file| {
                Path::new(file)
                    .strip_prefix(root)
                    .map_or_else(|_| file.to_owned(), |rel| rel.display().to_string())
            });
            // Keep the result where a connected agent can read it too.
            let mut report = serde_json::to_value(report).unwrap_or_default();
            report["relPath"] = json!(req.rel_path);
            state.wb.set_pane_snapshot("trap", report.clone());
            Json(report).into_response()
        }
        Err(error) => (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))).into_response(),
    }
}

/// The user's `extra_picky_no_wildx` refusal, read fresh for each run so
/// that Compare and Trace refuse what Analyze refuses.
async fn no_wildx_setting(state: &AppState) -> Result<bool, (StatusCode, Json<Value>)> {
    let root = state.wb.workspace_root().display().to_string();
    state
        .manifest
        .load_ide_config(&root)
        .await
        .map(|cfg| cfg.toolchain.extra_picky_no_wildx)
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": e.to_string() })),
            )
        })
}

async fn api_diffopt(State(state): State<AppState>, Json(req): Json<SavedRunReq>) -> Response {
    let full = match saved_entry(&state, &req) {
        Ok(full) => full,
        Err(err) => return err.into_response(),
    };
    let no_wildx = match no_wildx_setting(&state).await {
        Ok(on) => on,
        Err(err) => return err.into_response(),
    };
    match state
        .diffopt
        .as_ref()
        .clone()
        .with_no_wildx(no_wildx)
        .run_dual_leg(&full.display().to_string(), &req.args, 5_000)
        .await
    {
        Ok(rep) => {
            // Keep the result where a connected agent can read it too.
            let mut report = serde_json::to_value(rep).unwrap_or_default();
            report["relPath"] = json!(req.rel_path);
            state.wb.set_pane_snapshot("diffopt", report.clone());
            (StatusCode::OK, Json(report)).into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatQuery {
    thread_id: Option<String>,
    /// The revision of the answer the page shows for this thread.
    revision: Option<String>,
}

/// A thread's newest messages and proposals. A page that has them already is
/// told so and nothing else: it asks again every second or so.
async fn read_chat(state: &AppState, q: &ChatQuery) -> Result<Value, NitpickProtoError> {
    let tid = q.thread_id.as_deref().unwrap_or("default");
    // Before the rest is read, so what arrives meanwhile counts as news.
    let revision = format!(
        "{}-{:x}",
        state.chat.revision()?,
        state.wb.proposals_revision()
    );
    if q.revision.as_ref() == Some(&revision) {
        return Ok(json!({ "threadId": tid, "revision": revision, "unchanged": true }));
    }
    let messages = state.chat.read_latest(tid, 100).await?;
    let mut proposals = state.wb.list_proposals();
    let threads = state.chat_threads(&proposals)?;
    proposals.retain(|p| p.request.thread_id.as_deref().unwrap_or("default") == tid);
    Ok(json!({
        "threadId": tid,
        "revision": revision,
        "threads": threads,
        "messages": messages,
        "proposals": proposals,
    }))
}

async fn api_chat_get(State(state): State<AppState>, Query(q): Query<ChatQuery>) -> Response {
    match read_chat(&state, &q).await {
        Ok(data) => Json(data).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatPostReq {
    thread_id: Option<String>,
    markdown: String,
}

async fn api_chat_post(State(state): State<AppState>, Json(req): Json<ChatPostReq>) -> Response {
    if req.markdown.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "message markdown must not be empty" })),
        )
            .into_response();
    }
    let tid = req.thread_id.as_deref().unwrap_or("default");
    match state.chat.submit_user_reply(tid, &req.markdown) {
        Ok(msg) => (
            StatusCode::OK,
            Json(serde_json::to_value(msg).unwrap_or_default()),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

/// What agents see as the editor's state, and the place one last asked to be shown.
async fn api_context_get(State(state): State<AppState>) -> Response {
    match state.wb.get_context().await {
        Ok(context) => (
            StatusCode::OK,
            Json(json!({ "context": context, "reveal": state.wb.pending_reveal() })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

/// The UI's report of the active file, cursor, selection and drafts.
async fn api_context_post(
    State(state): State<AppState>,
    Json(view): Json<nitpick_wb_ipc::ViewReport>,
) -> Json<Value> {
    state.wb.report_view(view);
    Json(json!({ "ok": true }))
}

async fn api_approve_proposal(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(_): Json<Value>,
) -> Response {
    match state.wb.approve_and_apply_diff(&id) {
        Ok(status) => (
            StatusCode::OK,
            Json(json!({ "proposalId": id, "status": status })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct RejectReq {
    feedback: Option<String>,
}

async fn api_reject_proposal(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RejectReq>,
) -> Response {
    match state.wb.reject_diff(&id, req.feedback) {
        Ok(status) => (
            StatusCode::OK,
            Json(json!({ "proposalId": id, "status": status })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn api_config_get(State(state): State<AppState>) -> Response {
    let root = state.wb.workspace_root().display().to_string();
    match state.manifest.load_ide_config(&root).await {
        Ok(cfg) => (
            StatusCode::OK,
            Json(serde_json::to_value(cfg).unwrap_or_default()),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct ConfigPatchReq {
    toml_patch: String,
}

async fn api_config_post(
    State(state): State<AppState>,
    Json(req): Json<ConfigPatchReq>,
) -> Response {
    let root = state.wb.workspace_root().display().to_string();
    match state
        .manifest
        .save_ide_config_patch(&root, &req.toml_patch)
        .await
    {
        Ok(cfg) => (
            StatusCode::OK,
            Json(serde_json::to_value(cfg).unwrap_or_default()),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

/// The local models, or why there are none. No Ollama is an ordinary answer:
/// an error status would put a failure in the browser's console.
async fn api_ollama_models(State(state): State<AppState>) -> Json<Value> {
    Json(match state.outbound.list_local_ollama_models().await {
        Ok(models) => json!({ "models": models, "reachable": true }),
        Err(e) => json!({
            "models": [], "reachable": false, "detail": format!("Ollama unreachable: {e}"),
        }),
    })
}

fn content_type_for(path: &Path) -> &'static str {
    match path.extension().and_then(|s| s.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("wasm") => "application/wasm",
        Some("ttf") => "font/ttf",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn is_asset_request(rel: &str) -> bool {
    rel.starts_with("assets/")
        || matches!(
            Path::new(rel).extension().and_then(|s| s.to_str()),
            Some(
                "js" | "mjs"
                    | "css"
                    | "json"
                    | "svg"
                    | "png"
                    | "wasm"
                    | "ttf"
                    | "woff2"
                    | "map"
                    | "ico"
            )
        )
}

async fn handle_static_ui(State(state): State<AppState>, uri: Uri) -> Response {
    let Some(dist) = state.ui_dist.as_deref() else {
        return (StatusCode::NOT_FOUND, "UI bundle not mounted").into_response();
    };
    let Ok(canon_dist) = fs::canonicalize(dist) else {
        return (StatusCode::NOT_FOUND, "UI bundle missing").into_response();
    };
    let req_path = uri.path().trim_start_matches('/');
    let rel = if req_path.is_empty() {
        "index.html"
    } else {
        req_path
    };
    let safe_ok = Path::new(rel)
        .components()
        .all(|c| matches!(c, Component::Normal(_)));
    if !safe_ok {
        return (StatusCode::BAD_REQUEST, "invalid path").into_response();
    }
    let candidate = dist.join(rel);
    let resolved = if candidate.is_file() {
        match fs::canonicalize(&candidate) {
            Ok(p) if p.starts_with(&canon_dist) => p,
            _ => return (StatusCode::FORBIDDEN, "forbidden").into_response(),
        }
    } else if is_asset_request(rel) {
        return (StatusCode::NOT_FOUND, "asset not found").into_response();
    } else {
        let index = dist.join("index.html");
        match fs::canonicalize(&index) {
            Ok(p) if p.starts_with(&canon_dist) => p,
            _ => return (StatusCode::NOT_FOUND, "not found").into_response(),
        }
    };
    match fs::read(&resolved) {
        Ok(bytes) => {
            let ct = content_type_for(&resolved);
            if resolved.file_name().is_some_and(|n| n == "index.html") {
                // The page holds no token (it comes in the address's
                // fragment; see `workbench_link`). It is still not cached,
                // so a rebuilt UI is never mixed with an old page.
                return (
                    StatusCode::OK,
                    [("content-type", ct), ("cache-control", "no-store")],
                    bytes,
                )
                    .into_response();
            }
            (StatusCode::OK, [("content-type", ct)], bytes).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}
