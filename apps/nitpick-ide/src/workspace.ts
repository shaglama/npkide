import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import {
  dropDraft,
  fetchDrafts,
  fetchFile,
  fetchFiles,
  keepDraft,
  saveFile,
  type StoredDraft,
} from "./apiClient.js";
import { changed, Documents, type Document } from "./documents.js";
import { DraftKeeper } from "./draftKeeper.js";
import { layOut, savesAs } from "./formatting.js";
import type { Change } from "./moves.js";
import type { Texts } from "./names.js";
import { ensureNitpickMonacoRegistered, monaco } from "./nitpickMonaco.js";

export { changed, type Document } from "./documents.js";

/** Who has to know what becomes of the files. */
export interface Watcher {
  /** The text of a file changed, by typing, a rename or a reload. */
  changed(path: string, changes: readonly Change[]): void;
  /** Another file is in front, or none. `jumped`: to show a place in it. */
  opened(jumped: boolean): void;
  /** The text of a file, as it is now, was saved. */
  saved(path: string, sha256: string): void;
  /** Which files to look at on disk besides the `open` ones, and who takes
   *  the hashes they have there. */
  watch(open: readonly string[]): {
    readonly paths: readonly string[];
    readonly found: (onDisk: Readonly<Record<string, string | null>>) => void;
  } | null;
  /** nitpickd answered again. */
  back(): void;
}

export function useWorkspace(status: (message: string) => void, watcher: Watcher) {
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
  const visits = useRef(0);

  const edited = useRef<(doc: Document, changes: readonly Change[]) => void>(() => {});
  const [documents] = useState(
    () => new Documents((doc, changes) => edited.current(doc, changes)),
  );

  // Why the unsaved text of a file is only here, by path.
  const [unkept, setUnkept] = useState<Readonly<Record<string, string>>>({});
  const news = useRef<BroadcastChannel | null>(null);
  const [keeper] = useState(
    () =>
      new DraftKeeper(
        { keep: keepDraft, drop: dropDraft },
        (path, why) => {
          setUnkept(({ [path]: _, ...others }) => (why ? { ...others, [path]: why } : others));
          // Without the daemon there is one reason for all of them, which is
          // told already.
          if (why && contact.current === "reached")
            status(`Your changes to ${path} are only in this window: ${why}`);
        },
        { postMessage: (draft) => news.current?.postMessage(draft) },
      ),
  );
  useEffect(() => {
    // Every other window at this address, which is of the same project.
    const channel = new BroadcastChannel("anvil-drafts");
    channel.onmessage = (event: MessageEvent<StoredDraft>) => keeper.heard(event.data);
    news.current = channel;
    return () => {
      news.current = null;
      channel.close();
    };
  }, [keeper]);

  const updateDrafts = useCallback(() => {
    const open = documents.drafts();
    keeper.watch(open);
    const paths = open.map((d) => d.path);
    // Typing in an already dirty document should not rerender every docked panel.
    setDrafts((prev) =>
      prev.length === paths.length && paths.every((path, i) => path === prev[i]) ? prev : paths,
    );
  }, [documents, keeper]);

  edited.current = (doc, changes) => {
    watcher.changed(doc.path, changes);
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
        return documents.add(path, disk.content, disk.sha256, disk.formatted);
      }
      if (!changed(open) && open.sha256 !== disk.sha256)
        documents.replace(open, disk, open !== current.current);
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
      jumped = false,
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
      if (previous && previous !== doc && !previous.model.isDisposed())
        monaco.editor.setModelMarkers(previous.model, "nitpickd", []);
      if (previous && previous.path !== path) previousPath.current = previous.path;
      current.current = doc;
      watcher.opened(jumped);
      documents.used(doc);
      setActive(doc);
      setFiles((list) => (list.includes(path) ? list : [...list, path].sort()));
      updateDrafts();
      status(changed(doc) ? "Unsaved changes" : "Ready");
    },
    [documents, load, status, updateDrafts, watcher],
  );

  /** Writes a document to disk, under its own name or another one, formatted
   *  where the settings want it. Returns what there is to say about that, or
   *  `null` when nothing was written. */
  const write = useCallback(
    async (doc: Document, path: string): Promise<string | null> => {
      const own = path === doc.path;
      const draft = await keeper.pause(doc);
      let saved = false;
      let layout: string;
      try {
        layout = await layOut(doc);
        if (documents.get(doc.path) !== doc) return null;
        const version = doc.model.getAlternativeVersionId();
        const text = doc.model.getValue();
        let result = await saveFile(path, text, own ? doc.sha256 : "", draft);
        if ("error" in result && result.onDisk !== undefined && own) {
          // The file is gone, which leaves nothing to lose, or someone else
          // wrote it, and then the person decides whose text stays.
          const again =
            result.onDisk === "" ||
            window.confirm(
              `Another program wrote ${path} after you opened it. ` +
                "Overwrite it with the text in this editor?",
            );
          if (again) result = await saveFile(path, text, result.onDisk, draft);
        }
        if ("error" in result) {
          status(result.onDisk !== undefined && !own ? `${path} already exists.` : result.error);
          return null;
        }
        saved = true;
        if (documents.get(doc.path) !== doc) return null;
        if (!own) {
          const oldPath = doc.path;
          const wasNew = !doc.sha256;
          documents.move(doc, path);
          setFiles((list) => [
            ...new Set([...list.filter((p) => !wasNew || p !== oldPath), path]),
          ].sort());
          watcher.opened(false);
        }
        documents.saved(doc, result.sha256, version);
        if (!changed(doc)) watcher.saved(path, result.sha256);
      } finally {
        keeper.resume(doc, saved);
      }
      updateDrafts();
      return layout;
    },
    [documents, keeper, status, updateDrafts, watcher],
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
        const layout = await write(doc, path);
        if (layout !== null)
          status(`Saved ${path}${layout}${changed(doc) ? " · newer edits unsaved" : ""}`);
      });
    },
    [documents, saveEach, status, write],
  );

  /** Saves every file with unsaved changes, up to the first that cannot be. */
  const saveAll = useCallback(
    () =>
      saveEach(async () => {
        const all = documents.drafts();
        let about = "";
        for (const doc of all) {
          const layout = await write(doc, doc.path);
          if (layout === null) return;
          if (layout) about ||= ` · ${doc.path}${layout}`;
        }
        status(`Saved ${all.length} ${all.length === 1 ? "file" : "files"}${about}`);
      }),
    [documents, saveEach, status, write],
  );

  const front = useCallback(() => current.current, []);
  const documentAt = useCallback((path: string) => documents.get(path) ?? null, [documents]);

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
      if (onDisk === (doc.sha256 || null)) {
        // It is there again, or the other program took its change back.
        doc.overtaken = false;
        if (wasAway) status(`${doc.path} is back on disk.`);
      } else if (onDisk === null) {
        documents.lost(doc);
        status(`${doc.path} was deleted on disk. Save writes it again.`);
      } else if (keeper.has(doc, onDisk)) {
        documents.saved(doc, onDisk, doc.model.getAlternativeVersionId());
        status(`${doc.path} was saved in another window`);
      } else if (!changed(doc)) {
        const same = doc.sha256;
        if ((await load(doc.path)) && doc.sha256 !== same)
          status(`${doc.path} changed on disk · this is its text now`);
      } else if (!doc.overtaken) {
        const disk = await fetchFile(doc.path);
        if (disk && (await savesAs(doc, disk.content))) {
          documents.replace(doc, disk);
          status(`${doc.path} was saved in another window`);
        } else {
          doc.overtaken = true;
          status(`${doc.path} changed on disk. Your edits are kept; saving asks first.`);
        }
      }
      updateDrafts();
      redraw();
    },
    [documents, keeper, load, status, updateDrafts],
  );

  /** Opens the texts that were unsaved when this project was open the last
   *  time, the newest first, and says so. `null` when nitpickd could not be
   *  asked. */
  const restore = useCallback(async (): Promise<{
    readonly docs: readonly Document[];
    readonly said?: string;
  } | null> => {
    const stored = await fetchDrafts();
    if (stored === "unreachable") return null;
    if ("error" in stored)
      return { docs: [], said: `Unsaved changes from before could not be read · ${stored.error}` };
    if (!stored.length) return { docs: [] };
    const list = await fetchFiles(stored.map(({ relPath }) => relPath));
    if (typeof list === "string" || "otherProject" in list) return null;
    const { onDisk = {} } = list;
    const disks = await Promise.all(
      stored.map(({ relPath }) => (onDisk[relPath] ? fetchFile(relPath) : null)),
    );
    ensureNitpickMonacoRegistered();
    const docs = stored.flatMap((draft, i) => {
      if (documents.get(draft.relPath)) return [];
      const disk = disks[i] ?? null;
      if (disk?.sha256 === draft.sha256) {
        // It was saved after all.
        void dropDraft(draft);
        return [];
      }
      const doc = documents.restore(draft, disk);
      keeper.found(doc, draft.sha256);
      return [doc];
    });
    if (!docs.length) return { docs };
    const what = docs.length === 1 ? docs[0]!.path : `${docs.length} files`;
    return { docs, said: `Restored your unsaved changes to ${what}` };
  }, [documents, keeper]);

  /** Reads the file list again, and what became of the open files. Returns
   *  whether the daemon answered. */
  const refreshFiles = useCallback(async (fromLink = false): Promise<boolean> => {
    const shown = current.current;
    const watched = [...new Set([...(shown ? [shown] : []), ...documents.drafts()])];
    const before = new Map(watched.map((doc) => [doc, doc.sha256]));
    const here = watched.map((doc) => doc.path);
    const others = watcher.watch(here);
    const result = await fetchFiles([...here, ...(others?.paths ?? [])]);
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
    if (fromLink || (was && was !== "reached")) status("Connected to nitpickd");
    setWorkspaceRoot(result.workspaceRoot);
    setFilesTruncated(result.truncated === true);
    let restored: Awaited<ReturnType<typeof restore>> = null;
    if (!greeted.current) {
      greeted.current = true;
      const visit = visits.current;
      restored = await restore();
      if (visit !== visits.current) return false;
      if (!restored) {
        // It is asked again, or there would be a page without them.
        greeted.current = false;
        return false;
      }
    }
    setFiles((previous) => {
      const own = [current.current, ...documents.drafts()].flatMap((doc) => doc?.path ?? []);
      const merged = [...new Set([...result.files, ...own])].sort();
      return previous.length === merged.length &&
        previous.every((path, i) => path === merged[i])
        ? previous
        : merged;
    });
    if (restored) {
      const first =
        restored.docs[0]?.path ??
        result.files.find((f) => f.endsWith(".npk")) ??
        result.files[0];
      if (first) await open(first);
      else status("Empty workspace · create a file or load an example from Docs");
      if (restored.said) status(restored.said);
    }
    // What could not be stored or checked before may work now.
    keeper.back();
    keeper.watch(documents.drafts());
    for (const [doc, sha256] of before) {
      const now = result.onDisk?.[doc.path];
      // Saved, loaded or closed since the question was asked: it is settled.
      const settled = savePending.current || doc.sha256 !== sha256 || documents.get(doc.path) !== doc;
      if (settled || now === undefined) continue;
      const expected = doc.away ? null : sha256 || null;
      if (doc.overtaken || now !== expected) await follow(doc, now);
    }
    others?.found(result.onDisk ?? {});
    watcher.back();
    return true;
  }, [documents, follow, keeper, open, restore, status, watcher]);

  function discardDraft() {
    const doc = current.current;
    if (!doc || doc.sha256 || savePending.current) return;
    if (!window.confirm(`Discard the unsaved draft of ${doc.path}? This cannot be undone.`)) return;
    ++loading.current;
    current.current = null;
    setActive(null);
    watcher.opened(false);
    keeper.forget(doc);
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
    const onLink = (e: HashChangeEvent) =>
      void refreshFiles(new URL(e.newURL).hash.includes("token="));
    window.addEventListener("focus", onFocus);
    // A new link was opened in this tab.
    window.addEventListener("hashchange", onLink);
    return () => {
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("hashchange", onLink);
    };
  }, [refreshFiles]);

  useEffect(() => {
    // What is unsaved is there again when the page is. Only a text that is
    // not stored would be lost.
    function beforeUnload(e: BeforeUnloadEvent) {
      keeper.flush();
      if (keeper.unkept().length) {
        e.preventDefault();
        e.returnValue = true;
      }
    }
    const flush = () => keeper.flush();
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
    // On the way to the button that closes the tab, or to another program.
    const leaving = [
      [document, "mouseleave"],
      [document, "visibilitychange"],
      [window, "blur"],
      [window, "pagehide"],
    ] as const;
    for (const [target, name] of leaving) target.addEventListener(name, flush);
    return () => {
      window.removeEventListener("beforeunload", beforeUnload);
      window.removeEventListener("keydown", keydown, true);
      for (const [target, name] of leaving) target.removeEventListener(name, flush);
    };
  }, [keeper, save, saveAll]);

  // The page is gone, or React is trying the effects out in development.
  useEffect(
    () => () => {
      ++loading.current;
      ++visits.current;
      greeted.current = false;
      current.current = null;
      keeper.close();
      documents.closeAll();
    },
    [documents, keeper],
  );

  return {
    active,
    files,
    filesTruncated,
    workspaceRoot,
    drafts,
    unkept,
    front,
    documentAt,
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
