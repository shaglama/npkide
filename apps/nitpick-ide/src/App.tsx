import type {
  DocCard,
  DocSection,
  DualOptDiffResponse,
  NitpickIdeConfigV1,
  TextEditHunk,
  TrapReport,
} from "@nitpick/protocol";
import {
  BorrowSwimlanePane,
  DebugTrapPane,
  DiffOptLocksPane,
  FailsafePane,
  InvertedChatDock,
  LimitStudioPane,
  OfflineDocsPane,
  SettingsPane,
  Z3CockpitPane,
  type DoctorEntry,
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
} from "./apiClient.js";
import { monaco, publishQuickfixes } from "./nitpickMonaco.js";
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

const panels = createContext<Record<string, ReactNode>>({});
const components = {
  panel: ({ api }: IDockviewPanelProps) => useContext(panels)[api.id] ?? null,
};
const titles = {
  problems: "Problems",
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
  for (const id of ["diffopt", "debug", "settings"] as const) add(id, bottom, "within");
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
}: {
  doc: Document;
  editorRef: React.RefObject<Editor | null>;
  cursorRef: React.RefObject<HTMLSpanElement | null>;
  theme: Theme;
  onCursorLine?: (line: number) => void;
}) {
  const host = useRef<HTMLDivElement>(null);
  const currentDoc = useRef<Document>(doc);
  const themeRef = useRef(theme);
  themeRef.current = theme;
  const cursorCbRef = useRef(onCursorLine);
  cursorCbRef.current = onCursorLine;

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
    const sub = editor.onDidChangeCursorPosition(updateCursor);
    updateCursor();
    return () => {
      sub.dispose();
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
    moduleDrafts,
    online,
    saving,
    open,
    save,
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
  const searchId = useRef(0);
  const [docsQuery, setDocsQuery] = useState("failsafe");
  const [docSection, setDocSection] = useState<DocSection | null>(null);
  const [config, setConfig] = useState<NitpickIdeConfigV1 | null>(null);
  const [doctor, setDoctor] = useState<Record<string, DoctorEntry>>();
  const [chat, setChat] = useState<Awaited<ReturnType<typeof fetchChat>>>(null);
  const [threadId, setThreadId] = useState("default");
  const chatRequest = useRef(0);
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
      const bottomIds = ["problems", "diffopt", "debug", "settings"];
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
  const openSection = useCallback(async (sectionId: number) => {
    const id = ++searchId.current;
    const section = await fetchDocSection(sectionId);
    if (id !== searchId.current) return;
    if (section) setDocSection(section);
    else setStatus("Could not load that section of the reference");
  }, []);
  const refreshChat = useCallback(async () => {
    const request = ++chatRequest.current;
    const data = await fetchChat(currentThread.current);
    if (request !== chatRequest.current) return;
    if (!data) return setStatus("Could not refresh chat");
    if (data.threadId === currentThread.current)
      setChat((prev) => (JSON.stringify(prev) === JSON.stringify(data) ? prev : data));
  }, []);
  // Keep the agent tools honest: tell nitpickd what is open and where the
  // cursor is, and follow a place an agent asked to be shown.
  const sentView = useRef("");
  const seenReveal = useRef<number | null>(null);
  const latest = useRef({ path, drafts, goTo, jumpTo: jump });
  latest.current = { path, drafts, goTo, jumpTo: jump };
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
      latest.current.goTo(reveal.relPath, reveal.line, reveal.col);
      setStatus(`An agent pointed to ${reveal.relPath}:${reveal.line}`);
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
    void fetchConfig().then(setConfig);
    void search("failsafe");
    void fetchOllamaModels().then(setModels);
    let polling = false;
    const timer = window.setInterval(() => {
      if (document.hidden || polling) return;
      polling = true;
      void Promise.allSettled([refreshChat(), syncContext(), refreshFiles()]).finally(() => {
        polling = false;
      });
    }, 4000);
    return () => window.clearInterval(timer);
  }, [online, refreshChat, search, syncContext, refreshFiles]);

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

  function jump(line: number, column = 1) {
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

  // A jump into another file waits here until that file is the open one.
  const pendingJump = useRef<{ path: string; line: number; column: number } | null>(null);
  useEffect(() => {
    const target = pendingJump.current;
    if (!target || active?.path !== target.path) return;
    pendingJump.current = null;
    // The editor for a newly opened file is created in this same commit.
    const timer = window.setTimeout(() => latest.current.jumpTo(target.line, target.column), 0);
    return () => window.clearTimeout(timer);
  }, [active]);

  function goTo(file: string | undefined, line: number, column = 1) {
    if (!file || file === path) return jump(line, column);
    // The list can lag behind the disk; opening is the real test.
    const target = { path: file, line, column };
    pendingJump.current = target;
    void open(file, undefined, false, { keepAnalysis: true }).then(() =>
      window.setTimeout(() => {
        // The file did not open (a draft was kept, or it is gone): forget the jump.
        if (pendingJump.current === target) pendingJump.current = null;
      }, 2000),
    );
  }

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
      edits.map(({ range: r, newText }) => ({
        range: new monaco.Range(r.startLine, r.startCol, r.endLine, r.endCol),
        text: newText,
      })),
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
    if (result.changed) {
      active.model.pushStackElement();
      active.model.pushEditOperations(
        [],
        [{ range: active.model.getFullModelRange(), text: result.formattedText }],
        () => null,
      );
      active.model.pushStackElement();
    }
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
    const blocked = ["", ".", "..", ".git", ".nitpick", "target", "node_modules", "dist", "build"];
    const validExt = /\.(npk|md|toml)$/.test(name);
    const validNpkStem = !name.endsWith(".npk") || /(^|\/)[a-zA-Z_]\w*\.npk$/.test(name);
    if (
      !name ||
      files.includes(name) ||
      name.split("/").some((p) => blocked.includes(p)) ||
      !validExt ||
      !validNpkStem
    ) {
      input.setCustomValidity("Enter an unused workspace path (.npk, .toml, or .md), e.g. src/main.npk");
      input.reportValidity();
      return;
    }
    setDialog(null);
    if (dialog === "copy") void save(name);
    else if (name.endsWith(".npk")) {
      const mod = name.split("/").pop()!.slice(0, -4);
      void open(name, `mod:${mod};\n\n`);
    } else {
      void open(name, "");
    }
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
        onOpenSection={(id) => void openSection(id)}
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
    settings: config ? (
      <SettingsPane
        config={config}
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
          setConfig(res.config);
          setStatus("Updated .nitpick/ide.toml");
          return null;
        }}
      />
    ) : (
      <Empty>Configuration unavailable · check .nitpick/ide.toml</Empty>
    ),
    chat: (
      <InvertedChatDock
        threadId={threadId}
        threads={chat?.threads ?? ["default"]}
        onThreadChange={setThreadId}
        messages={activeChat?.messages ?? []}
        proposals={activeChat?.proposals ?? []}
        ollamaModels={models}
        busyProposalId={busyProposalId}
        proposalError={proposalError}
        onOpenFile={(f) => goTo(f, 1, 1)}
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
          <select
            aria-label="Workspace file"
            className="npk-select npk-mono"
            value={path}
            disabled={!files.length || saving}
            onChange={(e) => void open(e.target.value)}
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
        {drafts.length > 0 && <span className="npk-text-warn">{drafts.length} unsaved</span>}
        {proof && (
          <span>
            Z3 · {proof.elisionSummary.discharged}/{proof.elisionSummary.total} discharged
          </span>
        )}
      </footer>
    </div>
  );
}
