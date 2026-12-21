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
use nitpick_proto::constants::{MCP_VERSION_2025_11_25, MCP_VERSION_2026_07_28};
use nitpick_proto::domain::{FormatConfig, NpkcAnalysisBundle, ShadowWorkspaceSnapshot};
use nitpick_proto::ports::{
    BorrowModelPort, ChatStorePort, CompilerOraclePort, DiffOptRunnerPort, DocsIndexPort,
    FailsafeGraphPort, LimitRulePort, OutboundHarnessPort, PackageResolverPort,
    SyntaxEnginePort, WorkspaceManifestPort, Z3VerifierPort,
};
use nitpick_syntax::SyntaxEngine;
use nitpick_wb_ipc::WorkbenchStateStore;
use nitpick_z3::Z3VerifierService;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::{
    validate_mcp_header_parity, verify_bearer_constant_time, verify_origin_allowed,
};
use crate::tools::{
    dispatch_tool_call, get_prompt, list_prompts_payload, list_resources_payload,
    list_tools_payload, read_resource,
};

#[derive(Clone)]
pub struct AppState {
    pub bearer_token: String,
    pub ui_dist: Option<PathBuf>,
    pub syntax: Arc<SyntaxEngine>,
    pub formatter: Arc<NitpickFormatter>,
    pub manifest: Arc<WorkspaceManifestService>,
    pub pkg: Arc<PackageResolverService>,
    pub z3: Arc<Z3VerifierService>,
    pub diffopt: Arc<DiffOptRunnerService>,
    pub docs: Arc<OfflineDocsIndex>,
    pub wb: Arc<WorkbenchStateStore>,
    pub chat: Arc<SqliteChatStore>,
    pub outbound: Arc<OutboundHarnessService>,
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("workspace", &self.wb.workspace_root())
            .finish()
    }
}

impl AppState {
    pub fn build(workspace_root: PathBuf, bearer_token: String, ui_dist: Option<PathBuf>) -> Result<Self, String> {
        let docs = OfflineDocsIndex::from_bundled().map_err(|e| e.to_string())?;
        let z3 = Z3VerifierService::in_memory().map_err(|e| e.to_string())?;
        let chat_db = workspace_root.join(".nitpick").join("state").join("workbench.sqlite3");
        let chat = SqliteChatStore::open_file(&chat_db).or_else(|_| SqliteChatStore::in_memory()).map_err(|e| e.to_string())?;
        Ok(Self {
            bearer_token,
            ui_dist,
            syntax: Arc::new(SyntaxEngine::new()),
            formatter: Arc::new(NitpickFormatter::new()),
            manifest: Arc::new(WorkspaceManifestService::new()),
            pkg: Arc::new(PackageResolverService::new(&workspace_root)),
            z3: Arc::new(z3),
            diffopt: Arc::new(DiffOptRunnerService::new()),
            docs: Arc::new(docs),
            wb: Arc::new(WorkbenchStateStore::new(workspace_root)),
            chat: Arc::new(chat),
            outbound: Arc::new(OutboundHarnessService::default()),
        })
    }
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/mcp", post(handle_mcp_post).get(handle_mcp_get_405))
        .route("/api/workbench/doctor", get(api_doctor))
        .route("/api/workbench/files", get(api_list_files))
        .route("/api/workbench/file", get(api_read_file).post(api_write_file))
        .route("/api/workbench/format", post(api_format))
        .route("/api/workbench/analyze", post(api_analyze))
        .route("/api/workbench/docs", get(api_docs_search))
        .route("/api/workbench/docs/example", get(api_docs_example))
        .route("/api/workbench/diffopt", post(api_diffopt))
        .route("/api/workbench/chat", get(api_chat_get).post(api_chat_post))
        .route("/api/workbench/proposals/:id/approve", post(api_approve_proposal))
        .route("/api/workbench/proposals/:id/reject", post(api_reject_proposal))
        .route("/api/workbench/config", get(api_config_get).post(api_config_post))
        .route("/api/workbench/ollama", get(api_ollama_models))
        .fallback(handle_static_ui)
        .with_state(state)
}

async fn handle_mcp_get_405() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, "GET /mcp not supported on stateless Streamable HTTP").into_response()
}

async fn handle_mcp_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let origin = headers.get("origin").and_then(|v| v.to_str().ok());
    if !verify_origin_allowed(origin) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "origin_forbidden" }))).into_response();
    }
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok());
    if !verify_bearer_constant_time(auth, &state.bearer_token) {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "unauthorized" }))).into_response();
    }

    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
    let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
    let tool_name = params.get("name").and_then(Value::as_str);

    let proto_hdr = headers.get("mcp-protocol-version").and_then(|v| v.to_str().ok());
    let method_hdr = headers.get("mcp-method").and_then(|v| v.to_str().ok());
    let name_hdr = headers.get("mcp-name").and_then(|v| v.to_str().ok());
    if let Err((code, msg)) = validate_mcp_header_parity(proto_hdr, method_hdr, name_hdr, method, tool_name) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } })),
        )
            .into_response();
    }

    let result: Result<Value, (i32, String)> = match method {
        "server/discover" | "initialize" => Ok(json!({
            "protocolVersion": MCP_VERSION_2026_07_28,
            "supportedVersions": [MCP_VERSION_2026_07_28, MCP_VERSION_2025_11_25],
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
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            dispatch_tool_call(&state, tn, &args).await
        }
        "resources/list" => Ok(list_resources_payload()),
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            read_resource(&state, uri).await
        }
        "prompts/list" => Ok(list_prompts_payload()),
        "prompts/get" => {
            let pn = params.get("name").and_then(Value::as_str).unwrap_or("");
            get_prompt(pn)
        }
        _ => Err((-32601, format!("method not found: `{method}`"))),
    };

    match result {
        Ok(res) => (StatusCode::OK, Json(json!({ "jsonrpc": "2.0", "id": id, "result": res }))).into_response(),
        Err((code, msg)) => (
            StatusCode::OK,
            Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } })),
        )
            .into_response(),
    }
}

// --- Local Workbench UI HTTP API (consumed by apps/nitpick-ide & browser preview) ---

async fn api_doctor() -> Json<Value> {
    let check_cmd = |bin: &str, args: &[&str]| {
        match std::process::Command::new(bin).args(args).output() {
            Ok(o) => json!({
                "found": true,
                "ok": o.status.success(),
                "detail": String::from_utf8_lossy(if !o.stdout.is_empty() { &o.stdout } else { &o.stderr }).lines().next().unwrap_or("").trim().to_owned()
            }),
            Err(_) => json!({ "found": false, "ok": false, "detail": "not found" }),
        }
    };
    let npkc_found = nitpick_oracle::discover_npkc(None);
    let z3_found = nitpick_z3::discover_z3(None);
    Json(json!({
        "npkc": { "found": npkc_found.is_some(), "ok": npkc_found.is_some(), "path": npkc_found.map(|p| p.display().to_string()) },
        "z3": { "found": z3_found.is_some(), "ok": z3_found.is_some(), "path": z3_found.map(|p| p.display().to_string()) },
        "llc": check_cmd("llc", &["--version"]),
        "opt": check_cmd("opt", &["--version"]),
        "ld_lld": check_cmd("ld.lld", &["--version"]),
        "lldb_dap": { "found": Path::new("/usr/bin/lldb-dap-20").is_file(), "ok": Path::new("/usr/bin/lldb-dap-20").is_file(), "path": "/usr/bin/lldb-dap-20" },
        "ikos_analyzer": check_cmd("ikos-analyzer", &["--version"]),
        "ollama": check_cmd("ollama", &["--version"]),
    }))
}

fn collect_ws_files(root: &Path, cur: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(cur) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(name, ".git" | "target" | "node_modules" | "dist" | "build" | ".nitpick") {
            continue;
        }
        if p.is_dir() {
            collect_ws_files(root, &p, out);
        } else if matches!(p.extension().and_then(|s| s.to_str()), Some("npk" | "toml" | "md")) {
            if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.display().to_string());
            }
        }
    }
}

async fn api_list_files(State(state): State<AppState>) -> Json<Value> {
    let root = state.wb.workspace_root();
    let mut files = Vec::new();
    collect_ws_files(root, root, &mut files);
    files.sort();
    Json(json!({ "workspaceRoot": root.display().to_string(), "files": files }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelPathQuery {
    rel_path: String,
}

async fn api_read_file(State(state): State<AppState>, Query(q): Query<RelPathQuery>) -> Response {
    match state.wb.read_buffer(&q.rel_path, true) {
        Ok((content, is_dirty, sha256)) => (
            StatusCode::OK,
            Json(json!({ "relPath": q.rel_path, "content": content, "isDirty": is_dirty, "sha256": sha256 })),
        )
            .into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WriteFileReq {
    rel_path: String,
    content: String,
    #[serde(default)]
    save_to_disk: bool,
}

async fn api_write_file(State(state): State<AppState>, Json(req): Json<WriteFileReq>) -> Response {
    if let Err(err) = state.wb.set_unsaved_buffer(&req.rel_path, req.content.clone()) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response();
    }
    if req.save_to_disk {
        let full = state.wb.workspace_root().join(&req.rel_path);
        if let Some(parent) = full.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(err) = fs::write(&full, &req.content) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response();
        }
    }
    (StatusCode::OK, Json(json!({ "ok": true, "relPath": req.rel_path, "saved": req.save_to_disk }))).into_response()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FormatReq {
    content: String,
    max_width: Option<u32>,
}

async fn api_format(State(state): State<AppState>, Json(req): Json<FormatReq>) -> Response {
    let cfg = FormatConfig {
        format_on_save: true,
        max_width: req.max_width.unwrap_or(100),
        indent_spaces: 4,
    };
    match state.formatter.format_source(&req.content, &cfg) {
        Ok(out) => (StatusCode::OK, Json(serde_json::to_value(out).unwrap_or_default())).into_response(),
        Err(err) => (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({ "error": err.to_string() }))).into_response(),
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
    fn_name: Option<String>,
}

async fn api_analyze(State(state): State<AppState>, Json(req): Json<AnalyzeReq>) -> Json<Value> {
    let cst = state.syntax.parse_cst(&req.content);
    let semantic_tokens = state.syntax.semantic_tokens(&cst);
    let quickfixes = state.syntax.syntax_quickfixes(&cst);
    let _ = state.wb.set_unsaved_buffer(&req.rel_path, req.content.clone());

    let mut unsaved = state.wb.unsaved_buffers();
    unsaved.insert(req.rel_path.clone(), req.content.clone());
    let oracle = NpkcOracle::new(&req.rel_path).with_obligations(req.run_obligations);
    let bundle = oracle
        .run_npkc_analysis(&ShadowWorkspaceSnapshot {
            workspace_root: state.wb.workspace_root().display().to_string(),
            unsaved_buffers: unsaved,
            extra_picky_no_wildx: false,
        })
        .await
        .unwrap_or(NpkcAnalysisBundle {
            clean_exit: false,
            diagnostics: cst.parse_errors.clone(),
            reach_arms: Vec::new(),
            raw_escape_refs: String::new(),
            smt_rows: Vec::new(),
            emitted_ll_path: None,
        });

    let uri = format!("file:///{}", req.rel_path);
    let failsafe = FailsafeGraphAnalyzer::with_source(&uri, &req.content)
        .compute_failsafe_dag(&bundle, None)
        .ok();
    let target_fn = req.fn_name.as_deref().unwrap_or("main");
    let borrows = BorrowAnalyzer::with_source(&req.content)
        .compute_borrow_swimlanes(&bundle, &req.rel_path, target_fn)
        .ok();
    let limits = LimitRuleAnalyzer::from_source(&req.content)
        .analyze_rules(&cst, &bundle)
        .await
        .ok();

    if !bundle.smt_rows.is_empty() {
        let _ = state.z3.enqueue_obligations(bundle.smt_rows.clone(), 1).await;
    }
    let proof_status = state.z3.query_status(&uri).await.ok();

    let mut all_diagnostics = cst.parse_errors.clone();
    all_diagnostics.extend(bundle.diagnostics.clone());

    let pkg_graph = if let Ok(manifest) = state
        .manifest
        .load_manifest(&state.wb.workspace_root().join("nitpick.toml").display().to_string())
        .await
    {
        state.pkg.resolve_workspace(&manifest, None, true).await.ok()
    } else {
        None
    };

    let result = json!({
        "cleanExit": bundle.clean_exit,
        "diagnostics": all_diagnostics,
        "semanticTokens": semantic_tokens,
        "quickfixes": quickfixes,
        "failsafe": failsafe,
        "borrows": borrows,
        "limits": limits,
        "proofStatus": proof_status,
        "packageGraph": pkg_graph,
    });
    if let Some(fs_val) = result.get("failsafe") {
        state.wb.set_pane_snapshot("failsafe", fs_val.clone());
    }
    if let Some(br_val) = result.get("borrows") {
        state.wb.set_pane_snapshot("borrows", br_val.clone());
    }
    if let Some(lm_val) = result.get("limits") {
        state.wb.set_pane_snapshot("limits", lm_val.clone());
    }
    if let Some(z3_val) = result.get("proofStatus") {
        state.wb.set_pane_snapshot("z3", z3_val.clone());
    }
    Json(result)
}

#[derive(Debug, Deserialize)]
struct DocsQuery {
    q: Option<String>,
}

async fn api_docs_search(State(state): State<AppState>, Query(q): Query<DocsQuery>) -> Json<Value> {
    let query = q.q.unwrap_or_default();
    let hits = if query.trim().is_empty() {
        state.docs.search_docs("failsafe", 10).await.unwrap_or_default()
    } else {
        state.docs.search_docs(&query, 15).await.unwrap_or_default()
    };
    Json(json!({ "hits": hits, "examples": state.docs.list_runnable_examples() }))
}

#[derive(Debug, Deserialize)]
struct ExampleQuery {
    id: String,
}

async fn api_docs_example(State(state): State<AppState>, Query(q): Query<ExampleQuery>) -> Response {
    match state.docs.load_runnable_example(&q.id) {
        Some(ex) => (StatusCode::OK, Json(serde_json::to_value(ex).unwrap_or_default())).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "example not found" }))).into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiffOptReq {
    rel_path: String,
}

async fn api_diffopt(State(state): State<AppState>, Json(req): Json<DiffOptReq>) -> Response {
    let full = state.wb.workspace_root().join(&req.rel_path);
    match state.diffopt.run_dual_leg(&full.display().to_string(), &[], 5_000).await {
        Ok(rep) => (StatusCode::OK, Json(serde_json::to_value(rep).unwrap_or_default())).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatQuery {
    thread_id: Option<String>,
}

async fn api_chat_get(State(state): State<AppState>, Query(q): Query<ChatQuery>) -> Json<Value> {
    let tid = q.thread_id.as_deref().unwrap_or("default");
    let messages = state.chat.read_thread(Some(tid), 0, 100).await.unwrap_or_default();
    let proposals = state.wb.list_proposals();
    let threads = state.chat.list_threads().unwrap_or_default();
    Json(json!({ "threadId": tid, "threads": threads, "messages": messages, "proposals": proposals }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatPostReq {
    thread_id: Option<String>,
    markdown: String,
}

async fn api_chat_post(State(state): State<AppState>, Json(req): Json<ChatPostReq>) -> Response {
    let tid = req.thread_id.as_deref().unwrap_or("default");
    match state.chat.submit_user_reply(tid, &req.markdown) {
        Ok(msg) => (StatusCode::OK, Json(serde_json::to_value(msg).unwrap_or_default())).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn api_approve_proposal(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.wb.approve_and_apply_diff(&id) {
        Ok(status) => (StatusCode::OK, Json(json!({ "proposalId": id, "status": status }))).into_response(),
        Err(err) => (StatusCode::CONFLICT, Json(json!({ "error": err.to_string() }))).into_response(),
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
        Ok(status) => (StatusCode::OK, Json(json!({ "proposalId": id, "status": status }))).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn api_config_get(State(state): State<AppState>) -> Response {
    let root = state.wb.workspace_root().display().to_string();
    match state.manifest.load_ide_config(&root).await {
        Ok(cfg) => (StatusCode::OK, Json(serde_json::to_value(cfg).unwrap_or_default())).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct ConfigPatchReq {
    toml_patch: String,
}

async fn api_config_post(State(state): State<AppState>, Json(req): Json<ConfigPatchReq>) -> Response {
    let root = state.wb.workspace_root().display().to_string();
    match state.manifest.save_ide_config_patch(&root, &req.toml_patch).await {
        Ok(cfg) => (StatusCode::OK, Json(serde_json::to_value(cfg).unwrap_or_default())).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn api_ollama_models(State(state): State<AppState>) -> Json<Value> {
    let models = state.outbound.list_local_ollama_models().await.unwrap_or_default();
    Json(json!({ "models": models }))
}

fn content_type_for(path: &Path) -> &'static str {
    match path.extension().and_then(|s| s.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("wasm") => "application/wasm",
        Some("ttf") => "font/ttf",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

async fn handle_static_ui(State(state): State<AppState>, uri: Uri) -> Response {
    let Some(dist) = state.ui_dist.as_deref() else {
        return (StatusCode::NOT_FOUND, "UI bundle not mounted").into_response();
    };
    let req_path = uri.path().trim_start_matches('/');
    let rel = if req_path.is_empty() { "index.html" } else { req_path };
    let safe_ok = Path::new(rel)
        .components()
        .all(|c| matches!(c, Component::Normal(_)));
    if !safe_ok {
        return (StatusCode::BAD_REQUEST, "invalid path").into_response();
    }
    let mut candidate = dist.join(rel);
    if !candidate.is_file() {
        candidate = dist.join("index.html");
    }
    match fs::read(&candidate) {
        Ok(bytes) => {
            let ct = content_type_for(&candidate);
            (StatusCode::OK, [("content-type", ct)], bytes).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}
