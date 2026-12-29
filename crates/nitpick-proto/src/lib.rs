// Model: Neon
// Date: 2026-12-20
// Crate: `nitpick-proto` (`crates/nitpick-proto/src/lib.rs` — WP-02 Phase-0 Seed)
//
// Frozen Phase-0 contract crate for `nitpickd`, `npkfmt`, `npkdb`, and `nitpick-mcp-stdio`.
// Once `WP-03` tags `v0.1.0-contracts`, this file is READ-ONLY across parallel Tracks A-H
// unless modified through a Coordinator-approved Contract Change Request (`CCR-NNN.md`).

#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

pub mod constants {
    //! Frozen wire method names, MCP tool identifiers, resource URIs, and protocol versions.

    pub const MCP_VERSION_2026_07_28: &str = "2026-07-28";
    pub const MCP_VERSION_2025_11_25: &str = "2025-11-25";

    // JSON-RPC 2.0 / MCP 2026-07-28 standard & protocol error codes
    pub const JSONRPC_INVALID_PARAMS: i32 = -32602;
    pub const MCP_ERR_HEADER_BODY_MISMATCH: i32 = -32020;
    pub const MCP_ERR_UNSUPPORTED_VERSION: i32 = -32022;

    // 12 Custom `nitpick/*` LSP 3.17 Extension Methods
    pub const LSP_FAILSAFE_PATHS: &str = "nitpick/failsafePaths";
    pub const LSP_SYNC_FAILSAFE_ARMS: &str = "nitpick/syncFailsafeArms";
    pub const LSP_BORROW_RANGES: &str = "nitpick/borrowRanges";
    pub const LSP_LIMIT_INFERENCE: &str = "nitpick/limitInference";
    pub const LSP_EVALUATE_RULE: &str = "nitpick/evaluateRule";
    pub const LSP_PROOF_STATUS: &str = "nitpick/proofStatus";
    pub const LSP_DID_UPDATE_PROOF_STATUS: &str = "nitpick/didUpdateProofStatus";
    pub const LSP_VERIFY_ACTION: &str = "nitpick/verifyAction";
    pub const LSP_NIKOS_REPORT: &str = "nitpick/nikosReport";
    pub const LSP_DUAL_OPT_DIFF: &str = "nitpick/dualOptDiff";
    pub const LSP_DOC_AT_NODE: &str = "nitpick/docAtNode";
    pub const LSP_PACKAGE_GRAPH: &str = "nitpick/packageGraph";

    pub const ALL_LSP_EXTENSIONS: [&str; 12] = [
        LSP_FAILSAFE_PATHS,
        LSP_SYNC_FAILSAFE_ARMS,
        LSP_BORROW_RANGES,
        LSP_LIMIT_INFERENCE,
        LSP_EVALUATE_RULE,
        LSP_PROOF_STATUS,
        LSP_DID_UPDATE_PROOF_STATUS,
        LSP_VERIFY_ACTION,
        LSP_NIKOS_REPORT,
        LSP_DUAL_OPT_DIFF,
        LSP_DOC_AT_NODE,
        LSP_PACKAGE_GRAPH,
    ];

    // 16 Inverted AI Harness MCP Tools
    pub const MCP_TOOL_CHAT_LIST_THREADS: &str = "ide.chat.list_threads";
    pub const MCP_TOOL_CHAT_READ_THREAD: &str = "ide.chat.read_thread";
    pub const MCP_TOOL_CHAT_POST_MESSAGE: &str = "ide.chat.post_message";
    pub const MCP_TOOL_CHAT_AWAIT_USER_REPLY: &str = "ide.chat.await_user_reply";
    pub const MCP_TOOL_CHAT_PROPOSE_DIFF: &str = "ide.chat.propose_diff";
    pub const MCP_TOOL_WB_GET_CONTEXT: &str = "ide.workbench.get_context";
    pub const MCP_TOOL_WB_READ_BUFFER: &str = "ide.workbench.read_buffer";
    pub const MCP_TOOL_WB_OPEN_LOCATION: &str = "ide.workbench.open_location";
    pub const MCP_TOOL_WB_GET_DIFF_STATUS: &str = "ide.workbench.get_diff_status";
    pub const MCP_TOOL_PANE_GET_SNAPSHOT: &str = "ide.pane.get_snapshot";
    pub const MCP_TOOL_GRAPH_FAILSAFE: &str = "nitpick.graph.failsafe";
    pub const MCP_TOOL_GRAPH_BORROWS: &str = "nitpick.graph.borrows";
    pub const MCP_TOOL_LIMITS_EVALUATE: &str = "nitpick.limits.evaluate";
    pub const MCP_TOOL_VERIFY_Z3: &str = "nitpick.verify.z3";
    pub const MCP_TOOL_DOCS_LOOKUP: &str = "nitpick.docs.lookup";
    pub const MCP_TOOL_BUILD_RUN_GATED: &str = "nitpick.build.run_gated";

    pub const ALL_MCP_TOOLS: [&str; 16] = [
        MCP_TOOL_CHAT_LIST_THREADS,
        MCP_TOOL_CHAT_READ_THREAD,
        MCP_TOOL_CHAT_POST_MESSAGE,
        MCP_TOOL_CHAT_AWAIT_USER_REPLY,
        MCP_TOOL_CHAT_PROPOSE_DIFF,
        MCP_TOOL_WB_GET_CONTEXT,
        MCP_TOOL_WB_READ_BUFFER,
        MCP_TOOL_WB_OPEN_LOCATION,
        MCP_TOOL_WB_GET_DIFF_STATUS,
        MCP_TOOL_PANE_GET_SNAPSHOT,
        MCP_TOOL_GRAPH_FAILSAFE,
        MCP_TOOL_GRAPH_BORROWS,
        MCP_TOOL_LIMITS_EVALUATE,
        MCP_TOOL_VERIFY_Z3,
        MCP_TOOL_DOCS_LOOKUP,
        MCP_TOOL_BUILD_RUN_GATED,
    ];

    // 6 MCP Resources
    pub const MCP_RES_MANIFEST: &str = "nitpick://workspace/manifest";
    pub const MCP_RES_DIAGNOSTICS: &str = "nitpick://workspace/diagnostics";
    pub const MCP_RES_FAILSAFE_LEDGER: &str = "nitpick://workspace/failsafe-ledger";
    pub const MCP_RES_OBLIGATIONS: &str = "nitpick://workspace/obligations";
    pub const MCP_RES_ACTIVE_CHAT: &str = "nitpick://chat/active-thread";
    pub const MCP_RES_DOC_SPEC_TEMPLATE: &str = "nitpick://docs/spec/{doc_slug}";

    pub const ALL_MCP_RESOURCES: [&str; 6] = [
        MCP_RES_MANIFEST,
        MCP_RES_DIAGNOSTICS,
        MCP_RES_FAILSAFE_LEDGER,
        MCP_RES_OBLIGATIONS,
        MCP_RES_ACTIVE_CHAT,
        MCP_RES_DOC_SPEC_TEMPLATE,
    ];

    // 5 MCP Prompts
    pub const MCP_PROMPT_DISCHARGE_Z3: &str = "nitpick/discharge-z3-obligation";
    pub const MCP_PROMPT_AUDIT_O0_O2: &str = "nitpick/audit-o0-o2-divergence";
    pub const MCP_PROMPT_RESOLVE_FAILSAFE: &str = "nitpick/resolve-failsafe-and-defers";
    pub const MCP_PROMPT_IDIOMATIC_PORT: &str = "nitpick/idiomatic-port-review";
    pub const MCP_PROMPT_CROSS_FAMILY_HANDOFF: &str = "nitpick/cross-family-handoff";

    pub const ALL_MCP_PROMPTS: [&str; 5] = [
        MCP_PROMPT_DISCHARGE_Z3,
        MCP_PROMPT_AUDIT_O0_O2,
        MCP_PROMPT_RESOLVE_FAILSAFE,
        MCP_PROMPT_IDIOMATIC_PORT,
        MCP_PROMPT_CROSS_FAMILY_HANDOFF,
    ];
}

pub mod error {
    //! Canonical error model shared across all 16 ports.

    use serde::{Deserialize, Serialize};
    use thiserror::Error;

    pub type ProtoResult<T> = Result<T, NitpickProtoError>;

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
    #[serde(tag = "error_code", content = "detail")]
    pub enum NitpickProtoError {
        #[error("E_FMT_TOKEN_DRIFT: non-trivia token mismatch at index {token_index} ({detail})")]
        FormatTokenDrift { token_index: usize, detail: String },

        #[error("E_FMT_NON_IDEMPOTENT: second pass diverged from first pass")]
        FormatNonIdempotent,

        #[error("E_MCP_NON_LOOPBACK_FORBIDDEN: attempted bind to non-loopback address {addr}")]
        McpNonLoopbackForbidden { addr: String },

        #[error("E_MCP_ORIGIN_REJECTED: rejected untrusted Origin header {origin}")]
        McpOriginRejected { origin: String },

        #[error("E_MCP_UNAUTHORIZED: missing or invalid bearer token")]
        McpUnauthorized,

        #[error("E_MCP_HEADER_BODY_MISMATCH (-32020): {detail}")]
        McpHeaderBodyMismatch { detail: String },

        #[error("E_MCP_UNSUPPORTED_VERSION (-32022): {version}")]
        McpUnsupportedVersion { version: String },

        #[error("E_PATH_UNSAFE: rejected non-relative or parent-traversing path {path}")]
        UnsafePath { path: String },

        #[error("E_DIFF_BASE_SHA_MISMATCH: {rel_path} expected {expected}, found {actual}")]
        DiffBaseShaMismatch {
            rel_path: String,
            expected: String,
            actual: String,
        },

        #[error("NITPICK-PKG-STUB-001: remote package source '{pkg_source}' is stubbed; vendor locally or use path dependency")]
        PkgRemoteStubbed {
            #[serde(rename = "source")]
            pkg_source: String,
        },

        #[error("E_SPEND_CIRCUIT_BREAKER: outbound session budget cap exceeded ({detail})")]
        SpendCircuitBreakerTripped { detail: String },

        #[error("E_ORACLE_EXEC: compiler or verifier invocation failed: {detail}")]
        OracleExecFailed { detail: String },

        #[error("E_CHAT_REQUEST: {detail}")]
        InvalidChatRequest { detail: String },

        #[error("E_IO_OR_STORE: {detail}")]
        StorageOrIo { detail: String },
    }
}

pub mod domain {
    //! Pure wire & domain DTOs shared across `nitpickd`, `npkfmt`, `npkdb`, and UI bridges.

    use serde::{Deserialize, Serialize};
    use std::collections::BTreeMap;

    /// Exact 1-to-1 mirror of all 22 obligation kinds in `nitpick/src/backend/smt/smt_kinds.npk`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    pub enum SmtObligationKind {
        #[serde(rename = "div-zero")]
        DivZero,
        #[serde(rename = "div-min")]
        DivMin,
        #[serde(rename = "overflow")]
        Overflow,
        #[serde(rename = "bounds")]
        Bounds,
        #[serde(rename = "cast-range")]
        CastRange,
        #[serde(rename = "exhaustive")]
        Exhaustive,
        #[serde(rename = "requires")]
        Requires,
        #[serde(rename = "ensures")]
        Ensures,
        #[serde(rename = "invariant")]
        Invariant,
        #[serde(rename = "limit")]
        Limit,
        #[serde(rename = "limit-subsume")]
        LimitSubsume,
        #[serde(rename = "terminate")]
        Terminate,
        #[serde(rename = "stack-depth")]
        StackDepth,
        #[serde(rename = "err-exit")]
        ErrExit,
        #[serde(rename = "failsafe-post")]
        FailsafePost,
        #[serde(rename = "prove")]
        Prove,
        #[serde(rename = "assert-static")]
        AssertStatic,
        #[serde(rename = "loop-step")]
        LoopStep,
        #[serde(rename = "shift-range")]
        ShiftRange,
        #[serde(rename = "disjoint")]
        Disjoint,
        #[serde(rename = "floor-spec")]
        FloorSpec,
        #[serde(rename = "floor-model")]
        FloorModel,
    }

    impl SmtObligationKind {
        pub const ALL: [Self; 22] = [
            Self::DivZero,
            Self::DivMin,
            Self::Overflow,
            Self::Bounds,
            Self::CastRange,
            Self::Exhaustive,
            Self::Requires,
            Self::Ensures,
            Self::Invariant,
            Self::Limit,
            Self::LimitSubsume,
            Self::Terminate,
            Self::StackDepth,
            Self::ErrExit,
            Self::FailsafePost,
            Self::Prove,
            Self::AssertStatic,
            Self::LoopStep,
            Self::ShiftRange,
            Self::Disjoint,
            Self::FloorSpec,
            Self::FloorModel,
        ];
    }

    /// All 22 system errors tracked by `nitpick/src/frontend/analysis/reach.npk` & `alias.npk`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    pub enum SystemFailsafeError {
        // 6 unconditional floor system errors required in every Nitpick program
        Unreachable,
        HeapOom,
        HeapBadRequest,
        WildLeak,
        StackExhausted,
        MachineFault,
        // 16 conditional system & runtime trap errors
        IntOverflow,
        DivByZero,
        DivOverflow,
        OutOfBounds,
        TbbErr,
        BadStep,
        StaleHandle,
        DeadlineExceeded,
        LimitViolated,
        ShiftRange,
        CastRange,
        RequiresViolated,
        EnsuresViolated,
        InvariantViolated,
        DecreasesViolated,
        BorrowOverlap,
    }

    impl SystemFailsafeError {
        pub const ALL: [Self; 22] = [
            Self::Unreachable,
            Self::HeapOom,
            Self::HeapBadRequest,
            Self::WildLeak,
            Self::StackExhausted,
            Self::MachineFault,
            Self::IntOverflow,
            Self::DivByZero,
            Self::DivOverflow,
            Self::OutOfBounds,
            Self::TbbErr,
            Self::BadStep,
            Self::StaleHandle,
            Self::DeadlineExceeded,
            Self::LimitViolated,
            Self::ShiftRange,
            Self::CastRange,
            Self::RequiresViolated,
            Self::EnsuresViolated,
            Self::InvariantViolated,
            Self::DecreasesViolated,
            Self::BorrowOverlap,
        ];

        #[must_use]
        pub const fn is_unconditional_floor(self) -> bool {
            matches!(
                self,
                Self::Unreachable
                    | Self::HeapOom
                    | Self::HeapBadRequest
                    | Self::WildLeak
                    | Self::StackExhausted
                    | Self::MachineFault
            )
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ByteSpan {
        pub start_byte: u32,
        pub end_byte: u32,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct LineColRange {
        pub start_line: u32,
        pub start_col: u32,
        pub end_line: u32,
        pub end_col: u32,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct FileSpan {
        pub uri: String,
        pub start_line: u32,
        pub end_line: u32,
    }

    // --- Syntax & Formatter DTOs ---

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SyntaxToken {
        pub kind: String,
        pub text: String,
        pub span: ByteSpan,
        pub is_trivia: bool,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct LosslessCstHandle {
        pub source_sha256: String,
        pub lossless_text: String,
        pub non_trivia_token_count: usize,
        pub parse_errors: Vec<CompilerDiagnostic>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct SemanticTokenRow {
        pub line: u32,
        pub start_col: u32,
        pub length: u32,
        pub token_type: String,
        pub modifiers: Vec<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct TextEditHunk {
        pub range: LineColRange,
        pub new_text: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct CodeFix {
        pub code: String,
        pub title: String,
        pub edits: Vec<TextEditHunk>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    pub struct FormatConfig {
        pub format_on_save: bool,
        pub max_width: u32,
        pub indent_spaces: u32,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct FormattedOutput {
        pub formatted_text: String,
        pub verified_token_count: usize,
        pub changed: bool,
    }

    // --- Manifest, Config & Package Stubs (`nitpick.toml`, `nitpick.lock` v1, `.nitpick/ide.toml`) ---

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub enum IdeProfile {
        #[serde(rename = "learner")]
        Learner,
        #[serde(rename = "standard")]
        Standard,
        #[serde(rename = "formal-strict")]
        FormalStrict,
        #[serde(rename = "compiler-hacker")]
        CompilerHacker,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    pub struct ToolchainConfig {
        pub npkc_path: Option<String>,
        pub npkg_path: Option<String>,
        pub llvm_bin_dir: Option<String>,
        pub z3_path: Option<String>,
        pub nikos_bin_dir: Option<String>,
        pub extra_picky_no_wildx: bool,
        pub shadow_debounce_ms: u32,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum VerifyTrigger {
        OnType,
        OnSave,
        Manual,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    pub struct VerifyConfig {
        pub trigger: VerifyTrigger,
        pub tier1_rlimit: u64,
        pub tier1_timeout_ms: u64,
        pub tier2_rlimit: u64,
        pub tier2_timeout_ms: u64,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum McpTransportMode {
        UdsOnly,
        UdsAndLoopbackHttp,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case", deny_unknown_fields)]
    pub struct McpServerConfig {
        pub enabled: bool,
        pub transport: McpTransportMode,
        pub await_reply_max_sec: u32,
        pub require_diff_approval: bool,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub struct LayeredIdeConfig {
        pub profile: IdeProfile,
        pub toolchain: ToolchainConfig,
        pub verify: VerifyConfig,
        pub formatter: FormatConfig,
        pub mcp_server: McpServerConfig,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub enum DependencySourceReq {
        Path { path: String },
        GitStub { url: String, rev_sha1: String },
        RegistryStub { version: String, registry: String },
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct NitpickManifest {
        pub project_name: String,
        pub version: String,
        pub entry_rel_path: String,
        pub output_rel_path: String,
        pub allows_wild: bool,
        pub allows_wildx: bool,
        pub dependencies: BTreeMap<String, DependencySourceReq>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub struct LockedPackageV1 {
        pub name: String,
        pub version: String,
        pub source: String,
        pub tree_sha256: String,
        pub uses_wild: bool,
        pub uses_wildx: bool,
        pub extern_drivers: Vec<String>,
        pub public_errors: Vec<String>,
        pub conditional_traps_introduced: Vec<SystemFailsafeError>,
        pub lock_levels_used: Vec<u16>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub struct NitpickLockV1 {
        pub lock_version: u32,
        pub root_project: String,
        pub packages: Vec<LockedPackageV1>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct CapabilityBlastRadius {
        pub uses_wild: bool,
        pub uses_wildx: bool,
        pub extern_drivers: Vec<String>,
        pub added_failsafe_public_errors: Vec<String>,
        pub added_conditional_traps: Vec<SystemFailsafeError>,
        pub lock_levels_used: Vec<u16>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct PackageGraph {
        pub root_project: String,
        pub resolved_local_paths: BTreeMap<String, String>,
        pub stub_warnings: Vec<CompilerDiagnostic>,
        pub capability_rollup: CapabilityBlastRadius,
    }

    // --- Compiler Oracle, Failsafe, Borrow, Limit & Z3 Verification DTOs ---

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct CompilerDiagnostic {
        pub code: String,
        pub severity: String,
        pub message: String,
        pub rel_path: String,
        pub range: LineColRange,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct ShadowWorkspaceSnapshot {
        pub workspace_root: String,
        /// Texts by path from the root, or by absolute path outside it.
        pub unsaved_buffers: BTreeMap<String, String>,
        pub extra_picky_no_wildx: bool,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct SmtRowRecord {
        pub file_index: String,
        pub row_k: u32,
        pub kind: SmtObligationKind,
        pub hash64: String,
        /// Has a Z3 check. For other rows, distinguish compiler-only checks
        /// from obligations the compiler could not encode.
        pub encoded: bool,
        #[serde(default)]
        pub unencoded: bool,
        /// Set on a row that has no query of its own because other rows
        /// settle it. `encoded` and `unencoded` are both false then.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub derived: Option<DerivedProof>,
        pub symbol: String,
        /// The file `site_line` counts in: a workspace path, an absolute path
        /// for a file outside the workspace, or empty when the function is
        /// not in any file (the compiler's prelude, derived code).
        #[serde(default)]
        pub rel_path: String,
        pub site_line: u32,
        pub tier: u8,
        pub smt2_path: String,
    }

    impl SmtRowRecord {
        /// The id a proof table shows this row under.
        #[must_use]
        pub fn id(&self) -> String {
            format!("{}_{}", self.file_index, self.row_k)
        }
    }

    /// What settles a `stack-depth` row. The compiler writes one for each
    /// group of functions that call each other. The depth of the recursion is
    /// bounded when the group states a `decreases` measure and every call
    /// inside the group is proven to make it smaller.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct DerivedProof {
        pub measured: bool,
        /// Ids of the `terminate` rows at those calls.
        pub rests_on: Vec<String>,
    }

    /// What Z3 is given for one function. It has one `(check-sat)` for each of
    /// the function's encoded rows, in row order.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct ProofScript {
        pub text: String,
        pub twin: Option<ProofTwin>,
    }

    /// The compiler's second form of some checks, with floating-point values
    /// as intervals of real numbers. Z3 can often settle that form when the
    /// first is over its budget. Only "it holds" carries over.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct ProofTwin {
        pub text: String,
        /// The row number of each check, in order.
        pub rows: Vec<u32>,
    }

    /// The scripts of one compile, by `SmtRowRecord::file_index`.
    pub type ProofScripts = BTreeMap<String, ProofScript>;

    /// What one compile said. The default is a program nothing has compiled:
    /// neither accepted nor refused.
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
    pub struct NpkcAnalysisBundle {
        /// The compiler accepted the program.
        pub clean_exit: bool,
        pub diagnostics: Vec<CompilerDiagnostic>,
        pub reach_arms: Vec<String>,
        pub raw_escape_refs: String,
        pub smt_rows: Vec<SmtRowRecord>,
        pub emitted_ll_path: Option<String>,
        /// What the program is made of: the file that was compiled and those
        /// it imports, by their paths from the workspace. One that lies
        /// outside has its absolute path.
        #[serde(default)]
        pub files: Vec<String>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum FailsafeArmCategory {
        UnconditionalSystem,
        ConditionalSystem,
        UserError,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ArmStatus {
        pub error_id: String,
        pub category: FailsafeArmCategory,
        pub covered_in_pick: bool,
        pub exit_code: Option<u8>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct WitnessHop {
        pub fn_name: String,
        pub uri: String,
        pub line: u32,
        pub expr: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub smt_discharged: Option<bool>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct WitnessChain {
        pub error_id: String,
        pub hops: Vec<WitnessHop>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct DeferHazard {
        pub fn_name: String,
        pub uri: String,
        pub defer_line: u32,
        pub trap_line: u32,
        pub trap_expr: String,
        pub warning: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct FailsafeReachabilityDag {
        pub failsafe_span: FileSpan,
        pub required_arms: Vec<ArmStatus>,
        pub missing_arms: Vec<String>,
        pub dead_arms: Vec<String>,
        pub witness_paths: Vec<WitnessChain>,
        pub defer_hazards: Vec<DeferHazard>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct BorrowClaim {
        pub claim_id: String,
        pub binding: String,
        pub sigil: String,
        pub decl_line: u32,
        pub lexical_end_line: u32,
        pub conflicts_with: Vec<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct BindingLifecycle {
        pub name: String,
        pub type_name: String,
        pub is_owning: bool,
        pub is_fixed: bool,
        pub init_line: Option<u32>,
        pub moved_at_line: Option<u32>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct BorrowSwimlaneModel {
        pub fn_name: String,
        pub claims: Vec<BorrowClaim>,
        pub bindings: Vec<BindingLifecycle>,
        pub escape_violations: Vec<CompilerDiagnostic>,
        pub wild_unpaired_alloc_lines: Vec<u32>,
        pub wildx_violations: Vec<CompilerDiagnostic>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct RuleAnalysis {
        pub rule_name: String,
        pub target_type: String,
        pub clauses: Vec<String>,
        /// Whether a struct field may have the rule: a field starts as zero.
        /// `None` when a clause is not one the analyser reads.
        pub includes_vacant_zero: Option<bool>,
        pub interval_summary: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct LimitWorkspaceReport {
        pub rules: Vec<RuleAnalysis>,
        pub vacant_zero_struct_violations: Vec<CompilerDiagnostic>,
        pub address_taken_violations: Vec<CompilerDiagnostic>,
        pub unbounded_or_missing_decreases: Vec<CompilerDiagnostic>,
        pub recursive_sccs: Vec<Vec<String>>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum ProofState {
        Queued,
        Verifying,
        Discharged,
        Open,
        Budget,
        Checker,
        Unencoded,
        Stale,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ProofObligationRow {
        pub id: String,
        pub symbol: String,
        pub kind: SmtObligationKind,
        pub state: ProofState,
        pub tier: u8,
        pub smt_sha256: String,
        /// The file `line` is in: a workspace path, or an absolute path for a
        /// file outside the workspace. `None` for code that is in no file.
        #[serde(default)]
        pub rel_path: Option<String>,
        pub line: u32,
        pub rlimit_used: Option<u64>,
        pub wall_ms: Option<u64>,
        pub candidate_counterexample: Option<BTreeMap<String, String>>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ElisionSummary {
        pub total: u32,
        pub discharged: u32,
        pub open: u32,
        pub budget: u32,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ProofStatusResponse {
        pub obligations: Vec<ProofObligationRow>,
        pub elision_summary: ElisionSummary,
    }

    /// What changed in a proof table since a revision the client has seen. A
    /// table can have thousands of rows, and most stay as they are between
    /// two looks at it.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ProofProgress {
        /// Ask for what comes after this one next time.
        pub revision: u64,
        pub changed: Vec<ProofObligationRow>,
        pub elision_summary: ElisionSummary,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct NikosSarifReport {
        pub domain: String,
        pub debug_info_present: bool,
        pub findings: Vec<CompilerDiagnostic>,
        pub line_invariants: BTreeMap<u32, Vec<String>>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct OptLegOutcome {
        pub opt_label: String,
        /// Process exit status, or `-signal` when the process died by a
        /// signal (a segfault reports -11), so different crashes never
        /// compare as identical.
        pub exit_code: i32,
        /// The start of the output, up to 256 KiB.
        pub stdout: String,
        /// The size of the whole output.
        pub stdout_bytes: u64,
        /// The start of the error output, up to 256 KiB.
        pub stderr: String,
        /// The size of the whole error output.
        pub stderr_bytes: u64,
        /// The `failsafe` arm the exit status belongs to, spelled as the arm's
        /// pattern (`lesson_01.EBadInput`, or `*` for the catch-all). Read from
        /// source: `None` for a clean exit, or when another `exit` in the
        /// program could have written the same status.
        pub trapped_failsafe_error: Option<String>,
    }

    /// Something two builds of one program did differently.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum BehaviorDifference {
        ExitCode,
        Stdout,
        Stderr,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct DualLegDiffReport {
        pub identical_behavior: bool,
        /// What the runs do not have in common; empty when they behaved
        /// alike. The outputs are compared whole, past what the legs show.
        pub differs_in: Vec<BehaviorDifference>,
        pub leg_o0: OptLegOutcome,
        pub leg_o2: OptLegOutcome,
        pub ir_diff_unified: String,
    }

    // --- Offline Docs & Debugger (`npkdb` / DAP) DTOs ---

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct DocCard {
        pub title: String,
        pub tutorial_rel_path: Option<String>,
        pub spec_rel_path: Option<String>,
        pub decision_ids: Vec<String>,
        pub markdown_excerpt: String,
        pub runnable_example_id: Option<String>,
        /// Which section of the offline reference this card was cut from, for
        /// reading it whole; `None` for a card that is not from the bundle.
        #[serde(default)]
        pub section_id: Option<u32>,
    }

    /// One section of the offline reference, whole: its own text and the
    /// subsections under its heading.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct DocSection {
        pub id: u32,
        pub title: String,
        /// `tutorial` for nitpick-docs, `spec` for the compiler's `meta/specs`.
        pub source_kind: String,
        pub rel_path: String,
        pub markdown: String,
        pub decision_ids: Vec<String>,
        /// The section before this one in the same file, at its level or above.
        pub previous_id: Option<u32>,
        /// The section after this one and its subsections, in the same file.
        pub next_id: Option<u32>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct DapLaunchConfig {
        pub program_path: String,
        pub emitted_ll_path: Option<String>,
        pub args: Vec<String>,
        pub break_on_failsafe_trap: bool,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct StructuredDebugValue {
        pub display_summary: String,
        pub nitpick_type: String,
        pub children: Vec<(String, String)>,
    }

    // --- Workbench IPC, Inverted MCP Chat Bridge & Outbound AI Harness DTOs ---

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct WorkbenchContext {
        pub active_thread_id: Option<String>,
        pub active_file_rel_path: Option<String>,
        pub cursor_line: u32,
        pub cursor_col: u32,
        pub selection_text: Option<String>,
        pub open_tabs: Vec<String>,
        pub active_panes: Vec<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct DiffHunkInput {
        pub rel_path: String,
        pub expected_base_sha256: String,
        pub unified_diff: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct McpChatProposeDiffRequest {
        #[serde(skip_serializing_if = "Option::is_none")]
        pub thread_id: Option<String>,
        pub agent_badge: String,
        pub title: String,
        pub rationale_markdown: String,
        pub hunks: Vec<DiffHunkInput>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum DiffProposalStatus {
        PendingUserApproval,
        Applied,
        Rejected,
        Conflict,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct StreamChunkMeta {
        pub chunk_index: u32,
        #[serde(rename = "final")]
        pub is_final: bool,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum ChatRole {
        User,
        Assistant,
        Auditor,
        System,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct McpChatPostMessageRequest {
        #[serde(skip_serializing_if = "Option::is_none")]
        pub thread_id: Option<String>,
        pub agent_badge: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub role: Option<ChatRole>,
        pub markdown: String,
        pub correlation_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub stream: Option<StreamChunkMeta>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ChatMessageRecord {
        pub seq: u64,
        pub msg_id: String,
        pub thread_id: String,
        pub role: ChatRole,
        pub agent_badge: String,
        pub markdown: String,
        pub diff_proposal_id: Option<String>,
        pub timestamp_utc: String,
        /// Last accepted chunk. The message keeps its id but advances seq as it grows.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub stream: Option<StreamChunkMeta>,
        /// Present on questions only. An empty list allows free text only.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub quick_choices: Option<Vec<String>>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum AwaitReplyStatus {
        Replied,
        InputRequired,
        Timeout,
        Cancelled,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct McpChatAwaitReplyResponse {
        pub status: AwaitReplyStatus,
        pub latest_seq: u64,
        pub reply_markdown: Option<String>,
        pub selected_choice: Option<String>,
        pub request_state: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct OutboundProviderRequest {
        pub profile_id: String,
        pub model_id: String,
        pub prompt_messages: Vec<(String, String)>,
        pub max_tokens: u32,
    }
}

pub mod ports {
    //! All 16 frozen Phase-0 object-safe Port Traits (`01-LSP-MCP-AND-HARNESS-WIRE-PROTOCOLS.md` §2).
    //! Every trait is `Send + Sync + 'static` and `dyn`-compatible via `#[async_trait]`.

    use crate::domain::{
        BorrowSwimlaneModel, CapabilityBlastRadius, ChatMessageRecord, CodeFix, DapLaunchConfig,
        DependencySourceReq, DiffProposalStatus, DocCard, DualLegDiffReport,
        FailsafeReachabilityDag, FormatConfig, FormattedOutput, LayeredIdeConfig,
        LimitWorkspaceReport, LineColRange, LosslessCstHandle, McpChatAwaitReplyResponse,
        McpChatPostMessageRequest, McpChatProposeDiffRequest, NikosSarifReport, NitpickLockV1,
        NitpickManifest, NpkcAnalysisBundle, OutboundProviderRequest, PackageGraph,
        ProofStatusResponse, SemanticTokenRow, ShadowWorkspaceSnapshot, SmtRowRecord,
        StructuredDebugValue, SyntaxToken, TextEditHunk, WorkbenchContext,
    };
    use crate::error::ProtoResult;
    use async_trait::async_trait;
    use std::collections::BTreeMap;

    /// 1. `[WP-06 implements]` Lossless Rowan Red-Green CST & Lexical Token Engine
    pub trait SyntaxEnginePort: Send + Sync + 'static {
        fn parse_cst(&self, source_text: &str) -> LosslessCstHandle;
        fn lex_tokens(&self, source_text: &str) -> Vec<SyntaxToken>;
        fn semantic_tokens(&self, cst: &LosslessCstHandle) -> Vec<SemanticTokenRow>;
        fn syntax_quickfixes(&self, cst: &LosslessCstHandle) -> Vec<CodeFix>;
    }

    /// 2. `[WP-09 implements]` Lossless Wadler-Lindig `npkfmt` Formatter with Token-Equivalence Gate
    pub trait FormatterPort: Send + Sync + 'static {
        fn format_file(
            &self,
            cst: &LosslessCstHandle,
            cfg: &FormatConfig,
        ) -> ProtoResult<FormattedOutput>;

        fn format_range(
            &self,
            cst: &LosslessCstHandle,
            range: LineColRange,
            cfg: &FormatConfig,
        ) -> ProtoResult<Vec<TextEditHunk>>;
    }

    /// 3. `[WP-11 implements]` Comment-Preserving `nitpick.toml` & 4-Layer `.nitpick/ide.toml` Loader
    #[async_trait]
    pub trait WorkspaceManifestPort: Send + Sync + 'static {
        async fn load_manifest(&self, manifest_path: &str) -> ProtoResult<NitpickManifest>;
        async fn load_ide_config(&self, workspace_root: &str) -> ProtoResult<LayeredIdeConfig>;
        async fn save_ide_config_patch(
            &self,
            workspace_root: &str,
            toml_patch: &str,
        ) -> ProtoResult<LayeredIdeConfig>;
    }

    /// 4. `[WP-12 implements]` Forward-Compatible `npkg` Package Resolver & Capability Blast-Radius Analyzer
    #[async_trait]
    pub trait PackageResolverPort: Send + Sync + 'static {
        async fn resolve_workspace(
            &self,
            manifest: &NitpickManifest,
            lock: Option<&NitpickLockV1>,
            offline: bool,
        ) -> ProtoResult<PackageGraph>;

        async fn preview_capability_impact(
            &self,
            dep_req: &DependencySourceReq,
        ) -> ProtoResult<CapabilityBlastRadius>;
    }

    /// 5. `[WP-13 implements]` Private Shadow-Directory `npkc` Authoritative Oracle
    #[async_trait]
    pub trait CompilerOraclePort: Send + Sync + 'static {
        async fn run_npkc_analysis(
            &self,
            snapshot: &ShadowWorkspaceSnapshot,
        ) -> ProtoResult<NpkcAnalysisBundle>;
    }

    /// 6. `[WP-14 implements]` `REACH-001..004` Failsafe Reachability DAG & Defer-Hazard Analyzer
    pub trait FailsafeGraphPort: Send + Sync + 'static {
        fn compute_failsafe_dag(
            &self,
            bundle: &NpkcAnalysisBundle,
            error_filter: Option<&str>,
        ) -> ProtoResult<FailsafeReachabilityDag>;

        fn synthesize_failsafe_arms(
            &self,
            dag: &FailsafeReachabilityDag,
            default_exit_code: u8,
        ) -> ProtoResult<Vec<TextEditHunk>>;
    }

    /// 7. `[WP-20 implements]` Lexical Second-Class Borrow (`$$i`, `$$m`, `@`), Move & `wildx` W^X Analyzer
    pub trait BorrowModelPort: Send + Sync + 'static {
        fn compute_borrow_swimlanes(
            &self,
            bundle: &NpkcAnalysisBundle,
            rel_path: &str,
            fn_name: &str,
        ) -> ProtoResult<BorrowSwimlaneModel>;
    }

    /// 8. `[WP-21 implements]` `Rules<T>` / `limit<rule>` Interval, Vacant-Zero (`TYPE-077`) & `decreases` SCC Analyzer
    #[async_trait]
    pub trait LimitRulePort: Send + Sync + 'static {
        async fn analyze_rules(
            &self,
            cst: &LosslessCstHandle,
            bundle: &NpkcAnalysisBundle,
        ) -> ProtoResult<LimitWorkspaceReport>;

        async fn check_rule_subsumption(
            &self,
            sub_rule: &str,
            super_rule: &str,
        ) -> ProtoResult<Option<String>>;
    }

    /// 9. `[WP-22 implements]` 22-Kind Async Z3 `4.16.0` Verification Pool & Content-Addressed Cache
    #[async_trait]
    pub trait Z3VerifierPort: Send + Sync + 'static {
        async fn enqueue_obligations(
            &self,
            rows: Vec<SmtRowRecord>,
            tier: u8,
        ) -> ProtoResult<String>;
        /// Poll the job ID returned by enqueue_obligations.
        async fn query_status(&self, job_id: &str) -> ProtoResult<ProofStatusResponse>;
        async fn synthesize_repro_test(&self, obligation_id: &str) -> ProtoResult<String>;
    }

    /// 10. `[WP-23 implements]` NIKOS v2.4.0 LLVM-20 Abstract Interpretation & SARIF Runner
    #[async_trait]
    pub trait NikosAnalyzerPort: Send + Sync + 'static {
        async fn run_nikos(
            &self,
            emitted_ll_path: &str,
            domain: &str,
            checkers: &[String],
        ) -> ProtoResult<NikosSarifReport>;
    }

    /// 11. `[WP-24 implements]` Dual `-O0` vs. `opt -O2` Differential Divergence Runner
    #[async_trait]
    pub trait DiffOptRunnerPort: Send + Sync + 'static {
        async fn run_dual_leg(
            &self,
            entry_rel_path: &str,
            args: &[String],
            timeout_ms: u64,
        ) -> ProtoResult<DualLegDiffReport>;
    }

    /// 12. `[WP-18 implements]` Embedded Offline `nitpick-docs` + `meta/specs` FTS5 Indexer
    #[async_trait]
    pub trait DocsIndexPort: Send + Sync + 'static {
        async fn search_docs(&self, query: &str, limit: usize) -> ProtoResult<Vec<DocCard>>;
        async fn doc_for_error_code(&self, error_code: &str) -> ProtoResult<Option<DocCard>>;
        async fn doc_for_token(&self, token_text: &str) -> ProtoResult<Option<DocCard>>;
    }

    /// 13. `[WP-34 implements]` `npkdb` DAP Adapter, Pre-DWARF IR Line Mapper & First-Chance Trap Guard
    #[async_trait]
    pub trait DebugAdapterPort: Send + Sync + 'static {
        async fn launch_dap_session(&self, cfg: &DapLaunchConfig) -> ProtoResult<String>;
        async fn map_ir_to_npk(&self, ll_path: &str) -> ProtoResult<BTreeMap<u32, (String, u32)>>;
        async fn format_npk_value(
            &self,
            raw_bytes_hex: &str,
            nitpick_type: &str,
        ) -> ProtoResult<StructuredDebugValue>;
    }

    /// 14. `[WP-26 implements]` Remote Unix-Socket IDE Workbench Bus (`wb.sock`) & Human-Gated Diff Queue
    #[async_trait]
    pub trait WorkbenchBridgePort: Send + Sync + 'static {
        async fn get_context(&self) -> ProtoResult<WorkbenchContext>;
        async fn open_location(&self, rel_path: &str, line: u32, col: u32) -> ProtoResult<()>;
        async fn get_pane_snapshot(&self, pane_kind: &str) -> ProtoResult<serde_json::Value>;
        async fn propose_diff(&self, req: &McpChatProposeDiffRequest) -> ProtoResult<String>;
        async fn get_diff_status(&self, proposal_id: &str) -> ProtoResult<DiffProposalStatus>;
    }

    /// 15. `[WP-27 implements]` SQLite-WAL Multi-Agent Bidirectional Chat Ledger & MRTR Reply Waiter
    #[async_trait]
    pub trait ChatStorePort: Send + Sync + 'static {
        async fn read_thread(
            &self,
            thread_id: Option<&str>,
            after_seq: u64,
            limit: usize,
        ) -> ProtoResult<Vec<ChatMessageRecord>>;

        async fn post_message(
            &self,
            req: &McpChatPostMessageRequest,
        ) -> ProtoResult<ChatMessageRecord>;

        async fn await_user_reply(
            &self,
            thread_id: Option<&str>,
            prompt_markdown: &str,
            quick_choices: &[String],
            timeout_sec: u32,
        ) -> ProtoResult<McpChatAwaitReplyResponse>;
    }

    /// 16. `[WP-31 implements]` Outbound Local Ollama, ACP v1 & Spend-Capped BYO API Harness
    #[async_trait]
    pub trait OutboundHarnessPort: Send + Sync + 'static {
        async fn complete_turn(&self, req: &OutboundProviderRequest) -> ProtoResult<String>;
        async fn list_local_ollama_models(&self) -> ProtoResult<Vec<String>>;
    }
}

#[cfg(test)]
mod tests {
    use super::constants::*;
    use super::domain::*;
    use super::ports::*;

    #[allow(dead_code)]
    #[allow(clippy::too_many_arguments)]
    fn assert_all_16_ports_are_dyn_object_safe(
        _p01: &dyn SyntaxEnginePort,
        _p02: &dyn FormatterPort,
        _p03: &dyn WorkspaceManifestPort,
        _p04: &dyn PackageResolverPort,
        _p05: &dyn CompilerOraclePort,
        _p06: &dyn FailsafeGraphPort,
        _p07: &dyn BorrowModelPort,
        _p08: &dyn LimitRulePort,
        _p09: &dyn Z3VerifierPort,
        _p10: &dyn NikosAnalyzerPort,
        _p11: &dyn DiffOptRunnerPort,
        _p12: &dyn DocsIndexPort,
        _p13: &dyn DebugAdapterPort,
        _p14: &dyn WorkbenchBridgePort,
        _p15: &dyn ChatStorePort,
        _p16: &dyn OutboundHarnessPort,
    ) {
    }

    #[test]
    fn counts_and_floor_partition_hold() {
        assert_eq!(SmtObligationKind::ALL.len(), 22);
        assert_eq!(SystemFailsafeError::ALL.len(), 22);
        let floor_count = SystemFailsafeError::ALL
            .iter()
            .filter(|e| e.is_unconditional_floor())
            .count();
        assert_eq!(floor_count, 6);
        assert_eq!(ALL_LSP_EXTENSIONS.len(), 12);
        assert_eq!(ALL_MCP_TOOLS.len(), 16);
        assert_eq!(ALL_MCP_RESOURCES.len(), 6);
        assert_eq!(ALL_MCP_PROMPTS.len(), 5);
    }

    #[test]
    fn smt_obligation_serde_hyphenated_wire_names() {
        let json = serde_json::to_string(&SmtObligationKind::LimitSubsume);
        assert!(json.is_ok());
        if let Ok(encoded) = json {
            assert_eq!(encoded, "\"limit-subsume\"");
        }
    }
}
