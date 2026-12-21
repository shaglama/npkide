use nitpick_borrow::BorrowAnalyzer;
use nitpick_failsafe::FailsafeGraphAnalyzer;
use nitpick_limits::LimitRuleAnalyzer;
use nitpick_proto::constants::{ALL_MCP_PROMPTS, ALL_MCP_RESOURCES, ALL_MCP_TOOLS};
use nitpick_proto::domain::{
    ChatRole, DiffHunkInput, McpChatPostMessageRequest, McpChatProposeDiffRequest,
    ShadowWorkspaceSnapshot, StreamChunkMeta,
};
use nitpick_proto::ports::{
    BorrowModelPort, ChatStorePort, CompilerOraclePort, DocsIndexPort, FailsafeGraphPort,
    LimitRulePort, SyntaxEnginePort, WorkbenchBridgePort, WorkspaceManifestPort,
};
use serde_json::{json, Value};

use crate::catalog::{prompt_spec, resource_spec, tool_spec};
use crate::transport::AppState;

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
        "nitpick://workspace/manifest" => Ok(json!({
            "contents": [{ "uri": uri, "mimeType": "application/json", "text": serde_json::json!({ "workspaceRoot": state.wb.workspace_root().display().to_string() }).to_string() }]
        })),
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
            let status = state
                .wb
                .get_pane_snapshot("z3")
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            Ok(json!({
                "contents": [{ "uri": uri, "mimeType": "application/json", "text": serde_json::to_string(&status).unwrap_or_default() }]
            }))
        }
        "nitpick://chat/active-thread" => {
            let msgs = state
                .chat
                .read_thread(None, 0, 50)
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
    let (bundle, scripts) =
        tokio::task::spawn_blocking(move || oracle.run_with_scripts(&snapshot, verify))
            .await
            .map_err(|e| (-32000, e.to_string()))?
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
            &bundle.smt_rows,
            &scripts,
            cfg.verify.tier1_rlimit,
            cfg.verify.tier1_timeout_ms,
        )
        .await
        .map_err(|e| (-32000, e.to_string()))?;
    let status = serde_json::to_value(result).map_err(|e| (-32000, e.to_string()))?;
    state.wb.set_pane_snapshot("z3", status.clone());
    Ok(status)
}

pub async fn dispatch_tool_call(
    state: &AppState,
    name: &str,
    args: &Value,
) -> Result<Value, (i32, String)> {
    let payload = match name {
        "ide.chat.list_threads" => {
            let threads = state
                .chat
                .list_threads()
                .map_err(|e| (-32000, e.to_string()))?;
            // The workbench shows the `default` thread; there is no other
            // notion of an active thread, so do not invent one from sort order.
            let active = if threads.is_empty() || threads.iter().any(|t| t == "default") {
                json!("default")
            } else {
                Value::Null
            };
            json!({ "activeThreadId": active, "threads": threads })
        }
        "ide.chat.read_thread" => {
            let tid = args.get("threadId").and_then(Value::as_str);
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
            let role = match args.get("role").and_then(Value::as_str) {
                Some("auditor") => Some(ChatRole::Auditor),
                Some("system") => Some(ChatRole::System),
                _ => Some(ChatRole::Assistant),
            };
            let stream = args.get("stream").map(|s| StreamChunkMeta {
                chunk_index: s.get("chunkIndex").and_then(Value::as_u64).unwrap_or(0) as u32,
                is_final: s.get("final").and_then(Value::as_bool).unwrap_or(true),
            });
            let markdown = args
                .get("markdown")
                .and_then(Value::as_str)
                .ok_or((-32602, "`markdown` is required".to_owned()))?;
            if stream.is_none() && markdown.trim().is_empty() {
                return Err((-32602, "`markdown` must not be empty".to_owned()));
            }
            let req = McpChatPostMessageRequest {
                thread_id: args
                    .get("threadId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                agent_badge: args
                    .get("agentBadge")
                    .and_then(Value::as_str)
                    .unwrap_or("External Agent")
                    .to_owned(),
                role,
                markdown: markdown.to_owned(),
                correlation_id: args
                    .get("correlationId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                stream,
            };
            let msg = state
                .chat
                .post_message(&req)
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            serde_json::to_value(msg).unwrap_or_default()
        }
        "ide.chat.await_user_reply" => {
            let tid = args.get("threadId").and_then(Value::as_str);
            let prompt = args
                .get("promptMarkdown")
                .and_then(Value::as_str)
                .unwrap_or("Awaiting reply");
            let choices: Vec<String> = args
                .get("quickChoices")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let timeout_sec = args
                .get("timeoutSec")
                .and_then(Value::as_u64)
                .unwrap_or(50)
                .clamp(1, 600) as u32;
            let resp = state
                .chat
                .await_user_reply(tid, prompt, &choices, timeout_sec)
                .await
                .map_err(|e| (-32000, e.to_string()))?;
            serde_json::to_value(resp).unwrap_or_default()
        }
        "ide.chat.propose_diff" => {
            let hunks: Vec<DiffHunkInput> = serde_json::from_value(args["hunks"].clone())
                .map_err(|e| (-32602, format!("invalid diff proposal: {e}")))?;
            let req = McpChatProposeDiffRequest {
                thread_id: args
                    .get("threadId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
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
            // that is what a diff proposal is checked against.
            let total = content.lines().count();
            let line_arg = |key: &str| {
                args.get(key)
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
            };
            let start = line_arg("startLine").unwrap_or(1).max(1);
            let end = line_arg("endLine").unwrap_or(total).min(total);
            let width = total.to_string().len();
            let (mut plain, mut numbered) = (String::new(), String::new());
            for (number, line) in content.lines().enumerate().map(|(i, l)| (i + 1, l)) {
                if number >= start && number <= end {
                    plain.push_str(line);
                    plain.push('\n');
                    numbered.push_str(&format!("{number:>width$} | {line}\n"));
                }
            }
            json!({
                "relPath": rel, "isDirty": is_dirty, "sha256": sha, "totalLines": total,
                "startLine": start, "endLine": end.max(start.saturating_sub(1)),
                "content": plain, "numberedContent": numbered,
            })
        }
        "ide.workbench.open_location" => {
            let rel = args
                .get("relPath")
                .and_then(Value::as_str)
                .ok_or((-32602, "missing relPath".to_owned()))?;
            let line = args.get("line").and_then(Value::as_u64).unwrap_or(1) as u32;
            let col = args.get("col").and_then(Value::as_u64).unwrap_or(1) as u32;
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
            state
                .wb
                .get_pane_snapshot(pane)
                .await
                .map_err(|e| (-32000, e.to_string()))?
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
            let dag = FailsafeGraphAnalyzer::with_source(format!("file:///{entry}"), src)
                .compute_failsafe_dag(&bundle, filter)
                .map_err(|e| (-32000, e.to_string()))?;
            serde_json::to_value(dag).unwrap_or_default()
        }
        "nitpick.graph.borrows" => {
            let rel = args
                .get("relPath")
                .and_then(Value::as_str)
                .unwrap_or("src/main.npk");
            let fn_name = args.get("fnName").and_then(Value::as_str).unwrap_or("main");
            let src = state
                .wb
                .read_buffer(rel, true)
                .map(|(c, _, _)| c)
                .map_err(|e| (-32602, e.to_string()))?;
            let model = BorrowAnalyzer::with_source(src)
                .compute_borrow_swimlanes(
                    &nitpick_proto::domain::NpkcAnalysisBundle {
                        clean_exit: true,
                        diagnostics: Vec::new(),
                        reach_arms: Vec::new(),
                        raw_escape_refs: String::new(),
                        smt_rows: Vec::new(),
                        emitted_ll_path: None,
                    },
                    rel,
                    fn_name,
                )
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
                .analyze_rules(
                    &cst,
                    &nitpick_proto::domain::NpkcAnalysisBundle {
                        clean_exit: true,
                        diagnostics: Vec::new(),
                        reach_arms: Vec::new(),
                        raw_escape_refs: String::new(),
                        smt_rows: Vec::new(),
                        emitted_ll_path: None,
                    },
                )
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
                serde_json::to_value(card).unwrap_or_default()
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
                serde_json::to_value(hits).unwrap_or_default()
            }
        }
        "nitpick.build.run_gated" => {
            let action = args.get("action").and_then(Value::as_str).unwrap_or("");
            run_check(state, args, action).await?
        }
        _ => return Err((-32601, format!("unknown MCP tool `{name}`"))),
    };

    Ok(json!({
        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&payload).unwrap_or_default() }],
        "structuredContent": payload
    }))
}

#[cfg(test)]
mod tests {
    use super::percent_decode;

    #[test]
    fn resource_slugs_are_percent_decoded() {
        assert_eq!(percent_decode("limit%20rules"), "limit rules");
        assert_eq!(percent_decode("NITPICK-REACH-002"), "NITPICK-REACH-002");
        assert_eq!(percent_decode("50%"), "50%");
        assert_eq!(percent_decode("a%zzb"), "a%zzb");
        assert_eq!(percent_decode("caf%C3%A9"), "café");
    }
}
