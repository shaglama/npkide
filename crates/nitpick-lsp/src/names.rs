//! What the client asks about names, answered from the declarations of the
//! whole project with the text of the open documents laid over it.

use std::ops::Range as Bytes;
use std::path::{Path, PathBuf};

use lsp_types::{CompletionItemKind, Range, SymbolKind};
use nitpick_names::{Candidate, Coloured, Editor, Entry, Kind, Place};
use nitpick_syntax::{highlights, LineIndex};
use serde_json::{json, Value};

use crate::{document_path, offset_in, position_in, uri_of, LspState};

/// The LSP error for a request that was understood and cannot be done. An
/// editor shows its message.
const REQUEST_FAILED: i32 = -32803;

/// The most answers to one search of the workspace. A client asks again as
/// more of the name is typed.
const MAX_FOUND: usize = 250;

/// The place a request is about.
struct Asked<'a> {
    path: PathBuf,
    text: &'a str,
    offset: usize,
    /// The folders whose files are looked through for it.
    folders: Vec<PathBuf>,
}

impl LspState {
    fn asked(&self, params: &Value) -> Option<Asked<'_>> {
        let path = document_path(uri_of(params));
        let text = self.open.text(&path)?;
        Some(Asked {
            offset: offset_in(text, params)?,
            folders: self.folders_around(&path),
            path,
            text,
        })
    }

    fn editor<'a>(&'a self, folders: &'a [PathBuf]) -> Editor<'a> {
        Editor::new(&self.store, &self.open, folders)
    }

    /// The client's own spelling of a file's URI, when it has the file open.
    fn uri_for(&self, path: &Path) -> String {
        let open = self.uris.get(path).cloned();
        open.unwrap_or_else(|| crate::workspace::path_to_file_uri(path))
    }

    fn locations(&self, editor: &Editor<'_>, places: &[Place]) -> Vec<Value> {
        ranges(editor, places)
            .into_iter()
            .zip(places)
            .filter_map(|(range, place)| {
                Some(json!({"uri": self.uri_for(&place.path), "range": range?}))
            })
            .collect()
    }
}

fn range_in(lines: &LineIndex<'_>, span: &Bytes<usize>) -> Range {
    Range::new(position_in(lines, span.start), position_in(lines, span.end))
}

/// Each place as the client counts it. The lines of a file are counted once
/// for all the places in it.
fn ranges(editor: &Editor<'_>, places: &[Place]) -> Vec<Option<Range>> {
    let mut order: Vec<usize> = (0..places.len()).collect();
    order.sort_by_key(|&i| &places[i].path);
    let mut found = vec![None; places.len()];
    for in_file in order.chunk_by(|&a, &b| places[a].path == places[b].path) {
        editor.with_text(&places[in_file[0]].path, |text| {
            let lines = LineIndex::new(text);
            for &i in in_file {
                found[i] = Some(range_in(&lines, &places[i].span));
            }
        });
    }
    found
}

pub(crate) fn definition(state: &LspState, params: &Value) -> Vec<Value> {
    let Some(at) = state.asked(params) else {
        return Vec::new();
    };
    let editor = state.editor(&at.folders);
    state.locations(&editor, &editor.definition(&at.path, at.offset))
}

pub(crate) fn references(state: &LspState, params: &Value) -> Vec<Value> {
    let Some(at) = state.asked(params) else {
        return Vec::new();
    };
    let editor = state.editor(&at.folders);
    let declarations = params
        .pointer("/context/includeDeclaration")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let places = editor.references(&at.path, at.offset, declarations);
    state.locations(&editor, &places)
}

pub(crate) fn highlight(state: &LspState, params: &Value) -> Vec<Value> {
    const READ: u32 = 2;
    const WRITE: u32 = 3;
    let Some(at) = state.asked(params) else {
        return Vec::new();
    };
    let lines = LineIndex::new(at.text);
    let found = state.editor(&at.folders).highlights(&at.path, at.offset);
    found
        .into_iter()
        .map(|(span, written)| {
            let kind = if written { WRITE } else { READ };
            json!({"range": range_in(&lines, &span), "kind": kind})
        })
        .collect()
}

/// The name that a rename would change, so that the client can offer it.
pub(crate) fn prepare_rename(state: &LspState, params: &Value) -> Result<Value, (i32, String)> {
    let Some(at) = state.asked(params) else {
        return Ok(Value::Null);
    };
    let span = state
        .editor(&at.folders)
        .rename_span(&at.path, at.offset)
        .map_err(|why| (REQUEST_FAILED, why))?;
    let range = range_in(&LineIndex::new(at.text), &span);
    Ok(json!({"range": range, "placeholder": at.text[span]}))
}

pub(crate) fn rename(state: &LspState, params: &Value) -> Result<Value, (i32, String)> {
    let Some(at) = state.asked(params) else {
        return Ok(Value::Null);
    };
    let new = params["newName"].as_str().unwrap_or_default();
    let editor = state.editor(&at.folders);
    let places = editor
        .rename(&at.path, at.offset, new)
        .map_err(|why| (REQUEST_FAILED, why))?;
    let mut changes = serde_json::Map::new();
    for (range, place) in ranges(&editor, &places).into_iter().zip(&places) {
        let edits = changes
            .entry(state.uri_for(&place.path))
            .or_insert_with(|| json!([]));
        if let Some(edits) = edits.as_array_mut() {
            edits.push(json!({"range": range, "newText": new}));
        }
    }
    Ok(json!({ "changes": changes }))
}

pub(crate) fn workspace_symbols(state: &LspState, query: &str) -> Vec<Value> {
    let folders = state.all_folders();
    let editor = state.editor(&folders);
    let found = editor.find(query, MAX_FOUND);
    let places: Vec<Place> = found.iter().map(|f| f.place.clone()).collect();
    let locations = ranges(&editor, &places);
    found
        .into_iter()
        .zip(locations)
        .filter_map(|(f, range)| {
            let mut symbol = json!({
                "name": f.name,
                "kind": symbol_kind(f.kind),
                "location": {"uri": state.uri_for(&f.place.path), "range": range?},
            });
            if let Some(container) = f.container {
                symbol["containerName"] = container.into();
            }
            Some(symbol)
        })
        .collect()
}

pub(crate) fn document_symbols(state: &LspState, params: &Value) -> Vec<Value> {
    fn shown(lines: &LineIndex<'_>, entries: Vec<Entry>) -> Vec<Value> {
        let show = |entry: Entry| {
            json!({
                "name": entry.name,
                "detail": entry.detail,
                "kind": symbol_kind(entry.kind),
                "range": range_in(lines, &entry.span),
                // Choosing the entry puts the cursor on the name, not on a
                // comment above it.
                "selectionRange": range_in(lines, &entry.name_span),
                "children": shown(lines, entry.children),
            })
        };
        entries.into_iter().map(show).collect()
    }
    let path = document_path(uri_of(params));
    let Some(text) = state.open.text(&path) else {
        return Vec::new();
    };
    shown(&LineIndex::new(text), state.editor(&[]).outline(&path))
}

pub(crate) fn completion(state: &LspState, params: &Value) -> Value {
    let Some(at) = state.asked(params) else {
        return json!({"isIncomplete": false, "items": []});
    };
    let lines = LineIndex::new(at.text);
    let done = state.editor(&at.folders).complete(&at.path, at.offset);
    let typed = range_in(&lines, &done.typed);
    let written = at.text[done.typed].to_lowercase();
    let item = |c: Candidate| {
        // What goes on from the typed letters comes before what only has
        // them, and then what is nearest to the cursor.
        let apart = !c.label.to_lowercase().starts_with(&written);
        let mut item = json!({
            "label": c.label,
            "kind": completion_kind(c.kind),
            "sortText": format!("{}{}", u8::from(apart), c.rank),
            "textEdit": {"range": typed, "newText": c.insert.as_ref().unwrap_or(&c.label)},
        });
        if !c.detail.is_empty() {
            item["detail"] = c.detail.into();
        }
        if let Some(comment) = c.comment {
            item["documentation"] = comment.into();
        }
        if let Some((at, import)) = c.import {
            let place = position_in(&lines, at);
            item["additionalTextEdits"] =
                json!([{"range": Range::new(place, place), "newText": import}]);
        }
        item
    };
    let items: Vec<Value> = done.candidates.into_iter().map(item).collect();
    json!({"isIncomplete": done.incomplete, "items": items})
}

pub(crate) fn signature_help(state: &LspState, params: &Value) -> Value {
    let Some(at) = state.asked(params) else {
        return Value::Null;
    };
    let Some(call) = state.editor(&at.folders).signature(&at.path, at.offset) else {
        return Value::Null;
    };
    let units = |end: usize| call.label[..end].encode_utf16().count();
    let parameters: Vec<Value> = call
        .parameters
        .iter()
        .map(|p| match state.client.label_offsets {
            true => json!({"label": [units(p.start), units(p.end)]}),
            false => json!({"label": call.label[p.clone()]}),
        })
        .collect();
    let mut signature = json!({"label": call.label, "parameters": parameters});
    if let Some(comment) = call.comment {
        signature["documentation"] = comment.into();
    }
    json!({"signatures": [signature], "activeSignature": 0, "activeParameter": call.active})
}

/// What is known about the name at a place, for a hover.
pub(crate) fn hover(state: &LspState, params: &Value) -> Option<Value> {
    let at = state.asked(params)?;
    let found = state.editor(&at.folders).describe(&at.path, at.offset)?;
    let mut parts = vec![format!("```nitpick\n{}\n```", found.code)];
    parts.extend(found.note.as_deref().map(as_prose));
    parts.extend(found.comment.as_deref().map(as_prose));
    Some(json!({
        "contents": {"kind": "markdown", "value": parts.join("\n\n")},
        "range": range_in(&LineIndex::new(at.text), &found.span),
    }))
}

/// Markdown takes `Box<T>` for a tag and leaves out the `<T>`.
fn as_prose(text: &str) -> String {
    let mut in_code = false;
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        in_code ^= c == '`';
        if c == '<' && !in_code {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub(crate) const TOKEN_TYPES: &[&str] = &[
    "keyword",
    "operator",
    "number",
    "string",
    "invalid",
    "namespace",
    "function",
    "method",
    "struct",
    "enum",
    "enumMember",
    "interface",
    "type",
    "typeParameter",
    "property",
    "variable",
    "parameter",
    "macro",
    "label",
];

pub(crate) const TOKEN_MODIFIERS: &[&str] = &[
    "wildMemory",
    "fixedBinding",
    "limitGuarded",
    "neverFails",
    "trappingSite",
    "declaration",
    "readonly",
    "defaultLibrary",
];

/// Every token of a document with what it is, five numbers for each. A name
/// that nothing is known about is left to the client's own highlighting.
pub(crate) fn semantic_tokens(state: &LspState, params: &Value) -> Vec<u32> {
    let path = document_path(uri_of(params));
    let Some(text) = state.open.text(&path) else {
        return Vec::new();
    };
    let folders = state.folders_around(&path);
    let mut names = state.editor(&folders).colours(&path).into_iter().peekable();
    let lines = LineIndex::new(text);
    let number = |i: usize| u32::try_from(i).unwrap_or(u32::MAX);
    let mut data = Vec::new();
    let mut before = (0u32, 0u32);
    for mut token in highlights(text) {
        if token.token_type == "variable" {
            while names.next_if(|n| n.span.start < token.span.start).is_some() {}
            let Some(name) = names.next_if(|n| n.span == token.span) else {
                continue;
            };
            token.token_type = token_type(name.kind);
            token.modifiers.extend(name_modifiers(&name));
        }
        let Some(kind) = TOKEN_TYPES.iter().position(|t| *t == token.token_type) else {
            continue;
        };
        let bits = TOKEN_MODIFIERS
            .iter()
            .enumerate()
            .filter(|(_, m)| token.modifiers.contains(m))
            .fold(0u32, |bits, (i, _)| bits | 1 << i);
        let (line, column) = lines.position_utf16(token.span.start);
        let across = if line == before.0 { before.1 } else { 0 };
        let length = text[token.span].encode_utf16().count();
        data.extend([
            line - before.0,
            column - across,
            number(length),
            number(kind),
            bits,
        ]);
        before = (line, column);
    }
    data
}

fn name_modifiers(name: &Coloured) -> impl Iterator<Item = &'static str> {
    [
        name.declared.then_some("declaration"),
        (name.kind == Kind::Constant).then_some("readonly"),
        name.language.then_some("defaultLibrary"),
    ]
    .into_iter()
    .flatten()
}

fn token_type(kind: Kind) -> &'static str {
    match kind {
        Kind::Module | Kind::File | Kind::Folder => "namespace",
        Kind::Function => "function",
        Kind::Method => "method",
        Kind::Struct => "struct",
        Kind::Enum => "enum",
        Kind::Variant | Kind::Error => "enumMember",
        Kind::Trait => "interface",
        Kind::Impl | Kind::Rules | Kind::Unit | Kind::Type => "type",
        Kind::Macro => "macro",
        Kind::TypeParameter => "typeParameter",
        Kind::Field => "property",
        Kind::Constant | Kind::Variable => "variable",
        Kind::Parameter => "parameter",
        Kind::Label => "label",
        Kind::Keyword => "keyword",
    }
}

fn symbol_kind(kind: Kind) -> SymbolKind {
    match kind {
        Kind::Module => SymbolKind::MODULE,
        Kind::File | Kind::Folder => SymbolKind::FILE,
        Kind::Function => SymbolKind::FUNCTION,
        Kind::Method => SymbolKind::METHOD,
        Kind::Struct => SymbolKind::STRUCT,
        Kind::Enum => SymbolKind::ENUM,
        Kind::Variant => SymbolKind::ENUM_MEMBER,
        Kind::Trait => SymbolKind::INTERFACE,
        Kind::Impl | Kind::Type => SymbolKind::CLASS,
        Kind::Error | Kind::Rules | Kind::Unit | Kind::Macro | Kind::Constant => {
            SymbolKind::CONSTANT
        }
        Kind::TypeParameter => SymbolKind::TYPE_PARAMETER,
        Kind::Field => SymbolKind::FIELD,
        Kind::Variable | Kind::Parameter | Kind::Label | Kind::Keyword => SymbolKind::VARIABLE,
    }
}

fn completion_kind(kind: Kind) -> CompletionItemKind {
    match kind {
        Kind::Module => CompletionItemKind::MODULE,
        Kind::Function | Kind::Macro => CompletionItemKind::FUNCTION,
        Kind::Method => CompletionItemKind::METHOD,
        Kind::Struct => CompletionItemKind::STRUCT,
        Kind::Enum => CompletionItemKind::ENUM,
        Kind::Variant | Kind::Error => CompletionItemKind::ENUM_MEMBER,
        Kind::Trait => CompletionItemKind::INTERFACE,
        Kind::Impl | Kind::Type | Kind::Rules => CompletionItemKind::CLASS,
        Kind::Unit => CompletionItemKind::UNIT,
        Kind::TypeParameter => CompletionItemKind::TYPE_PARAMETER,
        Kind::Field => CompletionItemKind::FIELD,
        Kind::Constant => CompletionItemKind::CONSTANT,
        Kind::Variable | Kind::Parameter => CompletionItemKind::VARIABLE,
        Kind::Label => CompletionItemKind::REFERENCE,
        Kind::Keyword => CompletionItemKind::KEYWORD,
        Kind::File => CompletionItemKind::FILE,
        Kind::Folder => CompletionItemKind::FOLDER,
    }
}
