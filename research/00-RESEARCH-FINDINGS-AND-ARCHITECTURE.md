Model: Neon
Date: 2026-12-20
Project: Nitpick Toolchain, Unified LSP/MCP Daemon (`nitpickd`), and Turnkey IDE (`nitpick-ide`)
Target Path: `gemini-workspace/gemini-build/ide/00-RESEARCH-FINDINGS-AND-ARCHITECTURE.md`

# 00 — Nitpick Ecosystem Research Findings & Master IDE Architecture

## 1. Executive Architectural Summary

This blueprint specifies a complete, staged, multi-worker engineering plan for the **Nitpick Developer Environment**:
1. **`nitpickd`** — A unified, incremental Language Server (LSP 3.17 + `nitpick/*` safety extensions), Model Context Protocol Server (MCP `2026-07-28` Streamable HTTP + `2025-11-25` SSE/stdio compatibility), formatter (`npkfmt`) host, offline documentation search engine, and workspace verification orchestrator (`npkc`, Z3 `4.16.0`, NIKOS `2.4.0`).
2. **`nitpick-ide` (Codename: *Anvil*)** — A turnkey, out-of-the-box desktop IDE tailored to Nitpick's `safety > correctness > performance > all else` hierarchy, pre-bundled with syntax highlighting, eight Nitpick-specific safety/verification panes, offline searchable `nitpick-docs` + `meta/specs`, debugger integration (`npkdb`), and rich TOML/GUI customization.
3. **Dual-Mode Alternative Intelligence (AI) Integration** — Standard outbound BYO API / local Ollama / ACP v1 agent connections inside the IDE **plus** an **Inverted Harness Control Plane** where external CLI/cloud agent harnesses (`agy`, `codex`, `muse`, `grok`, `claude`, or VPS sync workers) connect *into* the running IDE as an authenticated local MCP Tool/Resource/Prompt server—reading/modifying workspace state, querying structural Failsafe/Borrow/Z3 graphs, proposing human-gated diffs, and reading/writing directly to the IDE's live Chat Pane without ever extracting subscription OAuth tokens or violating provider Terms of Service.
4. **Ecosystem Foundations (`npkfmt` & `npkg` Stubs)** — A lossless Rowan CST -> Wadler-Lindig $O(n)$ idiomatic formatter (`npkfmt`) with token-equivalence safety gates, and forward-compatible package manager (`npkg`) manifest/lockfile/resolver stubs (`nitpick.toml`, `nitpick.lock`, capability & `REACH-002` error blast-radius metadata) ready for `nitpick-package-manager` and `nitpick-package-registry`.

---

## 2. Verified Ground Truth: Nitpick Language & Toolchain (Cycle 1.5 / 1.6 Baseline)

All tooling decisions below are grounded directly in the active self-hosted repositories under `https://github.com/alternative-intelligence-cp/` (`nitpick`, `nitpick-docs`, `nitpick-tools`, `nikos`, and sibling libraries) as of **2026-12-20**, carefully excluding superseded constructs from the archived mid-2026 C/C++ prototype (`nitpick-prototype`).

### 2.1 Active Repository & Toolchain Matrix

| Repository / Component | Status (2026-12-20) | Verified Technical Baseline & IDE Impact |
|---|---|---|
| [`nitpick`](https://github.com/alternative-intelligence-cp/nitpick) | Active self-hosted compiler (`npkc`, `npkg`), Apache-2.0 | Zero C/C++ runtime (`runtime/npkrt.ll`), pinned LLVM `20.1.8` (`llc`, `opt`, `ld.lld`) and Z3 `4.16.0` (`sha256: 9a1657b3...`). Exposes `--obligations DIR`, `--elide nitpick.obligations`, `--dump-refs FILE`, `--reach FILE`, `--extra-picky=no-wildx`. |
| [`nitpick-docs`](https://github.com/alternative-intelligence-cp/nitpick-docs) | Active tutorial & guide corpus | 12 numbered guides (`01_QUICK_START.md` through `12_TERNARY_NONARY.md`), `README.md`, and 4 runnable example suites (`01_hello`, `02_driver`, `03_contracts`, `04_limits`). Formal normative specs (22 files, `LEXICAL_REFERENCE.md`..`SAFETY_ARCHITECTURE.md`) live in `nitpick/meta/specs/`. |
| [`nitpick-tools`](https://github.com/alternative-intelligence-cp/nitpick-tools) | Active baseline editor grammars | Ships `editors/vscode/nitpick.tmLanguage.json` and `language-configuration.json`, plus `vim/`, `emacs/`, and `nano/` syntax modes. Forms the Stage-0 seed for upgraded TextMate + Tree-sitter grammars. |
| [`nikos`](https://github.com/alternative-intelligence-cp/nikos) | Active v2.4.0 static analyzer | LLVM 20 C++17 port of NASA Ames IKOS (`ikos-pp`, `ikos-analyzer`, `ikos-report`, `ikos-view`). Supports 21 checkers (`boa`, `dbz`, `nullity`, `taint`, `concurrency`, `uaf`, `uam`, etc.) and JSON/SARIF output. Cycle 1.6 tracks `llvm.*.with.overflow` and `llvm.assume` intrinsic modeling. |
| [`nitpick-build`](https://github.com/alternative-intelligence-cp/nitpick-build), `nitpick-package-manager`, `nitpick-package-registry` | Public placeholder repos (README stubs) | Green-field target for forward-compatible `npkg` resolver trait boundaries, `nitpick.lock` v1, and content-addressed package caching (`$NITPICK_HOME/cache/pkgs/`). |
| Active / In-Progress Native Libraries | `nitpick-parse`, `nitpick-regex`, `nitpick-time`, `nitpick-posix`, `nitpick-sockets`, `nitpick-tui`, `nitpick-fuzz` | Confirms `nitpick-sockets` and `nitpick-tui` are still planned/in-progress; therefore, writing the IDE network/HTTP/LSP daemon (`nitpickd`) in Rust while invoking `npkc` as the authoritative semantic/SMT oracle avoids blocking IDE delivery on Nitpick networking libraries. |

### 2.2 Nitpick Language Semantics That Demand Bespoke IDE Tooling

1. **Exhaustive `failsafe` Reachability (`src/frontend/analysis/reach.npk`, `D-179`)**:
   - Every function except `main` and `failsafe` returns `Result<T>` (unless declared `never fails`).
   - Every executable must define exactly one `func:failsafe = int32(Error:e)` (`NITPICK-REACH-003`) containing an unconditional top-level `pick (e)` (`NITPICK-REACH-001`) that names **every** reachable error explicitly (`NITPICK-REACH-002`), includes a `(*)` wildcard arm (`NITPICK-PICK-003`), and exits with a positive integer (`1..255` for POSIX exit bytes, `NITPICK-REACH-004`).
   - **6 Unconditional Floor System Errors**: `Unreachable`, `HeapOom`, `HeapBadRequest`, `WildLeak`, `StackExhausted`, `MachineFault`.
   - **16 Conditional System & Runtime Trap Errors**: `IntOverflow`, `DivByZero`, `DivOverflow`, `OutOfBounds`, `TbbErr`, `BadStep`, `StaleHandle`, `DeadlineExceeded`, `LimitViolated`, `ShiftRange`, `CastRange`, `RequiresViolated`, `EnsuresViolated`, `InvariantViolated`, `DecreasesViolated`, plus `BorrowOverlap` (`-4116`).
   - **Critical Developer Pain Point**: Because `reach.npk` walks transitive calls across modules, traits, and the prelude, adding a single `/` operator or `List` index deep in a helper introduces `DivByZero` / `DivOverflow` / `OutOfBounds` requirements at `main`'s `failsafe`. Conversely, `defer { ... }` runs on `pass`, `relay` (`_^`), and `exit`, **never on traps** (`?!`, `!!!`, overflow, OOB). Developers need a live **Failsafe Reachability DAG & Trap-vs-Defer Path Visualizer** plus one-click `failsafe` arm synchronization powered by `npkc --reach`.

2. **Taint-Checked `Result<T>` & Operator Precedence Traps**:
   - `NITPICK-TAINT-001` forbids reading `r.value` or `r.err` unless guarded by a direct `if (r.is_error)` or `pick (r.err)` (compound `&&` / `||` guards are rejected).
   - Arithmetic binds tighter than `?!` (precedence level 7 `+` vs level 17 `?!`), so `f() ?! E9 + 1i32` parses unexpectedly unless written `(f() ?! E9) + 1i32`.
   - Bare unused call statements are rejected (`NITPICK-TYPE-039`), requiring `drop call();` (`_?`) for `never fails` `NIL` calls or `discard(expr);` (`_~`).
   - Lexer operator disambiguation: `_?`, `_!`, `_~`, and `_^` lex as unary operators **before** underscore-prefixed identifiers.
   - Numeric literals **forbid** `0x`/`0b`/`0o` prefixes (`NITPICK-LEX-003`), using base suffixes (`0FFhexu8`, `1010_1010binu8`, `755octu16`, balanced ternary `1T01tri`/`1T01t`, balanced nonary `1A2non`/`1A2n`).

3. **Lexical Second-Class Borrows, Owning Moves & `wild` / `wildx` Memory (`escape.npk`, `alias.npk`, `bindings.npk`)**:
   - **Zero lifetime annotations (`D-004`)**: Borrows flow strictly down the call stack and cannot return (`pass`/`fail`/`return`), store into longer-lived or `wild` aggregates (`BORROW-011`), cross `extern` / `thread` / `await`, or enter closures.
   - **Three pointer/borrow forms**: `$$i place` (shared borrow), `$$m place` (exclusive borrow), `@place` (plain unclaiming address), dereferenced via `<-ptr` on `T->` fat pointers. Claims hold lexically to the end of the declaring `{ ... }` block.
   - **Definite Assignment & Move State (`bindings.npk`)**: No implicit zero-initialization (`D-010`); `=` moves owning values (`string`, `List<T>`, owning structs); `fixed` bindings are write-once.
   - **`wild` & `wildx` Lifecycles**: Unfreed `wild` heap blocks or `shared_arena` instances trigger `WildLeak` at exit `0`. `wildx` enforces a static one-way W^X state machine (`wildx_alloc` -> write -> `wildx_seal` -> `wildx_call` -> `wildx_free`, checked by `NITPICK-WILDX-001`/`002` and banned completely under `--extra-picky=no-wildx`).
   - `npkc --dump-refs <file>` already exports escape-fixpoint view references and summaries, providing a direct compiler-verified data feed for a **Borrow, Move & W^X Swimlane Pane**.

4. **`Rules<T>`, `limit<rule>`, Loop `decreases`, and Lock Levels (`recursion.npk`, `locks.npk`)**:
   - Module-scope value rules (`Rules<int32>:r_rate = { $ >= 0i32, $ <= 100i32 };`) applied via `limit<r_rate>` check every write site at `-O0` and `-O2`, refuse `@`/`$$i`/`$$m` on `limit`-guarded struct fields (`NITPICK-TYPE-063`), and require `0` (vacant struct value) to satisfy field rules (`NITPICK-TYPE-077`).
   - Every `while` / `when` loop must declare `decreases E` or `unbounded` (`NITPICK-TYPE-072`), and Tarjan recursive function SCCs must uniformly declare `decreases` (`NITPICK-TYPE-074`/`075`).
   - `Mutex<T, LEVEL>` enforces strictly increasing lock-acquisition order (`acquires N`).

5. **22-Kind Z3 SMT Pipeline & `--elide` Verified Elision (`src/backend/smt/*.npk`, `npkg/verify.npk`)**:
   - `npkc --obligations DIR` emits per-function `NNNN.smt2`, Tier-2 `NNNN.t2.smt2`, `index.txt`, and 12-column `rows.txt` across **22 obligation kinds**: `div-zero`, `div-min`, `overflow`, `bounds`, `cast-range`, `exhaustive`, `requires`, `ensures`, `invariant`, `limit`, `limit-subsume`, `terminate`, `stack-depth`, `err-exit`, `failsafe-post`, `prove`, `assert-static`, `loop-step`, `shift-range`, `disjoint`, `floor-spec`, and `floor-model`.
   - `npkg verify` invokes deterministic `z3` (`smt.random_seed=0`, `sat.random_seed=0`, `rlimit=20000000`, `lp.dio=false`), classifying rows into `discharged` (`unsat`), `open` (`sat`), `budget` (`unknown`), `checker`, or `unencoded`, and writes `nitpick.obligations` v1 so `npkc --elide` converts proven runtime checks into zero-cost `llvm.assume` intrinsics while refusing unproven `prove(...)` statements (`NITPICK-VERIFY-001`).

6. **Critical Finding — Missing DWARF Debug Emission in `npkc`**:
   - Inspection of `nitpick/src/backend/` and `meta/roadmap/1.6/1.6.0.md` confirms **`npkc` does not yet emit LLVM `!DI*` / `llvm.dbg.*` DWARF metadata** (which also causes NIKOS to report missing debug line locations).
   - **Architectural Consequence**: Our debugger track (`Track E`) must not blindly assume `lldb-dap` maps `.npk` lines out of the box today. Instead, Stage 2 ships an immediate **IR Line-Map & `npkrt.ll` Trap-Interceptor DAP Shim** (working with unmodified `npkc`), while Stage 3 delivers a surgical **Compiler Team DWARF v5 Emission Spec (`!DILocation` + `!DICompositeType`)** paired with Python synthetic-children formatters for `lldb-dap` / `npkdb`.

---

## 3. IDE Foundation Trade-Off Matrix (4 Candidate Architectures)

Primary target workstation profile: **Linux Mint Cinnamon (X11/Wayland), high-core Xeon workstation, dual NVIDIA RTX 3090 GPUs**, plus portable builds for Debian/Ubuntu, macOS, and Windows.

| Dimension | Option A: VSCodium / Code-OSS Custom Build (`product.json` + Bundled `.vsix`) | Option B: Eclipse Theia Blueprint (`@theia/*` + `@nitpick/*` Lumino Packages) | Option C: Forked Zed (`Rust` + `GPUI` Native Fork) | Option D: Bespoke Tauri v2 (`Rust`) + Monaco + Dockview |
|---|---|---|---|---|
| **1. License & Redistribution** | **MIT** core. **Trap**: Microsoft Marketplace ToU & proprietary MS extensions (`cpptools`, Copilot) forbid non-MS builds; must use Open VSX + `lldb-dap`. | **EPL-2.0 / MIT** (`theia-ide` blueprint is MIT). Vendor-neutral Eclipse governance; native Open VSX integration. | **GPL-3.0-or-later** editor binary (plus historical transitive GPL deps in `gpui` tracing crates). Forces GPLv3 copyleft on distributed fork binaries. | **MIT / Apache-2.0** across Tauri v2, Monaco Editor, and `dockview-core` (avoid proprietary `dockview-enterprise`). |
| **2. Fork & Rebase Burden** | **Low** if strictly unpatched (`product.json` + `.vsix` bundle); **High** if core workbench is patched across monthly VS Code releases. | **Low-to-Medium**. Designed specifically as a composable SDK (`@theia/*` DI modules) to build custom IDEs *without* forking upstream core. | **Very High**. WASM extensions cannot render custom UI panels, forcing a hard Rust source fork against rapidly churning pre-1.0 `GPUI` internals. | **Zero upstream rebase**, but **Very High owned-code burden** (must build file explorer, git diff, search, keybindings, terminal, and DAP UI from scratch). |
| **3. Highlighting & Gutter Core** | TextMate (`tmLanguage.json`) + full LSP semantic tokens, inlay hints, CodeLens, and gutter SVG badges (`TextEditorDecorationType`). | Identical **Monaco** core: TextMate + full LSP semantic tokens, inlay hints, CodeLens, and `deltaDecorations` gutter badges. | Native **Tree-sitter** + GPU Blade/Vulkan rendering. Best raw typing latency, but custom Z3/borrow gutter lanes require core Rust fork edits. | Monaco (TextMate + LSP semantic tokens) or CodeMirror 6 (WASM Tree-sitter). Requires wiring custom LSP client glue to Monaco. |
| **4. Custom Nitpick Panes (Graphs, Swimlanes, Wizards)** | **Sandboxed Webview `iframe`s**. Rich React/Canvas/Cytoscape UIs, but constrained by VS Code's rigid sidebar/panel docking and `postMessage` JSON serialization lag on huge graphs. | **First-class Lumino DOM Widgets** (zero `iframe` boundary!) + full drag-and-drop split/tab/bottom/right docking + direct DI access to editor cursor & selection services, *plus* VS Code `.vsix` Webview support. | **No extension UI API**. Building interactive DAGs, number-line interval wizards, and SARIF tables directly in Rust `GPUI` takes 4–6x more engineering effort than web Canvas/SVG. | **First-class Dockview React panels** (splits, floating groups, popout windows, JSON layout persistence) with direct in-process Monaco state sharing. |
| **5. Debugger (DAP) Maturity** | **Best-in-class built-in DAP UI** (conditional/hit-count breakpoints, variables, watch, memory, disassembly, `customRequest`). | **Mature built-in `@theia/debug` DAP UI** (breakpoints, stack, variables, watch, console; memory/trap inspector easily added as a Lumino widget). | Built-in DAP client since Zed 1.0 (`lldb-dap`), but custom Nitpick trap/arena panes require Rust `GPUI` fork patches. | **None**. Building a production-grade DAP client UI (gutter breakpoints, async stack frames, lazy variable trees, disassembly) costs 6–10 person-weeks alone. |
| **6. Offline Docs & Settings UX** | Bundled offline docs Webview + auto-generated GUI Settings Editor from JSON Schema (`contributes.configuration`). | Native dockable Offline Docs Lumino widget + schema-driven Preferences UI + custom TOML/form editors (`nitpick.toml` / `.nitpick/ide.toml`). | No built-in docs pane; JSON-only settings with limited custom form UI unless forked in `GPUI`. | Custom Dockview docs pane + custom React settings forms backed by Rust `serde` TOML validation. |
| **7. Chat Pane & Inverted AI Harness Control** | Stock `vscode.chat` ties tightly to Copilot/proposed APIs; third-party IDEs typically ship a custom Webview chat + extension-hosted Unix socket RPC server. | **Best-in-class open `@theia/ai-*` framework**: native MCP, agent personas, custom chat renderers, external session observation hooks, and backend Node/IPC bridge directly into DI services. | Native Agent Panel + **ACP v1** support, but lacks an external RPC control server to mutate arbitrary tabs/panes/chat from outside without fork patches. | Total bespoke ownership over React Chat Pane and Rust Unix-socket MCP/JSON-RPC server. |
| **8. Linux Mint + Dual RTX 3090 Workstation Risk** | **Proven stable** (Chromium/Electron rendering on X11 & Cinnamon). Higher idle RAM (~350–600 MB), negligible on 160 GB RAM workstation. | **Proven stable** (Electron/Chromium on Linux Mint X11; requires Node 24+ and GCC 13+ during build). | Requires Vulkan driver path (`blade-graphics`); generally fast on RTX 3090 proprietary drivers. | **High Linux NVIDIA Hazard**: Tauri v2 uses `WebKitGTK`, which suffers notorious `AcceleratedSurfaceDMABuf` black-screen/crash bugs on Linux NVIDIA drivers unless `WEBKIT_DISABLE_DMABUF_RENDERER=1` software fallback is forced. |
| **9. Multi-Worker Parallelizability** | High (separate `.vsix` extensions). | **Very High** (isolated `@nitpick/*` TypeScript packages + Rust `nitpickd` crates). | Low-to-Medium (monolithic Rust workspace compile bottlenecks & `GPUI` merge conflicts). | Medium-High (clean Rust/TS split, but blocked early on building basic IDE table-stakes). |

### 3.1 Architectural Verdict & Reversal Triggers

**Selected Architecture: Hybrid Dual-Track (`nitpickd` Rust Core Daemon + Eclipse Theia Custom Desktop Blueprint `nitpick-ide` + Portable `.vsix` / Neovim / CLI Shims)**

```text
+===================================================================================+
|                     TRACKS A-C: Core Headless Daemon (`nitpickd`)                 |
|  Rust Workspace (`crates/nitpick-*`) — Zero UI Lock-In, Single Source of Truth    |
|  +-----------------------+  +------------------------+  +----------------------+  |
|  | Rowan Red-Green CST   |  | Authoritative Oracle   |  | Verification Cache   |  |
|  | + Salsa Query DB      |  | Runner (`npkc`, `npkg` |  | SQLite WAL + Content |  |
|  | + Tree-sitter Grammar |  | `--reach`, `--dump-refs|  | Addressed SMT/NIKOS  |  |
|  | + `npkfmt` Formatter  |  | `--obligations`, Z3)   |  | + Tantivy/FTS5 Docs  |  |
|  +-----------------------+  +------------------------+  +----------------------+  |
+=========+==============================+==============================+===========+
          | LSP 3.17 + `nitpick/*`       | MCP 2026-07-28 HTTP + stdio  | DAP (`npkdb`)
          v                              v                              v
+-------------------------+   +-----------------------------+   +-------------------+
| Primary Turnkey Desktop |   | Inverted AI Harness Clients |   | Portable Editor   |
| `nitpick-ide` (Theia)   |   | (External User Harnesses)   |   | Packs (`nitpick-  |
| - 8 Native Lumino Panes |<->| - `agy` (Gemini 4)          |   |  vscode.vsix`,    |
| - Offline Docs & Wizard |IPC| - `codex` (OpenAI)          |   |  Neovim Lua,      |
| - Bidirectional AI Chat |Bus| - `muse` (Muse CLI)         |   |  Zed Extension)   |
| - `@theia/debug` + DAP  |   | - `grok` / `claude` / Ollama|   | - Reuse React UI  |
+-------------------------+   +-----------------------------+   +-------------------+
```

**Why This Wins**:
1. **Zero Intelligence Lock-In**: 100% of parsing, type/borrow/failsafe modeling, Z3/NIKOS caching, `npkfmt`, `npkg` manifest resolution, offline doc indexing, and MCP server logic lives in **`nitpickd`** (pure Rust crates).
2. **True Turnkey Out-of-the-Box IDE Without Fork Churn**: **Eclipse Theia (`theia-ide` blueprint)** gives us first-class dockable non-iframe Lumino panes (critical for smooth cursor-synced Borrow Swimlanes, Failsafe DAGs, and Z3 Counterexample overlays), mature built-in DAP debugging, vendor-neutral EPL-2.0/MIT licensing, native Linux Mint + RTX 3090 Chromium GPU stability, and an open AI chat architecture (`@theia/ai-*`).
3. **Free Portability to Antigravity (`agy`) & VS Code**: Because we build the inner UI of our 4 heavy visualizers (Failsafe Graph, Borrow Swimlane, Limit Studio, Z3 Cockpit) as shared zero-framework-coupled React/TypeScript view components (`packages/nitpick-ui-views/`), they mount *natively* inside Theia Lumino widgets **and** wrap cleanly into a standalone `.vsix` extension (`packages/nitpick-vscode/`) so developers running Antigravity (`agy`) or VSCodium get the exact same Nitpick experience!

**Explicit Revisit / Reversal Triggers**:
- *Trigger 1 (Pivot Desktop Shell from Theia to VSCodium Custom `product.json`)*: If the Phase-0 Theia desktop packaging spike (`WP-04`) reveals excessive Electron bundle size (>350 MB compressed AppImage/deb) or `@theia/debug` friction with custom `npkdb` memory views, swap the desktop shell wrapper to an **unpatched VSCodium `product.json` distribution** bundling `packages/nitpick-vscode/`. Because `nitpickd` and `packages/nitpick-ui-views/` are decoupled, **zero** backend or visualizer code is lost.
- *Trigger 2 (Future Self-Hosted Nitpick Migration)*: Once `nitpick-sockets`, `nitpick-json` (`nitpick-parse`), and `ngui` / `nitpick-tui` reach Cycle 2.0 maturity, `nitpickd` components (`npkfmt`, `npkg` resolver, and eventually the LSP core) can be ported incrementally to self-hosted `.npk` binaries behind the frozen JSON-RPC wire contracts in `01-LSP-MCP-AND-HARNESS-WIRE-PROTOCOLS.md`.

---

## 4. Provider ToS Analysis & Inverted AI Harness Justification (December 2026)

A central requirement is avoiding provider Terms of Service gray areas while allowing any agent running in an external harness to inspect, control, and converse through the IDE.

### 4.1 Verified Late-2026 Provider Enforcement Landscape

| Provider / Harness | Late-2026 Enforcement Reality | Safe Integration Mode in `nitpick-ide` |
|---|---|---|
| **Anthropic (`claude` CLI / Duet)** | Since Jan–Apr 2026, Anthropic blocks third-party tools from extracting or replaying Free/Pro/Max/Ultra subscription OAuth tokens. Official `claude` CLI natively consumes user-configured local MCP servers. | **Inverted MCP Mode** (`claude mcp add nitpick-ide ...`) for subscription CLI users; **BYO API Key** (`ANTHROPIC_API_KEY`) only for direct outbound calls. Never touch `~/.claude` credentials. |
| **Google (`agy` / Gemini Web / Gemini API)** | Dec 2026 ToS interoperability guidance forbids extracting `agy` OAuth tokens or modifying official client binaries. `agy` natively connects to local MCP servers (`stdio` and Streamable HTTP); Gemini Web syncs via `gemini-workspace/gemini-build/` on Drive. | **Inverted MCP Mode** (`agy` connects to `nitpickd` MCP endpoint); **Drive Job Drop-Box Watcher** optional plugin for async cloud audits; **BYO `GEMINI_API_KEY`** for direct outbound calls. |
| **OpenAI (`codex` CLI)** | Rust/Apache-2.0 `codex` CLI authenticates via ChatGPT plans or API keys and acts strictly as an **MCP Client** (`codex mcp add`; OpenAI removed `codex mcp-server` in Sep 2026). Enforces a default `60s` tool call timeout unless raised in `config.toml`. | **Inverted MCP Mode** (`codex` calls `nitpickd` + `ide.chat.*` tools; `ide.chat.await_user_reply` defaults to `50s` ceiling / MRTR `input_required` so Codex never times out!). |
| **Meta (`muse cli`)** | `muse cli` operates as an autonomous CLI orchestrator and agent runner on local workstations and VPS sync bridges. | **Inverted MCP Mode** (`nitpick-mcp-stdio` or localhost Streamable HTTP) + headless CLI batch subcommands (`nitpickd mcp-oneshot`) for CI/VPS loops. |
| **xAI (`grok` CLI / API)** | `Grok CLI` + standard OpenAI-compatible REST/SSE API (`XAI_API_KEY`) with spend-cap enforcement recommended to prevent autonomous retry runaway. | Both **Outbound BYO API Key** inside `nitpick-ide` (with built-in per-session token/spend circuit breaker!) and **Inverted MCP Mode**. |
| **Local Models (Ollama on ThinkStation P920)** | Dual RTX 3090 (48 GB total VRAM) + 160 GB RAM runs `qwen3-coder:30b`, `nemotron-3-nano:30b`, `qwen3-vl:30b`, `qwen3-embedding:8b`, and `granite4:3b` locally at zero marginal cost. | **Native Zero-Config Local Provider** inside `nitpick-ide` (`http://127.0.0.1:11434`) for inline completions, instant diagnostic explainers, doc semantic search embeddings, and local agent turns. |

### 4.2 Why the Inverted Architecture Eliminates ToS Risk

```text
  BAD (ToS-Violating Third-Party Wrapper):
  [Custom IDE] --(scrapes ~/.claude or ~/.agy OAuth token)--> [Provider Cloud API]  [X FORBIDDEN]

  GOOD Mode 1 (Inverted Harness — IDE is the Tool):
  [Official `agy` / `codex` / `muse` / `claude` CLI]
        |  (Provider's own official binary owns auth & model transport)
        v  Calls local authenticated MCP Server (`127.0.0.1` / Unix Socket `0600`)
  [nitpick-ide + nitpickd MCP Server]
        |--> Reads/writes IDE Chat Pane (`ide.chat.read_thread`, `ide.chat.post_message`)
        |--> Proposes gated editor diffs (`ide.chat.propose_diff`)
        |--> Queries Failsafe/Borrow/Limit/Z3 AST graphs (`nitpick.graph.*`)
        +--> Runs gated `npkc` / `npkg verify` / `nikos` builds (`nitpick.build.run_gated`)

  GOOD Mode 2 (Standard Outbound BYO Harness inside IDE):
  [nitpick-ide Built-in Agent Harness]
        |--> Local Ollama (`127.0.0.1:11434` — Qwen3-Coder 30B / Nemotron-3 / Granite4)
        |--> Official Commercial API Keys (`XAI_API_KEY`, `GEMINI_API_KEY`, `OPENAI_API_KEY`)
        +--> ACP v1 Subprocess Agents (`agentclientprotocol.com` over stdio)
```

In **Mode 1**, the provider's official harness (`agy`, `codex`, `muse`, `claude`) remains 100% unmodified and exercises its first-party MCP client feature exactly as designed by the vendor. Yet from the user's seat inside `nitpick-ide`, the external agent streams responses straight into the IDE's Chat Pane, highlights spans in the editor, opens interactive diff-approval cards, and awaits user replies seamlessly!
