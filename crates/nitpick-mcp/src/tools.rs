use nitpick_borrow::BorrowAnalyzer;
use nitpick_failsafe::FailsafeGraphAnalyzer;
use nitpick_limits::LimitRuleAnalyzer;
use nitpick_proto::constants::{ALL_MCP_PROMPTS, ALL_MCP_RESOURCES, ALL_MCP_TOOLS};
use nitpick_proto::domain::{
    ChatRole, DiffHunkInput, McpChatPostMessageRequest, McpChatProposeDiffRequest,
    ShadowWorkspaceSnapshot, StreamChunkMeta,
};
use nitpick_proto::error::NitpickProtoError;
use nitpick_proto::ports::{
    BorrowModelPort, ChatStorePort, CompilerOraclePort, DocsIndexPort, FailsafeGraphPort,
    LimitRulePort, SyntaxEnginePort, WorkbenchBridgePort, WorkspaceManifestPort, Z3VerifierPort,
};
use serde_json::{json, Value};

use crate::catalog::{prompt_spec, resource_spec, tool_spec};
use crate::transport::AppState;

async fn pane_snapshot(state: &AppState, name: &str) -> Result<Value, (i32, String)> {
    let snapshot = state
        .wb
        .get_pane_snapshot(name)
        .await
        .map_err(|e| (-32000, e.to_string()))?;
    if name == "z3" {
        if let Some(job) = snapshot["proofJobId"].as_str() {
            return Ok(match state.z3.query_status(job).await {
                Ok(report) => json!(report),
                Err(e) => json!({ "pane": "z3", "status": "unavailable", "error": e.to_string() }),
            });
        }
    }
    Ok(snapshot)
}

pub fn list_tools_payload() -> Value {
    let tools: Vec<Value> = ALL_MCP_TOOLS
        .iter()
        .filter_map(|name| {
            let (description, input_schema) = tool_spec(name)?;
            Some(json!({
                "name": name,
                "description": description,
                "inputSchema": input_schema,
            }))
        })
        .collect();
    json!({ "tools": tools })
}

pub fn path_to_file_uri(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut uri = String::from("file://");
    if !text.starts_with('/') {
        uri.push('/');
    }
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

pub fn list_resource_templates_payload() -> Value {
    json!({
        "resourceTemplates": [{
            "uriTemplate": "nitpick://docs/spec/{slug}",
            "name": "Offline Nitpick Spec Section",
            "description": "Best-matching full Markdown section from the bundled Nitpick reference for a topic slug, keyword, or diagnostic code.",
            "mimeType": "text/markdown",
        }]
    })
}

pub fn list_resources_payload() -> Value {
    let resources: Vec<Value> = ALL_MCP_RESOURCES
        .iter()
        .filter_map(|uri| {
            let (name, description, mime_type) = resource_spec(uri)?;
            Some(json!({
                "uri": uri,
                "name": name,
                "description": description,
                "mimeType": mime_type,
            }))
        })
        .collect();
    json!({ "resources": resources })
}

pub fn list_prompts_payload() -> Value {
    let prompts: Vec<Value> = ALL_MCP_PROMPTS
        .iter()
        .filter_map(|name| {
            let (description, arguments, _) = prompt_spec(name)?;
            Some(json!({
                "name": name,
                "description": description,
                "arguments": arguments,
            }))
        })
        .collect();
    json!({ "prompts": prompts })
}

pub async fn read_resource(state: &AppState, uri: &str) -> Result<Value, (i32, String)> {
    match uri {
        "nitpick://workspace/manifest" => {
            let root = state.wb.workspace_root();
            let manifest_path = root.join("nitpick.toml");
            let manifest = if manifest_path.is_file() {
                state
                    .manifest
                    .load_manifest(&manifest_path.display().to_string())
                    .await
                    .ok()
            } else {
                None
            };
            let ide_config = state
                .manifest
                .load_ide_config(&root.display().to_string())
                .await
                .ok();
            let payload = serde_json::json!({
                "workspaceRoot": root.display().to_string(),
                "manifest": manifest,
                "profile": ide_config.as_ref().map(|c| &c.profile),
            });
            Ok(json!({
                "contents": [{ "uri": uri, "mimeType": "application/json", "text": payload.to_string() }]
            }))
        }
        "nitpick://workspace/diagnostics" => {
            let diagnostics = state
                .wb
                .get_pane_snapshot("diagnostics")
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            Ok(
                json!({ "contents": [{ "uri": uri, "mimeType": "application/json", "text": diagnostics.to_string() }] }),
            )
        }
        "nitpick://workspace/failsafe-ledger" => {
            let snap = state
                .wb
                .get_pane_snapshot("failsafe")
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            Ok(json!({
                "contents": [{ "uri": uri, "mimeType": "application/json", "text": snap.to_string() }]
            }))
        }
        "nitpick://workspace/obligations" => {
            let status = pane_snapshot(state, "z3").await?;
            Ok(json!({
                "contents": [{ "uri": uri, "mimeType": "application/json", "text": serde_json::to_string(&status).unwrap_or_default() }]
            }))
        }
        "nitpick://chat/active-thread" => {
            let context = state.wb.get_context().await.map_err(chat_error)?;
            let msgs = state
                .chat
                .read_latest(context.active_thread_id.as_deref().unwrap_or("default"), 50)
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            Ok(json!({
                "contents": [{ "uri": uri, "mimeType": "application/json", "text": serde_json::to_string(&msgs).unwrap_or_default() }]
            }))
        }
        u if u.starts_with("nitpick://docs/spec/") => {
            let slug = percent_decode(u.trim_start_matches("nitpick://docs/spec/"));
            // The page is the best-matching section, whole, not a search excerpt.
            let section = state
                .docs
                .best_section(&slug)
                .map_err(|e| (-32000, e.to_string()))?;
            let text = section.map_or_else(
                || format!("No section of the offline reference matches `{slug}`."),
                |s| format!("<!-- {} -->\n{}", s.rel_path, s.markdown),
            );
            Ok(json!({
                "contents": [{ "uri": uri, "mimeType": "text/markdown", "text": text }]
            }))
        }
        _ => Err((-32602, format!("unknown resource URI `{uri}`"))),
    }
}

/// Decodes `%XX` escapes in a resource URI's last part, so `limit%20rules`
/// searches for two words. Anything malformed is kept as written.
fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        let escaped = (bytes[idx] == b'%')
            .then(|| raw.get(idx + 1..idx + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if let Some(byte) = escaped {
            out.push(byte);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The workflow text for a prompt, with the file the caller named filled in.
pub fn get_prompt(name: &str, arguments: &Value) -> Result<Value, (i32, String)> {
    let (description, _, body) = prompt_spec(name)
        .filter(|_| ALL_MCP_PROMPTS.contains(&name))
        .ok_or((-32602, format!("unknown prompt `{name}`")))?;
    let file = ["entryRelPath", "relPath"]
        .iter()
        .find_map(|key| arguments.get(key).and_then(Value::as_str))
        .filter(|path| !path.trim().is_empty())
        .map_or_else(
            || "the active file (`ide.workbench.get_context` names it)".to_owned(),
            |path| format!("`{path}`"),
        );
    Ok(json!({
        "description": description,
        "messages": [{
            "role": "user",
            "content": { "type": "text", "text": body.replace("{entry}", &file) }
        }]
    }))
}

async fn run_check(state: &AppState, args: &Value, action: &str) -> Result<Value, (i32, String)> {
    if !matches!(action, "check" | "verify" | "fmt_check") {
        return Err((
            -32602,
            format!("`{action}` unavailable. Supported actions: check, fmt_check, verify"),
        ));
    }
    let entry = args["entryRelPath"].as_str().unwrap_or("src/main.npk");
    state
        .wb
        .resolve(entry)
        .map_err(|e| (-32602, e.to_string()))?;
    let root = state.wb.workspace_root().display().to_string();
    let cfg = state
        .manifest
        .load_ide_config(&root)
        .await
        .map_err(|e| (-32000, e.to_string()))?;
    if action == "fmt_check" {
        let (src, _, _) = state
            .wb
            .read_buffer(entry, true)
            .map_err(|e| (-32602, e.to_string()))?;
        let output = state
            .formatter
            .format_source(&src, &cfg.formatter)
            .map_err(|e| (-32000, e.to_string()))?;
        return Ok(
            json!({"action": action, "exitCode": i32::from(output.changed), "changed": output.changed}),
        );
    }
    let snapshot = ShadowWorkspaceSnapshot {
        workspace_root: root,
        unsaved_buffers: state.wb.unsaved_buffers(),
        extra_picky_no_wildx: cfg.toolchain.extra_picky_no_wildx,
    };
    let oracle = nitpick_oracle::NpkcOracle::new(entry);
    let verify = action == "verify";
    let (bundle, scripts) = oracle
        .run(snapshot, verify)
        .await
        .map_err(|e| (-32000, e.to_string()))?;
    state
        .wb
        .set_pane_snapshot("diagnostics", json!(bundle.diagnostics));
    if !verify || !bundle.clean_exit {
        return Ok(
            json!({"action": action, "exitCode": i32::from(!bundle.clean_exit), "diagnostics": bundle.diagnostics}),
        );
    }
    let result = state
        .z3
        .verify_batches(
            bundle.smt_rows,
            scripts,
            cfg.verify.tier1_rlimit,
            cfg.verify.tier1_timeout_ms,
        )
        .await
        .map_err(|e| (-32000, e.to_string()))?;
    let status = serde_json::to_value(result).map_err(|e| (-32000, e.to_string()))?;
    state.wb.set_pane_snapshot("z3", status.clone());
    Ok(status)
}

// A malformed thread id must not redirect the sender into the default thread.
fn chat_thread(args: &Value) -> Result<Option<&str>, (i32, String)> {
    args.get("threadId")
        .map(|value| {
            value
                .as_str()
                .filter(|tid| !tid.trim().is_empty())
                .ok_or((-32602, "threadId must be a nonempty string".to_owned()))
        })
        .transpose()
}

fn chat_error(err: NitpickProtoError) -> (i32, String) {
    let code = if matches!(err, NitpickProtoError::InvalidChatRequest { .. }) {
        -32602
    } else {
        -32000
    };
    (code, err.to_string())
}

pub async fn dispatch_tool_call(
    state: &AppState,
    name: &str,
    args: &Value,
) -> Result<Value, (i32, String)> {
    let payload = match name {
        "ide.chat.list_threads" => {
            let threads = state
                .chat_threads(&state.wb.list_proposals())
                .map_err(chat_error)?;
            let context = state.wb.get_context().await.map_err(chat_error)?;
            json!({ "activeThreadId": context.active_thread_id, "threads": threads })
        }
        "ide.chat.read_thread" => {
            let tid = chat_thread(args)?;
            let after = args.get("afterSeq").and_then(Value::as_u64).unwrap_or(0);
            // Clamped before the store casts to SQLite's signed LIMIT, where
            // a huge u64 became -1 (unlimited) and returned the whole thread.
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(50)
                .clamp(1, 500) as usize;
            let msgs = state
                .chat
                .read_thread(tid, after, limit)
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            let latest = msgs.last().map_or(after, |m| m.seq);
            json!({ "threadId": tid.unwrap_or("default"), "latestSeq": latest, "messages": msgs })
        }
        "ide.chat.post_message" => {
            let role = match args.get("role").map(Value::as_str) {
                Some(Some("auditor")) => ChatRole::Auditor,
                Some(Some("system")) => ChatRole::System,
                Some(Some("assistant")) | None => ChatRole::Assistant,
                _ => return Err((-32602, "invalid chat role".to_owned())),
            };
            let stream = args
                .get("stream")
                .map(|s| serde_json::from_value::<StreamChunkMeta>(s.clone()))
                .transpose()
                .map_err(|e| (-32602, format!("invalid stream: {e}")))?;
            let markdown = args
                .get("markdown")
                .and_then(Value::as_str)
                .ok_or((-32602, "`markdown` is required".to_owned()))?;
            if stream.is_none() && markdown.trim().is_empty() {
                return Err((-32602, "`markdown` must not be empty".to_owned()));
            }
            let req = McpChatPostMessageRequest {
                thread_id: chat_thread(args)?.map(str::to_owned),
                agent_badge: args
                    .get("agentBadge")
                    .and_then(Value::as_str)
                    .unwrap_or("External Agent")
                    .to_owned(),
                role: Some(role),
                markdown: markdown.to_owned(),
                correlation_id: args
                    .get("correlationId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                stream,
            };
            let msg = state.chat.post_message(&req).await.map_err(chat_error)?;
            serde_json::to_value(msg).unwrap_or_default()
        }
        "ide.chat.await_user_reply" => {
            let tid = chat_thread(args)?;
            let root = state.wb.workspace_root().display().to_string();
            let cfg = state
                .manifest
                .load_ide_config(&root)
                .await
                .map_err(chat_error)?;
            let max_wait = u64::from(cfg.mcp_server.await_reply_max_sec);
            let timeout_sec = match args.get("timeoutSec") {
                Some(value) => value
                    .as_u64()
                    .ok_or((
                        -32602,
                        "timeoutSec must be a nonnegative integer".to_owned(),
                    ))?
                    .min(max_wait),
                None => max_wait,
            } as u32;
            let resp = if let Some(request_state) = args.get("requestState") {
                let saved = request_state
                    .as_str()
                    .ok_or((-32602, "invalid requestState".to_owned()))?;
                state.chat.resume_user_reply(tid, saved, timeout_sec).await
            } else {
                let prompt = args
                    .get("promptMarkdown")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or((
                        -32602,
                        "a promptMarkdown or requestState is required".to_owned(),
                    ))?;
                let choices = args
                    .get("quickChoices")
                    .map(|values| serde_json::from_value::<Vec<String>>(values.clone()))
                    .transpose()
                    .map_err(|e| (-32602, format!("invalid quickChoices: {e}")))?
                    .unwrap_or_default();
                if choices.iter().any(|c| c.trim().is_empty()) {
                    return Err((
                        -32602,
                        "quickChoices cannot contain empty answers".to_owned(),
                    ));
                }
                state
                    .chat
                    .await_user_reply(tid, prompt, &choices, timeout_sec)
                    .await
            }
            .map_err(chat_error)?;
            serde_json::to_value(resp).unwrap_or_default()
        }
        "ide.chat.propose_diff" => {
            let hunks: Vec<DiffHunkInput> = serde_json::from_value(args["hunks"].clone())
                .map_err(|e| (-32602, format!("invalid diff proposal: {e}")))?;
            let req = McpChatProposeDiffRequest {
                thread_id: chat_thread(args)?.map(str::to_owned),
                agent_badge: args
                    .get("agentBadge")
                    .and_then(Value::as_str)
                    .unwrap_or("External Agent")
                    .to_owned(),
                title: args
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Proposed diff")
                    .to_owned(),
                rationale_markdown: args
                    .get("rationaleMarkdown")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                hunks,
            };
            let id = state
                .wb
                .propose_diff(&req)
                .await
                .map_err(|e| (-32602, e.to_string()))?;
            json!({ "proposalId": id, "status": "pending_user_approval" })
        }
        "ide.workbench.get_context" => {
            let ctx = state
                .wb
                .get_context()
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            serde_json::to_value(ctx).unwrap_or_default()
        }
        "ide.workbench.read_buffer" => {
            let rel = args
                .get("relPath")
                .and_then(Value::as_str)
                .ok_or((-32602, "missing relPath".to_owned()))?;
            let prefer = args
                .get("preferUnsavedBuffer")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let (content, is_dirty, sha) = state
                .wb
                .read_buffer(rel, prefer)
                .map_err(|e| (-32602, e.to_string()))?;
            // The hash is of the whole file whatever range is returned, since
            // that is what a diff proposal is checked against. For the same
            // reason `content` is the file's own bytes, line endings and all.
            let lines: Vec<&str> = content.split_inclusive('\n').collect();
            let total = lines.len();
            let crlf = lines.iter().filter(|l| l.ends_with("\r\n")).count();
            let lf = lines.iter().filter(|l| l.ends_with('\n')).count() - crlf;
            let line_ending = match (lf, crlf) {
                (0, 0) => "none",
                (_, 0) => "lf",
                (0, _) => "crlf",
                _ => "mixed",
            };
            let line_arg = |key: &str| {
                args.get(key)
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
            };
            let start = line_arg("startLine").unwrap_or(1).max(1);
            let end = line_arg("endLine").unwrap_or(total).min(total);
            let width = total.to_string().len();
            let (mut plain, mut numbered) = (String::new(), String::new());
            for (number, line) in lines.iter().enumerate().map(|(i, l)| (i + 1, l)) {
                if number >= start && number <= end {
                    plain.push_str(line);
                    let shown = line.strip_suffix('\n').unwrap_or(line);
                    let shown = shown.strip_suffix('\r').unwrap_or(shown);
                    numbered.push_str(&format!("{number:>width$} | {shown}\n"));
                }
            }
            json!({
                "relPath": rel, "isDirty": is_dirty, "sha256": sha, "totalLines": total,
                "startLine": start, "endLine": end.max(start.saturating_sub(1)),
                "content": plain, "numberedContent": numbered,
                "lineEnding": line_ending, "finalNewline": content.ends_with('\n'),
            })
        }
        "ide.workbench.open_location" => {
            let rel = args
                .get("relPath")
                .and_then(Value::as_str)
                .ok_or((-32602, "missing relPath".to_owned()))?;
            let position = |key: &str| match args.get(key) {
                None => Ok(1),
                Some(value) => value
                    .as_u64()
                    .filter(|n| *n >= 1)
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or((
                        -32602,
                        format!("{key} must be an integer from 1 to {}", u32::MAX),
                    )),
            };
            let line = position("line")?;
            let col = position("col")?;
            state
                .wb
                .open_location(rel, line, col)
                .await
                .map_err(|e| (-32602, e.to_string()))?;
            json!({ "opened": true })
        }
        "ide.workbench.get_diff_status" => {
            let id = args
                .get("proposalId")
                .and_then(Value::as_str)
                .ok_or((-32602, "missing proposalId".to_owned()))?;
            let status = state
                .wb
                .get_diff_status(id)
                .await
                .map_err(|e| (-32602, e.to_string()))?;
            json!({ "proposalId": id, "status": status })
        }
        "ide.pane.get_snapshot" => {
            let pane = args
                .get("pane")
                .and_then(Value::as_str)
                .unwrap_or("failsafe");
            let snapshot = pane_snapshot(state, pane).await?;
            if snapshot.is_array() {
                json!({ "pane": pane, pane: snapshot })
            } else {
                snapshot
            }
        }
        "nitpick.graph.failsafe" => {
            let entry = args
                .get("entryRelPath")
                .and_then(Value::as_str)
                .unwrap_or("src/main.npk");
            let filter = args.get("errorFilter").and_then(Value::as_str);
            let src = state
                .wb
                .read_buffer(entry, true)
                .map(|(c, _, _)| c)
                .map_err(|e| (-32602, e.to_string()))?;
            let root = state.wb.workspace_root().display().to_string();
            let cfg = state
                .manifest
                .load_ide_config(&root)
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            let oracle = nitpick_oracle::NpkcOracle::new(entry);
            let bundle = oracle
                .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                    workspace_root: root,
                    unsaved_buffers: state.wb.unsaved_buffers(),
                    extra_picky_no_wildx: cfg.toolchain.extra_picky_no_wildx,
                })
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            let uri = path_to_file_uri(&state.wb.workspace_root().join(entry));
            let dag = FailsafeGraphAnalyzer::with_source(uri, src)
                .compute_failsafe_dag(&bundle, filter)
                .map_err(|e| (-32000, e.to_string()))?;
            serde_json::to_value(dag).unwrap_or_default()
        }
        "nitpick.graph.borrows" => {
            let rel = args
                .get("relPath")
                .and_then(Value::as_str)
                .unwrap_or("src/main.npk");
            let asked = args.get("fnName").and_then(Value::as_str);
            let src = state
                .wb
                .read_buffer(rel, true)
                .map(|(c, _, _)| c)
                .map_err(|e| (-32602, e.to_string()))?;
            let analyzer = BorrowAnalyzer::with_source(src);
            let fn_name = analyzer.choose_function(asked, None);
            let names: Vec<String> = analyzer.functions().into_iter().map(|f| f.name).collect();
            if asked.is_some() && !names.contains(&fn_name) {
                return Err((
                    -32602,
                    format!(
                        "{rel} has no function `{fn_name}`. It has: {}",
                        names.join(", ")
                    ),
                ));
            }
            let model = analyzer
                .compute_borrow_swimlanes(&Default::default(), rel, &fn_name)
                .map_err(|e| (-32000, e.to_string()))?;
            serde_json::to_value(model).unwrap_or_default()
        }
        "nitpick.limits.evaluate" => {
            let rel = args
                .get("relPath")
                .and_then(Value::as_str)
                .unwrap_or("src/main.npk");
            let src = state
                .wb
                .read_buffer(rel, true)
                .map(|(c, _, _)| c)
                .map_err(|e| (-32602, e.to_string()))?;
            let cst = state.syntax.parse_cst(&src);
            let report = LimitRuleAnalyzer::new()
                .analyze_rules(&cst, &Default::default())
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            serde_json::to_value(report).unwrap_or_default()
        }
        "nitpick.verify.z3" => run_check(state, args, "verify").await?,
        "nitpick.docs.lookup" => {
            if let Some(id) = args.get("sectionId").and_then(Value::as_u64) {
                let section = u32::try_from(id)
                    .ok()
                    .and_then(|id| state.docs.section(id))
                    .ok_or_else(|| (-32602, format!("no reference section has id {id}")))?;
                serde_json::to_value(section).unwrap_or_default()
            } else if let Some(code) = args.get("errorCode").and_then(Value::as_str) {
                let card = state
                    .docs
                    .doc_for_error_code(code)
                    .await
                    .map_err(|e| (-32000, e.to_string()))?;
                match card {
                    Some(card) => serde_json::to_value(card).unwrap_or_default(),
                    None => json!({
                        "found": false,
                        "errorCode": code,
                        "message": format!("The bundled reference has no section about `{code}`."),
                    }),
                }
            } else {
                let q = args
                    .get("query")
                    .or_else(|| args.get("keyword"))
                    .and_then(Value::as_str)
                    .unwrap_or("failsafe");
                let hits = state
                    .docs
                    .search_docs(q, 5)
                    .await
                    .map_err(|e| (-32000, e.to_string()))?;
                json!({ "results": hits })
            }
        }
        "nitpick.build.run_gated" => {
            let action = args.get("action").and_then(Value::as_str).unwrap_or("");
            run_check(state, args, action).await?
        }
        _ => return Err((-32601, format!("unknown MCP tool `{name}`"))),
    };

    // MCP 2025-11-25 allows only an object in `structuredContent`.
    let payload = if payload.is_object() {
        payload
    } else {
        json!({ "result": payload })
    };
    Ok(json!({
        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&payload).unwrap_or_default() }],
        "structuredContent": payload
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A diff proposal is checked byte for byte against the file, so what
    /// an agent reads must be the file's own bytes: its line endings and
    /// whether it ends in a newline.
    #[tokio::test]
    async fn read_buffer_returns_the_text_byte_for_byte() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempfile::tempdir()?;
        let state = AppState::build_with_state(
            dir.path().into(),
            "test".into(),
            None,
            dir.path().join("state"),
        )?;
        let text = "mod:a;\r\nint32:x = 1i32;\r\nint32:y = 2i32;";
        std::fs::write(dir.path().join("a.npk"), text)?;
        let read = |args: Value| {
            let state = &state;
            async move {
                let result = dispatch_tool_call(state, "ide.workbench.read_buffer", &args)
                    .await
                    .map_err(|(_, why)| why)?;
                let text = result["content"][0]["text"].as_str().unwrap_or_default();
                serde_json::from_str::<Value>(text).map_err(|e| e.to_string())
            }
        };
        let whole = read(json!({"relPath": "a.npk"})).await?;
        assert_eq!(whole["content"], text);
        assert_eq!(whole["lineEnding"], "crlf");
        assert_eq!(whole["finalNewline"], false);
        assert_eq!(whole["totalLines"], 3);
        let part = read(json!({"relPath": "a.npk", "startLine": 2, "endLine": 2})).await?;
        assert_eq!(part["content"], "int32:x = 1i32;\r\n");
        assert_eq!(part["numberedContent"], "2 | int32:x = 1i32;\n");
        Ok(())
    }

    /// MCP 2025-11-25 asks for an object in `structuredContent`; a client
    /// that checks replies against it refuses a list or a `null`.
    #[tokio::test]
    async fn structured_results_are_objects() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let state = AppState::build_with_state(
            dir.path().into(),
            "test".into(),
            None,
            dir.path().join("state"),
        )?;
        std::fs::write(dir.path().join("a.npk"), "mod:a;\n")?;
        state
            .wb
            .set_pane_snapshot("diagnostics", json!([{"code": "NITPICK-LEX-001"}]));
        let mut results = Vec::new();
        for (name, args) in [
            ("nitpick.docs.lookup", json!({"query": "failsafe"})),
            (
                "nitpick.docs.lookup",
                json!({"errorCode": "NITPICK-REACH-002"}),
            ),
            (
                "nitpick.docs.lookup",
                json!({"errorCode": "NITPICK-NONE-999"}),
            ),
            ("nitpick.docs.lookup", json!({"sectionId": 0})),
            ("ide.pane.get_snapshot", json!({"pane": "diagnostics"})),
            ("ide.pane.get_snapshot", json!({"pane": "failsafe"})),
            ("ide.chat.list_threads", json!({})),
            ("ide.chat.read_thread", json!({})),
            ("ide.workbench.get_context", json!({})),
            ("ide.workbench.read_buffer", json!({"relPath": "a.npk"})),
            ("nitpick.graph.borrows", json!({"relPath": "a.npk"})),
            ("nitpick.limits.evaluate", json!({"relPath": "a.npk"})),
        ] {
            let result = dispatch_tool_call(&state, name, &args)
                .await
                .map_err(|(_, why)| format!("{name}: {why}"))?;
            let structured = result["structuredContent"].clone();
            assert!(structured.is_object(), "{name} {args}: {structured}");
            let text = result["content"][0]["text"].as_str().unwrap_or_default();
            assert_eq!(serde_json::from_str::<Value>(text)?, structured, "{name}");
            results.push(structured);
        }
        assert!(results[0]["results"]
            .as_array()
            .is_some_and(|hits| !hits.is_empty()));
        assert!(results[1]["sectionId"].is_number());
        assert_eq!(results[2]["found"], false);
        assert!(
            results[2]["message"]
                .as_str()
                .is_some_and(|why| why.contains("NITPICK-NONE-999")),
            "{}",
            results[2]
        );
        assert_eq!(
            results[4]["diagnostics"],
            json!([{"code": "NITPICK-LEX-001"}])
        );
        Ok(())
    }

    #[tokio::test]
    async fn invalid_chat_arguments_do_not_post_or_fall_back_to_default(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let state = AppState::build_with_state(
            dir.path().into(),
            "test".into(),
            None,
            dir.path().join("state"),
        )?;
        for args in [
            json!({"threadId": false, "markdown":"wrong thread"}),
            json!({"role":"user", "markdown":"wrong role"}),
            json!({"markdown":"missing key", "stream":{"chunkIndex":0,"final":false}}),
            json!({"markdown":"overflow", "correlationId":"key", "stream":{"chunkIndex":4294967296_u64,"final":true}}),
        ] {
            let result = dispatch_tool_call(&state, "ide.chat.post_message", &args).await;
            assert!(matches!(result, Err((-32602, _))), "{result:?}");
        }
        let args = json!({"promptMarkdown":"Bad?", "quickChoices":["Yes",1], "timeoutSec":0});
        let result = dispatch_tool_call(&state, "ide.chat.await_user_reply", &args).await;
        assert!(matches!(result, Err((-32602, _))));
        assert!(state.chat.read_latest("default", 10).await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn active_thread_resource_uses_latest_messages_of_selected_thread(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let state = AppState::build_with_state(
            dir.path().into(),
            "test".into(),
            None,
            dir.path().join("state"),
        )?;
        state.wb.report_view(nitpick_wb_ipc::ViewReport {
            active_thread_id: Some("review".into()),
            ..Default::default()
        });
        for n in 0..51 {
            state.chat.submit_user_reply("review", &n.to_string())?;
        }
        let payload = read_resource(&state, "nitpick://chat/active-thread")
            .await
            .map_err(|(_, s)| s)?;
        let records: Vec<Value> = serde_json::from_str(
            payload["contents"][0]["text"]
                .as_str()
                .ok_or("missing chat")?,
        )?;
        assert_eq!(records.len(), 50);
        assert_eq!(records[0]["markdown"], "1");
        assert_eq!(records[49]["markdown"], "50");
        Ok(())
    }

    /// A line or column that does not fit is refused, not cut down to
    /// another place in the file.
    #[tokio::test]
    async fn open_location_refuses_a_position_that_does_not_fit(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let state = AppState::build_with_state(
            dir.path().into(),
            "test".into(),
            None,
            dir.path().join("state"),
        )?;
        std::fs::write(dir.path().join("a.npk"), "mod:a;\n")?;
        for args in [
            json!({"relPath": "a.npk", "line": 4294967297_u64}),
            json!({"relPath": "a.npk", "line": 2, "col": 4294967296_u64}),
            json!({"relPath": "a.npk", "line": 0}),
            json!({"relPath": "a.npk", "line": -3}),
            json!({"relPath": "a.npk", "col": "7"}),
        ] {
            let result = dispatch_tool_call(&state, "ide.workbench.open_location", &args).await;
            assert!(matches!(result, Err((-32602, _))), "{args}: {result:?}");
        }
        let args = json!({"relPath": "a.npk", "line": 4294967295_u64, "col": 3});
        dispatch_tool_call(&state, "ide.workbench.open_location", &args)
            .await
            .map_err(|(_, why)| why)?;
        let context = state.wb.get_context().await?;
        assert_eq!(context.cursor_line, u32::MAX);
        assert_eq!(context.cursor_col, 3);
        dispatch_tool_call(
            &state,
            "ide.workbench.open_location",
            &json!({"relPath": "a.npk"}),
        )
        .await
        .map_err(|(_, why)| why)?;
        let context = state.wb.get_context().await?;
        assert_eq!((context.cursor_line, context.cursor_col), (1, 1));
        Ok(())
    }

    #[test]
    fn resource_slugs_are_percent_decoded() {
        assert_eq!(percent_decode("limit%20rules"), "limit rules");
        assert_eq!(percent_decode("NITPICK-REACH-002"), "NITPICK-REACH-002");
        assert_eq!(percent_decode("50%"), "50%");
        assert_eq!(percent_decode("a%zzb"), "a%zzb");
        assert_eq!(percent_decode("caf%C3%A9"), "café");
    }
}
