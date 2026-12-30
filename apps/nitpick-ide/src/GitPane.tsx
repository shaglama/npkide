import { useState, type KeyboardEvent } from "react";
import type { GitFileChange, GitStatus } from "./apiClient.js";
import {
  branchDisplayName,
  gitStatusBadgeClass,
  gitStatusLabel,
  splitFilePath,
  totalGitChanges,
} from "./gitHelpers.js";

export interface GitPaneProps {
  readonly online: boolean;
  readonly status: GitStatus | null;
  readonly busy: boolean;
  readonly error: string | null;
  readonly unsavedDraftCount: number;
  readonly selectedDiff: { readonly relPath: string; readonly staged: boolean } | null;
  readonly onRefresh: () => void;
  readonly onSelectDiff: (relPath: string, staged: boolean) => void;
  readonly onOpenFile: (relPath: string) => void;
  readonly onStage: (relPath: string) => void;
  readonly onStageAll: () => void;
  readonly onUnstage: (relPath: string) => void;
  readonly onUnstageAll: () => void;
  readonly onDiscard: (relPath: string, untracked: boolean) => void;
  readonly onCommit: (message: string) => Promise<boolean>;
  readonly onSwitchBranch: (branch: string, create: boolean) => Promise<boolean>;
  readonly onPull: () => void;
  readonly onPush: () => void;
}

export function GitPane({
  online,
  status,
  busy,
  error,
  unsavedDraftCount,
  selectedDiff,
  onRefresh,
  onSelectDiff,
  onOpenFile,
  onStage,
  onStageAll,
  onUnstage,
  onUnstageAll,
  onDiscard,
  onCommit,
  onSwitchBranch,
  onPull,
  onPush,
}: GitPaneProps) {
  const [message, setMessage] = useState("");
  const [creatingBranch, setCreatingBranch] = useState(false);
  const [newBranch, setNewBranch] = useState("");
  const [showCommits, setShowCommits] = useState(true);

  if (!online) {
    return <div className="npk-pane anvil-empty">Connect to nitpickd to use Git.</div>;
  }
  if (!status) {
    return <div className="npk-pane anvil-empty">Checking Git status…</div>;
  }
  if (!status.available) {
    return <div className="npk-pane anvil-empty">Git is not installed on PATH.</div>;
  }
  if (!status.isRepo) {
    return (
      <div className="npk-pane anvil-empty">
        <p>This workspace is not a Git repository.</p>
        <button type="button" className="npk-btn" disabled={busy} onClick={onRefresh}>
          Refresh
        </button>
      </div>
    );
  }

  const total = totalGitChanges(status);
  const outside = status.stagedOutside.length;
  // A merge can end with this branch's own text, and then nothing is staged.
  const canCommit =
    (status.staged.length > 0 || (status.merging && status.conflicts.length === 0)) &&
    message.trim().length > 0 &&
    !busy;

  async function submitCommit() {
    if (!canCommit) return;
    const ok = await onCommit(message);
    if (ok) setMessage("");
  }

  async function submitNewBranch() {
    const trimmed = newBranch.trim();
    if (!trimmed || busy) return;
    const ok = await onSwitchBranch(trimmed, true);
    if (ok) {
      setNewBranch("");
      setCreatingBranch(false);
    }
  }

  function onMessageKeyDown(e: KeyboardEvent<HTMLTextAreaElement>) {
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
      e.preventDefault();
      void submitCommit();
    }
  }

  const renderRow = (item: GitFileChange, kind: "staged" | "unstaged" | "untracked" | "conflict") => {
    const isStaged = kind === "staged";
    const isSelected =
      selectedDiff?.relPath === item.relPath && selectedDiff?.staged === isStaged;
    const { name, dir } = splitFilePath(item.relPath);
    return (
      <div
        key={`${kind}:${item.relPath}`}
        data-git-row
        data-path={item.relPath}
        data-section={kind}
        className={`npk-git-row ${isSelected ? "npk-git-row-active" : ""}`}
        title={item.origPath ? `${item.origPath} → ${item.relPath}` : item.relPath}
        onClick={() => onSelectDiff(item.relPath, isStaged)}
      >
        <span
          className={`npk-git-badge npk-mono ${gitStatusBadgeClass(item.status)}`}
          title={gitStatusLabel(item.status)}
        >
          {item.status}
        </span>
        <span className="npk-git-file">
          <span className="npk-git-filename npk-mono">{name}</span>
          {dir && <span className="npk-git-dir npk-mono">{dir}</span>}
        </span>
        <span
          className="npk-git-row-actions"
          onClick={(e) => e.stopPropagation()}
          onKeyDown={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            className="npk-tree-action"
            aria-label={`Open ${item.relPath}`}
            title={`Open ${item.relPath}`}
            onClick={() => onOpenFile(item.relPath)}
          >
            ↗
          </button>
          {kind === "staged" && (
            <button
              type="button"
              className="npk-tree-action"
              aria-label={`Unstage ${item.relPath}`}
              title={`Unstage ${item.relPath}`}
              disabled={busy}
              onClick={() => onUnstage(item.relPath)}
            >
              −
            </button>
          )}
          {kind === "conflict" && (
            <button
              type="button"
              className="npk-tree-action"
              aria-label={`Mark ${item.relPath} resolved`}
              title={`Mark ${item.relPath} resolved (stage it as it is saved)`}
              disabled={busy}
              onClick={() => onStage(item.relPath)}
            >
              +
            </button>
          )}
          {(kind === "unstaged" || kind === "untracked") && (
            <>
              <button
                type="button"
                className="npk-tree-action npk-tree-action-danger"
                aria-label={`Discard ${item.relPath}`}
                title={kind === "untracked" ? `Delete ${item.relPath}` : `Discard changes to ${item.relPath}`}
                disabled={busy}
                onClick={() => onDiscard(item.relPath, kind === "untracked")}
              >
                ↺
              </button>
              <button
                type="button"
                className="npk-tree-action"
                aria-label={`Stage ${item.relPath}`}
                title={`Stage ${item.relPath}`}
                disabled={busy}
                onClick={() => onStage(item.relPath)}
              >
                +
              </button>
            </>
          )}
        </span>
      </div>
    );
  };

  return (
    <div className="npk-pane npk-git-pane">
      <div className="npk-pane-header npk-git-header">
        <span className="npk-pane-title npk-mono" title={status.repoRoot ?? undefined}>
          ⎇ {branchDisplayName(status)}
        </span>
        <span className="npk-inline-row npk-git-header-actions">
          <button
            type="button"
            className="npk-btn npk-btn-xs"
            disabled={busy}
            aria-label="New branch"
            title="Create and switch to a new branch"
            onClick={() => setCreatingBranch((v) => !v)}
          >
            + Branch
          </button>
          <button
            type="button"
            className="npk-btn npk-btn-xs"
            disabled={busy}
            aria-label="Refresh Git status"
            title="Refresh Git status"
            onClick={onRefresh}
          >
            ↻
          </button>
        </span>
      </div>

      <div className="npk-git-branch-row">
        <select
          aria-label="Git branch"
          className="npk-select npk-mono npk-git-branch-select"
          value={status.detached ? "" : (status.branch ?? "")}
          disabled={busy || status.branches.length === 0}
          onChange={(e) => {
            if (e.target.value && e.target.value !== status.branch) {
              void onSwitchBranch(e.target.value, false);
            }
          }}
        >
          {status.detached && <option value="">{branchDisplayName(status)}</option>}
          {status.branches.map((b) => (
            <option key={b.name} value={b.name}>
              {b.name}
            </option>
          ))}
        </select>
        <button
          type="button"
          className="npk-btn npk-btn-xs"
          disabled={busy || !status.hasRemote}
          title={status.hasRemote ? "Pull from remote" : "No remote configured"}
          onClick={onPull}
        >
          Pull{status.behind > 0 ? ` ↓${status.behind}` : ""}
        </button>
        <button
          type="button"
          className="npk-btn npk-btn-xs"
          disabled={busy || !status.hasRemote || status.unborn}
          title={status.hasRemote ? "Push to remote" : "No remote configured"}
          onClick={onPush}
        >
          Push{status.ahead > 0 ? ` ↑${status.ahead}` : ""}
        </button>
      </div>

      {creatingBranch && (
        <form
          className="npk-git-new-branch"
          onSubmit={(e) => {
            e.preventDefault();
            void submitNewBranch();
          }}
        >
          <input
            type="text"
            className="npk-input npk-mono"
            aria-label="New branch name"
            placeholder="feature/my-branch"
            autoFocus
            value={newBranch}
            onChange={(e) => setNewBranch(e.target.value)}
          />
          <button
            type="submit"
            className="npk-btn npk-btn-xs npk-btn-primary"
            disabled={busy || !newBranch.trim()}
          >
            Create
          </button>
          <button
            type="button"
            className="npk-btn npk-btn-xs"
            onClick={() => {
              setCreatingBranch(false);
              setNewBranch("");
            }}
          >
            Cancel
          </button>
        </form>
      )}

      {error && <div className="npk-alert npk-alert-err">{error}</div>}

      <div className="npk-git-commit-box">
        <textarea
          className="npk-input npk-git-commit-msg"
          aria-label="Commit message"
          placeholder="Commit message (Ctrl/Cmd+Enter to commit)…"
          rows={3}
          value={message}
          disabled={busy}
          onChange={(e) => setMessage(e.target.value)}
          onKeyDown={onMessageKeyDown}
        />
        <button
          type="button"
          className="npk-btn npk-btn-primary"
          disabled={!canCommit}
          onClick={() => void submitCommit()}
        >
          Commit{status.staged.length > 0 ? ` (${status.staged.length})` : ""}
        </button>
        {status.merging && (
          <div className="npk-sub">
            {status.conflicts.length > 0
              ? "A merge has conflicts. Edit and save each file below, then mark it resolved with +."
              : "Commit to finish the merge."}
          </div>
        )}
        {outside > 0 && (
          <div className="npk-sub" title={status.stagedOutside.join("\n")}>
            {outside} staged {outside === 1 ? "file" : "files"} outside this folder will be committed
            too.
          </div>
        )}
        {unsavedDraftCount > 0 && (
          <div className="npk-sub">
            {unsavedDraftCount} open {unsavedDraftCount === 1 ? "file has" : "files have"} unsaved
            edits. Save before staging.
          </div>
        )}
      </div>

      <div className="npk-git-lists">
        {status.conflicts.length > 0 && (
          <div className="npk-section">
            <div className="npk-git-section-head">
              <span className="npk-section-label npk-text-err">
                Merge Conflicts ({status.conflicts.length})
              </span>
            </div>
            {status.conflicts.map((item) => renderRow(item, "conflict"))}
          </div>
        )}

        <div className="npk-section">
          <div className="npk-git-section-head">
            <span className="npk-section-label">Staged Changes ({status.staged.length})</span>
            {status.staged.length > 0 && (
              <button
                type="button"
                className="npk-btn npk-btn-xs"
                disabled={busy}
                onClick={onUnstageAll}
              >
                Unstage all
              </button>
            )}
          </div>
          {status.staged.map((item) => renderRow(item, "staged"))}
        </div>

        <div className="npk-section">
          <div className="npk-git-section-head">
            <span className="npk-section-label">
              Changes ({status.unstaged.length + status.untracked.length})
            </span>
            {status.unstaged.length + status.untracked.length > 0 && (
              <button
                type="button"
                className="npk-btn npk-btn-xs"
                disabled={busy}
                onClick={onStageAll}
              >
                Stage all
              </button>
            )}
          </div>
          {status.unstaged.map((item) => renderRow(item, "unstaged"))}
          {status.untracked.map((item) => renderRow(item, "untracked"))}
        </div>

        {total === 0 && !status.merging && <div className="npk-sub npk-explorer-empty">Working tree clean.</div>}

        {status.recentCommits.length > 0 && (
          <div className="npk-section npk-git-commits">
            <div className="npk-git-section-head">
              <button
                type="button"
                className="npk-link-btn npk-section-label npk-git-commits-toggle"
                aria-expanded={showCommits}
                onClick={() => setShowCommits((v) => !v)}
              >
                {showCommits ? "▾" : "▸"} Recent Commits ({status.recentCommits.length})
              </button>
            </div>
            {showCommits && (
              <div className="npk-git-commit-list" role="list" aria-label="Recent commits">
                {status.recentCommits.map((commit) => (
                  <div
                    key={commit.oid}
                    role="listitem"
                    className="npk-git-commit-row"
                    title={`${commit.oid} · ${commit.subject} — ${commit.author} (${commit.relativeTime})`}
                  >
                    <span className="npk-git-commit-oid npk-mono">{commit.oid}</span>
                    <span className="npk-git-commit-body">
                      <span className="npk-git-commit-subject">{commit.subject}</span>
                      <span className="npk-git-commit-meta">
                        {commit.author} · {commit.relativeTime}
                      </span>
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
