//! Workbench-only workspace full-text search across project files and unsaved
//! editor drafts.
//!
//! Security model:
//! - Mounted behind `check_page` (workbench token + workspace tag) and never
//!   exposed to MCP clients.
//! - Uses `crate::transport::list_ws_files` so `.git`, `.nitpick`, daemon state
//!   directories, build outputs, and symlinks are skipped consistently.
//! - Plain literal substring search (with optional case-sensitivity and
//!   whole-word boundary checks) avoids regex backtracking/ReDoS completely.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::transport::{list_ws_files, AppState};

const MAX_QUERY_BYTES: usize = 2048;
const MAX_SEARCH_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SEARCH_MATCHES: usize = 500;
const MAX_LINE_PREVIEW_BYTES: usize = 1024;
/// What is shown before a match far to the right in a long line.
const PREVIEW_BEFORE_BYTES: usize = 80;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SearchRequest {
    query: String,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    whole_word: bool,
    #[serde(default)]
    drafts: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TextSearchMatch {
    rel_path: String,
    line: u32,
    col: u32,
    end_col: u32,
    /// The line, or the part of a long one that has the match.
    line_text: String,
    /// Where the match is in `line_text`, in UTF-16 units from 0.
    mark: (u32, u32),
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SearchResponse {
    matches: Vec<TextSearchMatch>,
    truncated: bool,
    searched_files: usize,
    /// Files were left out: there are too many, or they are too large.
    incomplete: bool,
}

fn is_safe_draft_key(rel_path: &str) -> bool {
    if rel_path.is_empty()
        || rel_path.starts_with('/')
        || rel_path.contains('\\')
        || rel_path.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return false;
    }
    if rel_path
        .split('/')
        .any(|part| matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git"))
    {
        return false;
    }
    Path::new(rel_path)
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn whole_word_ok(line: &str, start: usize, end: usize) -> bool {
    let matched = &line[start..end];
    let starts_word = matched.chars().next().is_some_and(is_word_char);
    let ends_word = matched.chars().next_back().is_some_and(is_word_char);
    let left_ok = !starts_word
        || line[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word_char(c));
    let right_ok = !ends_word || line[end..].chars().next().is_none_or(|c| !is_word_char(c));
    left_ok && right_ok
}

fn utf16_len(text: &str) -> u32 {
    u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX)
}

/// The last place at or before `at` where a character begins.
fn boundary(line: &str, at: usize) -> usize {
    (0..=at.min(line.len()))
        .rev()
        .find(|&i| line.is_char_boundary(i))
        .unwrap_or(0)
}

/// What is shown of a line, and where the match is in it.
fn preview_line(line: &str, start: usize, end: usize) -> (String, (u32, u32)) {
    let from = if line.len() <= MAX_LINE_PREVIEW_BYTES || end <= MAX_LINE_PREVIEW_BYTES {
        0
    } else {
        boundary(line, start.saturating_sub(PREVIEW_BEFORE_BYTES))
    };
    let to = boundary(line, (from + MAX_LINE_PREVIEW_BYTES).max(end));
    let lead = if from > 0 { "\u{2026}" } else { "" };
    let begin = utf16_len(lead) + utf16_len(&line[from..start]);
    (
        format!("{lead}{}", &line[from..to]),
        (begin, begin + utf16_len(&line[start..end])),
    )
}

/// Where to look on after a match. A part of one that is no whole word can be
/// the beginning of one that is.
fn after(text: &str, start: usize, end: usize, taken: bool) -> usize {
    if taken {
        return end;
    }
    start + text[start..].chars().next().map_or(1, char::len_utf8)
}

fn find_line_spans(
    line: &str,
    query: &str,
    query_lower: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    if query.is_empty() {
        return spans;
    }
    if case_sensitive {
        let mut cursor = 0usize;
        while let Some(rel) = line[cursor..].find(query) {
            let start = cursor + rel;
            let end = start + query.len();
            let taken = !whole_word || whole_word_ok(line, start, end);
            if taken {
                spans.push((start, end));
            }
            cursor = after(line, start, end, taken);
        }
        return spans;
    }

    if line.is_ascii() && query.is_ascii() {
        let folded = line.to_ascii_lowercase();
        let mut cursor = 0usize;
        while let Some(rel) = folded[cursor..].find(query_lower) {
            let start = cursor + rel;
            let end = start + query_lower.len();
            let taken = !whole_word || whole_word_ok(line, start, end);
            if taken {
                spans.push((start, end));
            }
            cursor = after(line, start, end, taken);
        }
        return spans;
    }

    // General Unicode case-insensitive search preserving exact byte offsets
    // back into the original line even when `to_lowercase()` expands a char.
    let mut folded = String::with_capacity(line.len());
    let mut orig_map: Vec<(usize, usize)> = Vec::with_capacity(line.len());
    for (orig_start, ch) in line.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        for lc in ch.to_lowercase() {
            let len = lc.len_utf8();
            folded.push(lc);
            for _ in 0..len {
                orig_map.push((orig_start, orig_end));
            }
        }
    }
    let mut cursor = 0usize;
    while let Some(rel) = folded[cursor..].find(query_lower) {
        let start = cursor + rel;
        let end = start + query_lower.len();
        let mut taken = false;
        if let (Some(&(orig_start, _)), Some(&(_, orig_end))) = (
            orig_map.get(start),
            end.checked_sub(1).and_then(|i| orig_map.get(i)),
        ) {
            if line.is_char_boundary(orig_start)
                && line.is_char_boundary(orig_end)
                && (!whole_word || whole_word_ok(line, orig_start, orig_end))
            {
                spans.push((orig_start, orig_end));
                taken = true;
            }
        }
        cursor = after(&folded, start, end, taken);
    }
    spans
}

fn search_text_content(
    rel_path: &str,
    content: &str,
    query: &str,
    query_lower: &str,
    case_sensitive: bool,
    whole_word: bool,
    matches: &mut Vec<TextSearchMatch>,
) -> bool {
    for (idx, raw_line) in content.split('\n').enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let spans = find_line_spans(line, query, query_lower, case_sensitive, whole_word);
        if spans.is_empty() {
            continue;
        }
        let line_no = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        for (start, end) in spans {
            if matches.len() >= MAX_SEARCH_MATCHES {
                return true;
            }
            let col = utf16_len(&line[..start]).saturating_add(1);
            let end_col = utf16_len(&line[..end]).saturating_add(1);
            let (line_text, mark) = preview_line(line, start, end);
            matches.push(TextSearchMatch {
                rel_path: rel_path.to_owned(),
                line: line_no,
                col,
                end_col,
                line_text,
                mark,
            });
        }
    }
    false
}

/// Whether a file that is too large to be read is one that a search is about.
fn looks_like_text(path: &Path) -> bool {
    let mut head = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(8192).read_to_end(&mut head))
        .is_ok()
        && !head.contains(&0)
}

fn run_workspace_search(root: &Path, state_dir: &Path, req: SearchRequest) -> SearchResponse {
    if req.query.is_empty() || req.query.contains('\n') || req.query.contains('\r') {
        return SearchResponse {
            matches: Vec::new(),
            truncated: false,
            searched_files: 0,
            incomplete: false,
        };
    }

    let (disk_files, _, mut incomplete) = list_ws_files(root, state_dir);
    let mut all_paths: BTreeSet<String> = disk_files.into_iter().collect();
    for key in req.drafts.keys() {
        if is_safe_draft_key(key) {
            all_paths.insert(key.clone());
        }
    }

    let query_lower = if req.case_sensitive {
        String::new()
    } else if req.query.is_ascii() {
        req.query.to_ascii_lowercase()
    } else {
        req.query.to_lowercase()
    };

    let mut matches = Vec::new();
    let mut truncated = false;
    let mut searched_files = 0usize;

    for rel_path in all_paths {
        if let Some(draft_text) = req.drafts.get(&rel_path) {
            if draft_text.as_bytes().contains(&0) {
                continue;
            }
            if draft_text.len() as u64 > MAX_SEARCH_FILE_BYTES {
                incomplete = true;
                continue;
            }
            searched_files += 1;
            if search_text_content(
                &rel_path,
                draft_text,
                &req.query,
                &query_lower,
                req.case_sensitive,
                req.whole_word,
                &mut matches,
            ) {
                truncated = true;
                break;
            }
            continue;
        }

        let full = root.join(&rel_path);
        let Ok(meta) = fs::symlink_metadata(&full) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        if meta.len() > MAX_SEARCH_FILE_BYTES {
            incomplete |= looks_like_text(&full);
            continue;
        }
        let Ok(bytes) = fs::read(&full) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        searched_files += 1;
        if search_text_content(
            &rel_path,
            text,
            &req.query,
            &query_lower,
            req.case_sensitive,
            req.whole_word,
            &mut matches,
        ) {
            truncated = true;
            break;
        }
    }

    SearchResponse {
        matches,
        truncated,
        searched_files,
        incomplete,
    }
}

pub(crate) async fn api_search(
    State(state): State<AppState>,
    Json(req): Json<SearchRequest>,
) -> Response {
    if req.query.len() > MAX_QUERY_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Search query is too long" })),
        )
            .into_response();
    }
    let root = state.wb.workspace_root().to_path_buf();
    let state_dir = state.state_dir.clone();
    match tokio::task::spawn_blocking(move || run_workspace_search(&root, &state_dir, req)).await {
        Ok(result) => Json(result).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Workspace search failed: {e}") })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_case_sensitive_whole_word_and_unicode_columns() {
        let mut out = Vec::new();
        let text = "hello HELLO hello_world\ncafé Café\n";
        let truncated = search_text_content("a.txt", text, "hello", "hello", false, true, &mut out);
        assert!(!truncated);
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].line, out[0].col, out[0].end_col), (1, 1, 6));
        assert_eq!((out[1].line, out[1].col, out[1].end_col), (1, 7, 12));

        // `a-a` in `xa-a-a` is only a word of its own the second time.
        for (line, query) in [("xa-a-a", "a-a"), ("xé-é-é", "é-é")] {
            for case_sensitive in [false, true] {
                let mut late = Vec::new();
                search_text_content("a", line, query, query, case_sensitive, true, &mut late);
                let cols: Vec<_> = late.iter().map(|m| (m.col, m.end_col)).collect();
                assert_eq!(cols, [(4, 7)], "{line} {case_sensitive}");
            }
        }

        // A match far to the right is in what is shown of its line.
        let long = format!("{}é needle {}", "ü".repeat(4000), "x".repeat(4000));
        let mut far = Vec::new();
        search_text_content("a", &long, "needle", "needle", false, false, &mut far);
        let (from, to) = far[0].mark;
        let shown: Vec<u16> = far[0].line_text.encode_utf16().collect();
        let marked = &shown[from as usize..to as usize];
        assert_eq!(String::from_utf16_lossy(marked), "needle");
        assert_eq!(far[0].col, 4003);
        assert!(far[0].line_text.len() < 1200);

        let mut unicode = Vec::new();
        search_text_content("a.txt", text, "café", "café", false, false, &mut unicode);
        assert_eq!(unicode.len(), 2);
        assert_eq!(
            (unicode[0].line, unicode[0].col, unicode[0].end_col),
            (2, 1, 5)
        );
        assert_eq!(
            (unicode[1].line, unicode[1].col, unicode[1].end_col),
            (2, 6, 10)
        );
    }
}
