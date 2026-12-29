import { useCallback, useEffect, useRef, useState } from "react";
import { fetchFile, fetchFiles, saveFile } from "./apiClient.js";
import { ensureNitpickMonacoRegistered, monaco } from "./nitpickMonaco.js";

export interface Document {
  path: string;
  model: monaco.editor.ITextModel;
  view: monaco.editor.ICodeEditorViewState | null;
  savedVersion: number;
  sha256: string;
}

export function changed(doc: Document) {
  return doc.model.getAlternativeVersionId() !== doc.savedVersion;
}

/** Disposes a model after the current commit: the editor still bound to it
 *  saves its view state from the model during cleanup. */
function deferDispose(model: monaco.editor.ITextModel) {
  window.setTimeout(() => {
    if (!model.isDisposed()) model.dispose();
  }, 0);
}

export function useWorkspace(status: (message: string) => void, invalidate: () => void) {
  // Retain undo history and the original disk hash with each draft. Clean files
  // can be read afresh when revisited, so large projects don't fill memory.
  const documents = useRef(new Map<string, Document>());
  const current = useRef<Document | null>(null);
  const previousPath = useRef<string | null>(null);
  const [active, setActive] = useState<Document | null>(null);
  const [files, setFiles] = useState<string[]>([]);
  const [filesTruncated, setFilesTruncated] = useState(false);
  const [workspaceRoot, setWorkspaceRoot] = useState("");
  const [drafts, setDrafts] = useState<string[]>([]);
  const [online, setOnline] = useState(false);
  const [saving, setSaving] = useState(false);
  const [dialog, setDialog] = useState<"new" | "copy" | null>(null);
  const loading = useRef(0);
  const savePending = useRef(false);

  const updateDrafts = useCallback(() => {
    const paths = [...documents.current.values()].filter(changed).map((d) => d.path);
    // Typing in an already dirty document should not rerender every docked panel.
    setDrafts((prev) =>
      prev.length === paths.length && paths.every((path, i) => path === prev[i]) ? prev : paths,
    );
  }, []);

  const open = useCallback(
    async (
      path: string,
      source?: string,
      reload = false,
      opts?: { keepAnalysis?: boolean },
    ) => {
      if (savePending.current) return;
      const request = ++loading.current;
      const previous = current.current;
      const version = previous?.model.getVersionId();
      let doc = documents.current.get(path);
      if (reload && doc && changed(doc) && !window.confirm(`Discard unsaved changes to ${path}?`))
        return;
      if (source !== undefined && doc && changed(doc)) {
        status(`A draft of ${path} is already open. Save it before loading the example.`);
        return;
      }
      if (reload || !doc || source !== undefined) {
        const disk = source === undefined ? await fetchFile(path) : null;
        if (request !== loading.current) return;
        if (source === undefined && !disk) {
          status(`Could not open ${path}. The current editor was left unchanged.`);
          return;
        }
        if (doc && doc === previous && doc.model.getVersionId() !== version) {
          status("The document changed while loading. Kept your edits.");
          return;
        }
        ensureNitpickMonacoRegistered();
        const model = monaco.editor.createModel(
          source ?? disk?.content ?? "",
          path.endsWith(".npk") ? "nitpick" : "plaintext",
        );
        const next = {
          path,
          model,
          view: null,
          savedVersion: disk ? model.getAlternativeVersionId() : -1,
          sha256: disk?.sha256 ?? "",
        };
        model.onDidChangeContent(() => {
          if (current.current !== next) return;
          invalidate();
          monaco.editor.setModelMarkers(model, "nitpickd", []);
          updateDrafts();
          // Undoing back to the saved version is not an unsaved change.
          status(changed(next) ? "Unsaved changes" : "Ready");
        });
        const replaced = doc;
        documents.current.set(path, next);
        doc = next;
        if (replaced && replaced !== previous) deferDispose(replaced.model);
      }
      if (!opts?.keepAnalysis) {
        invalidate();
      }
      if (previous && !previous.model.isDisposed()) {
        monaco.editor.setModelMarkers(previous.model, "nitpickd", []);
      }
      if (previous && previous.path !== path) previousPath.current = previous.path;
      if (previous && previous !== doc && (previous.path === path || !changed(previous))) {
        if (previous.path !== path) documents.current.delete(previous.path);
        deferDispose(previous.model);
      }
      current.current = doc;
      setActive(doc);
      setFiles((list) => (list.includes(path) ? list : [...list, path].sort()));
      updateDrafts();
      status(changed(doc) ? "Unsaved changes" : "Ready");
    },
    [invalidate, status, updateDrafts],
  );

  const save = useCallback(
    async (newPath?: string) => {
      const doc = current.current;
      if (!doc || savePending.current) return;
      const path = newPath ?? doc.path;
      if (!path) return;
      if (path !== doc.path && documents.current.has(path)) {
        status("A draft already uses that name.");
        return;
      }
      ++loading.current;
      savePending.current = true;
      setSaving(true);
      const version = doc.model.getAlternativeVersionId();
      const result = await saveFile(
        path,
        doc.model.getValue(),
        path === doc.path ? doc.sha256 : "",
      );
      savePending.current = false;
      setSaving(false);
      if ("error" in result) {
        status(result.error);
        return;
      }
      if (documents.current.get(doc.path) !== doc) return;
      if (path !== doc.path) {
        const oldPath = doc.path;
        const wasNew = !doc.sha256;
        documents.current.delete(oldPath);
        documents.current.set(path, doc);
        doc.path = path;
        setFiles((list) => [...list.filter((p) => !wasNew || p !== oldPath), path].sort());
        monaco.editor.setModelLanguage(doc.model, path.endsWith(".npk") ? "nitpick" : "plaintext");
        invalidate();
      }
      doc.savedVersion = version;
      doc.sha256 = result.sha256;
      updateDrafts();
      status(`Saved ${path}${changed(doc) ? " · newer edits unsaved" : ""}`);
    },
    [invalidate, status, updateDrafts],
  );

  // A compiler request snapshots all unsaved Nitpick modules in this window.
  // Keep the text out of polling, persisted state, and other clients' buffers.
  const moduleDrafts = useCallback(() =>
    Object.fromEntries([...documents.current.values()]
      .filter((doc) => doc !== current.current && changed(doc) && doc.path.endsWith(".npk"))
      .map((doc) => [doc.path, doc.model.getValue()])), []);

  /** Re-reads the workspace file list; agents and other tools create files too. */
  const refreshFiles = useCallback(async () => {
    const result = await fetchFiles();
    if (!result) {
      setOnline(false);
      return;
    }
    setOnline(true);
    setWorkspaceRoot(result.workspaceRoot);
    setFilesTruncated(result.truncated === true);
    setFiles((previous) => {
      const merged = [...new Set([...result.files, ...documents.current.keys()])].sort();
      return previous.length === merged.length &&
        previous.every((path, i) => path === merged[i])
        ? previous
        : merged;
    });
  }, []);

  function discardDraft() {
    const doc = current.current;
    if (!doc || doc.sha256 || savePending.current) return;
    if (!window.confirm(`Discard the unsaved draft of ${doc.path}? This cannot be undone.`)) return;
    ++loading.current;
    documents.current.delete(doc.path);
    current.current = null;
    setActive(null);
    invalidate();
    deferDispose(doc.model);
    updateDrafts();
    setFiles((list) => list.filter((path) => path !== doc.path));
    status(`Discarded ${doc.path}`);
    const previous = previousPath.current;
    const next = previous && previous !== doc.path && files.includes(previous)
      ? previous
      : files.find((path) => path !== doc.path);
    if (next) void open(next);
    // Another program might have created a real file at the same path.
    void refreshFiles();
  }

  useEffect(() => {
    let mounted = true;
    void fetchFiles().then((result) => {
      if (!mounted) return;
      setOnline(!!result);
      if (!result) {
        status("Cannot connect to nitpickd. Start the daemon and reload.");
        return;
      }
      setWorkspaceRoot(result.workspaceRoot);
      setFilesTruncated(result.truncated === true);
      setFiles(result.files);
      const first = result.files.find((f) => f.endsWith(".npk")) ?? result.files[0];
      if (first) void open(first);
      else status("Empty workspace · create a file or load an example from Docs");
    });
    function beforeUnload(e: BeforeUnloadEvent) {
      if ([...documents.current.values()].some(changed)) {
        e.preventDefault();
        e.returnValue = true;
      }
    }
    function keydown(e: KeyboardEvent) {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        if (document.querySelector("dialog[open]")) return;
        if (e.shiftKey && current.current) setDialog("copy");
        else void save();
      }
    }
    const onFocus = () => void refreshFiles();
    window.addEventListener("focus", onFocus);
    window.addEventListener("beforeunload", beforeUnload);
    window.addEventListener("keydown", keydown, true);
    return () => {
      mounted = false;
      ++loading.current;
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("beforeunload", beforeUnload);
      window.removeEventListener("keydown", keydown, true);
      documents.current.forEach((d) => d.model.dispose());
      documents.current.clear();
    };
  }, [open, save, status, refreshFiles]);

  return {
    active,
    files,
    filesTruncated,
    workspaceRoot,
    drafts,
    moduleDrafts,
    online,
    saving,
    open,
    save,
    discardDraft,
    dialog,
    setDialog,
    refreshFiles,
  };
}
