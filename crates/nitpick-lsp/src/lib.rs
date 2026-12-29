#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

mod names;
mod quickfixes;
pub mod workspace;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CompletionOptions,
    FoldingRangeProviderCapability, InitializeParams, OneOf, Position, Range, RenameOptions,
    SemanticTokenModifier, SemanticTokenType, SemanticTokensFullOptions, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensServerCapabilities, ServerCapabilities,
    SignatureHelpOptions, TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit,
    WorkDoneProgressOptions, WorkspaceFoldersServerCapabilities, WorkspaceServerCapabilities,
};
use nitpick_borrow::BorrowAnalyzer;
use nitpick_docs_index::{OfflineDocsIndex, TokenCard};
use nitpick_failsafe::FailsafeGraphAnalyzer;
use nitpick_fmt::NitpickFormatter;
use nitpick_hir::{too_wide, WorkspaceManifestService};
use nitpick_limits::LimitRuleAnalyzer;
use nitpick_names::{normalise, OpenFiles, Store};
use nitpick_pkg::PackageResolverService;
use nitpick_proto::constants::{
    LSP_BORROW_RANGES, LSP_DOC_AT_NODE, LSP_DUAL_OPT_DIFF, LSP_EVALUATE_RULE, LSP_FAILSAFE_PATHS,
    LSP_LIMIT_INFERENCE, LSP_NIKOS_REPORT, LSP_PACKAGE_GRAPH, LSP_PROOF_STATUS,
    LSP_SYNC_FAILSAFE_ARMS, LSP_VERIFY_ACTION,
};
use nitpick_proto::domain::{FormatConfig, LayeredIdeConfig, LineColRange};
use nitpick_proto::ports::{
    BorrowModelPort, FailsafeGraphPort, FormatterPort, LimitRulePort, PackageResolverPort,
    SyntaxEnginePort, WorkspaceManifestPort,
};
use nitpick_syntax::{
    lex, parse_syntax_tree, token_under_pointer, LineIndex, SyntaxEngine, SyntaxKind,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::workspace::{file_uri_to_path, ClientSink, SharedWorkspace};

#[derive(Debug, Default)]
pub struct LspState {
    /// The text of the open documents. One that is no file on disk goes by
    /// its URI, which no import leads to.
    open: OpenFiles,
    /// The client's own spelling of each open document's URI.
    uris: BTreeMap<PathBuf, String>,
    docs: OnceLock<Option<OfflineDocsIndex>>,
    /// The folders the client has open, without those too wide to look
    /// through.
    folders: Vec<PathBuf>,
    /// What is known of the files on disk.
    store: Arc<Store>,
    client: ClientFeatures,
    workspace: SharedWorkspace,
}

/// What the client said it can take.
#[derive(Debug, Default, Clone, Copy)]
struct ClientFeatures {
    /// A parameter of a signature may be given as a stretch of its label.
    label_offsets: bool,
    /// An edit may say which version of a document it is for.
    versioned_edits: bool,
}

/// The path a document goes by here.
fn document_path(uri: &str) -> PathBuf {
    file_uri_to_path(uri).map_or_else(|| PathBuf::from(uri), |path| normalise(&path))
}

/// The folder of the project a file on disk is part of: the nearest one with
/// a `nitpick.toml`, which is also where the compiler names files from, or
/// else the file's own.
fn project_folder(path: &Path) -> Option<PathBuf> {
    if !(path.is_absolute() && path.is_file()) {
        return None;
    }
    let own = path.parent()?;
    let of_package = own.ancestors().find(|f| f.join("nitpick.toml").is_file());
    Some(of_package.unwrap_or(own).to_path_buf())
}

/// Whether the files below a folder can be looked through.
fn is_project(folder: &Path) -> bool {
    folder.canonicalize().is_ok_and(|f| too_wide(&f).is_none())
}

impl LspState {
    pub fn open_document(&mut self, uri: &str, text: &str) {
        let path = document_path(uri);
        self.uris.insert(path.clone(), uri.to_owned());
        self.open.set(path, text);
    }

    fn close_document(&mut self, uri: &str) {
        let path = document_path(uri);
        self.uris.remove(&path);
        self.open.close(&path);
        // It may have been saved a moment ago.
        self.store.forget(&path);
    }

    /// Edits of several files, each with its URI, as the client takes them. One
    /// that compares versions does not make them in a text that was typed in
    /// since it asked.
    fn workspace_edit(&self, changes: impl IntoIterator<Item = (String, Value)>) -> Value {
        if !self.client.versioned_edits {
            return json!({ "changes": serde_json::Map::from_iter(changes) });
        }
        let of_a_file = |(uri, edits): (String, Value)| {
            let version = self.workspace.version_of(&uri);
            json!({ "textDocument": { "uri": uri, "version": version }, "edits": edits })
        };
        let files: Vec<Value> = changes.into_iter().map(of_a_file).collect();
        json!({ "documentChanges": files })
    }

    /// The text of an open document, or nothing for any other.
    fn text(&self, uri: &str) -> &str {
        self.open.text(&document_path(uri)).unwrap_or_default()
    }

    /// The innermost open folder that holds a file, or else the folder of the
    /// file's own project. It is what the file is compiled in and where its
    /// settings come from.
    fn root_of(&self, path: &Path) -> Option<PathBuf> {
        self.folders
            .iter()
            .filter(|f| path.starts_with(f))
            .max_by_key(|f| f.components().count())
            .cloned()
            .or_else(|| project_folder(path))
    }

    /// The other open programs that import a file and in which the compiler
    /// found something: saving the file may have solved it.
    fn troubled_by(&self, uri: &str) -> Vec<String> {
        let path = document_path(uri);
        let mut programs = self.workspace.with_problems();
        programs.retain(|program| {
            let program = document_path(program);
            program != path && self.editor(&[]).imports(&program, &path)
        });
        programs
    }

    /// The folders whose files belong together with the one at `path`: those
    /// that are open, and its own project when it is in none of them.
    fn folders_around(&self, path: &Path) -> Vec<PathBuf> {
        let mut folders = self.folders.clone();
        if !folders.iter().any(|f| path.starts_with(f)) {
            folders.extend(project_folder(path).filter(|f| is_project(f)));
        }
        folders
    }

    /// The open folders, and the projects of the open files outside them.
    fn all_folders(&self) -> Vec<PathBuf> {
        let mut folders = self.folders.clone();
        for path in self.open.paths() {
            for folder in self.folders_around(path) {
                if !folders.contains(&folder) {
                    folders.push(folder);
                }
            }
        }
        folders
    }

    /// Takes a folder the client has opened. The user is told when it is too
    /// wide to look through.
    fn open_folder(&mut self, folder: PathBuf, client: &ClientSink) -> Result<(), String> {
        let folder = normalise(&folder);
        if !folder.is_absolute() || !folder.is_dir() || self.folders.contains(&folder) {
            return Ok(());
        }
        let real = folder.canonicalize().unwrap_or_else(|_| folder.clone());
        let Some(why) = too_wide(&real) else {
            self.folders.push(folder);
            return Ok(());
        };
        client.show_message(&format!(
            "Nitpick does not look through {}, because it {why}. Names are found in the open \
             files and what they import. Open a project folder to find them everywhere.",
            folder.display()
        ))
    }

    /// Reads what the files of the open folders declare, on a thread of its
    /// own, so that the first question about them need not wait for it.
    fn read_ahead(&self) {
        let (store, folders) = (Arc::clone(&self.store), self.folders.clone());
        // Without the thread the first question reads them.
        let _ = std::thread::Builder::new()
            .name("read-names".to_owned())
            .spawn(move || store.read_symbols(&store.list(&folders).files));
    }
}

fn server_capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Options(
            lsp_types::TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::FULL),
                save: Some(lsp_types::TextDocumentSyncSaveOptions::Supported(true)),
                ..lsp_types::TextDocumentSyncOptions::default()
            },
        )),
        definition_provider: Some(OneOf::Left(true)),
        references_provider: Some(OneOf::Left(true)),
        document_highlight_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: WorkDoneProgressOptions::default(),
        })),
        signature_help_provider: Some(SignatureHelpOptions {
            trigger_characters: Some(vec!["(".to_owned(), ",".to_owned()]),
            ..SignatureHelpOptions::default()
        }),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        workspace: Some(WorkspaceServerCapabilities {
            workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                supported: Some(true),
                change_notifications: Some(OneOf::Left(true)),
            }),
            file_operations: None,
        }),
        hover_provider: Some(lsp_types::HoverProviderCapability::Simple(true)),
        completion_provider: Some(CompletionOptions {
            resolve_provider: Some(false),
            // `value.`, `#macro`, and `use "./folder/`.
            trigger_characters: Some([".", "#", "\"", "/"].map(str::to_owned).to_vec()),
            ..CompletionOptions::default()
        }),
        document_formatting_provider: Some(OneOf::Left(true)),
        document_range_formatting_provider: Some(OneOf::Left(true)),
        folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                legend: SemanticTokensLegend {
                    token_types: names::TOKEN_TYPES
                        .iter()
                        .map(|t| SemanticTokenType::new(t))
                        .collect(),
                    token_modifiers: names::TOKEN_MODIFIERS
                        .iter()
                        .map(|m| SemanticTokenModifier::new(m))
                        .collect(),
                },
                full: Some(SemanticTokensFullOptions::Bool(true)),
                range: Some(false),
                ..SemanticTokensOptions::default()
            },
        )),
        code_action_provider: Some(lsp_types::CodeActionProviderCapability::Simple(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        ..ServerCapabilities::default()
    }
}

fn position_at(text: &str, offset: usize) -> Position {
    position_in(&LineIndex::new(text), offset)
}

fn position_in(lines: &LineIndex<'_>, offset: usize) -> Position {
    let (line, character) = lines.position_utf16(offset);
    Position { line, character }
}

/// The byte that an LSP position (UTF-16 columns) means in `text`, or `None`
/// for a line past the last one.
fn offset_in(text: &str, params: &Value) -> Option<usize> {
    let number = |at| {
        let number = params.pointer(at).and_then(Value::as_u64).unwrap_or(0);
        u32::try_from(number).unwrap_or(u32::MAX)
    };
    let line = number("/position/line");
    if usize::try_from(line).map_or(true, |line| line >= text.split('\n').count()) {
        return None;
    }
    Some(LineIndex::new(text).offset_utf16(line, number("/position/character")))
}

fn uri_of(params: &Value) -> &str {
    params
        .pointer("/textDocument/uri")
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// Reload both layers on each open, save or format request so that profile
/// changes take effect without a server restart.
fn workspace_config(root: &Path) -> Result<LayeredIdeConfig, String> {
    WorkspaceManifestService::new()
        .config_for_workspace(root)
        .map_err(|e| e.to_string())
}

fn format_config(state: &LspState, uri: &str) -> Result<FormatConfig, String> {
    match state.root_of(&document_path(uri)) {
        Some(root) => workspace_config(&root).map(|cfg| cfg.formatter),
        None => Ok(FormatConfig {
            format_on_save: true,
            max_width: 100,
            indent_spaces: 4,
        }),
    }
}

/// The word at a position: the run of letters, digits and `_` that holds the
/// position or ends at it. Empty when there is none.
fn word_at<'a>(text: &'a str, params: &Value) -> &'a str {
    let Some(offset) = offset_in(text, params) else {
        return "";
    };
    let bytes = text.as_bytes();
    let in_word = |b: &&u8| b.is_ascii_alphanumeric() || **b == b'_';
    let start = offset - bytes[..offset].iter().rev().take_while(in_word).count();
    let end = offset + bytes[offset..].iter().take_while(in_word).count();
    &text[start..end]
}

/// The section of the reference for the operator or the word at a position,
/// by full-text search: the answer to an explicit request for documentation,
/// where the best match is wanted even when no section is about it alone.
fn doc_at(state: &LspState, params: &Value) -> Option<nitpick_proto::domain::DocCard> {
    let text = state.text(uri_of(params));
    let index = state
        .docs
        .get_or_init(|| OfflineDocsIndex::from_bundled().ok())
        .as_ref()?;
    let query = token_under_pointer(text, offset_in(text, params)?)
        .map(|token| token.text)
        .filter(|token| index.operator_card(token).is_some())
        .unwrap_or_else(|| word_at(text, params));
    if query.is_empty() {
        return None;
    }
    index.lookup(query).ok().flatten()
}

fn folding_ranges(text: &str) -> Vec<Value> {
    let lines = LineIndex::new(text);
    let root = parse_syntax_tree(text);
    let mut ranges = Vec::new();
    for node in root.descendants() {
        let is_foldable = matches!(
            node.kind(),
            SyntaxKind::FuncDecl
                | SyntaxKind::StructDecl
                | SyntaxKind::EnumDecl
                | SyntaxKind::TraitDecl
                | SyntaxKind::ImplDecl
                | SyntaxKind::RulesDecl
                | SyntaxKind::UnitDecl
                | SyntaxKind::MacroDecl
                | SyntaxKind::Block
        );
        if is_foldable {
            let start = lines
                .line(usize::from(node.text_range().start()))
                .saturating_sub(1);
            let end = lines
                .line(usize::from(node.text_range().end()).saturating_sub(1))
                .saturating_sub(1);
            if end > start {
                ranges.push(json!({ "startLine": start, "endLine": end, "kind": "region" }));
            }
        }
    }
    let (tokens, _) = lex(text);
    for tok in tokens {
        if tok.kind == SyntaxKind::BlockComment {
            let start = lines.line(tok.start as usize).saturating_sub(1);
            let end = lines
                .line((tok.end as usize).saturating_sub(1))
                .saturating_sub(1);
            if end > start {
                ranges.push(json!({ "startLine": start, "endLine": end, "kind": "comment" }));
            }
        }
    }
    ranges
}

fn to_lsp_text_edit(edit: nitpick_proto::domain::TextEditHunk) -> TextEdit {
    let r = edit.range;
    TextEdit {
        range: Range::new(
            Position::new(
                r.start_line.saturating_sub(1),
                r.start_col.saturating_sub(1),
            ),
            Position::new(r.end_line.saturating_sub(1), r.end_col.saturating_sub(1)),
        ),
        new_text: edit.new_text,
    }
}

/// What the editor shows for the place the pointer rests on.
///
/// - An operator shows its row of the Operator Reference, and an integer
///   literal its value in every base.
/// - A name shows its declaration, where that is, and the comment above it.
/// - A keyword shows what it does, and the section to read on in.
/// - A comment, a string and a name nobody declared show nothing.
fn hover(state: &LspState, params: &Value) -> Value {
    let text = state.text(uri_of(params));
    let Some(offset) = offset_in(text, params) else {
        return Value::Null;
    };
    let docs = state
        .docs
        .get_or_init(|| OfflineDocsIndex::from_bundled().ok())
        .as_ref();
    let token = docs.map_or(
        TokenCard::Word {
            start: offset,
            end: offset,
        },
        |index| index.token_card(text, offset),
    );
    match token {
        TokenCard::Quiet | TokenCard::Nothing => Value::Null,
        TokenCard::Card {
            markdown,
            start,
            end,
            ..
        } => shown(text, &markdown, start, end),
        TokenCard::Word { start, end } => {
            let card = text
                .get(start..end)
                .and_then(|word| docs?.keyword_card(word))
                .map(|card| card.markdown.as_str());
            match (names::describe(state, params), card) {
                (Some(name), _) => {
                    let markdown = name.markdown(card.filter(|_| name.entry));
                    shown(text, &markdown, name.span.start, name.span.end)
                }
                (None, Some(card)) => shown(text, card, start, end),
                (None, None) => Value::Null,
            }
        }
    }
}

/// A hover over the bytes from `start` to `end`.
fn shown(text: &str, markdown: &str, start: usize, end: usize) -> Value {
    let lines = LineIndex::new(text);
    json!({
        "contents": {"kind": "markdown", "value": markdown},
        "range": Range::new(position_in(&lines, start), position_in(&lines, end)),
    })
}

pub fn handle_request_sync(state: &LspState, req: &Request) -> Response {
    let syntax = SyntaxEngine::new();
    let fmt = NitpickFormatter::new();
    let result: Result<Value, (i32, String)> = match req.method.as_str() {
        "textDocument/completion" => Ok(names::completion(state, &req.params)),
        "textDocument/signatureHelp" => Ok(names::signature_help(state, &req.params)),
        "textDocument/hover" => Ok(hover(state, &req.params)),
        "textDocument/definition" => Ok(names::definition(state, &req.params).into()),
        "textDocument/references" => Ok(names::references(state, &req.params).into()),
        "textDocument/documentHighlight" => Ok(names::highlight(state, &req.params).into()),
        "textDocument/prepareRename" => names::prepare_rename(state, &req.params),
        "textDocument/rename" => names::rename(state, &req.params),
        "textDocument/foldingRange" => {
            let uri = uri_of(&req.params);
            let text = state.text(uri);
            Ok(Value::Array(folding_ranges(text)))
        }
        "textDocument/semanticTokens/full" => {
            Ok(json!({ "data": names::semantic_tokens(state, &req.params) }))
        }
        "workspace/symbol" => {
            let query = req.params["query"].as_str().unwrap_or_default();
            Ok(names::workspace_symbols(state, query).into())
        }
        "textDocument/documentSymbol" => Ok(names::document_symbols(state, &req.params).into()),
        // Without a range, all of the text. The edits are the spaces that
        // change and nothing else, so an editor's marks and cursor stay with
        // the code they are on.
        "textDocument/formatting" | "textDocument/rangeFormatting" => {
            let uri = uri_of(&req.params);
            let text = state.text(uri);
            let cst = syntax.parse_cst(text);
            let cfg = match format_config(state, uri) {
                Ok(cfg) => cfg,
                Err(e) => return Response::new_err(req.id.clone(), -32000, e),
            };
            let range = req
                .params
                .get("range")
                .and_then(|v| serde_json::from_value::<Range>(v.clone()).ok())
                .unwrap_or_else(|| Range::new(Position::new(0, 0), position_at(text, text.len())));
            let lc = LineColRange {
                start_line: range.start.line.saturating_add(1),
                start_col: range.start.character.saturating_add(1),
                end_line: range.end.line.saturating_add(1),
                end_col: range.end.character.saturating_add(1),
            };
            match fmt.format_range(&cst, lc, &cfg) {
                Ok(edits) => {
                    let lsp_edits: Vec<TextEdit> =
                        edits.into_iter().map(to_lsp_text_edit).collect();
                    Ok(serde_json::to_value(lsp_edits).unwrap_or_default())
                }
                Err(e) => Err((-32000, e.to_string())),
            }
        }
        "textDocument/codeAction" => {
            let uri = uri_of(&req.params);
            let text = state.text(uri);
            let fixes = quickfixes::collect_quickfixes(state, uri);
            let selection = req
                .params
                .get("range")
                .and_then(|v| serde_json::from_value::<Range>(v.clone()).ok());
            let edit_of = |edits: Vec<TextEdit>| {
                let edit = state.workspace_edit([(uri.to_owned(), json!(edits))]);
                serde_json::from_value(edit).ok()
            };
            let mut actions: Vec<CodeActionOrCommand> = fixes
                .into_iter()
                .filter_map(|f| {
                    let edits: Vec<_> = f.edits.into_iter().map(to_lsp_text_edit).collect();
                    // A fix may change something in front of an expression and
                    // something behind it, and is about all of it.
                    let start = edits.iter().map(|e| e.range.start).min()?;
                    let end = edits.iter().map(|e| e.range.end).max()?;
                    if selection.is_some_and(|sel| start > sel.end || end < sel.start) {
                        return None;
                    }
                    Some(CodeActionOrCommand::CodeAction(CodeAction {
                        title: f.title,
                        kind: Some(CodeActionKind::QUICKFIX),
                        edit: Some(edit_of(edits)?),
                        ..CodeAction::default()
                    }))
                })
                .collect();
            if let Some(bundle) = state.workspace.bundle_for(uri) {
                let analyzer = FailsafeGraphAnalyzer::with_source(uri, text);
                if let Ok(dag) = analyzer.compute_failsafe_dag(&bundle, None) {
                    if !dag.missing_arms.is_empty() {
                        if let Ok(hunks) = analyzer.synthesize_failsafe_arms(&dag, 65) {
                            let edits: Vec<TextEdit> =
                                hunks.into_iter().map(to_lsp_text_edit).collect();
                            if !edits.is_empty() {
                                if let Some(edit) = edit_of(edits) {
                                    actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                                        title: format!(
                                            "Add {} missing failsafe arm(s)",
                                            dag.missing_arms.len()
                                        ),
                                        kind: Some(CodeActionKind::QUICKFIX),
                                        edit: Some(edit),
                                        ..CodeAction::default()
                                    }));
                                }
                            }
                        }
                    }
                }
            }
            Ok(serde_json::to_value(actions).unwrap_or_default())
        }
        LSP_FAILSAFE_PATHS => {
            let uri = uri_of(&req.params);
            let text = state.text(uri);
            let error_filter = req.params.get("errorFilter").and_then(Value::as_str);
            match state.workspace.bundle_for(uri) {
                Some(bundle) => {
                    match FailsafeGraphAnalyzer::with_source(uri, text)
                        .compute_failsafe_dag(&bundle, error_filter)
                    {
                        Ok(dag) => Ok(serde_json::to_value(dag).unwrap_or_default()),
                        Err(e) => Err((-32000, e.to_string())),
                    }
                }
                None => Err((
                    -32000,
                    "no compiler results for this file yet: open its folder as the workspace and save it, with `npkc` available".to_owned(),
                )),
            }
        }
        LSP_SYNC_FAILSAFE_ARMS => {
            let uri = uri_of(&req.params);
            let text = state.text(uri);
            let default_code = req
                .params
                .get("defaultExitCode")
                .and_then(Value::as_u64)
                .and_then(|v| u8::try_from(v).ok())
                .unwrap_or(65);
            match state.workspace.bundle_for(uri) {
                Some(bundle) => {
                    let analyzer = FailsafeGraphAnalyzer::with_source(uri, text);
                    match analyzer.compute_failsafe_dag(&bundle, None).and_then(|dag| {
                        let missing = dag.missing_arms.clone();
                        let hunks = analyzer.synthesize_failsafe_arms(&dag, default_code)?;
                        Ok((missing, hunks))
                    }) {
                        Ok((missing_arms, hunks)) => {
                            let edits: Vec<TextEdit> =
                                hunks.iter().cloned().map(to_lsp_text_edit).collect();
                            Ok(json!({
                                "uri": uri,
                                "missingArms": missing_arms,
                                "edits": edits,
                                "hunks": hunks,
                            }))
                        }
                        Err(e) => Err((-32000, e.to_string())),
                    }
                }
                None => Err((
                    -32000,
                    "no compiler results for this file yet: open its folder as the workspace and save it, with `npkc` available".to_owned(),
                )),
            }
        }
        LSP_BORROW_RANGES => {
            let uri = uri_of(&req.params);
            let text = state.text(uri);
            let analyzer = BorrowAnalyzer::with_source(text);
            let line = ["/position/line", "/fnRange/start/line"]
                .iter()
                .find_map(|at| req.params.pointer(at)?.as_u64())
                .and_then(|line| u32::try_from(line).ok()?.checked_add(1));
            let asked = req.params.get("fnName").and_then(Value::as_str);
            let fn_name = analyzer.choose_function(asked, line);
            // With results for this very text, the compiler's own reports.
            let bundle = state.workspace.bundle_for(uri).unwrap_or_default();
            let path = document_path(uri);
            let rel = state
                .root_of(&path)
                .and_then(|root| workspace::rel_path(&root, &path))
                .unwrap_or_else(|| uri.to_owned());
            match analyzer.compute_borrow_swimlanes(&bundle, &rel, &fn_name) {
                Ok(model) => Ok(serde_json::to_value(model).unwrap_or_default()),
                Err(e) => Err((-32000, e.to_string())),
            }
        }
        LSP_LIMIT_INFERENCE => {
            let uri = uri_of(&req.params);
            let text = state.text(uri);
            let rule_filter = req.params.get("ruleName").and_then(Value::as_str);
            let cst = syntax.parse_cst(text);
            match LimitRuleAnalyzer::from_source(text).analyze_rules_sync(&cst, &Default::default())
            {
                Ok(mut rep) => {
                    if let Some(name) = rule_filter {
                        rep.rules.retain(|r| r.rule_name == name);
                    }
                    Ok(serde_json::to_value(rep).unwrap_or_default())
                }
                Err(e) => Err((-32000, e.to_string())),
            }
        }
        LSP_EVALUATE_RULE => {
            let uri = uri_of(&req.params);
            let text = state.text(uri);
            let analyzer = LimitRuleAnalyzer::from_source(text);
            let rule_name = req.params.get("ruleName").and_then(Value::as_str);
            let samples: Vec<String> = req
                .params
                .get("samples")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let evaluated = rule_name.map(|r| {
                analyzer
                    .evaluate_samples(r, &samples)
                    .into_iter()
                    .map(|(literal, ok)| json!({ "literal": literal, "ok": ok }))
                    .collect::<Vec<_>>()
            });
            let subsumption = match (
                req.params.get("subRule").and_then(Value::as_str),
                req.params.get("superRule").and_then(Value::as_str),
            ) {
                (Some(sub), Some(sup)) => {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .build()
                        .map_err(|e| (-32000, e.to_string()));
                    match rt.and_then(|r| {
                        r.block_on(analyzer.check_rule_subsumption(sub, sup))
                            .map_err(|e| (-32000, e.to_string()))
                    }) {
                        Ok(cex) => Some(json!({
                            "subRule": sub,
                            "superRule": sup,
                            "subsumed": cex.is_none(),
                            "counterexample": cex,
                        })),
                        Err(e) => return Response::new_err(req.id.clone(), e.0, e.1),
                    }
                }
                _ => None,
            };
            Ok(json!({ "samples": evaluated, "subsumption": subsumption }))
        }
        LSP_PACKAGE_GRAPH => {
            // The project of the document asked about, or the first open one.
            let of_document = state.root_of(&document_path(uri_of(&req.params)));
            let Some(root) = of_document.or_else(|| state.folders.first().cloned()) else {
                return Response::new_err(
                    req.id.clone(),
                    -32000,
                    "no workspace folder open for nitpick/packageGraph".to_owned(),
                );
            };
            let manifest_path = root.join("nitpick.toml");
            if !manifest_path.is_file() {
                return Response::new_err(
                    req.id.clone(),
                    -32000,
                    "no nitpick.toml found in workspace root".to_owned(),
                );
            }
            let rt = match tokio::runtime::Builder::new_current_thread().build() {
                Ok(rt) => rt,
                Err(e) => return Response::new_err(req.id.clone(), -32000, e.to_string()),
            };
            let manifest_svc = WorkspaceManifestService::new();
            let pkg_svc = PackageResolverService::new(&root);
            match rt.block_on(async {
                let manifest = manifest_svc
                    .load_manifest(&manifest_path.display().to_string())
                    .await?;
                pkg_svc.resolve_workspace(&manifest, None, true).await
            }) {
                Ok(graph) => Ok(serde_json::to_value(graph).unwrap_or_default()),
                Err(e) => Err((-32000, e.to_string())),
            }
        }
        LSP_DOC_AT_NODE => {
            Ok(serde_json::to_value(doc_at(state, &req.params)).unwrap_or(Value::Null))
        }
        LSP_PROOF_STATUS | LSP_VERIFY_ACTION | LSP_NIKOS_REPORT | LSP_DUAL_OPT_DIFF => Err((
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

/// Serves one client until it says to stop or goes away. Whoever holds the
/// other end of `workspace` can stop its compilers too.
pub fn run_connection(connection: Connection, workspace: SharedWorkspace) -> Result<(), String> {
    let served = serve(&connection, workspace.clone());
    workspace.close();
    served
}

fn serve(connection: &Connection, workspace: SharedWorkspace) -> Result<(), String> {
    let caps_json = serde_json::to_value(server_capabilities()).map_err(|e| e.to_string())?;
    let init_params = connection
        .initialize(caps_json)
        .map_err(|e| e.to_string())?;
    let sender = connection.sender.clone();
    let client = ClientSink::new(move |message| sender.send(message).map_err(|e| e.to_string()));
    let can = |what: &str| {
        let said = init_params.pointer(what).and_then(Value::as_bool);
        said.unwrap_or(false)
    };
    let mut state = LspState {
        client: ClientFeatures {
            label_offsets: can(LABEL_OFFSETS),
            versioned_edits: can(VERSIONED_EDITS),
        },
        workspace,
        ..LspState::default()
    };
    for folder in workspace_folders(&init_params) {
        state.open_folder(folder, &client)?;
    }
    state.read_ahead();
    // The client can switch compiler diagnostics off:
    // `initializationOptions: { "compilerDiagnostics": false }`.
    let compile_on_save = init_params
        .pointer("/initializationOptions/compilerDiagnostics")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let _parsed: Result<InitializeParams, _> = serde_json::from_value(init_params);
    answer_all(
        &Inbox::new(connection),
        &mut state,
        &client,
        compile_on_save,
    )
}

/// What the client sends, read ahead of the answers: by the time a request has
/// its turn, the client may have taken it back, as editors do with every
/// question about a text that has been typed on in.
struct Inbox {
    connection: Connection,
    taken_back: Arc<Mutex<HashSet<RequestId>>>,
}

impl Inbox {
    fn new(from: &Connection) -> Self {
        let (queue, receiver) = crossbeam_channel::unbounded();
        let taken_back = Arc::new(Mutex::new(HashSet::new()));
        let (incoming, noted) = (from.receiver.clone(), Arc::clone(&taken_back));
        std::thread::spawn(move || {
            for message in incoming {
                match message {
                    Message::Notification(cancel) if cancel.method == "$/cancelRequest" => {
                        if let Ok(id) = RequestId::deserialize(&cancel.params["id"]) {
                            noted
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .insert(id);
                        }
                    }
                    message => {
                        if queue.send(message).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        Self {
            connection: Connection {
                sender: from.sender.clone(),
                receiver,
            },
            taken_back,
        }
    }

    /// Whether the client no longer wants the answer to this request, whose
    /// turn it is.
    fn is_taken_back(&self, id: &RequestId) -> bool {
        let mut taken_back = self
            .taken_back
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let found = taken_back.remove(id);
        // With no message waiting, the others are about requests that were
        // answered before their cancellation came.
        if self.connection.receiver.is_empty() {
            taken_back.clear();
        }
        found
    }
}

fn answer_all(
    inbox: &Inbox,
    state: &mut LspState,
    client: &ClientSink,
    compile_on_save: bool,
) -> Result<(), String> {
    let connection = &inbox.connection;
    for msg in &connection.receiver {
        match msg {
            Message::Request(req) => {
                if connection
                    .handle_shutdown(&req)
                    .map_err(|e| e.to_string())?
                {
                    return Ok(());
                }
                let resp = if inbox.is_taken_back(&req.id) {
                    let code = ErrorCode::RequestCanceled as i32;
                    Response::new_err(req.id, code, "the client took the request back".into())
                } else {
                    handle_request_sync(state, &req)
                };
                connection
                    .sender
                    .send(Message::Response(resp))
                    .map_err(|e| e.to_string())?;
            }
            Message::Notification(notif) if notif.method == FOLDERS_CHANGED => {
                for removed in folder_list(&notif.params["event"]["removed"]) {
                    let removed = normalise(&removed);
                    state.folders.retain(|f| *f != removed);
                }
                for added in folder_list(&notif.params["event"]["added"]) {
                    state.open_folder(added, client)?;
                }
                state.read_ahead();
            }
            Message::Notification(notif) => {
                let uri = notif
                    .params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let version = notif.params.pointer("/textDocument/version").cloned();
                let method = notif.method.clone();
                let changed = matches!(
                    method.as_str(),
                    "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didClose"
                );
                handle_notification(state, notif);
                let Some(uri) = uri else {
                    continue;
                };
                if changed {
                    let text = state.open.text(&document_path(&uri));
                    state
                        .workspace
                        .document_changed(client, &uri, text, version)?;
                }
                // Compile on open and save, and after a pause while typing
                // when `toolchain.shadow_debounce_ms` is non-zero.
                match method.as_str() {
                    _ if !compile_on_save => {}
                    "textDocument/didOpen" => {
                        if let Some(root) = state.root_of(&document_path(&uri)) {
                            state.workspace.compile_in_background(client, &root, &uri);
                        }
                    }
                    "textDocument/didChange" => {
                        if let Some(root) = state.root_of(&document_path(&uri)) {
                            state.workspace.schedule_after_change(client, &root, &uri);
                        }
                    }
                    "textDocument/didSave" => {
                        let troubled = state.troubled_by(&uri);
                        for target in [vec![uri], troubled].concat() {
                            if let Some(root) = state.root_of(&document_path(&target)) {
                                state
                                    .workspace
                                    .compile_in_background(client, &root, &target);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Message::Response(_) => {}
        }
    }
    Ok(())
}

const FOLDERS_CHANGED: &str = "workspace/didChangeWorkspaceFolders";

/// Where a client says that it takes [`ClientFeatures::label_offsets`].
const LABEL_OFFSETS: &str = "/capabilities/textDocument/signatureHelp/signatureInformation/\
                             parameterInformation/labelOffsetSupport";

/// Where a client says that it takes [`ClientFeatures::versioned_edits`].
const VERSIONED_EDITS: &str = "/capabilities/workspace/workspaceEdit/documentChanges";

/// The folders of a list of `{ "uri": … }`.
fn folder_list(folders: &Value) -> Vec<PathBuf> {
    let folders = folders.as_array().into_iter().flatten();
    folders
        .filter_map(|f| file_uri_to_path(f["uri"].as_str()?))
        .collect()
}

/// The folders the client has open when it starts the server.
fn workspace_folders(init_params: &Value) -> Vec<PathBuf> {
    let folders = folder_list(&init_params["workspaceFolders"]);
    if !folders.is_empty() {
        return folders;
    }
    // What clients sent before there could be several.
    let uri = init_params["rootUri"].as_str().and_then(file_uri_to_path);
    let path = || init_params["rootPath"].as_str().map(PathBuf::from);
    uri.or_else(path).into_iter().collect()
}

fn handle_notification(state: &mut LspState, notif: Notification) {
    let params = &notif.params;
    match notif.method.as_str() {
        "workspace/didChangeWatchedFiles" => {
            for change in params["changes"].as_array().into_iter().flatten() {
                if let Some(uri) = change["uri"].as_str() {
                    state.store.forget(&document_path(uri));
                }
            }
        }
        "textDocument/didSave" => state.store.forget(&document_path(uri_of(params))),
        "textDocument/didOpen" => {
            if let Some(text) = params.pointer("/textDocument/text").and_then(Value::as_str) {
                state.open_document(uri_of(params), text);
            }
        }
        "textDocument/didChange" => {
            // Each change is the whole text, so the last one is what counts.
            let changes = params["contentChanges"].as_array();
            if let Some(text) = changes.and_then(|c| c.last()?["text"].as_str()) {
                state.open_document(uri_of(params), text);
            }
        }
        "textDocument/didClose" => state.close_document(uri_of(params)),
        _ => {}
    }
}

pub fn run_stdio_lsp(workspace: SharedWorkspace) -> Result<(), String> {
    let (connection, io_threads) = Connection::stdio();
    run_connection(connection, workspace)?;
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
        state.open_document(uri, "/*🌍*/ 0xFF");
        let request = |method| make_test_request(1, method, json!({"textDocument":{"uri":uri}}));
        let fixes = handle_request_sync(&state, &request("textDocument/codeAction"))
            .result
            .unwrap_or_default();
        let edit = &fixes[0]["edit"]["changes"][uri][0];
        assert_eq!(edit["range"]["start"]["character"], 7);
        assert_eq!(edit["newText"], "0FFhex");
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
        assert_eq!(state.open.paths().count(), 0);
    }

    #[test]
    fn hover_explains_operators_and_numbers_and_stays_out_of_prose() {
        let mut state = LspState::default();
        let uri = "file:///ws/a.npk";
        let text = "mod:a;\n// see twice and ?! below\nfunc:scale = int32(int32:value) {\n    string:s = \"twice ?! pass\";\n    int32:total = twice(value) ?! EBoom;\n    tryte:t = 1T01t;\n    pass total +% unknown_name;\n};\nfunc:twice = int32(int32:n) { pass n + n; };\n";
        state.open_document(uri, text);
        let ask = |method: &str, line: u32, needle: &str| {
            let row = text.lines().nth(line as usize).unwrap_or_default();
            let character = row
                .find(needle)
                .map_or(0, |at| row[..at].encode_utf16().count());
            handle_request_sync(
                &state,
                &make_test_request(
                    1,
                    method,
                    json!({"textDocument":{"uri":uri},"position":{"line":line,"character":character}}),
                ),
            )
            .result
            .unwrap_or_default()
        };
        let shown = |line: u32, needle: &str| {
            ask("textDocument/hover", line, needle)["contents"]["value"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        // An operator: its row of the Operator Reference, with the range of
        // the operator so the editor underlines exactly it.
        let unwrap = ask("textDocument/hover", 4, "?!");
        assert_eq!(unwrap["contents"]["kind"], "markdown");
        assert!(
            shown(4, "?!").starts_with("**`?!`** — Emphatic Unwrap"),
            "{unwrap}"
        );
        assert_eq!(
            unwrap["range"],
            json!({"start": {"line": 4, "character": 31}, "end": {"line": 4, "character": 33}})
        );
        assert!(shown(6, "+%").starts_with("**`+%`** — Add, wrapping"));
        // A number: its value in every base.
        let number = shown(5, "1T01t");
        assert!(number.contains("| decimal | `19` |"), "{number}");
        assert!(number.contains("| balanced nonary | `21n` |"), "{number}");
        // A declared name still shows its declaration, a keyword what it does.
        assert!(shown(4, "twice").contains("func:twice = int32(int32:n)"));
        let pass = ask("textDocument/hover", 6, "pass");
        assert!(
            shown(6, "pass").starts_with("**`pass`**\n\n**`pass expr;`** — returns"),
            "{pass}"
        );
        assert_eq!(
            pass["range"],
            json!({"start": {"line": 6, "character": 4}, "end": {"line": 6, "character": 8}})
        );
        // The same words in a comment or a string are prose: no hover, and
        // no jump to a definition either.
        for (line, needle) in [
            (1, "twice"),
            (1, "?!"),
            (3, "twice"),
            (3, "?!"),
            (3, "pass"),
        ] {
            assert_eq!(
                ask("textDocument/hover", line, needle),
                Value::Null,
                "{line} {needle}"
            );
            assert_eq!(
                ask("textDocument/definition", line, needle),
                json!([]),
                "{line} {needle}"
            );
        }
        assert_eq!(
            ask("textDocument/definition", 4, "twice")[0]["range"]["start"]["line"],
            8
        );
        // A name nobody declared and the reference has no section about
        // shows nothing, instead of whichever section mentions the word.
        assert_eq!(ask("textDocument/hover", 6, "unknown_name"), Value::Null);
    }

    #[test]
    fn hover_tells_what_the_language_does_with_main_and_failsafe() {
        let mut state = LspState::default();
        let uri = "file:///ws/main.npk";
        let text = "mod:main;\nfunc:main = int32(cstring[]:_~argv) { exit 0i32; };\nfunc:failsafe = int32(Error:e) { exit 1i32; };\n";
        state.open_document(uri, text);
        let shown = |line: u32, character: u32| {
            let params = json!({"textDocument": {"uri": uri}, "position": {"line": line, "character": character}});
            let answer =
                handle_request_sync(&state, &make_test_request(1, "textDocument/hover", params));
            let hover = answer.result.unwrap_or_default();
            hover["contents"]["value"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        let failsafe = shown(2, 6);
        assert!(
            failsafe.starts_with("```nitpick\nfunc:failsafe = int32(Error:e)\n```\n\n---\n\n"),
            "{failsafe}"
        );
        assert!(
            failsafe.contains("Every program has exactly one `failsafe` function"),
            "{failsafe}"
        );
        assert!(shown(1, 6).contains("`main` takes the command line"));
        // The module only shares the function's name.
        let module = shown(0, 5);
        assert!(!module.is_empty() && !module.contains("---"), "{module}");
    }

    #[test]
    fn documentation_is_looked_up_for_words_and_operators() {
        let mut state = LspState::default();
        let uri = "file:///ws/a.npk";
        let text = "// defer it\nfunc:f = int32(int32:n) { pass g()?!E9 +% $$i n; };\n";
        state.open_document(uri, text);
        let titles = |line: u32, needle: &str, into: usize| {
            let row = text.lines().nth(line as usize).unwrap_or_default();
            let character = row.find(needle).unwrap_or_default() + into;
            let params = json!({"textDocument": {"uri": uri}, "position": {"line": line, "character": character}});
            let found = handle_request_sync(&state, &make_test_request(1, LSP_DOC_AT_NODE, params));
            let card = found.result.unwrap_or_default();
            card["title"].as_str().unwrap_or_default().to_owned()
        };
        // An operator, from either side of it and against a name.
        for (needle, into) in [("?!", 0), ("?!", 1), ("?!E9", 0)] {
            assert_eq!(
                titles(1, needle, into),
                "5. Result & Safety (Error Handling)"
            );
        }
        assert_eq!(titles(1, "$$i", 0), "6. Pointers & Memory");
        assert_eq!(titles(1, "$$i", 2), "6. Pointers & Memory");
        // A keyword, in the code and in a comment that speaks of it.
        assert_eq!(titles(1, "pass", 1), "4.3 Returns");
        assert_eq!(titles(0, "defer", 0), "`defer`, and what a trap skips");
        // Nothing is under the cursor.
        assert_eq!(titles(1, "{ pass", 1), "");
    }

    #[test]
    fn names_inside_a_template_interpolation_are_code_and_comment_ends_are_prose() {
        let mut state = LspState::default();
        let uri = "file:///ws/t.npk";
        let text = "mod:t;\nfunc:twice = int32(int32:n) { pass n + n; };\nfunc:show = string(int32:count) {\n    // twice\n    pass `twice is &{twice(count) +% 1i32} here`;\n};\n";
        state.open_document(uri, text);
        let ask = |method: &str, line: u32, character: usize| {
            handle_request_sync(
                &state,
                &make_test_request(
                    1,
                    method,
                    json!({"textDocument":{"uri":uri},"position":{"line":line,"character":character}}),
                ),
            )
            .result
            .unwrap_or_default()
        };
        let row = text.lines().nth(4).unwrap_or_default();
        let col = |needle: &str| row.find(needle).unwrap_or(usize::MAX);
        // `twice` inside `&{ ... }` is the function: it has a definition and
        // shows its declaration. So does a parameter, and the operator and
        // the number beside them get their cards.
        let call = col("twice(count)");
        assert_eq!(
            ask("textDocument/definition", 4, call)[0]["range"]["start"]["line"],
            1
        );
        let hover = ask("textDocument/hover", 4, call);
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|v| v.contains("func:twice = int32(int32:n)")),
            "{hover}"
        );
        assert_eq!(
            ask("textDocument/definition", 4, col("count"))[0]["range"]["start"]["line"],
            2
        );
        let wrapping = ask("textDocument/hover", 4, col("+%"));
        assert!(
            wrapping["contents"]["value"]
                .as_str()
                .is_some_and(|v| v.starts_with("**`+%`**")),
            "{wrapping}"
        );
        let number = ask("textDocument/hover", 4, col("1i32"));
        assert!(number["contents"]["value"]
            .as_str()
            .is_some_and(|v| v.contains("| decimal | `1` |")));
        // The same word in the template's own text is text.
        let words = col("twice is");
        assert_eq!(ask("textDocument/hover", 4, words), Value::Null);
        assert_eq!(ask("textDocument/definition", 4, words), json!([]));
        assert_eq!(ask("textDocument/hover", 4, col("here")), Value::Null);
        // The end of a line comment is still the comment: with the cursor
        // just after its last word, there is nothing to jump to.
        let comment = text.lines().nth(3).unwrap_or_default();
        assert_eq!(ask("textDocument/definition", 3, comment.len()), json!([]));
        // Just after a name in code, the name is still found.
        assert_eq!(
            ask("textDocument/definition", 4, call + "twice".len())[0]["range"]["start"]["line"],
            1
        );
        // A position past the last line means no word, not the last one.
        let mut ends_in_a_name = LspState::default();
        let bare = "file:///ws/bare.npk";
        ends_in_a_name.open_document(bare, "func:twice = int32() { pass 2i32; };\ntwice");
        let beyond = |line: u32| {
            handle_request_sync(
                &ends_in_a_name,
                &make_test_request(
                    1,
                    "textDocument/definition",
                    json!({"textDocument":{"uri":bare},"position":{"line":line,"character":0}}),
                ),
            )
            .result
            .unwrap_or_default()
        };
        assert_eq!(beyond(1)[0]["range"]["start"]["line"], 0);
        assert_eq!(beyond(2), json!([]));
        assert_eq!(beyond(u32::MAX), json!([]));
    }

    /// Asks about the place of `|` in `around`, which stands once in the text.
    fn ask(state: &LspState, method: &str, uri: &str, around: &str, more: Value) -> Response {
        let (before, after) = around.split_once('|').unwrap_or((around, ""));
        let (text, wanted) = (state.text(uri), format!("{before}{after}"));
        assert_eq!(text.matches(&wanted).count(), 1, "`{wanted}`");
        let at = text.find(&wanted).unwrap_or(0) + before.len();
        let mut params = json!({"textDocument": {"uri": uri}, "position": position_at(text, at)});
        for (key, value) in more.as_object().into_iter().flatten() {
            params[key] = value.clone();
        }
        handle_request_sync(state, &make_test_request(1, method, params))
    }

    fn answer(state: &LspState, method: &str, uri: &str, around: &str) -> Value {
        ask(state, method, uri, around, Value::Null)
            .result
            .unwrap_or_default()
    }

    fn labels(completion: &Value) -> Vec<&str> {
        let items = completion["items"].as_array().into_iter().flatten();
        items.filter_map(|i| i["label"].as_str()).collect()
    }

    #[test]
    fn finds_definitions_completes_names_and_hovers_declarations() {
        let mut state = LspState::default();
        let uri = "file:///ws/a.npk";
        let other = "file:///ws/b.npk";
        state.open_document(
            uri,
            "mod:a;\nfunc:scale = int32(int32:value) {\n    int32:total = raw twice(value);\n    pass total;\n};\n",
        );
        state.open_document(
            other,
            "mod:b;\n// Once, and once more: `a<b>` or Box<T>.\npub func:twice = int32(int32:n) never fails { pass n + n; };\n",
        );
        let definition = |around| answer(&state, "textDocument/definition", uri, around);
        // `total` in `pass total;` goes to its declaration one line up.
        assert_eq!(
            definition("pass t|otal"),
            json!([{"uri": uri, "range": {
                "start": {"line": 2, "character": 10}, "end": {"line": 2, "character": 15},
            }}])
        );
        // `twice` is declared in the other open document, though it is not
        // imported yet.
        let elsewhere = definition("raw t|wice");
        assert_eq!(elsewhere[0]["uri"], other);
        assert_eq!(
            elsewhere[0]["range"]["start"],
            json!({"line": 2, "character": 9})
        );
        // A keyword has no declaration.
        assert_eq!(definition("p|ass total"), json!([]));

        let hover = answer(&state, "textDocument/hover", uri, "raw t|wice");
        assert_eq!(
            hover["contents"]["value"],
            "```nitpick\npub func:twice = int32(int32:n) never fails\n```\n\n\
             Not imported here. Declared in `/ws/b.npk`.\n\n\
             Once, and once more: `a<b>` or Box\\<T>."
        );
        assert_eq!(hover["range"]["start"], json!({"line": 2, "character": 22}));

        let offered = answer(&state, "textDocument/completion", uri, "    |pass total");
        let labels = labels(&offered);
        for name in ["scale", "value", "total", "pass", "string_concat"] {
            assert_eq!(labels.iter().filter(|l| **l == name).count(), 1, "{name}");
        }
        assert_eq!(offered["isIncomplete"], true);
        // The slash of a division or a comment offers nothing by itself.
        let slash = json!({"context": {"triggerKind": 2, "triggerCharacter": "/"}});
        let offered = ask(
            &state,
            "textDocument/completion",
            uri,
            "    |pass total",
            slash,
        );
        assert_eq!(
            offered.result,
            Some(json!({"isIncomplete": false, "items": []}))
        );
        // The name of the other file comes with the import that it needs, and
        // before what only has the typed letters somewhere.
        let offered = answer(&state, "textDocument/completion", uri, "raw twi|ce");
        assert!(offered["items"].as_array().is_some_and(|items| items
            .iter()
            .filter(|i| i["sortText"].as_str() <= Some("06"))
            .count()
            == 1));
        let twice = offered["items"]
            .as_array()
            .and_then(|items| items.iter().find(|i| i["label"] == "twice"));
        assert_eq!(
            twice,
            Some(&json!({
                "label": "twice", "kind": 3, "sortText": "06",
                "detail": "pub func:twice = int32(int32:n) never fails  (./b.npk)",
                "documentation": "Once, and once more: `a<b>` or Box<T>.",
                "textEdit": {"newText": "twice", "range": {
                    "start": {"line": 2, "character": 22}, "end": {"line": 2, "character": 25},
                }},
                "additionalTextEdits": [{"newText": "\nuse \"./b.npk\".{twice};", "range": {
                    "start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 6},
                }}],
            }))
        );
    }

    #[test]
    fn a_rename_changes_every_file_and_says_why_it_cannot() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        std::fs::create_dir(root.join("lib"))?;
        let lib = root.join("lib/size (1).npk");
        std::fs::write(
            &lib,
            "mod:size;\npub func:twice = int32(int32:n) never fails { pass n + n; };\n",
        )?;
        std::fs::write(
            root.join("closed.npk"),
            "mod:closed;\n// 🌍\nuse \"./lib/size (1).npk\".{twice};\nfunc:g = int32() { /*🌍*/ pass raw twice(1i32); };\n",
        )?;
        let mut state = LspState {
            folders: vec![root.clone()],
            ..LspState::default()
        };
        // A client may leave the brackets of a name as they are.
        let lib = format!("file://{}/lib/size (1).npk", root.display());
        let main = workspace::path_to_file_uri(&root.join("main.npk"));
        state.open_document(
            &main,
            "mod:main;\nuse \"./lib/size (1).npk\".*;\nfunc:f = int32(int32:a) {\n    int32:b = raw twice(a);\n    b = b + raw twice(b);\n    pass b;\n};\n",
        );
        state.open_document(
            &lib,
            "mod:size;\n\npub func:twice = int32(int32:n) never fails { pass n + n; };\n",
        );
        let rename = |around: &str, new: &str| {
            ask(
                &state,
                "textDocument/rename",
                &main,
                around,
                json!({"newName": new}),
            )
        };
        let changes = rename("raw t|wice(a)", "double").result.unwrap_or_default();
        let lines = |uri: &str| -> Vec<(u64, u64)> {
            let edits = changes["changes"][uri].as_array().into_iter().flatten();
            edits
                .map(|e| {
                    assert_eq!(e["newText"], "double");
                    let start = &e["range"]["start"];
                    (
                        start["line"].as_u64().unwrap_or(99),
                        start["character"].as_u64().unwrap_or(99),
                    )
                })
                .collect()
        };
        assert_eq!(lines(&main), [(3, 18), (4, 16)]);
        assert_eq!(lines(&lib), [(2, 9)]);
        let closed = workspace::path_to_file_uri(&root.join("closed.npk"));
        assert_eq!(lines(&closed), [(2, 26), (3, 35)]);
        assert_eq!(
            changes["changes"].as_object().map(serde_json::Map::len),
            Some(3)
        );
        // Clients send the name as it was typed, with blanks around it too.
        let blanks = rename("raw t|wice(a)", " double ").result;
        assert_eq!(blanks.unwrap_or_default(), changes);

        // A client that compares versions is told which texts these are for, so
        // that it does not make them in one that was typed in since.
        let sink = ClientSink::new(|_| Ok(()));
        for (uri, version) in [(&main, 7), (&lib, 2)] {
            let text = Some(state.text(uri).to_owned());
            state
                .workspace
                .document_changed(&sink, uri, text.as_deref(), Some(json!(version)))
                .map_err(std::io::Error::other)?;
        }
        state.client.versioned_edits = true;
        let edit = ask(
            &state,
            "textDocument/rename",
            &main,
            "raw t|wice(a)",
            json!({"newName": "double"}),
        )
        .result
        .unwrap_or_default();
        assert!(edit.get("changes").is_none(), "{edit}");
        let mut told: Vec<_> = edit["documentChanges"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|file| {
                assert_eq!(
                    file["edits"],
                    changes["changes"][file["textDocument"]["uri"].as_str().unwrap_or("")]
                );
                (
                    file["textDocument"]["uri"].clone(),
                    file["textDocument"]["version"].clone(),
                )
            })
            .collect();
        told.sort_by_key(|(uri, _)| uri.to_string());
        let mut open = vec![
            (json!(main), json!(7)),
            (json!(lib), json!(2)),
            // Nobody has it open.
            (json!(closed), Value::Null),
        ];
        open.sort_by_key(|(uri, _)| uri.to_string());
        assert_eq!(told, open);

        // The name as it stands, for the client to offer.
        assert_eq!(
            answer(&state, "textDocument/prepareRename", &main, "pass |b;"),
            json!({"placeholder": "b", "range": {
                "start": {"line": 5, "character": 9}, "end": {"line": 5, "character": 10},
            }})
        );
        let refused = |response: Response| response.error.map(|e| (e.code, e.message));
        let rename = |around: &str, new: &str| {
            ask(
                &state,
                "textDocument/rename",
                &main,
                around,
                json!({"newName": new}),
            )
        };
        assert_eq!(
            refused(rename("raw t|wice(a)", "f")),
            Some((-32803, "`f` is already declared at main.npk:3".to_owned()))
        );
        assert_eq!(
            refused(ask(
                &state,
                "textDocument/prepareRename",
                &main,
                "p|ass b;",
                Value::Null
            )),
            Some((-32803, "no declaration of a name was found here".to_owned()))
        );

        let kinds: Vec<u64> = answer(&state, "textDocument/documentHighlight", &main, "pass |b;")
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|h| h["kind"].as_u64())
            .collect();
        // Declared and written, written, read, read, read.
        assert_eq!(kinds, [3, 3, 2, 2, 2]);
        let places = |declaration: bool| {
            let context = json!({"context": {"includeDeclaration": declaration}});
            let found = ask(
                &state,
                "textDocument/references",
                &main,
                "raw t|wice(a)",
                context,
            );
            found.result.and_then(|v| v.as_array().map(Vec::len))
        };
        assert_eq!((places(true), places(false)), (Some(5), Some(4)));
        Ok(())
    }

    #[test]
    fn a_call_shows_the_function_and_which_argument_is_next() {
        let mut state = LspState::default();
        let uri = "file:///ws/a.npk";
        state.open_document(
            uri,
            "mod:a;\nfunc:put = NIL(string:'🌍', int32:at) { pass NIL; };\nfunc:f = NIL() { drop put(\"a\", ); };\n",
        );
        let shown = answer(&state, "textDocument/signatureHelp", uri, "put(\"a\", |)");
        assert_eq!(shown["activeParameter"], 1);
        assert_eq!(
            shown["signatures"][0]["parameters"],
            json!([{"label": "string:'🌍'"}, {"label": "int32:at"}])
        );
        state.client.label_offsets = true;
        let shown = answer(&state, "textDocument/signatureHelp", uri, "put(\"a\", |)");
        let signature = &shown["signatures"][0];
        assert_eq!(signature["label"], "func:put = NIL(string:'🌍', int32:at)");
        assert_eq!(
            signature["parameters"],
            json!([{"label": [15, 26]}, {"label": [28, 36]}])
        );
        assert_eq!(
            answer(&state, "textDocument/signatureHelp", uri, "NIL() { |drop"),
            Value::Null
        );
    }

    #[test]
    fn a_fix_is_offered_anywhere_in_the_call_it_is_about() {
        let mut state = LspState::default();
        let uri = "file:///ws/a.npk";
        let text = "mod:a;\nerror:E;\nfunc:put = NIL(int32:at) { if (at > 3i32) { fail E; } pass; };\nfunc:f = NIL() {\n    /*🌍*/ put(1i32); put(2i32);\n    pass;\n};\n";
        state.open_document(uri, text);
        let offered = |line: u32, character: u32| -> Vec<Value> {
            let at = json!({"line": line, "character": character});
            let params = json!({"textDocument":{"uri":uri}, "range":{"start":at,"end":at}});
            let request = make_test_request(1, "textDocument/codeAction", params);
            let found = handle_request_sync(&state, &request).result;
            found
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default()
        };
        // In the middle of the first call.
        let actions = offered(4, 15);
        let titles: Vec<_> = actions.iter().map(|a| a["title"].clone()).collect();
        assert_eq!(
            titles,
            [
                "Hand its error on: `relay put(1i32);`",
                "Go on after an error: `put(1i32) ?| NIL;`"
            ]
        );
        let place = |character| json!({"line": 4, "character": character});
        assert_eq!(
            actions[1]["edit"]["changes"][uri],
            json!([{
                "range": {"start": place(11), "end": place(20)},
                "newText": "put(1i32) ?| NIL",
            }])
        );
        assert_eq!(offered(4, 25).len(), 2);
        assert_eq!(offered(5, 6), Vec::<Value>::new());
    }

    #[test]
    fn symbols_nest_and_tokens_say_what_a_name_is() {
        let mut state = LspState::default();
        let uri = "file:///ws/a.npk";
        let text = "mod:a;\nstruct:Point = {\n    int32:x;\n};\nfixed int32:TOP = 9i32;\nfunc:f = string(Point:p) {\n    drop string_concat(\"🌍\", `x\n&{p.x + TOP} y`); pass nowhere;\n};\n";
        state.open_document(uri, text);
        let shown = answer(&state, "textDocument/documentSymbol", uri, "mod:a|");
        let point = &shown[0];
        assert_eq!(
            (&point["name"], &point["kind"]),
            (&json!("Point"), &json!(23))
        );
        assert_eq!(point["children"][0]["name"], "x");
        assert_eq!(point["children"][0]["detail"], "int32");
        assert_eq!(
            point["selectionRange"]["start"],
            json!({"line": 1, "character": 7})
        );
        assert_eq!(
            (&shown[1]["name"], &shown[2]["detail"]),
            (&json!("TOP"), &json!("string(Point:p)"))
        );

        let data = answer(&state, "textDocument/semanticTokens/full", uri, "mod:a|");
        let data: Vec<usize> = data["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| usize::try_from(n.as_u64()?).ok())
            .collect();
        let lines: Vec<Vec<u16>> = text.lines().map(|l| l.encode_utf16().collect()).collect();
        let (mut line, mut column) = (0, 0);
        let mut found = Vec::new();
        for token in data.chunks(5) {
            column = if token[0] == 0 {
                column + token[1]
            } else {
                token[1]
            };
            line += token[0];
            let word = String::from_utf16_lossy(&lines[line][column..column + token[2]]);
            let mut what = names::TOKEN_TYPES[token[3]].to_owned();
            for (i, modifier) in names::TOKEN_MODIFIERS.iter().enumerate() {
                if token[4] & 1 << i != 0 {
                    what.push_str(&format!(" {modifier}"));
                }
            }
            if what != "keyword" {
                found.push(format!("{word}: {what}"));
            }
        }
        assert_eq!(
            found,
            [
                "a: namespace declaration",
                "Point: struct declaration",
                "x: property declaration",
                "fixed: keyword fixedBinding",
                "TOP: variable fixedBinding declaration readonly",
                "9i32: number",
                "f: function declaration",
                "Point: struct",
                "p: parameter declaration",
                "string_concat: function defaultLibrary",
                "\"🌍\": string",
                "`x: string",
                "&{: string",
                "p: parameter",
                "x: property",
                "TOP: variable readonly",
                "} y`: string",
            ]
        );
    }

    #[test]
    fn workspace_search_and_navigation_agree_with_unsaved_buffers() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("other file.npk");
        let other = workspace::path_to_file_uri(&path);
        let mut state = LspState {
            folders: vec![temp.path().to_owned()],
            ..LspState::default()
        };
        let uri = "untitled:program";
        state.open_document(uri, "raw twice(1i32)");
        let definitions =
            |state: &LspState| answer(state, "textDocument/definition", uri, "t|wice");
        let symbols = |state: &LspState, query| names::workspace_symbols(state, query);
        let write = |name| {
            std::fs::write(
                &path,
                format!("pub func:{name} = int32(int32:n) {{ pass n + n; }};"),
            )
        };
        write("twice")?;
        assert_eq!(definitions(&state)[0]["uri"], other);
        assert_eq!(symbols(&state, "WIC")[0]["name"], "twice");
        assert_eq!(symbols(&state, "WIC")[0]["location"]["uri"], other);
        assert!(symbols(&state, "n").is_empty());

        // The on-disk declaration must disappear when the editor renames it.
        state.open_document(&other, "func:newName = int32() {};");
        assert_eq!(definitions(&state), json!([]));
        assert!(symbols(&state, "twice").is_empty());
        assert_eq!(symbols(&state, "new")[0]["name"], "newName");
        handle_notification(
            &mut state,
            Notification::new(
                "textDocument/didClose".into(),
                json!({"textDocument": {"uri": other}}),
            ),
        );
        assert_eq!(definitions(&state).as_array().map(Vec::len), Some(1));
        write("three")?;
        handle_notification(
            &mut state,
            Notification::new(
                "workspace/didChangeWatchedFiles".into(),
                json!({"changes": [{"uri": other, "type": 2}]}),
            ),
        );
        assert_eq!(definitions(&state), json!([]));
        assert_eq!(symbols(&state, "three").len(), 1);
        Ok(())
    }

    #[test]
    fn a_file_belongs_to_the_innermost_folder_or_to_its_own_project() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        for file in [
            "ws/a.npk",
            "ws/lib/b.npk",
            "pkg/src/c.npk",
            "pkg/nitpick.toml",
            "alone/d.npk",
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap_or(&root))?;
            std::fs::write(path, "")?;
        }
        let state = LspState {
            folders: vec![root.join("ws"), root.join("ws/lib")],
            ..LspState::default()
        };
        let root_of = |file: &str| state.root_of(&root.join(file));
        assert_eq!(root_of("ws/a.npk"), Some(root.join("ws")));
        assert_eq!(root_of("ws/lib/b.npk"), Some(root.join("ws/lib")));
        assert_eq!(root_of("pkg/src/c.npk"), Some(root.join("pkg")));
        assert_eq!(root_of("alone/d.npk"), Some(root.join("alone")));
        // Not on disk, so there is nothing to compile.
        assert_eq!(root_of("alone/new.npk"), None);
        assert_eq!(state.root_of(Path::new("untitled:x")), None);
        // Names are looked for in the project of a file from elsewhere too.
        assert_eq!(state.folders_around(&root.join("ws/a.npk")), state.folders);
        assert_eq!(
            state.folders_around(&root.join("pkg/src/c.npk")).last(),
            Some(&root.join("pkg"))
        );
        Ok(())
    }

    /// Runs the server over a pair of channels.
    fn served(
        initialize: Value,
    ) -> Result<(Connection, std::thread::JoinHandle<Result<(), String>>), String> {
        let (server, client) = Connection::memory();
        let thread = std::thread::spawn(move || run_connection(server, SharedWorkspace::default()));
        let send = |message: Message| client.sender.send(message).map_err(|e| e.to_string());
        send(make_test_request(1, "initialize", initialize).into())?;
        send(Notification::new("initialized".into(), json!({})).into())?;
        Ok((client, thread))
    }

    fn next(client: &Connection) -> Result<Message, String> {
        let wait = std::time::Duration::from_secs(60);
        client
            .receiver
            .recv_timeout(wait)
            .map_err(|e| e.to_string())
    }

    #[test]
    fn a_request_taken_back_while_it_waits_is_not_worked_out() -> Result<(), String> {
        let (server, client) = Connection::memory();
        let send = |message: Message| client.sender.send(message).map_err(|e| e.to_string());
        let ask = |id: RequestId| Request {
            id,
            method: "workspace/symbol".into(),
            params: json!({"query": ""}),
        };
        let cancel = |id: Value| Notification::new("$/cancelRequest".into(), json!({"id": id}));
        for id in 1..=3 {
            send(ask(id.into()).into())?;
        }
        send(ask(String::from("four").into()).into())?;
        send(ask(5.into()).into())?;
        // The last one is about a request that was answered long ago.
        for id in [json!(2), json!("four"), json!(0)] {
            send(cancel(id).into())?;
        }
        let inbox = Inbox::new(&server);
        let noted = || inbox.taken_back.lock().map_or(0, |ids| ids.len());
        let begun = std::time::Instant::now();
        while noted() < 3 {
            if begun.elapsed().as_secs() > 60 {
                return Err("the cancellations were not read".into());
            }
            std::thread::yield_now();
        }

        drop(client.sender);
        let nobody = ClientSink::new(|_| Ok(()));
        answer_all(&inbox, &mut LspState::default(), &nobody, false)?;
        let answers: Vec<_> = client.receiver.try_iter().collect();
        let answers = answers.iter().map(|message| match message {
            Message::Response(r) => (r.id.to_string(), r.error.as_ref().map(|e| e.code)),
            other => (format!("{other:?}"), None),
        });
        let taken_back = Some(-32800);
        assert_eq!(
            answers.collect::<Vec<_>>(),
            [
                ("1".into(), None),
                ("2".into(), taken_back),
                ("3".into(), None),
                ("\"four\"".into(), taken_back),
                ("5".into(), None),
            ]
        );
        assert_eq!(noted(), 0, "cancellations pile up");
        Ok(())
    }

    #[test]
    fn folders_come_and_go_and_a_wide_one_is_not_looked_through(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let (one, two) = (temp.path().join("one"), temp.path().join("two"));
        for (folder, name) in [(&one, "first"), (&two, "second")] {
            std::fs::create_dir(folder)?;
            std::fs::write(
                folder.join("a.npk"),
                format!("mod:a;\nfunc:{name} = NIL() {{ }};\n"),
            )?;
        }
        let folder = |path: &Path| json!({"uri": workspace::path_to_file_uri(path), "name": "x"});
        let (client, thread) = served(json!({
            "capabilities": {}, "workspaceFolders": [folder(&one), folder(Path::new("/"))],
        }))?;
        let mut told = Vec::new();
        let mut answer = |id: i32, method: &str, params: Value| -> Result<Value, String> {
            if id > 1 {
                let request = make_test_request(id, method, params);
                client
                    .sender
                    .send(request.into())
                    .map_err(|e| e.to_string())?;
            }
            loop {
                match next(&client)? {
                    Message::Response(response) => return Ok(response.result.unwrap_or_default()),
                    Message::Notification(n) if n.method == "window/showMessage" => {
                        told.push(n.params["message"].as_str().unwrap_or_default().to_owned());
                    }
                    other => return Err(format!("{other:?}")),
                }
            }
        };
        let offered = answer(1, "initialize", Value::Null)?;
        let offered = &offered["capabilities"];
        assert_eq!(offered["workspace"]["workspaceFolders"]["supported"], true);
        assert_eq!(offered["renameProvider"]["prepareProvider"], true);
        assert_eq!(offered["documentHighlightProvider"], true);
        // VS Code turns away a modifier with a dot in it.
        let legend = &offered["semanticTokensProvider"]["legend"];
        assert!(!legend.to_string().contains('.'), "{legend}");

        let query = json!({"query": ""});
        let mut found = |id| -> Result<Vec<String>, String> {
            let symbols = answer(id, "workspace/symbol", query.clone())?;
            let symbols = symbols.as_array().into_iter().flatten();
            let mut names: Vec<String> = symbols
                .filter_map(|s| Some(s["name"].as_str()?.to_owned()))
                .filter(|name| name != "a")
                .collect();
            names.sort();
            Ok(names)
        };
        assert_eq!(found(2)?, ["first"]);
        client.sender.send(
            Notification::new(
                FOLDERS_CHANGED.into(),
                json!({"event": {"added": [folder(&two)], "removed": [folder(&one)]}}),
            )
            .into(),
        )?;
        assert_eq!(found(3)?, ["second"]);
        client
            .sender
            .send(make_test_request(4, "shutdown", Value::Null).into())?;
        next(&client)?;
        client
            .sender
            .send(Notification::new("exit".into(), Value::Null).into())?;
        thread.join().map_err(|_| "the server panicked")??;
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("does not look through /, because it is the file system root"));
        Ok(())
    }

    #[test]
    fn the_compiler_reports_on_files_of_every_folder_and_of_none(
    ) -> Result<(), Box<dyn std::error::Error>> {
        if nitpick_oracle::discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        for folder in ["one", "two", "alone"] {
            std::fs::create_dir(root.join(folder))?;
            std::fs::write(
                root.join(folder).join("a.npk"),
                "mod:a;\nuse \"../two/lib.npk\".*;\nfunc:f = int32() { pass raw twice(gone); };\n",
            )?;
        }
        // What is typed in one folder counts for a file of another.
        std::fs::write(root.join("two/lib.npk"), "mod:lib;\n")?;
        let folder = |name: &str| json!({"uri": workspace::path_to_file_uri(&root.join(name)), "name": name});
        let (client, thread) = served(json!({
            "capabilities": {}, "workspaceFolders": [folder("one"), folder("two")],
        }))?;
        let open = |path: PathBuf, text: String| {
            let document = json!({
                "uri": workspace::path_to_file_uri(&path), "text": text, "version": 1, "languageId": "nitpick",
            });
            let opened = Notification::new(
                "textDocument/didOpen".into(),
                json!({"textDocument": document}),
            );
            client.sender.send(opened.into()).map_err(|e| e.to_string())
        };
        open(
            root.join("two/lib.npk"),
            "mod:lib;\npub func:twice = int32(int32:n) never fails { pass n + n; };\n".to_owned(),
        )?;
        for name in ["one", "two", "alone"] {
            let path = root.join(name).join("a.npk");
            open(path.clone(), std::fs::read_to_string(path)?)?;
        }
        let mut waiting: Vec<String> = ["one", "two", "alone"]
            .map(|name| workspace::path_to_file_uri(&root.join(name).join("a.npk")))
            .to_vec();
        while !waiting.is_empty() {
            let Message::Notification(report) = next(&client)? else {
                continue;
            };
            let messages: Vec<&str> = report.params["diagnostics"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|d| d["source"] == "npkc")
                .filter_map(|d| d["message"].as_str())
                .collect();
            if !messages.is_empty() {
                assert!(messages.iter().all(|m| m.contains("gone")), "{messages:?}");
                waiting.retain(|uri| report.params["uri"] != uri.as_str());
            }
        }
        drop(client);
        // The client is gone without saying so, which is no error to report.
        let _ = thread.join();
        Ok(())
    }

    /// What the compiler said about a file that a program imports is about the
    /// text it read, and saving that file can solve what is wrong elsewhere.
    #[test]
    fn a_program_is_looked_at_again_when_a_file_it_imports_is_saved(
    ) -> Result<(), Box<dyn std::error::Error>> {
        if nitpick_oracle::discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let [main, lib] =
            ["main.npk", "lib.npk"].map(|name| workspace::path_to_file_uri(&root.join(name)));
        let main_text = "mod:main;\nuse \"./between.npk\".*;\n\
                         func:f = int32() never fails { pass raw one() + raw two(); };\n";
        let lib_text = "mod:lib;\npub func:one = int32() never fails { pass gone; };\n";
        std::fs::write(root.join("main.npk"), main_text)?;
        std::fs::write(
            root.join("between.npk"),
            "mod:between;\npub use \"./lib.npk\".*;\n",
        )?;
        std::fs::write(root.join("lib.npk"), lib_text)?;
        let (client, thread) = served(json!({
            "capabilities": {},
            "workspaceFolders": [{"uri": workspace::path_to_file_uri(&root), "name": "root"}],
        }))?;
        let tell = |method: &str, params: Value| {
            let told = Notification::new(format!("textDocument/{method}"), params);
            client.sender.send(told.into()).map_err(|e| e.to_string())
        };
        for (uri, text) in [(&main, main_text), (&lib, lib_text)] {
            tell(
                "didOpen",
                json!({"textDocument": {"uri": uri, "text": text, "version": 1, "languageId": "nitpick"}}),
            )?;
        }
        // What the client knows of the compiler's reports, by file.
        let mut known: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut until = |uri: &str, what: &str, holds: &dyn Fn(&[String]) -> bool| {
            while !known.get(uri).is_some_and(|said| holds(said)) {
                let Message::Notification(report) =
                    next(&client).map_err(|e| format!("{what}: {e}"))?
                else {
                    continue;
                };
                let found = report.params["diagnostics"]
                    .as_array()
                    .into_iter()
                    .flatten();
                let found = found.filter(|d| d["source"] == "npkc");
                known.insert(
                    report.params["uri"].as_str().unwrap_or_default().to_owned(),
                    found.map(|d| d["message"].to_string()).collect(),
                );
            }
            Ok::<_, String>(())
        };
        let about =
            |name: &'static str| move |said: &[String]| said.iter().any(|m| m.contains(name));
        until(&main, "the program's own problem", &about("two"))?;
        until(&lib, "the problem in what it imports", &about("gone"))?;
        let solved = "mod:lib;\n\npub func:one = int32() never fails { pass 1i32; };\n\
                      pub func:two = int32() never fails { pass 2i32; };\n";
        tell(
            "didChange",
            json!({"textDocument": {"uri": lib, "version": 2}, "contentChanges": [{"text": solved}]}),
        )?;
        until(
            &lib,
            "nothing about a text that is gone",
            &<[String]>::is_empty,
        )?;
        tell("didSave", json!({"textDocument": {"uri": lib}}))?;
        until(&main, "the program looked at again", &<[String]>::is_empty)?;
        drop(client);
        let _ = thread.join();
        Ok(())
    }

    #[test]
    fn lsp_serves_completion_and_custom_nitpick_methods() {
        let mut state = LspState::default();
        state.open_document(
            "file:///ws/a.npk",
            "mod:a;\nint32:x = 0xFF;\nfunc:main = int32() {\n    exit 0i32;\n};\n",
        );

        // About no document at all.
        let comp = handle_request_sync(
            &state,
            &make_test_request(1, "textDocument/completion", json!({})),
        );
        assert_eq!(
            comp.result,
            Some(json!({"isIncomplete": false, "items": []}))
        );
        let offered = answer(
            &state,
            "textDocument/completion",
            "file:///ws/a.npk",
            "    |exit",
        );
        // Every keyword, and what the language and the file declare.
        assert!(labels(&offered).len() > 170 + 50);

        let fs_resp = handle_request_sync(
            &state,
            &make_test_request(
                2,
                LSP_FAILSAFE_PATHS,
                json!({ "textDocument": { "uri": "file:///ws/a.npk" } }),
            ),
        );
        // No compiler run has finished for this file, so the failsafe
        // endpoint must say so instead of reporting an empty (fully covered)
        // DAG computed from an empty bundle.
        assert!(
            fs_resp
                .error
                .as_ref()
                .is_some_and(|e| e.message.contains("no compiler results")),
            "{fs_resp:?}"
        );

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
