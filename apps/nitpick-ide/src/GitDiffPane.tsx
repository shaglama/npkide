import { useEffect, useRef, useState } from "react";
import type { GitDiffPayload } from "./apiClient.js";
import { ensureNitpickMonacoRegistered, monaco } from "./nitpickMonaco.js";
import type { AnvilTheme } from "./terminalHelpers.js";

export interface GitDiffPaneProps {
  readonly diff: GitDiffPayload | null;
  readonly loading: boolean;
  readonly error: string | null;
  readonly theme: AnvilTheme;
  readonly busy: boolean;
  readonly onStage: (relPath: string) => void;
  readonly onUnstage: (relPath: string) => void;
  readonly onOpenFile: (relPath: string) => void;
  readonly onRefresh: () => void;
}

function languageOf(path: string): string {
  return path.endsWith(".npk") ? "nitpick" : "plaintext";
}

/** Side-by-side (or inline) Monaco diff viewer for Git working tree and index changes. */
export function GitDiffPane({
  diff,
  loading,
  error,
  theme,
  busy,
  onStage,
  onUnstage,
  onOpenFile,
  onRefresh,
}: GitDiffPaneProps) {
  const hostRef = useRef<HTMLDivElement>(null);
  const editorRef = useRef<monaco.editor.IStandaloneDiffEditor | null>(null);
  const modelsRef = useRef<{
    original: monaco.editor.ITextModel;
    modified: monaco.editor.ITextModel;
  } | null>(null);
  const [sideBySide, setSideBySide] = useState(true);
  const themeRef = useRef(theme);
  themeRef.current = theme;

  const canRenderEditor = !!diff && !diff.binary && !diff.truncated;

  useEffect(() => {
    const host = hostRef.current;
    if (!host || !canRenderEditor) return;
    ensureNitpickMonacoRegistered();
    const diffEditor = monaco.editor.createDiffEditor(host, {
      theme: themeRef.current,
      readOnly: true,
      originalEditable: false,
      renderSideBySide: sideBySide,
      useInlineViewWhenSpaceIsLimited: false,
      automaticLayout: true,
      minimap: { enabled: false },
      fontSize: 13,
      lineHeight: 20,
      scrollBeyondLastLine: false,
      fontFamily: "JetBrains Mono, Fira Code, ui-monospace, monospace",
    });
    editorRef.current = diffEditor;
    return () => {
      diffEditor.setModel(null);
      if (modelsRef.current) {
        modelsRef.current.original.dispose();
        modelsRef.current.modified.dispose();
        modelsRef.current = null;
      }
      diffEditor.dispose();
      editorRef.current = null;
    };
    // Recreate only when transitioning between empty/binary and editable diff host.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [canRenderEditor]);

  useEffect(() => {
    const diffEditor = editorRef.current;
    if (!diffEditor || !diff || diff.binary || diff.truncated) return;
    const lang = languageOf(diff.relPath);
    const original = monaco.editor.createModel(diff.original, lang);
    const modified = monaco.editor.createModel(diff.modified, lang);
    const previous = modelsRef.current;
    modelsRef.current = { original, modified };
    diffEditor.setModel({ original, modified });
    if (previous) {
      previous.original.dispose();
      previous.modified.dispose();
    }
  }, [diff]);

  useEffect(() => {
    editorRef.current?.updateOptions({
      renderSideBySide: sideBySide,
      useInlineViewWhenSpaceIsLimited: false,
    });
  }, [sideBySide]);

  useEffect(() => {
    monaco.editor.setTheme(theme);
  }, [theme]);

  if (!diff && !loading && !error) {
    return (
      <div className="npk-pane anvil-empty">
        Select a changed file in the Git pane to compare it side by side.
      </div>
    );
  }

  return (
    <div className="npk-pane npk-git-diff-pane">
      <div className="npk-pane-header npk-git-diff-header">
        <div className="npk-inline-row npk-git-diff-title">
          <strong className="npk-mono">{diff?.relPath ?? "Diff"}</strong>
          {diff && (
            <span className="npk-sub npk-mono">
              {diff.originalLabel} → {diff.modifiedLabel}
            </span>
          )}
        </div>
        <div className="npk-inline-row npk-git-diff-actions">
          <button
            type="button"
            className="npk-btn npk-btn-xs"
            onClick={() => setSideBySide((s) => !s)}
            title="Toggle side-by-side or inline diff"
          >
            {sideBySide ? "Inline" : "Side by side"}
          </button>
          {diff && (
            <>
              {diff.staged ? (
                <button
                  type="button"
                  className="npk-btn npk-btn-xs"
                  disabled={busy}
                  onClick={() => onUnstage(diff.relPath)}
                >
                  Unstage
                </button>
              ) : (
                <button
                  type="button"
                  className="npk-btn npk-btn-xs"
                  disabled={busy}
                  onClick={() => onStage(diff.relPath)}
                >
                  Stage
                </button>
              )}
              <button
                type="button"
                className="npk-btn npk-btn-xs"
                onClick={() => onOpenFile(diff.relPath)}
              >
                Open file
              </button>
              <button
                type="button"
                className="npk-btn npk-btn-xs"
                disabled={loading}
                onClick={onRefresh}
              >
                Refresh
              </button>
            </>
          )}
        </div>
      </div>
      {error && <div className="npk-alert npk-alert-err">{error}</div>}
      {loading && !diff && <div className="npk-sub">Loading diff…</div>}
      {diff?.binary ? (
        <div className="npk-pane anvil-empty">
          Binary file ({diff.relPath}) — side-by-side text diff is not available.
        </div>
      ) : diff?.truncated ? (
        <div className="npk-pane anvil-empty">
          {diff.relPath} is larger than 4 MiB — side-by-side diff preview skipped.
        </div>
      ) : canRenderEditor ? (
        <div ref={hostRef} className="npk-git-diff-host" aria-label="Side-by-side Git diff" />
      ) : null}
    </div>
  );
}
