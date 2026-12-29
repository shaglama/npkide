#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

mod index;
pub mod quickfixes;
pub mod symbols;
pub mod workspace;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CompletionItem, CompletionItemKind,
    CompletionOptions, FoldingRangeProviderCapability, InitializeParams, OneOf, Position, Range,
    SemanticTokenModifier, SemanticTokenType, SemanticTokensFullOptions, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensServerCapabilities, ServerCapabilities,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit,
};
use nitpick_borrow::BorrowAnalyzer;
use nitpick_docs_index::{OfflineDocsIndex, TokenCard};
use nitpick_failsafe::FailsafeGraphAnalyzer;
use nitpick_fmt::NitpickFormatter;
use nitpick_hir::{build_item_tree, WorkspaceManifestService};
use nitpick_limits::LimitRuleAnalyzer;
use nitpick_pkg::PackageResolverService;
use nitpick_proto::constants::{
    LSP_BORROW_RANGES, LSP_DOC_AT_NODE, LSP_DUAL_OPT_DIFF, LSP_EVALUATE_RULE, LSP_FAILSAFE_PATHS,
    LSP_LIMIT_INFERENCE, LSP_NIKOS_REPORT, LSP_PACKAGE_GRAPH, LSP_PROOF_STATUS,
    LSP_SYNC_FAILSAFE_ARMS, LSP_VERIFY_ACTION,
};
use nitpick_proto::domain::{
    FormatConfig, LayeredIdeConfig, LineColRange, NpkcAnalysisBundle, SystemFailsafeError,
};
use nitpick_proto::ports::{
    BorrowModelPort, FailsafeGraphPort, FormatterPort, LimitRulePort, PackageResolverPort,
    SyntaxEnginePort, WorkspaceManifestPort,
};
use nitpick_syntax::{
    declared_func_name, lex, parse_syntax_tree, LineIndex, SyntaxEngine, SyntaxKind, KEYWORDS,
};
use serde_json::{json, Value};

use crate::index::{Symbol, WorkspaceIndex};
use crate::symbols::{declarations, resolve, Declaration};
use crate::workspace::{file_uri_to_path, path_to_file_uri, ClientSink, SharedWorkspace};

#[derive(Debug, Default)]
pub struct LspState {
    pub buffers: BTreeMap<String, String>,
    docs: OnceLock<Option<OfflineDocsIndex>>,
    /// The folder the client opened, when it named one that exists.
    root: Option<PathBuf>,
    workspace: SharedWorkspace,
    index: RefCell<WorkspaceIndex>,
}

const SEMANTIC_TOKEN_TYPES: &[&str] = &[
    "keyword", "operator", "number", "string", "variable", "invalid",
];

const SEMANTIC_TOKEN_MODIFIERS: &[&str] = &[
    "nitpick.wildMemory",
    "nitpick.fixedBinding",
    "nitpick.limitGuarded",
    "nitpick.neverFails",
    "nitpick.trappingSite",
];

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
        workspace_symbol_provider: Some(OneOf::Left(true)),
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
        document_range_formatting_provider: Some(OneOf::Left(true)),
        folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                legend: SemanticTokensLegend {
                    token_types: SEMANTIC_TOKEN_TYPES
                        .iter()
                        .map(|t| SemanticTokenType::new(t))
                        .collect(),
                    token_modifiers: SEMANTIC_TOKEN_MODIFIERS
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
    position_in(&LineIndex::new(text), offset)
}

fn position_in(lines: &LineIndex<'_>, offset: usize) -> Position {
    let (line, character) = lines.position_utf16(offset);
    Position { line, character }
}

/// Byte offset of an LSP position (UTF-16 columns) in `text`.
fn offset_at(text: &str, params: &Value) -> usize {
    let line = params
        .pointer("/position/line")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let col = params
        .pointer("/position/character")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let mut start = 0;
    for (n, l) in text.split_inclusive('\n').enumerate() {
        if n == line {
            let mut width = 0;
            let within = l
                .trim_end_matches(['\n', '\r'])
                .char_indices()
                .find_map(|(i, ch)| {
                    let at = width >= col;
                    width += ch.len_utf16();
                    at.then_some(i)
                })
                .unwrap_or(l.trim_end_matches(['\n', '\r']).len());
            return start + within;
        }
        start += l.len();
    }
    text.len()
}

/// The function whose declaration contains the request's position, if the
/// request carries one and it falls inside a function.
fn enclosing_fn_name(text: &str, params: &Value) -> Option<String> {
    params.pointer("/position/line")?;
    let offset = offset_at(text, params);
    let root = parse_syntax_tree(text);
    for node in root.children() {
        if node.kind() != SyntaxKind::FuncDecl {
            continue;
        }
        let range = node.text_range();
        if usize::from(range.start()) <= offset && offset <= usize::from(range.end()) {
            return declared_func_name(&node.text().to_string());
        }
    }
    None
}

fn uri_of(params: &Value) -> &str {
    params
        .pointer("/textDocument/uri")
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn open_uris(state: &LspState) -> BTreeSet<String> {
    state
        .buffers
        .keys()
        .filter_map(|u| file_uri_to_path(u))
        .map(|p| path_to_file_uri(&p))
        .collect()
}

/// Where the name under the cursor is declared: in this document first, then
/// as an item in another open document, then as an item in a workspace file.
/// Whether the word at the position is in a comment or in the text of a
/// string, where a word is prose and names nothing.
///
/// The word is judged by where it starts, so the end of a line comment is
/// still the comment and the place just after a name is still the name.
/// Code inside a template literal's `&{ ... }` is code.
fn in_prose(text: &str, params: &Value) -> bool {
    let word = word_range_at(text, params);
    nitpick_syntax::token_holding(text, word.start).is_some_and(|t| {
        matches!(
            t.kind,
            SyntaxKind::LineComment | SyntaxKind::BlockComment | SyntaxKind::CharLit
        ) || t.kind.is_string_literal()
    })
}

fn definitions(state: &LspState, params: &Value) -> Vec<Symbol> {
    let uri = uri_of(params);
    let Some(text) = state.buffers.get(uri) else {
        return Vec::new();
    };
    if in_prose(text, params) {
        return Vec::new();
    }
    let word = word_at(text, params);
    if word.is_empty() || word.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return Vec::new();
    }
    let symbol = |uri: &str, source: &str, d: &Declaration| Symbol {
        uri: uri.into(),
        kind: d.kind,
        range: d.range,
        signature: declaration_line(source, d).into(),
    };
    let decls = declarations(text);
    let local: Vec<_> = resolve(&decls, word, offset_at(text, params))
        .into_iter()
        .map(|d| symbol(uri, text, d))
        .collect();
    if !local.is_empty() {
        return local;
    }
    let mut open = Vec::new();
    for (u, source) in &state.buffers {
        if u != uri && source.contains(word) {
            for d in declarations(source)
                .into_iter()
                .filter(|d| d.kind.is_item() && d.name == word)
            {
                open.push(symbol(u, source, &d));
            }
        }
    }
    if !open.is_empty() {
        return open;
    }
    let Some(root) = &state.root else {
        return Vec::new();
    };
    let mut index = state.index.borrow_mut();
    index.refresh(root);
    let open_uris = open_uris(state);
    index
        .by_name
        .get(word)
        .into_iter()
        .flatten()
        .filter(|item| !open_uris.contains(item.uri.as_ref()))
        .cloned()
        .collect()
}

/// Search top-level names across the workspace, preferring current drafts.
/// LSP clients can refine a broad query as they type.
fn workspace_symbols(state: &LspState, query: &str) -> Vec<Value> {
    const MAX_RESULTS: usize = 250;
    let query = query.to_ascii_lowercase();
    let matches = |name: &str| name.to_ascii_lowercase().contains(&query);
    let symbol = |name: &str, kind: symbols::DeclKind, uri: &str, range: Range| json!({"name": name, "kind": kind.symbol_kind(), "location": {"uri": uri, "range": range}});
    let mut results = Vec::new();
    for (uri, source) in &state.buffers {
        for d in declarations(source)
            .into_iter()
            .filter(|d| d.kind.is_item() && matches(&d.name))
        {
            results.push(symbol(&d.name, d.kind, uri, d.range));
            if results.len() == MAX_RESULTS {
                return results;
            }
        }
    }
    if let Some(root) = &state.root {
        let mut index = state.index.borrow_mut();
        index.refresh(root);
        let open_uris = open_uris(state);
        for (name, hits) in &index.by_name {
            if !matches(name) {
                continue;
            }
            for hit in hits
                .iter()
                .filter(|hit| !open_uris.contains(hit.uri.as_ref()))
            {
                results.push(symbol(name, hit.kind, &hit.uri, hit.range));
                if results.len() == MAX_RESULTS {
                    return results;
                }
            }
        }
    }
    results
}

/// Visits the workspace's `.npk` files, skipping build and tool folders, until
/// `budget` entries have been seen. Iterative, depth-capped, and symlinks are
/// never followed: a cyclic link inside the workspace used to recurse until
/// the single-threaded server died, and the old budget only counted files.
fn scan_workspace(dir: &Path, budget: &mut usize, visit: &mut dyn FnMut(&Path)) {
    const MAX_DEPTH: usize = 24;
    let mut stack: Vec<(PathBuf, usize)> = vec![(dir.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<(PathBuf, std::fs::FileType)> = entries
            .take(*budget)
            .filter_map(|e| {
                let e = e.ok()?;
                Some((e.path(), e.file_type().ok()?))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        // Push subdirectories in reverse so files are visited in sorted order.
        let mut subdirs = Vec::new();
        for (path, kind) in entries {
            if *budget == 0 {
                return;
            }
            *budget -= 1;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                // Hidden folders (`.git`, `.nitpick`, `.venv`, `.cache`) hold
                // no project source, and they sort first: walked, a large one
                // used up the budget before any project folder was reached.
                if depth < MAX_DEPTH
                    && !name.starts_with('.')
                    && !matches!(name, "target" | "build" | "node_modules")
                {
                    subdirs.push((path, depth + 1));
                }
            } else if kind.is_file() && path.extension().and_then(|e| e.to_str()) == Some("npk") {
                visit(&path);
            }
        }
        stack.extend(subdirs.into_iter().rev());
    }
}

/// The line a declaration sits on, for showing as its signature.
fn declaration_line(text: &str, decl: &Declaration) -> String {
    let start = text[..decl.start].rfind('\n').map_or(0, |p| p + 1);
    let end = text[decl.start..]
        .find('\n')
        .map_or(text.len(), |p| decl.start + p);
    short_signature(&text[start..end])
}

fn short_signature(text: &str) -> String {
    let line = text.trim();
    let mut short: String = line.chars().take(200).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    short
}

/// Reload both layers on each open, save or format request so that profile
/// changes take effect without a server restart.
fn workspace_config(root: &Path) -> Result<LayeredIdeConfig, String> {
    WorkspaceManifestService::new()
        .config_for_workspace(root)
        .map_err(|e| e.to_string())
}

fn format_config(state: &LspState) -> Result<FormatConfig, String> {
    match &state.root {
        Some(root) => workspace_config(root).map(|cfg| cfg.formatter),
        None => Ok(FormatConfig {
            format_on_save: true,
            max_width: 100,
            indent_spaces: 4,
        }),
    }
}

/// The bytes of the word at a position: the run of letters, digits and `_`
/// that holds the position or ends at it. Empty when there is none.
fn word_range_at(text: &str, params: &Value) -> std::ops::Range<usize> {
    // A line past the end of the text holds no word. (`offset_at` gives the
    // end of the text for it, which may be the end of the last word.)
    let line = params
        .pointer("/position/line")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if usize::try_from(line).map_or(true, |line| line >= text.split('\n').count()) {
        return text.len()..text.len();
    }
    let offset = offset_at(text, params);
    let bytes = text.as_bytes();
    let in_word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    let start = offset
        - bytes[..offset]
            .iter()
            .rev()
            .take_while(|b| in_word(b))
            .count();
    let end = offset + bytes[offset..].iter().take_while(|b| in_word(b)).count();
    start..end
}

fn word_at<'a>(text: &'a str, params: &Value) -> &'a str {
    &text[word_range_at(text, params)]
}

/// The reference card for the word at a position, by full-text search: the
/// answer to an explicit request for documentation, where the best match is
/// wanted even when no section is about the word alone.
fn doc_at(state: &LspState, params: &Value) -> Option<nitpick_proto::domain::DocCard> {
    let uri = params.pointer("/textDocument/uri")?.as_str()?;
    let query = word_at(state.buffers.get(uri)?, params);
    if query.is_empty() {
        return None;
    }
    let index = state
        .docs
        .get_or_init(|| OfflineDocsIndex::from_bundled().ok())
        .as_ref()?;
    index.lookup(query).ok().flatten()
}

fn find_references(state: &LspState, params: &Value) -> Vec<Value> {
    let uri = uri_of(params);
    let Some(text) = state.buffers.get(uri) else {
        return Vec::new();
    };
    let word = word_at(text, params);
    if word.is_empty() || word.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return Vec::new();
    }
    let collect_in = |doc_uri: &str, src: &str, out: &mut Vec<Value>| {
        if !src.contains(word) {
            return;
        }
        let lines = LineIndex::new(src);
        let (tokens, _) = lex(src);
        for tok in tokens {
            if matches!(tok.kind, SyntaxKind::Ident | SyntaxKind::Keyword) && tok.text == word {
                let range = Range::new(
                    position_in(&lines, tok.start as usize),
                    position_in(&lines, tok.end as usize),
                );
                out.push(json!({ "uri": doc_uri, "range": range }));
            }
        }
    };
    let mut locations = Vec::new();
    let mut visited_uris = BTreeSet::new();
    for (open_uri, src) in &state.buffers {
        visited_uris.insert(open_uri.clone());
        if let Some(p) = file_uri_to_path(open_uri) {
            visited_uris.insert(path_to_file_uri(&p));
        }
        collect_in(open_uri, src, &mut locations);
    }
    if let Some(root) = &state.root {
        let mut budget = 5_000usize;
        scan_workspace(root, &mut budget, &mut |path| {
            let doc_uri = path_to_file_uri(path);
            if visited_uris.contains(&doc_uri) {
                return;
            }
            if let Ok(src) = std::fs::read_to_string(path) {
                collect_in(&doc_uri, &src, &mut locations);
            }
        });
    }
    locations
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

fn encode_semantic_tokens(rows: &[nitpick_proto::domain::SemanticTokenRow]) -> Vec<u32> {
    let mut data = Vec::with_capacity(rows.len() * 5);
    let mut prev_line = 0u32;
    let mut prev_col = 0u32;
    for row in rows {
        let Some(type_idx) = SEMANTIC_TOKEN_TYPES
            .iter()
            .position(|&t| t == row.token_type)
            .and_then(|i| u32::try_from(i).ok())
        else {
            continue;
        };
        let mut mod_bits = 0u32;
        for m in &row.modifiers {
            if let Some(bit) = SEMANTIC_TOKEN_MODIFIERS.iter().position(|&k| k == m) {
                mod_bits |= 1u32 << bit;
            }
        }
        let delta_line = row.line.saturating_sub(prev_line);
        let delta_start = if delta_line == 0 {
            row.start_col.saturating_sub(prev_col)
        } else {
            row.start_col
        };
        data.push(delta_line);
        data.push(delta_start);
        data.push(row.length);
        data.push(type_idx);
        data.push(mod_bits);
        prev_line = row.line;
        prev_col = row.start_col;
    }
    data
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
/// - A name the workspace declares shows its declaration.
/// - A keyword, or a word the reference has a section about, shows the start
///   of that section.
/// - A comment, a string and a name nobody declared show nothing.
fn hover(state: &LspState, params: &Value) -> Value {
    let Some(text) = state.buffers.get(uri_of(params)) else {
        return Value::Null;
    };
    let docs = state
        .docs
        .get_or_init(|| OfflineDocsIndex::from_bundled().ok())
        .as_ref();
    let offset = offset_at(text, params);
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
        } => {
            let lines = LineIndex::new(text);
            json!({
                "contents": {"kind": "markdown", "value": markdown},
                "range": Range::new(position_in(&lines, start), position_in(&lines, end)),
            })
        }
        TokenCard::Word { .. } => {
            if let Some(decl) = definitions(state, params).into_iter().next() {
                return json!({"contents": {
                    "kind": "markdown",
                    "value": format!("```nitpick\n{}\n```", decl.signature),
                }});
            }
            let word = word_at(text, params);
            docs.and_then(|index| index.word_card(word).ok().flatten())
                .map_or(Value::Null, |card| {
                    json!({"contents": {
                        "kind": "markdown",
                        "value": nitpick_docs_index::closed_fences(&card.markdown_excerpt),
                    }})
                })
        }
    }
}

pub fn handle_request_sync(state: &LspState, req: &Request) -> Response {
    let syntax = SyntaxEngine::new();
    let fmt = NitpickFormatter::new();
    let result: Result<Value, (i32, String)> = match req.method.as_str() {
        "textDocument/completion" => {
            let mut seen: BTreeSet<String> = BTreeSet::new();
            let mut items: Vec<Value> = KEYWORDS
                .iter()
                .map(|kw| {
                    seen.insert((*kw).to_owned());
                    serde_json::to_value(CompletionItem {
                        label: (*kw).to_owned(),
                        kind: Some(CompletionItemKind::KEYWORD),
                        ..CompletionItem::default()
                    })
                    .unwrap_or_default()
                })
                .collect();
            for err in SystemFailsafeError::ALL {
                let label = format!("{err:?}");
                if seen.insert(label.clone()) {
                    items.push(json!({
                        "label": label,
                        "kind": CompletionItemKind::ENUM_MEMBER,
                        "detail": if err.is_unconditional_floor() {
                            "System failsafe error (unconditional floor)"
                        } else {
                            "System failsafe error (conditional)"
                        },
                    }));
                }
            }
            let current_uri = uri_of(&req.params);
            if let Some(text) = state.buffers.get(current_uri) {
                for decl in declarations(text) {
                    if seen.insert(decl.name.clone()) {
                        items.push(json!({
                            "label": decl.name,
                            "kind": decl.kind.completion_kind(),
                            "detail": declaration_line(text, &decl),
                        }));
                    }
                }
            }
            // Also offer top-level items from other open buffers and the workspace index.
            for (u, source) in &state.buffers {
                if u == current_uri {
                    continue;
                }
                for decl in declarations(source)
                    .into_iter()
                    .filter(|d| d.kind.is_item())
                {
                    if seen.insert(decl.name.clone()) {
                        items.push(json!({
                            "label": decl.name,
                            "kind": decl.kind.completion_kind(),
                            "detail": declaration_line(source, &decl),
                        }));
                    }
                }
            }
            if let Some(root) = &state.root {
                let mut index = state.index.borrow_mut();
                index.refresh(root);
                for (name, hits) in &index.by_name {
                    if let Some(hit) = hits.first() {
                        if seen.insert(name.clone()) {
                            items.push(json!({
                                "label": name,
                                "kind": hit.kind.completion_kind(),
                                "detail": hit.signature.as_ref(),
                            }));
                        }
                    }
                }
            }
            Ok(Value::Array(items))
        }
        "textDocument/hover" => Ok(hover(state, &req.params)),
        "textDocument/definition" => {
            let locations: Vec<Value> = definitions(state, &req.params)
                .into_iter()
                .map(|d| json!({ "uri": d.uri.as_ref(), "range": d.range }))
                .collect();
            Ok(Value::Array(locations))
        }
        "textDocument/references" => Ok(Value::Array(find_references(state, &req.params))),
        "textDocument/foldingRange" => {
            let uri = uri_of(&req.params);
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
            Ok(Value::Array(folding_ranges(text)))
        }
        "textDocument/semanticTokens/full" => {
            let uri = uri_of(&req.params);
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
            let cst = syntax.parse_cst(text);
            let rows = syntax.semantic_tokens(&cst);
            Ok(json!({ "data": encode_semantic_tokens(&rows) }))
        }
        "workspace/symbol" => Ok(Value::Array(workspace_symbols(
            state,
            req.params["query"].as_str().unwrap_or_default(),
        ))),
        "textDocument/documentSymbol" => {
            let uri = req
                .params
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
            let tree = build_item_tree(text);
            let lines = LineIndex::new(text);
            let syms: Vec<Value> = tree
                .items
                .iter()
                .map(|i| {
                    use nitpick_hir::ItemKind;
                    let range = Range::new(position_in(&lines, i.start_byte as usize), position_in(&lines, i.end_byte as usize));
                    // Where the name is written, so that choosing the entry
                    // puts the cursor on the name and not on a comment above it.
                    let selection = if i.name_start_byte < i.name_end_byte {
                        Range::new(position_in(&lines, i.name_start_byte as usize), position_in(&lines, i.name_end_byte as usize))
                    } else {
                        range
                    };
                    let kind = match i.kind {
                        ItemKind::Func | ItemKind::Extern => 12,
                        ItemKind::Struct => 23,
                        ItemKind::Enum => 10,
                        ItemKind::Trait => 11,
                        ItemKind::Impl => 5,
                        ItemKind::Error | ItemKind::Rules | ItemKind::Unit | ItemKind::Macro => 14,
                    };
                    json!({ "name": i.name, "kind": kind, "detail": format!("{:?}", i.kind), "range": range, "selectionRange": selection })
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
            let cfg = match format_config(state) {
                Ok(cfg) => cfg,
                Err(e) => return Response::new_err(req.id.clone(), -32000, e),
            };
            match fmt.format_file(&cst, &cfg) {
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
        "textDocument/rangeFormatting" => {
            let uri = uri_of(&req.params);
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
            let cst = syntax.parse_cst(text);
            let cfg = match format_config(state) {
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
            let mut actions: Vec<CodeActionOrCommand> = fixes
                .into_iter()
                .filter_map(|f| {
                    let edits: Vec<_> = f.edits.into_iter().map(to_lsp_text_edit).collect();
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
            if let Some(bundle) = state.workspace.bundle_for(uri) {
                let analyzer = FailsafeGraphAnalyzer::with_source(uri, text);
                if let Ok(dag) = analyzer.compute_failsafe_dag(&bundle, None) {
                    if !dag.missing_arms.is_empty() {
                        if let Ok(hunks) = analyzer.synthesize_failsafe_arms(&dag, 65) {
                            let edits: Vec<TextEdit> =
                                hunks.into_iter().map(to_lsp_text_edit).collect();
                            if !edits.is_empty() {
                                if let Ok(edit) =
                                    serde_json::from_value(json!({"changes":{(uri): edits}}))
                                {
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
            let uri = req
                .params
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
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
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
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
            let uri = req
                .params
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
                .unwrap_or("");
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
            let range_pos = req
                .params
                .pointer("/fnRange/start")
                .map(|start| json!({ "position": start }));
            let analyzer = BorrowAnalyzer::with_source(text);
            let functions = analyzer.function_names();
            let fn_name = req
                .params
                .get("fnName")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| enclosing_fn_name(text, &req.params))
                .or_else(|| range_pos.as_ref().and_then(|p| enclosing_fn_name(text, p)))
                .or_else(|| functions.iter().find(|n| n.as_str() == "main").cloned())
                .or_else(|| functions.first().cloned())
                .unwrap_or_else(|| "main".to_owned());
            match analyzer.compute_borrow_swimlanes(&empty_bundle(), uri, &fn_name) {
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
            let rule_filter = req.params.get("ruleName").and_then(Value::as_str);
            let cst = syntax.parse_cst(text);
            match LimitRuleAnalyzer::from_source(text).analyze_rules_sync(&cst, &empty_bundle()) {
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
            let text = state.buffers.get(uri).map(String::as_str).unwrap_or("");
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
            let Some(root) = state.root.as_deref() else {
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
            let pkg_svc = PackageResolverService::new(root);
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
    let mut state = LspState {
        root: workspace_root(&init_params),
        workspace,
        ..LspState::default()
    };
    // Compiler diagnostics need a folder to compile in and can be switched off
    // by the client: `initializationOptions: { "compilerDiagnostics": false }`.
    let compile_on_save = init_params
        .pointer("/initializationOptions/compilerDiagnostics")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let _parsed: Result<InitializeParams, _> = serde_json::from_value(init_params);
    let sender = connection.sender.clone();
    let client = ClientSink::new(move |message| sender.send(message).map_err(|e| e.to_string()));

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
                let method = notif.method.clone();
                let changed = matches!(
                    method.as_str(),
                    "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didClose"
                );
                handle_notification(&mut state, notif);
                let Some(uri) = uri else {
                    continue;
                };
                if changed {
                    let text = state.buffers.get(&uri).map(String::as_str);
                    state
                        .workspace
                        .document_changed(&client, &uri, text, version)?;
                }
                // The compiler reads the file as last opened or saved, with
                // every other open document's unsaved text laid over the disk.
                let compiles = matches!(
                    method.as_str(),
                    "textDocument/didOpen" | "textDocument/didSave"
                );
                if let Some(root) = state
                    .root
                    .as_deref()
                    .filter(|_| compiles && compile_on_save)
                {
                    state.workspace.compile_in_background(&client, root, &uri);
                }
            }
            Message::Response(_) => {}
        }
    }
    Ok(())
}

/// The folder the client opened. Compiling copies its `.npk` files, so the
/// filesystem root and the home folder itself are never taken as a workspace.
fn workspace_root(init_params: &Value) -> Option<PathBuf> {
    let from_uri = |pointer: &str| {
        init_params
            .pointer(pointer)
            .and_then(Value::as_str)
            .and_then(file_uri_to_path)
    };
    let root = from_uri("/workspaceFolders/0/uri")
        .or_else(|| from_uri("/rootUri"))
        .or_else(|| {
            init_params
                .pointer("/rootPath")
                .and_then(Value::as_str)
                .map(PathBuf::from)
        })?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let too_wide = root.parent().is_none() || home.as_deref() == Some(root.as_path());
    (root.is_dir() && !too_wide).then_some(root)
}

fn handle_notification(state: &mut LspState, notif: Notification) {
    match notif.method.as_str() {
        "workspace/didChangeWatchedFiles" => {
            for change in notif.params["changes"].as_array().into_iter().flatten() {
                if let Some(uri) = change["uri"].as_str() {
                    state.index.get_mut().invalidate(uri);
                }
            }
        }
        "textDocument/didSave" => state.index.get_mut().invalidate(uri_of(&notif.params)),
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
                state.index.get_mut().invalidate(uri);
            }
        }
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
    fn hover_explains_operators_and_numbers_and_stays_out_of_prose() {
        let mut state = LspState::default();
        let uri = "file:///ws/a.npk";
        let text = "mod:a;\n// see twice and ?! below\nfunc:scale = int32(int32:value) {\n    string:s = \"twice ?! pass\";\n    int32:total = twice(value) ?! EBoom;\n    tryte:t = 1T01t;\n    pass total +% unknown_name;\n};\nfunc:twice = int32(int32:n) { pass n + n; };\n";
        state.buffers.insert(uri.to_owned(), text.to_owned());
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
        // A declared name still shows its declaration, a keyword its section.
        assert!(shown(4, "twice").contains("func:twice = int32(int32:n)"));
        assert!(!shown(6, "pass").is_empty());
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
    fn names_inside_a_template_interpolation_are_code_and_comment_ends_are_prose() {
        let mut state = LspState::default();
        let uri = "file:///ws/t.npk";
        let text = "mod:t;\nfunc:twice = int32(int32:n) { pass n + n; };\nfunc:show = string(int32:count) {\n    // twice\n    pass `twice is &{twice(count) +% 1i32} here`;\n};\n";
        state.buffers.insert(uri.to_owned(), text.to_owned());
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
        ends_in_a_name.buffers.insert(
            bare.to_owned(),
            "func:twice = int32() { pass 2i32; };\ntwice".to_owned(),
        );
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

    #[test]
    fn finds_definitions_completes_names_and_hovers_declarations() {
        let mut state = LspState::default();
        let uri = "file:///ws/a.npk";
        let other = "file:///ws/b.npk";
        state.buffers.insert(
            uri.to_owned(),
            "mod:a;\nfunc:scale = int32(int32:value) {\n    int32:total = raw twice(value);\n    pass total;\n};\n"
                .to_owned(),
        );
        state.buffers.insert(
            other.to_owned(),
            "mod:b;\npub func:twice = int32(int32:n) never fails { pass n + n; };\n".to_owned(),
        );
        let at = |id, method, line, character| {
            handle_request_sync(
                &state,
                &make_test_request(
                    id,
                    method,
                    json!({"textDocument":{"uri":uri},"position":{"line":line,"character":character}}),
                ),
            )
            .result
            .unwrap_or_default()
        };
        // `total` in `pass total;` goes to its declaration one line up.
        let local = at(1, "textDocument/definition", 3, 10);
        assert_eq!(local[0]["uri"], uri);
        assert_eq!(
            local[0]["range"]["start"],
            json!({"line": 2, "character": 10})
        );
        // `twice` is declared in the other open document.
        let imported = at(2, "textDocument/definition", 2, 24);
        assert_eq!(imported[0]["uri"], other);
        assert_eq!(
            imported[0]["range"]["start"],
            json!({"line": 1, "character": 9})
        );
        // A keyword has no declaration.
        assert_eq!(at(3, "textDocument/definition", 3, 5), json!([]));

        let hover = at(4, "textDocument/hover", 2, 24);
        assert!(hover["contents"]["value"]
            .as_str()
            .is_some_and(|v| v.contains("pub func:twice = int32(int32:n)")));

        let labels: Vec<String> = at(5, "textDocument/completion", 3, 4)
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|i| i["label"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        // 170 keywords + 22 system failsafe errors + 4 local decls + 2 items from `b.npk`.
        assert_eq!(labels.len(), 170 + 22 + 4 + 2);
        for name in ["a", "scale", "value", "total", "twice", "DivByZero"] {
            assert!(labels.iter().any(|l| l == name), "{name} missing");
        }
    }

    #[test]
    fn workspace_search_and_navigation_agree_with_unsaved_buffers() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("other file.npk");
        let other = path_to_file_uri(&path);
        let mut state = LspState {
            root: Some(temp.path().to_owned()),
            ..LspState::default()
        };
        let uri = "untitled:program";
        state.buffers.insert(uri.into(), "raw twice(1i32)".into());
        let params = json!({"textDocument": {"uri": uri}, "position": {"line": 0, "character": 6}});
        let write = |name| {
            std::fs::write(
                &path,
                format!("pub func:{name} = int32(int32:n) {{ pass n + n; }};"),
            )
        };
        write("twice")?;
        assert_eq!(definitions(&state, &params)[0].uri.as_ref(), other);
        assert_eq!(workspace_symbols(&state, "WIC")[0]["name"], "twice");
        assert!(workspace_symbols(&state, "n").is_empty());

        // The on-disk declaration must disappear when the editor renames it.
        state
            .buffers
            .insert(other.clone(), "func:newName = int32() {};".into());
        assert!(definitions(&state, &params).is_empty());
        assert!(workspace_symbols(&state, "twice").is_empty());
        assert_eq!(workspace_symbols(&state, "new")[0]["name"], "newName");
        handle_notification(
            &mut state,
            Notification::new(
                "textDocument/didClose".into(),
                json!({"textDocument": {"uri": other}}),
            ),
        );
        assert_eq!(definitions(&state, &params).len(), 1);
        write("three")?;
        handle_notification(
            &mut state,
            Notification::new(
                "workspace/didChangeWatchedFiles".into(),
                json!({"changes": [{"uri": other, "type": 2}]}),
            ),
        );
        assert!(definitions(&state, &params).is_empty());
        assert_eq!(workspace_symbols(&state, "three").len(), 1);
        Ok(())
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
        // 170 keywords + 22 system failsafe errors + 2 items from the open buffer (`a`, `main`).
        assert_eq!(items, 170 + 22 + 2);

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

    #[test]
    fn a_large_dot_folder_does_not_use_up_the_scan() -> Result<(), Box<dyn std::error::Error>> {
        // `.venv` sorts before `src`, and every entry seen counts against
        // the budget: walked first, it left nothing for the project.
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let venv = root.join(".venv").join("lib");
        std::fs::create_dir_all(&venv)?;
        for i in 0..4_100 {
            std::fs::write(venv.join(format!("m{i}.py")), "")?;
        }
        std::fs::create_dir_all(root.join(".cache").join("deep"))?;
        std::fs::write(root.join(".cache").join("deep").join("old.npk"), "")?;
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(
            root.join("src").join("x.npk"),
            "func:twice = int32() { pass 2i32; };\n",
        )?;
        let mut seen = Vec::new();
        scan_workspace(root, &mut 4_000, &mut |path| seen.push(path.to_path_buf()));
        assert_eq!(seen, vec![root.join("src").join("x.npk")]);
        Ok(())
    }
}
