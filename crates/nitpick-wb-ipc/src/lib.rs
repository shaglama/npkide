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
    if rel_path
        .split('/')
        .any(|c| matches!(c, "" | "." | ".." | ".git" | ".nitpick"))
        || !Path::new(rel_path)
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
    }
    tmp.as_file().sync_all().map_err(storage)?;
    Ok(tmp)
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

#[derive(Debug)]
struct InnerState {
    reveal: Option<RevealRequest>,
    context: WorkbenchContext,
    unsaved_buffers: BTreeMap<String, String>,
    analysis_generation: u64,
    pane_snapshots: BTreeMap<String, serde_json::Value>,
    proposals: BTreeMap<String, StoredDiffProposal>,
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
        if !guard.context.open_tabs.iter().any(|t| t == rel_path) {
            guard.context.open_tabs.push(rel_path.to_owned());
        }
        Ok(())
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
        tabs.truncate(64);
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

    pub fn list_proposals(&self) -> Vec<StoredDiffProposal> {
        self.inner
            .lock()
            .map(|g| g.proposals.values().cloned().collect())
            .unwrap_or_default()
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
            let target = self.resolve(&hunk.rel_path)?;
            let current = fs::read_to_string(&target).map_err(storage)?;
            let actual = sha256_hex(&current);
            if actual != hunk.expected_base_sha256 {
                prop.status = DiffProposalStatus::Conflict;
                return Err(NitpickProtoError::DiffBaseShaMismatch {
                    rel_path: hunk.rel_path.clone(),
                    expected: hunk.expected_base_sha256.clone(),
                    actual,
                });
            }
            let patch = diffy::Patch::from_str(&hunk.unified_diff).map_err(storage)?;
            let patched = diffy::apply(&current, &patch).map_err(storage)?;
            if patched == current {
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
        if !guard.context.open_tabs.iter().any(|t| t == rel_path) {
            guard.context.open_tabs.push(rel_path.to_owned());
        }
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
            let patch = diffy::Patch::from_str(&hunk.unified_diff).map_err(storage)?;
            if patch.hunks().is_empty() {
                return Err(storage("missing unified diff hunks"));
            }
        }
        let id = new_proposal_id(self.next_id.fetch_add(1, Ordering::SeqCst));
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "wb mutex poisoned".to_owned(),
            })?;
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
        // `sub/` becomes unwritable, so staging the second file fails:
        // the first file must stay exactly as it was.
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o500)).map_err(storage)?;
        let outcome = store.approve_and_apply_diff(&id);
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o700)).map_err(storage)?;
        assert!(outcome.is_err());
        assert_eq!(fs::read_to_string(&a).map_err(storage)?, original_a);
        assert_eq!(fs::read_to_string(&b).map_err(storage)?, original_b);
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
