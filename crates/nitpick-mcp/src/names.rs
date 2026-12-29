//! What the workbench asks about names: the questions its editor has about the
//! text in its window, answered from the declarations of the whole project.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use nitpick_names::{
    normalise, Candidate, Description, Editor, Entry, FileEdit, OpenFiles, Place, Span, Store,
};
use nitpick_proto::domain::CodeFix;
use nitpick_syntax::LineIndex;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::transport::AppState;

/// The project's files as they were last read, kept from one question to the
/// next.
#[derive(Debug, Default)]
pub struct Names {
    store: Store,
    /// The files of the window that asked last: most questions are about the
    /// same text as the one before.
    open: Mutex<OpenFiles>,
}

impl Names {
    /// A file was written through the workbench.
    pub fn forget(&self, path: &Path) {
        self.store.forget(path);
    }
}

/// The texts in a workbench window: the file it shows, and the other Nitpick
/// files it has unsaved changes of.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Window {
    /// Empty when the window shows no Nitpick file.
    #[serde(default)]
    rel_path: String,
    #[serde(default)]
    pub(crate) content: String,
    #[serde(default)]
    module_drafts: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NamesReq {
    #[serde(flatten)]
    window: Window,
    /// One-based line and one-based UTF-16 column, as the editor counts.
    #[serde(default)]
    line: u32,
    #[serde(default)]
    col: u32,
    #[serde(flatten)]
    question: Question,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "ask", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Question {
    /// What can be written at the cursor. `trigger` is the character whose
    /// typing made the editor ask by itself.
    Completion {
        #[serde(default)]
        trigger: Option<String>,
    },
    /// How the function whose arguments are being written is called.
    Signature,
    Definition,
    /// Every place that uses the name, and the one that declares it.
    References,
    /// The places in this file only.
    Highlights,
    /// The part of the text a rename would change.
    Renameable,
    Rename {
        new_name: String,
    },
    Outline,
    /// What each name of the file is.
    Colours,
    /// Declarations anywhere in the project.
    Find {
        query: String,
    },
}

/// The most answers to one search of the project.
const MAX_FOUND: usize = 200;

/// The longest part of a source line that is shown beside a place.
const MAX_LINE: usize = 300;

/// A window's texts laid over the project's files.
pub(crate) struct Asked {
    names: Arc<Names>,
    root: PathBuf,
    open: OpenFiles,
    path: PathBuf,
}

impl Window {
    pub(crate) fn new(
        rel_path: &str,
        content: &str,
        module_drafts: &BTreeMap<String, String>,
    ) -> Self {
        Self {
            rel_path: rel_path.to_owned(),
            content: content.to_owned(),
            module_drafts: module_drafts.clone(),
        }
    }
}

impl Asked {
    /// Nothing when a path is not that of a Nitpick file in the workspace.
    pub(crate) fn new(state: &AppState, window: Window) -> Option<Self> {
        let resolve = |rel: &str| {
            let path = state.wb.resolve(rel).ok()?;
            rel.ends_with(".npk").then(|| normalise(&path))
        };
        let mut texts = state.wb.unsaved_buffers();
        texts.retain(|rel, _| rel.ends_with(".npk"));
        texts.extend(window.module_drafts);
        let mut path = PathBuf::new();
        if !window.rel_path.is_empty() {
            path = resolve(&window.rel_path)?;
            texts.insert(window.rel_path, window.content);
        }
        let mut files = Vec::with_capacity(texts.len());
        for (rel, text) in texts {
            files.push((resolve(&rel)?, text));
        }
        let open = {
            let mut last = state
                .names
                .open
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *last = last.now(files);
            last.clone()
        };
        Some(Self {
            names: Arc::clone(&state.names),
            root: state.wb.workspace_root().to_path_buf(),
            open,
            path,
        })
    }

    fn editor(&self) -> Editor<'_> {
        Editor::new(
            &self.names.store,
            &self.open,
            std::slice::from_ref(&self.root),
        )
    }

    pub(crate) fn plan_file_moves(
        &self,
        moved: &BTreeMap<PathBuf, PathBuf>,
    ) -> BTreeMap<PathBuf, Vec<FileEdit>> {
        self.editor().plan_file_moves(moved)
    }

    pub(crate) fn text_of(&self, path: &Path) -> Option<String> {
        self.editor().with_text(path, str::to_owned)
    }

    /// The path the workbench opens a file by. One outside the workspace,
    /// which it does not open, keeps its full path.
    fn shown(&self, path: &Path) -> String {
        let short = path.strip_prefix(&self.root).unwrap_or(path);
        short.display().to_string()
    }

    fn places(&self, places: &[Place]) -> Value {
        let read = self.editor().at_each(
            places,
            |text, lines, span| json!({"range": range(lines, span), "line": line_at(text, span)}),
        );
        let shown = places.iter().zip(read).filter_map(|(place, read)| {
            let mut read = read?;
            read["relPath"] = self.shown(&place.path).into();
            Some(read)
        });
        json!({"places": shown.collect::<Vec<_>>()})
    }

    fn completion(&self, lines: &LineIndex<'_>, offset: usize, trigger: Option<&str>) -> Value {
        let done = match trigger {
            Some(trigger) => self.editor().complete_after(&self.path, offset, trigger),
            None => self.editor().complete(&self.path, offset),
        };
        let written = self.open.text(&self.path).unwrap_or_default();
        let written = written[done.typed.clone()].to_lowercase();
        let candidate = |c: Candidate| {
            // What goes on from the typed letters comes before what only has
            // them, and then what is nearest to the cursor.
            let apart = !c.label.to_lowercase().starts_with(&written);
            let import = c
                .import
                .map(|(at, text)| json!({"range": range(lines, &(at..at)), "newText": text}));
            json!({
                "label": c.label,
                "kind": c.kind,
                "detail": c.detail,
                "comment": c.comment,
                "insert": c.insert,
                "sort": format!("{}{}", u8::from(apart), c.rank),
                "import": import,
            })
        };
        json!({
            "range": range(lines, &done.typed),
            "incomplete": done.incomplete,
            "candidates": done.candidates.into_iter().map(candidate).collect::<Vec<_>>(),
        })
    }

    fn signature(&self, offset: usize) -> Value {
        let Some(call) = self.editor().signature(&self.path, offset) else {
            return Value::Null;
        };
        let units = |end: usize| call.label[..end].encode_utf16().count();
        let parameters = call.parameters.iter();
        json!({
            "label": call.label,
            // UTF-16 offsets into the label.
            "parameters": parameters.map(|p| [units(p.start), units(p.end)]).collect::<Vec<_>>(),
            "active": call.active,
            "comment": call.comment,
        })
    }

    fn rename(&self, offset: usize, new: &str) -> Value {
        let editor = self.editor();
        let places = match editor.rename(&self.path, offset, new) {
            Ok(places) => places,
            Err(why) => return json!({"refused": why}),
        };
        let edits = editor.at_each(
            &places,
            |_, lines, span| json!({"range": range(lines, span), "newText": new}),
        );
        let mut files: BTreeMap<&Path, Vec<Value>> = BTreeMap::new();
        for (place, edit) in places.iter().zip(edits) {
            // All of the places are changed or none of them.
            let Some(edit) = edit else {
                let path = self.shown(&place.path);
                return json!({"refused": format!("{path} cannot be read any more.")});
            };
            files.entry(&place.path).or_default().push(edit);
        }
        let files = files
            .into_iter()
            .map(|(path, edits)| json!({"relPath": self.shown(path), "edits": edits}));
        json!({"files": files.collect::<Vec<_>>()})
    }

    fn find(&self, query: &str) -> Value {
        let editor = self.editor();
        let mut found = editor.find(query, MAX_FOUND + 1);
        let more = found.len() > MAX_FOUND;
        found.truncate(MAX_FOUND);
        let places: Vec<Place> = found.iter().map(|f| f.place.clone()).collect();
        let ranges = editor.at_each(&places, |_, lines, span| range(lines, span));
        let shown = found.into_iter().zip(ranges).filter_map(|(f, range)| {
            Some(json!({
                "name": f.name,
                "kind": f.kind,
                "container": f.container,
                "relPath": self.shown(&f.place.path),
                "range": range?,
            }))
        });
        json!({"found": shown.collect::<Vec<_>>(), "more": more})
    }

    fn answer(&self, line: u32, col: u32, question: &Question) -> Value {
        let text = self.open.text(&self.path).unwrap_or_default();
        let lines = LineIndex::new(text);
        let offset = lines.offset_utf16(line.saturating_sub(1), col.saturating_sub(1));
        let editor = self.editor();
        match question {
            Question::Completion { trigger } => self.completion(&lines, offset, trigger.as_deref()),
            Question::Signature => self.signature(offset),
            Question::Definition => self.places(&editor.definition(&self.path, offset)),
            Question::References => self.places(&editor.references(&self.path, offset, true)),
            Question::Highlights => {
                let found = editor.highlights(&self.path, offset).into_iter();
                let shown = found.map(
                    |(span, written)| json!({"range": range(&lines, &span), "written": written}),
                );
                json!({"highlights": shown.collect::<Vec<_>>()})
            }
            Question::Renameable => match editor.rename_span(&self.path, offset) {
                Ok(span) => json!({"range": range(&lines, &span), "name": text[span]}),
                Err(why) => json!({"refused": why}),
            },
            Question::Rename { new_name } => self.rename(offset, new_name),
            Question::Outline => {
                json!({"outline": outline(&lines, editor.outline(&self.path))})
            }
            Question::Colours => {
                let names = editor.colours(&self.path).into_iter().map(|name| {
                    let (line, col) = lines.line_col(name.span.start);
                    let length = text[name.span].encode_utf16().count();
                    json!([line, col, length, name.kind, name.declared, name.language])
                });
                json!({"colours": names.collect::<Vec<_>>()})
            }
            Question::Find { query } => self.find(query),
        }
    }

    /// What is known about the name at a place.
    pub(crate) fn describe(&self, offset: usize) -> Option<Description> {
        self.editor().describe(&self.path, offset)
    }

    /// The fixes for calls whose result is left over.
    fn unused_results(&self) -> Vec<CodeFix> {
        self.editor().unused_results(&self.path)
    }
}

/// The quick fixes that depend on how what a file calls is declared.
pub(crate) async fn fixes_by_name(state: &AppState, window: Window) -> Vec<CodeFix> {
    let state = state.clone();
    let found = tokio::task::spawn_blocking(move || {
        Asked::new(&state, window).map(|asked| asked.unused_results())
    });
    found.await.ok().flatten().unwrap_or_default()
}

fn outline(lines: &LineIndex<'_>, entries: Vec<Entry>) -> Vec<Value> {
    let shown = |entry: Entry| {
        json!({
            "name": entry.name,
            "detail": entry.detail,
            "kind": entry.kind,
            "range": range(lines, &entry.span),
            "nameRange": range(lines, &entry.name_span),
            "children": outline(lines, entry.children),
        })
    };
    entries.into_iter().map(shown).collect()
}

/// One-based lines and one-based UTF-16 columns, as the editor counts.
pub(crate) fn range(lines: &LineIndex<'_>, span: &Span) -> Value {
    let (start_line, start_col) = lines.line_col(span.start);
    let (end_line, end_col) = lines.line_col(span.end);
    json!({"startLine": start_line, "startCol": start_col, "endLine": end_line, "endCol": end_col})
}

/// The line of source a place is on.
fn line_at<'a>(text: &'a str, span: &Span) -> &'a str {
    let start = text[..span.start].rfind('\n').map_or(0, |at| at + 1);
    let line = text[start..].lines().next().unwrap_or_default();
    match line.char_indices().nth(MAX_LINE) {
        Some((end, _)) => &line[..end],
        None => line,
    }
}

pub(crate) async fn api_names(
    State(state): State<AppState>,
    Json(req): Json<NamesReq>,
) -> Response {
    let Some(asked) = Asked::new(&state, req.window) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Expected a workspace .npk file"})),
        )
            .into_response();
    };
    let (line, col, question) = (req.line, req.col, req.question);
    match tokio::task::spawn_blocking(move || asked.answer(line, col, &question)).await {
        Ok(answer) => Json(answer).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": format!("the names could not be read: {e}")})),
        )
            .into_response(),
    }
}
