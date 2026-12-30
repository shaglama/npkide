import { useEffect, useMemo, useRef, useState, type DragEvent, type KeyboardEvent } from "react";
import {
  ancestorDirs,
  buildFileTree,
  dropDestination,
  filterFileTree,
  flattenVisibleTree,
  type FileDiagnosticCount,
  type TreeNode,
} from "./fileTree.js";

export interface FileExplorerPaneProps {
  readonly workspaceName: string;
  readonly files: readonly string[];
  readonly dirs: readonly string[];
  readonly drafts: readonly string[];
  /** Drafts that have never been written to disk. */
  readonly scratchPaths?: readonly string[];
  readonly activePath: string;
  readonly truncated?: boolean;
  readonly diagnostics?: Readonly<Record<string, FileDiagnosticCount>>;
  /** Single-character Git status badges keyed by workspace-relative path. */
  readonly gitStatuses?: Readonly<Record<string, string>>;
  readonly busy?: boolean;
  readonly onOpen: (relPath: string) => void;
  readonly onNewFile: (inDir: string) => void;
  readonly onNewFolder: (inDir: string) => void;
  readonly onRename: (relPath: string, kind: "file" | "dir") => void;
  readonly onDelete: (relPath: string, kind: "file" | "dir", nonEmpty: boolean) => void;
  readonly onMove: (fromRelPath: string, toRelPath: string, kind: "file" | "dir") => void;
}

const DRAG_MIME = "application/x-anvil-tree-item";

function fileTag(name: string): { readonly label: string; readonly cls: string } {
  if (name.endsWith(".npk")) return { label: "npk", cls: "npk-tree-tag-npk" };
  if (name.endsWith(".toml")) return { label: "toml", cls: "npk-tree-tag-cfg" };
  if (name.endsWith(".md")) return { label: "md", cls: "npk-tree-tag-doc" };
  const dot = name.lastIndexOf(".");
  if (dot > 0 && dot < name.length - 1 && name.length - dot <= 5) {
    return { label: name.slice(dot + 1).toLowerCase(), cls: "npk-tree-tag-other" };
  }
  return { label: "file", cls: "npk-tree-tag-other" };
}

function treeGitClass(code: string): string {
  if (code === "A" || code === "?") return "npk-tree-git-add";
  if (code === "D") return "npk-tree-git-del";
  if (code === "!") return "npk-tree-git-conflict";
  return "npk-tree-git-mod";
}

function treeGitLabel(code: string): string {
  switch (code) {
    case "M":
      return "Modified";
    case "A":
      return "Added";
    case "D":
      return "Deleted";
    case "R":
      return "Renamed";
    case "?":
      return "Untracked";
    case "!":
      return "Conflict";
    default:
      return code;
  }
}

function parentOf(path: string): string {
  const cut = path.lastIndexOf("/");
  return cut >= 0 ? path.slice(0, cut) : "";
}

/** Hierarchical workspace file explorer with create, rename, move, and delete. */
export function FileExplorerPane({
  workspaceName,
  files,
  dirs,
  drafts,
  scratchPaths = [],
  activePath,
  truncated = false,
  diagnostics = {},
  gitStatuses = {},
  busy = false,
  onOpen,
  onNewFile,
  onNewFolder,
  onRename,
  onDelete,
  onMove,
}: FileExplorerPaneProps) {
  const [filter, setFilter] = useState("");
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  const [dragging, setDragging] = useState<{
    readonly path: string;
    readonly kind: "file" | "dir";
  } | null>(null);
  const draggingRef = useRef<{
    readonly path: string;
    readonly kind: "file" | "dir";
  } | null>(null);
  const [dropDir, setDropDir] = useState<string | null>(null);
  const seededRoot = useRef(false);
  const treeRef = useRef<HTMLDivElement>(null);

  const fullTree = useMemo(
    () => buildFileTree({ files, dirs, drafts, scratchPaths, diagnostics, gitStatuses }),
    [files, dirs, drafts, scratchPaths, diagnostics, gitStatuses],
  );

  // On first load of a small/medium workspace, open top-level folders so files
  // inside `src/` are visible right away.
  useEffect(() => {
    if (seededRoot.current) return;
    const topDirs = fullTree.filter((n) => n.kind === "dir");
    if (!topDirs.length) return;
    seededRoot.current = true;
    if (topDirs.length <= 6) {
      setExpanded((prev) => {
        const next = new Set(prev);
        for (const d of topDirs) next.add(d.path);
        return next;
      });
    }
  }, [fullTree]);

  // Always reveal the currently active file's folder chain.
  useEffect(() => {
    if (!activePath) return;
    const ancestors = ancestorDirs(activePath);
    if (!ancestors.length) return;
    setExpanded((prev) => {
      if (ancestors.every((dir) => prev.has(dir))) return prev;
      const next = new Set(prev);
      for (const dir of ancestors) next.add(dir);
      return next;
    });
  }, [activePath]);

  const filtering = filter.trim().length > 0;
  const shownTree = useMemo(
    () => (filtering ? filterFileTree(fullTree, filter) : fullTree),
    [fullTree, filter, filtering],
  );
  const rows = useMemo(
    () => flattenVisibleTree(shownTree, expanded, filtering),
    [shownTree, expanded, filtering],
  );

  function toggleDir(path: string) {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  }

  function focusRow(index: number) {
    const items = treeRef.current?.querySelectorAll<HTMLElement>("[data-tree-row]");
    items?.[index]?.focus();
  }

  function onRowKeyDown(event: KeyboardEvent<HTMLDivElement>, node: TreeNode, index: number) {
    if (event.target !== event.currentTarget) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      if (index + 1 < rows.length) focusRow(index + 1);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      if (index > 0) focusRow(index - 1);
    } else if (event.key === "ArrowRight") {
      event.preventDefault();
      if (node.kind === "dir") {
        if (!expanded.has(node.path) && !filtering) toggleDir(node.path);
        else if (index + 1 < rows.length && rows[index + 1]!.depth > node.depth)
          focusRow(index + 1);
      }
    } else if (event.key === "ArrowLeft") {
      event.preventDefault();
      if (node.kind === "dir" && expanded.has(node.path) && !filtering) {
        toggleDir(node.path);
      } else {
        const parentPath = parentOf(node.path);
        if (parentPath) {
          const parentIdx = rows.findIndex((r) => r.kind === "dir" && r.path === parentPath);
          if (parentIdx >= 0) focusRow(parentIdx);
        }
      }
    } else if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      if (node.kind === "dir") toggleDir(node.path);
      else onOpen(node.path);
    } else if (event.key === "F2" && !busy) {
      event.preventDefault();
      onRename(node.path, node.kind);
    } else if (event.key === "Delete" && !busy) {
      event.preventDefault();
      onDelete(node.path, node.kind, node.kind === "dir" && node.children.length > 0);
    }
  }

  function handleDragStart(event: DragEvent, node: TreeNode) {
    if (busy) {
      event.preventDefault();
      return;
    }
    const payload = { path: node.path, kind: node.kind };
    draggingRef.current = payload;
    setDragging(payload);
    event.dataTransfer.effectAllowed = "move";
    event.dataTransfer.setData(DRAG_MIME, JSON.stringify(payload));
    event.dataTransfer.setData("text/plain", node.path);
  }

  function readDrag(event: DragEvent): { readonly path: string; readonly kind: "file" | "dir" } | null {
    if (draggingRef.current) return draggingRef.current;
    if (dragging) return dragging;
    const raw = event.dataTransfer.getData(DRAG_MIME);
    if (!raw) return null;
    try {
      const parsed = JSON.parse(raw) as { path?: unknown; kind?: unknown };
      if (typeof parsed.path === "string" && (parsed.kind === "file" || parsed.kind === "dir")) {
        return { path: parsed.path, kind: parsed.kind };
      }
    } catch {
      return null;
    }
    return null;
  }

  function handleDragOver(event: DragEvent, targetDir: string) {
    const item = readDrag(event);
    if (!item || !dropDestination(item.path, item.kind, targetDir)) return;
    event.preventDefault();
    event.stopPropagation();
    event.dataTransfer.dropEffect = "move";
    if (dropDir !== targetDir) setDropDir(targetDir);
  }

  function handleDrop(event: DragEvent, targetDir: string) {
    const item = readDrag(event);
    draggingRef.current = null;
    setDragging(null);
    setDropDir(null);
    if (!item) return;
    const dest = dropDestination(item.path, item.kind, targetDir);
    if (!dest) return;
    event.preventDefault();
    event.stopPropagation();
    if (targetDir) {
      setExpanded((prev) => new Set([...prev, targetDir]));
    }
    onMove(item.path, dest, item.kind);
  }

  function handleDragEnd() {
    draggingRef.current = null;
    setDragging(null);
    setDropDir(null);
  }

  return (
    <div
      className="npk-pane npk-explorer"
      onDragOver={(e) => handleDragOver(e, "")}
      onDrop={(e) => handleDrop(e, "")}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDropDir(null);
      }}
    >
      <div
        className={`npk-pane-header npk-explorer-header ${dropDir === "" ? "npk-tree-drop-target" : ""}`}
      >
        <span className="npk-pane-title npk-mono npk-explorer-root" title={workspaceName || "Workspace"}>
          {workspaceName || "Workspace"}
        </span>
        <span className="npk-inline-row npk-explorer-actions">
          <button
            type="button"
            className="npk-btn npk-btn-xs"
            aria-label="New file"
            title="New file in workspace root"
            disabled={busy}
            onClick={() => onNewFile("")}
          >
            + File
          </button>
          <button
            type="button"
            className="npk-btn npk-btn-xs"
            aria-label="New folder"
            title="New folder in workspace root"
            disabled={busy}
            onClick={() => onNewFolder("")}
          >
            + Dir
          </button>
          <button
            type="button"
            className="npk-btn npk-btn-xs"
            aria-label="Collapse folders"
            title="Collapse all folders"
            disabled={expanded.size === 0}
            onClick={() => setExpanded(new Set())}
          >
            −
          </button>
        </span>
      </div>

      <input
        type="search"
        className="npk-input npk-mono npk-explorer-filter"
        aria-label="Filter explorer"
        placeholder="Filter files…"
        value={filter}
        onChange={(e) => setFilter(e.target.value)}
      />

      {truncated ? (
        <div className="npk-sub npk-explorer-note">
          More files are not listed. Serve a subfolder to see them.
        </div>
      ) : null}

      <div
        ref={treeRef}
        className={`npk-tree ${dropDir === "" ? "npk-tree-drop-root" : ""}`}
        role="tree"
        aria-label="File explorer"
      >
        {rows.length === 0 ? (
          <div className="npk-sub npk-explorer-empty">
            {filtering ? `No files match "${filter.trim()}".` : "No files yet."}
          </div>
        ) : (
          rows.map((node, index) => {
            const isDir = node.kind === "dir";
            const isOpen = isDir && (filtering || expanded.has(node.path));
            const isActive = !isDir && node.path === activePath;
            const isDropTarget = isDir && dropDir === node.path;
            const tag = isDir ? null : fileTag(node.name);
            const showBadges = !isDir || !isOpen;
            return (
              <div
                key={`${node.kind}:${node.path}`}
                role="treeitem"
                tabIndex={0}
                data-tree-row
                data-path={node.path}
                data-kind={node.kind}
                aria-level={node.depth + 1}
                aria-expanded={isDir ? isOpen : undefined}
                aria-selected={isActive}
                draggable={!busy}
                onDragStart={(e) => handleDragStart(e, node)}
                onDragEnd={handleDragEnd}
                onDragOver={(e) => handleDragOver(e, isDir ? node.path : parentOf(node.path))}
                onDrop={(e) => handleDrop(e, isDir ? node.path : parentOf(node.path))}
                onKeyDown={(e) => onRowKeyDown(e, node, index)}
                onClick={() => {
                  if (isDir) toggleDir(node.path);
                  else onOpen(node.path);
                }}
                className={[
                  "npk-tree-row",
                  isActive ? "npk-tree-row-active" : "",
                  isDropTarget ? "npk-tree-drop-target" : "",
                ]
                  .filter(Boolean)
                  .join(" ")}
                style={{ paddingLeft: 8 + node.depth * 14 }}
                title={node.path}
              >
                <span className="npk-tree-lead" aria-hidden="true">
                  {isDir ? (isOpen ? "▾" : "▸") : ""}
                </span>
                {tag ? (
                  <span className={`npk-tree-tag npk-mono ${tag.cls}`}>{tag.label}</span>
                ) : null}
                <span className={`npk-tree-name npk-mono ${isDir ? "npk-tree-dir-name" : ""}`}>
                  {node.name}
                </span>
                {showBadges && node.dirty ? (
                  <span
                    className="npk-tree-dirty"
                    title={node.scratch ? "Unsaved new draft" : "Unsaved changes"}
                    aria-label="Unsaved"
                  >
                    ●
                  </span>
                ) : null}
                {showBadges && node.errors > 0 ? (
                  <span
                    className="npk-tree-count npk-text-err"
                    title={`${node.errors} error${node.errors === 1 ? "" : "s"}`}
                  >
                    {node.errors}
                  </span>
                ) : showBadges && node.warnings > 0 ? (
                  <span
                    className="npk-tree-count npk-text-warn"
                    title={`${node.warnings} warning${node.warnings === 1 ? "" : "s"}`}
                  >
                    {node.warnings}
                  </span>
                ) : null}
                {!isDir && node.gitStatus ? (
                  <span
                    className={`npk-tree-git npk-mono ${treeGitClass(node.gitStatus)}`}
                    title={`Git: ${treeGitLabel(node.gitStatus)}`}
                    aria-label={`Git ${treeGitLabel(node.gitStatus)}`}
                  >
                    {node.gitStatus}
                  </span>
                ) : showBadges && isDir && node.gitChanged ? (
                  <span
                    className="npk-tree-git-dot"
                    title="Contains Git changes"
                    aria-hidden="true"
                  >
                    •
                  </span>
                ) : null}
                <span
                  className="npk-tree-row-actions"
                  onClick={(e) => e.stopPropagation()}
                  onKeyDown={(e) => e.stopPropagation()}
                >
                  {isDir ? (
                    <>
                      <button
                        type="button"
                        className="npk-tree-action"
                        aria-label={`New file in ${node.path}`}
                        title={`New file in ${node.path}`}
                        disabled={busy}
                        onClick={() => onNewFile(node.path)}
                      >
                        +
                      </button>
                      <button
                        type="button"
                        className="npk-tree-action"
                        aria-label={`New folder in ${node.path}`}
                        title={`New folder in ${node.path}`}
                        disabled={busy}
                        onClick={() => onNewFolder(node.path)}
                      >
                        ⊞
                      </button>
                    </>
                  ) : null}
                  <button
                    type="button"
                    className="npk-tree-action"
                    aria-label={`Rename or move ${node.path}`}
                    title={`Rename or move ${node.path} (F2)`}
                    disabled={busy}
                    onClick={() => onRename(node.path, node.kind)}
                  >
                    ✎
                  </button>
                  <button
                    type="button"
                    className="npk-tree-action npk-tree-action-danger"
                    aria-label={`Delete ${node.path}`}
                    title={`Delete ${node.path}`}
                    disabled={busy}
                    onClick={() =>
                      onDelete(node.path, node.kind, isDir && node.children.length > 0)
                    }
                  >
                    ×
                  </button>
                </span>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
