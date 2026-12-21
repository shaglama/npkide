import type {
  DocCard,
  DocSection,
  DualOptDiffResponse,
  NitpickIdeConfigV1,
  TextEditHunk,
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
  decideProposal,
  fetchChat,
  fetchConfig,
  fetchDocSection,
  fetchDoctor,
  fetchOllamaModels,
  fetchReveal,
  formatCode,
  patchConfig,
  postChat,
  reportView,
  runDualOpt,
  searchDocs,
  type AnalyzePayload,
} from "./apiClient.js";
import { monaco, publishQuickfixes } from "./nitpickMonaco.js";
import { changed, useWorkspace, type Document } from "./workspace.js";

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
  debug: "Base Lens",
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
}: {
  doc: Document;
  editorRef: React.RefObject<Editor | null>;
  cursorRef: React.RefObject<HTMLSpanElement | null>;
  theme: Theme;
}) {
  const host = useRef<HTMLDivElement>(null);
  const initialTheme = useRef(theme);
  useEffect(() => {
    if (!host.current) return;
    const editor = monaco.editor.create(host.current, {
      model: doc.model,
      theme: initialTheme.current,
      automaticLayout: true,
      minimap: { enabled: false },
      fontSize: 14,
      lineHeight: 21,
      scrollBeyondLastLine: false,
      padding: { top: 10 },
      fontFamily: "JetBrains Mono, Fira Code, ui-monospace, monospace",
    });
    editorRef.current = editor;
    editor.restoreViewState(doc.view);
    const cursor = () => {
      const pos = editor.getPosition();
      if (pos && cursorRef.current)
        cursorRef.current.textContent = `Ln ${pos.lineNumber}, Col ${pos.column}`;
    };
    editor.onDidChangeCursorPosition(cursor);
    cursor();
    return () => {
      doc.view = editor.saveViewState();
      editorRef.current = null;
      editor.dispose();
    };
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
  const [diffOpt, setDiffOpt] = useState<DualOptDiffResponse | null>(null);
  // Busy is tracked per action: a long proof run must not lock Format.
  const [busyAction, setBusyAction] = useState<"analyze" | "format" | "compare" | null>(null);
  const revision = useRef(0);
  const invalidate = useCallback(() => {
    ++revision.current;
    setAnalysis(null);
    setDiffOpt(null);
    setBusyAction(null);
    publishQuickfixes(null);
    setStatus("Ready");
  }, []);
  const {
    active,
    files,
    drafts,
    online,
    saving,
    open,
    save,
    dialog,
    setDialog,
    refreshFiles,
  } = useWorkspace(setStatus, invalidate);
  const [docs, setDocs] = useState<{ hits: DocCard[]; examples: OfflineDocsExample[] }>({
    hits: [],
    examples: [],
  });
  const searchId = useRef(0);
  const [docSection, setDocSection] = useState<DocSection | null>(null);
  const [config, setConfig] = useState<NitpickIdeConfigV1 | null>(null);
  const [doctor, setDoctor] = useState<Record<string, DoctorEntry>>();
  const [chat, setChat] = useState<Awaited<ReturnType<typeof fetchChat>>>(null);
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
    // A closed panel is reopened instead of the action silently vanishing.
    if (id in titles) {
      api
        .addPanel({ id, component: "panel", title: titles[id as keyof typeof titles] })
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
    const data = await fetchChat();
    if (data) setChat((prev) => (JSON.stringify(prev) === JSON.stringify(data) ? prev : data));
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
    void fetchDoctor().then((data) => setDoctor(data ?? undefined));
    void fetchConfig().then(setConfig);
    void search("failsafe");
    void refreshChat();
    void syncContext();
    void fetchOllamaModels().then(setModels);
    const timer = window.setInterval(() => {
      if (document.hidden) return;
      void refreshChat();
      void syncContext();
      void refreshFiles();
    }, 4000);
    return () => window.clearInterval(timer);
  }, [online, refreshChat, search, syncContext, refreshFiles]);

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
    void open(file).then(() =>
      window.setTimeout(() => {
        // The file did not open (a draft was kept, or it is gone): forget the jump.
        if (pendingJump.current === target) pendingJump.current = null;
      }, 2000),
    );
  }

  function apply(edits: readonly TextEditHunk[]) {
    if (!active || !edits.length) return;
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

  async function analyze(verify: boolean) {
    if (!active || !isNpk || busyAction === "analyze") return;
    const id = ++revision.current;
    setBusyAction("analyze");
    setAnalysis(null);
    setStatus(verify ? "Checking proof obligations…" : "Analyzing…");
    const { model } = active;
    monaco.editor.setModelMarkers(model, "nitpickd", []);
    // Borrows are per-function: analyze the one around the cursor.
    const cursorLine = editor.current?.getPosition()?.lineNumber ?? 1;
    let fnName: string | undefined;
    for (let line = cursorLine; line >= 1; line--) {
      const m =
        /^(?:pub\s+|async\s+|inline\s+|noinline\s+|pure\s+|fixed\s+)*func:([A-Za-z_]\w*)/.exec(
          model.getLineContent(line).trim(),
        );
      if (m?.[1]) {
        fnName = m[1];
        break;
      }
    }
    const result = await analyzeCode(path, model.getValue(), verify, fnName);
    if (revision.current !== id) return;
    setBusyAction((cur) => (cur === "analyze" ? null : cur));
    if (!result) {
      setStatus("Analysis failed · check nitpickd and workspace configuration");
      return;
    }
    setAnalysis(result);
    publishQuickfixes(model, result.quickfixes);
    monaco.editor.setModelMarkers(
      model,
      "nitpickd",
      result.diagnostics
        .filter((d) => !d.relPath || d.relPath === path)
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
    setStatus(
      result.analysisError ??
        `npkc ${result.cleanExit ? "OK" : "failed"} · ${result.diagnostics.length} diagnostics`,
    );
    show("problems");
    show(verify ? "z3" : "failsafe");
  }

  async function format() {
    if (!active || !isNpk || busyAction === "format") return;
    const id = ++revision.current;
    setBusyAction("format");
    const result = await formatCode(active.model.getValue());
    if (revision.current !== id) return;
    setBusyAction((cur) => (cur === "format" ? null : cur));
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

  async function compare() {
    if (!active || !isNpk || busyAction === "compare") return;
    if (dirty) return setStatus("Save your draft before comparing builds.");
    if (
      !window.confirm(`Compile and execute ${path} twice on this computer? Run only trusted code.`)
    )
      return;
    const id = ++revision.current;
    setBusyAction("compare");
    setDiffOpt(null);
    setStatus("Comparing saved builds…");
    const result = await runDualOpt(path);
    if (revision.current !== id) return;
    setBusyAction((cur) => (cur === "compare" ? null : cur));
    if ("error" in result) return setStatus(result.error);
    setDiffOpt(result);
    const arms = [result.legO0.trappedFailsafeError, result.legO2.trappedFailsafeError].filter(
      (arm): arm is string => !!arm,
    );
    const named = arms.length ? ` · failsafe arm ${[...new Set(arms)].join(" / ")}` : "";
    setStatus(`${result.identicalBehavior ? "Outputs match" : "Outputs differ"}${named}`);
    show("diffopt");
  }

  async function decide(id: string, approve: boolean) {
    if (deciding.current) return;
    const proposal = chat?.proposals.find((p) => p.proposalId === id);
    const touches = (file: string) => proposal?.request.hunks.some((h) => h.relPath === file);
    if (approve && drafts.some(touches))
      return setStatus("Save or reload the affected drafts before approving.");
    deciding.current = true;
    setBusyProposalId(id);
    try {
      const start = revision.current;
      const ok = await decideProposal(id, approve);
      const skippedReload = ok && approve && touches(path) && revision.current !== start;
      setStatus(
        ok
          ? approve
            ? skippedReload
              ? "Proposal applied · this file changed meanwhile — Reload to see it"
              : "Proposal applied"
            : "Proposal rejected"
          : "Proposal failed · check the file and base revision",
      );
      if (ok && approve && touches(path) && revision.current === start)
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
    if (
      !name ||
      files.includes(name) ||
      name.split("/").some((p) => ["", ".", "..", ".git", ".nitpick"].includes(p)) ||
      (dialog === "new" ? !/(^|\/)[a-zA-Z_]\w*\.npk$/.test(name) : !/\.(npk|md|toml)$/.test(name))
    ) {
      input.setCustomValidity("Enter an unused workspace path such as src/main.npk");
      input.reportValidity();
      return;
    }
    setDialog(null);
    if (dialog === "copy") void save(name);
    else {
      const mod = name.split("/").pop()!.slice(0, -4);
      void open(name, `mod:${mod};\n\n`);
    }
  }

  const prompt = (
    <Empty>
      {isNpk ? (
        <button className="npk-btn" disabled={busyAction === "analyze"} onClick={() => void analyze(false)}>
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
      <EditorPanel doc={active} editorRef={editor} cursorRef={cursor} theme={theme} />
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
          <button
            key={i}
            className="npk-link-btn diagnostic"
            title={d.relPath && d.relPath !== path ? `Open ${d.relPath}` : undefined}
            onClick={() => goTo(d.relPath, d.range.startLine, d.range.startCol)}
          >
            <strong>{d.code}</strong> · {d.relPath}:{d.range.startLine}:{d.range.startCol} ·{" "}
            {d.message}
          </button>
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
        data={analysis.failsafe}
        onJumpToLine={jump}
        {...(analysis.armEdits.length && analysis.failsafe.failsafeSpan.endLine > 1
          ? { onSyncMissingArms: () => apply(analysis.armEdits) }
          : {})}
      />
    ) : (
      prompt
    ),
    borrows: analysis?.borrows ? (
      <BorrowSwimlanePane data={analysis.borrows} onJumpToLine={jump} />
    ) : (
      prompt
    ),
    limits: analysis?.limits ? (
      <LimitStudioPane data={analysis.limits} onJumpToLine={jump} />
    ) : (
      prompt
    ),
    z3: proof ? (
      <Z3CockpitPane data={proof} onRunObligations={() => void analyze(true)} onJumpToLine={jump} />
    ) : (
      <Empty>
        {analysis?.analysisError ?? "Verify the current file to see proof obligations."}
        <button className="npk-btn" disabled={busyAction === "analyze" || !isNpk} onClick={() => void analyze(true)}>
          Run Z3
        </button>
      </Empty>
    ),
    diffopt: diffOpt ? (
      <DiffOptLocksPane
        diffOpt={diffOpt}
        {...(analysis?.packageGraph ? { packageGraph: analysis.packageGraph } : {})}
        onRunDualOpt={() => void compare()}
      />
    ) : (
      <Empty>
        Compare stdout, stderr and exit codes for the saved file.
        <button className="npk-btn" disabled={busyAction === "compare" || !isNpk} onClick={() => void compare()}>
          Run -O0 and -O2
        </button>
      </Empty>
    ),
    debug: <DebugTrapPane lldbDapAvailable={doctor?.lldb_dap?.ok ?? false} />,
    docs: (
      <OfflineDocsPane
        {...docs}
        section={docSection}
        onSearch={(q) => void search(q)}
        onOpenSection={(id) => void openSection(id)}
        onCloseSection={() => {
          ++searchId.current;
          setDocSection(null);
        }}
        onLoadExample={(ex) => {
          if (files.includes(ex.filename))
            return setStatus(
              `${ex.filename} already exists. Choose another workspace to load this example.`,
            );
          void open(ex.filename, ex.source);
        }}
      />
    ),
    settings: config ? (
      <SettingsPane
        config={config}
        {...(doctor ? { doctor } : {})}
        onPatchConfig={async (patch) => {
          const updated = await patchConfig(patch);
          if (updated) setConfig(updated);
          setStatus(updated ? "Updated .nitpick/ide.toml" : "Settings update failed");
        }}
      />
    ) : (
      <Empty>Configuration unavailable · check .nitpick/ide.toml</Empty>
    ),
    chat: (
      <InvertedChatDock
        messages={chat?.messages ?? []}
        proposals={chat?.proposals ?? []}
        ollamaModels={models}
        busyProposalId={busyProposalId}
        onSendMessage={async (msg) => {
          const sent = await postChat(msg);
          if (sent) await refreshChat();
          else setStatus("Could not send message · draft kept");
          return sent;
        }}
        onApproveProposal={(id) => void decide(id, true)}
        onRejectProposal={(id) => void decide(id, false)}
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
          <button
            className="npk-btn"
            disabled={!active?.sha256 || saving}
            onClick={() => void open(path, undefined, true)}
          >
            Reload
          </button>
        </div>
        <div className="anvil-toolbar-group">
          <button
            className="npk-btn npk-btn-primary"
            disabled={!isNpk || busyAction === "analyze"}
            onClick={() => void analyze(false)}
          >
            Analyze
          </button>
          <button className="npk-btn" disabled={!isNpk || busyAction === "analyze"} onClick={() => void analyze(true)}>
            Verify Z3
          </button>
          <button className="npk-btn" disabled={!isNpk || busyAction === "format"} onClick={() => void format()}>
            Format
          </button>
          <button className="npk-btn" disabled={!isNpk || busyAction === "compare"} onClick={() => void compare()}>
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
