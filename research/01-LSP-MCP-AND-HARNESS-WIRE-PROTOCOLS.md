Model: Neon
Date: 2026-12-20
Project: Nitpick Toolchain, Unified LSP/MCP Daemon (`nitpickd`), and Turnkey IDE (`nitpick-ide`)
Target Path: `gemini-workspace/gemini-build/ide/01-LSP-MCP-AND-HARNESS-WIRE-PROTOCOLS.md`

# 01 — `nitpickd` Architecture, Port Catalog & Wire Protocols (LSP 3.17, MCP 2026-07-28 & Inverted Harness Bridge)

> **Phase-0 Contract Freeze Rule:**
> Once `WP-03` tags `v0.1.0-contracts`, all trait signatures in `crates/nitpick-proto/`, JSON Schemas in `nitpick-ide-protocols.schema.json`, and wire method names below are **READ-ONLY** across parallel Tracks A–H. Any modification requires a numbered Contract Change Request (`CCR-NNN.md`) and `python3 -Werror -B check_ide_plan.py` pass.

---

## 1. Unified Daemon Internal Architecture (`nitpickd`)

`nitpickd` is a single multi-protocol Rust binary exposing three concurrent non-blocking frontends over **one shared immutable-snapshot incremental database**:

1. **LSP 3.17 + `nitpick/*` Frontend** (`stdio` or Unix socket `$XDG_RUNTIME_DIR/nitpick/lsp-<ws_hash>.sock`).
2. **MCP Server Frontend** (Stateless Streamable HTTP `2026-07-28` on `127.0.0.1:<ephemeral>` + `2025-11-25` backward-compatibility shim + Unix socket `$XDG_RUNTIME_DIR/nitpick/mcp-<ws_hash>.sock` bridged via `nitpick-mcp-stdio`).
3. **IDE Workbench IPC Bus** (`$XDG_RUNTIME_DIR/nitpick/wb-<ws_hash>.sock`, `chmod 0600`) connecting `nitpickd` to the running `nitpick-ide` UI (editor tabs, cursor sync, diff approval cards, and the live Chat Pane SQLite store). Headless mode (`nitpickd --headless`) runs cleanly without a GUI attached, persisting chat/audit threads in `.nitpick/state/workbench.sqlite3` so CLI agents still share workspace memory and diagnostics.

### 1.1 Incremental Query Hierarchy (Rowan Red-Green CST + Salsa Snapshots + `npkc` Authoritative Oracle)

To guarantee **zero semantic drift** between the IDE and the self-hosted `npkc` compiler while maintaining `<15 ms` keystroke responsiveness:

- **Tier 1 — Instant In-Memory Syntax & Structural Queries (`<5 ms` on every keystroke)**:
  - **Rowan Lossless Red-Green CST** (`crates/nitpick-syntax/`): Infallible recursive-descent + Pratt expression parser implementing all 19 Nitpick operator precedence levels (`OP_REFERENCE.md` §0), 170 keywords (`keywords.npk`), base-suffix numeric literals (`hex`/`bin`/`oct`/`tri`/`non`), template strings (`` `&{expr}` ``), and `_?`/`_!`/`_~`/`_^` prefix operators.
  - **Salsa Early-Cutoff Item Tree** (`crates/nitpick-hir/`): Separates module-level item signatures (`func`, `struct`, `enum`, `trait`, `impl`, `error:`, `Rules<T>:`, `extern:`) from function bodies so editing inside a function body **never** invalidates cross-module type/reachability caches.
  - Powers instant syntax diagnostics (`NITPICK-LEX-003` `0x` prefix quick-fix, `NITPICK-PARSE-001` keyword-as-identifier, `NITPICK-PARSE-002` local `Rules<T>`), semantic tokens, folding, breadcrumbs, `npkfmt`, symbol search, and `nitpick/docAtNode`.

- **Tier 2 — Fast Incremental Semantic & Authoritative `npkc` Check (`50–300 ms` debounced / on-save)**:
  - Invokes a warm worker pool running `npkc` check passes (`--reach <tmp_reach>`, `--dump-refs <tmp_refs>`, `--obligations <tmp_smt_dir>`, plus optional `--extra-picky=no-wildx`) inside a private workspace shadow staging directory (so unsaved buffer edits are analyzed without dirtying the user's working tree!).
  - Parses structured compiler diagnostics (`NITPICK-<SUBSYS>-<NNN>`), `reach_listing` arms, `escape_dump` borrow/move graphs, and `rows.txt` (all 22 SMT obligation kinds) into Salsa memoized tables keyed by function body BLAKE3 hash.

- **Tier 3 — Background Asynchronous Verification Pool (`Z3 4.16.0` & `NIKOS 2.4.0`)**:
  - Never holds a Salsa write lock. Pulls normalized `.smt2` queries from Tier 2, checks content-addressed SQLite WAL cache (`.nitpick/cache/verify.sqlite3`) keyed by:
    $$\text{CacheKey} = \text{SHA256}(\text{NormalizedSmtLib2} \parallel \text{Z3Sha256} \parallel \text{Z3Flags} \parallel \text{RlimitCap} \parallel \text{PreludeHash})$$
  - On cache miss, runs two-tier Z3 verification (`Tier 1`: interactive fast `rlimit = 2,000,000`, `5s` watchdog; `Tier 2`: `NNNN.t2.smt2` full `rlimit = 20,000,000`, `30s` watchdog) over a bidirectional Z3 pipe (`(check-sat)` -> `(get-model)` on `sat` or `(get-unsat-core)` on `unsat`), streaming `nitpick/didUpdateProofStatus` notifications to the IDE gutter and Proof Cockpit.

---

## 2. Frozen Port Catalog (`crates/nitpick-proto/src/ports.rs`)

Every work package in `04-MASTER-PARALLEL-EXECUTION-PLAN.md` declares `portsConsumed -> portsProvided` strictly from this catalog (`check_ide_plan.py` enforces 100% referential integrity).

| Port Name | Owner WP | Consumers (WPs) | Operations & Determinism Contract |
|---|---|---|---|
| `SyntaxEnginePort` | `WP-06` | `WP-07`, `WP-08`, `WP-09`, `WP-10`, `WP-11`, `WP-15`, `WP-16`, `WP-18` | `parse_cst(text) -> GreenNode`, `lex_tokens(text) -> Vec<Token>`, `semantic_tokens(cst) -> Vec<SemanticToken>`, `syntax_quickfixes(cst) -> Vec<CodeFix>`. Lossless round-trip (`cst.text() == text`). |
| `FormatterPort` | `WP-09` | `WP-10`, `WP-15`, `WP-16`, `WP-29`, `WP-45` | `format_file(cst, cfg) -> Result<FormattedOutput, FormatSafetyError>`, `format_range(cst, range, cfg) -> Result<Vec<TextEdit>, FormatSafetyError>`. Enforces non-trivia token-stream equivalence before returning output. |
| `WorkspaceManifestPort` | `WP-11` | `WP-12`, `WP-13`, `WP-15`, `WP-19`, `WP-28`, `WP-33`, `WP-46` | `load_manifest(path) -> NitpickManifest`, `load_ide_config(ws_root) -> LayeredIdeConfig`, `save_ide_config_patch(scope, patch)`. PreservesTOML comments via `toml_edit`. |
| `PackageResolverPort` | `WP-12` | `WP-13`, `WP-15`, `WP-29`, `WP-46` | `resolve_workspace(manifest, lock, offline) -> PackageGraph`, `preview_capability_impact(dep_req) -> CapabilityBlastRadius` (`public_errors`, `uses_wild`, `uses_wildx`, `uses_extern`, `lock_levels`). |
| `CompilerOraclePort` | `WP-13` | `WP-14`, `WP-15`, `WP-20`, `WP-21`, `WP-22`, `WP-23`, `WP-29`, `WP-35` | `run_npkc_analysis(shadow_snapshot, flags) -> NpkcAnalysisBundle` (`diagnostics`, `reach_arms`, `escape_refs`, `smt_rows`, `emitted_ll_path`). Uses private shadow overlay; never mutates user files. |
| `FailsafeGraphPort` | `WP-14` | `WP-15`, `WP-28`, `WP-38` | `compute_failsafe_dag(bundle, fn_filter) -> FailsafeReachabilityDag`, `synthesize_failsafe_arms(dag) -> TextEdit`, `find_trap_bypassed_defers(dag) -> Vec<DeferHazard>`. |
| `BorrowModelPort` | `WP-20` | `WP-15`, `WP-28`, `WP-39` | `compute_borrow_swimlanes(bundle, file_id, fn_span) -> BorrowSwimlaneModel` (`$$i`, `$$m`, `@`, `bindings` move/fixed states, `wild` live allocations, `wildx` W^X state machine). |
| `LimitRulePort` | `WP-21` | `WP-15`, `WP-28`, `WP-40` | `analyze_rules(cst, bundle) -> LimitWorkspaceReport` (`NITPICK-TYPE-077` vacant-zero check, `NITPICK-TYPE-063` addr check, interval set, Z3 `limit-subsume` query, `decreases` Tarjan SCC check). |
| `Z3VerifierPort` | `WP-22` | `WP-15`, `WP-21`, `WP-24`, `WP-28`, `WP-41` | `enqueue_obligations(rows, tier) -> JobHandle`, `query_status(uri) -> Vec<ObligationStatus>`, `explain_counterexample(smt_hash) -> CandidateModel`, `elision_summary(ws) -> ElisionReport`. Hybrid `rlimit` + hard wall-clock watchdog. |
| `NikosAnalyzerPort` | `WP-23` | `WP-15`, `WP-24`, `WP-28`, `WP-41` | `run_nikos(ll_path, cfg) -> NikosSarifReport`, `query_invariants(file_id, line) -> Vec<AbstractDomainFact>`. Graceful diagnostic when `!dbg` is absent (maps via Stage 2A IR line table). |
| `DiffOptRunnerPort` | `WP-24` | `WP-15`, `WP-28`, `WP-42` | `run_dual_leg(target, args, timeout) -> DualLegDiffReport` (compares `-O0` vs `opt -O2` compilation, LLVM IR diff, runtime stdout/stderr, exit code, and `failsafe` trap identity). |
| `DocsIndexPort` | `WP-18` | `WP-15`, `WP-28`, `WP-44` | `search_docs(query, filters, limit) -> Vec<DocHit>`, `doc_for_ast_node(node_kind, token) -> DocCard`, `doc_for_error_code(code) -> SpecExcerpt`, `load_runnable_example(id) -> ExampleWorkspace`. |
| `DebugAdapterPort` | `WP-34` | `WP-35`, `WP-36`, `WP-43` | `launch_dap_session(cfg) -> DapChannel`, `map_ir_to_npk(ll_path) -> IrSourceMap`, `format_npk_value(raw_val, npk_type) -> StructuredDebugValue`, `arm_failsafe_trap_break(enabled)`. |
| `WorkbenchBridgePort` | `WP-26` | `WP-27`, `WP-28`, `WP-29`, `WP-30`, `WP-37`, `WP-47`, `WP-48` | **Remote UDS (`wb.sock`)**: `get_context()`, `open_location(uri, range)`, `list_panes()`, `get_pane_state(kind)`, `propose_diff(proposal) -> ProposalId`, `get_diff_status(id)`. |
| `ChatStorePort` | `WP-27` | `WP-28`, `WP-29`, `WP-30`, `WP-31`, `WP-48` | `list_threads()`, `read_thread(id, after, limit)`, `post_message(msg) -> MsgId`, `append_stream_chunk(chunk)`, `create_reply_waiter(req) -> WaitResult` (SQLite WAL backed + live UI event broadcast). |
| `OutboundHarnessPort` | `WP-31` | `WP-32`, `WP-48` | `send_chat_turn(provider_cfg, messages, tools) -> TokenStream`, `list_ollama_models()`, `spawn_acp_agent(cmd) -> AcpSession`. Enforces per-session USD/token spend circuit breaker. |

---

## 3. Custom `nitpick/*` LSP 3.17 Extension Methods

In addition to standard LSP 3.17 (`textDocument/completion`, `hover`, `definition`, `references`, `rename`, `semanticTokens/full` & `range`, `inlayHint`, `codeAction`, `codeLens`, `formatting`, `rangeFormatting`, `documentSymbol`, `workspace/symbol`, `callHierarchy`, `diagnostic`), `nitpickd` serves 12 typed `nitpick/*` methods:

| Method | Direction | Params Schema Summary | Response / Notification Schema Summary |
|---|---|---|---|
| `nitpick/failsafePaths` | C -> S Req | `{ textDocument, rootFn?: "main", errorFilter?: string, maxPaths?: 32 }` | `{ requiredArms: ArmStatus[], missingArms: string[], deadArms: string[], witnessPaths: WitnessChain[], deferHazards: DeferHazard[] }` |
| `nitpick/syncFailsafeArms` | C -> S Req | `{ textDocument, defaultExitCode?: 1 }` | `{ workspaceEdit: WorkspaceEdit, addedArms: string[] }` |
| `nitpick/borrowRanges` | C -> S Req | `{ textDocument, fnRange?: Range }` | `{ claims: BorrowClaim[], bindings: BindingLifecycle[], wildAllocs: WildAllocSpan[], wildxStates: WildxTransition[] }` |
| `nitpick/limitInference` | C -> S Req | `{ textDocument, ruleName?: string }` | `{ rules: RuleAnalysis[], writeSites: LimitWriteSite[], loopBounds: LoopTerminationCheck[], sccCycles: RecursiveScc[] }` |
| `nitpick/evaluateRule` | C -> S Req | `{ textDocument, ruleName: string, sampleLiterals: string[], compareSubsumes?: string }` | `{ sampleResults: [{ literal, passed, failedClauses }], subsumption?: { holds: boolean, counterexample?: string } }` |
| `nitpick/proofStatus` | C -> S Req | `{ textDocument, range?: Range }` | `{ obligations: ProofObligationRow[], elisionSummary: { total: number, discharged: number, open: number, budget: number } }` |
| `nitpick/didUpdateProofStatus` | S -> C Notif | — | `{ uri, documentVersion, updates: ProofObligationRow[] }` |
| `nitpick/verifyAction` | C -> S Req | `{ uri, action: "verify_fn"\|"escalate_tier2"\|"cancel"\|"generate_repro_test", obligationIds?: string[] }` | `{ jobId, generatedTestSnippet?: string }` |
| `nitpick/nikosReport` | C -> S Req | `{ uri?, checkers?: string[], domain?: "interval"\|"octagon" }` | `{ status, findings: NikosFinding[], invariantsAtCursor: AbstractFact[] }` |
| `nitpick/dualOptDiff` | C -> S Req | `{ targetPath, testName?: string, args?: string[] }` | `{ match: boolean, o0: LegResult, o2: LegResult, irDiffUnified: string }` |
| `nitpick/docAtNode` | C -> S Req | `{ textDocument, position }` | `{ title, category, summaryMd, tutorialPath, specPath, decisionIds: string[], runnableExampleId?: string }` |
| `nitpick/packageGraph` | C -> S Req | `{ previewAddDep?: DependencySpec }` | `{ packages: PackageNode[], capabilityRollup: CapabilityBlastRadius }` |

### 3.1 Wire Payload Example — `nitpick/failsafePaths`

```json
{
  "jsonrpc": "2.0",
  "id": 41,
  "result": {
    "failsafeSpan": { "uri": "file:///ws/src/main.npk", "startLine": 84, "endLine": 112 },
    "requiredArms": [
      { "errorId": "Unreachable", "category": "unconditional_system", "coveredInPick": true, "exitCode": 70 },
      { "errorId": "WildLeak", "category": "unconditional_system", "coveredInPick": true, "exitCode": 71 },
      { "errorId": "DivByZero", "category": "conditional_system", "coveredInPick": false, "exitCode": null },
      { "errorId": "LimitViolated", "category": "conditional_system", "coveredInPick": true, "exitCode": 65 },
      { "errorId": "pump.ECavitation", "category": "user_error", "coveredInPick": false, "exitCode": null }
    ],
    "missingArms": ["DivByZero", "pump.ECavitation"],
    "deadArms": ["TbbErr"],
    "witnessPaths": [
      {
        "errorId": "DivByZero",
        "hops": [
          { "fnName": "main", "uri": "file:///ws/src/main.npk", "line": 22, "expr": "relay run_cycle(cfg)" },
          { "fnName": "run_cycle", "uri": "file:///ws/src/pump.npk", "line": 59, "expr": "raw compute_flow(vol, steps)" },
          { "fnName": "compute_flow", "uri": "file:///ws/src/pump.npk", "line": 14, "expr": "vol / steps", "smtDischarged": false }
        ]
      }
    ],
    "deferHazards": [
      {
        "fnName": "run_cycle",
        "uri": "file:///ws/src/pump.npk",
        "deferLine": 52,
        "trapLine": 57,
        "trapExpr": "read_sensor(fd) ?! pump.ECavitation",
        "warning": "defer block at line 52 closes `fd`, but `?!` traps straight to `failsafe` without running `defer`."
      }
    ]
  }
}
```

---

## 4. Inverted AI Harness MCP Server Specification (`MCP 2026-07-28` + `2025-11-25` Compat)

### 4.1 Transport, Discovery & Local Zero-Trust Security

1. **Discovery File (`$XDG_RUNTIME_DIR/nitpick/ide-session.json` + Workspace `.nitpick/mcp-endpoint.json`, `chmod 0600`)**:
   ```json
   {
     "schemaVersion": 1,
     "workspaceRoot": "/home/randy/projects/nitpick-port-cmark",
     "pid": 48291,
     "httpEndpoint": "http://127.0.0.1:43917/mcp",
     "udsPath": "/run/user/1000/nitpick/mcp-9f3a1c2b.sock",
     "bearerTokenFile": "/run/user/1000/nitpick/token-9f3a1c2b.secret",
     "supportedMcpVersions": ["2026-07-28", "2025-11-25"]
   }
   ```
   *Security invariant*: The bearer secret is **never** written inside the Git workspace (`.nitpick/mcp-endpoint.json` points to `bearerTokenFile` in `$XDG_RUNTIME_DIR` with `0600` owner-only DAC permissions) so agents or commits can never leak a token into Git or Google Drive sync.
2. **HTTP Security Gates**:
   - Socket binds strictly to `127.0.0.1` (IPv4 loopback) or Unix domain socket; `0.0.0.0` binding is refused at startup (`E_MCP_NON_LOOPBACK_FORBIDDEN`).
   - Every HTTP request validates `Authorization: Bearer <32-byte-hex>` in constant time and rejects any `Origin` header other than `null`/`http://127.0.0.1:*` with `403 Forbidden` (blocks browser DNS-rebinding / CSWSH attacks).
   - **MCP `2026-07-28` Header Parity**: Validates `MCP-Protocol-Version: 2026-07-28`, `Mcp-Method`, and `Mcp-Name` against the JSON-RPC body, rejecting mismatches with HTTP `400` / JSON-RPC `-32020`, and answers `server/discover` for stateless capability negotiation.
   - **Stdio Proxy (`nitpick-mcp-stdio`)**: Zero-config static binary (`nitpick-mcp-stdio --workspace /path/to/ws`) that reads `ide-session.json` and bridges stdio JSON-RPC directly to `udsPath` for CLI harnesses (`codex`, `agy`, `muse`, `claude`) configured with stdio MCP commands.

### 4.2 Complete MCP Tool, Resource & Prompt Surface (16 Tools, 6 Resources, 5 Prompts)

#### Group A — Bidirectional IDE Chat Pane Control (5 Tools)
| Tool Name | Input Parameters | Return Payload & Behavior |
|---|---|---|
| `ide.chat.list_threads` | `{ includeArchived?: boolean }` | `{ activeThreadId, threads: [{ threadId, title, createdAt, participantBadges: string[], unreadUserReplies: number }] }` |
| `ide.chat.read_thread` | `{ threadId?: string, afterSeq?: number, limit?: 50 }` | `{ threadId, latestSeq, messages: [{ seq, msgId, role: "user"\|"assistant"\|"system"\|"auditor", agentBadge, markdown, attachedRefs, diffProposalId?, timestampUtc }] }` |
| `ide.chat.post_message` | `{ threadId?: string, agentBadge: string, role?: "assistant"\|"auditor", markdown: string, correlationId: string, stream?: { chunkIndex: number, final: boolean }, citations?: SpanRef[] }` | `{ threadId, msgId, seq }`. Renders live in the `nitpick-ide` Chat Pane with clickable source-span pills (e.g. `[Astra · Codex]`, `[Neon · agy]`, `[Muse CLI]`). Idempotent on `(correlationId, chunkIndex)`. |
| `ide.chat.await_user_reply` | `{ threadId?: string, promptMarkdown: string, quickChoices?: string[], timeoutSec?: 50, requestState?: string }` | Posts an highlighted question card in the IDE Chat Pane. Under MCP `2026-07-28` MRTR, supports immediate `resultType: "input_required"` resumption or bounded wait (`<= 50s`, safely below Codex's `60s` timeout), returning `{ status: "replied"\|"timeout"\|"cancelled", replyMarkdown?, selectedChoice?, latestSeq }`. |
| `ide.chat.propose_diff` | `{ threadId?: string, agentBadge: string, title: string, rationaleMarkdown: string, hunks: [{ relPath, expectedBaseSha256, unifiedDiff }] }` | `{ proposalId, status: "pending_user_approval", preflightSyntaxValid: boolean }`. **Never mutates disk directly**: opens a split Diff Review Card in `nitpick-ide` (showing live `REACH-002` / Z3 impact delta!) with **Accept**, **Accept & Verify**, or **Reject with Comment** buttons. |

#### Group B — IDE Workbench & Buffer Inspection/Navigation (5 Tools)
| Tool Name | Input Parameters | Return Payload & Behavior |
|---|---|---|
| `ide.workbench.get_context` | `{ includeSelectionText?: true }` | `{ activeFileRelPath, cursorLine, cursorCol, selectionRange?, selectionText?, openTabs: string[], activePanes: string[], diagnosticCounts: { errors, warnings, openProofs } }` |
| `ide.workbench.read_buffer` | `{ relPath: string, startLine?: number, endLine?: number, preferUnsavedBuffer?: true }` | `{ relPath, isDirty, sha256, totalLines, numberedContent }` (reads live unsaved Monaco/Theia buffer or disk fallback). |
| `ide.workbench.open_location` | `{ relPath: string, line: number, col?: 1, focusPane?: "failsafe"\|"borrows"\|"limits"\|"z3"\|"docs"\|"diff_opt" }` | `{ opened: true }`. Scrolls the user's editor and syncs the requested Nitpick safety pane to that AST location. |
| `ide.workbench.get_diff_status` | `{ proposalId: string }` | `{ proposalId, status: "pending_user_approval"\|"applied"\|"rejected"\|"conflict", userFeedback?: string }` |
| `ide.pane.get_snapshot` | `{ pane: "failsafe"\|"borrows"\|"limits"\|"z3"\|"nikos"\|"diff_opt"\|"locks" }` | Returns the structured JSON model currently displayed in that IDE pane—zero screen-scraping or OCR required. |

#### Group C — Nitpick Semantic, Prover & Build Tools (6 Tools)
| Tool Name | Input Parameters | Return Payload & Behavior |
|---|---|---|
| `nitpick.graph.failsafe` | `{ entryRelPath?: string, errorFilter?: string }` | Structured `FailsafeReachabilityDag` + `missingArms` + `deferHazards` + optional synthesized `pick (e)` patch. |
| `nitpick.graph.borrows` | `{ relPath: string, fnName: string }` | Structured `BorrowSwimlaneModel` (`$$i`, `$$m`, `@`, move states, `wild` live count, `wildx` transitions). |
| `nitpick.limits.evaluate` | `{ relPath: string, ruleName?: string, testValues?: string[] }` | `LimitWorkspaceReport` + vacant-zero `NITPICK-TYPE-077` verdict + `decreases` SCC status + sample evaluation results. |
| `nitpick.verify.z3` | `{ relPath?: string, fnName?: string, tier?: 1\|2 }` | Structured 22-kind Z3 proof verdicts, `rlimit` consumed, candidate counterexamples, unsat-core spans, and `--elide` eligibility. |
| `nitpick.docs.lookup` | `{ query?: string, errorCode?: string, keyword?: string }` | Top ranked excerpts from offline `nitpick-docs` (`01`..`12`) and `nitpick/meta/specs/*` (`D-XXX` decisions). |
| `nitpick.build.run_gated` | `{ action: "check"\|"build"\|"test"\|"verify"\|"nikos"\|"dual_opt_diff"\|"fmt_check", testFilter?: string, extraPickyNoWildx?: boolean }` | Executes fixed `argv` (`npkc`, `npkg`, `nikos`, `npkfmt` — **zero arbitrary shell strings**) inside workspace cgroup/timeout limits and returns structured diagnostics + exit status. |

#### Group D — MCP Resources (6) & MCP Prompts (5)
- **Resources**:
  1. `nitpick://workspace/manifest` — Parsed `nitpick.toml` + `.nitpick/ide.toml` + capability summary.
  2. `nitpick://workspace/diagnostics` — Live compiler, borrow, `REACH-002`, Z3, and NIKOS diagnostics.
  3. `nitpick://workspace/failsafe-ledger` — Complete program error-arm coverage table.
  4. `nitpick://workspace/obligations` — Current `nitpick.obligations` v1 ledger & `--elide` stats.
  5. `nitpick://chat/active-thread` — Live transcript of the currently focused IDE chat thread.
  6. `nitpick://docs/spec/{doc_slug}` — Direct offline markdown read of any `nitpick-docs` or `meta/specs` file.
- **Prompts**:
  1. `nitpick/discharge-z3-obligation` — Packages failing `.smt2` row, candidate counterexample, `requires`/`ensures`/`limit` clauses, and loop `decreases` context.
  2. `nitpick/audit-o0-o2-divergence` — Packages dual-leg `-O0` vs `-O2` LLVM IR diff and `nitpick-fuzz` ownership checklist.
  3. `nitpick/resolve-failsafe-and-defers` — Packages `REACH-002` witness chains and trap-bypassed `defer` hazards.
  4. `nitpick/idiomatic-port-review` — Audits `.npk` code for C-transliteration anti-patterns (`wild` overuse, `=>!` truncation, unguarded `Result` taint, missing `limit<Rules>`).
  5. `nitpick/cross-family-handoff` — Formats a structured multi-agent review brief in the IDE Chat Pane for an opposing model family to audit.

---

## 5. End-to-End Multi-Harness Sequence Example (External `agy` / `codex` <-> `nitpick-ide` Chat Pane)

```text
User (in nitpick-ide)          nitpick-ide + nitpickd                External Harness (`codex` or `agy`)
        |                                |                                           |
        |-- Types in Chat Pane:          |                                           |
        |   "@codex prove pump.share     |                                           |
        |    never traps DivByZero"      |                                           |
        |------------------------------->| Appends msg seq=12 to ChatStore           |
        |                                |<-- `ide.chat.read_thread(afterSeq=11)` ---|
        |                                |--- Returns seq=12 + active file/span ---->|
        |                                |<-- `nitpick.verify.z3(fn="share")` -------|
        |                                |--- Returns `div-zero: open`, model:       |
        |                                |    `parts = 0i32` ----------------------->|
        |                                |<-- `nitpick.limits.evaluate("r_pos")` ----|
        |                                |--- Confirms `Rules<int32>:r_pos = {$>0}`->|
        |                                |<-- `ide.chat.post_message(badge="Astra",  |
        |                                |     markdown="Adding limit<r_pos>...")` --|
        |<-- Streams Astra reply live ---|                                           |
        |                                |<-- `ide.chat.propose_diff(hunks=[...])` --|
        |<-- Shows Split Diff Card +     |                                           |
        |    Live Preview: `div-zero`    |                                           |
        |    flips `open` -> `discharged`|                                           |
        |-- Clicks [Accept & Verify] --->| Applies hunk + re-runs Z3 (`discharged`)  |
        |                                |<-- `ide.workbench.get_diff_status` -------|
        |                                |--- `{ status: "applied" }` -------------->|
```
