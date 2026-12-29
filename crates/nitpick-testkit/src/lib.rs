#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use nitpick_proto::domain::{
    ArmStatus, AwaitReplyStatus, BindingLifecycle, BorrowClaim, BorrowSwimlaneModel, ByteSpan,
    CapabilityBlastRadius, ChatMessageRecord, ChatRole, CodeFix, CompilerDiagnostic,
    DapLaunchConfig, DeferHazard, DependencySourceReq, DiffProposalStatus, DocCard,
    DualLegDiffReport, ElisionSummary, FailsafeArmCategory, FailsafeReachabilityDag, FileSpan,
    FormatConfig, FormattedOutput, IdeProfile, LayeredIdeConfig, LimitWorkspaceReport,
    LineColRange, LosslessCstHandle, McpChatAwaitReplyResponse, McpChatPostMessageRequest,
    McpChatProposeDiffRequest, McpServerConfig, McpTransportMode, NikosSarifReport, NitpickLockV1,
    NitpickManifest, NpkcAnalysisBundle, OptLegOutcome, OutboundProviderRequest, PackageGraph,
    ProofObligationRow, ProofState, ProofStatusResponse, RuleAnalysis, SemanticTokenRow,
    ShadowWorkspaceSnapshot, SmtObligationKind, SmtRowRecord, StructuredDebugValue, SyntaxToken,
    SystemFailsafeError, TextEditHunk, ToolchainConfig, VerifyConfig, VerifyTrigger, WitnessChain,
    WitnessHop, WorkbenchContext,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::{
    BorrowModelPort, ChatStorePort, CompilerOraclePort, DebugAdapterPort, DiffOptRunnerPort,
    DocsIndexPort, FailsafeGraphPort, FormatterPort, LimitRulePort, NikosAnalyzerPort,
    OutboundHarnessPort, PackageResolverPort, SyntaxEnginePort, WorkbenchBridgePort,
    WorkspaceManifestPort, Z3VerifierPort,
};

pub const PUMP_SHA256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoldenFixture {
    pub name: String,
    pub path: PathBuf,
    pub content: String,
}

/// Measures the time this thread works. On a busy machine most of the time
/// that passes is spent waiting for a processor, so a limit on how long
/// something takes has to be on this time. Where the system does not count
/// it, it is the time that passes.
#[derive(Debug, Clone, Copy)]
pub struct WorkClock {
    started: Instant,
    worked: Option<Duration>,
}

impl WorkClock {
    pub fn start() -> Self {
        Self {
            started: Instant::now(),
            worked: Self::worked(),
        }
    }

    pub fn elapsed(&self) -> Duration {
        match (self.worked, Self::worked()) {
            (Some(before), Some(now)) => now.saturating_sub(before),
            _ => self.started.elapsed(),
        }
    }

    /// What Linux counts for this thread, exact to a few milliseconds.
    fn worked() -> Option<Duration> {
        let counted = fs::read_to_string("/proc/thread-self/schedstat").ok()?;
        let nanos = counted.split(' ').next()?.parse().ok()?;
        Some(Duration::from_nanos(nanos))
    }
}

/// Says in the test log that the calling test did not run because `missing`
/// is not on this machine. Call it right before the early return: a test that
/// returns without it counts as passed and nobody learns that it checked
/// nothing. With `NITPICK_REQUIRE_TOOLS=1` the test fails instead.
#[track_caller]
pub fn skipped(missing: &str) {
    use std::io::Write;
    let line = skip_line(missing, std::panic::Location::caller());
    let required = tools_required(std::env::var_os("NITPICK_REQUIRE_TOOLS").as_deref());
    assert!(!required, "NITPICK_REQUIRE_TOOLS is set: {line}");
    // Written to the stream itself, in one piece: the test runner hides what
    // `eprintln!` prints in a test that passes.
    let _ = std::io::stderr().write_all(format!("{line}\n").as_bytes());
}

fn skip_line(missing: &str, at: &std::panic::Location<'_>) -> String {
    let thread = std::thread::current();
    let test = thread.name().unwrap_or("a test");
    format!(
        "SKIPPED {test} at {}:{}: no {missing}",
        at.file(),
        at.line()
    )
}

fn tools_required(setting: Option<&std::ffi::OsStr>) -> bool {
    setting.is_some_and(|value| !value.is_empty() && value != "0")
}

/// Writes an executable script that this process never holds open for
/// writing. Tests run on threads of one process: a child that another test
/// forks while a script is being written inherits that open file until it
/// execs, and running the script in that moment fails with "text file busy".
/// So the text goes to a draft, and `cp` makes the script from it as a file
/// of its own.
#[cfg(unix)]
pub fn write_script(path: &Path, text: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let draft = path.with_extension("draft");
    std::fs::write(&draft, text)?;
    let _ = std::fs::remove_file(path);
    let copied = std::process::Command::new("cp")
        .arg(&draft)
        .arg(path)
        .status()?;
    if !copied.success() {
        return Err(std::io::Error::other("cp could not write the script"));
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("npk")
}

pub fn load_golden_fixtures() -> ProtoResult<Vec<GoldenFixture>> {
    let dir = fixtures_dir();
    let entries = fs::read_dir(&dir).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to read fixtures dir {}: {e}", dir.display()),
    })?;

    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to read fixture dir entry: {e}"),
        })?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("npk") {
            paths.push(path);
        }
    }
    paths.sort();

    let mut fixtures = Vec::with_capacity(paths.len());
    for path in paths {
        let content = fs::read_to_string(&path).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to read fixture {}: {e}", path.display()),
        })?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown.npk")
            .to_owned();
        fixtures.push(GoldenFixture {
            name,
            path,
            content,
        });
    }
    Ok(fixtures)
}

fn default_line_col(line: u32, start_col: u32, end_col: u32) -> LineColRange {
    LineColRange {
        start_line: line,
        start_col,
        end_line: line,
        end_col,
    }
}

pub fn default_ide_config() -> LayeredIdeConfig {
    LayeredIdeConfig {
        profile: IdeProfile::Standard,
        toolchain: ToolchainConfig {
            npkc_path: Some("/opt/nitpick/bin/npkc".to_owned()),
            npkg_path: Some("/opt/nitpick/bin/builder".to_owned()),
            llvm_bin_dir: Some("/usr/bin".to_owned()),
            z3_path: Some("/usr/bin/z3".to_owned()),
            nikos_bin_dir: Some("/usr/local/bin".to_owned()),
            extra_picky_no_wildx: false,
            shadow_debounce_ms: 350,
        },
        verify: VerifyConfig {
            trigger: VerifyTrigger::OnSave,
            tier1_rlimit: 2_000_000,
            tier1_timeout_ms: 5_000,
            tier2_rlimit: 20_000_000,
            tier2_timeout_ms: 30_000,
        },
        formatter: FormatConfig {
            format_on_save: true,
            max_width: 100,
            indent_spaces: 4,
        },
        mcp_server: McpServerConfig {
            enabled: true,
            transport: McpTransportMode::UdsAndLoopbackHttp,
            await_reply_max_sec: 50,
            require_diff_approval: true,
        },
    }
}

pub fn default_manifest() -> NitpickManifest {
    let mut dependencies = BTreeMap::new();
    dependencies.insert(
        "nitpick-parse".to_owned(),
        DependencySourceReq::Path {
            path: "../nitpick-parse".to_owned(),
        },
    );
    NitpickManifest {
        project_name: "pump_ctrl".to_owned(),
        version: "0.1.0".to_owned(),
        entry_rel_path: "src/pump_ctrl.npk".to_owned(),
        output_rel_path: "build/pump_ctrl".to_owned(),
        allows_wild: false,
        allows_wildx: false,
        dependencies,
    }
}

// 1. MockSyntaxEngine
#[derive(Debug, Default)]
pub struct MockSyntaxEngine;

impl SyntaxEnginePort for MockSyntaxEngine {
    fn parse_cst(&self, source_text: &str) -> LosslessCstHandle {
        let tokens = self.lex_tokens(source_text);
        let non_trivia_token_count = tokens.iter().filter(|t| !t.is_trivia).count();
        let mut parse_errors = Vec::new();
        if source_text.contains("0x") {
            parse_errors.push(CompilerDiagnostic {
                code: "NITPICK-LEX-003".to_owned(),
                severity: "error".to_owned(),
                message: "C-style hex prefix forbidden; use `<digits>hexu8` suffix".to_owned(),
                rel_path: "src/pump_ctrl.npk".to_owned(),
                range: default_line_col(1, 1, 5),
            });
        }
        LosslessCstHandle {
            source_sha256: PUMP_SHA256.to_owned(),
            lossless_text: source_text.to_owned(),
            non_trivia_token_count,
            parse_errors,
        }
    }

    fn lex_tokens(&self, source_text: &str) -> Vec<SyntaxToken> {
        let mut out = Vec::new();
        let mut offset: u32 = 0;
        for chunk in source_text.split_inclusive(|c: char| c.is_whitespace()) {
            let trimmed = chunk.trim_end();
            let ws_len = chunk.len().saturating_sub(trimmed.len());
            if !trimmed.is_empty() {
                let len = u32::try_from(trimmed.len()).unwrap_or(0);
                out.push(SyntaxToken {
                    kind: "IDENT_OR_KW".to_owned(),
                    text: trimmed.to_owned(),
                    span: ByteSpan {
                        start_byte: offset,
                        end_byte: offset.saturating_add(len),
                    },
                    is_trivia: false,
                });
                offset = offset.saturating_add(len);
            }
            if ws_len > 0 {
                let len = u32::try_from(ws_len).unwrap_or(0);
                out.push(SyntaxToken {
                    kind: "WHITESPACE".to_owned(),
                    text: chunk[trimmed.len()..].to_owned(),
                    span: ByteSpan {
                        start_byte: offset,
                        end_byte: offset.saturating_add(len),
                    },
                    is_trivia: true,
                });
                offset = offset.saturating_add(len);
            }
        }
        out
    }

    fn semantic_tokens(&self, cst: &LosslessCstHandle) -> Vec<SemanticTokenRow> {
        if cst.lossless_text.is_empty() {
            return Vec::new();
        }
        vec![SemanticTokenRow {
            line: 0,
            start_col: 0,
            length: 4,
            token_type: "keyword".to_owned(),
            modifiers: vec!["neverFails".to_owned()],
        }]
    }

    fn syntax_quickfixes(&self, cst: &LosslessCstHandle) -> Vec<CodeFix> {
        if !cst.lossless_text.contains("0xFF") {
            return Vec::new();
        }
        vec![CodeFix {
            code: "NITPICK-LEX-003".to_owned(),
            title: "Convert `0xFF` to `0FFhex`".to_owned(),
            edits: vec![TextEditHunk {
                range: default_line_col(1, 1, 5),
                new_text: "0FFhex".to_owned(),
            }],
        }]
    }
}

// 2. MockFormatter (supports fault injection for AT-08)
#[derive(Debug, Default)]
pub struct MockFormatter {
    inject_token_drift: AtomicBool,
}

impl MockFormatter {
    pub fn new() -> Self {
        Self {
            inject_token_drift: AtomicBool::new(false),
        }
    }

    pub fn with_token_drift() -> Self {
        Self {
            inject_token_drift: AtomicBool::new(true),
        }
    }
}

impl FormatterPort for MockFormatter {
    fn format_file(
        &self,
        cst: &LosslessCstHandle,
        _cfg: &FormatConfig,
    ) -> ProtoResult<FormattedOutput> {
        if self.inject_token_drift.load(Ordering::SeqCst) {
            return Err(NitpickProtoError::FormatTokenDrift {
                token_index: 43,
                detail: "simulated precedence-altering parenthesis drop".to_owned(),
            });
        }
        let formatted_text = if cst.lossless_text.ends_with('\n') {
            cst.lossless_text.clone()
        } else {
            format!("{}\n", cst.lossless_text)
        };
        let changed = formatted_text != cst.lossless_text;
        Ok(FormattedOutput {
            formatted_text,
            verified_token_count: cst.non_trivia_token_count,
            changed,
        })
    }

    fn format_range(
        &self,
        cst: &LosslessCstHandle,
        range: LineColRange,
        _cfg: &FormatConfig,
    ) -> ProtoResult<Vec<TextEditHunk>> {
        if self.inject_token_drift.load(Ordering::SeqCst) {
            return Err(NitpickProtoError::FormatTokenDrift {
                token_index: 43,
                detail: "simulated token drift in range format".to_owned(),
            });
        }
        Ok(vec![TextEditHunk {
            range,
            new_text: cst.lossless_text.clone(),
        }])
    }
}

// 3. MockWorkspaceManifest
#[derive(Debug)]
pub struct MockWorkspaceManifest {
    config: Mutex<LayeredIdeConfig>,
    manifest: NitpickManifest,
}

impl Default for MockWorkspaceManifest {
    fn default() -> Self {
        Self {
            config: Mutex::new(default_ide_config()),
            manifest: default_manifest(),
        }
    }
}

#[async_trait]
impl WorkspaceManifestPort for MockWorkspaceManifest {
    async fn load_manifest(&self, _manifest_path: &str) -> ProtoResult<NitpickManifest> {
        Ok(self.manifest.clone())
    }

    async fn load_ide_config(&self, _workspace_root: &str) -> ProtoResult<LayeredIdeConfig> {
        let guard = self
            .config
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "mock config mutex poisoned".to_owned(),
            })?;
        Ok(guard.clone())
    }

    async fn save_ide_config_patch(
        &self,
        _workspace_root: &str,
        toml_patch: &str,
    ) -> ProtoResult<LayeredIdeConfig> {
        let mut guard = self
            .config
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "mock config mutex poisoned".to_owned(),
            })?;
        if toml_patch.contains("formal-strict") {
            guard.profile = IdeProfile::FormalStrict;
        }
        Ok(guard.clone())
    }
}

// 4. MockPackageResolver
#[derive(Debug, Default)]
pub struct MockPackageResolver;

#[async_trait]
impl PackageResolverPort for MockPackageResolver {
    async fn resolve_workspace(
        &self,
        manifest: &NitpickManifest,
        _lock: Option<&NitpickLockV1>,
        _offline: bool,
    ) -> ProtoResult<PackageGraph> {
        let mut resolved_local_paths = BTreeMap::new();
        let mut stub_warnings = Vec::new();
        for (name, req) in &manifest.dependencies {
            match req {
                DependencySourceReq::Path { path } => {
                    resolved_local_paths.insert(name.clone(), path.clone());
                }
                DependencySourceReq::GitStub { url, .. } => {
                    stub_warnings.push(CompilerDiagnostic {
                        code: "NITPICK-PKG-STUB-001".to_owned(),
                        severity: "warning".to_owned(),
                        message: format!("git dependency '{url}' is stubbed"),
                        rel_path: "nitpick.toml".to_owned(),
                        range: default_line_col(1, 1, 1),
                    });
                }
                DependencySourceReq::RegistryStub { registry, .. } => {
                    stub_warnings.push(CompilerDiagnostic {
                        code: "NITPICK-PKG-STUB-001".to_owned(),
                        severity: "warning".to_owned(),
                        message: format!("registry '{registry}' is stubbed"),
                        rel_path: "nitpick.toml".to_owned(),
                        range: default_line_col(1, 1, 1),
                    });
                }
            }
        }
        Ok(PackageGraph {
            root_project: manifest.project_name.clone(),
            resolved_local_paths,
            stub_warnings,
            capability_rollup: CapabilityBlastRadius {
                uses_wild: manifest.allows_wild,
                uses_wildx: manifest.allows_wildx,
                extern_drivers: Vec::new(),
                added_failsafe_public_errors: vec!["pump_ctrl.ECavitation".to_owned()],
                added_conditional_traps: vec![SystemFailsafeError::LimitViolated],
                lock_levels_used: vec![10],
            },
        })
    }

    async fn preview_capability_impact(
        &self,
        dep_req: &DependencySourceReq,
    ) -> ProtoResult<CapabilityBlastRadius> {
        match dep_req {
            DependencySourceReq::GitStub { url, .. } => Err(NitpickProtoError::PkgRemoteStubbed {
                pkg_source: url.clone(),
            }),
            DependencySourceReq::RegistryStub { registry, .. } => {
                Err(NitpickProtoError::PkgRemoteStubbed {
                    pkg_source: registry.clone(),
                })
            }
            DependencySourceReq::Path { .. } => Ok(CapabilityBlastRadius {
                uses_wild: false,
                uses_wildx: false,
                extern_drivers: Vec::new(),
                added_failsafe_public_errors: Vec::new(),
                added_conditional_traps: vec![SystemFailsafeError::HeapOom],
                lock_levels_used: Vec::new(),
            }),
        }
    }
}

// 5. MockCompilerOracle
#[derive(Debug, Default)]
pub struct MockCompilerOracle;

#[async_trait]
impl CompilerOraclePort for MockCompilerOracle {
    async fn run_npkc_analysis(
        &self,
        _snapshot: &ShadowWorkspaceSnapshot,
    ) -> ProtoResult<NpkcAnalysisBundle> {
        Ok(NpkcAnalysisBundle {
            clean_exit: true,
            diagnostics: Vec::new(),
            reach_arms: vec![
                "Unreachable".to_owned(),
                "HeapOom".to_owned(),
                "HeapBadRequest".to_owned(),
                "WildLeak".to_owned(),
                "StackExhausted".to_owned(),
                "MachineFault".to_owned(),
                "DivByZero".to_owned(),
                "LimitViolated".to_owned(),
                "pump_ctrl.ECavitation".to_owned(),
            ],
            raw_escape_refs: "FN 1 main 1:51:1\n  SUM pass=0\n".to_owned(),
            smt_rows: vec![SmtRowRecord {
                file_index: "0001".to_owned(),
                row_k: 1,
                kind: SmtObligationKind::DivZero,
                hash64: PUMP_SHA256.to_owned(),
                encoded: true,
                unencoded: false,
                derived: None,
                symbol: "@compute_step_flow".to_owned(),
                rel_path: "src/pump_ctrl.npk".to_owned(),
                site_line: 29,
                tier: 1,
                smt2_path: "0001.smt2".to_owned(),
            }],
            emitted_ll_path: Some("/tmp/mock_shadow/pump_ctrl.ll".to_owned()),
            files: Vec::new(),
        })
    }
}

// 6. MockFailsafeGraph
#[derive(Debug, Default)]
pub struct MockFailsafeGraph;

impl FailsafeGraphPort for MockFailsafeGraph {
    fn compute_failsafe_dag(
        &self,
        _bundle: &NpkcAnalysisBundle,
        _error_filter: Option<&str>,
    ) -> ProtoResult<FailsafeReachabilityDag> {
        Ok(FailsafeReachabilityDag {
            failsafe_span: FileSpan {
                uri: "file:///ws/src/pump_ctrl.npk".to_owned(),
                start_line: 71,
                end_line: 86,
            },
            required_arms: vec![
                ArmStatus {
                    error_id: "Unreachable".to_owned(),
                    category: FailsafeArmCategory::UnconditionalSystem,
                    covered_in_pick: true,
                    exit_code: Some(70),
                },
                ArmStatus {
                    error_id: "DivByZero".to_owned(),
                    category: FailsafeArmCategory::ConditionalSystem,
                    covered_in_pick: false,
                    exit_code: None,
                },
                ArmStatus {
                    error_id: "pump_ctrl.ECavitation".to_owned(),
                    category: FailsafeArmCategory::UserError,
                    covered_in_pick: true,
                    exit_code: Some(66),
                },
            ],
            missing_arms: vec!["DivByZero".to_owned()],
            dead_arms: Vec::new(),
            witness_paths: vec![WitnessChain {
                error_id: "DivByZero".to_owned(),
                hops: vec![
                    WitnessHop {
                        fn_name: "main".to_owned(),
                        uri: "file:///ws/src/pump_ctrl.npk".to_owned(),
                        line: 66,
                        expr: "_!compute_step_flow($$i pump, 5i32)".to_owned(),
                        smt_discharged: None,
                    },
                    WitnessHop {
                        fn_name: "compute_step_flow".to_owned(),
                        uri: "file:///ws/src/pump_ctrl.npk".to_owned(),
                        line: 29,
                        expr: "st.duty / divisor".to_owned(),
                        smt_discharged: Some(true),
                    },
                ],
            }],
            defer_hazards: vec![DeferHazard {
                fn_name: "main".to_owned(),
                uri: "file:///ws/src/pump_ctrl.npk".to_owned(),
                defer_line: 55,
                trap_line: 60,
                trap_expr: "!!! ECavitation".to_owned(),
                warning: "defer block bypassed when `!!!` traps to failsafe".to_owned(),
            }],
        })
    }

    fn synthesize_failsafe_arms(
        &self,
        dag: &FailsafeReachabilityDag,
        default_exit_code: u8,
    ) -> ProtoResult<Vec<TextEditHunk>> {
        let edits = dag
            .missing_arms
            .iter()
            .map(|arm| TextEditHunk {
                range: default_line_col(dag.failsafe_span.end_line.saturating_sub(2), 9, 9),
                new_text: format!("({arm}) {{ exit({default_exit_code}i32); }},\n"),
            })
            .collect();
        Ok(edits)
    }
}

// 7. MockBorrowModel
#[derive(Debug, Default)]
pub struct MockBorrowModel;

impl BorrowModelPort for MockBorrowModel {
    fn compute_borrow_swimlanes(
        &self,
        _bundle: &NpkcAnalysisBundle,
        _rel_path: &str,
        fn_name: &str,
    ) -> ProtoResult<BorrowSwimlaneModel> {
        Ok(BorrowSwimlaneModel {
            fn_name: fn_name.to_owned(),
            claims: vec![
                BorrowClaim {
                    claim_id: "c1".to_owned(),
                    binding: "pump".to_owned(),
                    sigil: "$$m".to_owned(),
                    decl_line: 65,
                    lexical_end_line: 65,
                    conflicts_with: Vec::new(),
                },
                BorrowClaim {
                    claim_id: "c2".to_owned(),
                    binding: "pump".to_owned(),
                    sigil: "$$i".to_owned(),
                    decl_line: 66,
                    lexical_end_line: 66,
                    conflicts_with: Vec::new(),
                },
            ],
            bindings: vec![
                BindingLifecycle {
                    name: "pump".to_owned(),
                    type_name: "PumpState".to_owned(),
                    is_owning: false,
                    is_fixed: false,
                    init_line: Some(53),
                    moved_at_line: None,
                },
                BindingLifecycle {
                    name: "flow".to_owned(),
                    type_name: "int32".to_owned(),
                    is_owning: false,
                    is_fixed: true,
                    init_line: Some(66),
                    moved_at_line: None,
                },
            ],
            escape_violations: Vec::new(),
            wild_unpaired_alloc_lines: Vec::new(),
            wildx_violations: Vec::new(),
        })
    }
}

// 8. MockLimitRule
#[derive(Debug, Default)]
pub struct MockLimitRule;

#[async_trait]
impl LimitRulePort for MockLimitRule {
    async fn analyze_rules(
        &self,
        _cst: &LosslessCstHandle,
        _bundle: &NpkcAnalysisBundle,
    ) -> ProtoResult<LimitWorkspaceReport> {
        Ok(LimitWorkspaceReport {
            rules: vec![
                RuleAnalysis {
                    rule_name: "r_duty_pct".to_owned(),
                    target_type: "int32".to_owned(),
                    clauses: vec!["$ >= 0i32".to_owned(), "$ <= 100i32".to_owned()],
                    includes_vacant_zero: Some(true),
                    interval_summary: "[0, 100]".to_owned(),
                },
                RuleAnalysis {
                    rule_name: "r_nonzero_div".to_owned(),
                    target_type: "int32".to_owned(),
                    clauses: vec!["$ >= 1i32".to_owned(), "$ <= 1000i32".to_owned()],
                    includes_vacant_zero: Some(false),
                    interval_summary: "[1, 1000]".to_owned(),
                },
            ],
            vacant_zero_struct_violations: Vec::new(),
            address_taken_violations: Vec::new(),
            unbounded_or_missing_decreases: Vec::new(),
            recursive_sccs: Vec::new(),
        })
    }

    async fn check_rule_subsumption(
        &self,
        sub_rule: &str,
        super_rule: &str,
    ) -> ProtoResult<Option<String>> {
        if sub_rule == "r_cruise_pct" && super_rule == "r_duty_pct" {
            Ok(None)
        } else {
            Ok(Some("0i32".to_owned()))
        }
    }
}

// 9. MockZ3Verifier
#[derive(Debug, Default)]
pub struct MockZ3Verifier;

#[async_trait]
impl Z3VerifierPort for MockZ3Verifier {
    async fn enqueue_obligations(&self, _rows: Vec<SmtRowRecord>, tier: u8) -> ProtoResult<String> {
        Ok(format!("mock-z3-job-tier{tier}"))
    }

    async fn query_status(&self, _job_id: &str) -> ProtoResult<ProofStatusResponse> {
        let mut model = BTreeMap::new();
        model.insert("divisor".to_owned(), "0i32".to_owned());
        Ok(ProofStatusResponse {
            obligations: vec![
                ProofObligationRow {
                    id: "o1".to_owned(),
                    symbol: "@compute_step_flow".to_owned(),
                    kind: SmtObligationKind::DivZero,
                    state: ProofState::Discharged,
                    tier: 1,
                    smt_sha256: PUMP_SHA256.to_owned(),
                    rel_path: Some("src/pump_ctrl.npk".to_owned()),
                    line: 29,
                    rlimit_used: Some(1_420),
                    wall_ms: Some(4),
                    candidate_counterexample: None,
                },
                ProofObligationRow {
                    id: "o2".to_owned(),
                    symbol: "@ramp_to_cruise".to_owned(),
                    kind: SmtObligationKind::LimitSubsume,
                    state: ProofState::Discharged,
                    tier: 1,
                    smt_sha256: PUMP_SHA256.to_owned(),
                    rel_path: Some("src/pump_ctrl.npk".to_owned()),
                    line: 37,
                    rlimit_used: Some(980),
                    wall_ms: Some(3),
                    candidate_counterexample: None,
                },
                ProofObligationRow {
                    id: "o3".to_owned(),
                    symbol: "@example_open".to_owned(),
                    kind: SmtObligationKind::Bounds,
                    state: ProofState::Open,
                    tier: 1,
                    smt_sha256: PUMP_SHA256.to_owned(),
                    rel_path: Some("src/pump_ctrl.npk".to_owned()),
                    line: 50,
                    rlimit_used: Some(12_300),
                    wall_ms: Some(18),
                    candidate_counterexample: Some(model),
                },
            ],
            elision_summary: ElisionSummary {
                total: 3,
                discharged: 2,
                open: 1,
                budget: 0,
            },
        })
    }

    async fn synthesize_repro_test(&self, obligation_id: &str) -> ProtoResult<String> {
        Ok(format!(
            "// Generated repro test for {obligation_id}\nfunc:repro_{obligation_id} = int32() never fails {{ pass 0i32; }};\n"
        ))
    }
}

// 10. MockNikosAnalyzer
#[derive(Debug, Default)]
pub struct MockNikosAnalyzer;

#[async_trait]
impl NikosAnalyzerPort for MockNikosAnalyzer {
    async fn run_nikos(
        &self,
        _emitted_ll_path: &str,
        domain: &str,
        _checkers: &[String],
    ) -> ProtoResult<NikosSarifReport> {
        let mut line_invariants = BTreeMap::new();
        line_invariants.insert(29, vec!["divisor in [1, 1000]".to_owned()]);
        Ok(NikosSarifReport {
            domain: domain.to_owned(),
            debug_info_present: false,
            findings: Vec::new(),
            line_invariants,
        })
    }
}

// 11. MockDiffOptRunner
#[derive(Debug, Default)]
pub struct MockDiffOptRunner;

#[async_trait]
impl DiffOptRunnerPort for MockDiffOptRunner {
    async fn run_dual_leg(
        &self,
        _entry_rel_path: &str,
        _args: &[String],
        _timeout_ms: u64,
    ) -> ProtoResult<DualLegDiffReport> {
        Ok(DualLegDiffReport {
            identical_behavior: true,
            differs_in: Vec::new(),
            leg_o0: OptLegOutcome {
                opt_label: "-O0".to_owned(),
                exit_code: 0,
                stdout: "ok\n".to_owned(),
                stdout_bytes: 3,
                stderr: String::new(),
                stderr_bytes: 0,
                trapped_failsafe_error: None,
            },
            leg_o2: OptLegOutcome {
                opt_label: "-O2".to_owned(),
                exit_code: 0,
                stdout: "ok\n".to_owned(),
                stdout_bytes: 3,
                stderr: String::new(),
                stderr_bytes: 0,
                trapped_failsafe_error: None,
            },
            ir_diff_unified: String::new(),
        })
    }
}

// 12. MockDocsIndex
#[derive(Debug, Default)]
pub struct MockDocsIndex;

#[async_trait]
impl DocsIndexPort for MockDocsIndex {
    async fn search_docs(&self, query: &str, limit: usize) -> ProtoResult<Vec<DocCard>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        Ok(vec![DocCard {
            title: format!("Nitpick Reference: {query}"),
            tutorial_rel_path: Some("01_QUICK_START.md".to_owned()),
            spec_rel_path: Some("meta/specs/SAFETY_ARCHITECTURE.md".to_owned()),
            decision_ids: vec!["D-179".to_owned()],
            markdown_excerpt: "Every reachable error must be explicitly named in `failsafe`."
                .to_owned(),
            runnable_example_id: Some("01_hello".to_owned()),
            section_id: None,
        }])
    }

    async fn doc_for_error_code(&self, error_code: &str) -> ProtoResult<Option<DocCard>> {
        Ok(Some(DocCard {
            title: error_code.to_owned(),
            tutorial_rel_path: Some("02_CHEAT_SHEET.md".to_owned()),
            spec_rel_path: Some("meta/specs/CONTROL_REFERENCE.md".to_owned()),
            decision_ids: vec!["D-179".to_owned()],
            markdown_excerpt: format!("Diagnostic documentation for `{error_code}`."),
            runnable_example_id: None,
            section_id: None,
        }))
    }

    async fn doc_for_token(&self, token_text: &str) -> ProtoResult<Option<DocCard>> {
        Ok(Some(DocCard {
            title: format!("Token `{token_text}`"),
            tutorial_rel_path: Some("02_CHEAT_SHEET.md".to_owned()),
            spec_rel_path: Some("meta/specs/LEXICAL_REFERENCE.md".to_owned()),
            decision_ids: vec!["D-004".to_owned()],
            markdown_excerpt: format!("Lexical entry for `{token_text}`."),
            runnable_example_id: None,
            section_id: None,
        }))
    }
}

// 13. MockDebugAdapter
#[derive(Debug, Default)]
pub struct MockDebugAdapter;

#[async_trait]
impl DebugAdapterPort for MockDebugAdapter {
    async fn launch_dap_session(&self, _cfg: &DapLaunchConfig) -> ProtoResult<String> {
        Ok("mock-dap-session-1".to_owned())
    }

    async fn map_ir_to_npk(&self, _ll_path: &str) -> ProtoResult<BTreeMap<u32, (String, u32)>> {
        let mut map = BTreeMap::new();
        map.insert(10, ("src/pump_ctrl.npk".to_owned(), 29));
        Ok(map)
    }

    async fn format_npk_value(
        &self,
        raw_bytes_hex: &str,
        nitpick_type: &str,
    ) -> ProtoResult<StructuredDebugValue> {
        Ok(StructuredDebugValue {
            display_summary: format!("pass({raw_bytes_hex})"),
            nitpick_type: nitpick_type.to_owned(),
            children: vec![("is_error".to_owned(), "false".to_owned())],
        })
    }
}

// 14. MockWorkbenchBridge
#[derive(Debug)]
pub struct MockWorkbenchBridge {
    proposals: Mutex<BTreeMap<String, DiffProposalStatus>>,
    next_id: AtomicU64,
}

impl Default for MockWorkbenchBridge {
    fn default() -> Self {
        Self {
            proposals: Mutex::new(BTreeMap::new()),
            next_id: AtomicU64::new(1),
        }
    }
}

#[async_trait]
impl WorkbenchBridgePort for MockWorkbenchBridge {
    async fn get_context(&self) -> ProtoResult<WorkbenchContext> {
        Ok(WorkbenchContext {
            active_thread_id: Some("default".to_owned()),
            active_file_rel_path: Some("src/pump_ctrl.npk".to_owned()),
            cursor_line: 29,
            cursor_col: 12,
            selection_text: None,
            open_tabs: vec!["src/pump_ctrl.npk".to_owned()],
            active_panes: vec!["failsafe".to_owned(), "z3".to_owned()],
        })
    }

    async fn open_location(&self, _rel_path: &str, _line: u32, _col: u32) -> ProtoResult<()> {
        Ok(())
    }

    async fn get_pane_snapshot(&self, pane_kind: &str) -> ProtoResult<serde_json::Value> {
        Ok(serde_json::json!({ "pane": pane_kind, "status": "ok" }))
    }

    async fn propose_diff(&self, _req: &McpChatProposeDiffRequest) -> ProtoResult<String> {
        let id = format!("prop_{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        let mut guard = self
            .proposals
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "mock proposals mutex poisoned".to_owned(),
            })?;
        guard.insert(id.clone(), DiffProposalStatus::PendingUserApproval);
        Ok(id)
    }

    async fn get_diff_status(&self, proposal_id: &str) -> ProtoResult<DiffProposalStatus> {
        let guard = self
            .proposals
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "mock proposals mutex poisoned".to_owned(),
            })?;
        Ok(guard
            .get(proposal_id)
            .copied()
            .unwrap_or(DiffProposalStatus::Rejected))
    }
}

// 15. MockChatStore
#[derive(Debug)]
pub struct MockChatStore {
    messages: Mutex<Vec<ChatMessageRecord>>,
    next_seq: AtomicU64,
}

impl Default for MockChatStore {
    fn default() -> Self {
        Self {
            messages: Mutex::new(Vec::new()),
            next_seq: AtomicU64::new(1),
        }
    }
}

#[async_trait]
impl ChatStorePort for MockChatStore {
    async fn read_thread(
        &self,
        thread_id: Option<&str>,
        after_seq: u64,
        limit: usize,
    ) -> ProtoResult<Vec<ChatMessageRecord>> {
        let guard = self
            .messages
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "mock chat mutex poisoned".to_owned(),
            })?;
        let tid = thread_id.unwrap_or("default");
        let rows = guard
            .iter()
            .filter(|m| m.thread_id == tid && m.seq > after_seq)
            .take(limit)
            .cloned()
            .collect();
        Ok(rows)
    }

    async fn post_message(
        &self,
        req: &McpChatPostMessageRequest,
    ) -> ProtoResult<ChatMessageRecord> {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let record = ChatMessageRecord {
            seq,
            msg_id: format!("msg_{seq}"),
            thread_id: req
                .thread_id
                .clone()
                .unwrap_or_else(|| "default".to_owned()),
            role: req.role.unwrap_or(ChatRole::Assistant),
            agent_badge: req.agent_badge.clone(),
            markdown: req.markdown.clone(),
            diff_proposal_id: None,
            timestamp_utc: "2026-12-20T22:00:00Z".to_owned(),
            stream: req.stream.clone(),
            quick_choices: None,
        };
        let mut guard = self
            .messages
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "mock chat mutex poisoned".to_owned(),
            })?;
        guard.push(record.clone());
        Ok(record)
    }

    async fn await_user_reply(
        &self,
        _thread_id: Option<&str>,
        _prompt_markdown: &str,
        quick_choices: &[String],
        _timeout_sec: u32,
    ) -> ProtoResult<McpChatAwaitReplyResponse> {
        let latest_seq = self.next_seq.load(Ordering::SeqCst).saturating_sub(1);
        Ok(McpChatAwaitReplyResponse {
            status: AwaitReplyStatus::Replied,
            latest_seq,
            reply_markdown: Some("Proceed".to_owned()),
            selected_choice: quick_choices.first().cloned(),
            request_state: None,
        })
    }
}

// 16. MockOutboundHarness
#[derive(Debug, Default)]
pub struct MockOutboundHarness;

#[async_trait]
impl OutboundHarnessPort for MockOutboundHarness {
    async fn complete_turn(&self, req: &OutboundProviderRequest) -> ProtoResult<String> {
        Ok(format!(
            "[mock {} / {}] processed {} message(s)",
            req.profile_id,
            req.model_id,
            req.prompt_messages.len()
        ))
    }

    async fn list_local_ollama_models(&self) -> ProtoResult<Vec<String>> {
        Ok(vec![
            "qwen3-coder:30b".to_owned(),
            "nemotron-3-nano:30b".to_owned(),
            "qwen3-embedding:8b".to_owned(),
        ])
    }
}

/// Complete bundle of `Arc<dyn <Port>>` scripted doubles for all 16 frozen Phase-0 ports.
#[derive(Clone)]
pub struct MockServiceBundle {
    pub syntax: Arc<dyn SyntaxEnginePort>,
    pub formatter: Arc<dyn FormatterPort>,
    pub manifest: Arc<dyn WorkspaceManifestPort>,
    pub package_resolver: Arc<dyn PackageResolverPort>,
    pub compiler_oracle: Arc<dyn CompilerOraclePort>,
    pub failsafe_graph: Arc<dyn FailsafeGraphPort>,
    pub borrow_model: Arc<dyn BorrowModelPort>,
    pub limit_rule: Arc<dyn LimitRulePort>,
    pub z3_verifier: Arc<dyn Z3VerifierPort>,
    pub nikos_analyzer: Arc<dyn NikosAnalyzerPort>,
    pub diff_opt_runner: Arc<dyn DiffOptRunnerPort>,
    pub docs_index: Arc<dyn DocsIndexPort>,
    pub debug_adapter: Arc<dyn DebugAdapterPort>,
    pub workbench_bridge: Arc<dyn WorkbenchBridgePort>,
    pub chat_store: Arc<dyn ChatStorePort>,
    pub outbound_harness: Arc<dyn OutboundHarnessPort>,
}

impl std::fmt::Debug for MockServiceBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockServiceBundle")
            .field("ports", &16)
            .finish()
    }
}

impl Default for MockServiceBundle {
    fn default() -> Self {
        Self {
            syntax: Arc::new(MockSyntaxEngine),
            formatter: Arc::new(MockFormatter::new()),
            manifest: Arc::new(MockWorkspaceManifest::default()),
            package_resolver: Arc::new(MockPackageResolver),
            compiler_oracle: Arc::new(MockCompilerOracle),
            failsafe_graph: Arc::new(MockFailsafeGraph),
            borrow_model: Arc::new(MockBorrowModel),
            limit_rule: Arc::new(MockLimitRule),
            z3_verifier: Arc::new(MockZ3Verifier),
            nikos_analyzer: Arc::new(MockNikosAnalyzer),
            diff_opt_runner: Arc::new(MockDiffOptRunner),
            docs_index: Arc::new(MockDocsIndex),
            debug_adapter: Arc::new(MockDebugAdapter),
            workbench_bridge: Arc::new(MockWorkbenchBridge::default()),
            chat_store: Arc::new(MockChatStore::default()),
            outbound_harness: Arc::new(MockOutboundHarness),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skipped_test_is_named_with_what_it_lacks() {
        let line = skip_line("npkc", std::panic::Location::caller());
        assert!(line.starts_with("SKIPPED "), "{line}");
        assert!(line.contains("src/lib.rs:"), "{line}");
        assert!(line.ends_with(": no npkc"), "{line}");
        assert!(!tools_required(None));
        assert!(!tools_required(Some("".as_ref())));
        assert!(!tools_required(Some("0".as_ref())));
        assert!(tools_required(Some("1".as_ref())));
    }

    #[test]
    fn the_work_clock_stands_still_while_the_thread_waits() {
        let clock = WorkClock::start();
        let waiting = Instant::now();
        std::thread::sleep(Duration::from_millis(60));
        assert!(waiting.elapsed() >= Duration::from_millis(60));
        if cfg!(target_os = "linux") {
            assert!(clock.elapsed() < Duration::from_millis(30), "{clock:?}");
        }
        // It runs on with the work, however long the machine takes over it.
        while clock.elapsed() < Duration::from_millis(20) {
            std::hint::spin_loop();
        }
    }

    #[test]
    fn loads_all_25_golden_fixtures_under_2s() -> ProtoResult<()> {
        let start = WorkClock::start();
        let fixtures = load_golden_fixtures()?;
        assert_eq!(fixtures.len(), 25);
        for f in &fixtures {
            assert!(!f.content.is_empty(), "empty fixture {}", f.name);
        }
        assert!(start.elapsed().as_secs_f64() < 2.0);
        Ok(())
    }

    #[test]
    fn formatter_fault_injection_returns_token_drift() {
        let syntax = MockSyntaxEngine;
        let cst = syntax.parse_cst("mod:a;");
        let bad_fmt = MockFormatter::with_token_drift();
        let res = bad_fmt.format_file(&cst, &default_ide_config().formatter);
        assert!(matches!(
            res,
            Err(NitpickProtoError::FormatTokenDrift { .. })
        ));
    }

    #[tokio::test]
    async fn all_16_mock_ports_respond_deterministically() -> ProtoResult<()> {
        let bundle = MockServiceBundle::default();
        let cst = bundle.syntax.parse_cst("mod:pump_ctrl;\nint32:x = 0xFF;");
        assert!(!cst.parse_errors.is_empty());
        assert!(!bundle.syntax.semantic_tokens(&cst).is_empty());
        assert!(!bundle.syntax.syntax_quickfixes(&cst).is_empty());

        let cfg = bundle.manifest.load_ide_config(".").await?;
        let fmt_out = bundle.formatter.format_file(&cst, &cfg.formatter)?;
        assert!(fmt_out.changed);

        let manifest = bundle.manifest.load_manifest("nitpick.toml").await?;
        let pkg = bundle
            .package_resolver
            .resolve_workspace(&manifest, None, true)
            .await?;
        assert_eq!(pkg.root_project, "pump_ctrl");
        let git_err = bundle
            .package_resolver
            .preview_capability_impact(&DependencySourceReq::GitStub {
                url: "https://example.invalid/repo.git".to_owned(),
                rev_sha1: "0".repeat(40),
            })
            .await;
        assert!(matches!(
            git_err,
            Err(NitpickProtoError::PkgRemoteStubbed { .. })
        ));

        let oracle = bundle
            .compiler_oracle
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: ".".to_owned(),
                unsaved_buffers: BTreeMap::new(),
                extra_picky_no_wildx: false,
            })
            .await?;
        assert!(oracle.clean_exit);

        let dag = bundle.failsafe_graph.compute_failsafe_dag(&oracle, None)?;
        assert!(!dag.missing_arms.is_empty());
        assert!(!bundle
            .failsafe_graph
            .synthesize_failsafe_arms(&dag, 65)?
            .is_empty());

        let borrows =
            bundle
                .borrow_model
                .compute_borrow_swimlanes(&oracle, "src/pump_ctrl.npk", "main")?;
        assert_eq!(borrows.claims.len(), 2);

        let limits = bundle.limit_rule.analyze_rules(&cst, &oracle).await?;
        assert!(!limits.rules.is_empty());
        assert!(bundle
            .limit_rule
            .check_rule_subsumption("r_cruise_pct", "r_duty_pct")
            .await?
            .is_none());

        let job = bundle
            .z3_verifier
            .enqueue_obligations(oracle.smt_rows.clone(), 1)
            .await?;
        assert!(job.contains("tier1"));
        let status = bundle.z3_verifier.query_status(&job).await?;
        assert_eq!(status.elision_summary.total, 3);
        assert!(!bundle
            .z3_verifier
            .synthesize_repro_test("o3")
            .await?
            .is_empty());

        let nikos = bundle
            .nikos_analyzer
            .run_nikos("/tmp/x.ll", "interval", &[])
            .await?;
        assert_eq!(nikos.domain, "interval");

        let diff_opt = bundle
            .diff_opt_runner
            .run_dual_leg("src/pump_ctrl.npk", &[], 5_000)
            .await?;
        assert!(diff_opt.identical_behavior);

        assert!(!bundle
            .docs_index
            .search_docs("failsafe", 5)
            .await?
            .is_empty());
        assert!(bundle
            .docs_index
            .doc_for_error_code("NITPICK-REACH-002")
            .await?
            .is_some());
        assert!(bundle.docs_index.doc_for_token("$$m").await?.is_some());

        let dap_id = bundle
            .debug_adapter
            .launch_dap_session(&DapLaunchConfig {
                program_path: "build/pump_ctrl".to_owned(),
                emitted_ll_path: None,
                args: Vec::new(),
                break_on_failsafe_trap: true,
            })
            .await?;
        assert!(!dap_id.is_empty());
        assert!(!bundle.debug_adapter.map_ir_to_npk("a.ll").await?.is_empty());
        let dbg_val = bundle
            .debug_adapter
            .format_npk_value("0x2a", "Result<int32>")
            .await?;
        assert!(dbg_val.display_summary.contains("pass"));

        let ctx = bundle.workbench_bridge.get_context().await?;
        assert_eq!(ctx.cursor_line, 29);
        bundle
            .workbench_bridge
            .open_location("src/pump_ctrl.npk", 29, 1)
            .await?;
        assert!(bundle
            .workbench_bridge
            .get_pane_snapshot("failsafe")
            .await?
            .is_object());
        let prop_id = bundle
            .workbench_bridge
            .propose_diff(&McpChatProposeDiffRequest {
                thread_id: Some("default".to_owned()),
                agent_badge: "Test".to_owned(),
                title: "Fix".to_owned(),
                rationale_markdown: "Reason".to_owned(),
                hunks: Vec::new(),
            })
            .await?;
        assert_eq!(
            bundle.workbench_bridge.get_diff_status(&prop_id).await?,
            DiffProposalStatus::PendingUserApproval
        );

        let posted = bundle
            .chat_store
            .post_message(&McpChatPostMessageRequest {
                thread_id: None,
                agent_badge: "Neon".to_owned(),
                role: Some(ChatRole::Assistant),
                markdown: "Hello".to_owned(),
                correlation_id: "c1".to_owned(),
                stream: None,
            })
            .await?;
        assert_eq!(posted.seq, 1);
        assert_eq!(bundle.chat_store.read_thread(None, 0, 10).await?.len(), 1);
        let reply = bundle
            .chat_store
            .await_user_reply(None, "Apply?", &["Yes".to_owned()], 30)
            .await?;
        assert_eq!(reply.status, AwaitReplyStatus::Replied);

        let turn = bundle
            .outbound_harness
            .complete_turn(&OutboundProviderRequest {
                profile_id: "local".to_owned(),
                model_id: "qwen3-coder:30b".to_owned(),
                prompt_messages: vec![("user".to_owned(), "hi".to_owned())],
                max_tokens: 128,
            })
            .await?;
        assert!(turn.contains("qwen3-coder:30b"));
        assert!(!bundle
            .outbound_harness
            .list_local_ollama_models()
            .await?
            .is_empty());
        Ok(())
    }
}
