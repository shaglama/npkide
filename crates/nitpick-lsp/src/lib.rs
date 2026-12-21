#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

pub mod quickfixes;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CompletionItem, CompletionItemKind,
    CompletionOptions, InitializeParams, OneOf, Position, Range, ServerCapabilities,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit,
};
use nitpick_borrow::BorrowAnalyzer;
use nitpick_docs_index::OfflineDocsIndex;
use nitpick_failsafe::FailsafeGraphAnalyzer;
use nitpick_fmt::NitpickFormatter;
use nitpick_hir::build_item_tree;
use nitpick_limits::LimitRuleAnalyzer;
use nitpick_proto::constants::{
    LSP_BORROW_RANGES, LSP_DOC_AT_NODE, LSP_DUAL_OPT_DIFF, LSP_EVALUATE_RULE, LSP_FAILSAFE_PATHS,
    LSP_LIMIT_INFERENCE, LSP_NIKOS_REPORT, LSP_PACKAGE_GRAPH, LSP_PROOF_STATUS,
    LSP_SYNC_FAILSAFE_ARMS, LSP_VERIFY_ACTION,
};
use nitpick_proto::domain::{FormatConfig, NpkcAnalysisBundle};
use nitpick_proto::ports::{
    BorrowModelPort, FailsafeGraphPort, FormatterPort, LimitRulePort, SyntaxEnginePort,
};
use nitpick_syntax::{SyntaxEngine, KEYWORDS};
use serde_json::{json, Value};

#[derive(Debug, Default)]
pub struct LspState {
    pub buffers: BTreeMap<String, String>,
    docs: OnceLock<Option<OfflineDocsIndex>>,
}

fn server_capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        hover_provider: Some(lsp_types::HoverProviderCapability::Simple(true)),
        completion_provider: Some(CompletionOptions {
            resolve_provider: Some(false),
            trigger_characters: Some(vec![
                ":".to_owned(),
                ".".to_owned(),
                "$".to_owned(),
                "_".to_owned(),
            ]),
            ..CompletionOptions::default()
        }),
        document_formatting_provider: Some(OneOf::Left(true)),
        code_action_provider: Some(lsp_types::CodeActionProviderCapability::Simple(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        ..ServerCapabilities::default()
    }
}

fn empty_bundle() -> NpkcAnalysisBundle {
    NpkcAnalysisBundle {
        clean_exit: true,
        diagnostics: Vec::new(),
        reach_arms: Vec::new(),
        raw_escape_refs: String::new(),
        smt_rows: Vec::new(),
        emitted_ll_path: None,
    }
}

fn position_at(text: &str, offset: usize) -> Position {
    let prefix = &text[..offset];
    Position {
        line: prefix.bytes().filter(|b| *b == b'\n').count() as u32,
        character: prefix
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .encode_utf16()
            .count() as u32,
    }
}

fn word_at<'a>(text: &'a str, params: &Value) -> &'a str {
    let line = params
        .pointer("/position/line")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let col = params
        .pointer("/position/character")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let line = text.lines().nth(line).unwrap_or_default();
    let mut width = 0;
    let offset = line
        .char_indices()
        .find_map(|(i, ch)| {
            width += ch.len_utf16();
            (width > col).then_some(i)
        })
        .unwrap_or(line.len());
    let separator = |c: char| !c.is_ascii_alphanumeric() && c != '_';
    let start = line[..offset].rfind(separator).map_or(0, |pos| {
        pos + line[pos..].chars().next().map_or(0, char::len_utf8)
    });
    let end = line[offset..]
        .find(separator)
        .map_or(line.len(), |pos| offset + pos);
    &line[start..end]
}

fn doc_at(state: &LspState, params: &Value) -> Option<nitpick_proto::domain::DocCard> {
    let uri = params.pointer("/textDocument/uri")?.as_str()?;
    let word = word_at(state.buffers.get(uri)?, params);
    if word.is_empty() {
        return None;
    }
    let index = state
        .docs
        .get_or_init(|| OfflineDocsIndex::from_bundled().ok())
        .as_ref()?;
    index.lookup(word).ok().flatten()
}

pub fn handle_request_sync(state: &LspState, req: &Request) -> Response {
    let syntax = SyntaxEngine::new();
    let fmt = NitpickFormatter::new();
    let result: Result<Value, (i32, String)> = match req.method.as_str() {
        "textDocument/completion" => {
            let items: Vec<CompletionItem> = KEYWORDS
                .iter()
                .map(|kw| CompletionItem {
                    label: (*kw).to_owned(),
                    kind: Some(CompletionItemKind::KEYWORD),
                    ..CompletionItem::default()
                })
                .collect();
            Ok(serde_json::to_value(items).unwrap_or_default())
        }
        "textDocument/hover" => Ok(doc_at(state, &req.params).map_or(
            Value::Null,
            |card| json!({"contents":{"kind":"plaintext","value":card.markdown_excerpt}}),
        )),
        "textDocument/documentSymbol" => {
            let uri = req
                .params
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
            let tree = build_item_tree(text);
            let syms: Vec<Value> = tree
                .items
                .iter()
                .map(|i| {
                    use nitpick_hir::ItemKind;
                    let range = Range::new(position_at(text, i.start_byte as usize), position_at(text, i.end_byte as usize));
                    let kind = match i.kind {
                        ItemKind::Func | ItemKind::Extern => 12,
                        ItemKind::Struct => 23,
                        ItemKind::Enum => 10,
                        ItemKind::Trait => 11,
                        ItemKind::Impl => 5,
                        ItemKind::Error | ItemKind::Rules => 14,
                    };
                    json!({ "name": i.name, "kind": kind, "detail": format!("{:?}", i.kind), "range": range, "selectionRange": range })
                })
                .collect();
            Ok(Value::Array(syms))
        }
        "textDocument/formatting" => {
            let uri = req
                .params
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
            let cst = syntax.parse_cst(text);
            match fmt.format_file(
                &cst,
                &FormatConfig {
                    format_on_save: true,
                    max_width: 100,
                    indent_spaces: 4,
                },
            ) {
                Ok(out) if out.changed => {
                    let edit = TextEdit {
                        range: Range {
                            start: Position {
                                line: 0,
                                character: 0,
                            },
                            end: position_at(text, text.len()),
                        },
                        new_text: out.formatted_text,
                    };
                    Ok(serde_json::to_value(vec![edit]).unwrap_or_default())
                }
                Ok(_) => Ok(json!([])),
                Err(e) => Err((-32000, e.to_string())),
            }
        }
        "textDocument/codeAction" => {
            let uri = req
                .params
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
            let fixes = quickfixes::collect_quickfixes(text);
            let selection = req
                .params
                .get("range")
                .and_then(|v| serde_json::from_value::<Range>(v.clone()).ok());
            let actions: Vec<CodeActionOrCommand> = fixes
                .into_iter()
                .filter(|f| f.code == "NITPICK-LEX-003")
                .filter_map(|f| {
                    let edits: Vec<_> = f
                        .edits
                        .into_iter()
                        .map(|edit| {
                            let r = edit.range;
                            TextEdit {
                                range: Range::new(
                                    Position::new(r.start_line - 1, r.start_col - 1),
                                    Position::new(r.end_line - 1, r.end_col - 1),
                                ),
                                new_text: edit.new_text,
                            }
                        })
                        .collect();
                    if selection.is_some_and(|sel| {
                        !edits
                            .iter()
                            .any(|e| e.range.start <= sel.end && e.range.end >= sel.start)
                    }) {
                        return None;
                    }
                    Some(CodeActionOrCommand::CodeAction(CodeAction {
                        title: f.title,
                        kind: Some(CodeActionKind::QUICKFIX),
                        edit: Some(serde_json::from_value(json!({"changes":{(uri): edits}})).ok()?),
                        ..CodeAction::default()
                    }))
                })
                .collect();
            Ok(serde_json::to_value(actions).unwrap_or_default())
        }
        LSP_FAILSAFE_PATHS => {
            let uri = req
                .params
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
            match FailsafeGraphAnalyzer::with_source(uri, text)
                .compute_failsafe_dag(&empty_bundle(), None)
            {
                Ok(dag) => Ok(serde_json::to_value(dag).unwrap_or_default()),
                Err(e) => Err((-32000, e.to_string())),
            }
        }
        LSP_BORROW_RANGES => {
            let uri = req
                .params
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
            match BorrowAnalyzer::with_source(text).compute_borrow_swimlanes(
                &empty_bundle(),
                uri,
                "main",
            ) {
                Ok(model) => Ok(serde_json::to_value(model).unwrap_or_default()),
                Err(e) => Err((-32000, e.to_string())),
            }
        }
        LSP_LIMIT_INFERENCE => {
            let uri = req
                .params
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
            let cst = syntax.parse_cst(text);
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build() else {
                return Response::new_err(req.id.clone(), -32000, "runtime error".to_owned());
            };
            match runtime.block_on(LimitRuleAnalyzer::new().analyze_rules(&cst, &empty_bundle())) {
                Ok(rep) => Ok(serde_json::to_value(rep).unwrap_or_default()),
                Err(e) => Err((-32000, e.to_string())),
            }
        }
        LSP_DOC_AT_NODE => {
            Ok(serde_json::to_value(doc_at(state, &req.params)).unwrap_or(Value::Null))
        }
        LSP_SYNC_FAILSAFE_ARMS
        | LSP_EVALUATE_RULE
        | LSP_PROOF_STATUS
        | LSP_VERIFY_ACTION
        | LSP_NIKOS_REPORT
        | LSP_DUAL_OPT_DIFF
        | LSP_PACKAGE_GRAPH => Err((
            -32601,
            format!(
                "{} is not implemented by the stdio language server",
                req.method
            ),
        )),
        _ => Err((-32601, format!("unsupported LSP method `{}`", req.method))),
    };

    match result {
        Ok(val) => Response {
            id: req.id.clone(),
            result: Some(val),
            error: None,
        },
        Err((code, msg)) => Response::new_err(req.id.clone(), code, msg),
    }
}

pub fn run_connection(connection: Connection) -> Result<(), String> {
    let caps_json = serde_json::to_value(server_capabilities()).map_err(|e| e.to_string())?;
    let init_params = connection
        .initialize(caps_json)
        .map_err(|e| e.to_string())?;
    let _parsed: Result<InitializeParams, _> = serde_json::from_value(init_params);

    let mut state = LspState::default();
    for msg in &connection.receiver {
        match msg {
            Message::Request(req) => {
                if connection
                    .handle_shutdown(&req)
                    .map_err(|e| e.to_string())?
                {
                    return Ok(());
                }
                let resp = handle_request_sync(&state, &req);
                connection
                    .sender
                    .send(Message::Response(resp))
                    .map_err(|e| e.to_string())?;
            }
            Message::Notification(notif) => {
                let uri = notif
                    .params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let version = notif.params.pointer("/textDocument/version").cloned();
                let changed = matches!(
                    notif.method.as_str(),
                    "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didClose"
                );
                handle_notification(&mut state, notif);
                if let Some(uri) = uri.filter(|_| changed) {
                    let text = state.buffers.get(&uri).map_or("", String::as_str);
                    let diagnostics: Vec<_> = nitpick_syntax::lex(text).1.into_iter().map(|d| {
                        let r = d.range;
                        json!({
                            "source": "nitpickd", "code": d.code, "severity": 1, "message": d.message,
                            "range": Range::new(Position::new(r.start_line - 1, r.start_col - 1), Position::new(r.end_line - 1, r.end_col - 1)),
                        })
                    }).collect();
                    let mut params = json!({"uri": uri, "diagnostics": diagnostics});
                    if let Some(v) = version {
                        params["version"] = v;
                    }
                    let publish =
                        Notification::new("textDocument/publishDiagnostics".into(), params);
                    connection
                        .sender
                        .send(Message::Notification(publish))
                        .map_err(|e| e.to_string())?;
                }
            }
            Message::Response(_) => {}
        }
    }
    Ok(())
}

fn handle_notification(state: &mut LspState, notif: Notification) {
    match notif.method.as_str() {
        "textDocument/didOpen" => {
            if let (Some(uri), Some(text)) = (
                notif
                    .params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str),
                notif
                    .params
                    .pointer("/textDocument/text")
                    .and_then(Value::as_str),
            ) {
                state.buffers.insert(uri.to_owned(), text.to_owned());
            }
        }
        "textDocument/didChange" => {
            if let (Some(uri), Some(text)) = (
                notif
                    .params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str),
                notif.params["contentChanges"]
                    .as_array()
                    .and_then(|c| c.last())
                    .and_then(|change| change["text"].as_str()),
            ) {
                state.buffers.insert(uri.to_owned(), text.to_owned());
            }
        }
        "textDocument/didClose" => {
            if let Some(uri) = notif
                .params
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
            {
                state.buffers.remove(uri);
            }
        }
        _ => {}
    }
}

pub fn run_stdio_lsp() -> Result<(), String> {
    let (connection, io_threads) = Connection::stdio();
    run_connection(connection)?;
    io_threads.join().map_err(|e| e.to_string())?;
    Ok(())
}

pub fn make_test_request(id: i32, method: &str, params: Value) -> Request {
    Request {
        id: RequestId::from(id),
        method: method.to_owned(),
        params,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_use_utf16_and_closed_buffers_are_released() {
        let mut state = LspState::default();
        let uri = "file:///ws/a.npk";
        state.buffers.insert(uri.into(), "/*🌍*/ 0xFF".into());
        let request = |method| make_test_request(1, method, json!({"textDocument":{"uri":uri}}));
        let fixes = handle_request_sync(&state, &request("textDocument/codeAction"))
            .result
            .unwrap_or_default();
        let edit = &fixes[0]["edit"]["changes"][uri][0];
        assert_eq!(edit["range"]["start"]["character"], 7);
        assert_eq!(edit["newText"], "0FFhexu8");
        assert_eq!(position_at("a\r\n🌍", 7), Position::new(1, 2));
        assert!(handle_request_sync(&state, &request(LSP_DUAL_OPT_DIFF))
            .error
            .is_some());
        handle_notification(
            &mut state,
            Notification::new(
                "textDocument/didClose".into(),
                json!({"textDocument":{"uri":uri}}),
            ),
        );
        assert!(state.buffers.is_empty());
    }

    #[test]
    fn lsp_serves_completion_and_custom_nitpick_methods() {
        let mut state = LspState::default();
        state.buffers.insert(
            "file:///ws/a.npk".to_owned(),
            "mod:a;\nint32:x = 0xFF;\nfunc:main = int32() {\n    exit 0i32;\n};\n".to_owned(),
        );

        let comp = handle_request_sync(
            &state,
            &make_test_request(1, "textDocument/completion", json!({})),
        );
        let items = comp
            .result
            .and_then(|v| v.as_array().map(Vec::len))
            .unwrap_or(0);
        assert_eq!(items, 170);

        let fs_resp = handle_request_sync(
            &state,
            &make_test_request(
                2,
                LSP_FAILSAFE_PATHS,
                json!({ "textDocument": { "uri": "file:///ws/a.npk" } }),
            ),
        );
        assert!(fs_resp.error.is_none());

        let doc_resp = handle_request_sync(
            &state,
            &make_test_request(
                3,
                LSP_DOC_AT_NODE,
                json!({ "textDocument": { "uri": "file:///ws/a.npk" }, "position": { "line": 0, "character": 0 } }),
            ),
        );
        assert!(doc_resp.error.is_none());
    }
}
