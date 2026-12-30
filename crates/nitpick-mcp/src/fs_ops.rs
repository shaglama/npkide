//! Workbench-only filesystem operations (create folder, rename/move, delete).
//!
//! All routes here live behind the workbench token middleware and are never
//! exposed to MCP clients. Paths are validated against workspace escape,
//! symlinks, `.git`, and `.nitpick`.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use nitpick_names::{apply_edits, normalise, FileEdit};
use nitpick_syntax::LineIndex;
use nitpick_wb_ipc::sha256_hex;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::names::{self, Asked, Window};
use crate::transport::AppState;

fn fail(status: StatusCode, error: impl Into<String>) -> Response {
    (status, Json(json!({ "error": error.into() }))).into_response()
}

fn rel_string(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    Some(rel.to_string_lossy().replace('\\', "/"))
}

/// Recursively collects regular non-symlink files inside `dir` (without
/// following symlinks), returning their workspace-relative `/` paths.
fn collect_subtree_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let entries =
        fs::read_dir(dir).map_err(|e| format!("failed to read {}: {e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("failed to inspect {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_subtree_files(root, &path, out)?;
        } else if meta.is_file() {
            if let Some(rel) = rel_string(root, &path) {
                out.push(rel);
            }
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MkdirReq {
    rel_path: String,
}

fn resolve_user_path(state: &AppState, rel_path: &str) -> Result<PathBuf, Response> {
    let target = state
        .wb
        .resolve(rel_path)
        .map_err(|e| fail(StatusCode::BAD_REQUEST, e.to_string()))?;
    if target.starts_with(&state.state_dir) {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            format!("refusing to modify daemon state path {rel_path}"),
        ));
    }
    Ok(target)
}

pub(crate) async fn api_mkdir(
    State(state): State<AppState>,
    Json(req): Json<MkdirReq>,
) -> Response {
    let target = match resolve_user_path(&state, &req.rel_path) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let rel_path = req.rel_path;
    let res = tokio::task::spawn_blocking(move || match fs::symlink_metadata(&target) {
        Ok(_) => Err((StatusCode::CONFLICT, format!("{rel_path} already exists"))),
        Err(e) if e.kind() == ErrorKind::NotFound => fs::create_dir_all(&target)
            .map(|()| rel_path)
            .map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string())),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    })
    .await;
    match res {
        Ok(Ok(rel_path)) => Json(json!({ "ok": true, "relPath": rel_path })).into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeleteReq {
    rel_path: String,
    #[serde(default)]
    recursive: bool,
    /// Only these versions were covered by the confirmation in the page.
    #[serde(default)]
    known_drafts: BTreeMap<String, String>,
}

pub(crate) async fn api_delete(
    State(state): State<AppState>,
    Json(req): Json<DeleteReq>,
) -> Response {
    let target = match resolve_user_path(&state, &req.rel_path) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let root = state.wb.workspace_root().to_path_buf();
    let rel_path = req.rel_path;
    let recursive = req.recursive;
    let state_bg = state.clone();
    let res = tokio::task::spawn_blocking(move || {
        let meta = match fs::symlink_metadata(&target) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err((StatusCode::NOT_FOUND, format!("{rel_path} does not exist")));
            }
            Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
        };
        if meta.file_type().is_symlink() {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("refusing to delete symbolic link {rel_path}"),
            ));
        }
        let mut deleted_files = Vec::new();
        if meta.is_dir() {
            let mut entries = fs::read_dir(&target)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            let has_entries = entries.next().is_some();
            if has_entries && !recursive {
                return Err((
                    StatusCode::CONFLICT,
                    format!("Folder {rel_path} is not empty"),
                ));
            }
            collect_subtree_files(&root, &target, &mut deleted_files)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            fs::remove_dir_all(&target)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        } else {
            deleted_files.push(rel_path.clone());
            fs::remove_file(&target)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }
        for file_rel in &deleted_files {
            state_bg.wb.remove_unsaved_buffer(file_rel);
            if let Some(known) = req.known_drafts.get(file_rel) {
                // A different draft belongs to another window and survives.
                let _ = state_bg.drafts.forget(file_rel, known);
            }
            if file_rel.ends_with(".npk") {
                state_bg.names.forget(&root.join(file_rel));
            }
        }
        Ok((rel_path, deleted_files))
    })
    .await;
    match res {
        Ok(Ok((deleted, files))) => {
            Json(json!({ "ok": true, "deleted": deleted, "files": files })).into_response()
        }
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RenameReq {
    from_rel_path: String,
    to_rel_path: String,
    #[serde(default = "default_true")]
    update_refs: bool,
    #[serde(default)]
    module_drafts: BTreeMap<String, String>,
    /// The unsaved text of each `nitpick.toml`.
    #[serde(default)]
    manifest_drafts: BTreeMap<String, String>,
}

/// A change of one file: its path before and after the move, the text that the
/// edits are for, and the edits.
type Planned = (String, String, String, Vec<FileEdit>);

/// Has the `[build] entry` of each `nitpick.toml` follow the file it names. The
/// second list is of those where it left the folder of its `nitpick.toml`.
fn plan_entries(
    root: &Path,
    state_dir: &Path,
    moved: &BTreeMap<String, String>,
    drafts: &BTreeMap<String, String>,
) -> (Vec<Planned>, Vec<String>) {
    let (mut planned, mut outside) = (Vec::new(), Vec::new());
    let (files, _, _) = crate::transport::list_ws_files(root, state_dir);
    let mut manifests = std::collections::BTreeSet::new();
    for rel in files.into_iter().chain(drafts.keys().cloned()) {
        if let Some(folder) = rel.strip_suffix("nitpick.toml") {
            if folder.is_empty() || folder.ends_with('/') {
                manifests.insert(rel);
            }
        }
    }
    for rel in manifests {
        let Some(folder) = rel.strip_suffix("nitpick.toml") else {
            continue;
        };
        let Some(text) = drafts
            .get(&rel)
            .cloned()
            .or_else(|| fs::read_to_string(root.join(&rel)).ok())
        else {
            continue;
        };
        let Some((entry, span)) = nitpick_hir::manifest_entry(&text) else {
            continue;
        };
        // Never rewrite absolute paths (Unix `/...` or Windows `C:...`).
        if Path::new(&entry).is_absolute()
            || entry.starts_with('/')
            || entry.starts_with('\\')
            || entry.as_bytes().get(1) == Some(&b':')
        {
            continue;
        }
        let entry_unix = entry.replace('\\', "/");
        let Some(named) = rel_string(root, &normalise(&root.join(folder).join(&entry_unix))) else {
            continue;
        };
        let entry_moved = moved.get(&named);
        let manifest_moved = moved.get(&rel);
        if entry_moved.is_none() && manifest_moved.is_none() {
            continue;
        }
        let now = entry_moved.unwrap_or(&named);
        let new_rel = manifest_moved.unwrap_or(&rel).clone();
        let Some(new_folder) = new_rel.strip_suffix("nitpick.toml") else {
            continue;
        };
        let Some(path) = now.strip_prefix(new_folder) else {
            outside.push(new_rel);
            continue;
        };
        let path = if entry.starts_with("./") {
            format!("./{path}")
        } else if entry.starts_with(".\\") {
            format!(".\\{}", path.replace('/', "\\"))
        } else if entry.contains('\\') && !entry.contains('/') {
            path.replace('/', "\\")
        } else {
            path.to_owned()
        };
        if path != entry {
            let new_text = nitpick_hir::manifest_string(&path, &text[span.clone()]);
            planned.push((rel, new_rel, text, vec![FileEdit { span, new_text }]));
        }
    }
    (planned, outside)
}

pub(crate) async fn api_rename(
    State(state): State<AppState>,
    Json(req): Json<RenameReq>,
) -> Response {
    let from = match resolve_user_path(&state, &req.from_rel_path) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let to = match resolve_user_path(&state, &req.to_rel_path) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if req.from_rel_path == req.to_rel_path {
        return fail(
            StatusCode::BAD_REQUEST,
            "Source and destination are the same",
        );
    }

    let root = state.wb.workspace_root().to_path_buf();
    let asked = Asked::new(&state, Window::new("", "", &req.module_drafts));
    let state_bg = state.clone();

    let res = tokio::task::spawn_blocking(move || {
        let from_meta = match fs::symlink_metadata(&from) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err((
                    StatusCode::NOT_FOUND,
                    format!("{} does not exist", req.from_rel_path),
                ));
            }
            Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
        };
        if from_meta.file_type().is_symlink() {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("refusing to move symbolic link {}", req.from_rel_path),
            ));
        }
        match fs::symlink_metadata(&to) {
            Ok(_) => {
                return Err((
                    StatusCode::CONFLICT,
                    format!("{} already exists", req.to_rel_path),
                ));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
        }

        let is_dir = from_meta.is_dir();
        if is_dir
            && req
                .to_rel_path
                .starts_with(&format!("{}/", req.from_rel_path))
        {
            return Err((
                StatusCode::BAD_REQUEST,
                format!(
                    "Cannot move folder {} inside itself ({})",
                    req.from_rel_path, req.to_rel_path
                ),
            ));
        }

        let moved_pairs: Vec<(String, String)> = if is_dir {
            let mut subfiles = Vec::new();
            collect_subtree_files(&root, &from, &mut subfiles)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            let prefix = format!("{}/", req.from_rel_path);
            subfiles
                .into_iter()
                .filter_map(|old_rel| {
                    let suffix = old_rel.strip_prefix(&prefix)?;
                    Some((old_rel.clone(), format!("{}/{suffix}", req.to_rel_path)))
                })
                .collect()
        } else {
            vec![(req.from_rel_path.clone(), req.to_rel_path.clone())]
        };

        // Plan `mod:` header and `use`/`mod:` import updates BEFORE mutating
        // disk so the resolver sees every file at its pre-move path.
        let mut moved_npk: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
        let mut new_to_old_rel: BTreeMap<String, String> = BTreeMap::new();
        for (old_rel, new_rel) in &moved_pairs {
            new_to_old_rel.insert(new_rel.clone(), old_rel.clone());
            if old_rel.ends_with(".npk") && new_rel.ends_with(".npk") {
                moved_npk.insert(
                    normalise(&root.join(old_rel)),
                    normalise(&root.join(new_rel)),
                );
            }
        }

        let mut planned_with_sources: Vec<Planned> = if req.update_refs && !moved_npk.is_empty() {
            if let Some(asked) = &asked {
                let planned = asked.plan_file_moves(&moved_npk);
                let mut items = Vec::with_capacity(planned.len());
                for (post_abs, edits) in planned {
                    let Some(post_rel) = rel_string(&root, &post_abs) else {
                        continue;
                    };
                    let pre_rel = new_to_old_rel
                        .get(&post_rel)
                        .cloned()
                        .unwrap_or_else(|| post_rel.clone());
                    let pre_abs = normalise(&root.join(&pre_rel));
                    let Some(source) = req
                        .module_drafts
                        .get(&pre_rel)
                        .cloned()
                        .or_else(|| asked.text_of(&pre_abs))
                    else {
                        continue;
                    };
                    items.push((pre_rel, post_rel, source, edits));
                }
                items
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        // These still name a file by its old path once it is moved.
        let mut not_updated: Vec<String> = Vec::new();
        if req.update_refs {
            let moved: BTreeMap<String, String> = moved_pairs.iter().cloned().collect();
            let (entries, outside) =
                plan_entries(&root, &state_bg.state_dir, &moved, &req.manifest_drafts);
            planned_with_sources.extend(entries);
            not_updated.extend(outside);
        }

        state_bg
            .drafts
            .move_files(&moved_pairs, || {
                if let Some(parent) = to.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::rename(&from, &to)
            })
            .map_err(|e| match e {
                nitpick_proto::error::NitpickProtoError::DiffBaseShaMismatch {
                    rel_path, ..
                } => (
                    StatusCode::CONFLICT,
                    format!("An unsaved draft already uses {rel_path}."),
                ),
                e => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            })?;

        for (old_rel, new_rel) in &moved_pairs {
            state_bg.wb.move_unsaved_buffer(old_rel, new_rel);
            if old_rel.ends_with(".npk") {
                state_bg.names.forget(&root.join(old_rel));
            }
            if new_rel.ends_with(".npk") {
                state_bg.names.forget(&root.join(new_rel));
            }
        }

        let mut updated_files: Vec<String> = Vec::new();
        let mut draft_edits: serde_json::Map<String, Value> = serde_json::Map::new();
        for (pre_rel, post_rel, pre_source, edits) in planned_with_sources {
            if req.module_drafts.contains_key(&pre_rel)
                || req.manifest_drafts.contains_key(&pre_rel)
            {
                let lines = LineIndex::new(&pre_source);
                let hunks: Vec<Value> = edits
                    .iter()
                    .map(|edit| {
                        json!({
                            "range": names::range(&lines, &edit.span),
                            "newText": edit.new_text,
                        })
                    })
                    .collect();
                draft_edits.insert(post_rel, Value::Array(hunks));
            } else {
                let updated = apply_edits(&pre_source, &edits);
                if updated != pre_source {
                    let expected = sha256_hex(&pre_source);
                    if state_bg
                        .wb
                        .save_file(&post_rel, &updated, Some(&expected))
                        .is_ok()
                    {
                        state_bg.names.forget(&root.join(&post_rel));
                        updated_files.push(post_rel);
                    } else {
                        not_updated.push(post_rel);
                    }
                }
            }
        }
        updated_files.sort();
        not_updated.sort();

        let moved_json: Vec<Value> = moved_pairs
            .iter()
            .map(|(old_rel, new_rel)| json!({ "from": old_rel, "to": new_rel }))
            .collect();

        Ok(json!({
            "ok": true,
            "fromRelPath": req.from_rel_path,
            "toRelPath": req.to_rel_path,
            "isDir": is_dir,
            "moved": moved_json,
            "updatedFiles": updated_files,
            "notUpdated": not_updated,
            "draftEdits": Value::Object(draft_edits),
        }))
    })
    .await;

    match res {
        Ok(Ok(payload)) => Json(payload).into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
