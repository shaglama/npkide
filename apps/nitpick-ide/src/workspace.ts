import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import {
  createFolder,
  deletePath,
  dropDraft,
  fetchDrafts,
  fetchFile,
  fetchFileResult,
  fetchFiles,
  keepDraft,
  renamePath,
  saveFile,
  type StoredDraft,
} from "./apiClient.js";
import { changed, Documents, type Document } from "./documents.js";
import { DraftKeeper } from "./draftKeeper.js";
import { layOut, savesAs } from "./formatting.js";
import type { Change } from "./moves.js";
import { textEdit } from "./nameFeatures.js";
import type { Texts } from "./names.js";
import { ensureNitpickMonacoRegistered, monaco } from "./nitpickMonaco.js";

export { changed, type Document } from "./documents.js";

export type WorkspaceDialog =
  | { readonly kind: "new"; readonly inDir?: string }
  | { readonly kind: "copy" }
  | { readonly kind: "mkdir"; readonly inDir?: string }
  | { readonly kind: "rename"; readonly path: string; readonly entryKind: "file" | "dir" };

function parentDir(path: string): string {
  const cut = path.lastIndexOf("/");
  return cut >= 0 ? path.slice(0, cut) : "";
}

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
  const [dirs, setDirs] = useState<string[]>([]);
  const [filesTruncated, setFilesTruncated] = useState(false);
  const [workspaceRoot, setWorkspaceRoot] = useState("");
  const [drafts, setDrafts] = useState<string[]>([]);
  const [scratchPaths, setScratchPaths] = useState<string[]>([]);
  const [openTabs, setOpenTabs] = useState<string[]>([]);
  const openTabsRef = useRef<string[]>([]);
  openTabsRef.current = openTabs;
  const [online, setOnline] = useState(false);
  // What came of the last question to the daemon; null before the first.
  const contact = useRef<"reached" | "refused" | "unreachable" | "elsewhere" | null>(null);
  const [saving, setSaving] = useState(false);
  const [dialog, setDialog] = useState<WorkspaceDialog | null>(null);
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
    const scratches = open.filter((d) => !d.sha256 && !d.away).map((d) => d.path);
    // Typing in an already dirty document should not rerender every docked panel.
    setDrafts((prev) =>
      prev.length === paths.length && paths.every((path, i) => path === prev[i]) ? prev : paths,
    );
    setScratchPaths((prev) =>
      prev.length === scratches.length && scratches.every((path, i) => path === prev[i])
        ? prev
        : scratches,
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
  const loadWithError = useCallback(
    async (path: string): Promise<{ readonly doc: Document } | { readonly error: string }> => {
      const known = documents.get(path);
      if (known && changed(known)) return { doc: known };
      const disk = await fetchFileResult(path);
      if ("error" in disk) return disk;
      // Another request can have opened it meanwhile, or someone typed in it.
      const open = documents.get(path);
      if (!open) {
        ensureNitpickMonacoRegistered();
        return { doc: documents.add(path, disk.content, disk.sha256, disk.formatted) };
      }
      if (!changed(open) && open.sha256 !== disk.sha256)
        documents.replace(open, disk, open !== current.current);
      return { doc: open };
    },
    [documents],
  );

  const load = useCallback(
    async (path: string): Promise<Document | null> => {
      const res = await loadWithError(path);
      return "doc" in res ? res.doc : null;
    },
    [loadWithError],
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
      let doc: Document | null = null;
      let loadError: string | null = null;
      if (source !== undefined) {
        ensureNitpickMonacoRegistered();
        doc = documents.add(path, source, null);
      } else if (reload && known) {
        const version = known.model.getVersionId();
        const disk = await fetchFileResult(path);
        if (request !== loading.current) return;
        if ("error" in disk) {
          loadError = disk.error;
        } else if (known.model.getVersionId() !== version) {
          status("The document changed while loading. Kept your edits.");
          return;
        } else {
          documents.replace(known, disk);
          doc = known;
        }
      } else {
        const res = await loadWithError(path);
        if (request !== loading.current) return;
        if ("error" in res) loadError = res.error;
        else doc = res.doc;
      }
      if (!doc) {
        status(loadError ?? `Could not open ${path}. The current editor was left unchanged.`);
        return;
      }
      if (previous && previous !== doc && !previous.model.isDisposed())
        monaco.editor.setModelMarkers(previous.model, "nitpickd", []);
      if (previous && previous.path !== path) previousPath.current = previous.path;
      current.current = doc;
      watcher.opened(jumped);
      documents.used(doc);
      setOpenTabs((prev) => {
        const live = prev.filter((p) => documents.get(p) !== undefined);
        return live.includes(path) ? live : [...live, path];
      });
      setActive(doc);
      setFiles((list) => (list.includes(path) ? list : [...list, path].sort()));
      updateDrafts();
      status(changed(doc) ? "Unsaved changes" : "Ready");
    },
    [documents, loadWithError, status, updateDrafts, watcher],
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
          setOpenTabs((prev) => [...new Set(prev.map((p) => (p === oldPath ? path : p)))]);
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
  const allDraftContents = useCallback(
    (): Record<string, string> =>
      Object.fromEntries(documents.drafts().map((doc) => [doc.path, doc.model.getValue()])),
    [documents],
  );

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
        const beforePath = doc.path;
        const beforeSha = doc.sha256;
        const stale = () =>
          savePending.current ||
          doc.model.isDisposed() ||
          documents.get(beforePath) !== doc ||
          doc.sha256 !== beforeSha;
        const disk = await fetchFile(doc.path);
        if (stale()) return;
        const matches = disk ? await savesAs(doc, disk.content) : false;
        if (stale()) return;
        if (disk && matches) {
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
    setOpenTabs((prev) => {
      const next = [...prev];
      for (const d of docs) if (!next.includes(d.path)) next.push(d.path);
      return next;
    });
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
    const reconnected = fromLink || (was !== null && was !== "reached");
    contact.current = "reached";
    setOnline(true);
    if (reconnected) status("Connected to nitpickd");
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
    setDirs((previous) => {
      const next = result.dirs ?? [];
      return previous.length === next.length && previous.every((dir, i) => dir === next[i])
        ? previous
        : next;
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
    // What could not be stored or checked while disconnected may work now.
    if (reconnected) keeper.back();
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
    if (reconnected) watcher.back();
    return true;
  }, [documents, follow, keeper, open, restore, status, watcher]);

  const makeFolder = useCallback(
    async (relPath: string): Promise<boolean> => {
      let ok = false;
      await saveEach(async () => {
        const res = await createFolder(relPath);
        if ("error" in res) {
          status(res.error);
          return;
        }
        ok = true;
        setDirs((prev) => (prev.includes(relPath) ? prev : [...prev, relPath].sort()));
        status(`Created folder ${relPath}`);
      });
      if (ok) void refreshFiles();
      return ok;
    },
    [refreshFiles, saveEach, status],
  );

  const renameEntry = useCallback(
    async (
      fromRelPath: string,
      toRelPath: string,
      entryKind: "file" | "dir",
      updateRefs = true,
    ): Promise<boolean> => {
      if (fromRelPath === toRelPath) return true;
      const destDoc = documents.get(toRelPath);
      if (destDoc && changed(destDoc)) {
        status(`An unsaved draft already uses ${toRelPath}.`);
        return false;
      }
      const verb = parentDir(fromRelPath) === parentDir(toRelPath) ? "Renamed" : "Moved";

      // Never-saved scratch file: move purely in the workbench & draft keeper.
      if (entryKind === "file") {
        const scratch = documents.get(fromRelPath);
        if (scratch && !scratch.sha256 && !scratch.away && !scratch.overtaken) {
          await saveEach(async () => {
            await keeper.pause(scratch);
            documents.move(scratch, toRelPath);
            keeper.moved(scratch, toRelPath, false);
            if (previousPath.current === fromRelPath) previousPath.current = toRelPath;
            setOpenTabs((prev) => [
              ...new Set(prev.map((p) => (p === fromRelPath ? toRelPath : p))),
            ]);
            setFiles((list) =>
              [...new Set([...list.filter((p) => p !== fromRelPath), toRelPath])].sort(),
            );
            updateDrafts();
            redraw();
            if (
              current.current === scratch ||
              fromRelPath.endsWith(".npk") ||
              toRelPath.endsWith(".npk")
            ) {
              watcher.opened(false);
            }
            status(`${verb} draft ${fromRelPath} to ${toRelPath}`);
          });
          return true;
        }
      }

      let ok = false;
      await saveEach(async () => {
        const prefix = `${fromRelPath}/`;
        const affected = documents
          .all()
          .filter(
            (d) =>
              d.path === fromRelPath || (entryKind === "dir" && d.path.startsWith(prefix)),
          );
        await Promise.all(affected.map((d) => keeper.pause(d)));

        const moduleDrafts = documents.moduleDrafts(null);
        const asked = new Map(documents.drafts().map((d) => [d, d.model.getVersionId()]));
        const manifestDrafts = documents.manifestDrafts();
        const res = await renamePath({
          fromRelPath,
          toRelPath,
          updateRefs,
          moduleDrafts,
          manifestDrafts,
        });
        if ("error" in res) {
          for (const d of affected) keeper.resume(d, false);
          status(res.error);
          return;
        }
        ok = true;

        const movedDocs = new Set<Document>();
        const renamedMap = new Map<string, string>();
        for (const { from, to } of res.moved) {
          renamedMap.set(from, to);
          const doc = documents.get(from);
          if (doc) {
            documents.move(doc, to);
            keeper.moved(doc, to, true);
            movedDocs.add(doc);
          }
          if (previousPath.current === from) previousPath.current = to;
        }
        // Any remaining open docs under a moved folder (e.g. never-saved scratch drafts).
        for (const doc of affected) {
          if (movedDocs.has(doc)) continue;
          const oldPath = doc.path;
          const nextPath =
            oldPath === fromRelPath ? toRelPath : `${toRelPath}/${oldPath.slice(prefix.length)}`;
          renamedMap.set(oldPath, nextPath);
          documents.move(doc, nextPath);
          keeper.moved(doc, nextPath, false);
          if (previousPath.current === oldPath) previousPath.current = nextPath;
        }
        if (renamedMap.size > 0) {
          setOpenTabs((prev) => [...new Set(prev.map((p) => renamedMap.get(p) ?? p))]);
        }

        // Apply planned ref updates to dirty Nitpick drafts as a single undoable edit.
        // They are of the text that was asked about: what was typed since has
        // moved it, and they would change something else.
        let updatedDraftCount = 0;
        const notUpdated = [...res.notUpdated];
        for (const [postRel, edits] of Object.entries(res.draftEdits)) {
          const doc = documents.get(postRel);
          if (!doc || !edits.length || doc.model.isDisposed()) continue;
          if (doc.model.getVersionId() !== asked.get(doc)) {
            notUpdated.push(postRel);
            continue;
          }
          doc.model.pushStackElement();
          doc.model.pushEditOperations(
            [],
            edits.map(textEdit),
            () => null,
          );
          doc.model.pushStackElement();
          updatedDraftCount += 1;
        }

        // Catch up any open clean documents whose files were rewritten on disk.
        await Promise.all(
          res.updatedFiles.map(async (updatedRel) => {
            const doc = documents.get(updatedRel);
            if (!doc || changed(doc) || doc.model.isDisposed()) return;
            const disk = await fetchFile(updatedRel);
            if (disk && !changed(doc) && !doc.model.isDisposed()) {
              documents.replace(doc, disk, doc !== current.current);
            }
          }),
        );

        updateDrafts();
        redraw();

        const touchedNpk =
          fromRelPath.endsWith(".npk") ||
          toRelPath.endsWith(".npk") ||
          res.moved.some((m) => m.from.endsWith(".npk") || m.to.endsWith(".npk")) ||
          res.updatedFiles.length > 0 ||
          updatedDraftCount > 0;
        if (touchedNpk || (current.current && affected.includes(current.current))) {
          watcher.opened(false);
        }

        const totalUpdated = res.updatedFiles.length + updatedDraftCount;
        const suffix =
          totalUpdated > 0
            ? ` · updated ${totalUpdated} ${totalUpdated === 1 ? "file" : "files"}`
            : "";
        const left = notUpdated.length
          ? ` · change the old path in ${notUpdated.join(", ")} yourself`
          : "";
        status(`${verb} ${fromRelPath} to ${toRelPath}${suffix}${left}`);
      });

      if (ok) await refreshFiles();
      return ok;
    },
    [documents, keeper, refreshFiles, saveEach, status, updateDrafts, watcher],
  );

  const deleteEntry = useCallback(
    async (relPath: string, entryKind: "file" | "dir", recursive: boolean): Promise<boolean> => {
      if (entryKind === "file") {
        const scratch = documents.get(relPath);
        if (scratch && !scratch.sha256 && !scratch.away && !scratch.overtaken) {
          let wasActive = false;
          await saveEach(async () => {
            wasActive = current.current === scratch;
            if (wasActive) {
              current.current = null;
              setActive(null);
            }
            keeper.forget(scratch);
            documents.close(scratch);
            setOpenTabs((prev) => prev.filter((p) => p !== relPath));
            updateDrafts();
            setFiles((list) => list.filter((p) => p !== relPath));
            if (wasActive) watcher.opened(false);
            status(`Discarded ${relPath}`);
          });
          if (wasActive) {
            const prev = previousPath.current;
            const next =
              prev && prev !== relPath && files.includes(prev)
                ? prev
                : files.find((p) => p !== relPath);
            if (next) {
              await open(next);
              status(`Discarded ${relPath}`);
            }
          }
          void refreshFiles();
          return true;
        }
      }

      let ok = false;
      let activeDeleted = false;
      let deletedSet = new Set<string>();
      await saveEach(async () => {
        const prefix = `${relPath}/`;
        const affected = documents
          .all()
          .filter(
            (d) => d.path === relPath || (entryKind === "dir" && d.path.startsWith(prefix)),
          );
        const known = await Promise.all(affected.map((d) => keeper.pause(d)));
        const knownDrafts = Object.fromEntries(
          known.filter((d) => d.sha256).map((d) => [d.relPath, d.sha256]),
        );
        const res = await deletePath(relPath, recursive, knownDrafts);
        if ("error" in res) {
          for (const d of affected) keeper.resume(d, false);
          status(res.error);
          return;
        }
        ok = true;
        deletedSet = new Set(res.files);
        for (const doc of affected) {
          if (current.current === doc) {
            activeDeleted = true;
            current.current = null;
            setActive(null);
          }
          if (deletedSet.has(doc.path)) {
            keeper.discardedOnServer(doc);
          } else {
            keeper.forget(doc);
          }
          documents.close(doc);
        }
        setFiles((list) =>
          list.filter(
            (p) =>
              p !== relPath &&
              !deletedSet.has(p) &&
              !(entryKind === "dir" && p.startsWith(prefix)),
          ),
        );
        setOpenTabs((prev) =>
          prev.filter(
            (p) =>
              p !== relPath &&
              !deletedSet.has(p) &&
              !(entryKind === "dir" && p.startsWith(prefix)),
          ),
        );
        if (entryKind === "dir") {
          setDirs((list) => list.filter((d) => d !== relPath && !d.startsWith(prefix)));
        }
        updateDrafts();
        if (activeDeleted || res.files.some((f) => f.endsWith(".npk"))) {
          watcher.opened(false);
        }
        status(`Deleted ${relPath}`);
      });

      if (ok) {
        await refreshFiles();
        if (activeDeleted) {
          const remaining = files.filter(
            (p) =>
              p !== relPath &&
              !deletedSet.has(p) &&
              !(entryKind === "dir" && p.startsWith(`${relPath}/`)),
          );
          const prev = previousPath.current;
          const next = prev && remaining.includes(prev) ? prev : remaining[0];
          if (next) {
            await open(next);
            status(`Deleted ${relPath}`);
          }
        }
      }
      return ok;
    },
    [documents, files, keeper, open, refreshFiles, saveEach, status, updateDrafts, watcher],
  );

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
    setOpenTabs((prev) => prev.filter((path) => path !== doc.path));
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

  const closeTab = useCallback(
    (relPath: string) => {
      if (savePending.current) return;
      const doc = documents.get(relPath);
      if (!doc) {
        setOpenTabs((prev) => prev.filter((p) => p !== relPath));
        return;
      }
      const isDirty = changed(doc);
      if (isDirty && !window.confirm(`Close ${relPath} and discard unsaved changes?`)) return;
      ++loading.current;
      const wasActive = current.current === doc;
      const isScratch = !doc.sha256 && !doc.away;
      const tabs = openTabsRef.current;
      const idx = tabs.indexOf(relPath);
      const remaining = tabs.filter((p) => p !== relPath && documents.get(p) !== undefined);
      const nextPath =
        remaining.length > 0
          ? remaining[Math.min(Math.max(idx, 0), remaining.length - 1)]!
          : null;
      if (wasActive && !doc.model.isDisposed()) {
        monaco.editor.setModelMarkers(doc.model, "nitpickd", []);
      }
      if (isDirty) keeper.forget(doc);
      documents.close(doc);
      if (previousPath.current === relPath) previousPath.current = null;
      if (isScratch) setFiles((list) => list.filter((p) => p !== relPath));
      setOpenTabs(remaining);
      updateDrafts();
      if (wasActive) {
        const nextDoc = nextPath ? (documents.get(nextPath) ?? null) : null;
        current.current = nextDoc;
        setActive(nextDoc);
        if (nextDoc) {
          documents.used(nextDoc);
          watcher.opened(false);
          status(changed(nextDoc) ? "Unsaved changes" : "Ready");
        } else {
          watcher.opened(false);
          status("No open files");
        }
      }
    },
    [documents, keeper, status, updateDrafts, watcher],
  );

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
        else if (e.shiftKey && current.current) setDialog({ kind: "copy" });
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
    dirs,
    filesTruncated,
    workspaceRoot,
    drafts,
    scratchPaths,
    openTabs,
    unkept,
    front,
    documentAt,
    allDraftContents,
    texts,
    documentOf,
    load,
    online,
    saving,
    open,
    closeTab,
    save,
    saveAll,
    discardDraft,
    makeFolder,
    renameEntry,
    deleteEntry,
    dialog,
    setDialog,
    refreshFiles,
  };
}
