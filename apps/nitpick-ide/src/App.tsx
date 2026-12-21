import type {
  BorrowRangesResponse,
  DocCard,
  DualOptDiffResponse,
  FailsafePathsResponse,
  LimitInferenceResponse,
  NitpickIdeConfigV1,
  PackageGraphResponse,
  ProofStatusResponse,
} from "@nitpick/protocol";
import {
  MOCK_BORROW_RANGES,
  MOCK_DOC_CARD,
  MOCK_DUAL_OPT_DIFF,
  MOCK_FAILSAFE_PATHS,
  MOCK_IDE_CONFIG,
  MOCK_LIMIT_INFERENCE,
  MOCK_NIKOS_REPORT,
  MOCK_PACKAGE_GRAPH,
  MOCK_PROOF_STATUS,
} from "@nitpick/ui-mocks";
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
  type UiChatMessage,
  type UiDiffProposal,
} from "@nitpick/ui-views";
import {
  DockviewReact,
  type DockviewReadyEvent,
  type IDockviewPanelProps,
} from "dockview-react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  analyzeCode,
  decideProposal,
  fetchChat,
  fetchConfig,
  fetchDoctor,
  fetchFile,
  fetchFiles,
  fetchOllamaModels,
  formatCode,
  patchConfig,
  postChat,
  runDualOpt,
  saveFile,
  searchDocs,
  type AnalyzePayload,
} from "./apiClient.js";
import { ensureNitpickMonacoRegistered, monaco } from "./nitpickMonaco.js";

const DEFAULT_SAMPLE_CODE = `mod:pump_ctrl;

error:ESensorOffline;
error:ECavitation;

Rules<int32>:r_duty_pct = { $ >= 0i32, $ <= 100i32 };
Rules<int32>:r_nonzero_div = { $ >= 1i32, $ <= 1000i32 };
Rules<int32>:r_cruise_pct = { $ >= 20i32, $ <= 80i32 };

pub struct:PumpState = {
    limit<r_duty_pct> int32:duty;
    int64:ticks;
    sealed bool:armed;
};

pub func:compute_step_flow = int32(
    $$i PumpState:st,
    limit<r_nonzero_div> int32:divisor
) never fails {
    pass (st.duty / divisor);
};

pub func:main = int32(cstring[]:_~argv) {
    PumpState:pump = PumpState { duty: 0i32, ticks: 0i64, armed: true };
    fixed int32:flow = _!compute_step_flow($$i pump, 5i32);
    discard(flow);
    exit 0i32;
};

func:failsafe = int32(Error:e) {
    pick (e) {
        (Unreachable, HeapOom, HeapBadRequest, WildLeak, StackExhausted, MachineFault) {
            exit 70i32;
        },
        (IntOverflow, LimitViolated, DivByZero) {
            exit 65i32;
        },
        (*) {
            exit 1i32;
        }
    }
    exit 1i32;
};
`;

interface IdeStore {
  activeFile: string;
  code: string;
  theme: "anvil-dark" | "anvil-light" | "anvil-high-contrast";
  analysis: AnalyzePayload | null;
  failsafe: FailsafePathsResponse;
  borrows: BorrowRangesResponse;
  limits: LimitInferenceResponse;
  proofStatus: ProofStatusResponse;
  diffOpt: DualOptDiffResponse;
  packageGraph: PackageGraphResponse;
  docsHits: DocCard[];
  docsExamples: OfflineDocsExample[];
  config: NitpickIdeConfigV1;
  doctor: Record<string, DoctorEntry> | undefined;
  chatMessages: UiChatMessage[];
  proposals: UiDiffProposal[];
  ollamaModels: string[];
  onCodeChange: (next: string) => void;
  onJumpToLine: (line: number) => void;
  onSyncArms: () => void;
  onRunObligations: () => void;
  onRunDualOpt: () => void;
  onSearchDocs: (q: string) => void;
  onLoadExample: (ex: OfflineDocsExample) => void;
  onPatchConfig: (patch: string) => void;
  onSendChat: (md: string) => void;
  onApproveProposal: (id: string) => void;
  onRejectProposal: (id: string) => void;
  onCursorMove: (line: number, col: number) => void;
  editorRef: React.MutableRefObject<monaco.editor.IStandaloneCodeEditor | null>;
}

function MonacoEditorPanel({ params }: IDockviewPanelProps<{ store: IdeStore }>) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const storeRef = useRef(params.store);
  storeRef.current = params.store;

  useEffect(() => {
    ensureNitpickMonacoRegistered();
    if (!hostRef.current) return;
    const editor = monaco.editor.create(hostRef.current, {
      value: storeRef.current.code,
      language: "nitpick",
      theme: storeRef.current.theme,
      automaticLayout: true,
      minimap: { enabled: false },
      fontSize: 13,
      fontFamily: "JetBrains Mono, Fira Code, ui-monospace, monospace",
    });
    storeRef.current.editorRef.current = editor;
    editor.onDidChangeModelContent(() => {
      storeRef.current.onCodeChange(editor.getValue());
    });
    editor.onDidChangeCursorPosition((ev) => {
      storeRef.current.onCursorMove(ev.position.lineNumber, ev.position.column);
    });
    return () => {
      storeRef.current.editorRef.current = null;
      editor.dispose();
    };
  }, []);

  const quickfixes = params.store.analysis?.quickfixes ?? [];
  return (
    <div className="anvil-editor-wrap">
      {quickfixes.length > 0 ? (
        <div className="anvil-quickfix-bar">
          <strong>Quick-Fixes:</strong>
          {quickfixes.slice(0, 4).map((qf, idx) => (
            <span key={`${qf.code}-${idx}`} className="npk-badge npk-badge-warn">
              {qf.code}: {qf.title}
            </span>
          ))}
        </div>
      ) : null}
      <div ref={hostRef} className="anvil-monaco-host" />
    </div>
  );
}

export function App() {
  const editorRef = useRef<monaco.editor.IStandaloneCodeEditor | null>(null);
  const dockApiRef = useRef<DockviewReadyEvent["api"] | null>(null);
  const [backendLive, setBackendLive] = useState(false);
  const [files, setFiles] = useState<string[]>(["src/pump_ctrl.npk"]);
  const [activeFile, setActiveFile] = useState("src/pump_ctrl.npk");
  const [code, setCode] = useState(DEFAULT_SAMPLE_CODE);
  const [theme, setTheme] = useState<"anvil-dark" | "anvil-light" | "anvil-high-contrast">(
    "anvil-dark",
  );
  const [layoutPreset, setLayoutPreset] = useState("systems-builder");
  const [cursor, setCursor] = useState({ line: 1, col: 1 });
  const [statusMsg, setStatusMsg] = useState("Ready");

  const [analysis, setAnalysis] = useState<AnalyzePayload | null>(null);
  const [failsafe, setFailsafe] = useState<FailsafePathsResponse>(MOCK_FAILSAFE_PATHS);
  const [borrows, setBorrows] = useState<BorrowRangesResponse>(MOCK_BORROW_RANGES);
  const [limits, setLimits] = useState<LimitInferenceResponse>(MOCK_LIMIT_INFERENCE);
  const [proofStatus, setProofStatus] = useState<ProofStatusResponse>(MOCK_PROOF_STATUS);
  const [diffOpt, setDiffOpt] = useState<DualOptDiffResponse>(MOCK_DUAL_OPT_DIFF);
  const [packageGraph, setPackageGraph] = useState<PackageGraphResponse>(MOCK_PACKAGE_GRAPH);
  const [docsHits, setDocsHits] = useState<DocCard[]>([MOCK_DOC_CARD]);
  const [docsExamples, setDocsExamples] = useState<OfflineDocsExample[]>([]);
  const [config, setConfig] = useState<NitpickIdeConfigV1>(MOCK_IDE_CONFIG);
  const [doctor, setDoctor] = useState<Record<string, DoctorEntry> | undefined>(undefined);
  const [chatMessages, setChatMessages] = useState<UiChatMessage[]>([]);
  const [proposals, setProposals] = useState<UiDiffProposal[]>([]);
  const [ollamaModels, setOllamaModels] = useState<string[]>([]);

  const applyDiagnosticsToMonaco = useCallback((diags: AnalyzePayload["diagnostics"]) => {
    const editor = editorRef.current;
    const model = editor?.getModel();
    if (!model) return;
    monaco.editor.setModelMarkers(
      model,
      "nitpickd",
      diags.map((d) => ({
        startLineNumber: Math.max(1, d.range.startLine),
        startColumn: Math.max(1, d.range.startCol),
        endLineNumber: Math.max(1, d.range.endLine),
        endColumn: Math.max(2, d.range.endCol),
        message: `[${d.code}] ${d.message}`,
        severity:
          d.severity === "error"
            ? monaco.MarkerSeverity.Error
            : monaco.MarkerSeverity.Warning,
      })),
    );
  }, []);

  const handleAnalyze = useCallback(
    async (runObligations = false) => {
      setStatusMsg(runObligations ? "Running npkc --obligations + Z3..." : "Analyzing in shadow dir...");
      const res = await analyzeCode(activeFile, code, runObligations);
      if (!res) {
        setStatusMsg("Backend offline (showing mock safety state)");
        return;
      }
      setAnalysis(res);
      applyDiagnosticsToMonaco(res.diagnostics);
      if (res.failsafe) setFailsafe(res.failsafe);
      if (res.borrows) setBorrows(res.borrows);
      if (res.limits) setLimits(res.limits);
      if (res.proofStatus) setProofStatus(res.proofStatus);
      if (res.packageGraph) setPackageGraph(res.packageGraph);
      setStatusMsg(
        res.cleanExit
          ? `npkc OK · ${res.diagnostics.length} diagnostics`
          : `${res.diagnostics.length} diagnostic(s)`,
      );
    },
    [activeFile, code, applyDiagnosticsToMonaco],
  );

  const handleFormat = useCallback(async () => {
    const res = await formatCode(code);
    if ("error" in res) {
      setStatusMsg(`Format refused: ${res.error}`);
      return;
    }
    setCode(res.formattedText);
    editorRef.current?.setValue(res.formattedText);
    setStatusMsg(res.changed ? "Formatted (token-equivalent verified)" : "Already formatted");
  }, [code]);

  const handleDualOpt = useCallback(async () => {
    setStatusMsg("Running -O0 vs opt -O2...");
    const res = await runDualOpt(activeFile);
    if (res) {
      setDiffOpt(res);
      setStatusMsg(res.identicalBehavior ? "-O0/-O2 MATCH" : "-O0/-O2 DIVERGENCE!");
    } else {
      setStatusMsg("Dual-opt requires saved workspace .npk file");
    }
  }, [activeFile]);

  const handleSearchDocs = useCallback(async (q: string) => {
    const res = await searchDocs(q);
    if (res) {
      setDocsHits(res.hits);
      setDocsExamples(res.examples);
    }
  }, []);

  const refreshChat = useCallback(async () => {
    const res = await fetchChat();
    if (res) {
      setChatMessages(res.messages);
      setProposals(res.proposals);
    }
  }, []);

  useEffect(() => {
    document.body.dataset.theme = theme;
    monaco.editor.setTheme(theme);
  }, [theme]);

  useEffect(() => {
    void (async () => {
      const [doc, fileRes, cfg, docs, chat, models] = await Promise.all([
        fetchDoctor(),
        fetchFiles(),
        fetchConfig(),
        searchDocs("failsafe"),
        fetchChat(),
        fetchOllamaModels(),
      ]);
      if (doc) {
        setBackendLive(true);
        setDoctor(doc);
      }
      if (fileRes && fileRes.files.length > 0) {
        setFiles(fileRes.files);
        const firstNpk = fileRes.files.find((f) => f.endsWith(".npk")) ?? fileRes.files[0];
        if (firstNpk) {
          setActiveFile(firstNpk);
          const content = await fetchFile(firstNpk);
          if (content !== null) {
            setCode(content);
            editorRef.current?.setValue(content);
          }
        }
      }
      if (cfg) setConfig(cfg);
      if (docs) {
        setDocsHits(docs.hits);
        setDocsExamples(docs.examples);
      }
      if (chat) {
        setChatMessages(chat.messages);
        setProposals(chat.proposals);
      }
      setOllamaModels(models);
    })();
  }, []);

  const store: IdeStore = {
    activeFile,
    code,
    theme,
    analysis,
    failsafe,
    borrows,
    limits,
    proofStatus,
    diffOpt,
    packageGraph,
    docsHits,
    docsExamples,
    config,
    doctor,
    chatMessages,
    proposals,
    ollamaModels,
    editorRef,
    onCodeChange: (next) => setCode(next),
    onCursorMove: (line, col) => setCursor({ line, col }),
    onJumpToLine: (line) => {
      editorRef.current?.revealLineInCenter(line);
      editorRef.current?.setPosition({ lineNumber: line, column: 1 });
      editorRef.current?.focus();
    },
    onSyncArms: () => {
      void handleAnalyze(false);
    },
    onRunObligations: () => {
      void handleAnalyze(true);
    },
    onRunDualOpt: () => {
      void handleDualOpt();
    },
    onSearchDocs: (q) => {
      void handleSearchDocs(q);
    },
    onLoadExample: (ex) => {
      setActiveFile(ex.filename);
      setCode(ex.source);
      editorRef.current?.setValue(ex.source);
      setStatusMsg(`Loaded example ${ex.id}`);
    },
    onPatchConfig: (tomlPatch) => {
      void (async () => {
        const updated = await patchConfig(tomlPatch);
        if (updated) {
          setConfig(updated);
          setStatusMsg("Updated .nitpick/ide.toml (comments preserved)");
        }
      })();
    },
    onSendChat: (md) => {
      void (async () => {
        await postChat(md);
        await refreshChat();
      })();
    },
    onApproveProposal: (id) => {
      void (async () => {
        const ok = await decideProposal(id, true);
        if (ok) {
          setStatusMsg(`Applied diff proposal ${id}`);
          await refreshChat();
        }
      })();
    },
    onRejectProposal: (id) => {
      void (async () => {
        await decideProposal(id, false);
        await refreshChat();
      })();
    },
  };

  const storeRef = useRef(store);
  storeRef.current = store;

  const components = useRef({
    editor: (props: IDockviewPanelProps<{ store: IdeStore }>) => (
      <MonacoEditorPanel {...props} params={{ store: storeRef.current }} />
    ),
    failsafe: () => (
      <FailsafePane
        data={storeRef.current.failsafe}
        onJumpToLine={storeRef.current.onJumpToLine}
        onSyncMissingArms={storeRef.current.onSyncArms}
      />
    ),
    borrows: () => (
      <BorrowSwimlanePane
        data={storeRef.current.borrows}
        onJumpToLine={storeRef.current.onJumpToLine}
      />
    ),
    limits: () => (
      <LimitStudioPane
        data={storeRef.current.limits}
        onJumpToLine={storeRef.current.onJumpToLine}
      />
    ),
    z3: () => (
      <Z3CockpitPane
        data={storeRef.current.proofStatus}
        nikos={MOCK_NIKOS_REPORT}
        onRunObligations={storeRef.current.onRunObligations}
        onJumpToLine={storeRef.current.onJumpToLine}
      />
    ),
    diffopt: () => (
      <DiffOptLocksPane
        diffOpt={storeRef.current.diffOpt}
        packageGraph={storeRef.current.packageGraph}
        onRunDualOpt={storeRef.current.onRunDualOpt}
      />
    ),
    debug: () => <DebugTrapPane lldbDapAvailable={storeRef.current.doctor?.lldb_dap?.ok ?? true} />,
    docs: () => (
      <OfflineDocsPane
        hits={storeRef.current.docsHits}
        examples={storeRef.current.docsExamples}
        onSearch={storeRef.current.onSearchDocs}
        onLoadExample={storeRef.current.onLoadExample}
      />
    ),
    settings: () => (
      <SettingsPane
        config={storeRef.current.config}
        {...(storeRef.current.doctor ? { doctor: storeRef.current.doctor } : {})}
        onPatchConfig={storeRef.current.onPatchConfig}
      />
    ),
    chat: () => (
      <InvertedChatDock
        messages={storeRef.current.chatMessages}
        proposals={storeRef.current.proposals}
        ollamaModels={storeRef.current.ollamaModels}
        onSendMessage={storeRef.current.onSendChat}
        onApproveProposal={storeRef.current.onApproveProposal}
        onRejectProposal={storeRef.current.onRejectProposal}
      />
    ),
  });

  const applyLayout = useCallback((api: DockviewReadyEvent["api"], preset: string) => {
    api.clear();
    const editorPanel = api.addPanel({
      id: "editor",
      component: "editor",
      title: activeFile,
      params: { store: storeRef.current },
    });
    const rightRef = api.addPanel({
      id: preset === "formal-audit" ? "z3" : preset === "learner" ? "docs" : "failsafe",
      component: preset === "formal-audit" ? "z3" : preset === "learner" ? "docs" : "failsafe",
      title: preset === "formal-audit" ? "Z3 & NIKOS" : preset === "learner" ? "Offline Docs" : "Failsafe",
      position: { referencePanel: editorPanel, direction: "right" },
    });
    api.addPanel({
      id: "borrows",
      component: "borrows",
      title: "Borrows",
      position: { referencePanel: rightRef, direction: "within" },
    });
    api.addPanel({
      id: "limits",
      component: "limits",
      title: "Limits",
      position: { referencePanel: rightRef, direction: "within" },
    });
    if (preset !== "formal-audit") {
      api.addPanel({
        id: "z3",
        component: "z3",
        title: "Z3 & NIKOS",
        position: { referencePanel: rightRef, direction: "within" },
      });
    }
    if (preset !== "learner") {
      api.addPanel({
        id: "docs",
        component: "docs",
        title: "Offline Docs",
        position: { referencePanel: rightRef, direction: "within" },
      });
    }
    api.addPanel({
      id: "chat",
      component: "chat",
      title: "AI Chat & Diffs",
      position: { referencePanel: rightRef, direction: "within" },
    });
    const bottomPanel = api.addPanel({
      id: "diffopt",
      component: "diffopt",
      title: "-O0/-O2 & Pkgs",
      position: { referencePanel: editorPanel, direction: "below" },
    });
    api.addPanel({
      id: "debug",
      component: "debug",
      title: "Debug & Base Lens",
      position: { referencePanel: bottomPanel, direction: "within" },
    });
    api.addPanel({
      id: "settings",
      component: "settings",
      title: "Settings",
      position: { referencePanel: bottomPanel, direction: "within" },
    });
    editorPanel.api.setActive();
  }, [activeFile]);

  const onReady = useCallback(
    (event: DockviewReadyEvent) => {
      dockApiRef.current = event.api;
      applyLayout(event.api, layoutPreset);
    },
    [applyLayout, layoutPreset],
  );

  return (
    <div className="anvil-shell">
      <header className="anvil-topbar">
        <div className="anvil-brand">
          <span className="anvil-brand-mark">N</span>
          <span>Anvil — Nitpick IDE</span>
          <span className={`npk-badge ${backendLive ? "npk-badge-ok" : "npk-badge-warn"}`}>
            {backendLive ? "nitpickd LIVE" : "preview mode"}
          </span>
        </div>

        <div className="anvil-toolbar-group">
          <select
            className="npk-select npk-mono"
            value={activeFile}
            onChange={(e) => {
              const next = e.target.value;
              setActiveFile(next);
              void (async () => {
                const text = await fetchFile(next);
                if (text !== null) {
                  setCode(text);
                  editorRef.current?.setValue(text);
                }
              })();
            }}
          >
            {files.map((f) => (
              <option key={f} value={f}>
                {f}
              </option>
            ))}
          </select>
          <button type="button" className="npk-btn npk-btn-primary" onClick={() => void handleAnalyze(false)}>
            Analyze
          </button>
          <button type="button" className="npk-btn" onClick={() => void handleAnalyze(true)}>
            Verify Z3
          </button>
          <button type="button" className="npk-btn" onClick={() => void handleFormat()}>
            Format
          </button>
          <button
            type="button"
            className="npk-btn"
            onClick={() => {
              void saveFile(activeFile, code, true).then((ok) =>
                setStatusMsg(ok ? `Saved ${activeFile}` : "Save failed"),
              );
            }}
          >
            Save
          </button>
          <button type="button" className="npk-btn" onClick={() => void handleDualOpt()}>
            -O0/-O2
          </button>
        </div>

        <div className="anvil-toolbar-group">
          <select
            className="npk-select"
            value={layoutPreset}
            onChange={(e) => {
              const p = e.target.value;
              setLayoutPreset(p);
              if (dockApiRef.current) applyLayout(dockApiRef.current, p);
            }}
          >
            <option value="systems-builder">Systems Builder</option>
            <option value="formal-audit">Formal Audit</option>
            <option value="learner">Learner</option>
          </select>
          <select
            className="npk-select"
            value={theme}
            onChange={(e) =>
              setTheme(e.target.value as "anvil-dark" | "anvil-light" | "anvil-high-contrast")
            }
          >
            <option value="anvil-dark">Anvil Dark</option>
            <option value="anvil-light">Anvil Light</option>
            <option value="anvil-high-contrast">High Contrast</option>
          </select>
        </div>
      </header>

      <main className="anvil-main">
        <DockviewReact
          className={theme === "anvil-light" ? "dockview-theme-light" : "dockview-theme-dark"}
          components={components.current}
          onReady={onReady}
        />
      </main>

      <footer className="anvil-statusbar">
        <span>
          {activeFile} · Ln {cursor.line}, Col {cursor.col} · {statusMsg}
        </span>
        <span>
          Z3: {proofStatus.elisionSummary.discharged}/{proofStatus.elisionSummary.total} elided ·
          MCP 2026-07-28 loopback
        </span>
      </footer>
    </div>
  );
}
