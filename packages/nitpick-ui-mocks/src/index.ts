import type {
  BorrowRangesResponse,
  DocCard,
  DocSection,
  DualOptDiffResponse,
  FailsafePathsResponse,
  LimitInferenceResponse,
  McpChatAwaitReplyResponse,
  McpChatPostMessageRequest,
  McpChatProposeDiffRequest,
  NikosReportResponse,
  NitpickIdeConfigV1,
  NitpickLockV1,
  PackageGraphResponse,
  ProofStatusResponse,
} from "@nitpick/protocol";

export const MOCK_SHA256 =
  "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

export const MOCK_IDE_CONFIG: NitpickIdeConfigV1 = {
  profile: "standard",
  toolchain: {
    npkc_path: "/opt/nitpick/bin/npkc",
    npkg_path: "/opt/nitpick/bin/builder",
    llvm_bin_dir: "/usr/bin",
    z3_path: "/usr/bin/z3",
    nikos_bin_dir: "/usr/local/bin",
    extra_picky_no_wildx: false,
    shadow_debounce_ms: 350,
  },
  verify: {
    trigger: "on_save",
    tier1_rlimit: 2_000_000,
    tier1_timeout_ms: 5_000,
    tier2_rlimit: 20_000_000,
    tier2_timeout_ms: 30_000,
  },
  formatter: {
    format_on_save: true,
    max_width: 100,
    indent_spaces: 4,
  },
  mcp_server: {
    enabled: true,
    transport: "uds_and_loopback_http",
    await_reply_max_sec: 50,
    require_diff_approval: true,
  },
};

export const MOCK_LOCK_V1: NitpickLockV1 = {
  lock_version: 1,
  root_project: "pump_ctrl",
  packages: [
    {
      name: "nitpick-parse",
      version: "0.3.0",
      source: "path+../nitpick-parse",
      tree_sha256: MOCK_SHA256,
      uses_wild: false,
      uses_wildx: false,
      extern_drivers: [],
      public_errors: [],
      conditional_traps_introduced: ["HeapOom"],
      lock_levels_used: [],
    },
  ],
};

export const MOCK_PACKAGE_GRAPH: PackageGraphResponse = {
  rootProject: "pump_ctrl",
  resolvedLocalPaths: { "nitpick-parse": "../nitpick-parse" },
  stubWarnings: [],
  capabilityRollup: {
    usesWild: false,
    usesWildx: false,
    externDrivers: [],
    addedFailsafePublicErrors: ["pump_ctrl.ECavitation"],
    addedConditionalTraps: ["LimitViolated", "DivByZero"],
    lockLevelsUsed: [10],
  },
};

export const MOCK_FAILSAFE_PATHS: FailsafePathsResponse = {
  failsafeSpan: {
    uri: "file:///ws/src/pump_ctrl.npk",
    startLine: 71,
    endLine: 86,
  },
  requiredArms: [
    {
      errorId: "Unreachable",
      category: "unconditional_system",
      coveredInPick: true,
      exitCode: 70,
    },
    {
      errorId: "DivByZero",
      category: "conditional_system",
      coveredInPick: false,
      exitCode: null,
    },
    {
      errorId: "pump_ctrl.ECavitation",
      category: "user_error",
      coveredInPick: true,
      exitCode: 66,
    },
  ],
  missingArms: ["DivByZero"],
  deadArms: [],
  witnessPaths: [
    {
      errorId: "DivByZero",
      hops: [
        {
          fnName: "main",
          uri: "file:///ws/src/pump_ctrl.npk",
          line: 66,
          expr: "_!compute_step_flow($$i pump, 5i32)",
        },
        {
          fnName: "compute_step_flow",
          uri: "file:///ws/src/pump_ctrl.npk",
          line: 29,
          expr: "st.duty / divisor",
          smtDischarged: true,
        },
      ],
    },
  ],
  deferHazards: [
    {
      fnName: "main",
      uri: "file:///ws/src/pump_ctrl.npk",
      deferLine: 55,
      trapLine: 60,
      trapExpr: "!!! ECavitation",
      warning: "defer block bypassed on `!!!` trap to failsafe",
    },
  ],
};

export const MOCK_BORROW_RANGES: BorrowRangesResponse = {
  fnName: "main",
  claims: [
    {
      claimId: "c1",
      binding: "pump",
      sigil: "$$m",
      declLine: 65,
      lexicalEndLine: 65,
      conflictsWith: [],
    },
    {
      claimId: "c2",
      binding: "pump",
      sigil: "$$i",
      declLine: 66,
      lexicalEndLine: 66,
      conflictsWith: [],
    },
  ],
  bindings: [
    {
      name: "pump",
      typeName: "PumpState",
      isOwning: false,
      isFixed: false,
      initLine: 53,
      movedAtLine: null,
    },
    {
      name: "flow",
      typeName: "int32",
      isOwning: false,
      isFixed: true,
      initLine: 66,
      movedAtLine: null,
    },
  ],
  escapeViolations: [],
  wildUnpairedAllocLines: [],
  wildxViolations: [],
};

export const MOCK_LIMIT_INFERENCE: LimitInferenceResponse = {
  rules: [
    {
      ruleName: "r_duty_pct",
      targetType: "int32",
      clauses: ["$ >= 0i32", "$ <= 100i32"],
      includesVacantZero: true,
      intervalSummary: "[0, 100]",
    },
    {
      ruleName: "r_nonzero_div",
      targetType: "int32",
      clauses: ["$ >= 1i32", "$ <= 1000i32"],
      includesVacantZero: false,
      intervalSummary: "[1, 1000]",
    },
  ],
  vacantZeroStructViolations: [],
  addressTakenViolations: [],
  unboundedOrMissingDecreases: [],
  recursiveSccs: [],
};

export const MOCK_PROOF_STATUS: ProofStatusResponse = {
  obligations: [
    {
      id: "o1",
      symbol: "@compute_step_flow",
      kind: "div-zero",
      state: "discharged",
      tier: 1,
      smtSha256: MOCK_SHA256,
      relPath: "src/pump_ctrl.npk",
      line: 29,
      rlimitUsed: 1420,
      wallMs: 4,
      candidateCounterexample: null,
    },
    {
      id: "o2",
      symbol: "@ramp_to_cruise",
      kind: "limit-subsume",
      state: "discharged",
      tier: 1,
      smtSha256: MOCK_SHA256,
      relPath: "src/pump_ctrl.npk",
      line: 37,
      rlimitUsed: 980,
      wallMs: 3,
      candidateCounterexample: null,
    },
    {
      id: "o3",
      symbol: "@example_open",
      kind: "bounds",
      state: "open",
      tier: 1,
      smtSha256: MOCK_SHA256,
      relPath: "src/pump_ctrl.npk",
      line: 50,
      rlimitUsed: 12300,
      wallMs: 18,
      candidateCounterexample: { idx: "16i64" },
    },
  ],
  elisionSummary: {
    total: 3,
    discharged: 2,
    open: 1,
    budget: 0,
  },
};

export const MOCK_NIKOS_REPORT: NikosReportResponse = {
  domain: "interval",
  debugInfoPresent: false,
  findings: [],
  lineInvariants: {
    "29": ["divisor in [1, 1000]"],
  },
};

export const MOCK_DUAL_OPT_DIFF: DualOptDiffResponse = {
  identicalBehavior: true,
  differsIn: [],
  legO0: {
    optLabel: "-O0",
    exitCode: 0,
    stdout: "ok\n",
    stdoutBytes: 3,
    stderr: "",
    stderrBytes: 0,
    trappedFailsafeError: null,
  },
  legO2: {
    optLabel: "-O2",
    exitCode: 0,
    stdout: "ok\n",
    stdoutBytes: 3,
    stderr: "",
    stderrBytes: 0,
    trappedFailsafeError: null,
  },
  irDiffUnified: "",
};

export const MOCK_DOC_CARD: DocCard = {
  title: "Failsafe Reachability (NITPICK-REACH-002)",
  tutorialRelPath: "01_QUICK_START.md",
  specRelPath: "meta/specs/CONTROL_REFERENCE.md",
  decisionIds: ["D-179"],
  markdownExcerpt:
    "Every executable must name every reachable error explicitly inside `pick (e)` in `func:failsafe`.",
  runnableExampleId: "01_hello",
  sectionId: 41,
};

export const MOCK_DOC_SECTION: DocSection = {
  id: 41,
  title: "Errors and failsafe",
  sourceKind: "tutorial",
  relPath: "01_QUICK_START.md",
  markdown:
    "## Errors and failsafe\n\nEvery executable must name every reachable error explicitly inside `pick (e)` in `func:failsafe`.\n\n### Why `(*)` counts for nothing\n\nA new failure mode is always acknowledged before the program compiles again (D-179).",
  decisionIds: ["D-179"],
  previousId: 40,
  nextId: 43,
};

export const MOCK_CHAT_POST: McpChatPostMessageRequest = {
  threadId: "pump-audit-01",
  agentBadge: "Neon · agy",
  role: "assistant",
  markdown: "Verified `div-zero` is discharged under `limit<r_nonzero_div>`.",
  correlationId: "neon-turn-1",
  stream: { chunkIndex: 0, final: true },
};

export const MOCK_DIFF_PROPOSAL: McpChatProposeDiffRequest = {
  threadId: "pump-audit-01",
  agentBadge: "Neon · agy",
  title: "Add DivByZero arm to failsafe",
  rationaleMarkdown: "Clears `NITPICK-REACH-002` when elision is disabled.",
  hunks: [
    {
      relPath: "src/pump_ctrl.npk",
      expectedBaseSha256: MOCK_SHA256,
      unifiedDiff: "@@ -76,1 +76,2 @@\n+        (DivByZero) { exit(65i32); }\n",
    },
  ],
};

export const MOCK_AWAIT_REPLY: McpChatAwaitReplyResponse = {
  status: "replied",
  latestSeq: 2,
  replyMarkdown: "Apply & Verify",
  selectedChoice: "Apply & Verify",
  requestState: null,
};
