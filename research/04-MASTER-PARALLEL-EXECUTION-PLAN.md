Model: Neon
Date: 2026-12-20
Project: Nitpick Toolchain, Unified LSP/MCP Daemon (`nitpickd`), and Turnkey IDE (`nitpick-ide`)
Target Path: `gemini-workspace/gemini-build/ide/04-MASTER-PARALLEL-EXECUTION-PLAN.md`

# 04 — Master Staged & Parallel Multi-Worker Execution Plan (56 Work Packages, 8 Zero-Collision Tracks & Model Fleet Routing)

## 1. Fleet Model & Capability Tier Routing Strategy

Tasks are explicitly matched to your active December 2026 model fleet to maximize velocity, take full advantage of abundant `agy` / `codex` / `grok` / `muse` / local `P920 Ollama` capacity, and **preserve scarce Claude quota** strictly for compiler-team DWARF handoffs and blind cross-family audits:

| Tier Code | Workload Profile | Primary Assigned Models / Harnesses | Fallback / Audit Pair | Claude Quota Rule |
|---|---|---|---|---|
| **`TIER-H`** | High-assurance architecture, frozen protocol/trait contracts, security boundaries (`127.0.0.1`/UDS MCP auth, gated runner), CST->SMT soundness, cross-family adversarial audits. | **Gemini 4 (Carbon / Neon High via `agy`)**, **OpenAI Codex (High Reasoning)**, **Grok 4.7 (Deep/Reasoning)** | **Muse (`muse cli` Coordinator)**; **Claude Opus/Fable** *only* on `WP-35` compiler DWARF interface sign-off & `WP-54` blind audit slice | Zero routine coding on Claude; reserved `<5%` total project tokens for independent family sign-off. |
| **`TIER-M`** | Stateful Rust crates & TypeScript/React visualizers: Rowan CST parser, Wadler-Lindig `npkfmt`, Salsa DB, `npkc` shadow runner, Z3/NIKOS worker pools, DAP proxy, Lumino graph panes, Bidirectional Chat UI. | **Gemini 4 (Neon / Sol via `agy`)**, **Grok 4.7**, **OpenAI Codex**, **Muse Woder (`muse cli`)** | Cross-check between `agy` <-> `codex` <-> `grok 4.7` | **0% Claude usage**. |
| **`TIER-S`** | Bounded mechanical packages: 170-keyword grammar tables, FTS5 doc indexer, TOML config forms, themes, keymaps, stdio proxy binary, golden test corpora, packaging scripts. | **Muse (`muse cli`)**, **Grok 4.7 Fast**, **Gemini 4 Flash/Fast (`agy`)**, **Codex Mini**, **Local P920 Ollama (`qwen3-coder:30b`, `nemotron-3-nano:30b`, `qwen3-embedding:8b`)** | Automated `cargo test` + `vitest` + `check_ide_plan.py` deterministic gates | **0% Claude usage**; heavy fixture/embedding generation runs **$0 locally** on dual RTX 3090s. |

---

## 2. Zero-Collision Parallel Governance Rules (8 Concurrent Tracks)

1. **One Writer Per Directory/Path**: After Stage 0 tags `v0.1.0-contracts`, **no two work packages in Parallel Tracks A–H edit the same file or crate**. Root `Cargo.toml`, `package.json`, `crates/nitpick-proto/`, and `schemas/` are frozen in Stage 0 and modified only via Coordinator-approved `CCR-NNN.md`.
2. **Mock-Backed Independent Compilation (Stage A vs. Stage B)**:
   - `WP-03` ships `crates/nitpick-testkit/` and `packages/nitpick-ui-mocks/` containing deterministic scripted doubles for all **16 ports** in `01-LSP-MCP-AND-HARNESS-WIRE-PROTOCOLS.md` §2 plus 25 real `.npk` fixture programs from `nitpick-docs/examples/`.
   - **Stage A (Isolated Worker Gate)**: Every worker validates its work package standalone (`cargo test --locked -p <crate>` or `npm test -w <pkg>`) against `nitpick-proto` + `nitpick-testkit` without waiting on sibling tracks!
   - **Stage B (Integrated Target Gate)**: Collected at Stage milestones (`AT-01`..`AT-32`) against real `npkc`, `llvm-20.1.8`, `z3 4.16.0`, and `nikos 2.4.0` on Linux Mint / Debian 12.
3. **Six-Stage Incremental Delivery Roadmap (Shippable Value at Every Stage)**:
   - **Stage 0 (Week 1 — Foundation & Contract Freeze, `WP-00`..`WP-05`)**: Monorepo skeleton, frozen Rust/TS port traits, JSON Schemas, mock testkit, and 2 empirical host spikes (Theia desktop packaging & `npkc` shadow latency).
   - **Stage 1 (Weeks 2–3 — Core Usable MVP: Highlighting + `npkfmt` + Core LSP + Offline Docs + Basic Turnkey IDE, `WP-06`..`WP-19`)**: Instant daily-driver value! Developers can write, highlight, format, navigate, typecheck, and read offline Nitpick docs out of the box.
   - **Stage 2 (Weeks 4–5 — Safety Panes + Inverted AI Harness & Bidirectional Chat + Pre-DWARF Trap Debugger, `WP-20`..`WP-34`, `WP-38`..`WP-40`, `WP-44`..`WP-48`)**: Unlocks Failsafe `REACH-002` Explorer, Borrow Swimlanes, `limit<Rules>` Studio, full MCP `2026-07-28` Inverted Harness Chat/Diff control from `agy`/`codex`/`muse`/`grok`, and IR/trap-site debugging.
   - **Stage 3 (Weeks 6–7 — Formal Verification Cockpit: 22-Kind Z3 + `--elide` + NIKOS + `-O0/-O2` Fuzz Lens + Full DWARF v5 `npkdb`, `WP-35`..`WP-37`, `WP-41`..`WP-43`)**: Full formal verification & source-level debugging power suite.
   - **Stage 4 (Week 8 — Portable `.vsix` / Neovim / Zed Ecosystem Packs, Learner Onboarding & Deep Customization Polish, `WP-49`..`WP-52`)**: Packages shared UI views into standalone `.vsix` for Antigravity/VSCodium + Neovim Lua plugin + exhaustive TOML/GUI profile presets.
   - **Stage 5 (Week 9 — Full-Stack Composition, 4-Family Adversarial Security/Correctness Audit & Release `v1.0.0`, `WP-53`..`WP-55`)**: End-to-end integration matrix (`AT-01`..`AT-32`), blind cross-family audit (`Gemini` vs `Codex` vs `Grok` vs `Muse`/`Claude`), and Linux `.deb` / AppImage packaging.

---

## 3. Track Directory Ownership Map (Zero Overlap Across Tracks A–H)

| Track | Scope | Exclusively Owned Paths | Parallel Worker Capacity |
|---|---|---|---|
| **Stage 0 (Core)** | Contracts, Schemas, Mocks & Spikes | `Cargo.toml`, `package.json`, `crates/nitpick-proto/`, `crates/nitpick-testkit/`, `packages/nitpick-protocol-ts/`, `packages/nitpick-ui-mocks/`, `schemas/` | 2–3 `TIER-H` architects |
| **Track A** | Syntax, Grammars & `npkfmt` Formatter | `crates/nitpick-syntax/`, `crates/nitpick-fmt/`, `grammars/textmate/`, `grammars/tree-sitter-nitpick/`, `bins/npkfmt/` | 1–2 workers (`TIER-M` + `TIER-S`) |
| **Track B** | `nitpickd` Salsa HIR, LSP, Docs & `npkg` Stubs | `crates/nitpick-hir/`, `crates/nitpick-pkg/`, `crates/nitpick-oracle/`, `crates/nitpick-failsafe/`, `crates/nitpick-docs-index/`, `crates/nitpick-lsp/` | 2 workers (`TIER-H` + `TIER-M`) |
| **Track C** | Safety Analyzers, Z3 Prover, NIKOS & `-O0/-O2` Runner | `crates/nitpick-borrow/`, `crates/nitpick-limits/`, `crates/nitpick-z3/`, `crates/nitpick-nikos/`, `crates/nitpick-diffopt/` | 2 workers (`TIER-H` + `TIER-M`) |
| **Track D** | Inverted MCP Server, Chat Store & Outbound AI Harness | `crates/nitpick-wb-ipc/`, `crates/nitpick-chat-store/`, `crates/nitpick-mcp/`, `crates/nitpick-harness-out/`, `bins/nitpick-mcp-stdio/` | 1–2 workers (`TIER-H` + `TIER-M`) |
| **Track E** | Debugger (`npkdb` DAP, IR Shim, DWARF Spec & LLDB Formatters) | `crates/nitpick-dap/`, `tools/lldb/npk_lldb_formatters.py`, `docs/compiler-handoffs/DWARF-V5-SPEC.md`, `bins/npkdb/` | 1 worker (`TIER-M` + `TIER-H` sign-off) |
| **Track F** | Shared Nitpick Safety & Visualizer React Components | `packages/nitpick-ui-views/{failsafe,borrows,limits,z3,diffopt,locks,docs,settings}/` | 2 workers (`TIER-M` + `TIER-S`) |
| **Track G** | Turnkey `nitpick-ide` (Theia Blueprint, Lumino Docking & Chat UI) | `apps/nitpick-ide/`, `packages/theia-nitpick-{core,panes,chat,debug,themes}/` | 1–2 workers (`TIER-M` + `TIER-S`) |
| **Track H** | Portable Extensions (`.vsix`, Neovim), Packaging & QA Matrix | `packages/nitpick-vscode/`, `editors/neovim-nitpick/`, `packaging/`, `tests/e2e/` | 1–2 workers (`TIER-S` + `TIER-M`) |

---

## 4. Complete 56-Work-Package Catalog (`WP-00` through `WP-55`)

Every row lists: **WP ID**, **Stage & Track**, **Exclusive Owned Path(s)**, **Ports Consumed -> Ports Provided**, **Model Tier & Suggested Harness**, and **Stage A Command + Stage B Acceptance Gates (`AT-*`)**.

### 4.1 Stage 0 — Contract Freeze, Testkit & Empirical Spikes (Week 1)

| WP ID | Track / Stage | Owned Path(s) | Ports (`Consumed -> Provided`) | Tier & Suggested Model | Deliverables & Verification (`Stage A` / `Stage B`) |
|---|---|---|---|---|---|
| `WP-00` | Stage 0 | `Cargo.toml`, `package.json`, `rust-toolchain.toml`, `.cargo/` | `none -> none` | `TIER-S` · Muse (`muse cli`) or Gemini 4 Fast (`agy`) | Rust + Node 24 npm workspaces skeleton, pinned crate/npm versions (`rowan`, `salsa`, `tokio`, `axum`, `rusqlite`, `toml_edit`, `@theia/*`, `react`, `cytoscape`), CI lint scripts. `cargo check --workspace` |
| `WP-01` | Stage 0 | `schemas/`, `packages/nitpick-protocol-ts/` | `none -> none` | `TIER-H` · Gemini 4 Carbon/Neon (`agy`) or Codex High | Freeze Draft 2020-12 JSON Schemas (`nitpick/*` LSP, 16 MCP tools, `nitpick.lock` v1, `.nitpick/ide.toml`) + generated TypeScript types. `python3 -Werror -B check_ide_plan.py` (`AT-01`) |
| `WP-02` | Stage 0 | `crates/nitpick-proto/` | `none -> none` | `TIER-H` · Codex High or Grok 4.7 Reasoning | Transcribe all 16 Rust port traits (`SyntaxEnginePort`..`OutboundHarnessPort`), DTO structs, `NITPICK-*` error enums, and MCP `2026-07-28` wire envelopes (`#[async_trait]`, `Send + Sync`). `cargo test -p nitpick-proto` (`AT-01`) |
| `WP-03` | Stage 0 | `crates/nitpick-testkit/`, `packages/nitpick-ui-mocks/` | `none -> none` | `TIER-M` · Grok 4.7 or Gemini 4 Neon (`agy`) | Scripted `Mock<Port>` doubles for all 16 ports + 25 golden `.npk` fixtures (from `nitpick-docs/examples` + intentional `REACH-002`, `BORROW-013`, `NITPICK-TYPE-077`, `NITPICK-LEX-003` edge cases). Tags `v0.1.0-contracts`. (`AT-02`) |
| `WP-04` | Stage 0 Spike | `docs/decisions/Q1-ide-shell.md` | `none -> none` | `TIER-M` · Muse (`muse cli`) on Linux Mint / Debian 12 | Empirical spike: build minimal Theia Electron AppImage/deb on target Linux Mint X11 + NVIDIA 3090 host; measure cold start (`<1.8s` target), RAM, and Lumino widget FPS vs VSCodium fallback trigger. (`AT-03`) |
| `WP-05` | Stage 0 Spike | `docs/decisions/Q2-npkc-shadow.md` | `none -> none` | `TIER-M` · Gemini 4 (`agy`) or Codex | Empirical spike: benchmark `npkc --reach --dump-refs --obligations` latency on single-module vs `nitpick/src/` self-hosted tree using tmpfs/overlay shadow dir; lock debounce defaults. (`AT-04`) |

### 4.2 Track A — Syntax Engine, Grammars & Idiomatic Formatter (`npkfmt`)

| WP ID | Track / Stage | Owned Path(s) | Ports (`Consumed -> Provided`) | Tier & Suggested Model | Deliverables & Verification (`Stage A` / `Stage B`) |
|---|---|---|---|---|---|
| `WP-06` | Track A · Stage 1 | `crates/nitpick-syntax/` | `none -> SyntaxEnginePort` | `TIER-M` · Codex or Gemini 4 Neon (`agy`) | Zero-copy table lexer (`_?`/`_!`/`_~`/`_^` pre-ident rule, base-suffix numbers `hex`/`bin`/`oct`/`tri`/`non`, `&{...}` templates, 170 `keywords.npk`) + infallible Rowan red-green CST parser across all 19 precedence levels. 100% lossless round-trip property tests. (`AT-05`, `AT-06`) |
| `WP-07` | Track A · Stage 1 | `grammars/textmate/` | `SyntaxEnginePort -> none` | `TIER-S` · Local P920 Ollama (`qwen3-coder:30b`) or Muse | Upgrade `nitpick.tmLanguage.json` + `language-configuration.json` from `nitpick-tools`: all 170 keywords, illegal `0x`/`0b`/`0o` error scope, template `&{}` injection, `$$i`/`$$m`/`?!`/`!!!`/`=>!` scopes + snapshot tests. (`AT-05`) |
| `WP-08` | Track A · Stage 1 | `grammars/tree-sitter-nitpick/` | `SyntaxEnginePort -> none` | `TIER-M` · Grok 4.7 or Codex | `grammar.js`, external `scanner.c` for nested `&{...}` template strings, `highlights.scm`, `folds.scm`, `indents.scm`, `textobjects.scm` (`@function.outer`, `@pick_arm.inner`, `@contract.outer`) for Neovim/Zed/Helix parity. (`AT-05`) |
| `WP-09` | Track A · Stage 1 | `crates/nitpick-fmt/` | `SyntaxEnginePort -> FormatterPort` | `TIER-H` · Gemini 4 Carbon/Neon (`agy`) or Codex High | Rowan CST -> Wadler–Lindig $O(n)$ formatter: `keyword:name = ...;` rules, trailing `;`, contract stacking, comment attachment, `// npkfmt: off`, range expansion, and mandatory **Token-Equivalence & Idempotence Safety Gate**. (`AT-07`, `AT-08`) |
| `WP-10` | Track A · Stage 1 | `bins/npkfmt/` | `SyntaxEnginePort, FormatterPort -> none` | `TIER-S` · Muse (`muse cli`) or Ollama `qwen3-coder:30b` | Standalone `npkfmt` CLI (`--check`, `--diff`, `--range start:end`, `--stdin`, `--config`) exiting `0` clean, `1` diff needed, `2` syntax/safety refusal. (`AT-07`) |

### 4.3 Track B — `nitpickd` Salsa HIR, `npkg` Stubs, `npkc` Oracle, Failsafe DAG, Docs Index & LSP 3.17

| WP ID | Track / Stage | Owned Path(s) | Ports (`Consumed -> Provided`) | Tier & Suggested Model | Deliverables & Verification (`Stage A` / `Stage B`) |
|---|---|---|---|---|---|
| `WP-11` | Track B · Stage 1 | `crates/nitpick-hir/` | `SyntaxEnginePort -> WorkspaceManifestPort` | `TIER-M` · Gemini 4 Neon (`agy`) or Grok 4.7 | Salsa incremental DB + early-cutoff `ItemTree`, comment-preserving `toml_edit` loader/writer for `nitpick.toml` and 4-layer `.nitpick/ide.toml` (`learner`/`standard`/`formal-strict`/`compiler-hacker` presets). (`AT-09`) |
| `WP-12` | Track B · Stage 1 | `crates/nitpick-pkg/` | `WorkspaceManifestPort -> PackageResolverPort` | `TIER-M` · Grok 4.7 or Codex | `PathResolver` (live multi-module workspace graph) + `GitResolverStub` & `RegistryResolverStub` (`NITPICK-PKG-STUB-001`), `nitpick.lock` v1 emitter/verifier, `$NITPICK_HOME/cache/pkgs/` CAS layout, and `CapabilityBlastRadius` (`public_errors`, `wild`, `wildx`, `extern`, `lock_levels`). (`AT-10`) |
| `WP-13` | Track B · Stage 1 | `crates/nitpick-oracle/` | `WorkspaceManifestPort, PackageResolverPort -> CompilerOraclePort` | `TIER-H` · Codex High or Gemini 4 Neon (`agy`) | Private shadow-directory snapshotter (evaluates unsaved editor buffers safely without touching user files!), warm `npkc` worker runner (`--reach`, `--dump-refs`, `--obligations`, `--extra-picky=no-wildx`), structured diagnostic & `rows.txt` parser. (`AT-11`) |
| `WP-14` | Track B · Stage 2 | `crates/nitpick-failsafe/` | `CompilerOraclePort -> FailsafeGraphPort` | `TIER-M` · Gemini 4 Neon (`agy`) or Grok 4.7 | `REACH-001..004` reachability DAG builder: classifies 6 unconditional + 16 conditional + user `error:` arms, finds shortest witness call chains, detects trap-bypassed `defer` hazards, and synthesizes `pick (e)` arm patches. (`AT-12`) |
| `WP-15` | Track B · Stage 1–2 | `crates/nitpick-lsp/` (core + `nitpick/*` handlers) | `SyntaxEnginePort, FormatterPort, WorkspaceManifestPort, PackageResolverPort, CompilerOraclePort, FailsafeGraphPort, BorrowModelPort, LimitRulePort, Z3VerifierPort, NikosAnalyzerPort, DiffOptRunnerPort, DocsIndexPort -> none` | `TIER-H` · Codex High or Gemini 4 Carbon (`agy`) | Full LSP 3.17 server (`completion`, `hover`, `definition`, `references`, `rename`, `semanticTokens`, `inlayHint`, `codeAction`, `formatting`, `diagnostic`) + all 12 custom `nitpick/*` JSON-RPC handlers with request cancellation (`$/cancelRequest`). (`AT-13`, `AT-14`) |
| `WP-16` | Track B · Stage 1 | `crates/nitpick-lsp/src/quickfixes.rs` | `SyntaxEnginePort, FormatterPort -> none` | `TIER-S` · Grok 4.7 Fast or Ollama `qwen3-coder:30b` | Nitpick idiom quick-fix catalog: `0xFF` -> `0FFhexu8` (`NITPICK-LEX-003`), taint-safe `if (r.is_error)` rewrite (`NITPICK-TAINT-001`), `(f() ?! E) + x` precedence parens, bare call -> `drop`/`discard` (`NITPICK-TYPE-039`), ternary/nonary hover converter. (`AT-06`, `AT-13`) |
| `WP-17` | Track B · Stage 1 | `assets/docs-bundle/` | `none -> none` | `TIER-S` · Muse (`muse cli`) + Ollama `qwen3-embedding:8b` | Snapshot & metadata bundler script importing `nitpick-docs` (`01`..`12` + `examples/01..04`) and `nitpick/meta/specs/*` (22 spec manuals), extracting `D-001..D-362` decision anchors and `NITPICK-*-NNN` error code index + optional precomputed offline embeddings. (`AT-15`) |
| `WP-18` | Track B · Stage 1 | `crates/nitpick-docs-index/` | `SyntaxEnginePort -> DocsIndexPort` | `TIER-S` · Grok 4.7 or Muse (`muse cli`) | Embedded SQLite FTS5 BM25 search + symbol/AST/error-code cross-linker (`<10 ms` offline lookup) + isolated scratchpad cloner for bundled runnable examples. (`AT-15`) |
| `WP-19` | Track B · Stage 1 | `bins/nitpickd/` (Stage-1/2 daemon entrypoint) | `WorkspaceManifestPort -> none` | `TIER-M` · Gemini 4 Neon (`agy`) | `nitpickd` binary composition CLI (`--lsp`, `--mcp`, `--headless`, `--doctor` toolchain verifier checking `npkc`, `llvm-20.1.8`, `z3 4.16.0`, `nikos`). (`AT-13`, `AT-19`) |

### 4.4 Track C — Safety Analyzers, Z3 Prover Cockpit, NIKOS & Dual `-O0/-O2` Runner

| WP ID | Track / Stage | Owned Path(s) | Ports (`Consumed -> Provided`) | Tier & Suggested Model | Deliverables & Verification (`Stage A` / `Stage B`) |
|---|---|---|---|---|---|
| `WP-20` | Track C · Stage 2 | `crates/nitpick-borrow/` | `CompilerOraclePort -> BorrowModelPort` | `TIER-M` · Gemini 4 Neon (`agy`) or Codex | Parses `npkc --dump-refs` + CST blocks into lexical `$$i`/`$$m`/`@` swimlanes, 5-rule `escape.npk` violation locators, `BORROW-013` / `BorrowOverlap (-4116)` spans, `bindings.npk` move/fixed timelines, `wild` leak pairing, and `wildx` W^X state transitions. (`AT-16`) |
| `WP-21` | Track C · Stage 2 | `crates/nitpick-limits/` | `CompilerOraclePort, Z3VerifierPort -> LimitRulePort` | `TIER-M` · Grok 4.7 Reasoning or Gemini 4 (`agy`) | `Rules<T>` interval evaluator (up to 4096-bit ints, floats, `frac`, `tbb`, ternary/nonary), `NITPICK-TYPE-077` vacant-zero detector, `NITPICK-TYPE-063` `@field` refactoring generator, Z3 `limit-subsume` query builder, and Tarjan SCC `decreases` loop/recursion analyzer. (`AT-17`) |
| `WP-22` | Track C · Stage 3 | `crates/nitpick-z3/` | `CompilerOraclePort -> Z3VerifierPort` | `TIER-H` · Codex High or Grok 4.7 Reasoning | Content-addressed SQLite WAL SMT cache, 2-tier async Z3 `4.16.0` worker pool (interactive pipe `(check-sat)` -> `(get-model)` / `(get-unsat-core)` with `:named` span side-table, hybrid `rlimit` + hard wall-clock watchdog), brittleness multi-seed prober, `nitpick.obligations` `--elide` heatmap, and one-click `.npk` repro test synthesizer. (`AT-18`) |
| `WP-23` | Track C · Stage 3 | `crates/nitpick-nikos/` | `CompilerOraclePort -> NikosAnalyzerPort` | `TIER-M` · Gemini 4 Neon (`agy`) or Muse Woder | Orchestrates `ikos-pp` -> `ikos-analyzer` -> `ikos-report --format=sarif` across NIKOS v2.4.0's 21 checkers (`interval`/APRON domains), mapping IR locations back via DWARF or Stage-2A IR line table and flagging `llvm.assume`/`with.overflow` caveats cleanly. (`AT-23`) |
| `WP-24` | Track C · Stage 3 | `crates/nitpick-diffopt/` | `Z3VerifierPort, NikosAnalyzerPort -> DiffOptRunnerPort` | `TIER-M` · Grok 4.7 or Muse (`muse cli`) | Dual-leg `-O0` vs `opt -O2` differential compiler & runner (`nitpick-fuzz` companion): bounded cgroup/timeout execution, exit/trap/stdout comparator, and normalized LLVM 20 IR diff generator. (`AT-24`) |

### 4.5 Track D — Inverted AI Harness MCP Server, Bidirectional Chat Bridge & Outbound BYO Harness

| WP ID | Track / Stage | Owned Path(s) | Ports (`Consumed -> Provided`) | Tier & Suggested Model | Deliverables & Verification (`Stage A` / `Stage B`) |
|---|---|---|---|---|---|
| `WP-25` | Track D · Stage 2 | `crates/nitpick-mcp/src/auth.rs` | `none -> none` | `TIER-H` · Codex High or Gemini 4 Carbon (`agy`) | Local zero-trust guard: `127.0.0.1`-only / `0600` UDS binding, `$XDG_RUNTIME_DIR` ephemeral bearer token (never stored in workspace!), constant-time auth, strict `Origin` header check (`403` DNS-rebinding defense), and MCP `2026-07-28` header-vs-body parity validator (`-32020`). (`AT-19`, `AT-20`) |
| `WP-26` | Track D · Stage 2 | `crates/nitpick-wb-ipc/` | `none -> WorkbenchBridgePort` | `TIER-M` · Gemini 4 Neon (`agy`) | Bidirectional Unix socket JSON-RPC bus (`wb.sock`) between `nitpickd` and `nitpick-ide` (with headless fallback when GUI is closed): tab/cursor sync, pane state snapshots, and human-gated `propose_diff` state machine (`pending` -> `applied`/`rejected`). (`AT-21`) |
| `WP-27` | Track D · Stage 2 | `crates/nitpick-chat-store/` | `WorkbenchBridgePort -> ChatStorePort` | `TIER-M` · Grok 4.7 or Muse Woder | Durable `.nitpick/state/workbench.sqlite3` WAL multi-agent chat ledger: sequence cursors, agent identity badges (`[Neon · agy]`, `[Astra · Codex]`, `[Muse]`, `[Grok 4.7]`), idempotent streaming chunk assembly, and `<50s` / MRTR `input_required` user-reply waiters. (`AT-21`, `AT-22`) |
| `WP-28` | Track D · Stage 2 | `crates/nitpick-mcp/src/transport.rs` | `WorkspaceManifestPort, FailsafeGraphPort, BorrowModelPort, LimitRulePort, Z3VerifierPort, NikosAnalyzerPort, DiffOptRunnerPort, DocsIndexPort, WorkbenchBridgePort, ChatStorePort -> none` | `TIER-H` · Gemini 4 Carbon/Neon (`agy`) or Codex High | Stateless Streamable HTTP `2026-07-28` server (`server/discover`, MRTR SEP-2322 `input_required`, `405` on standalone GET) + auto-negotiated `2025-11-25` SSE/`initialize` backward-compat shim. (`AT-19`, `AT-22`) |
| `WP-29` | Track D · Stage 2 | `crates/nitpick-mcp/src/tools.rs` | `FormatterPort, PackageResolverPort, CompilerOraclePort, WorkbenchBridgePort, ChatStorePort -> none` | `TIER-M` · Codex or Grok 4.7 | Implements all 16 MCP tools (`ide.chat.*`, `ide.workbench.*`, `ide.pane.get_snapshot`, `nitpick.graph.*`, `nitpick.limits.evaluate`, `nitpick.verify.z3`, `nitpick.docs.lookup`, and `execve`-only allowlisted `nitpick.build.run_gated`), 6 resources, and 5 prompts. (`AT-20`, `AT-21`, `AT-22`) |
| `WP-30` | Track D · Stage 2 | `bins/nitpick-mcp-stdio/` | `WorkbenchBridgePort, ChatStorePort -> none` | `TIER-S` · Muse (`muse cli`) or Ollama `qwen3-coder:30b` | Tiny static stdio-to-UDS bridge binary (`nitpick-mcp-stdio --workspace .`) + one-command config generator (`nitpick-mcp-stdio print-config --client codex\|agy\|muse\|claude\|grok`). (`AT-19`) |
| `WP-31` | Track D · Stage 2 | `crates/nitpick-harness-out/` | `ChatStorePort -> OutboundHarnessPort` | `TIER-M` · Grok 4.7 or Gemini 4 Neon (`agy`) | Standard outbound BYO harness engine: local Ollama (`127.0.0.1:11434` zero-config auto-detect for `qwen3-coder:30b` / `nemotron-3-nano:30b`), OpenAI/xAI/Gemini/Anthropic BYO API-key clients (env-var/OS-keyring only, never plain disk), and **ACP v1** subprocess client. (`AT-25`) |
| `WP-32` | Track D · Stage 2 | `crates/nitpick-harness-out/src/budget.rs` | `OutboundHarnessPort -> none` | `TIER-S` · Muse (`muse cli`) or Grok 4.7 Fast | Per-session & daily token/USD spend circuit breaker + retry loop killer (prevents runaway API spend on xAI/OpenAI/Anthropic BYO keys) + strict secret redactor before outbound API calls. (`AT-25`) |

### 4.6 Track E — Debugger Integration (`npkdb` DAP, Pre-DWARF IR Shim & Full DWARF v5)

| WP ID | Track / Stage | Owned Path(s) | Ports (`Consumed -> Provided`) | Tier & Suggested Model | Deliverables & Verification (`Stage A` / `Stage B`) |
|---|---|---|---|---|---|
| `WP-33` | Track E · Stage 2 | `crates/nitpick-dap/src/launcher.rs` | `WorkspaceManifestPort -> none` | `TIER-S` · Muse (`muse cli`) or Gemini 4 Fast (`agy`) | Locates pinned `llvm-20.1.8` `lldb-dap`, generates launch/attach configurations from `nitpick.toml` (`[build]` & `[[test]]` targets), and manages debuggee PTY stdio. (`AT-26`) |
| `WP-34` | Track E · Stage 2 | `crates/nitpick-dap/` | `none -> DebugAdapterPort` | `TIER-M` · Codex or Grok 4.7 | **Stage-2A Zero-Compiler-Change Debugger (`npkdb-ir-dap`)**: maps emitted `out.ll` instructions back to `.npk` function/statement lines, injects synthetic line tables for `llc -O0`, and arms automatic first-chance `runtime/npkrt.ll` `failsafe` trap-entry breakpoints! (`AT-26`) |
| `WP-35` | Track E · Stage 3 | `docs/compiler-handoffs/DWARF-V5-SPEC.md` | `CompilerOraclePort, DebugAdapterPort -> none` | `TIER-H` · **Claude Opus/Fable** (or Codex High + Compiler Team review) | Minimal 4-file `npkc -g` DWARF v5 emission spec for `nitpick/src/backend/ir/*.npk` (`!DICompileUnit`, `!DISubprogram`, `!DILocation`, distinct `npk::*` `!DICompositeType` tags) + conformance `.ll` test vectors (also unblocks NIKOS line numbers!). (`AT-27`) |
| `WP-36` | Track E · Stage 3 | `tools/lldb/npk_lldb_formatters.py`, `bins/npkdb/` | `DebugAdapterPort -> none` | `TIER-M` · Gemini 4 Neon (`agy`) or Grok 4.7 | LLDB Python Type Summaries & Stateful Synthetic Children providers for `Result<T>`, `Optional<T>`, fat-pointer `string`, `List<T>`, `CompactHandle<T>`/`Handle<T>`, `arena<T>`, `trit`/`tryte`/`nit`/`nyte`, `tbb`, and `Bridge` + `npkdb` CLI/DAP wrapper. (`AT-27`) |
| `WP-37` | Track E · Stage 3 | `crates/nitpick-dap/src/repl.rs` | `WorkbenchBridgePort -> none` | `TIER-S` · Grok 4.7 Fast or Ollama `qwen3-coder:30b` | Nitpick-aware DAP `evaluate` expression translator (formats `0FFhex`, `1T01tri`, `r.is_error`, `handle.generation` cleanly in Watch/Hover; passes `` ` ``-prefixed commands straight to LLDB). (`AT-26`, `AT-27`) |

### 4.7 Track F — Shared Framework-Agnostic Nitpick UI Views (`packages/nitpick-ui-views/`)

*(Mounted natively inside Theia Lumino widgets in Track G AND reused inside `.vsix` Webviews in Track H!)*

| WP ID | Track / Stage | Owned Path(s) | Ports (`Consumed -> Provided`) | Tier & Suggested Model | Deliverables & Verification (`Stage A` / `Stage B`) |
|---|---|---|---|---|---|
| `WP-38` | Track F · Stage 2 | `packages/nitpick-ui-views/failsafe/` | `FailsafeGraphPort -> none` | `TIER-M` · Gemini 4 Neon (`agy`) or Grok 4.7 | Interactive Failsafe `REACH-002` 3-Tier Matrix + Cytoscape Witness Call-Chain DAG + Trap-Bypassed `defer` Hazard Cards + `[Sync Missing Arms]` & `[Prune Dead Arms]` controls. `vitest` component suite. (`AT-12`) |
| `WP-39` | Track F · Stage 2 | `packages/nitpick-ui-views/borrows/` | `BorrowModelPort -> none` | `TIER-M` · Gemini 4 Neon (`agy`) or Codex | Second-Class Borrow (`$$i`, `$$m`, `@`) & Owning Move Timeline Inspector + 5-Rule Escape Radar + `wild` Leak Table + `wildx` W^X One-Way State Machine Diagram. (`AT-16`) |
| `WP-40` | Track F · Stage 2 | `packages/nitpick-ui-views/limits/` | `LimitRulePort -> none` | `TIER-M` · Grok 4.7 or Gemini 4 (`agy`) | Interactive `limit<Rules>` Number-Line/Bit-Ring Plotter, `NITPICK-TYPE-077` Vacant-Zero Indicator, Live Boundary Scratchpad, Z3 Subsumption Tester, and Tarjan SCC `decreases` Navigator. (`AT-17`) |
| `WP-41` | Track F · Stage 3 | `packages/nitpick-ui-views/z3/` | `Z3VerifierPort, NikosAnalyzerPort -> none` | `TIER-M` · Gemini 4 Neon (`agy`) or Codex | 22-Kind Z3 Proof Cockpit, `--elide` Elision Heatmap, `rlimit` Brittleness Gauge, Candidate Counterexample Table + `[Generate .npk Repro Test]`, and NIKOS 21-Checker SARIF/Interval Viewer. (`AT-18`, `AT-23`) |
| `WP-42` | Track F · Stage 3 | `packages/nitpick-ui-views/diffopt/`, `packages/nitpick-ui-views/locks/` | `DiffOptRunnerPort -> none` | `TIER-S` · Muse (`muse cli`) or Grok 4.7 Fast | Dual `-O0` vs `-O2` Side-by-Side Execution/LLVM-IR Diff View + `Mutex<T, LEVEL>` Lock-Hierarchy DAG & `extern:"driver"` Bridge Monitor. (`AT-24`) |
| `WP-43` | Track F · Stage 3 | `packages/nitpick-ui-views/debug-trap/` | `DebugAdapterPort -> none` | `TIER-S` · Muse (`muse cli`) or Gemini 4 Fast (`agy`) | First-Chance `failsafe` Trap Snapshot Card & Generational `arena<T>` / `Handle<T>` Live Slot Inspector during paused DAP sessions. (`AT-26`) |
| `WP-44` | Track F · Stage 1 | `packages/nitpick-ui-views/docs/` | `DocsIndexPort -> none` | `TIER-S` · Grok 4.7 Fast or Local Ollama `qwen3-coder:30b` | Instant-search Offline `nitpick-docs` + `meta/specs` Split Reader (`F1` context sync, `D-XXX` decision pills, C/Rust->Nitpick Rosetta cheat cards, `[Try Example in Scratchpad]`). (`AT-15`) |
| `WP-45` | Track F · Stage 2 | `packages/nitpick-ui-views/settings/` | `FormatterPort -> none` | `TIER-S` · Local P920 Ollama (`qwen3-coder:30b`) or Muse | Schema-driven Typed GUI Configurator for all 4 layers of `.nitpick/ide.toml` & `nitpick.toml` (prover budgets, `npkfmt` live preview, MCP tool permissions, keymaps, themes). (`AT-09`) |

### 4.8 Track G — Turnkey `nitpick-ide` Desktop Workbench (Eclipse Theia Blueprint)

| WP ID | Track / Stage | Owned Path(s) | Ports (`Consumed -> Provided`) | Tier & Suggested Model | Deliverables & Verification (`Stage A` / `Stage B`) |
|---|---|---|---|---|---|
| `WP-46` | Track G · Stage 1 | `apps/nitpick-ide/`, `packages/theia-nitpick-core/` | `WorkspaceManifestPort, PackageResolverPort -> none` | `TIER-M` · Codex or Gemini 4 Neon (`agy`) | Custom Eclipse Theia desktop blueprint (`nitpick-ide` / *Anvil* branding), auto-spawns & supervises `nitpickd`, wires Monaco TextMate + LSP semantic tokens + 6-state Z3 gutter shields + borrow gutter lanes + Dependencies/Capability sidebar. (`AT-03`, `AT-13`) |
| `WP-47` | Track G · Stage 2 | `packages/theia-nitpick-panes/` | `WorkbenchBridgePort -> none` | `TIER-M` · Gemini 4 Neon (`agy`) or Muse Woder | Native non-iframe Lumino dockable widget hosts for all 8 Track-F views, 3 one-click layout presets (`Learner`, `Systems Builder`, `Formal Audit`), and bidirectional editor cursor/selection sync over `wb.sock`. (`AT-14`) |
| `WP-48` | Track G · Stage 2 | `packages/theia-nitpick-chat/`, `packages/theia-nitpick-themes/` | `WorkbenchBridgePort, ChatStorePort, OutboundHarnessPort -> none` | `TIER-M` · Gemini 4 Neon (`agy`) or Grok 4.7 | **Dual-Mode Multi-Agent Chat Dock & Human-Gated Diff Review Cards**: renders live turns from external Inverted MCP agents (`agy`, `codex`, `muse`, `grok`, `claude`) alongside local Ollama/BYO turns, displays `REACH-002`/Z3 delta on proposed diffs, handles `await_user_reply` quick-choice cards, plus "Anvil Dark/Light/High-Contrast" themes & Vim/Helix/Emacs/VSCode keymap packs. (`AT-21`, `AT-22`, `AT-25`) |

### 4.9 Track H — Portable Editor Packs (`.vsix` / Neovim), Onboarding, Packaging & Adversarial Audit

| WP ID | Track / Stage | Owned Path(s) | Ports (`Consumed -> Provided`) | Tier & Suggested Model | Deliverables & Verification (`Stage A` / `Stage B`) |
|---|---|---|---|---|---|
| `WP-49` | Track H · Stage 4 | `packages/nitpick-vscode/` | `none -> none` | `TIER-M` · Muse Woder (`muse cli`) or Grok 4.7 | Wraps `nitpickd` + `grammars/textmate` + all Track-F `nitpick-ui-views` into a standalone Open-VSX-ready `nitpick-vscode.vsix` so Antigravity (`agy`) and VSCodium users get full Nitpick panes & MCP bridge! (`AT-28`) |
| `WP-50` | Track H · Stage 4 | `editors/neovim-nitpick/` | `none -> none` | `TIER-S` · Local Ollama (`qwen3-coder:30b`) or Grok 4.7 Fast | `nitpick.nvim` Lua plugin: auto-attaches `nitpickd`, installs `tree-sitter-nitpick`, exposes `:NitpickFailsafe`, `:NitpickVerify`, `:NitpickDocs`, `:NitpickDualOpt`, and Telescope doc picker. (`AT-29`) |
| `WP-51` | Track H · Stage 4 | `packaging/onboarding/` | `none -> none` | `TIER-S` · Gemini 4 (`agy`) or Muse (`muse cli`) | Interactive 6-lesson guided onboarding tour inside `nitpick-ide` (*First `Result<T>` & `failsafe`*, *Base-Suffix & Ternary Numbers*, *Lexical Borrows `$$i`/`$$m`*, *Authoring `Rules<T>` & `decreases`*, *Discharging Z3 Proofs with `--elide`*, *Connecting Your External AI Harness*). (`AT-30`) |
| `WP-52` | Track H · Stage 4 | `packaging/{linux,macos,windows}/` | `none -> none` | `TIER-M` · Muse (`muse cli`) or Codex | Reproducible Linux `.deb` (Debian 12 / Linux Mint 22) + AppImage + tarball builder bundling `nitpick-ide`, `nitpickd`, `npkfmt`, `nitpick-mcp-stdio`, `npkdb`, offline docs bundle, and `nitpick-doctor` toolchain installer/locator. (`AT-31`) |
| `WP-53` | Stage 5 Gate | `tests/e2e/` | `none -> none` | `TIER-H` · Codex High + Gemini 4 Neon (`agy`) | Full-stack automated E2E harness exercising all 32 acceptance cases (`AT-01`..`AT-32`) headlessly and under Xvfb against real `npkc`, `llvm-20.1.8`, `z3 4.16.0`, `nikos 2.4.0`, and simulated MCP external agents. (`AT-01`..`AT-32`) |
| `WP-54` | Stage 5 Audit | `docs/audits/STAGE5-4FAMILY-AUDIT.md` | `none -> none` | `TIER-H` · **4-Family Blind Audit** (`Gemini 4` + `Codex` + `Grok 4.7` + `Muse`/`Claude`) | Mandatory cross-family adversarial security & correctness audit (**strict rule**: no model family audits a track it authored!). Audits MCP loopback/Origin/token security, `npkfmt` token-drift impossibility, shadow-dir file safety, Z3 `rlimit`/watchdog determinism, and `REACH-002` parity with `npkc`. (`AT-32`) |
| `WP-55` | Stage 5 Release | `docs/RELEASE-v1.0.0.md` | `none -> none` | `TIER-M` · Muse (`muse cli` Coordinator) | Remediate all `WP-54` findings with failing-then-passing regression tests, re-verify `python3 -Werror -B check_ide_plan.py` and full `AT-01`..`AT-32` matrix, and tag `v1.0.0`. (`AT-32`) |

---

## 5. Stage B Master Acceptance Matrix (`AT-01` through `AT-32`)

| ID | Subsystem | Required Empirical Pass Criterion | Owning WPs |
|---|---|---|---|
| `AT-01` | Contracts | All Draft 2020-12 schemas, TS types, and 16 Rust port traits compile & pass `check_ide_plan.py` under `-Werror`. | `WP-01`, `WP-02` |
| `AT-02` | Testkit | All 16 port mocks & 25 golden `.npk` fixtures execute offline in `<2.0s`. | `WP-03` |
| `AT-03` | Desktop Shell | `nitpick-ide` launches cleanly on Linux Mint X11 + RTX 3090 in `<1.8s` cold start with zero WebView GPU glitches. | `WP-04`, `WP-46` |
| `AT-04` | Shadow Check | Unsaved editor buffer edits run `npkc` analysis in isolated shadow dir with **0 bytes modified** in user working tree. | `WP-05`, `WP-13` |
| `AT-05` | Highlighting | TextMate & Tree-sitter grammars highlight all 170 `keywords.npk`, `hex`/`bin`/`oct`/`tri`/`non` numbers, `_?`/`_!`/`_~`/`_^`, and `&{}` templates identically; `0xFF` flags illegal immediately. | `WP-06`, `WP-07`, `WP-08` |
| `AT-06` | Quick-Fixes | One-click fixes resolve `NITPICK-LEX-003` (`0x`), `NITPICK-TAINT-001` (`Result` guard), `?!` precedence parens, and `NITPICK-TYPE-039` (`drop`/`discard`). | `WP-06`, `WP-16` |
| `AT-07` | `npkfmt` Core | `npkfmt` formats all `nitpick-docs/examples` and `nitpick/src/*.npk` idempotently (`fmt(fmt(x)) == fmt(x)`) in `<30 ms/file` preserving 100% of comments. | `WP-09`, `WP-10` |
| `AT-08` | `npkfmt` Safety | Injected token-mutating fault in formatter test triggers `FormatSafetyError::TokenDrift` and refuses buffer overwrite. | `WP-09` |
| `AT-09` | Config Layers | Editing preferences in GUI updates `.nitpick/ide.toml` while preserving all existing TOML comments byte-for-byte. | `WP-11`, `WP-45` |
| `AT-10` | `npkg` Stubs | Multi-package `path` deps resolve cross-repo definitions & compute `REACH-002`/`wild` blast radius; `git`/`registry` deps emit clean `NITPICK-PKG-STUB-001` diagnostics and validate `nitpick.lock` v1. | `WP-12` |
| `AT-11` | `npkc` Parity | `nitpickd` diagnostics match `npkc` exit code and `NITPICK-*-NNN` codes 1-to-1 across positive and negative conformance tests. | `WP-13` |
| `AT-12` | Failsafe Pane | Failsafe Explorer matches `npkc --reach` 100%, displays witness call chains, flags trap-bypassed `defer` blocks, and `[Sync Missing Arms]` produces a clean compile. | `WP-14`, `WP-38` |
| `AT-13` | Core LSP | Hover, completion, go-to-def, rename, semantic tokens, and inlay hints respond `<25 ms` P95 even while background Z3 jobs run. | `WP-15`, `WP-16`, `WP-19`, `WP-46` |
| `AT-14` | Docking Sync | Clicking any node in Failsafe, Borrow, Limit, or Z3 panes scrolls editor to exact span; moving editor cursor updates active pane context within `50 ms`. | `WP-15`, `WP-47` |
| `AT-15` | Offline Docs | With network namespace disabled (`unshare -n`), `F1` on keywords/errors and full-text search across `nitpick-docs` + `meta/specs` return in `<10 ms` and launch runnable scratchpad examples. | `WP-17`, `WP-18`, `WP-44` |
| `AT-16` | Borrow Pane | Swimlanes render lexical `$$i`/`$$m`/`@` spans, all 5 `escape.npk` violations, move points, `wild` leak sites, and `wildx` W^X transitions accurately against `npkc --dump-refs`. | `WP-20`, `WP-39` |
| `AT-17` | Limit Studio | `Rules<T>` excluding `0` immediately flags `NITPICK-TYPE-077` on struct fields; Z3 `limit-subsume` proves valid sub-ranges; missing `decreases` on loops/Tarjan SCCs highlights cleanly. | `WP-21`, `WP-40` |
| `AT-18` | Z3 Cockpit | All 22 `smt_kinds.npk` obligation kinds display 6-state gutter badges, hit SQLite cache on whitespace edits, enforce hybrid `rlimit` + watchdog timeout, show candidate counterexamples, and emit runnable `.npk` repro tests. | `WP-22`, `WP-41` |
| `AT-19` | MCP Wire | `nitpickd` passes both MCP `2026-07-28` Streamable HTTP (`server/discover`, header validation `-32020`, `405` GET) and `2025-11-25` compat + `nitpick-mcp-stdio` proxy tests. | `WP-19`, `WP-25`, `WP-28`, `WP-30` |
| `AT-20` | MCP Security | Requests without valid `$XDG_RUNTIME_DIR` bearer token, with mismatched `Mcp-Name` header, with evil browser `Origin: https://evil.example`, or attempting shell injection in `nitpick.build.run_gated` are 100% rejected (`401`/`403`/`-32020`). | `WP-25`, `WP-29` |
| `AT-21` | Gated Diffs | External agent calling `ide.chat.propose_diff` renders split Diff Card with `REACH-002`/Z3 delta; disk file remains unmodified until user clicks **Accept**, and **Reject** returns feedback cleanly. | `WP-26`, `WP-27`, `WP-29`, `WP-48` |
| `AT-22` | Live Chat Bridge | External CLI harness (`codex` / `agy` / `muse` mock client) reads IDE chat thread, streams multi-chunk markdown reply with `[Agent Badge]`, and completes `ide.chat.await_user_reply` under `50s` / MRTR `input_required`. | `WP-27`, `WP-28`, `WP-29`, `WP-48` |
| `AT-23` | NIKOS View | `nikos` v2.4.0 SARIF report loads into Proof Cockpit across enabled checkers and displays interval domain facts without crashing when `!dbg` is absent. | `WP-23`, `WP-41` |
| `AT-24` | `-O0/-O2` Lens | Planted optimization divergence fixture is caught and displayed with side-by-side exit code, trap, and LLVM 20 IR diff. | `WP-24`, `WP-42` |
| `AT-25` | Outbound AI | Local Ollama (`127.0.0.1:11434`), ACP v1 subprocess, and BYO API client stream turns cleanly; spend circuit breaker halts mock runaway loop at exact configured ceiling; zero third-party OAuth files are ever read. | `WP-31`, `WP-32`, `WP-48` |
| `AT-26` | Stage-2A DAP | On unmodified `npkc` (no native DWARF), `npkdb-ir-dap` halts automatically on `npkrt.ll` `failsafe` trap entry (`DivByZero` / `LimitViolated`) and maps call stack back to `.npk` functions. | `WP-33`, `WP-34`, `WP-37`, `WP-43` |
| `AT-27` | Stage-3A DWARF | Against DWARF-annotated `.ll` test fixtures (`DWARF-V5-SPEC.md`), `npk_lldb_formatters.py` renders `Result<T>`, `string`, `List<T>`, `Handle<T>`, and `1T01tri` synthetic children in Variables Pane. | `WP-35`, `WP-36`, `WP-37` |
| `AT-28` | `.vsix` Pack | `nitpick-vscode.vsix` installs cleanly in VSCodium / `agy` and mounts all shared Nitpick panes against `nitpickd`. | `WP-49` |
| `AT-29` | Neovim Pack | `nitpick.nvim` attaches `nitpickd` and `tree-sitter-nitpick` headlessly (`nvim --headless`) with zero Lua errors. | `WP-50` |
| `AT-30` | Onboarding | All 6 interactive guided Nitpick lessons compile, verify, and pass in offline scratchpad mode. | `WP-51` |
| `AT-31` | Packaging | Clean Debian 12 / Linux Mint VM installs `.deb` / AppImage offline and passes `nitpickd --doctor` out of the box. | `WP-52` |
| `AT-32` | 4-Family Audit | All High/Medium findings from the 4-family adversarial audit (`WP-54`) have regression tests in `tests/e2e/` and independent family sign-off. | `WP-53`, `WP-54`, `WP-55` |

---

## 6. Clean Descope & Priority Order (Never Cut Safety or Inverted MCP Core)

If you decide to ship an early internal Dogfood Release (`v0.5`) to your local workers before completing all 56 work packages, cut strictly from the bottom of this list upward:
1. *First to defer to `v1.1`*: `WP-50` (`nitpick.nvim` Lua pack) and `WP-51` (6-lesson interactive tour — raw offline `nitpick-docs` + runnable examples in `WP-18`/`WP-44` already ship in Stage 1!).
2. *Second to defer*: `WP-35`/`WP-36` (Full DWARF v5 compiler patch — Stage-2A `WP-34` IR/trap-interceptor debugger already catches `failsafe` traps without touching `npkc`!).
3. *Third to defer*: `WP-23` (NIKOS GUI tab — keep Z3 22-kind Cockpit `WP-22` and `-O0/-O2` Runner `WP-24` in core).
4. **Never Descope (Hard Floor)**: `nitpickd` LSP + `npkfmt` token-safe formatter + Offline `nitpick-docs`/`meta/specs` + Failsafe/Borrow/Limit/Z3 Panes + ToS-safe Inverted MCP Bidirectional Chat & Gated Diff Bridge + `npkg` capability lockfile stubs.
