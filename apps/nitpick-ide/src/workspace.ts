import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import { fetchFile, fetchFiles, saveFile } from "./apiClient.js";
import { changed, Documents, type Document } from "./documents.js";
import type { Texts } from "./names.js";
import { ensureNitpickMonacoRegistered, monaco } from "./nitpickMonaco.js";

export { changed, type Document } from "./documents.js";

export function useWorkspace(status: (message: string) => void, invalidate: () => void) {
  const current = useRef<Document | null>(null);
  const previousPath = useRef<string | null>(null);
  const [active, setActive] = useState<Document | null>(null);
  const [files, setFiles] = useState<string[]>([]);
  const [filesTruncated, setFilesTruncated] = useState(false);
  const [workspaceRoot, setWorkspaceRoot] = useState("");
  const [drafts, setDrafts] = useState<string[]>([]);
  const [online, setOnline] = useState(false);
  // What came of the last question to the daemon; null before the first.
  const contact = useRef<"reached" | "refused" | "unreachable" | "elsewhere" | null>(null);
  const [saving, setSaving] = useState(false);
  const [dialog, setDialog] = useState<"new" | "copy" | null>(null);
  // For what a document says of itself: where its file is, who wrote it last.
  const [, redraw] = useReducer((n: number) => n + 1, 0);
  const loading = useRef(0);
  const savePending = useRef(false);
  const greeted = useRef(false);

  const edited = useRef<(doc: Document) => void>(() => {});
  const [documents] = useState(() => new Documents((doc) => edited.current(doc)));

  const updateDrafts = useCallback(() => {
    const paths = documents.drafts().map((d) => d.path);
    // Typing in an already dirty document should not rerender every docked panel.
    setDrafts((prev) =>
      prev.length === paths.length && paths.every((path, i) => path === prev[i]) ? prev : paths,
    );
  }, [documents]);

  // An analysis is of the whole program, so a change to any of its files, by
  // typing, a rename or a reload, ends it.
  edited.current = (doc) => {
    invalidate();
    monaco.editor.setModelMarkers(doc.model, "nitpickd", []);
    updateDrafts();
    // Undoing back to the saved version is not an unsaved change.
    if (doc === current.current) status(changed(doc) ? "Unsaved changes" : "Ready");
  };

  /** A file with the text it has now, without showing it: a draft as it is,
   *  or else what is on disk. */
  const load = useCallback(
    async (path: string): Promise<Document | null> => {
      const known = documents.get(path);
      if (known && changed(known)) return known;
      const disk = await fetchFile(path);
      if (!disk) return null;
      // Another request can have opened it meanwhile, or someone typed in it.
      const open = documents.get(path);
      if (!open) {
        ensureNitpickMonacoRegistered();
        return documents.add(path, disk.content, disk.sha256);
      }
      if (!changed(open) && open.sha256 !== disk.sha256) documents.replace(open, disk);
      return open;
    },
    [documents],
  );

  /** Shows a file. With `source` it is a new one, with `reload` the text on
   *  disk takes the place of unsaved changes. */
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
      const known = documents.get(path);
      if (known && changed(known)) {
        if (source !== undefined) {
          status(`A draft of ${path} is already open. Save it before loading the example.`);
          return;
        }
        if (reload && !window.confirm(`Discard unsaved changes to ${path}?`)) return;
      }
      let doc: Document | null;
      if (source !== undefined) {
        ensureNitpickMonacoRegistered();
        doc = documents.add(path, source, null);
      } else if (reload && known) {
        const version = known.model.getVersionId();
        const disk = await fetchFile(path);
        if (request !== loading.current) return;
        if (disk && known.model.getVersionId() !== version) {
          status("The document changed while loading. Kept your edits.");
          return;
        }
        if (disk) documents.replace(known, disk);
        doc = disk && known;
      } else {
        doc = await load(path);
        if (request !== loading.current) return;
      }
      if (!doc) {
        status(`Could not open ${path}. The current editor was left unchanged.`);
        return;
      }
      if (!opts?.keepAnalysis) invalidate();
      if (previous && previous !== doc && !previous.model.isDisposed())
        monaco.editor.setModelMarkers(previous.model, "nitpickd", []);
      if (previous && previous.path !== path) previousPath.current = previous.path;
      current.current = doc;
      documents.used(doc);
      setActive(doc);
      setFiles((list) => (list.includes(path) ? list : [...list, path].sort()));
      updateDrafts();
      status(changed(doc) ? "Unsaved changes" : "Ready");
    },
    [documents, invalidate, load, status, updateDrafts],
  );

  /** Writes a document to disk, under its own name or another one. */
  const write = useCallback(
    async (doc: Document, path: string): Promise<boolean> => {
      const version = doc.model.getAlternativeVersionId();
      const text = doc.model.getValue();
      const own = path === doc.path;
      let result = await saveFile(path, text, own ? doc.sha256 : "");
      if ("error" in result && result.onDisk !== undefined && own) {
        // The file is gone, which leaves nothing to lose, or someone else
        // wrote it, and then the person decides whose text stays.
        const again =
          result.onDisk === "" ||
          window.confirm(
            `Another program wrote ${path} after you opened it. ` +
              "Overwrite it with the text in this editor?",
          );
        if (again) result = await saveFile(path, text, result.onDisk);
      }
      if ("error" in result) {
        status(result.onDisk !== undefined && !own ? `${path} already exists.` : result.error);
        return false;
      }
      if (documents.get(doc.path) !== doc) return false;
      if (!own) {
        const oldPath = doc.path;
        const wasNew = !doc.sha256;
        documents.move(doc, path);
        setFiles((list) => [
          ...new Set([...list.filter((p) => !wasNew || p !== oldPath), path]),
        ].sort());
        invalidate();
      }
      documents.saved(doc, result.sha256, version);
      updateDrafts();
      return true;
    },
    [documents, invalidate, status, updateDrafts],
  );

  const saveEach = useCallback(
    async (work: () => Promise<void>) => {
      if (savePending.current) return;
      ++loading.current;
      savePending.current = true;
      setSaving(true);
      try {
        await work();
      } finally {
        savePending.current = false;
        setSaving(false);
      }
    },
    [],
  );

  const save = useCallback(
    async (newPath?: string) => {
      const doc = current.current;
      if (!doc) return;
      const path = newPath ?? doc.path;
      const other = documents.get(path);
      if (other && other !== doc && changed(other)) {
        status("A draft already uses that name.");
        return;
      }
      await saveEach(async () => {
        if (await write(doc, path))
          status(`Saved ${path}${changed(doc) ? " · newer edits unsaved" : ""}`);
      });
    },
    [documents, saveEach, status, write],
  );

  /** Saves every file with unsaved changes, up to the first that cannot be. */
  const saveAll = useCallback(
    () =>
      saveEach(async () => {
        const all = documents.drafts();
        for (const doc of all) if (!(await write(doc, doc.path))) return;
        status(`Saved ${all.length} ${all.length === 1 ? "file" : "files"}`);
      }),
    [documents, saveEach, status, write],
  );

  const moduleDrafts = useCallback(() => documents.moduleDrafts(current.current), [documents]);

  /** What a question about a file is asked with. */
  const texts = useCallback(
    (doc: Document | null): Texts => {
      const asked = doc?.path.endsWith(".npk") ? doc : null;
      return {
        relPath: asked?.path ?? "",
        content: asked?.model.getValue() ?? "",
        moduleDrafts: documents.moduleDrafts(asked),
      };
    },
    [documents],
  );

  const documentOf = useCallback(
    (model: monaco.editor.ITextModel) => documents.of(model.uri),
    [documents],
  );

  /** Another program changed a file that is open here: agents and compilers
   *  write to the same folder. `onDisk` is the hash it has now. */
  const follow = useCallback(
    async (doc: Document, onDisk: string | null) => {
      const wasAway = doc.away !== null;
      documents.found(doc);
      if (onDisk === null) {
        documents.lost(doc);
        status(`${doc.path} was deleted on disk. Save writes it again.`);
      } else if (onDisk === doc.sha256) {
        // It is there again, or the other program took its change back.
        doc.overtaken = false;
        if (wasAway) status(`${doc.path} is back on disk.`);
      } else if (!changed(doc)) {
        const same = doc.sha256;
        if ((await load(doc.path)) && doc.sha256 !== same)
          status(`${doc.path} changed on disk · this is its text now`);
      } else if (!doc.overtaken) {
        doc.overtaken = true;
        status(`${doc.path} changed on disk. Your edits are kept; saving asks first.`);
      }
      updateDrafts();
      redraw();
    },
    [documents, load, status, updateDrafts],
  );

  /** Reads the file list again, and what became of the open files. Returns
   *  whether the daemon answered. */
  const refreshFiles = useCallback(async (): Promise<boolean> => {
    const shown = current.current;
    const watched = [...new Set([...(shown ? [shown] : []), ...documents.drafts()])];
    const before = new Map(
      watched.filter((d) => d.sha256 || d.away).map((doc) => [doc, doc.sha256]),
    );
    const result = await fetchFiles([...before.keys()].map((doc) => doc.path));
    const was = contact.current;
    if (typeof result === "string" || "otherProject" in result) {
      const now = typeof result === "string" ? result : "elsewhere";
      contact.current = now;
      setOnline(false);
      if (typeof result !== "string" && !documents.drafts().length) {
        // Nothing here is lost with it: the page becomes the other project's.
        window.location.reload();
      } else if (now !== was) {
        status(
          typeof result !== "string"
            ? `This address now serves another project, ${result.otherProject}. ` +
                "Your unsaved changes stay here until nitpickd serves theirs again."
            : result === "refused"
              ? "nitpickd was started again. Open its new address in this tab; unsaved changes stay."
              : was
                ? "Lost contact with nitpickd. Trying again…"
                : "Cannot connect to nitpickd. Trying again…",
        );
      }
      return false;
    }
    contact.current = "reached";
    setOnline(true);
    if (was && was !== "reached") status("Connected to nitpickd");
    setWorkspaceRoot(result.workspaceRoot);
    setFilesTruncated(result.truncated === true);
    setFiles((previous) => {
      const own = [current.current, ...documents.drafts()].flatMap((doc) => doc?.path ?? []);
      const merged = [...new Set([...result.files, ...own])].sort();
      return previous.length === merged.length &&
        previous.every((path, i) => path === merged[i])
        ? previous
        : merged;
    });
    if (!greeted.current) {
      greeted.current = true;
      const first = result.files.find((f) => f.endsWith(".npk")) ?? result.files[0];
      if (first) await open(first);
      else status("Empty workspace · create a file or load an example from Docs");
    }
    for (const [doc, sha256] of before) {
      const now = result.onDisk?.[doc.path];
      // Saved, loaded or closed since the question was asked: it is settled.
      const settled = savePending.current || doc.sha256 !== sha256 || documents.get(doc.path) !== doc;
      if (settled || now === undefined) continue;
      if (doc.overtaken || now !== (doc.away ? null : sha256)) await follow(doc, now);
    }
    return true;
  }, [documents, follow, open, status]);

  function discardDraft() {
    const doc = current.current;
    if (!doc || doc.sha256 || savePending.current) return;
    if (!window.confirm(`Discard the unsaved draft of ${doc.path}? This cannot be undone.`)) return;
    ++loading.current;
    current.current = null;
    setActive(null);
    invalidate();
    documents.close(doc);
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
    void refreshFiles();
    const onFocus = () => void refreshFiles();
    window.addEventListener("focus", onFocus);
    // A new link was opened in this tab.
    window.addEventListener("hashchange", onFocus);
    return () => {
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("hashchange", onFocus);
    };
  }, [refreshFiles]);

  useEffect(() => {
    function beforeUnload(e: BeforeUnloadEvent) {
      if (documents.drafts().length) {
        e.preventDefault();
        e.returnValue = true;
      }
    }
    function keydown(e: KeyboardEvent) {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        if (document.querySelector("dialog[open]")) return;
        if (e.altKey) void saveAll();
        else if (e.shiftKey && current.current) setDialog("copy");
        else void save();
      }
    }
    window.addEventListener("beforeunload", beforeUnload);
    window.addEventListener("keydown", keydown, true);
    return () => {
      window.removeEventListener("beforeunload", beforeUnload);
      window.removeEventListener("keydown", keydown, true);
    };
  }, [documents, save, saveAll]);

  // The page is gone, or React is trying the effects out in development.
  useEffect(
    () => () => {
      ++loading.current;
      greeted.current = false;
      current.current = null;
      documents.closeAll();
    },
    [documents],
  );

  return {
    active,
    files,
    filesTruncated,
    workspaceRoot,
    drafts,
    moduleDrafts,
    texts,
    documentOf,
    load,
    online,
    saving,
    open,
    save,
    saveAll,
    discardDraft,
    dialog,
    setDialog,
    refreshFiles,
  };
}
