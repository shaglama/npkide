#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use nitpick_proto::domain::{
    DiffProposalStatus, McpChatProposeDiffRequest, WorkbenchContext,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::WorkbenchBridgePort;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub fn validate_safe_rel_path(rel_path: &str) -> ProtoResult<()> {
    let p = Path::new(rel_path);
    if rel_path.is_empty() || p.is_absolute() {
        return Err(NitpickProtoError::UnsafePath {
            path: rel_path.to_owned(),
        });
    }
    for c in p.components() {
        if matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
            return Err(NitpickProtoError::UnsafePath {
                path: rel_path.to_owned(),
            });
        }
    }
    Ok(())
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

#[derive(Debug)]
struct InnerState {
    context: WorkbenchContext,
    unsaved_buffers: BTreeMap<String, String>,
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
                context: WorkbenchContext {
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
                pane_snapshots: BTreeMap::new(),
                proposals: BTreeMap::new(),
            }),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn set_unsaved_buffer(&self, rel_path: &str, content: String) -> ProtoResult<()> {
        validate_safe_rel_path(rel_path)?;
        let mut guard = self.inner.lock().map_err(|_| NitpickProtoError::StorageOrIo {
            detail: "wb mutex poisoned".to_owned(),
        })?;
        guard.unsaved_buffers.insert(rel_path.to_owned(), content);
        if !guard.context.open_tabs.iter().any(|t| t == rel_path) {
            guard.context.open_tabs.push(rel_path.to_owned());
        }
        Ok(())
    }

    pub fn read_buffer(&self, rel_path: &str, prefer_unsaved: bool) -> ProtoResult<(String, bool, String)> {
        validate_safe_rel_path(rel_path)?;
        let guard = self.inner.lock().map_err(|_| NitpickProtoError::StorageOrIo {
            detail: "wb mutex poisoned".to_owned(),
        })?;
        if prefer_unsaved {
            if let Some(buf) = guard.unsaved_buffers.get(rel_path) {
                return Ok((buf.clone(), true, sha256_hex(buf)));
            }
        }
        drop(guard);
        let full = self.workspace_root.join(rel_path);
        let text = fs::read_to_string(&full).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to read {}: {e}", full.display()),
        })?;
        Ok((text.clone(), false, sha256_hex(&text)))
    }

    pub fn unsaved_buffers(&self) -> BTreeMap<String, String> {
        self.inner
            .lock()
            .map(|g| g.unsaved_buffers.clone())
            .unwrap_or_default()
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
    pub fn reject_diff(&self, proposal_id: &str, feedback: Option<String>) -> ProtoResult<DiffProposalStatus> {
        let mut guard = self.inner.lock().map_err(|_| NitpickProtoError::StorageOrIo {
            detail: "wb mutex poisoned".to_owned(),
        })?;
        let prop = guard
            .proposals
            .get_mut(proposal_id)
            .ok_or_else(|| NitpickProtoError::StorageOrIo {
                detail: format!("unknown proposal {proposal_id}"),
            })?;
        prop.status = DiffProposalStatus::Rejected;
        prop.user_feedback = feedback;
        Ok(prop.status)
    }

    /// Applies an approved diff proposal after re-checking base SHA-256 hashes.
    pub fn approve_and_apply_diff(&self, proposal_id: &str) -> ProtoResult<DiffProposalStatus> {
        let req = {
            let mut guard = self.inner.lock().map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "wb mutex poisoned".to_owned(),
            })?;
            let prop = guard
                .proposals
                .get_mut(proposal_id)
                .ok_or_else(|| NitpickProtoError::StorageOrIo {
                    detail: format!("unknown proposal {proposal_id}"),
                })?;
            if prop.status != DiffProposalStatus::PendingUserApproval {
                return Ok(prop.status);
            }
            prop.request.clone()
        };

        // Pre-validate every hunk before mutating disk
        let mut writes: Vec<(PathBuf, String, String)> = Vec::new();
        for hunk in &req.hunks {
            validate_safe_rel_path(&hunk.rel_path)?;
            let target = self.workspace_root.join(&hunk.rel_path);
            let current = fs::read_to_string(&target).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("failed to read {}: {e}", target.display()),
            })?;
            let actual_sha = sha256_hex(&current);
            if actual_sha != hunk.expected_base_sha256 {
                if let Ok(mut guard) = self.inner.lock() {
                    if let Some(p) = guard.proposals.get_mut(proposal_id) {
                        p.status = DiffProposalStatus::Conflict;
                    }
                }
                return Err(NitpickProtoError::DiffBaseShaMismatch {
                    rel_path: hunk.rel_path.clone(),
                    expected: hunk.expected_base_sha256.clone(),
                    actual: actual_sha,
                });
            }
            let patched = apply_simple_unified_diff(&current, &hunk.unified_diff);
            writes.push((target, hunk.rel_path.clone(), patched));
        }

        for (target, rel, content) in writes {
            fs::write(&target, &content).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("failed to write {}: {e}", target.display()),
            })?;
            let _ = self.set_unsaved_buffer(&rel, content);
        }

        if let Ok(mut guard) = self.inner.lock() {
            if let Some(p) = guard.proposals.get_mut(proposal_id) {
                p.status = DiffProposalStatus::Applied;
            }
        }
        Ok(DiffProposalStatus::Applied)
    }
}

fn apply_simple_unified_diff(original: &str, diff: &str) -> String {
    let mut lines: Vec<String> = original.lines().map(str::to_owned).collect();
    let mut cursor: usize = 0;
    for dline in diff.lines() {
        if let Some(hdr) = dline.strip_prefix("@@ -") {
            let start_num = hdr
                .split([',', ' '])
                .next()
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1);
            cursor = start_num.saturating_sub(1).min(lines.len());
        } else if let Some(added) = dline.strip_prefix('+') {
            if !dline.starts_with("+++") {
                lines.insert(cursor.min(lines.len()), added.to_owned());
                cursor += 1;
            }
        } else if dline.starts_with('-') && !dline.starts_with("---") {
            if cursor < lines.len() {
                lines.remove(cursor);
            }
        } else if dline.starts_with(' ') {
            cursor += 1;
        }
    }
    let mut out = lines.join("\n");
    if original.ends_with('\n') || !out.is_empty() {
        out.push('\n');
    }
    out
}

#[async_trait]
impl WorkbenchBridgePort for WorkbenchStateStore {
    async fn get_context(&self) -> ProtoResult<WorkbenchContext> {
        let guard = self.inner.lock().map_err(|_| NitpickProtoError::StorageOrIo {
            detail: "wb mutex poisoned".to_owned(),
        })?;
        Ok(guard.context.clone())
    }

    async fn open_location(&self, rel_path: &str, line: u32, col: u32) -> ProtoResult<()> {
        validate_safe_rel_path(rel_path)?;
        let mut guard = self.inner.lock().map_err(|_| NitpickProtoError::StorageOrIo {
            detail: "wb mutex poisoned".to_owned(),
        })?;
        guard.context.active_file_rel_path = Some(rel_path.to_owned());
        guard.context.cursor_line = line.max(1);
        guard.context.cursor_col = col.max(1);
        if !guard.context.open_tabs.iter().any(|t| t == rel_path) {
            guard.context.open_tabs.push(rel_path.to_owned());
        }
        Ok(())
    }

    async fn get_pane_snapshot(&self, pane_kind: &str) -> ProtoResult<serde_json::Value> {
        let guard = self.inner.lock().map_err(|_| NitpickProtoError::StorageOrIo {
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
        for hunk in &req.hunks {
            validate_safe_rel_path(&hunk.rel_path)?;
        }
        let id = format!("prop_{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        let mut guard = self.inner.lock().map_err(|_| NitpickProtoError::StorageOrIo {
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
        let guard = self.inner.lock().map_err(|_| NitpickProtoError::StorageOrIo {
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
                    unified_diff: "@@ -2,1 +2,1 @@\n-int32:x = 1i32;\n+int32:x = 2i32;\n".to_owned(),
                }],
            })
            .await?;

        assert_eq!(store.get_diff_status(&id).await?, DiffProposalStatus::PendingUserApproval);
        assert_eq!(
            fs::read_to_string(&file).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?,
            original
        );

        let st = store.approve_and_apply_diff(&id)?;
        assert_eq!(st, DiffProposalStatus::Applied);
        assert!(fs::read_to_string(&file)
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?
            .contains("2i32"));
        Ok(())
    }
}
