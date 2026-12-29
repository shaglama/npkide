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
  FindPane,
  InvertedChatDock,
  LimitStudioPane,
  noUnsentTexts,
  OfflineDocsPane,
  SettingsPane,
  Z3CockpitPane,
  type DoctorEntry,
  type FindGroup,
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
  useRef,
  useState,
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
  fetchOllamaModels,
  fetchProofRepro,
  fetchReveal,
  formatCode,
  patchConfig,
  postChat,
  proofProgress,
  reportView,
  runDualOpt,
  runTrap,
  searchDocs,
  type AnalyzePayload,
  type ConfigAnswer,
  type ChatSnapshot,
  type RevealRequest,
} from "./apiClient.js";
import { rewrite } from "./documents.js";
import { matchingFiles, referenceGroups, searchGroups } from "./finding.js";
import { connectWorkbench, onMac, textEdit } from "./nameFeatures.js";
import { findNames, type Place } from "./names.js";
import { whyNotNamed } from "./newFile.js";
import { monaco, publishQuickfixes } from "./nitpickMonaco.js";
import { Trail, type Spot } from "./trail.js";
import { changed, useWorkspace, type Document } from "./workspace.js";
import { editTargetMismatch } from "./editTarget.js";
import { ActionRuns, IDLE_ACTIONS, withBusy } from "./actionRuns.js";
import { markProven, mergeProgress, proofUpdate } from "./proofUpdate.js";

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

/** For this long after the last key or click in the editor, a place an agent
 *  points to is offered instead of shown. */
const WORKING_MS = 30_000;

const panels = createContext<Record<string, ReactNode>>({});
const components = {
  panel: ({ api }: IDockviewPanelProps) => useContext(panels)[api.id] ?? null,
};
const titles = {
  problems: "Problems",
  find: "Find",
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

function layout(api: Api, preset: string, title: string) {
  api.clear();
  const editor = api.addPanel({ id: "editor", component: "panel", title });
  const add = (
    id: keyof typeof titles,
    ref: typeof editor,
    direction: "right" | "below" | "within",
  ) =>
    api.addPanel({
      id,
      component: "panel",
      title: titles[id],
      ...(direction === "right" ? { initialWidth: Math.round(window.innerWidth * 0.38) } : {}),
      ...(direction === "below" ? { initialHeight: Math.round(window.innerHeight * 0.25) } : {}),
      position: { referencePanel: ref, direction },
    });
  const first = preset === "formal-audit" ? "z3" : preset === "learner" ? "docs" : "failsafe";
  const side = add(first, editor, "right");
  for (const id of ["failsafe", "borrows", "limits", "z3", "docs", "chat"] as const) {
    if (id !== first) add(id, side, "within");
  }
  const bottom = add("problems", editor, "below");
  for (const id of ["find", "diffopt", "debug", "settings"] as const) add(id, bottom, "within");
  side.api.setActive();
  bottom.api.setActive();
  editor.api.setActive();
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
  const [analysis, setAnalysis] = useState<AnalyzePayload | null>(null);
  // The file the current analysis is of: its edits apply to that file only.
  const analyzedPath = useRef<string | null>(null);
  const [trap, setTrap] = useState<TrapReport | { error: string } | null>(null);
  const [tracing, setTracing] = useState(false);
  const traceRevision = useRef(0);
  const [diffOpt, setDiffOpt] = useState<DualOptDiffResponse | null>(null);
  // Busy and run numbers are kept per action: a long proof run must not
  // lock Format, and starting Format or Compare must not retire it.
  const [busy, setBusy] = useState(IDLE_ACTIONS);
  const [runs] = useState(() => new ActionRuns());
  const proofJob = useRef<string | null>(null);
  const stopProof = useCallback(() => {
    const job = proofJob.current;
    proofJob.current = null;
    if (job) void cancelProof(job);
  }, []);
  useEffect(() => stopProof, [stopProof]);
  const invalidate = useCallback(() => {
    runs.invalidate();
    ++traceRevision.current;
    setTrap(null);
    setTracing(false);
    stopProof();
    setAnalysis(null);
    analyzedPath.current = null;
    setDiffOpt(null);
    setBusy(IDLE_ACTIONS);
    publishQuickfixes(null);
    setStatus("Ready");
  }, [runs, stopProof]);
  const {
    active,
    files,
    filesTruncated,
    workspaceRoot,
    drafts,
    unkept,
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
  } = useWorkspace(setStatus, invalidate);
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
    if (panel) return panel.api.setActive();
    // Recover a closed editor or dock panel in its natural dock group.
    if (id === "editor") {
      api.addPanel({ id: "editor", component: "panel", title }).api.setActive();
      return;
    }
    if (id in titles) {
      const sideIds = ["failsafe", "borrows", "limits", "z3", "docs", "chat"];
      const bottomIds = ["problems", "find", "diffopt", "debug", "settings"];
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
  const latest = useRef({ path, drafts, goTo, settleJump, step, showReferences, openFind, show });
  latest.current = { path, drafts, goTo, settleJump, step, showReferences, openFind, show };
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
      openTabs: [...new Set([now.path, ...now.drafts].filter(Boolean))],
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
  useEffect(() => {
    if (!online) return;
    void fetchDoctor().then((data) => setDoctor(data ?? undefined));
    void fetchConfig().then(setSettings);
    void search("failsafe");
    void fetchOllamaModels().then(setModels);
  }, [online, search]);
  // This goes on while the daemon is away, or its return would go unnoticed.
  useEffect(() => {
    let polling = false;
    const poll = async () => {
      if (document.hidden || polling) return;
      polling = true;
      try {
        if (await refreshFiles()) await Promise.allSettled([refreshChat(), syncContext()]);
      } finally {
        polling = false;
      }
    };
    const timer = window.setInterval(() => void poll(), 4000);
    return () => window.clearInterval(timer);
  }, [refreshChat, syncContext, refreshFiles]);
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

  // Keep Monaco markers synced for whichever file is currently active (including cross-file jumps).
  useEffect(() => {
    if (!active || active.model.isDisposed()) return;
    if (!analysis) {
      monaco.editor.setModelMarkers(active.model, "nitpickd", []);
      return;
    }
    monaco.editor.setModelMarkers(
      active.model,
      "nitpickd",
      analysis.diagnostics
        .filter((d) => !d.relPath || d.relPath === active.path)
        .map((d) => ({
          startLineNumber: d.range.startLine,
          startColumn: d.range.startCol,
          endLineNumber: d.range.endLine,
          endColumn: d.range.endCol,
          message: `[${d.code}] ${d.message}`,
          severity:
            d.severity === "error"
              ? monaco.MarkerSeverity.Error
              : d.severity === "warning"
                ? monaco.MarkerSeverity.Warning
                : d.severity === "hint"
                  ? monaco.MarkerSeverity.Hint
                  : monaco.MarkerSeverity.Info,
        })),
    );
  }, [active, analysis]);

  // Live cursor-following Borrows refresh (debounced 200ms) when cursor enters another function.
  const borrowTimer = useRef<number | null>(null);
  const borrowSeq = useRef(0);
  const refreshBorrowsFor = useCallback(
    async (fnName: string) => {
      if (!active || !active.path.endsWith(".npk") || active.model.isDisposed()) return;
      const seq = ++borrowSeq.current;
      const res = await fetchBorrows(active.path, active.model.getValue(), fnName, analysis);
      if (seq !== borrowSeq.current || !res) return;
      setAnalysis((prev) =>
        prev ? { ...prev, borrows: res.borrows, functions: res.functions } : prev,
      );
    },
    [active, analysis],
  );
  const handleCursorLine = useCallback(
    (line: number) => {
      if (!active || !active.path.endsWith(".npk") || !analysis?.borrows) return;
      // An edit drops the analysis, so its line numbers are the text's.
      const fn = analysis.functions?.find((f) => f.startLine <= line && line <= f.endLine)?.name;
      if (!fn || fn === analysis.borrows.fnName) return;
      if (borrowTimer.current !== null) window.clearTimeout(borrowTimer.current);
      borrowTimer.current = window.setTimeout(() => {
        void refreshBorrowsFor(fn);
      }, 200);
    },
    [active, analysis?.borrows, analysis?.functions, refreshBorrowsFor],
  );
  useEffect(
    () => () => {
      if (borrowTimer.current !== null) window.clearTimeout(borrowTimer.current);
    },
    [],
  );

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
      void open(to.path, source, false, { keepAnalysis: source === undefined }).then(() =>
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
  const jump = (line: number, column = 1) => void goTo(undefined, line, column);

  /** Back to the place before the last jump, or forward again. */
  function step(way: "back" | "forward") {
    const spot = here();
    const to = spot && trail[way](spot);
    if (to) void moveTo(to);
    else setStatus(way === "back" ? "There is no place to go back to" : "There is no place to go forward to");
  }

  // The Find pane lists what a search found, or where a name is used.
  const [finding, setFinding] = useState<{ query: string; summary: string; groups: FindGroup[] }>(
    { query: "", summary: FIND_HELP, groups: [] },
  );
  const findRequest = useRef(0);
  async function find(query: string) {
    const request = ++findRequest.current;
    const wanted = query.trim();
    if (!wanted) return setFinding({ query, summary: FIND_HELP, groups: [] });
    setFinding((before) => ({ ...before, query }));
    // One question for a word, not one for each of its letters.
    await new Promise((resolve) => window.setTimeout(resolve, 150));
    if (request !== findRequest.current) return;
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
    const groups = referenceGroups(places);
    const count = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;
    setFinding({
      query: "",
      groups,
      summary: `${name} is in ${count(places.length, "place")}, ${count(groups.length, "file")}.`,
    });
    show("find");
  }
  function openFind() {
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
      const command = onMac() ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
      if (!command || e.shiftKey || e.altKey || e.key.toLowerCase() !== "p") return;
      // Or the browser prints the page.
      e.preventDefault();
      if (!document.querySelector("dialog[open]")) latest.current.openFind();
    }
    window.addEventListener("keydown", keydown, true);
    return () => window.removeEventListener("keydown", keydown, true);
  }, []);

  function apply(edits: readonly TextEditHunk[]) {
    if (!active || !edits.length) return;
    const mismatch = editTargetMismatch(analyzedPath.current, active.path);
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

  async function cancelVerification() {
    const job = proofJob.current;
    if (!job) return;
    proofJob.current = null;
    setAnalysis((prev) => prev && prev.proofJobId === job
      ? { ...prev, proofJobId: null, proofStatus: null } : prev);
    const seen = runs.latestEvent;
    const stopped = await cancelProof(job);
    if (seen === runs.latestEvent) setStatus(stopped ? "Verification cancelled" : "Could not confirm cancellation");
  }

  async function analyze(verify: boolean, tier: 1 | 2 = 1) {
    if (!active || !isNpk || busy.analyze) return;
    const run = runs.start("analyze");
    stopProof();
    setBusy((b) => withBusy(b, "analyze", true));
    setAnalysis(null);
    analyzedPath.current = null;
    setStatus(verify ? "Checking proof obligations…" : "Analyzing…");
    const { model } = active;
    monaco.editor.setModelMarkers(model, "nitpickd", []);
    // Borrows are per-function: analyze the one around the cursor.
    const cursorLine = editor.current?.getPosition()?.lineNumber ?? 1;
    const result = await analyzeCode(
      path,
      model.getValue(),
      verify,
      cursorLine,
      tier,
      moduleDrafts(),
    );
    if (!runs.isCurrent(run)) {
      if ("proofJobId" in result && result.proofJobId) void cancelProof(result.proofJobId);
      return;
    }
    setBusy((b) => withBusy(b, "analyze", false));
    if ("error" in result) {
      setStatus(result.error);
      return;
    }
    setAnalysis(result);
    analyzedPath.current = path;
    publishQuickfixes(model, result.quickfixes, result.armEdits);
    setStatus(
      result.analysisError ??
        `npkc ${result.cleanExit ? "OK" : "failed"} · ${result.diagnostics.length} diagnostics`,
    );
    show("problems");
    const activeRight = ["borrows", "limits"].some((p) => dock.current?.getPanel(p)?.api.isActive);
    if (verify) {
      show("z3");
    } else if (!activeRight) {
      show("failsafe");
    }

    // Poll only the job for this document revision. Edits, navigation and
    // new runs retire the previous id, including any response in flight.
    const job = result.proofJobId;
    let proof = result.proofStatus;
    if (!job || !proof) return;
    proofJob.current = job;
    let revision = 0;
    while (proof.obligations.some((row) => row.state === "queued" || row.state === "verifying")) {
      setStatus(`Verifying with Z3 · tier ${tier}…`);
      await new Promise((resolve) => window.setTimeout(resolve, 250));
      if (proofJob.current !== job) return;
      const update = await proofProgress(job, revision);
      if (proofJob.current !== job) return;
      // Apply only the job's news: rebuilding from `result` would undo a
      // Borrows function chosen at the cursor since it arrived.
      if ("error" in update) {
        stopProof();
        setAnalysis(proofUpdate(result, { proofStatus: null, proofJobId: null, analysisError: update.error }));
        setStatus(update.error);
        return;
      }
      revision = update.revision;
      if (!update.changed.length) continue;
      proof = mergeProgress(proof, update);
      setAnalysis(proofUpdate(result, { proofStatus: proof }));
    }
    proofJob.current = null;
    const { discharged, total, open } = proof.elisionSummary;
    setStatus(`Z3 tier ${tier} · ${discharged}/${total} discharged · ${open} open`);
  }

  async function format() {
    if (!active || !isNpk || busy.format) return;
    const run = runs.start("format");
    setBusy((b) => withBusy(b, "format", true));
    const result = await formatCode(active.model.getValue());
    if (!runs.isCurrent(run)) return;
    setBusy((b) => withBusy(b, "format", false));
    if ("error" in result) return setStatus(`Format refused · ${result.error}`);
    if (result.changed) rewrite(active.model, result.formattedText);
    setStatus(result.changed ? "Formatted · undo with Ctrl/Cmd+Z" : "Already formatted");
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
      if (ok && approve && proposal?.request.hunks.some((h) => h.relPath.endsWith(".npk"))) {
        invalidate();
        const model = editor.current?.getModel();
        if (model) monaco.editor.setModelMarkers(model, "nitpickd", []);
      }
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

  function newFile() {
    setDialog("new");
  }

  function chooseName(input: HTMLInputElement) {
    const name = input.value.trim();
    const wrong = whyNotNamed(name, files);
    if (wrong) {
      input.setCustomValidity(wrong);
      input.reportValidity();
      return;
    }
    setDialog(null);
    if (dialog === "copy") return void save(name);
    const mod = name.endsWith(".npk") ? name.split("/").pop()!.slice(0, -4) : null;
    // The next key pressed belongs to the new file, below its header.
    void moveTo(
      { path: name, line: mod ? 3 : 1, column: 1 },
      mod ? `mod:${mod};\n\n` : "",
    );
  }

  const prompt = (
    <Empty>
      {isNpk ? (
        <button className="npk-btn" disabled={busy.analyze} onClick={() => void analyze(false)}>
          Analyze {path}
        </button>
      ) : (
        "Open a Nitpick file to analyze it."
      )}
    </Empty>
  );
  const fixes = analysis?.quickfixes;
  const views: Record<string, ReactNode> = {
    editor: active ? (
      <EditorPanel
        doc={active}
        editorRef={editor}
        cursorRef={cursor}
        theme={theme}
        onCursorLine={handleCursorLine}
        onInput={() => {
          lastInput.current = performance.now();
        }}
        onReady={() => latest.current.settleJump()}
      />
    ) : (
      <Empty>
        <h2>{online ? "Start a Nitpick project" : "Anvil"}</h2>
        <p>{status}</p>
        {online && (
          <button className="npk-btn npk-btn-primary" onClick={newFile}>
            New file
          </button>
        )}
      </Empty>
    ),
    problems: analysis ? (
      <div className="npk-pane">
        <div className="npk-pane-header">
          <strong>Diagnostics ({analysis.diagnostics.length})</strong>
          <span>{path}</span>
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
              onClick={() => goTo(d.relPath, d.range.startLine, d.range.startCol)}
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
        {fixes?.map((f, i) => (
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
        onQuery={(query) => void find(query)}
        onOpen={(row) => void goTo(row.relPath, row.line, row.col)}
      />
    ),
    failsafe: analysis?.failsafe ? (
      <FailsafePane
        data={markProven(analysis.failsafe, analysis.proofStatus, path)}
        onJumpToLine={jump}
        onJumpToFile={(f, l) => goTo(f, l, 1)}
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
        onSelectFunction={(fn) => void refreshBorrowsFor(fn)}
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
          if (!active) return null;
          const res = await evalLimitSamples(active.model.getValue(), { subRule, superRule });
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
        onRunObligations={() => void analyze(true)}
        onRunTier2={() => void analyze(true, 2)}
        onCancel={() => void cancelVerification()}
        onOpenSite={(file, line) => goTo(file, line)}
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
        {analysis?.analysisError ?? "Verify the current file to see proof obligations."}
        <button className="npk-btn" disabled={busy.analyze || !isNpk} onClick={() => void analyze(true)}>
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
          invalidate();
          if (active) monaco.editor.setModelMarkers(active.model, "nitpickd", []);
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
          aria-label="Choose file name"
          ref={(el) => {
            if (el && !el.open) el.showModal();
          }}
          onCancel={() => setDialog(null)}
        >
          <form
            onSubmit={(event) => {
              event.preventDefault();
              chooseName(event.currentTarget.elements.namedItem("path") as HTMLInputElement);
            }}
          >
            <strong>{dialog === "new" ? "New Nitpick file" : "Save as a new file"}</strong>
            <label htmlFor="new-path">Path relative to this workspace</label>
            <input
              className="npk-input npk-mono"
              id="new-path"
              name="path"
              autoFocus
              required
              defaultValue={dialog === "copy" ? path : "main.npk"}
              onInput={(event) => event.currentTarget.setCustomValidity("")}
            />
            <div className="anvil-toolbar-group">
              <button type="button" className="npk-btn" onClick={() => setDialog(null)}>
                Cancel
              </button>
              <button className="npk-btn npk-btn-primary" type="submit">
                {dialog === "new" ? "Create draft" : "Save copy"}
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
          <button className="npk-btn" disabled={!online || saving} onClick={newFile}>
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
            onClick={() => setDialog("copy")}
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
            disabled={!isNpk || busy.analyze}
            onClick={() => void analyze(false)}
          >
            Analyze
          </button>
          <button className="npk-btn" disabled={!isNpk || busy.analyze} onClick={() => void analyze(true)}>
            Verify Z3
          </button>
          <button className="npk-btn" disabled={!isNpk || busy.format} onClick={() => void format()}>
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
              reset();
            }}
          />
        </panels.Provider>
      </main>
      <footer className="anvil-statusbar">
        <span ref={cursor} />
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
        {proof && (
          <span>
            Z3 · {proof.elisionSummary.discharged}/{proof.elisionSummary.total} discharged
          </span>
        )}
      </footer>
    </div>
  );
}
