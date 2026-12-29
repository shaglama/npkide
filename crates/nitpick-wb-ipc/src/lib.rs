#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use async_trait::async_trait;
use nitpick_proto::domain::{DiffProposalStatus, McpChatProposeDiffRequest, WorkbenchContext};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::WorkbenchBridgePort;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

fn storage(detail: impl ToString) -> NitpickProtoError {
    NitpickProtoError::StorageOrIo {
        detail: detail.to_string(),
    }
}

pub fn validate_safe_rel_path(rel_path: &str) -> ProtoResult<()> {
    // Canonical spelling also prevents aliases in the buffer and proposal maps.
    // `.git` and `.nitpick` are refused in any letter case: on a file system
    // that ignores case, `.GIT/config` is the same file as `.git/config`.
    if rel_path.split('/').any(|c| {
        matches!(c, "" | "." | "..")
            || c.eq_ignore_ascii_case(".git")
            || c.eq_ignore_ascii_case(".nitpick")
    }) || !Path::new(rel_path)
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(NitpickProtoError::UnsafePath {
            path: rel_path.to_owned(),
        });
    }
    Ok(())
}

fn staged_file(target: &Path, content: &str) -> ProtoResult<tempfile::NamedTempFile> {
    use std::io::Write;
    let parent = target.parent().ok_or_else(|| storage("missing parent"))?;
    fs::create_dir_all(parent).map_err(storage)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(storage)?;
    tmp.write_all(content.as_bytes()).map_err(storage)?;
    if let Ok(meta) = target.metadata() {
        if meta.permissions().readonly() {
            return Err(storage(format!("{} is read-only", target.display())));
        }
        tmp.as_file()
            .set_permissions(meta.permissions())
            .map_err(storage)?;
    } else {
        // A temporary file is made 0600; a new file should get the mode
        // any other new file in the folder gets.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp.as_file()
                .set_permissions(fs::Permissions::from_mode(new_file_mode()))
                .map_err(storage)?;
        }
    }
    tmp.as_file().sync_all().map_err(storage)?;
    Ok(tmp)
}

/// The mode `open(2)` gives a new file: 0666 less this process's umask, read
/// from `/proc` (the lints forbid the `unsafe` a `umask` call needs);
/// 022 is assumed when it cannot be read.
#[cfg(unix)]
fn new_file_mode() -> u32 {
    let umask = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("Umask:"))
                .and_then(|value| u32::from_str_radix(value.trim(), 8).ok())
        })
        .unwrap_or(0o022);
    0o666 & !umask
}

/// An unguessable proposal id. Sequential ids let any local caller find a
/// pending proposal by counting (`prop_1`, `prop_2`, …).
fn new_proposal_id(counter: u64) -> String {
    use std::io::Read;
    let mut entropy = [0u8; 16];
    let have_entropy = fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut entropy))
        .is_ok();
    let mut h = Sha256::new();
    if have_entropy {
        h.update(entropy);
    }
    h.update(counter.to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    h.update(nanos.to_le_bytes());
    format!("prop_{}", &hex::encode(h.finalize())[..24])
}

pub fn sha256_hex(content: &str) -> String {
    let mut h = Sha256::new();
    h.update(content.as_bytes());
    hex::encode(h.finalize())
}

/// Applies a unified diff exactly where its hunk headers say it goes.
///
/// `diffy::apply` follows GNU patch: when a hunk's lines are not at the line
/// its header names, it looks for the nearest place where they are. In a
/// file with repeated lines that can be a different statement from the one
/// the header points at, so a person could approve a change to "line 40"
/// and have line 12 rewritten. Proposals are applied to a file whose hash
/// the agent already knows, so there is no reason to search: a hunk either
/// matches at its stated line or the proposal is refused.
///
/// A hunk with lines of the file in it is placed by those lines, at the line
/// the old side of its header names; the new side's numbers follow from that
/// and are not consulted, since a wrong running offset there changes
/// nothing. A hunk that only adds lines has nothing but its header to place
/// it, so there the two sides must agree.
///
/// A diff without a single carriage return is about the text only: it fits
/// lines that end in CR LF, and what it adds ends as the lines around it do.
pub fn apply_at_stated_lines(current: &str, unified_diff: &str) -> Result<String, String> {
    let unified_diff = checked_diff_text(unified_diff)?;
    let patch = diffy::Patch::from_str(&unified_diff).map_err(|e| e.to_string())?;
    let lines: Vec<&str> = current.split_inclusive('\n').collect();
    let text_only = !unified_diff.contains('\r');
    let same = |found: &str, wanted: &str| {
        let text = |line: &str| line.strip_suffix("\r\n").map(str::len);
        found == wanted
            || text_only
                && text(found).is_some_and(|len| wanted.strip_suffix('\n') == found.get(..len))
    };
    let mut out = Patched {
        text: String::with_capacity(current.len() + unified_diff.len()),
        open_line: false,
    };
    let mut cursor = 0usize;
    // Lines the hunks so far have added, less those they removed.
    let mut grown = 0i64;
    let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    for (index, hunk) in patch.hunks().iter().enumerate() {
        let number = index + 1;
        let (old, new) = (hunk.old_range(), hunk.new_range());
        // `-5,0` names the line the new text follows; any other range names
        // the first line it reads.
        let start = if old.is_empty() {
            old.start()
        } else {
            old.start().saturating_sub(1)
        };
        if start < cursor {
            return Err(format!(
                "hunk {number} starts at line {}, inside or before the hunk above it",
                old.start()
            ));
        }
        if old.is_empty() && !new.is_empty() {
            let begins = count(old.start()) + 1 + grown;
            if count(new.start()) != begins {
                return Err(format!(
                    "hunk {number} only adds lines, and its header gives two places for them: `-{},0` says after line {}, where they would begin at line {begins} of the result, and `+{}` says line {}; make the two agree",
                    old.start(),
                    old.start(),
                    new.start(),
                    new.start()
                ));
            }
        }
        grown += count(new.len()) - count(old.len());
        let before: Vec<&str> = hunk
            .lines()
            .iter()
            .filter_map(|line| match line {
                diffy::Line::Context(text) | diffy::Line::Delete(text) => Some(*text),
                diffy::Line::Insert(_) => None,
            })
            .collect();
        let matches_at = |at: usize| {
            at.checked_add(before.len())
                .and_then(|end| lines.get(at..end))
                .is_some_and(|found| found.iter().zip(&before).all(|(f, w)| same(f, w)))
        };
        if !matches_at(start) {
            let elsewhere: Vec<String> = if before.is_empty() {
                Vec::new()
            } else {
                (0..lines.len())
                    .filter(|&at| matches_at(at))
                    .take(4)
                    .map(|at| (at + 1).to_string())
                    .collect()
            };
            let hint = match elsewhere.len() {
                0 => "those lines are not in the file".to_owned(),
                1 => format!("those lines are at line {}", elsewhere[0]),
                _ => format!("those lines are at lines {}", elsewhere.join(", ")),
            };
            return Err(format!(
                "hunk {number} does not match the file at line {}, where its header puts it; {hint}",
                old.start()
            ));
        }
        for kept in &lines[cursor..start] {
            out.push(kept, number)?;
        }
        cursor = start;
        for line in hunk.lines() {
            match line {
                diffy::Line::Context(_) => {
                    out.push(lines[cursor], number)?;
                    cursor += 1;
                }
                diffy::Line::Delete(_) => cursor += 1,
                diffy::Line::Insert(text) => {
                    let (above, below) = lines.split_at(cursor);
                    let mut near = above.iter().rev().chain(below);
                    let ended = near.find(|line| line.ends_with('\n'));
                    let returns = text_only && ended.is_some_and(|line| line.ends_with("\r\n"));
                    match text.strip_suffix('\n').filter(|_| returns) {
                        Some(text) => out.push(&format!("{text}\r\n"), number)?,
                        None => out.push(text, number)?,
                    }
                }
            }
        }
    }
    let last = patch.hunks().len();
    for kept in &lines[cursor..] {
        out.push(kept, last)?;
    }
    Ok(out.text)
}

/// The patched text as it is put together, line by line.
struct Patched {
    text: String,
    /// The line added last had no line ending, as only a file's last line
    /// may. An added line that is empty and marked `\ No newline at end of
    /// file` counts: it adds nothing, and still says the file ends there.
    open_line: bool,
}

impl Patched {
    /// Adds one line. Text arriving after a line that has no ending would
    /// be glued onto it and make one statement out of two. That happens
    /// when a diff adds lines after a last line that has no ending without
    /// replacing it, or marks a line in the middle as the end of the file.
    fn push(&mut self, line: &str, hunk_number: usize) -> Result<(), String> {
        if self.open_line {
            return Err(format!(
                "hunk {hunk_number} puts text after a line that has no line ending, which would join the two; replace that line in the diff to give it one"
            ));
        }
        self.open_line = !line.ends_with('\n');
        self.text.push_str(line);
        Ok(())
    }
}

/// The diff text as the parser should see it.
///
/// A diff whose own last line has no line ending is the same diff: only the
/// `\ No newline at end of file` marker says a line of the file has none.
/// Without this the parser reads that last line as one. A hunk header with
/// a line number no file can have is refused here, before arithmetic on it.
pub fn checked_diff_text(unified_diff: &str) -> Result<std::borrow::Cow<'_, str>, String> {
    for line in unified_diff.lines() {
        // Only the ranges, between the two `@@`. What git prints after the
        // second one is a line of the file, and may hold any number.
        let Some(ranges) = line
            .strip_prefix("@@")
            .map(|rest| rest.split("@@").next().unwrap_or_default())
        else {
            continue;
        };
        let mut run = 0usize;
        for b in ranges.bytes() {
            run = if b.is_ascii_digit() { run + 1 } else { 0 };
            if run > 9 {
                return Err("a hunk header names a line number too large for any file".to_owned());
            }
        }
    }
    if unified_diff.is_empty() || unified_diff.ends_with('\n') {
        Ok(std::borrow::Cow::Borrowed(unified_diff))
    } else {
        Ok(std::borrow::Cow::Owned(format!("{unified_diff}\n")))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredDiffProposal {
    pub proposal_id: String,
    pub status: DiffProposalStatus,
    pub request: McpChatProposeDiffRequest,
    pub user_feedback: Option<String>,
}

/// A place an agent asked the workbench to show. `seq` grows with each
/// request so the UI can tell a new one from the one it already followed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevealRequest {
    pub seq: u64,
    pub rel_path: String,
    pub line: u32,
    pub col: u32,
}

/// What the person has in front of them, as the UI reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ViewReport {
    pub active_thread_id: Option<String>,
    pub active_file_rel_path: Option<String>,
    pub cursor_line: u32,
    pub cursor_col: u32,
    pub selection_text: Option<String>,
    pub open_tabs: Vec<String>,
}

/// The longest selection kept for an agent to read.
const MAX_SELECTION_BYTES: usize = 8 * 1024;

/// Open tabs remembered for `ide.workbench.get_context`.
const MAX_OPEN_TABS: usize = 64;

/// Proposals that may wait for the person at once. An agent that keeps
/// proposing without an answer is told to stop instead of growing the list.
pub const MAX_PENDING_PROPOSALS: usize = 32;

/// Proposals kept in all. Past this, the oldest answered ones are dropped.
pub const MAX_KEPT_PROPOSALS: usize = 128;

fn remember_tab(tabs: &mut Vec<String>, rel_path: &str) {
    if tabs.iter().any(|t| t == rel_path) {
        return;
    }
    if tabs.len() >= MAX_OPEN_TABS {
        tabs.remove(0);
    }
    tabs.push(rel_path.to_owned());
}

#[derive(Debug)]
struct InnerState {
    reveal: Option<RevealRequest>,
    context: WorkbenchContext,
    unsaved_buffers: BTreeMap<String, String>,
    analysis_generation: u64,
    pane_snapshots: BTreeMap<String, serde_json::Value>,
    proposals: BTreeMap<String, StoredDiffProposal>,
    /// Proposal ids, oldest first. The ids are random, so the map alone
    /// cannot say which proposal came first.
    proposal_order: Vec<String>,
}

#[derive(Debug)]
pub struct WorkbenchStateStore {
    workspace_root: PathBuf,
    inner: Mutex<InnerState>,
    next_id: AtomicU64,
}

impl WorkbenchStateStore {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            inner: Mutex::new(InnerState {
                reveal: None,
                context: WorkbenchContext {
                    active_thread_id: Some("default".to_owned()),
                    active_file_rel_path: None,
                    cursor_line: 1,
                    cursor_col: 1,
                    selection_text: None,
                    open_tabs: Vec::new(),
                    active_panes: vec![
                        "failsafe".to_owned(),
                        "borrows".to_owned(),
                        "limits".to_owned(),
                        "z3".to_owned(),
                        "docs".to_owned(),
                    ],
                },
                unsaved_buffers: BTreeMap::new(),
                analysis_generation: 0,
                pane_snapshots: BTreeMap::new(),
                proposals: BTreeMap::new(),
                proposal_order: Vec::new(),
            }),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn resolve(&self, rel_path: &str) -> ProtoResult<PathBuf> {
        validate_safe_rel_path(rel_path)?;
        let mut full = self.workspace_root.clone();
        for component in Path::new(rel_path).components() {
            full.push(component);
            if full.is_symlink() {
                return Err(NitpickProtoError::UnsafePath {
                    path: rel_path.to_owned(),
                });
            }
        }
        Ok(full)
    }

    /// The empty expected hash means the caller is creating a new file.
    pub fn save_file(&self, rel: &str, content: &str, expected: Option<&str>) -> ProtoResult<()> {
        let mut guard = self.inner.lock().map_err(storage)?;
        let target = self.resolve(rel)?;
        if let Some(expected) = expected {
            let actual = match fs::read_to_string(&target) {
                Ok(text) => sha256_hex(&text),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(err) => return Err(storage(err)),
            };
            if actual != expected {
                return Err(NitpickProtoError::DiffBaseShaMismatch {
                    rel_path: rel.to_owned(),
                    expected: expected.to_owned(),
                    actual,
                });
            }
        }
        let file = staged_file(&target, content)?;
        if expected == Some("") {
            file.persist_noclobber(target).map_err(storage)?;
        } else {
            file.persist(target).map_err(storage)?;
        }
        guard.unsaved_buffers.remove(rel);
        Ok(())
    }

    pub fn set_unsaved_buffer(&self, rel_path: &str, content: String) -> ProtoResult<()> {
        self.resolve(rel_path)?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "wb mutex poisoned".to_owned(),
            })?;
        guard.unsaved_buffers.insert(rel_path.to_owned(), content);
        remember_tab(&mut guard.context.open_tabs, rel_path);
        Ok(())
    }

    pub fn remove_unsaved_buffer(&self, rel_path: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.unsaved_buffers.remove(rel_path);
            guard.context.open_tabs.retain(|t| t != rel_path);
            if guard.context.active_file_rel_path.as_deref() == Some(rel_path) {
                guard.context.active_file_rel_path = None;
            }
        }
    }

    pub fn move_unsaved_buffer(&self, from_rel: &str, to_rel: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(content) = guard.unsaved_buffers.remove(from_rel) {
                guard.unsaved_buffers.insert(to_rel.to_owned(), content);
            }
            for tab in &mut guard.context.open_tabs {
                if tab == from_rel {
                    *tab = to_rel.to_owned();
                }
            }
            if guard.context.active_file_rel_path.as_deref() == Some(from_rel) {
                guard.context.active_file_rel_path = Some(to_rel.to_owned());
            }
        }
    }

    pub fn read_buffer(
        &self,
        rel_path: &str,
        prefer_unsaved: bool,
    ) -> ProtoResult<(String, bool, String)> {
        let full = self.resolve(rel_path)?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "wb mutex poisoned".to_owned(),
            })?;
        if prefer_unsaved {
            if let Some(buf) = guard.unsaved_buffers.get(rel_path) {
                return Ok((buf.clone(), true, sha256_hex(buf)));
            }
        }
        drop(guard);
        let text = fs::read_to_string(&full).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to read {}: {e}", full.display()),
        })?;
        let hash = sha256_hex(&text);
        Ok((text, false, hash))
    }

    pub fn unsaved_buffers(&self) -> BTreeMap<String, String> {
        self.inner
            .lock()
            .map(|g| g.unsaved_buffers.clone())
            .unwrap_or_default()
    }

    /// Records what the UI says the person is looking at, so that
    /// `ide.workbench.get_context` answers with the real editor state. Paths
    /// that are not safe workspace paths are dropped, not stored.
    pub fn report_view(&self, view: ViewReport) {
        let safe = |path: &String| self.resolve(path).is_ok();
        let active = view.active_file_rel_path.filter(safe);
        let mut tabs: Vec<String> = view.open_tabs.into_iter().filter(safe).collect();
        tabs.truncate(MAX_OPEN_TABS);
        let selection = view.selection_text.filter(|s| !s.is_empty()).map(|mut s| {
            if s.len() > MAX_SELECTION_BYTES {
                let mut cut = MAX_SELECTION_BYTES;
                while !s.is_char_boundary(cut) {
                    cut -= 1;
                }
                s.truncate(cut);
            }
            s
        });
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(tid) = view.active_thread_id {
                guard.context.active_thread_id = Some(tid);
            }
            guard.context.active_file_rel_path = active;
            guard.context.cursor_line = view.cursor_line.max(1);
            guard.context.cursor_col = view.cursor_col.max(1);
            guard.context.selection_text = selection;
            guard.context.open_tabs = tabs;
        }
    }

    /// The latest place an agent asked to be shown, if any.
    pub fn pending_reveal(&self) -> Option<RevealRequest> {
        self.inner
            .lock()
            .ok()
            .and_then(|guard| guard.reveal.clone())
    }

    /// Reserve the workbench panes before compiling. A slow request can
    /// still return to its own caller after a newer analysis has started.
    pub fn begin_analysis(&self) -> ProtoResult<u64> {
        let mut guard = self.inner.lock().map_err(storage)?;
        guard.analysis_generation = guard.analysis_generation.wrapping_add(1);
        Ok(guard.analysis_generation)
    }

    /// Check the generation and replace all related snapshots under one
    /// lock, so an older result cannot displace the current proof job.
    pub fn publish_analysis<const N: usize>(
        &self,
        generation: u64,
        panes: [(&str, serde_json::Value); N],
    ) {
        if let Ok(mut guard) = self.inner.lock() {
            if generation == guard.analysis_generation {
                for (name, value) in panes {
                    guard.pane_snapshots.insert(name.to_owned(), value);
                }
            }
        }
    }

    pub fn set_pane_snapshot(&self, pane_kind: &str, snapshot: serde_json::Value) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.pane_snapshots.insert(pane_kind.to_owned(), snapshot);
        }
    }

    /// Every kept proposal, oldest first.
    pub fn list_proposals(&self) -> Vec<StoredDiffProposal> {
        self.inner
            .lock()
            .map(|g| {
                g.proposal_order
                    .iter()
                    .filter_map(|id| g.proposals.get(id).cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Another number whenever a proposal was added, answered or dropped.
    pub fn proposals_revision(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        if let Ok(guard) = self.inner.lock() {
            for id in &guard.proposal_order {
                let status = guard.proposals.get(id).map(|p| p.status as u8);
                (id, status).hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    pub fn get_proposal(&self, proposal_id: &str) -> Option<StoredDiffProposal> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.proposals.get(proposal_id).cloned())
    }

    /// Rejects a pending proposal without modifying disk.
    pub fn reject_diff(
        &self,
        proposal_id: &str,
        feedback: Option<String>,
    ) -> ProtoResult<DiffProposalStatus> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "wb mutex poisoned".to_owned(),
            })?;
        let prop =
            guard
                .proposals
                .get_mut(proposal_id)
                .ok_or_else(|| NitpickProtoError::StorageOrIo {
                    detail: format!("unknown proposal {proposal_id}"),
                })?;
        if prop.status != DiffProposalStatus::PendingUserApproval {
            return Err(storage("proposal is no longer pending"));
        }
        prop.status = DiffProposalStatus::Rejected;
        prop.user_feedback = feedback;
        Ok(prop.status)
    }

    /// Applies an approved diff proposal after re-checking base SHA-256 hashes.
    pub fn approve_and_apply_diff(&self, proposal_id: &str) -> ProtoResult<DiffProposalStatus> {
        // Serialize approval with saves and rejections. Stage every target before
        // publishing any of them, including the final base and context checks.
        let mut guard = self.inner.lock().map_err(storage)?;
        let prop = guard
            .proposals
            .get_mut(proposal_id)
            .ok_or_else(|| storage("unknown proposal"))?;
        if prop.status != DiffProposalStatus::PendingUserApproval {
            return Err(storage("proposal is no longer pending"));
        }
        let mut writes = Vec::new();
        for hunk in &prop.request.hunks {
            // A file that is gone or unreadable cannot become the base again
            // by retrying, so the proposal is closed, not left pending.
            let target = self.resolve(&hunk.rel_path)?;
            let current = match fs::read_to_string(&target) {
                Ok(current) => current,
                Err(why) => {
                    prop.status = DiffProposalStatus::Conflict;
                    return Err(storage(format!("{}: cannot read it: {why}", hunk.rel_path)));
                }
            };
            let actual = sha256_hex(&current);
            if actual != hunk.expected_base_sha256 {
                prop.status = DiffProposalStatus::Conflict;
                return Err(NitpickProtoError::DiffBaseShaMismatch {
                    rel_path: hunk.rel_path.clone(),
                    expected: hunk.expected_base_sha256.clone(),
                    actual,
                });
            }
            // Neither of these can succeed on a second try, so the proposal
            // is closed and does not stay in the list as waiting for review.
            let patched = match apply_at_stated_lines(&current, &hunk.unified_diff) {
                Ok(patched) => patched,
                Err(why) => {
                    prop.status = DiffProposalStatus::Conflict;
                    return Err(storage(format!("{}: {why}", hunk.rel_path)));
                }
            };
            if patched == current {
                prop.status = DiffProposalStatus::Conflict;
                return Err(storage("proposal contains no changes"));
            }
            let staged = staged_file(&target, &patched)?;
            writes.push((target, hunk.rel_path.clone(), current, staged));
        }
        // Publish one file at a time, but keep every original: if a later
        // persist fails, earlier files are restored and the proposal is
        // marked Conflict instead of sitting half-applied in Pending, where
        // a retry could only fail on the already-changed base hashes.
        let mut persisted: Vec<(PathBuf, String)> = Vec::new();
        for (target, rel, original, file) in writes {
            if let Err(err) = file.persist(&target) {
                let mut restored = 0usize;
                for (done_target, done_original) in &persisted {
                    if let Ok(back) = staged_file(done_target, done_original) {
                        if back.persist(done_target).is_ok() {
                            restored += 1;
                        }
                    }
                }
                if let Some(prop) = guard.proposals.get_mut(proposal_id) {
                    prop.status = DiffProposalStatus::Conflict;
                }
                return Err(storage(format!(
                    "applying the proposal failed partway ({err}); restored {restored} of {} already-written file(s)",
                    persisted.len()
                )));
            }
            persisted.push((target, original));
            guard.unsaved_buffers.remove(&rel);
        }
        if let Some(prop) = guard.proposals.get_mut(proposal_id) {
            prop.status = DiffProposalStatus::Applied;
        }
        Ok(DiffProposalStatus::Applied)
    }
}

#[async_trait]
impl WorkbenchBridgePort for WorkbenchStateStore {
    async fn get_context(&self) -> ProtoResult<WorkbenchContext> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "wb mutex poisoned".to_owned(),
            })?;
        Ok(guard.context.clone())
    }

    async fn open_location(&self, rel_path: &str, line: u32, col: u32) -> ProtoResult<()> {
        self.resolve(rel_path)?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "wb mutex poisoned".to_owned(),
            })?;
        guard.context.active_file_rel_path = Some(rel_path.to_owned());
        guard.context.cursor_line = line.max(1);
        guard.context.cursor_col = col.max(1);
        remember_tab(&mut guard.context.open_tabs, rel_path);
        // The UI picks this up on its next poll and moves the editor there.
        let seq = guard.reveal.as_ref().map_or(1, |r| r.seq + 1);
        guard.reveal = Some(RevealRequest {
            seq,
            rel_path: rel_path.to_owned(),
            line: line.max(1),
            col: col.max(1),
        });
        Ok(())
    }

    async fn get_pane_snapshot(&self, pane_kind: &str) -> ProtoResult<serde_json::Value> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "wb mutex poisoned".to_owned(),
            })?;
        Ok(guard
            .pane_snapshots
            .get(pane_kind)
            .cloned()
            .unwrap_or_else(|| serde_json::json!({ "pane": pane_kind, "status": "empty" })))
    }

    async fn propose_diff(&self, req: &McpChatProposeDiffRequest) -> ProtoResult<String> {
        // Validate paths without mutating disk (AT-21 hard invariant!)
        if req.hunks.is_empty() {
            return Err(storage("proposal requires at least one file"));
        }
        let mut paths = std::collections::BTreeSet::new();
        for hunk in &req.hunks {
            self.resolve(&hunk.rel_path)?;
            if !paths.insert(&hunk.rel_path) {
                return Err(storage("group all hunks for a file in one unified diff"));
            }
            let text = checked_diff_text(&hunk.unified_diff).map_err(storage)?;
            let patch = diffy::Patch::from_str(&text).map_err(storage)?;
            if patch.hunks().is_empty() {
                return Err(storage("missing unified diff hunks"));
            }
            // When the file still is the base the agent read, a hunk that
            // does not sit where its header says can be refused now, while
            // the agent is there to correct it, and not at approval time.
            // A proposal edits a file that exists: approving one for a
            // missing file could never succeed.
            let target = self.resolve(&hunk.rel_path)?;
            let current = fs::read_to_string(&target)
                .map_err(|e| storage(format!("{}: cannot read it: {e}", hunk.rel_path)))?;
            if sha256_hex(&current) == hunk.expected_base_sha256 {
                apply_at_stated_lines(&current, &hunk.unified_diff)
                    .map_err(|why| storage(format!("{}: {why}", hunk.rel_path)))?;
            }
        }
        let id = new_proposal_id(self.next_id.fetch_add(1, Ordering::SeqCst));
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "wb mutex poisoned".to_owned(),
            })?;
        let pending = guard
            .proposals
            .values()
            .filter(|p| p.status == DiffProposalStatus::PendingUserApproval)
            .count();
        if pending >= MAX_PENDING_PROPOSALS {
            return Err(storage(format!(
                "{pending} proposals are already waiting for review; wait for an answer before proposing more"
            )));
        }
        // Drop the oldest answered proposals once the list is full.
        while guard.proposal_order.len() >= MAX_KEPT_PROPOSALS {
            let answered = guard.proposal_order.iter().position(|id| {
                guard
                    .proposals
                    .get(id)
                    .is_none_or(|p| p.status != DiffProposalStatus::PendingUserApproval)
            });
            let Some(at) = answered else { break };
            let dropped = guard.proposal_order.remove(at);
            guard.proposals.remove(&dropped);
        }
        guard.proposal_order.push(id.clone());
        guard.proposals.insert(
            id.clone(),
            StoredDiffProposal {
                proposal_id: id.clone(),
                status: DiffProposalStatus::PendingUserApproval,
                request: req.clone(),
                user_feedback: None,
            },
        );
        Ok(id)
    }

    async fn get_diff_status(&self, proposal_id: &str) -> ProtoResult<DiffProposalStatus> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "wb mutex poisoned".to_owned(),
            })?;
        guard
            .proposals
            .get(proposal_id)
            .map(|p| p.status)
            .ok_or_else(|| NitpickProtoError::StorageOrIo {
                detail: format!("unknown proposal {proposal_id}"),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_proto::domain::DiffHunkInput;

    /// A file saved for the first time gets the mode any other new file in
    /// the folder gets (0666 less the umask), not the temporary file's 0600.
    #[cfg(unix)]
    #[test]
    fn new_files_get_the_usual_mode() -> ProtoResult<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().map_err(storage)?;
        let store = WorkbenchStateStore::new(dir.path());
        store.save_file("src/new_mod.npk", "mod:new_mod;\n", None)?;
        let plain = dir.path().join("src").join("plain.npk");
        fs::write(&plain, "mod:plain;\n").map_err(storage)?;
        let mode = |p: &Path| fs::metadata(p).map(|m| m.permissions().mode() & 0o777);
        let saved = mode(&dir.path().join("src/new_mod.npk")).map_err(storage)?;
        let usual = mode(&plain).map_err(storage)?;
        assert_eq!(saved, usual, "saved {saved:o}, a plain new file {usual:o}");
        // An existing file keeps its own mode.
        fs::set_permissions(&plain, fs::Permissions::from_mode(0o640)).map_err(storage)?;
        store.save_file("src/plain.npk", "mod:plain;\n// again\n", None)?;
        assert_eq!(mode(&plain).map_err(storage)?, 0o640);
        Ok(())
    }

    #[tokio::test]
    async fn late_analysis_cannot_replace_newer_proof_or_diagnostics() -> ProtoResult<()> {
        use serde_json::json;
        let store = WorkbenchStateStore::new(".");
        let slow = store.begin_analysis()?;
        let fast = store.begin_analysis()?;
        store.publish_analysis(
            fast,
            [
                ("z3", json!({"proofJobId":"current"})),
                ("diagnostics", json!([])),
            ],
        );
        store.publish_analysis(
            slow,
            [
                ("z3", json!({"proofJobId":"cancelled"})),
                ("diagnostics", json!(["old"])),
            ],
        );
        assert_eq!(
            store.get_pane_snapshot("z3").await?["proofJobId"],
            "current"
        );
        assert_eq!(store.get_pane_snapshot("diagnostics").await?, json!([]));
        Ok(())
    }

    #[test]
    fn stale_save_keeps_disk_and_buffer_intact() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let store = WorkbenchStateStore::new(dir.path());
        store.save_file("a.npk", "first", Some(""))?;
        store.set_unsaved_buffer("a.npk", "draft".into())?;
        assert!(store.save_file("a.npk", "lost", Some("")).is_err());
        assert!(store
            .save_file("a.npk", "lost", Some(&sha256_hex("stale")))
            .is_err());
        assert_eq!(store.read_buffer("a.npk", false)?.0, "first");
        assert_eq!(store.read_buffer("a.npk", true)?.0, "draft");
        store.save_file("a.npk", "saved", Some(&sha256_hex("first")))?;
        assert!(!store.read_buffer("a.npk", true)?.1);
        assert_eq!(store.read_buffer("a.npk", true)?.0, "saved");
        assert!(store.unsaved_buffers().is_empty());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_aliases() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let store = WorkbenchStateStore::new(dir.path());
        std::os::unix::fs::symlink(dir.path(), dir.path().join("link"))?;
        for rel in ["link/a.npk", "a//b", "a/./b", ".git/config", "../a", "/a"] {
            assert!(store.save_file(rel, "invalid", None).is_err());
        }
        Ok(())
    }

    #[test]
    fn proposal_ids_are_unguessable() {
        let a = new_proposal_id(1);
        let b = new_proposal_id(2);
        assert_ne!(a, b);
        assert_ne!(a, "prop_1");
        assert!(a.starts_with("prop_") && a.len() > 20, "{a}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn apply_staging_failure_writes_nothing() -> ProtoResult<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let a = dir.path().join("a.npk");
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).map_err(storage)?;
        let b = sub.join("b.npk");
        let original_a = "mod:a;\nint32:x = 1i32;\n";
        let original_b = "mod:b;\nint32:y = 1i32;\n";
        fs::write(&a, original_a).map_err(storage)?;
        fs::write(&b, original_b).map_err(storage)?;
        let store = WorkbenchStateStore::new(dir.path());
        let bump = |rel: &str, orig: &str, diff: &str| DiffHunkInput {
            rel_path: rel.to_owned(),
            expected_base_sha256: sha256_hex(orig),
            unified_diff: diff.to_owned(),
        };
        let id = store
            .propose_diff(&McpChatProposeDiffRequest {
                thread_id: Some("default".to_owned()),
                agent_badge: "Codex".to_owned(),
                title: "Bump both".to_owned(),
                rationale_markdown: "Test".to_owned(),
                hunks: vec![
                    bump(
                        "a.npk",
                        original_a,
                        "@@ -2,1 +2,1 @@\n-int32:x = 1i32;\n+int32:x = 2i32;\n",
                    ),
                    bump(
                        "sub/b.npk",
                        original_b,
                        "@@ -2,1 +2,1 @@\n-int32:y = 1i32;\n+int32:y = 2i32;\n",
                    ),
                ],
            })
            .await?;
        // The second file becomes read-only, so staging it fails: the first
        // file must stay exactly as it was. (A read-only file, not a
        // read-only directory: the directory would not stop a test run as
        // root, and then this test could not fail for the right reason.)
        fs::set_permissions(&b, fs::Permissions::from_mode(0o444)).map_err(storage)?;
        let outcome = store.approve_and_apply_diff(&id);
        fs::set_permissions(&b, fs::Permissions::from_mode(0o644)).map_err(storage)?;
        assert!(outcome.is_err());
        assert_eq!(fs::read_to_string(&a).map_err(storage)?, original_a);
        assert_eq!(fs::read_to_string(&b).map_err(storage)?, original_b);
        Ok(())
    }

    #[test]
    fn protected_directories_are_refused_in_any_letter_case() {
        for path in [
            ".git/config",
            ".GIT/config",
            "src/.Git/hooks/pre-commit",
            ".nitpick/mcp-endpoint.json",
            ".NitPick/mcp-endpoint.json",
        ] {
            assert!(validate_safe_rel_path(path).is_err(), "{path}");
        }
        for path in [
            "src/main.npk",
            ".gitignore",
            "git/notes.npk",
            "a/.nitpickrc",
        ] {
            assert!(validate_safe_rel_path(path).is_ok(), "{path}");
        }
    }

    #[test]
    fn a_hunk_lands_only_on_the_line_its_header_names() {
        // The same statement twice: only the header says which one changes.
        let base = "x = 1;\ny = 0;\nx = 1;\nz = 0;\n";
        let second = "@@ -3,1 +3,1 @@\n-x = 1;\n+x = 2;\n";
        assert_eq!(
            apply_at_stated_lines(base, second).as_deref(),
            Ok("x = 1;\ny = 0;\nx = 2;\nz = 0;\n")
        );
        let first = "@@ -1,1 +1,1 @@\n-x = 1;\n+x = 2;\n";
        assert_eq!(
            apply_at_stated_lines(base, first).as_deref(),
            Ok("x = 2;\ny = 0;\nx = 1;\nz = 0;\n")
        );
        // A header that points at another line is refused, and the message
        // says where the lines really are. (`diffy::apply` would quietly
        // rewrite line 1 or 3 here.)
        let wrong = "@@ -2,1 +2,1 @@\n-x = 1;\n+x = 2;\n";
        let why = apply_at_stated_lines(base, wrong).err().unwrap_or_default();
        assert!(
            why.contains("hunk 1 does not match the file at line 2"),
            "{why}"
        );
        assert!(why.contains("at lines 1, 3"), "{why}");
        let absent = "@@ -2,1 +2,1 @@\n-q = 9;\n+q = 8;\n";
        let why = apply_at_stated_lines(base, absent)
            .err()
            .unwrap_or_default();
        assert!(why.contains("not in the file"), "{why}");
    }

    #[test]
    fn exact_placement_handles_the_usual_diff_shapes() {
        let base = "a\nb\nc\nd\ne\n";
        // Two hunks, with context, the second shifted by the first.
        let two = "@@ -1,2 +1,3 @@\n a\n+a2\n b\n@@ -4,2 +5,1 @@\n d\n-e\n";
        assert_eq!(
            apply_at_stated_lines(base, two).as_deref(),
            Ok("a\na2\nb\nc\nd\n")
        );
        // An insertion with no context names the line it follows.
        let insert = "@@ -2,0 +3,1 @@\n+new\n";
        assert_eq!(
            apply_at_stated_lines(base, insert).as_deref(),
            Ok("a\nb\nnew\nc\nd\ne\n")
        );
        // A new file.
        let create = "@@ -0,0 +1,2 @@\n+one\n+two\n";
        assert_eq!(
            apply_at_stated_lines("", create).as_deref(),
            Ok("one\ntwo\n")
        );
        // A last line without a line ending, kept and then given one.
        let bare = "a\nb";
        let keep = "@@ -1,2 +1,2 @@\n-a\n+A\n b\n\\ No newline at end of file\n";
        assert_eq!(apply_at_stated_lines(bare, keep).as_deref(), Ok("A\nb"));
        let end = "@@ -2,1 +2,1 @@\n-b\n\\ No newline at end of file\n+b\n";
        assert_eq!(apply_at_stated_lines(bare, end).as_deref(), Ok("a\nb\n"));
        // Hunks out of order, or past the end of the file, are refused.
        let backwards = "@@ -4,1 +4,1 @@\n-d\n+D\n@@ -1,1 +1,1 @@\n-a\n+A\n";
        assert!(apply_at_stated_lines(base, backwards).is_err());
        let beyond = "@@ -9,1 +9,1 @@\n-a\n+A\n";
        assert!(apply_at_stated_lines(base, beyond).is_err());
        // Wherever both accept a diff, the result is the one `diffy` gives.
        for diff in [two, insert] {
            let patch = diffy::Patch::from_str(diff).ok();
            let theirs = patch.and_then(|p| diffy::apply(base, &p).ok());
            assert_eq!(apply_at_stated_lines(base, diff).ok(), theirs, "{diff}");
        }
    }

    /// Agents seldom see that a file has Windows line endings.
    #[test]
    fn a_diff_without_carriage_returns_fits_a_file_with_them() {
        let file = "a\r\nb\r\nc\r\n";
        let applied = |file: &str, diff: &str| apply_at_stated_lines(file, diff);
        let same = |text: &str| Ok(text.to_owned());
        assert_eq!(
            applied(file, "@@ -1,2 +1,3 @@\n a\n-b\n+B\n+b2\n"),
            same("a\r\nB\r\nb2\r\nc\r\n")
        );
        assert_eq!(
            applied(file, "@@ -1,0 +2,1 @@\n+a2\n"),
            same("a\r\na2\r\nb\r\nc\r\n")
        );
        // The last line has no ending before or after.
        assert_eq!(
            applied(
                "a\r\nb",
                "@@ -1,2 +1,3 @@\n a\n-b\n\\ No newline at end of file\n+b\n+c\n\\ No newline at end of file\n"
            ),
            same("a\r\nb\r\nc")
        );
        // A diff that has them says itself which lines do.
        assert_eq!(
            applied(file, "@@ -1,2 +1,2 @@\n a\r\n-b\r\n+b\n"),
            same("a\r\nb\nc\r\n")
        );
        // And a file without them gets none.
        assert_eq!(
            applied("a\nb\n", "@@ -1,0 +2,1 @@\n+a2\n"),
            same("a\na2\nb\n")
        );
        // In a file that has both, a line is matched as it is.
        let mixed = "a\nb\r\nc\r\n";
        assert_eq!(
            applied(mixed, "@@ -2,1 +2,1 @@\n-b\n+B\n"),
            same("a\nB\r\nc\r\n")
        );
        assert!(applied(mixed, "@@ -1,1 +1,1 @@\n-a\n+A\n").is_ok_and(|t| t == "A\nb\r\nc\r\n"));
    }

    fn one_line_proposal(rel: &str, base: &str, diff: &str) -> McpChatProposeDiffRequest {
        McpChatProposeDiffRequest {
            thread_id: Some("default".to_owned()),
            agent_badge: "Codex".to_owned(),
            title: "Change".to_owned(),
            rationale_markdown: "Test".to_owned(),
            hunks: vec![DiffHunkInput {
                rel_path: rel.to_owned(),
                expected_base_sha256: sha256_hex(base),
                unified_diff: diff.to_owned(),
            }],
        }
    }

    /// A proposal edits files that exist. One for a missing file used to be
    /// accepted and then failed at approval while staying pending, holding
    /// one of the limited pending slots for good.
    #[tokio::test]
    async fn a_proposal_for_a_missing_file_is_refused_or_closed() -> ProtoResult<()> {
        let dir = tempfile::tempdir().map_err(storage)?;
        let store = WorkbenchStateStore::new(dir.path());
        let base = "mod:a;\nint32:x = 1i32;\n";
        let diff = "@@ -2,1 +2,1 @@\n-int32:x = 1i32;\n+int32:x = 2i32;\n";
        let refused = store
            .propose_diff(&one_line_proposal("missing.npk", base, diff))
            .await;
        assert!(refused.is_err(), "{refused:?}");

        // A file that goes away after the proposal closes it at approval.
        let a = dir.path().join("a.npk");
        fs::write(&a, base).map_err(storage)?;
        let id = store
            .propose_diff(&one_line_proposal("a.npk", base, diff))
            .await?;
        fs::remove_file(&a).map_err(storage)?;
        assert!(store.approve_and_apply_diff(&id).is_err());
        let status = store.get_proposal(&id).map(|p| p.status);
        assert_eq!(status, Some(DiffProposalStatus::Conflict));
        Ok(())
    }

    #[tokio::test]
    async fn a_misplaced_hunk_is_refused_when_proposed_and_when_approved() -> ProtoResult<()> {
        let dir = tempfile::tempdir().map_err(storage)?;
        let file = dir.path().join("a.npk");
        let base = "x = 1;\ny = 0;\nx = 1;\n";
        fs::write(&file, base).map_err(storage)?;
        let store = WorkbenchStateStore::new(dir.path());
        let wrong = "@@ -2,1 +2,1 @@\n-x = 1;\n+x = 2;\n";
        // The file is the base the agent read, so the agent hears at once.
        let refused = store
            .propose_diff(&one_line_proposal("a.npk", base, wrong))
            .await;
        assert!(format!("{refused:?}").contains("does not match the file at line 2"));
        assert!(store.list_proposals().is_empty());
        // Proposed against a base the file does not have yet, the same diff
        // is kept, and refused at approval once the file is that base.
        fs::write(&file, "other\n").map_err(storage)?;
        let id = store
            .propose_diff(&one_line_proposal("a.npk", base, wrong))
            .await?;
        fs::write(&file, base).map_err(storage)?;
        let outcome = store.approve_and_apply_diff(&id);
        assert!(format!("{outcome:?}").contains("does not match the file at line 2"));
        assert_eq!(fs::read_to_string(&file).map_err(storage)?, base);
        // A hunk that cannot apply to its own base never will, so the
        // proposal is closed and leaves the list of those waiting.
        assert_eq!(
            store.get_diff_status(&id).await?,
            DiffProposalStatus::Conflict
        );
        let again = store.approve_and_apply_diff(&id);
        assert!(format!("{again:?}").contains("no longer pending"));
        Ok(())
    }

    #[test]
    fn a_diff_never_joins_two_lines_into_one() {
        let base = "a\nb\nc\n";
        // The diff text itself may arrive without its last line ending.
        // That says nothing about the file: `+B` is still a whole line.
        let cut = "@@ -2,1 +2,1 @@\n-b\n+B";
        assert_eq!(apply_at_stated_lines(base, cut).as_deref(), Ok("a\nB\nc\n"));
        // A marker in the middle of the file would glue `B` to `c`.
        let marked = "@@ -2,1 +2,1 @@\n-b\n+B\n\\ No newline at end of file\n";
        let why = apply_at_stated_lines(base, marked)
            .err()
            .unwrap_or_default();
        assert!(why.contains("no line ending"), "{why}");
        // A last line with no ending: adding after it without replacing it
        // would give `bc`, one statement where the diff shows two.
        let bare = "a\nb";
        let after = "@@ -2,0 +3,1 @@\n+c\n";
        let why = apply_at_stated_lines(bare, after).err().unwrap_or_default();
        assert!(why.contains("hunk 1") && why.contains("join"), "{why}");
        let kept = "@@ -2,1 +2,2 @@\n b\n\\ No newline at end of file\n+c\n";
        assert!(apply_at_stated_lines(bare, kept).is_err());
        // The right way to write that change is accepted.
        let replaced = "@@ -2,1 +2,2 @@\n-b\n\\ No newline at end of file\n+b\n+c\n";
        assert_eq!(
            apply_at_stated_lines(bare, replaced).as_deref(),
            Ok("a\nb\nc\n")
        );
        // So is ending the file without a line ending on purpose.
        let strip = "@@ -3,1 +3,1 @@\n-c\n+c\n\\ No newline at end of file\n";
        assert_eq!(apply_at_stated_lines(base, strip).as_deref(), Ok("a\nb\nc"));
        // An added line that is empty and marked as the end of the file
        // adds nothing, and is still the end: more text after it is refused,
        // where it used to be dropped and the marker with it.
        let empty_mid = "@@ -1,1 +1,1 @@\n-a\n+\n\\ No newline at end of file\n";
        assert!(apply_at_stated_lines(base, empty_mid).is_err());
        let empty_end = "@@ -3,1 +3,1 @@\n-c\n+\n\\ No newline at end of file\n";
        assert_eq!(
            apply_at_stated_lines(base, empty_end).as_deref(),
            Ok("a\nb\n")
        );
    }

    #[test]
    fn a_header_with_an_impossible_line_number_is_refused_before_any_arithmetic() {
        let base = "a\n";
        for header in [
            "@@ -18446744073709551615,1 +1,1 @@",
            "@@ -1,18446744073709551615 +1,1 @@",
            "@@ -1,1 +99999999999999999999,1 @@",
            "@@ -4294967296000,1 +1,1 @@",
        ] {
            let diff = format!("{header}\n-a\n+b\n");
            let why = apply_at_stated_lines(base, &diff).err().unwrap_or_default();
            assert!(why.contains("too large"), "{header}: {why}");
        }
        // Digits in the lines of the diff are not a header, and neither is
        // the line of the file that git prints after the second `@@`.
        let long = "@@ -1,1 +1,1 @@\n-a\n+12345678901234567890\n";
        assert_eq!(
            apply_at_stated_lines(base, long).as_deref(),
            Ok("12345678901234567890\n")
        );
        let with_context = "@@ -1,1 +1,1 @@ const LIMIT:int64 = 10000000000;\n-a\n+b\n";
        assert_eq!(
            apply_at_stated_lines(base, with_context).as_deref(),
            Ok("b\n")
        );
    }

    #[test]
    fn lines_added_with_no_context_go_where_both_sides_of_the_header_say() {
        let base = "x = 1;\ny = 2;\n";
        // After line 1, which makes the new line line 2.
        let after_first = "@@ -1,0 +2,1 @@\n+guard();\n";
        assert_eq!(
            apply_at_stated_lines(base, after_first).as_deref(),
            Ok("x = 1;\nguard();\ny = 2;\n")
        );
        // At the top.
        let at_top = "@@ -0,0 +1 @@\n+guard();\n";
        assert_eq!(
            apply_at_stated_lines(base, at_top).as_deref(),
            Ok("guard();\nx = 1;\ny = 2;\n")
        );
        // "After line 1" and "at line 1" are two places, and nothing in the
        // hunk says which was meant: a reader of `+1` expects the top.
        let both = "@@ -1,0 +1,1 @@\n+guard();\n";
        let why = apply_at_stated_lines(base, both).err().unwrap_or_default();
        assert!(
            why.contains("hunk 1 only adds lines") && why.contains("line 2 of the result"),
            "{why}"
        );
        // The second hunk's place counts the line the first one added.
        let two = "@@ -0,0 +1,1 @@\n+top();\n@@ -2,0 +4,1 @@\n+end();\n";
        assert_eq!(
            apply_at_stated_lines(base, two).as_deref(),
            Ok("top();\nx = 1;\ny = 2;\nend();\n")
        );
        let stale = "@@ -0,0 +1,1 @@\n+top();\n@@ -2,0 +3,1 @@\n+end();\n";
        assert!(apply_at_stated_lines(base, stale).is_err());
        // A hunk with lines of the file in it is placed by those lines; a
        // wrong running offset on its new side changes nothing.
        let offset = "@@ -0,0 +1,1 @@\n+top();\n@@ -2,1 +2,1 @@\n-y = 2;\n+y = 3;\n";
        assert_eq!(
            apply_at_stated_lines(base, offset).as_deref(),
            Ok("top();\nx = 1;\ny = 3;\n")
        );
    }

    #[tokio::test]
    async fn waiting_proposals_are_capped_and_old_answers_are_dropped() -> ProtoResult<()> {
        let dir = tempfile::tempdir().map_err(storage)?;
        let base = "x = 1;\n";
        fs::write(dir.path().join("a.npk"), base).map_err(storage)?;
        let store = WorkbenchStateStore::new(dir.path());
        let diff = "@@ -1,1 +1,1 @@\n-x = 1;\n+x = 2;\n";
        let request = one_line_proposal("a.npk", base, diff);
        let mut ids = Vec::new();
        for _ in 0..MAX_PENDING_PROPOSALS {
            ids.push(store.propose_diff(&request).await?);
        }
        let full = store.propose_diff(&request).await;
        assert!(format!("{full:?}").contains("already waiting for review"));
        // Listed in the order they were made, though the ids are random.
        let listed: Vec<String> = store
            .list_proposals()
            .into_iter()
            .map(|p| p.proposal_id)
            .collect();
        assert_eq!(listed, ids);
        // Answering makes room, and answered proposals do not pile up.
        for round in 0..(MAX_KEPT_PROPOSALS * 2) {
            let id = store.propose_diff(&request).await;
            if let Ok(id) = id {
                store.reject_diff(&id, None)?;
            } else {
                let oldest = store
                    .list_proposals()
                    .into_iter()
                    .find(|p| p.status == DiffProposalStatus::PendingUserApproval)
                    .map(|p| p.proposal_id)
                    .unwrap_or_default();
                store.reject_diff(&oldest, None)?;
            }
            assert!(
                store.list_proposals().len() <= MAX_KEPT_PROPOSALS,
                "round {round}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn open_tabs_stay_bounded_however_many_places_an_agent_opens() -> ProtoResult<()> {
        let dir = tempfile::tempdir().map_err(storage)?;
        let store = WorkbenchStateStore::new(dir.path());
        for n in 0..(MAX_OPEN_TABS * 3) {
            store.open_location(&format!("src/f{n}.npk"), 1, 1).await?;
        }
        let tabs = store.get_context().await?.open_tabs;
        assert_eq!(tabs.len(), MAX_OPEN_TABS);
        // The newest are the ones kept.
        let last = format!("src/f{}.npk", MAX_OPEN_TABS * 3 - 1);
        assert_eq!(tabs.last(), Some(&last));
        Ok(())
    }

    #[tokio::test]
    async fn the_revision_changes_with_every_proposal_and_answer() -> ProtoResult<()> {
        let dir = tempfile::tempdir().map_err(storage)?;
        fs::write(dir.path().join("a.npk"), "one\n").map_err(storage)?;
        let store = WorkbenchStateStore::new(dir.path());
        let diff = "@@ -1,1 +1,1 @@\n-one\n+two\n";
        let request = one_line_proposal("a.npk", "one\n", diff);
        let mut seen = vec![store.proposals_revision()];
        let first = store.propose_diff(&request).await?;
        seen.push(store.proposals_revision());
        store.reject_diff(&first, None)?;
        seen.push(store.proposals_revision());
        let second = store.propose_diff(&request).await?;
        seen.push(store.proposals_revision());
        store.approve_and_apply_diff(&second)?;
        seen.push(store.proposals_revision());
        assert_eq!(store.proposals_revision(), seen[4]);
        let different: std::collections::BTreeSet<u64> = seen.iter().copied().collect();
        assert_eq!(different.len(), seen.len());
        Ok(())
    }

    #[tokio::test]
    async fn propose_diff_never_mutates_disk_until_approved() -> ProtoResult<()> {
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let file = dir.path().join("a.npk");
        let original = "mod:a;\nint32:x = 1i32;\n";
        fs::write(&file, original).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;

        let store = WorkbenchStateStore::new(dir.path());
        let id = store
            .propose_diff(&McpChatProposeDiffRequest {
                thread_id: Some("default".to_owned()),
                agent_badge: "Codex".to_owned(),
                title: "Bump literal".to_owned(),
                rationale_markdown: "Test".to_owned(),
                hunks: vec![DiffHunkInput {
                    rel_path: "a.npk".to_owned(),
                    expected_base_sha256: sha256_hex(original),
                    unified_diff: "@@ -2,1 +2,1 @@\n-int32:x = 1i32;\n+int32:x = 2i32;\n"
                        .to_owned(),
                }],
            })
            .await?;

        assert_eq!(
            store.get_diff_status(&id).await?,
            DiffProposalStatus::PendingUserApproval
        );
        assert_eq!(
            fs::read_to_string(&file).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?,
            original
        );

        let st = store.approve_and_apply_diff(&id)?;
        assert_eq!(st, DiffProposalStatus::Applied);
        assert!(store.reject_diff(&id, None).is_err());
        assert!(store.approve_and_apply_diff(&id).is_err());
        assert!(!store.read_buffer("a.npk", true)?.1);
        assert!(fs::read_to_string(&file)
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?
            .contains("2i32"));
        Ok(())
    }
}
