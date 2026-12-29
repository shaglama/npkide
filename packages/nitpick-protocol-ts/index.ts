/**
 * Model: Neon
 * Date: 2026-12-20
 * Package: `@nitpick/protocol` (`packages/nitpick-protocol-ts/index.ts` — WP-01 Phase-0 Seed)
 *
 * Frozen Phase-0 TypeScript wire contracts shared across:
 *   - Track F (`packages/nitpick-ui-views/*` framework-agnostic safety & prover views)
 *   - Track G (`apps/nitpick-ide` & `packages/theia-nitpick-*` Lumino widgets & Chat Dock)
 *   - Track H (`packages/nitpick-vscode` portable `.vsix` extension for Antigravity / VSCodium)
 *
 * Maintains 100% 1-to-1 wire parity with `crates/nitpick-proto/src/lib.rs` and
 * `nitpick-ide-protocols.schema.json`. Zero `any` types permitted.
 */

export const MCP_VERSION_2026_07_28 = "2026-07-28" as const;
export const MCP_VERSION_2025_11_25 = "2025-11-25" as const;

export const JSONRPC_INVALID_PARAMS = -32602 as const;
export const MCP_ERR_HEADER_BODY_MISMATCH = -32020 as const;
export const MCP_ERR_UNSUPPORTED_VERSION = -32022 as const;

// ============================================================================
// 1. All 22 Nitpick SMT Obligation Kinds (`nitpick/src/backend/smt/smt_kinds.npk`)
// ============================================================================

export const SMT_OBLIGATION_KINDS = [
  "div-zero",
  "div-min",
  "overflow",
  "bounds",
  "cast-range",
  "exhaustive",
  "requires",
  "ensures",
  "invariant",
  "limit",
  "limit-subsume",
  "terminate",
  "stack-depth",
  "err-exit",
  "failsafe-post",
  "prove",
  "assert-static",
  "loop-step",
  "shift-range",
  "disjoint",
  "floor-spec",
  "floor-model",
] as const;

export type SmtObligationKind = (typeof SMT_OBLIGATION_KINDS)[number];

// ============================================================================
// 2. All 22 Nitpick System `failsafe` Errors (`reach.npk` + `alias.npk`)
// ============================================================================

export const UNCONDITIONAL_FLOOR_ERRORS = [
  "Unreachable",
  "HeapOom",
  "HeapBadRequest",
  "WildLeak",
  "StackExhausted",
  "MachineFault",
] as const;

export const CONDITIONAL_TRAP_ERRORS = [
  "IntOverflow",
  "DivByZero",
  "DivOverflow",
  "OutOfBounds",
  "TbbErr",
  "BadStep",
  "StaleHandle",
  "DeadlineExceeded",
  "LimitViolated",
  "ShiftRange",
  "CastRange",
  "RequiresViolated",
  "EnsuresViolated",
  "InvariantViolated",
  "DecreasesViolated",
  "BorrowOverlap",
] as const;

export const SYSTEM_FAILSAFE_ERRORS = [
  ...UNCONDITIONAL_FLOOR_ERRORS,
  ...CONDITIONAL_TRAP_ERRORS,
] as const;

export type UnconditionalFloorError = (typeof UNCONDITIONAL_FLOOR_ERRORS)[number];
export type ConditionalTrapError = (typeof CONDITIONAL_TRAP_ERRORS)[number];
export type SystemFailsafeError = (typeof SYSTEM_FAILSAFE_ERRORS)[number];

// ============================================================================
// 3. Shared Spans, Diagnostics, Package Lockfile & Layered IDE Config DTOs
// ============================================================================

export interface FileSpan {
  readonly uri: string;
  readonly startLine: number;
  readonly endLine: number;
}

export interface LineColRange {
  readonly startLine: number;
  readonly startCol: number;
  readonly endLine: number;
  readonly endCol: number;
}

export interface TextEditHunk {
  readonly range: LineColRange;
  readonly newText: string;
}

export interface CompilerDiagnostic {
  readonly code: string;
  readonly severity: "error" | "warning" | "info" | "hint";
  readonly message: string;
  readonly relPath: string;
  readonly range: LineColRange;
}

export type IdeProfile = "learner" | "standard" | "formal-strict" | "compiler-hacker";
export type VerifyTrigger = "on_type" | "on_save" | "manual";
export type McpTransportMode = "uds_only" | "uds_and_loopback_http";

export interface NitpickIdeConfigV1 {
  readonly profile: IdeProfile;
  readonly toolchain: {
    readonly npkc_path?: string | null;
    readonly npkg_path?: string | null;
    readonly llvm_bin_dir?: string | null;
    readonly z3_path?: string | null;
    readonly nikos_bin_dir?: string | null;
    readonly extra_picky_no_wildx: boolean;
    readonly shadow_debounce_ms: number;
  };
  readonly verify: {
    readonly trigger: VerifyTrigger;
    readonly tier1_rlimit: number;
    readonly tier1_timeout_ms: number;
    readonly tier2_rlimit: number;
    readonly tier2_timeout_ms: number;
  };
  readonly formatter: {
    readonly format_on_save: boolean;
    readonly max_width: number;
    readonly indent_spaces: number;
  };
  readonly mcp_server: {
    readonly enabled: boolean;
    readonly transport: McpTransportMode;
    readonly await_reply_max_sec: number;
    readonly require_diff_approval: true;
  };
}

export interface LockedPackageV1 {
  readonly name: string;
  readonly version: string;
  readonly source: string;
  readonly tree_sha256: string;
  readonly uses_wild: boolean;
  readonly uses_wildx: boolean;
  readonly extern_drivers: readonly string[];
  readonly public_errors: readonly string[];
  readonly conditional_traps_introduced: readonly SystemFailsafeError[];
  readonly lock_levels_used: readonly number[];
}

export interface NitpickLockV1 {
  readonly lock_version: 1;
  readonly root_project: string;
  readonly packages: readonly LockedPackageV1[];
}

export interface CapabilityBlastRadius {
  readonly usesWild: boolean;
  readonly usesWildx: boolean;
  readonly externDrivers: readonly string[];
  readonly addedFailsafePublicErrors: readonly string[];
  readonly addedConditionalTraps: readonly SystemFailsafeError[];
  readonly lockLevelsUsed: readonly number[];
}

// ============================================================================
// 4. All 12 Custom `nitpick/*` LSP 3.17 Extension Contracts
// ============================================================================

export const NITPICK_LSP_METHODS = {
  FAILSAFE_PATHS: "nitpick/failsafePaths",
  SYNC_FAILSAFE_ARMS: "nitpick/syncFailsafeArms",
  BORROW_RANGES: "nitpick/borrowRanges",
  LIMIT_INFERENCE: "nitpick/limitInference",
  EVALUATE_RULE: "nitpick/evaluateRule",
  PROOF_STATUS: "nitpick/proofStatus",
  DID_UPDATE_PROOF_STATUS: "nitpick/didUpdateProofStatus",
  VERIFY_ACTION: "nitpick/verifyAction",
  NIKOS_REPORT: "nitpick/nikosReport",
  DUAL_OPT_DIFF: "nitpick/dualOptDiff",
  DOC_AT_NODE: "nitpick/docAtNode",
  PACKAGE_GRAPH: "nitpick/packageGraph",
} as const;

export type NitpickLspMethod = (typeof NITPICK_LSP_METHODS)[keyof typeof NITPICK_LSP_METHODS];

/** A place as LSP has it: zero-based, in UTF-16 units. */
export interface LspPosition {
  readonly line: number;
  readonly character: number;
}

export type FailsafeArmCategory = "unconditional_system" | "conditional_system" | "user_error";

export interface ArmStatus {
  readonly errorId: string;
  readonly category: FailsafeArmCategory;
  readonly coveredInPick: boolean;
  readonly exitCode: number | null;
}

export interface WitnessHop {
  readonly fnName: string;
  readonly uri: string;
  readonly line: number;
  readonly expr: string;
  readonly smtDischarged?: boolean;
}

export interface WitnessChain {
  readonly errorId: string;
  readonly hops: readonly WitnessHop[];
}

export interface DeferHazard {
  readonly fnName: string;
  readonly uri: string;
  readonly deferLine: number;
  readonly trapLine: number;
  readonly trapExpr: string;
  readonly warning: string;
}

export interface FailsafePathsParams {
  readonly textDocument: { readonly uri: string };
  /** Only the witness paths of this error. */
  readonly errorFilter?: string;
}

export interface FailsafePathsResponse {
  readonly failsafeSpan: FileSpan;
  readonly requiredArms: readonly ArmStatus[];
  readonly missingArms: readonly string[];
  readonly deadArms: readonly string[];
  readonly witnessPaths: readonly WitnessChain[];
  readonly deferHazards: readonly DeferHazard[];
}

export interface SyncFailsafeArmsParams {
  readonly textDocument: { readonly uri: string };
  readonly defaultExitCode?: number;
}

export interface SyncFailsafeArmsResponse {
  readonly uri: string;
  readonly missingArms: readonly string[];
  /** Text edits as LSP has them: zero-based, in UTF-16 units. */
  readonly edits: readonly {
    readonly range: { readonly start: LspPosition; readonly end: LspPosition };
    readonly newText: string;
  }[];
  /** The same edits as the workbench has them. */
  readonly hunks: readonly TextEditHunk[];
}

export interface BorrowClaim {
  readonly claimId: string;
  readonly binding: string;
  readonly sigil: "$$i" | "$$m" | "@";
  readonly declLine: number;
  readonly lexicalEndLine: number;
  readonly conflictsWith: readonly string[];
}

export interface BindingLifecycle {
  readonly name: string;
  readonly typeName: string;
  readonly isOwning: boolean;
  readonly isFixed: boolean;
  readonly initLine: number | null;
  readonly movedAtLine: number | null;
}

/** The function is the one named, or the one the place is in, or the first. */
export interface BorrowRangesParams {
  readonly textDocument: { readonly uri: string };
  readonly position?: LspPosition;
  readonly fnName?: string;
}

export interface BorrowRangesResponse {
  readonly fnName: string;
  readonly claims: readonly BorrowClaim[];
  readonly bindings: readonly BindingLifecycle[];
  readonly escapeViolations: readonly CompilerDiagnostic[];
  readonly wildUnpairedAllocLines: readonly number[];
  readonly wildxViolations: readonly CompilerDiagnostic[];
}

export interface RuleAnalysis {
  readonly ruleName: string;
  readonly targetType: string;
  readonly clauses: readonly string[];
  /** Whether a struct field may have the rule: a field starts as zero.
   *  `null` when a clause is not one the analyser reads. */
  readonly includesVacantZero: boolean | null;
  readonly intervalSummary: string;
}

export interface LimitInferenceParams {
  readonly textDocument: { readonly uri: string };
  readonly ruleName?: string;
}

export interface LimitInferenceResponse {
  readonly rules: readonly RuleAnalysis[];
  readonly vacantZeroStructViolations: readonly CompilerDiagnostic[];
  readonly addressTakenViolations: readonly CompilerDiagnostic[];
  readonly unboundedOrMissingDecreases: readonly CompilerDiagnostic[];
  readonly recursiveSccs: readonly (readonly string[])[];
}

export interface EvaluateRuleParams {
  readonly textDocument: { readonly uri: string };
  /** The rule that each of `samples`, a literal, is tried against. */
  readonly ruleName?: string;
  readonly samples?: readonly string[];
  /** Asks whether every value of `subRule` satisfies `superRule`. */
  readonly subRule?: string;
  readonly superRule?: string;
}

export interface EvaluateRuleResponse {
  /** A sample that cannot be told, because the literal or a clause is not one
   *  the analyser reads, is not `ok`. */
  readonly samples: readonly { readonly literal: string; readonly ok: boolean }[] | null;
  readonly subsumption: {
    readonly subRule: string;
    readonly superRule: string;
    readonly subsumed: boolean;
    readonly counterexample: string | null;
  } | null;
}

export type ProofState =
  | "queued"
  | "verifying"
  | "discharged"
  | "open"
  | "budget"
  | "checker"
  | "unencoded"
  | "stale";

export interface ProofObligationRow {
  readonly id: string;
  readonly symbol: string;
  readonly kind: SmtObligationKind;
  readonly state: ProofState;
  readonly tier: 0 | 1 | 2;
  readonly smtSha256: string;
  /** The file `line` is in: a workspace path, or an absolute path outside the
   * workspace. Null for code that is in no file, like the compiler's prelude. */
  readonly relPath: string | null;
  readonly line: number;
  readonly rlimitUsed: number | null;
  readonly wallMs: number | null;
  readonly candidateCounterexample: Readonly<Record<string, string>> | null;
}

export interface ElisionSummary {
  readonly total: number;
  readonly discharged: number;
  readonly open: number;
  readonly budget: number;
}

export interface ProofStatusParams {
  readonly textDocument: { readonly uri: string };
  readonly range?: LineColRange;
}

export interface ProofStatusResponse {
  readonly obligations: readonly ProofObligationRow[];
  readonly elisionSummary: ElisionSummary;
}

/** What changed in a proof table since a revision the client has seen. */
export interface ProofProgress {
  /** Ask for what comes after this one next time. */
  readonly revision: number;
  readonly changed: readonly ProofObligationRow[];
  readonly elisionSummary: ElisionSummary;
}

export interface DidUpdateProofStatusNotification {
  readonly uri: string;
  readonly documentVersion: number;
  readonly updates: readonly ProofObligationRow[];
}

export interface VerifyActionParams {
  readonly uri: string;
  readonly action: "verify_fn" | "escalate_tier2" | "cancel" | "generate_repro_test";
  readonly obligationIds?: readonly string[];
}

export interface VerifyActionResponse {
  readonly jobId: string;
  readonly generatedTestSnippet?: string;
}

export interface NikosReportParams {
  readonly uri?: string;
  readonly checkers?: readonly string[];
  readonly domain?: "interval" | "octagon" | "apron-pk";
}

export interface NikosReportResponse {
  readonly domain: string;
  readonly debugInfoPresent: boolean;
  readonly findings: readonly CompilerDiagnostic[];
  readonly lineInvariants: Readonly<Record<string, readonly string[]>>;
}

export interface DualOptDiffParams {
  readonly targetPath: string;
  readonly testName?: string;
  readonly args?: readonly string[];
}

export interface OptLegOutcome {
  readonly optLabel: "-O0" | "-O2";
  readonly exitCode: number;
  /** The start of the output, up to 256 KiB. */
  readonly stdout: string;
  /** The size of the whole output. */
  readonly stdoutBytes: number;
  /** The start of the error output, up to 256 KiB. */
  readonly stderr: string;
  /** The size of the whole error output. */
  readonly stderrBytes: number;
  /**
   * The `failsafe` arm the exit status belongs to, such as `lesson_01.EBadInput`
   * or `*` for the catch-all. Read from source; `null` for a clean exit or when
   * another `exit` in the program could have written the same status.
   */
  readonly trappedFailsafeError: string | null;
}

export interface TrapFrame {
  readonly symbol: string;
  readonly function: string;
  readonly module: string | null;
  /** Where the function is declared, when that is the traced file (one based). */
  readonly declaredAtLine: number | null;
  /**
   * The file that declares a function of another module, by its workspace path,
   * or by its absolute path when it lies outside.
   */
  readonly declaredInFile?: string | null;
  readonly moduleLine?: number | null;
}

/** A line that raised an error or passed it on. */
export interface TrapErrorStep {
  readonly module: string;
  /** Named like `TrapFrame.declaredInFile`; `null` for the compiler's own prelude. */
  readonly file: string | null;
  readonly line: number;
  /** What the line says. */
  readonly source: string | null;
}

/** First trap in a saved build. */
export interface TrapReport {
  readonly trapped: boolean;
  /** The error as a `failsafe` arm names it, such as `DivByZero` or `app.EBadInput`. */
  readonly errorName?: string | null;
  /** Its number at run time. */
  readonly errorCode?: number | null;
  /**
   * The runtime's record of the error, oldest first: the line that raised it,
   * then each `relay` and `?!` it went through. The last is where the program
   * stopped. Empty when the runtime itself raised the error.
   */
  readonly errorPath?: readonly TrapErrorStep[];
  /** Later lines the runtime did not keep. */
  readonly omittedSteps?: number;
  /** The signal behind a machine fault, as the debugger describes it. */
  readonly signal?: string | null;
  readonly exitStatus: number | null;
  /** Innermost first. A very deep stack keeps only its innermost frames here. */
  readonly frames: readonly TrapFrame[];
  /** Frames left out of a very deep stack, between `frames` and `outerFrames`. */
  readonly omittedFrames?: number;
  /** The outermost frames of a very deep stack, `main` last; empty otherwise. */
  readonly outerFrames?: readonly TrapFrame[];
}

/** Something two builds of one program did differently. */
export type BehaviorDifference = "exitCode" | "stdout" | "stderr";

export interface DualOptDiffResponse {
  readonly identicalBehavior: boolean;
  /** Empty when the runs behaved alike. Outputs are compared whole, past what the legs show. */
  readonly differsIn: readonly BehaviorDifference[];
  readonly legO0: OptLegOutcome;
  readonly legO2: OptLegOutcome;
  readonly irDiffUnified: string;
}

export interface DocAtNodeParams {
  readonly textDocument: { readonly uri: string };
  readonly position: LspPosition;
}

export interface DocCard {
  readonly title: string;
  readonly tutorialRelPath: string | null;
  readonly specRelPath: string | null;
  readonly decisionIds: readonly string[];
  readonly markdownExcerpt: string;
  readonly runnableExampleId: string | null;
  /** The bundle section this card starts, for reading it whole. */
  readonly sectionId: number | null;
}

/** One section of the offline reference, whole, with its subsections. */
export interface DocSection {
  readonly id: number;
  readonly title: string;
  readonly sourceKind: "tutorial" | "spec";
  readonly relPath: string;
  readonly markdown: string;
  readonly decisionIds: readonly string[];
  readonly previousId: number | null;
  readonly nextId: number | null;
}

export interface PackageGraphParams {
  readonly previewAddDepPath?: string;
}

export interface PackageGraphResponse {
  readonly rootProject: string;
  readonly resolvedLocalPaths: Readonly<Record<string, string>>;
  readonly stubWarnings: readonly CompilerDiagnostic[];
  readonly capabilityRollup: CapabilityBlastRadius;
}

// ============================================================================
// 5. All 16 Inverted AI Harness MCP Tools, 6 Resources & 5 Prompts
// ============================================================================

export const NITPICK_MCP_TOOLS = {
  CHAT_LIST_THREADS: "ide.chat.list_threads",
  CHAT_READ_THREAD: "ide.chat.read_thread",
  CHAT_POST_MESSAGE: "ide.chat.post_message",
  CHAT_AWAIT_USER_REPLY: "ide.chat.await_user_reply",
  CHAT_PROPOSE_DIFF: "ide.chat.propose_diff",
  WB_GET_CONTEXT: "ide.workbench.get_context",
  WB_READ_BUFFER: "ide.workbench.read_buffer",
  WB_OPEN_LOCATION: "ide.workbench.open_location",
  WB_GET_DIFF_STATUS: "ide.workbench.get_diff_status",
  PANE_GET_SNAPSHOT: "ide.pane.get_snapshot",
  GRAPH_FAILSAFE: "nitpick.graph.failsafe",
  GRAPH_BORROWS: "nitpick.graph.borrows",
  LIMITS_EVALUATE: "nitpick.limits.evaluate",
  VERIFY_Z3: "nitpick.verify.z3",
  DOCS_LOOKUP: "nitpick.docs.lookup",
  BUILD_RUN_GATED: "nitpick.build.run_gated",
} as const;

export type NitpickMcpToolName = (typeof NITPICK_MCP_TOOLS)[keyof typeof NITPICK_MCP_TOOLS];

export const NITPICK_MCP_RESOURCES = [
  "nitpick://workspace/manifest",
  "nitpick://workspace/diagnostics",
  "nitpick://workspace/failsafe-ledger",
  "nitpick://workspace/obligations",
  "nitpick://chat/active-thread",
  "nitpick://docs/spec/{doc_slug}",
] as const;

export const NITPICK_MCP_PROMPTS = [
  "nitpick/discharge-z3-obligation",
  "nitpick/audit-o0-o2-divergence",
  "nitpick/resolve-failsafe-and-defers",
  "nitpick/idiomatic-port-review",
  "nitpick/cross-family-handoff",
] as const;

export type ChatRole = "user" | "assistant" | "auditor" | "system";

export interface McpChatPostMessageRequest {
  readonly threadId?: string;
  readonly agentBadge: string;
  readonly role?: "assistant" | "auditor" | "system";
  readonly markdown: string;
  readonly correlationId: string;
  readonly stream?: {
    readonly chunkIndex: number;
    readonly final: boolean;
  };
}

export interface ChatMessageRecord {
  /** Advances on each accepted chunk. Replace earlier messages with the same msgId. */
  readonly seq: number;
  readonly msgId: string;
  readonly threadId: string;
  readonly role: ChatRole;
  readonly agentBadge: string;
  readonly markdown: string;
  readonly diffProposalId: string | null;
  readonly timestampUtc: string;
  readonly stream?: McpChatPostMessageRequest["stream"];
  /** Present on questions, including questions with free-text replies only. */
  readonly quickChoices?: readonly string[];
}

export interface DiffHunkInput {
  readonly relPath: string;
  readonly expectedBaseSha256: string;
  readonly unifiedDiff: string;
}

export interface McpChatProposeDiffRequest {
  readonly threadId?: string;
  readonly agentBadge: string;
  readonly title: string;
  readonly rationaleMarkdown: string;
  readonly hunks: readonly DiffHunkInput[];
}

export type DiffProposalStatus = "pending_user_approval" | "applied" | "rejected" | "conflict";

export type AwaitReplyStatus = "replied" | "input_required" | "timeout" | "cancelled";

export interface McpChatAwaitReplyResponse {
  readonly status: AwaitReplyStatus;
  readonly latestSeq: number;
  readonly replyMarkdown: string | null;
  readonly selectedChoice: string | null;
  readonly requestState: string | null;
}

export type NitpickPaneKind =
  | "failsafe"
  | "borrows"
  | "limits"
  | "z3"
  | "nikos"
  | "diff_opt"
  | "locks"
  | "docs";

/** Actions `nitpick.build.run_gated` actually accepts; keep in step with
 *  the server dispatch in `crates/nitpick-mcp/src/tools.rs`. */
export type GatedBuildAction = "check" | "verify" | "fmt_check";

// ============================================================================
// 6. Pure Zero-Dependency Runtime Guards (Used Across UI & Extension Hosts)
// ============================================================================

const SHA256_RE = /^[0-9a-f]{64}$/;
const SAFE_REL_PATH_RE = /^(?![/\\])(?!.*(?:^|[/\\])\.\.(?:[/\\]|$))[^\u0000-\u001f]+$/;

const SMT_SET: ReadonlySet<string> = new Set<string>(SMT_OBLIGATION_KINDS);
const SYS_ERR_SET: ReadonlySet<string> = new Set<string>(SYSTEM_FAILSAFE_ERRORS);

export function isSha256Hex(value: string): boolean {
  return SHA256_RE.test(value);
}

export function isSafeRelPath(value: string): boolean {
  return value.length >= 1 && value.length <= 512 && SAFE_REL_PATH_RE.test(value);
}

export function isSmtObligationKind(value: string): value is SmtObligationKind {
  return SMT_SET.has(value);
}

export function isSystemFailsafeError(value: string): value is SystemFailsafeError {
  return SYS_ERR_SET.has(value);
}
