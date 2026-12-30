import type {
  DocCard,
  DocSection,
  DualOptDiffResponse,
  TextEditHunk,
  TrapReport,
} from "@nitpick/protocol";
import {
  BorrowSwimlanePane,
  DebugTrapPane,
  DiffOptLocksPane,
  FailsafePane,
  FileExplorerPane,
  FindPane,
  InvertedChatDock,
  LimitStudioPane,
  noUnsentTexts,
  OfflineDocsPane,
  SettingsPane,
  Z3CockpitPane,
  type DoctorEntry,
  type FileDiagnosticCount,
  type FindGroup,
  type FindMode,
  trapError,
  trapPlace,
  type OfflineDocsExample,
} from "@nitpick/ui-views";
import { DockviewReact, type DockviewReadyEvent, type IDockviewPanelProps } from "dockview-react";
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from "react";
import {
  analyzeCode,
  cancelProof,
  decideProposal,
  evalLimitSamples,
  fetchBorrows,
  fetchChat,
  fetchConfig,
  fetchDocSection,
  fetchDoctor,
  fetchGitDiff,
  fetchGitStatus,
  fetchOllamaModels,
  fetchProofRepro,
  fetchReveal,
  gitCommit,
  gitDiscard,
  gitPull,
  gitPush,
  gitStage,
  gitSwitchBranch,
  gitUnstage,
  patchConfig,
  postChat,
  proofProgress,
  reportView,
  runDualOpt,
  runTrap,
  searchDocs,
  searchWorkspaceText,
  type ConfigAnswer,
  type ChatSnapshot,
  type GitDiffPayload,
  type GitStatus,
  type RevealRequest,
} from "./apiClient.js";
import { Checks, verdict, type Daemon, type Program } from "./checks.js";
import { format } from "./formatting.js";
import { matchingFiles, referenceGroups, searchGroups, textSearchGroups } from "./finding.js";
import { connectWorkbench, onMac, textEdit } from "./nameFeatures.js";
import { findNames, type Place } from "./names.js";
import { whyNotFolder, whyNotNamed } from "./newFile.js";
import { monaco, publishQuickfixes } from "./nitpickMonaco.js";
import type { Work } from "./schedule.js";
import { Trail, type Spot } from "./trail.js";
import { changed, useWorkspace, type Document, type Watcher } from "./workspace.js";
import { editTargetMismatch } from "./editTarget.js";
import { ActionRuns, IDLE_ACTIONS, withBusy } from "./actionRuns.js";
import { GitDiffPane } from "./GitDiffPane.js";
import {
  branchDisplayName,
  gitFileStatusMap,
  splitFilePath,
  totalGitChanges,
} from "./gitHelpers.js";
import { GitPane } from "./GitPane.js";
import { markProven } from "./proofUpdate.js";
import { TerminalPane } from "./TerminalPane.js";

type Editor = monaco.editor.IStandaloneCodeEditor;
type Api = DockviewReadyEvent["api"];
type Theme = "anvil-dark" | "anvil-light" | "anvil-high-contrast";
const themes: readonly Theme[] = ["anvil-dark", "anvil-light", "anvil-high-contrast"];
const layouts = ["systems-builder", "formal-audit", "learner"] as const;
type LayoutPreset = (typeof layouts)[number];

function readPreference<T extends string>(key: string, choices: readonly T[], fallback: T): T {
  const saved = window.localStorage.getItem(key);
  return choices.find((choice) => choice === saved) ?? fallback;
}

const FIND_HELP =
  "Part of a file's or a declaration's name. Find All References (Shift+F12) lists its uses here.";
const FIND_TEXT_HELP =
  "Search text across workspace files (Ctrl/Cmd+Shift+F). Unsaved edits are included.";

/** For this long after the last key or click in the editor, a place an agent
 *  points to is offered instead of shown. */
const WORKING_MS = 30_000;

const nitpickd: Daemon = {
  analyze: analyzeCode,
  progress: proofProgress,
  cancel: cancelProof,
  borrows: fetchBorrows,
};

const panels = createContext<Record<string, ReactNode>>({});
const components = {
  panel: ({ api }: IDockviewPanelProps) => useContext(panels)[api.id] ?? null,
};
const titles = {
  explorer: "Files",
  git: "Git",
  diff: "Diff",
  problems: "Problems",
  find: "Find",
  terminal: "Terminal",
  failsafe: "Failsafe",
  borrows: "Borrows",
  limits: "Limits",
  z3: "Z3",
  docs: "Docs",
  chat: "Chat & Diffs",
  diffopt: "-O0 / -O2",
  debug: "Traps & Bases",
  settings: "Settings",
};

function explorerWidth(): number {
  return Math.min(250, Math.max(180, Math.round(window.innerWidth * 0.18)));
}

function layout(api: Api, preset: string, title: string) {
  api.clear();
  const editor = api.addPanel({ id: "editor", component: "panel", title });
  const add = (
    id: keyof typeof titles,
    ref: typeof editor,
    direction: "left" | "right" | "below" | "within",
  ) =>
    api.addPanel({
      id,
      component: "panel",
      title: titles[id],
      ...(direction === "left" ? { initialWidth: explorerWidth() } : {}),
      ...(direction === "right" ? { initialWidth: Math.round(window.innerWidth * 0.34) } : {}),
      ...(direction === "below" ? { initialHeight: Math.round(window.innerHeight * 0.25) } : {}),
      position: { referencePanel: ref, direction },
    });
  const explorer = add("explorer", editor, "left");
  add("git", explorer, "within");
  const first = preset === "formal-audit" ? "z3" : preset === "learner" ? "docs" : "failsafe";
  const side = add(first, editor, "right");
  for (const id of ["failsafe", "borrows", "limits", "z3", "docs", "chat"] as const) {
    if (id !== first) add(id, side, "within");
  }
  const bottom = add("problems", editor, "below");
  for (const id of ["find", "terminal", "diffopt", "debug", "settings"] as const)
    add(id, bottom, "within");
  explorer.api.setActive();
  side.api.setActive();
  bottom.api.setActive();
  editor.api.setActive();
}

function moduleNameFor(relPath: string): string | null {
  if (!relPath.endsWith(".npk")) return null;
  const parts = relPath.split("/");
  const stem = parts.pop()!.slice(0, -4);
  if (stem === "mod" && parts.length > 0) {
    const parent = parts.at(-1)!;
    if (/^[a-zA-Z_]\w*$/.test(parent)) return parent;
  }
  return stem;
}

function EditorPanel({
  doc,
  editorRef,
  cursorRef,
  theme,
  onCursorLine,
  onInput,
  onReady,
}: {
  doc: Document;
  editorRef: React.RefObject<Editor | null>;
  cursorRef: React.RefObject<HTMLSpanElement | null>;
  theme: Theme;
  onCursorLine?: (line: number) => void;
  /** The person typed or clicked in the editor. */
  onInput: () => void;
  /** The editor is there. */
  onReady: () => void;
}) {
  const host = useRef<HTMLDivElement>(null);
  const currentDoc = useRef<Document>(doc);
  const themeRef = useRef(theme);
  themeRef.current = theme;
  const cursorCbRef = useRef(onCursorLine);
  cursorCbRef.current = onCursorLine;
  const events = useRef({ onInput, onReady });
  events.current = { onInput, onReady };

  // Create one Monaco editor instance and reuse it across file switches.
  useEffect(() => {
    if (!host.current) return;
    const editor = monaco.editor.create(host.current, {
      model: currentDoc.current.model,
      theme: themeRef.current,
      automaticLayout: true,
      minimap: { enabled: false },
      fontSize: 14,
      lineHeight: 21,
      scrollBeyondLastLine: false,
      padding: { top: 10 },
      fontFamily: "JetBrains Mono, Fira Code, ui-monospace, monospace",
      "semanticHighlighting.enabled": true,
      // Where no name fits, the words of the text would be offered instead:
      // in a comment, for one.
      wordBasedSuggestions: "off",
      // Suggestions and hovers reach over the panes around the editor.
      fixedOverflowWidgets: true,
    });
    editorRef.current = editor;
    editor.restoreViewState(currentDoc.current.view);
    const updateCursor = () => {
      const pos = editor.getPosition();
      if (pos) {
        if (cursorRef.current)
          cursorRef.current.textContent = `Ln ${pos.lineNumber}, Col ${pos.column}`;
        cursorCbRef.current?.(pos.lineNumber);
      }
    };
    const subs = [
      editor.onDidChangeCursorPosition(updateCursor),
      editor.onKeyDown(() => events.current.onInput()),
      editor.onMouseDown(() => events.current.onInput()),
    ];
    updateCursor();
    events.current.onReady();
    return () => {
      for (const sub of subs) sub.dispose();
      if (!currentDoc.current.model.isDisposed()) {
        currentDoc.current.view = editor.saveViewState();
      }
      editorRef.current = null;
      editor.dispose();
    };
  }, [editorRef, cursorRef]);

  useEffect(() => {
    const prev = currentDoc.current;
    const editor = editorRef.current;
    if (prev !== doc) {
      if (editor && !prev.model.isDisposed()) {
        prev.view = editor.saveViewState();
      }
      currentDoc.current = doc;
      if (editor && !doc.model.isDisposed()) {
        editor.setModel(doc.model);
        editor.restoreViewState(doc.view);
        const pos = editor.getPosition();
        if (pos) {
          if (cursorRef.current)
            cursorRef.current.textContent = `Ln ${pos.lineNumber}, Col ${pos.column}`;
          cursorCbRef.current?.(pos.lineNumber);
        }
        events.current.onReady();
      }
    }
  }, [doc, editorRef, cursorRef]);

  return <div ref={host} className="anvil-monaco-host" />;
}

function Empty({ children }: { children: ReactNode }) {
  return <div className="npk-pane anvil-empty">{children}</div>;
}

export function App() {
  const editor = useRef<Editor | null>(null);
  const cursor = useRef<HTMLSpanElement>(null);
  const dock = useRef<Api | null>(null);
  const [theme, setTheme] = useState<Theme>(() =>
    readPreference("anvil.theme", themes, "anvil-dark"),
  );
  const [preset, setPreset] = useState<LayoutPreset>(() =>
    readPreference("anvil.layout", layouts, "systems-builder"),
  );
  const [status, setStatus] = useState("Connecting…");
  // What the checks ask of the page, which is only put together below.
  const page = useRef({
    front: (): Document | null => null,
    program: (_path?: string): Program | null => null,
    answer: (_what: Work) => {},
  });
  const [checks] = useState(
    () =>
      new Checks(
        () => {
          const doc = page.current.front();
          return doc?.path.endsWith(".npk") ? doc.path : null;
        },
        (path) => page.current.program(path),
        nitpickd,
        { say: setStatus, answer: (what) => page.current.answer(what) },
      ),
  );
  const known = useSyncExternalStore(checks.subscribe, checks.get);
  const { result: analysis, doing } = known;
  const [trap, setTrap] = useState<TrapReport | { error: string } | null>(null);
  const [tracing, setTracing] = useState(false);
  const traceRevision = useRef(0);
  const [diffOpt, setDiffOpt] = useState<DualOptDiffResponse | null>(null);
  // Busy and run numbers are kept per action: starting one of them must not
  // retire or lock another.
  const [busy, setBusy] = useState(IDLE_ACTIONS);
  const [runs] = useState(() => new ActionRuns());
  const onSavedRef = useRef<(path: string) => void>(() => {});
  const [watcher] = useState<Watcher>(() => {
    /** What was found out by running a program is of the text it had then. */
    const retire = () => {
      runs.invalidate();
      ++traceRevision.current;
      setTrap(null);
      setTracing(false);
      setDiffOpt(null);
      setBusy(IDLE_ACTIONS);
      publishQuickfixes(null);
      setStatus("Ready");
    };
    return {
      changed: (path, changes) => {
        retire();
        checks.changed(path, changes);
      },
      opened: (jumped) => {
        if (!jumped) retire();
        checks.opened(jumped);
      },
      saved: (path, sha256) => {
        checks.saved(path, sha256);
        onSavedRef.current(path);
      },
      watch: (open) => checks.watch(open),
      back: () => checks.back(),
    };
  });
  const {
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
  } = useWorkspace(setStatus, watcher);
  const [proposalError, setProposalError] = useState<string | null>(null);
  const [docs, setDocs] = useState<{ hits: DocCard[]; examples: OfflineDocsExample[] }>({
    hits: [],
    examples: [],
  });
  const [trail] = useState(() => new Trail());
  /** Where the cursor is. */
  const here = useCallback((): Spot | null => {
    const position = editor.current?.getPosition();
    const model = editor.current?.getModel();
    const file = model && documentOf(model)?.path;
    return position && file
      ? { path: file, line: position.lineNumber, column: position.column }
      : null;
  }, [documentOf]);
  const searchId = useRef(0);
  const [docsQuery, setDocsQuery] = useState("failsafe");
  const [docSection, setDocSection] = useState<DocSection | null>(null);
  const [settings, setSettings] = useState<ConfigAnswer | null>(null);
  const [doctor, setDoctor] = useState<Record<string, DoctorEntry>>();
  const [chat, setChat] = useState<ChatSnapshot | null>(null);
  const [unsent] = useState(noUnsentTexts);
  const [threadId, setThreadId] = useState("default");
  const chatRequest = useRef(0);
  const shownChat = useRef(chat);
  shownChat.current = chat;
  const currentThread = useRef(threadId);
  currentThread.current = threadId;
  const activeChat = chat?.threadId === threadId ? chat : null;
  const [models, setModels] = useState<string[] | null>(null);
  const [busyProposalId, setBusyProposalId] = useState<string | null>(null);
  const [terminalVisible, setTerminalVisible] = useState(false);
  const [gitStatus, setGitStatus] = useState<GitStatus | null>(null);
  const [gitBusy, setGitBusy] = useState(false);
  const [gitError, setGitError] = useState<string | null>(null);
  const [gitDiffTarget, setGitDiffTarget] = useState<{
    readonly relPath: string;
    readonly staged: boolean;
  } | null>(null);
  const [gitDiff, setGitDiff] = useState<GitDiffPayload | null>(null);
  const [gitDiffLoading, setGitDiffLoading] = useState(false);
  const [gitDiffError, setGitDiffError] = useState<string | null>(null);
  const gitDiffReq = useRef(0);
  const deciding = useRef(false);
  const path = active?.path ?? "";
  const dirty = !!active && changed(active);
  const isNpk = path.endsWith(".npk");
  const title = path ? `${dirty ? "● " : ""}${path}` : "Editor";
  const proof = analysis?.proofStatus;
  // What closing the page would lose, and why.
  const lost = Object.entries(unkept);
  const show = (id: string) => {
    const api = dock.current;
    if (!api) return;
    const panel = api.getPanel(id);
    if (panel) {
      if (id === "terminal") setTerminalVisible(true);
      return panel.api.setActive();
    }
    // Recover a closed editor or dock panel in its natural dock group.
    if (id === "editor") {
      api.addPanel({ id: "editor", component: "panel", title }).api.setActive();
      return;
    }
    if (id === "explorer") {
      const editorPanel = api.getPanel("editor");
      const gitPanel = api.getPanel("git");
      api
        .addPanel({
          id: "explorer",
          component: "panel",
          title: titles.explorer,
          initialWidth: explorerWidth(),
          ...(gitPanel
            ? { position: { referencePanel: gitPanel, direction: "within" } }
            : editorPanel
              ? { position: { referencePanel: editorPanel, direction: "left" } }
              : {}),
        })
        .api.setActive();
      return;
    }
    if (id === "git") {
      const explorerPanel = api.getPanel("explorer");
      const editorPanel = api.getPanel("editor");
      api
        .addPanel({
          id: "git",
          component: "panel",
          title: titles.git,
          ...(explorerPanel
            ? { position: { referencePanel: explorerPanel, direction: "within" } }
            : editorPanel
              ? {
                  initialWidth: explorerWidth(),
                  position: { referencePanel: editorPanel, direction: "left" },
                }
              : {}),
        })
        .api.setActive();
      return;
    }
    if (id === "diff") {
      const editorPanel = api.getPanel("editor");
      const diffTitle = gitDiffTarget
        ? `Diff · ${splitFilePath(gitDiffTarget.relPath).name}`
        : titles.diff;
      api
        .addPanel({
          id: "diff",
          component: "panel",
          title: diffTitle,
          ...(editorPanel ? { position: { referencePanel: editorPanel, direction: "within" } } : {}),
        })
        .api.setActive();
      return;
    }
    if (id in titles) {
      const sideIds = ["failsafe", "borrows", "limits", "z3", "docs", "chat"];
      const bottomIds = ["problems", "find", "terminal", "diffopt", "debug", "settings"];
      const siblings = sideIds.includes(id) ? sideIds : bottomIds;
      const refPanel = siblings
        .map((s) => api.getPanel(s))
        .find((p) => p !== undefined);
      const editorPanel = api.getPanel("editor");
      const position = refPanel
        ? { referencePanel: refPanel, direction: "within" as const }
        : editorPanel
          ? {
              referencePanel: editorPanel,
              direction: (sideIds.includes(id) ? "right" : "below") as "right" | "below",
            }
          : undefined;
      api
        .addPanel({
          id,
          component: "panel",
          title: titles[id as keyof typeof titles],
          ...(position ? { position } : {}),
        })
        .api.setActive();
      if (id === "terminal") setTerminalVisible(true);
    }
  };
  const reset = (name = preset) => {
    if (dock.current) layout(dock.current, name, title);
  };
  useEffect(() => {
    document.body.dataset.theme = theme;
    if (active) monaco.editor.setTheme(theme);
  }, [theme, active]);
  useEffect(() => {
    window.localStorage.setItem("anvil.theme", theme);
  }, [theme]);
  useEffect(() => {
    window.localStorage.setItem("anvil.layout", preset);
  }, [preset]);
  useEffect(() => {
    dock.current?.getPanel("editor")?.api.setTitle(title);
    document.title = `${title} — Anvil`;
  }, [title]);

  // Searches and section reads share one counter, so only the latest answer shows.
  const search = useCallback(async (q: string) => {
    const id = ++searchId.current;
    setDocSection(null);
    setDocsQuery(q);
    const data = await searchDocs(q);
    if (id !== searchId.current) return;
    if (data) setDocs(data);
    else setStatus("Docs search failed · showing previous results");
  }, []);
  const openSection = useCallback(async (sectionId: number, link?: string) => {
    const id = ++searchId.current;
    const section = await fetchDocSection(sectionId, link);
    if (id !== searchId.current) return;
    if (section) setDocSection(section);
    else if (link === undefined) setStatus("Could not load that section of the reference");
    else setStatus(`${link} is not part of the bundled reference`);
  }, []);
  const refreshChat = useCallback(async () => {
    const request = ++chatRequest.current;
    const data = await fetchChat(currentThread.current, shownChat.current);
    if (request !== chatRequest.current) return;
    if (!data) return setStatus("Could not refresh chat");
    if (data !== "unchanged" && data.threadId === currentThread.current) setChat(data);
  }, []);
  // Keep the agent tools honest: tell nitpickd what is open and where the
  // cursor is, and follow a place an agent asked to be shown.
  const sentView = useRef("");
  const seenReveal = useRef<number | null>(null);
  // A place an agent pointed to while the person was working in the editor.
  const [pointer, setPointer] = useState<RevealRequest | null>(null);
  const lastInput = useRef(Number.NEGATIVE_INFINITY);
  const latest = useRef({
    path,
    drafts,
    openTabs,
    goTo,
    settleJump,
    step,
    showReferences,
    openFind,
    show,
  });
  latest.current = {
    path,
    drafts,
    openTabs,
    goTo,
    settleJump,
    step,
    showReferences,
    openFind,
    show,
  };
  const syncContext = useCallback(async () => {
    const now = latest.current;
    const position = editor.current?.getPosition();
    const selection = editor.current?.getSelection();
    const selected =
      selection && !selection.isEmpty()
        ? (editor.current?.getModel()?.getValueInRange(selection) ?? null)
        : null;
    const view = {
      activeThreadId: currentThread.current,
      activeFileRelPath: now.path || null,
      cursorLine: position?.lineNumber ?? 1,
      cursorCol: position?.column ?? 1,
      selectionText: selected ? selected.slice(0, 4000) : null,
      openTabs: [...new Set([now.path, ...now.openTabs, ...now.drafts].filter(Boolean))],
    };
    const encoded = JSON.stringify(view);
    if (encoded !== sentView.current && (await reportView(view))) sentView.current = encoded;
    const reveal = await fetchReveal();
    if (reveal === undefined) return;
    const seq = reveal?.seq ?? 0;
    // A request made before this page loaded is history, not something to follow.
    if (seenReveal.current !== null && reveal && seq > seenReveal.current) {
      // What is being typed must not end up in another place.
      const working =
        document.hasFocus() &&
        editor.current?.hasTextFocus() &&
        performance.now() - lastInput.current < WORKING_MS;
      if (working) setPointer(reveal);
      else {
        setPointer(null);
        void latest.current.goTo(reveal.relPath, reveal.line, reveal.col);
        setStatus(`An agent pointed to ${reveal.relPath}:${reveal.line}`);
      }
    }
    seenReveal.current = seq;
  }, []);
  useEffect(() => {
    if (!online) return;
    void refreshChat();
    void syncContext();
  }, [threadId, online, refreshChat, syncContext]);
  const refreshGit = useCallback(async (reportError = false) => {
    const data = await fetchGitStatus();
    if ("error" in data) {
      if (reportError) setGitError(data.error);
      return;
    }
    setGitStatus(data);
    if (reportError) setGitError(null);
  }, []);

  const loadGitDiff = useCallback(
    async (relPath: string, staged: boolean, activate = true) => {
      const req = ++gitDiffReq.current;
      setGitDiffTarget({ relPath, staged });
      setGitDiffLoading(true);
      setGitDiffError(null);
      if (activate) {
        const panel = dock.current?.getPanel("diff");
        const diffTitle = `Diff · ${splitFilePath(relPath).name}`;
        if (panel) {
          panel.api.setTitle(diffTitle);
          panel.api.setActive();
        } else {
          const editorPanel = dock.current?.getPanel("editor");
          dock.current
            ?.addPanel({
              id: "diff",
              component: "panel",
              title: diffTitle,
              ...(editorPanel
                ? { position: { referencePanel: editorPanel, direction: "within" } }
                : {}),
            })
            .api.setActive();
        }
      }
      const res = await fetchGitDiff(relPath, staged);
      if (req !== gitDiffReq.current) return;
      setGitDiffLoading(false);
      if ("error" in res) {
        setGitDiffError(res.error);
        setStatus(res.error);
        return;
      }
      setGitDiff(res);
    },
    [],
  );

  onSavedRef.current = (savedPath: string) => {
    void refreshGit();
    if (gitDiffTarget && !gitDiffTarget.staged && gitDiffTarget.relPath === savedPath) {
      void loadGitDiff(savedPath, false, false);
    }
  };

  useEffect(() => {
    if (!online) return;
    void fetchDoctor().then((data) => setDoctor(data ?? undefined));
    void fetchConfig().then(setSettings);
    void search("failsafe");
    void fetchOllamaModels().then(setModels);
    void refreshGit();
  }, [online, refreshGit, search]);
  // This goes on while the daemon is away, or its return would go unnoticed.
  useEffect(() => {
    let polling = false;
    const poll = async () => {
      if (document.hidden || polling) return;
      polling = true;
      try {
        if (await refreshFiles())
          await Promise.allSettled([refreshChat(), syncContext(), refreshGit()]);
      } finally {
        polling = false;
      }
    };
    const timer = window.setInterval(() => void poll(), 4000);
    return () => window.clearInterval(timer);
  }, [refreshChat, refreshGit, syncContext, refreshFiles]);
  // An answer that is being written is followed more closely while in sight.
  useEffect(() => {
    if (!online) return;
    let asking = false;
    const timer = window.setInterval(() => {
      if (asking || document.hidden || !dock.current?.getPanel("chat")?.api.isVisible) return;
      asking = true;
      void refreshChat().finally(() => {
        asking = false;
      });
    }, 1000);
    return () => window.clearInterval(timer);
  }, [online, refreshChat]);
  // What the editor needs of the workbench to follow names.
  useEffect(() => {
    connectWorkbench({
      documentOf,
      texts,
      load,
      goTo: (file, line, column) => latest.current.goTo(file, line, column),
      leaving: () => {
        const spot = here();
        if (spot) trail.leave(spot);
      },
      back: () => latest.current.step("back"),
      forward: () => latest.current.step("forward"),
      showReferences: (name, places) => latest.current.showReferences(name, places),
      readOn: (sectionId) => {
        latest.current.show("docs");
        void openSection(sectionId);
      },
      say: setStatus,
    });
    return () => connectWorkbench(null);
  }, [documentOf, here, load, openSection, texts, trail]);

  page.current = {
    front,
    program: (path = front()?.path ?? "") => {
      const doc = documentAt(path);
      if (!doc?.path.endsWith(".npk") || doc.model.isDisposed()) return null;
      const shown = editor.current;
      const cursor =
        shown?.getModel() === doc.model
          ? shown.getPosition()
          : doc.view?.cursorState[0]?.position;
      return { ...texts(doc), line: cursor?.lineNumber ?? 1 };
    },
    answer: (what) => {
      show("problems");
      if (what === "verify") return show("z3");
      const reading = ["borrows", "limits"].some((p) => dock.current?.getPanel(p)?.api.isActive);
      if (!reading) show("failsafe");
    },
  };
  // When the settings say that a program is checked and verified. Without a
  // compiler there is nothing to check with, and without a solver nothing to
  // verify with.
  const wanted = settings && !("error" in settings) ? settings.config : null;
  const pause = doctor?.npkc?.ok === false ? null : wanted?.toolchain.shadow_debounce_ms;
  const trigger =
    doctor?.npkc?.ok === false || doctor?.z3?.ok === false ? "manual" : wanted?.verify.trigger;
  useEffect(() => {
    checks.adopt(
      pause === undefined || pause === null || !trigger ? null : { pause, verify: trigger },
    );
  }, [checks, pause, trigger]);
  useEffect(() => {
    if (online) checks.back();
  }, [checks, online]);
  useEffect(() => {
    const leave = () => void checks.cancel();
    window.addEventListener("pagehide", leave);
    return () => {
      window.removeEventListener("pagehide", leave);
      checks.close();
    };
  }, [checks]);

  // The marks in the text are those of whichever file is shown, also after a
  // jump. Monaco moves them along with the text, until there are newer ones.
  const diagnostics = analysis?.diagnostics;
  useEffect(() => {
    if (!active || active.model.isDisposed()) return;
    const marks = (diagnostics ?? [])
      .filter((d) => !d.relPath || d.relPath === active.path)
      .map(({ code, message, severity, range }) => {
        const from = checks.now(active.path, range.startLine, range.startCol);
        const to = checks.now(active.path, range.endLine, range.endCol);
        return {
          startLineNumber: from.line,
          startColumn: from.column,
          endLineNumber: to.line,
          endColumn: to.column,
          message: `[${code}] ${message}`,
          severity:
            severity === "error"
              ? monaco.MarkerSeverity.Error
              : severity === "warning"
                ? monaco.MarkerSeverity.Warning
                : severity === "hint"
                  ? monaco.MarkerSeverity.Hint
                  : monaco.MarkerSeverity.Info,
        };
      });
    monaco.editor.setModelMarkers(active.model, "nitpickd", marks);
  }, [active, checks, diagnostics]);
  // Its fixes are of the text that was checked, and of no other one.
  const { path: checkedPath, stale } = known;
  const quickfixes = analysis?.quickfixes;
  const armEdits = analysis?.armEdits;
  useEffect(() => {
    if (active && !stale && active.path === checkedPath && !active.model.isDisposed())
      publishQuickfixes(active.model, quickfixes, armEdits);
    else publishQuickfixes(null);
  }, [active, armEdits, checkedPath, quickfixes, stale]);

  /** Puts the cursor somewhere in the open file, and the file in sight. */
  function place(line: number, column = 1) {
    show("editor");
    editor.current?.revealLineInCenter(line);
    editor.current?.setPosition({ lineNumber: line, column });
    // An agent reveal must not yank the keyboard out of a text field; a
    // button the user just clicked to navigate is fair game.
    const focusOwner = document.activeElement;
    const typing =
      focusOwner instanceof HTMLElement &&
      focusOwner.isConnected &&
      (focusOwner.tagName === "INPUT" ||
        focusOwner.tagName === "TEXTAREA" ||
        focusOwner.tagName === "SELECT" ||
        focusOwner.isContentEditable);
    if (!typing) editor.current?.focus();
  }

  // A jump into another file, or into a closed editor, waits here until the
  // editor shows that file.
  const pendingJump = useRef<{ to: Spot; done: () => void } | null>(null);
  function settleJump() {
    const jump = pendingJump.current;
    const model = editor.current?.getModel();
    if (!jump || !model || documentOf(model)?.path !== jump.to.path) return;
    pendingJump.current = null;
    place(jump.to.line, jump.to.column);
    jump.done();
  }
  useEffect(() => {
    // The editor takes the file over in this same commit.
    const timer = window.setTimeout(() => latest.current.settleJump(), 0);
    return () => window.clearTimeout(timer);
  }, [active]);

  /** Shows a place without remembering the one before it. With `source` it is
   *  in a new file. */
  function moveTo(to: Spot, source?: string): Promise<void> {
    if (source === undefined && to.path === path && editor.current) {
      place(to.line, to.column);
      return Promise.resolve();
    }
    return new Promise((done) => {
      const jump = { to, done };
      pendingJump.current?.done();
      pendingJump.current = jump;
      show("editor");
      // The list can lag behind the disk; opening is the real test.
      void open(to.path, source, false, source === undefined).then(() =>
        window.setTimeout(() => {
          // The file did not open (it is gone, or a save was under way).
          if (pendingJump.current === jump) pendingJump.current = null;
          done();
        }, 2000),
      );
    });
  }

  function goTo(file: string | undefined, line: number, column = 1): Promise<void> {
    const spot = here();
    if (spot) trail.leave(spot);
    return moveTo({ path: file || path, line, column });
  }
  /** Shows a place that an analysis names, wherever it is by now. */
  function goToFound(file: string | undefined, line: number, column = 1) {
    const of = file || known.path;
    const now = checks.now(of, line, column);
    void goTo(of, now.line, now.column);
  }
  const jump = (line: number, column = 1) => goToFound(undefined, line, column);

  /** Back to the place before the last jump, or forward again. */
  function step(way: "back" | "forward") {
    const spot = here();
    const to = spot && trail[way](spot);
    if (to) void moveTo(to);
    else setStatus(way === "back" ? "There is no place to go back to" : "There is no place to go forward to");
  }

  // The Find pane lists what a search found, where a name is used, or workspace text matches.
  const [findMode, setFindMode] = useState<FindMode>("names");
  const [findCase, setFindCase] = useState(false);
  const [findWholeWord, setFindWholeWord] = useState(false);
  const [finding, setFinding] = useState<{ query: string; summary: string; groups: FindGroup[] }>(
    { query: "", summary: FIND_HELP, groups: [] },
  );
  const findRequest = useRef(0);
  async function find(
    query: string,
    opts?: {
      readonly mode?: FindMode;
      readonly caseSensitive?: boolean;
      readonly wholeWord?: boolean;
      readonly immediate?: boolean;
    },
  ) {
    const request = ++findRequest.current;
    const mode = opts?.mode ?? findMode;
    const caseSensitive = opts?.caseSensitive ?? findCase;
    const wholeWord = opts?.wholeWord ?? findWholeWord;
    const wanted = query.trim();
    if (!wanted) {
      return setFinding({
        query,
        summary: mode === "text" ? FIND_TEXT_HELP : FIND_HELP,
        groups: [],
      });
    }
    setFinding((before) => ({ ...before, query }));
    if (!opts?.immediate) {
      // One question for a word, not one for each of its letters.
      await new Promise((resolve) => window.setTimeout(resolve, 150));
      if (request !== findRequest.current) return;
    }
    if (mode === "text") {
      const res = await searchWorkspaceText({
        query,
        caseSensitive,
        wholeWord,
        drafts: allDraftContents(),
      });
      if (request !== findRequest.current) return;
      if ("error" in res) {
        setFinding({ query, groups: [], summary: res.error });
        return;
      }
      const groups = textSearchGroups(res.matches);
      const gaps = res.incomplete
        ? " Some files were not searched: there are too many, or they are larger than 2 MiB."
        : "";
      setFinding({
        query,
        groups,
        summary: !res.matches.length
          ? `No matches for "${query}" across ${res.searchedFiles} ${res.searchedFiles === 1 ? "file" : "files"}.${gaps}`
          : `${res.matches.length}${res.truncated ? "+" : ""} ${res.matches.length === 1 ? "match" : "matches"} in ${groups.length} ${groups.length === 1 ? "file" : "files"}${res.truncated ? " (first 500 shown)" : ""}.${gaps}`,
      });
      return;
    }
    const names = await findNames(texts(active), wanted);
    if (request !== findRequest.current) return;
    const groups = searchGroups(matchingFiles(files, wanted, 20), names?.found ?? []);
    setFinding({
      query,
      groups,
      summary: !names
        ? "nitpickd did not answer. Only files are listed."
        : names.more
          ? "There are more names like this. Type more letters."
          : groups.length
            ? "Enter opens the first."
            : `Nothing in this workspace is named like ${wanted}.`,
    });
  }
  function showReferences(name: string, places: readonly Place[]) {
    ++findRequest.current;
    setFindMode("names");
    const groups = referenceGroups(places);
    const count = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;
    setFinding({
      query: "",
      groups,
      summary: `${name} is in ${count(places.length, "place")}, ${count(groups.length, "file")}.`,
    });
    show("find");
  }
  function openFind(mode: FindMode = "names", initialQuery?: string) {
    setFindMode(mode);
    if (initialQuery !== undefined) {
      void find(initialQuery, { mode, immediate: true });
    } else if (mode !== findMode) {
      if (finding.query.trim()) void find(finding.query, { mode, immediate: true });
      else
        setFinding({
          query: finding.query,
          groups: [],
          summary: mode === "text" ? FIND_TEXT_HELP : FIND_HELP,
        });
    }
    show("find");
    // The pane is put on the page first.
    window.setTimeout(() => {
      const field = document.querySelector<HTMLInputElement>(".npk-find-query");
      field?.focus();
      field?.select();
    }, 0);
  }
  useEffect(() => {
    function keydown(e: KeyboardEvent) {
      if (
        e.ctrlKey &&
        !e.metaKey &&
        !e.shiftKey &&
        !e.altKey &&
        (e.key === "`" || e.code === "Backquote")
      ) {
        e.preventDefault();
        if (document.querySelector("dialog[open]")) return;
        const panel = dock.current?.getPanel("terminal");
        const terminalShown = !!(panel && (panel.api.isVisible || panel.api.isActive));
        const inTerminal =
          terminalShown && !!document.activeElement?.closest(".npk-terminal-pane");
        if (inTerminal) {
          latest.current.show("editor");
          editor.current?.focus();
        } else {
          latest.current.show("terminal");
        }
        return;
      }
      const command = onMac() ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
      if (!command || e.altKey) return;
      const key = e.key.toLowerCase();
      if (e.shiftKey && key === "f") {
        e.preventDefault();
        if (document.querySelector("dialog[open]")) return;
        let selected: string | undefined;
        if (editor.current?.hasTextFocus()) {
          const sel = editor.current.getSelection();
          if (sel && !sel.isEmpty() && sel.startLineNumber === sel.endLineNumber) {
            const text = editor.current.getModel()?.getValueInRange(sel)?.trim();
            if (text && text.length <= 120) selected = text;
          }
        }
        latest.current.openFind("text", selected);
        return;
      }
      if (e.shiftKey || key !== "p") return;
      // Or the browser prints the page.
      e.preventDefault();
      if (!document.querySelector("dialog[open]")) latest.current.openFind("names");
    }
    window.addEventListener("keydown", keydown, true);
    return () => window.removeEventListener("keydown", keydown, true);
  }, []);

  function apply(edits: readonly TextEditHunk[]) {
    if (!active || !edits.length) return;
    const mismatch = editTargetMismatch(checks.get(), active.path);
    if (mismatch) {
      setStatus(mismatch);
      return;
    }
    const model = active.model;
    model.pushStackElement();
    model.pushEditOperations(
      [],
      edits.map(textEdit),
      () => null,
    );
    model.pushStackElement();
    jump(edits[0]!.range.startLine);
    setStatus("Edit applied · review and save when ready");
  }

  async function formatActive() {
    if (!active || !isNpk || busy.format) return;
    const run = runs.start("format");
    setBusy((b) => withBusy(b, "format", true));
    const said = await format(active);
    if (runs.isCurrent(run)) setBusy((b) => withBusy(b, "format", false));
    setStatus(said);
  }

  async function traceTrap(args: readonly string[] = []) {
    if (!active || !isNpk || tracing) return;
    if (drafts.some((file) => file.endsWith(".npk")))
      return setStatus("Save or discard all Nitpick drafts before tracing a saved build.");
    if (!window.confirm(`Compile and execute ${path} under LLDB on this computer? Run only trusted code.`)) return;
    const request = ++traceRevision.current;
    setTracing(true);
    setTrap(null);
    setStatus("Waiting for the first trap…");
    const report = await runTrap(path, active.sha256, args);
    if (request !== traceRevision.current) return;
    setTracing(false);
    setTrap(report);
    if ("error" in report) return setStatus(report.error);
    const place = trapPlace(report);
    setStatus(report.trapped
      ? `Trap · ${trapError(report)}${place && ` at ${place}`}` : `No trap · exit ${report.exitStatus}`);
  }

  async function compare(args: readonly string[] = []) {
    if (!active || !isNpk || busy.compare) return;
    if (drafts.some((file) => file.endsWith(".npk")))
      return setStatus("Save or discard all Nitpick drafts before comparing builds on disk.");
    if (
      !window.confirm(`Compile and execute ${path} twice on this computer? Run only trusted code.`)
    )
      return;
    const run = runs.start("compare");
    setBusy((b) => withBusy(b, "compare", true));
    setDiffOpt(null);
    setStatus("Comparing saved builds…");
    const result = await runDualOpt(path, active.sha256, args);
    if (!runs.isCurrent(run)) return;
    setBusy((b) => withBusy(b, "compare", false));
    if ("error" in result) return setStatus(result.error);
    setDiffOpt(result);
    const arms = [result.legO0.trappedFailsafeError, result.legO2.trappedFailsafeError].filter(
      (arm): arm is string => !!arm,
    );
    const named = arms.length ? ` · failsafe arm ${[...new Set(arms)].join(" / ")}` : "";
    setStatus(`${result.identicalBehavior ? "Outputs match" : "Outputs differ"}${named}`);
    show("diffopt");
  }

  async function decide(id: string, approve: boolean, feedback?: string) {
    if (deciding.current) return;
    const proposal = activeChat?.proposals.find((p) => p.proposalId === id);
    const touches = (file: string) => proposal?.request.hunks.some((h) => h.relPath === file);
    if (approve && drafts.some(touches)) {
      const msg = "Save or reload the affected drafts before approving.";
      setProposalError(msg);
      return setStatus(msg);
    }
    deciding.current = true;
    setBusyProposalId(id);
    setProposalError(null);
    try {
      const start = runs.documentRevision;
      const decision = await decideProposal(id, approve, feedback);
      const ok = decision.ok;
      if (!decision.ok) setProposalError(decision.error);
      const skippedReload = ok && approve && touches(path) && runs.documentRevision !== start;
      if (ok && approve && proposal?.request.hunks.some((h) => h.relPath.endsWith(".npk")))
        watcher.opened(false);
      setStatus(
        ok
          ? approve
            ? skippedReload
              ? "Proposal applied · this file changed meanwhile — Reload to see it"
              : "Proposal applied"
            : "Proposal rejected"
          : decision.error,
      );
      if (ok && approve && touches(path) && !skippedReload)
        await open(path, undefined, true);
      if (ok) await refreshFiles();
      await refreshChat();
    } finally {
      deciding.current = false;
      setBusyProposalId(null);
    }
  }

  function newFile(inDir = "") {
    setDialog(inDir ? { kind: "new", inDir } : { kind: "new" });
  }

  function submitDialog(form: HTMLFormElement) {
    if (!dialog) return;
    const input = form.elements.namedItem("path") as HTMLInputElement;
    const name = input.value.trim();
    if (dialog.kind === "mkdir") {
      const wrong = whyNotFolder(name, files, dirs);
      if (wrong) {
        input.setCustomValidity(wrong);
        input.reportValidity();
        return;
      }
      setDialog(null);
      void makeFolder(name);
      return;
    }
    if (dialog.kind === "rename") {
      if (name === dialog.path) {
        setDialog(null);
        return;
      }
      const wrong =
        dialog.entryKind === "dir"
          ? whyNotFolder(name, files, dirs, { ignorePath: dialog.path })
          : whyNotNamed(name, files, dirs, { ignorePath: dialog.path });
      if (wrong) {
        input.setCustomValidity(wrong);
        input.reportValidity();
        return;
      }
      const updateBox = form.elements.namedItem("updateRefs") as HTMLInputElement | null;
      const updateRefs = updateBox ? updateBox.checked : true;
      setDialog(null);
      void renameEntry(dialog.path, name, dialog.entryKind, updateRefs);
      return;
    }
    const wrong = whyNotNamed(name, files, dirs);
    if (wrong) {
      input.setCustomValidity(wrong);
      input.reportValidity();
      return;
    }
    setDialog(null);
    if (dialog.kind === "copy") return void save(name);
    const mod = moduleNameFor(name);
    // The next key pressed belongs to the new file, below its header.
    void moveTo(
      { path: name, line: mod ? 3 : 1, column: 1 },
      mod ? `mod:${mod};\n\n` : "",
    );
  }

  function confirmDelete(relPath: string, entryKind: "file" | "dir", nonEmpty: boolean) {
    const affectedDrafts = drafts.filter(
      (d) => d === relPath || (entryKind === "dir" && d.startsWith(`${relPath}/`)),
    );
    const unsavedNote = affectedDrafts.length
      ? entryKind === "dir"
        ? " Unsaved edits inside it will be lost."
        : " Unsaved changes to it will be lost."
      : "";
    const question =
      entryKind === "dir"
        ? nonEmpty
          ? `Delete folder ${relPath} and all of its contents?${unsavedNote} This cannot be undone.`
          : `Delete empty folder ${relPath}?`
        : `Delete ${relPath}?${unsavedNote} This cannot be undone.`;
    if (!window.confirm(question)) return;
    void deleteEntry(relPath, entryKind, entryKind === "dir" && nonEmpty);
  }

  function moveFromTree(fromRelPath: string, toRelPath: string, entryKind: "file" | "dir") {
    const wrong =
      entryKind === "dir"
        ? whyNotFolder(toRelPath, files, dirs, { ignorePath: fromRelPath })
        : whyNotNamed(toRelPath, files, dirs, { ignorePath: fromRelPath });
    if (wrong) {
      setStatus(wrong);
      return;
    }
    void renameEntry(fromRelPath, toRelPath, entryKind, true);
  }

  const workspaceName = useMemo(
    () => workspaceRoot.split(/[\\/]/).filter(Boolean).pop() ?? "Workspace",
    [workspaceRoot],
  );
  const fileDiagnostics = useMemo(() => {
    const counts: Record<string, { errors: number; warnings: number }> = {};
    for (const d of analysis?.diagnostics ?? []) {
      const rel = d.relPath || known.path;
      if (!rel || rel.startsWith("/")) continue;
      const entry = (counts[rel] ??= { errors: 0, warnings: 0 });
      if (d.severity === "error") entry.errors += 1;
      else if (d.severity === "warning") entry.warnings += 1;
    }
    return counts as Readonly<Record<string, FileDiagnosticCount>>;
  }, [analysis?.diagnostics, known.path]);

  async function runGitAction<T extends { readonly status: GitStatus }>(
    work: () => Promise<T | { readonly error: string }>,
    after: (res: T) => void | Promise<void>,
  ): Promise<boolean> {
    if (gitBusy) return false;
    setGitBusy(true);
    setGitError(null);
    try {
      const res = await work();
      if ("error" in res) {
        setGitError(res.error);
        setStatus(res.error);
        // It may have done a part: a pull that stops on a conflict has.
        await Promise.all([refreshGit(), refreshFiles()]);
        return false;
      }
      setGitStatus(res.status);
      await after(res);
      return true;
    } finally {
      setGitBusy(false);
    }
  }

  async function stageFile(relPath: string, fromDiff = false) {
    await runGitAction(
      () => gitStage({ relPaths: [relPath] }),
      () => {
        setStatus(`Staged ${relPath}`);
        if (gitDiffTarget?.relPath === relPath) {
          void loadGitDiff(relPath, fromDiff ? true : gitDiffTarget.staged, false);
        }
      },
    );
  }

  async function unstageFile(relPath: string, fromDiff = false) {
    await runGitAction(
      () => gitUnstage({ relPaths: [relPath] }),
      () => {
        setStatus(`Unstaged ${relPath}`);
        if (gitDiffTarget?.relPath === relPath) {
          void loadGitDiff(relPath, fromDiff ? false : gitDiffTarget.staged, false);
        }
      },
    );
  }

  async function discardGitFile(relPath: string, untracked: boolean) {
    const prompt = untracked
      ? `Delete untracked file ${relPath}? This cannot be undone.`
      : `Discard all unstaged changes to ${relPath}? This cannot be undone.`;
    if (!window.confirm(prompt)) return;
    await runGitAction(
      () => gitDiscard(relPath, untracked),
      async () => {
        await refreshFiles();
        setStatus(untracked ? `Deleted ${relPath}` : `Discarded changes to ${relPath}`);
        if (gitDiffTarget?.relPath === relPath) {
          void loadGitDiff(relPath, gitDiffTarget.staged, false);
        }
      },
    );
  }

  const gitChanges = totalGitChanges(gitStatus);
  const gitFileStatuses = useMemo(() => gitFileStatusMap(gitStatus), [gitStatus]);

  const prompt = (
    <Empty>
      {!isNpk ? (
        "Open a Nitpick file to analyze it."
      ) : doing || known.stale ? (
        `Checking ${path}…`
      ) : (
        <>
          {known.failed && <p>{known.failed}</p>}
          <button className="npk-btn" onClick={() => checks.ask("check")}>
            Analyze {path}
          </button>
        </>
      )}
    </Empty>
  );
  const counter = verdict(known);
  const views: Record<string, ReactNode> = {
    explorer: (
      <FileExplorerPane
        workspaceName={workspaceName}
        files={files}
        dirs={dirs}
        drafts={drafts}
        scratchPaths={scratchPaths}
        activePath={path}
        truncated={filesTruncated}
        diagnostics={fileDiagnostics}
        gitStatuses={gitFileStatuses}
        busy={!online || saving}
        onOpen={(relPath) => {
          show("editor");
          void open(relPath);
        }}
        onNewFile={(inDir) => newFile(inDir)}
        onNewFolder={(inDir) => setDialog(inDir ? { kind: "mkdir", inDir } : { kind: "mkdir" })}
        onRename={(relPath, entryKind) => setDialog({ kind: "rename", path: relPath, entryKind })}
        onDelete={confirmDelete}
        onMove={moveFromTree}
      />
    ),
    git: (
      <GitPane
        online={online}
        status={gitStatus}
        busy={gitBusy}
        error={gitError}
        unsavedDraftCount={drafts.length}
        selectedDiff={gitDiffTarget}
        onRefresh={() => void refreshGit(true)}
        onSelectDiff={(relPath, staged) => void loadGitDiff(relPath, staged, true)}
        onOpenFile={(relPath) => {
          show("editor");
          void open(relPath);
        }}
        onStage={(relPath) => void stageFile(relPath)}
        onStageAll={() =>
          void runGitAction(
            () => gitStage({ all: true }),
            () => {
              setStatus("Staged all changes");
              if (gitDiffTarget) void loadGitDiff(gitDiffTarget.relPath, true, false);
            },
          )
        }
        onUnstage={(relPath) => void unstageFile(relPath)}
        onUnstageAll={() =>
          void runGitAction(
            () => gitUnstage({ all: true }),
            () => {
              setStatus("Unstaged all changes");
              if (gitDiffTarget) void loadGitDiff(gitDiffTarget.relPath, false, false);
            },
          )
        }
        onDiscard={(relPath, untracked) => void discardGitFile(relPath, untracked)}
        onCommit={async (msg) => {
          const outside = gitStatus?.stagedOutside ?? [];
          if (
            outside.length > 0 &&
            !window.confirm(
              `Commit these staged files outside this folder too?\n\n${outside.join("\n")}`,
            )
          )
            return false;
          return runGitAction(
            () => gitCommit(msg, outside.length > 0),
            (res) => {
              setStatus(res.oid ? `Committed ${res.oid}` : res.summary);
              if (gitDiffTarget) {
                void loadGitDiff(gitDiffTarget.relPath, gitDiffTarget.staged, false);
              }
            },
          );
        }}
        onSwitchBranch={(branch, create) =>
          runGitAction(
            () => gitSwitchBranch(branch, create),
            async (res) => {
              await refreshFiles();
              setStatus(
                create ? `Created and switched to branch ${res.branch}` : `Switched to ${res.branch}`,
              );
              if (gitDiffTarget) {
                void loadGitDiff(gitDiffTarget.relPath, gitDiffTarget.staged, false);
              }
            },
          )
        }
        onPull={() =>
          void runGitAction(
            () => gitPull(),
            async (res) => {
              await refreshFiles();
              setStatus(`Pulled · ${res.output}`);
              if (gitDiffTarget) {
                void loadGitDiff(gitDiffTarget.relPath, gitDiffTarget.staged, false);
              }
            },
          )
        }
        onPush={() =>
          void runGitAction(
            () => gitPush(),
            (res) => {
              setStatus(`Pushed · ${res.output}`);
            },
          )
        }
      />
    ),
    diff: (
      <GitDiffPane
        diff={gitDiff}
        loading={gitDiffLoading}
        error={gitDiffError}
        theme={theme}
        busy={gitBusy}
        onStage={(relPath) => void stageFile(relPath, true)}
        onUnstage={(relPath) => void unstageFile(relPath, true)}
        onOpenFile={(relPath) => {
          show("editor");
          void open(relPath);
        }}
        onRefresh={() => {
          if (gitDiffTarget) void loadGitDiff(gitDiffTarget.relPath, gitDiffTarget.staged, false);
        }}
      />
    ),
    editor: active ? (
      <div className="npk-editor-wrap">
        {openTabs.length > 0 && (
          <div className="npk-editor-tabs" role="tablist" aria-label="Open files">
            {openTabs.map((tabPath) => {
              const isCurrent = tabPath === path;
              const isDirty = drafts.includes(tabPath);
              const { name, dir } = splitFilePath(tabPath);
              const duplicateName = openTabs.some(
                (other) => other !== tabPath && splitFilePath(other).name === name,
              );
              return (
                <div
                  key={tabPath}
                  role="tab"
                  aria-selected={isCurrent}
                  tabIndex={0}
                  data-editor-tab={tabPath}
                  className={`npk-editor-tab ${isCurrent ? "npk-editor-tab-active" : ""}`}
                  title={tabPath}
                  onClick={() => void open(tabPath)}
                  onMouseDown={(e) => {
                    if (e.button === 1) {
                      e.preventDefault();
                      closeTab(tabPath);
                    }
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      void open(tabPath);
                    }
                  }}
                >
                  {isDirty && (
                    <span className="npk-editor-tab-dirty" aria-label="Unsaved">
                      ●
                    </span>
                  )}
                  <span className="npk-editor-tab-name npk-mono">{name}</span>
                  {duplicateName && dir && (
                    <span className="npk-editor-tab-dir npk-mono">{dir}</span>
                  )}
                  <button
                    type="button"
                    className="npk-editor-tab-close"
                    aria-label={`Close ${tabPath}`}
                    title={`Close ${tabPath}`}
                    disabled={saving}
                    onClick={(e) => {
                      e.stopPropagation();
                      closeTab(tabPath);
                    }}
                  >
                    ×
                  </button>
                </div>
              );
            })}
          </div>
        )}
        <EditorPanel
          doc={active}
          editorRef={editor}
          cursorRef={cursor}
          theme={theme}
          onCursorLine={(line) => checks.cursor(line)}
          onInput={() => {
            lastInput.current = performance.now();
          }}
          onReady={() => latest.current.settleJump()}
        />
      </div>
    ) : (
      <Empty>
        <h2>{online ? (files.length ? "No open files" : "Start a Nitpick project") : "Anvil"}</h2>
        <p>{online && files.length ? "Choose a file from Files or create a new one." : status}</p>
        {online && (
          <button className="npk-btn npk-btn-primary" onClick={() => newFile()}>
            New file
          </button>
        )}
      </Empty>
    ),
    problems: analysis ? (
      <div className="npk-pane">
        <div className="npk-pane-header">
          <strong>Diagnostics ({analysis.diagnostics.length})</strong>
          <span>{known.path}</span>
        </div>
        {analysis.analysisError && (
          <div className="npk-alert npk-alert-err">{analysis.analysisError}</div>
        )}
        {Object.entries(analysis.sectionErrors ?? {}).map(([section, message]) => (
          <div key={section} className="npk-alert npk-alert-warn">
            {section}: {message}
          </div>
        ))}
        {analysis.cleanExit && !analysis.diagnostics.length && (
          <span className="npk-text-ok">No compiler diagnostics</span>
        )}
        {analysis.diagnostics.map((d, i) => (
          <div key={i} className="npk-inline-row diagnostic-row">
            <button
              className="npk-link-btn diagnostic"
              // A file outside the workspace has its full path, and the
              // workbench opens workspace files only.
              disabled={d.relPath?.startsWith("/")}
              title={
                d.relPath?.startsWith("/")
                  ? "Outside the workspace"
                  : d.relPath && d.relPath !== path
                    ? `Open ${d.relPath}`
                    : undefined
              }
              onClick={() => goToFound(d.relPath, d.range.startLine, d.range.startCol)}
            >
              <strong>{d.code}</strong> · {d.relPath}:{d.range.startLine}:{d.range.startCol} ·{" "}
              {d.message}
            </button>
            <button
              className="npk-btn"
              aria-label={`Search docs for ${d.code}`}
              onClick={() => { show("docs"); void search(d.code); }}
            >
              Docs
            </button>
          </div>
        ))}
        {quickfixes?.map((f, i) => (
          <button key={i} className="npk-btn quickfix" onClick={() => apply(f.edits)}>
            Fix line {f.edits[0]?.range.startLine} · {f.title}
          </button>
        ))}
      </div>
    ) : (
      prompt
    ),
    find: (
      <FindPane
        {...finding}
        mode={findMode}
        caseSensitive={findCase}
        wholeWord={findWholeWord}
        onModeChange={(nextMode) => {
          setFindMode(nextMode);
          void find(finding.query, { mode: nextMode, immediate: true });
        }}
        onCaseSensitiveChange={(nextCase) => {
          setFindCase(nextCase);
          if (finding.query.trim()) {
            void find(finding.query, { caseSensitive: nextCase, immediate: true });
          }
        }}
        onWholeWordChange={(nextWord) => {
          setFindWholeWord(nextWord);
          if (finding.query.trim()) {
            void find(finding.query, { wholeWord: nextWord, immediate: true });
          }
        }}
        onQuery={(query) => void find(query)}
        onOpen={(row) => void goTo(row.relPath, row.line, row.col)}
      />
    ),
    terminal: (
      <TerminalPane
        theme={theme}
        online={online}
        visible={terminalVisible}
        workspaceRoot={workspaceRoot}
        onStatus={setStatus}
      />
    ),
    failsafe: analysis?.failsafe ? (
      <FailsafePane
        data={markProven(analysis.failsafe, analysis.proofStatus, known.path)}
        onJumpToLine={jump}
        onJumpToFile={(f, l) => goToFound(f, l)}
        {...(analysis.armEdits.length
          ? { onSyncMissingArms: () => apply(analysis.armEdits) }
          : {})}
      />
    ) : analysis?.sectionErrors?.failsafe ? (
      <Empty>{analysis.sectionErrors.failsafe}</Empty>
    ) : (
      prompt
    ),
    borrows: analysis?.borrows ? (
      <BorrowSwimlanePane
        data={analysis.borrows}
        {...(analysis.functions ? { functions: analysis.functions.map((f) => f.name) } : {})}
        onSelectFunction={(fn) => void checks.showBorrows(fn)}
        onJumpToLine={jump}
      />
    ) : analysis?.sectionErrors?.borrows ? (
      <Empty>{analysis.sectionErrors.borrows}</Empty>
    ) : (
      prompt
    ),
    limits: analysis?.limits ? (
      <LimitStudioPane
        data={analysis.limits}
        onJumpToLine={jump}
        onCheckSubsumption={async (subRule, superRule) => {
          const program = page.current.program(known.path);
          if (!program) return null;
          const res = await evalLimitSamples(program.content, { subRule, superRule });
          if ("error" in res) return { undecided: res.error };
          return res.subsumption
            ? {
                subsumed: res.subsumption.subsumed,
                counterexample: res.subsumption.counterexample,
              }
            : null;
        }}
      />
    ) : analysis?.sectionErrors?.limits ? (
      <Empty>{analysis.sectionErrors.limits}</Empty>
    ) : (
      prompt
    ),
    z3: proof ? (
      <Z3CockpitPane
        data={proof}
        onRunObligations={() => checks.ask("verify")}
        onRunTier2={() => checks.ask("verify", 2)}
        onCancel={() => void checks.cancel()}
        onOpenSite={(file, line) => goToFound(file, line)}
        onGenerateRepro={(row) => {
          void fetchProofRepro({
            obligationId: row.id,
            symbol: row.symbol,
            kind: row.kind,
            line: row.line,
            relPath: row.relPath,
            counterexample: row.candidateCounterexample,
          }).then((res) => {
            if (!res) {
              setStatus("Could not synthesize repro harness");
              return;
            }
            const safe = row.id.replace(/[^A-Za-z0-9_]/g, "_");
            let name = `repro_${safe}.npk`;
            let suffix = 2;
            while (files.includes(name)) {
              name = `repro_${safe}_${suffix++}.npk`;
            }
            void open(name, res.code);
            setStatus(`Opened repro draft ${name}`);
          });
        }}
      />
    ) : (
      <Empty>
        {doing === "verify"
          ? `Working out what there is to prove of ${path}…`
          : (known.unproven ??
            analysis?.analysisError ??
            (analysis && !analysis.cleanExit
              ? "There are proof obligations once the program compiles."
              : trigger === "on_type"
                ? "Proof obligations are verified with every check."
                : trigger === "on_save"
                  ? "Proof obligations are verified after each save."
                  : "Verify the current file to see proof obligations."))}
        <button
          className="npk-btn"
          disabled={!isNpk || doing === "verify" || known.awaited}
          onClick={() => checks.ask("verify")}
        >
          Run Z3
        </button>
      </Empty>
    ),
    diffopt:
      diffOpt || analysis?.packageGraph ? (
        <DiffOptLocksPane
          diffOpt={diffOpt}
          {...(analysis?.packageGraph ? { packageGraph: analysis.packageGraph } : {})}
          busy={busy.compare || !isNpk}
          onRunDualOpt={(args) => void compare(args)}
        />
      ) : (
        <Empty>
          Compare stdout, stderr and exit codes for the saved file.
          <button
            className="npk-btn"
            disabled={busy.compare || !isNpk}
            onClick={() => void compare()}
          >
            Run -O0 and -O2
          </button>
        </Empty>
      ),
    debug: (
      <DebugTrapPane
        lldbDapAvailable={doctor?.lldb_dap?.ok ?? false}
        source={isNpk ? path : ""}
        report={trap}
        tracing={tracing}
        onRun={(args) => void traceTrap(args)}
        onJumpToLine={jump}
        onJumpToFile={(f, l) => goTo(f, l, 1)}
      />
    ),
    docs: (
      <OfflineDocsPane
        initialQuery={docsQuery}
        {...docs}
        section={docSection}
        onSearch={(q) => void search(q)}
        onOpenSection={(id, link) => void openSection(id, link)}
        onCloseSection={() => {
          ++searchId.current;
          setDocSection(null);
        }}
        onLoadExample={(ex) => {
          let target = ex.filename;
          if (files.includes(target)) {
            const stem = target.replace(/\.npk$/, "");
            let n = 2;
            do {
              target = `${stem}_${n++}.npk`;
            } while (files.includes(target));
          }
          void open(target, ex.source);
        }}
      />
    ),
    settings: !settings ? (
      <Empty>Reading the settings...</Empty>
    ) : "error" in settings ? (
      <Empty>{`Settings unavailable · ${settings.error}`}</Empty>
    ) : (
      <SettingsPane
        config={settings.config}
        {...(doctor ? { doctor } : {})}
        workspaceRoot={workspaceRoot}
        onRefreshDoctor={() => {
          void fetchDoctor().then((data) => {
            setDoctor(data ?? undefined);
            setStatus(data ? "Refreshed toolchain doctor" : "Doctor check failed");
          });
        }}
        onPatchConfig={async (patch) => {
          const res = await patchConfig(patch);
          if ("error" in res) {
            setStatus(`Settings update failed · ${res.error}`);
            return res.error;
          }
          watcher.opened(false);
          setSettings(res);
          setStatus("Updated .nitpick/ide.toml");
          return null;
        }}
      />
    ),
    chat: (
      <InvertedChatDock
        threadId={threadId}
        threads={chat?.threads ?? ["default"]}
        unsent={unsent}
        onThreadChange={setThreadId}
        messages={activeChat?.messages ?? []}
        proposals={activeChat?.proposals ?? []}
        ollamaModels={models}
        busyProposalId={busyProposalId}
        proposalError={proposalError}
        onOpenFile={(f, l) => {
          // An agent may name a file by its whole path.
          const root = `${workspaceRoot}/`;
          void goTo(f.startsWith(root) ? f.slice(root.length) : f, l, 1);
        }}
        onSendMessage={async (msg) => {
          const sent = await postChat(msg, threadId);
          if (sent) await refreshChat();
          else setStatus("Could not send message · draft kept");
          return sent;
        }}
        onApproveProposal={(id) => void decide(id, true)}
        onRejectProposal={(id, feedback) => void decide(id, false, feedback)}
      />
    ),
  };

  return (
    <div className="anvil-shell">
      {dialog && (
        <dialog
          aria-label={
            dialog.kind === "mkdir"
              ? "Create folder"
              : dialog.kind === "rename"
                ? "Rename or move"
                : "Choose file name"
          }
          ref={(el) => {
            if (el && !el.open) el.showModal();
          }}
          onCancel={() => setDialog(null)}
        >
          <form
            key={
              dialog.kind === "rename"
                ? `rename:${dialog.entryKind}:${dialog.path}`
                : `${dialog.kind}:${"inDir" in dialog ? (dialog.inDir ?? "") : ""}`
            }
            onSubmit={(event) => {
              event.preventDefault();
              submitDialog(event.currentTarget);
            }}
          >
            <strong>
              {dialog.kind === "new"
                ? dialog.inDir
                  ? `New file in ${dialog.inDir}`
                  : "New file"
                : dialog.kind === "copy"
                  ? "Save as a new file"
                  : dialog.kind === "mkdir"
                    ? dialog.inDir
                      ? `New folder in ${dialog.inDir}`
                      : "New folder"
                    : dialog.entryKind === "dir"
                      ? "Rename or move folder"
                      : "Rename or move file"}
            </strong>
            <label htmlFor="new-path">
              {dialog.kind === "mkdir"
                ? "Folder path relative to this workspace"
                : dialog.kind === "rename"
                  ? "New path relative to this workspace"
                  : "Path relative to this workspace"}
            </label>
            <input
              className="npk-input npk-mono"
              id="new-path"
              name="path"
              autoFocus
              required
              defaultValue={
                dialog.kind === "copy"
                  ? path
                  : dialog.kind === "rename"
                    ? dialog.path
                    : dialog.kind === "mkdir"
                      ? dialog.inDir
                        ? `${dialog.inDir}/`
                        : ""
                      : dialog.inDir
                        ? `${dialog.inDir}/`
                        : "main.npk"
              }
              onInput={(event) => event.currentTarget.setCustomValidity("")}
            />
            {dialog.kind === "rename" &&
              (dialog.entryKind === "dir" || dialog.path.endsWith(".npk")) && (
                <label className="npk-checkbox-row">
                  <input type="checkbox" name="updateRefs" defaultChecked />
                  <span>Update mod: and use lines in Nitpick files, and the entry in nitpick.toml</span>
                </label>
              )}
            <div className="anvil-toolbar-group">
              <button type="button" className="npk-btn" onClick={() => setDialog(null)}>
                Cancel
              </button>
              <button className="npk-btn npk-btn-primary" type="submit">
                {dialog.kind === "new"
                  ? "Create draft"
                  : dialog.kind === "copy"
                    ? "Save copy"
                    : dialog.kind === "mkdir"
                      ? "Create folder"
                      : "Rename / Move"}
              </button>
            </div>
          </form>
        </dialog>
      )}
      <header className="anvil-topbar">
        <div className="anvil-brand">
          <span className="anvil-brand-mark">N</span>Anvil
          <span className={`npk-badge ${online ? "npk-badge-ok" : "npk-badge-warn"}`}>
            {online ? "nitpickd" : "Offline"}
          </span>
        </div>
        <div className="anvil-toolbar-group">
          <button className="npk-btn" disabled={!online || saving} onClick={() => newFile()}>
            New
          </button>
          <button
            className="npk-btn"
            aria-label="Go back"
            title={`Go back (${onMac() ? "Ctrl+-" : "Alt+Left"})`}
            disabled={!active}
            onClick={() => step("back")}
          >
            ←
          </button>
          <button
            className="npk-btn"
            aria-label="Go forward"
            title={`Go forward (${onMac() ? "Ctrl+Shift+-" : "Alt+Right"})`}
            disabled={!active}
            onClick={() => step("forward")}
          >
            →
          </button>
          <select
            aria-label="Workspace file"
            className="npk-select npk-mono"
            value={path}
            disabled={!files.length || saving}
            onChange={(e) => {
              // The editor's tab can be closed, or behind another one.
              show("editor");
              void open(e.target.value);
            }}
          >
            {!active && <option value="">Open file</option>}
            {files.map((f) => (
              <option key={f} value={f}>
                {drafts.includes(f) ? "● " : ""}
                {f}
              </option>
            ))}
            {filesTruncated && (
              <option disabled value="…">
                More files are not listed. Serve a subfolder to see them.
              </option>
            )}
          </select>
          <button
            className="npk-btn"
            disabled={!active || saving}
            onClick={() => void save()}
            title="Save (Ctrl/Cmd+S)"
          >
            Save
          </button>
          <button
            className="npk-btn"
            disabled={!active || saving}
            onClick={() => setDialog({ kind: "copy" })}
            title="Save a new file (Ctrl/Cmd+Shift+S)"
          >
            Save as
          </button>
          {drafts.length > 1 && (
            <button
              className="npk-btn"
              disabled={saving}
              onClick={() => void saveAll()}
              title="Save every file with unsaved changes (Ctrl/Cmd+Alt+S)"
            >
              Save all
            </button>
          )}
          {active && !active.sha256 ? (
            <button className="npk-btn" disabled={saving} onClick={discardDraft}>
              Discard draft
            </button>
          ) : (
            <button
              className="npk-btn"
              disabled={!active || saving}
              onClick={() => void open(path, undefined, true)}
            >
              Reload
            </button>
          )}
        </div>
        <div className="anvil-toolbar-group">
          <button
            className="npk-btn npk-btn-primary"
            disabled={!isNpk || known.awaited}
            onClick={() => checks.ask("check")}
          >
            Analyze
          </button>
          <button
            className="npk-btn"
            disabled={!isNpk || known.awaited}
            onClick={() => checks.ask("verify")}
          >
            Verify Z3
          </button>
          <button className="npk-btn" disabled={!isNpk || busy.format} onClick={() => void formatActive()}>
            Format
          </button>
          <button className="npk-btn" disabled={!isNpk || busy.compare} onClick={() => void compare()}>
            -O0/-O2
          </button>
        </div>
        <div className="anvil-toolbar-group">
          <select
            aria-label="Layout"
            className="npk-select"
            value={preset}
            onChange={(e) => {
              const next = e.target.value as LayoutPreset;
              setPreset(next);
              reset(next);
            }}
          >
            <option value="systems-builder">Systems Builder</option>
            <option value="formal-audit">Formal Audit</option>
            <option value="learner">Learner</option>
          </select>
          <button className="npk-btn" onClick={() => reset()} title="Reopen closed panels">
            Reset layout
          </button>
          <select
            aria-label="Theme"
            className="npk-select"
            value={theme}
            onChange={(e) => setTheme(e.target.value as Theme)}
          >
            <option value="anvil-dark">Dark</option>
            <option value="anvil-light">Light</option>
            <option value="anvil-high-contrast">High Contrast</option>
          </select>
        </div>
      </header>
      <main className="anvil-main">
        <panels.Provider value={views}>
          <DockviewReact
            className={theme === "anvil-light" ? "dockview-theme-light" : "dockview-theme-dark"}
            components={components}
            onReady={(e) => {
              dock.current = e.api;
              const syncTerminal = () => {
                const p = e.api.getPanel("terminal");
                setTerminalVisible(!!(p && (p.api.isVisible || p.api.isActive)));
              };
              e.api.onDidActivePanelChange(syncTerminal);
              e.api.onDidLayoutChange(syncTerminal);
              e.api.onDidAddPanel(syncTerminal);
              e.api.onDidRemovePanel(syncTerminal);
              reset();
              syncTerminal();
            }}
          />
        </panels.Provider>
      </main>
      <footer className="anvil-statusbar">
        <span ref={cursor} />
        {gitStatus?.isRepo && (
          <button
            type="button"
            className="npk-link-btn anvil-git-branch"
            aria-label="Current Git branch"
            title={`Git branch: ${branchDisplayName(gitStatus)}${gitStatus.upstream ? ` (${gitStatus.upstream})` : ""} · Click to open Git pane`}
            onClick={() => {
              show("git");
              void refreshGit(true);
            }}
          >
            ⎇ {branchDisplayName(gitStatus)}
            {gitStatus.ahead > 0 ? ` ↑${gitStatus.ahead}` : ""}
            {gitStatus.behind > 0 ? ` ↓${gitStatus.behind}` : ""}
            {gitChanges > 0 ? ` · ${gitChanges}` : ""}
          </button>
        )}
        {isNpk && (
          <button
            className={`npk-link-btn anvil-verdict ${counter.worst ? `npk-text-${counter.worst === "error" ? "err" : "warn"}` : ""}`}
            title={counter.title}
            onClick={() => show("problems")}
          >
            {counter.text}
          </button>
        )}
        <span role="status" title={status}>
          {status}
        </span>
        {pointer && (
          <button
            className="npk-link-btn"
            onClick={() => {
              setPointer(null);
              void goTo(pointer.relPath, pointer.line, pointer.col);
            }}
          >
            An agent points to {pointer.relPath}:{pointer.line}
          </button>
        )}
        {active?.overtaken && (
          <span className="npk-text-warn" title="Saving asks before it overwrites the other text">
            changed on disk
          </span>
        )}
        {drafts.length > 0 && (
          <span
            className="npk-text-warn"
            title={
              lost.length
                ? lost.map(([file, why]) => `${file}: ${why}`).join("\n")
                : "These changes are here again when you open the project the next time"
            }
          >
            {drafts.length} unsaved{lost.length > 0 && ` · ${lost.length} only in this window`}
          </span>
        )}
        {(proof || doing === "verify") && (
          <span>
            Z3 ·{" "}
            {proof
              ? `${proof.elisionSummary.discharged}/${proof.elisionSummary.total} discharged`
              : "looking for proof obligations…"}
          </span>
        )}
      </footer>
    </div>
  );
}
