Model: Neon
Date: 2026-12-20
Project: Nitpick Toolchain, Unified LSP/MCP Daemon (`nitpickd`), and Turnkey IDE (`nitpick-ide`)
Target Path: `gemini-workspace/gemini-build/ide/02-IDE-PANES-PROVER-DAP-DOCS-SPEC.md`

# 02 — Nitpick-Specific IDE Panes, Z3/NIKOS Cockpit, Debugger (`npkdb`), Offline Docs & Customization Spec

## 1. Workbench Layout & Out-of-the-Box Ergonomics

On first launch, `nitpick-ide` opens with zero extension downloads, zero account sign-ins, and three one-click Workspace Layout Presets switchable from the status bar (`Ctrl+Shift+L`):
1. **Learner / Guided Mode** — Editor + Embedded `nitpick-docs` Split Reader + Inline Diagnostic Explainer Cards + Borrow Swimlanes enabled by default.
2. **Systems Builder Mode (Default)** — File/Package Explorer (Left), Monaco Editor with Z3 Gutter Shields & Borrow Lanes (Center), Failsafe `REACH-002` & Limit Rule Tabs (Right), Integrated Terminal + Problems + `-O0/-O2` Runner (Bottom), and Dual-Mode AI Chat Dock (Collapsible Far-Right).
3. **Formal Verification & Audit Mode** — Split `.npk` Source + Z3 Proof Cockpit / SMT Counterexample Witness Table + NIKOS Abstract Domain Inspector + Failsafe/Defer Hazard Ledger.

---

## 2. Detailed Specification of the 8 Nitpick-Specific Productivity Panes

### 2.1 Pane 1 — Failsafe Reachability & Trap-vs-Defer Explorer (`REACH-001`..`004`)

**Problem Solved**: In Nitpick, `func:failsafe = int32(Error:e)` must contain an unconditional `pick (e)` naming every reachable error (`NITPICK-REACH-002`), and `defer` blocks **do not execute** when control traps via `?!`, `!!!`, arithmetic overflow, or OOB.

**UI & Interactive Mechanics**:
- **Three-Tier Error Matrix**:
  - **Floor Tier (6 always-present chips)**: `Unreachable`, `HeapOom`, `HeapBadRequest`, `WildLeak`, `StackExhausted`, `MachineFault`.
  - **Conditional Trap Tier (16 chips, lit dynamically when reachable)**: `IntOverflow`, `DivByZero`, `DivOverflow`, `OutOfBounds`, `TbbErr`, `BadStep`, `StaleHandle`, `DeadlineExceeded`, `LimitViolated`, `ShiftRange`, `CastRange`, `RequiresViolated`, `EnsuresViolated`, `InvariantViolated`, `DecreasesViolated`, `BorrowOverlap`.
  - **User / Library `error:` Tier**: Grouped by module namespace (e.g., `parse.EBadToken`, `sockets.ETimeout`), highlighting cross-module error blast radius (`SK-015` style public error ceiling meter!).
- **Witness Call-Chain DAG**: Clicking `DivOverflow` renders the shortest call path (`main -> process_frame -> scale_sample [src/dsp.npk:44: a / b]`). Nodes where Z3 has **discharged** the trap under `--elide` show a green shield badge; unproved trap sites show an amber/red badge.
- **Trap-Bypassed `defer` Hazard Banner**: Flags any function containing both an active `defer { ... }` cleanup (e.g., closing an `fd` or retiring an `extern:"driver"` `Bridge`) and a reachable trap (`?!`, `!!!`, or unelided overflow/OOB), explaining that trapping jumps directly to `failsafe` and skips `defer`.
- **One-Click Actions**:
  - `[Sync Missing Arms to failsafe]` — Inserts missing `NITPICK-REACH-002` arms into `pick (e)` with configurable POSIX exit codes (`1..255`, validating `NITPICK-REACH-004`).
  - `[Prune Dead Arms]` — Highlights `pick (e)` arms that no longer reach `failsafe`.

**Concrete `.npk` Before / After Quick-Fix Example**:
```nitpick
// Before: NITPICK-REACH-002 (missing DivByZero, pump.EDryRun)
func:failsafe = int32(Error:e) {
    pick (e) {
        (Unreachable, HeapOom, HeapBadRequest, WildLeak, StackExhausted, MachineFault) { exit(70i32); }
        (*) { exit(1i32); }
    }
};

// After clicking [Sync Missing Arms to failsafe]:
func:failsafe = int32(Error:e) {
    pick (e) {
        (Unreachable, HeapOom, HeapBadRequest, WildLeak, StackExhausted, MachineFault) { exit(70i32); }
        (DivByZero) { exit(65i32); }
        (pump.EDryRun) { exit(66i32); }
        (*) { exit(1i32); }
    }
};
```

---

### 2.2 Pane 2 — Second-Class Borrow, Move & `wild`/`wildx` Swimlane Visualizer

**Problem Solved**: Nitpick uses lexical second-class borrows (`$$i`, `$$m`, `@` — `D-004`), move-by-default assignment on owning types (`string`, `List<T>`), write-once `fixed` bindings, and strict W^X `wildx` lifecycles.

**UI & Interactive Mechanics** (fed by `nitpick/borrowRanges` + `npkc --dump-refs`):
- **Editor Gutter Swimlanes** (toggleable `Alt+B` when cursor rests on a variable or borrow):
  - **Solid Blue Vertical Bar (`$$i x`)**: Lexical shared-read claim from declaration line to closing `}` of enclosing block.
  - **Solid Amber Vertical Bar (`$$m x`)**: Lexical exclusive-write claim; highlights conflicting reads/borrows (`BORROW-013`) in red with exact two-point explanation ("Exclusive claim `$$m buf` opened at line 18 remains active until block exit at line 34; read of `buf` at line 27 overlaps").
  - **Computed-Index Disjointness Badge (`BorrowOverlap -4116`)**: When two slice/array index borrows `$$m arr[i]` and `$$m arr[j]` appear in the same scope, displays whether Z3 discharged the `disjoint` (`i != j`) obligation or emitted a runtime byte-range trap check.
  - **5-Rule Escape Radar (`escape.npk`)**: Marks exact illegal escape sinks (`pass`/`fail`/`return` of `@local`, storing borrow into `wild` slot `BORROW-011`, crossing `extern:"driver"` / `thread` / `await`, or closure capture).
- **Owning Value & `wild`/`wildx` Lifecycle Table**:
  - Tracks every local binding across `UNINITIALIZED` -> `ASSIGNED` / `FIXED` -> `MOVED_AT(line)` -> `SCOPE_DROP`. Clicking a use-after-move error offers `[Clone at line N (.clone())]` or `[Pass shared borrow ($$i)]`.
  - **`wild` Leak Ledger**: Matches `alloc`/`aalloc`/`calloc`/`ralloc` sites against `dalloc` paths across normal `pass`, `relay`, and `defer` exits so `WildLeak` traps at exit `0` are caught while coding.
  - **`wildx` W^X State Diagram**: Renders per-buffer states (`ALLOCATED_RW` -> `SEALED_RX` -> `FREED`), highlighting write-after-seal (`NITPICK-WILDX-001`), call-before-seal (`NITPICK-WILDX-002`), or policy violations when `--extra-picky=no-wildx` is active.

---

### 2.3 Pane 3 — Interactive `limit<Rules>` & Loop/Recursion `decreases` Studio

**Problem Solved**: Authoring conjunctive `Rules<T>` constraints and `decreases` termination metrics involves subtle language invariants (`NITPICK-TYPE-077` vacant-zero rule on struct fields, `NITPICK-TYPE-063` ban on `@field`, rule subsumption across function calls, and Tarjan SCC recursion cycles).

**UI & Interactive Mechanics**:
- **Visual Rule Builder & Interval Plotter**:
  - Displays a live 1D interval bar (or modular/bit-width ring for `int8`..`int4096`, `uint8`..`uint4096`, `flt32`..`flt512`, `frac64`, `tbb64`, `trit`/`tryte`/`nit`/`nyte`) for any `Rules<T>:name = { ... };`.
  - **Instant Invariant Badges**:
    - `VACANT-ZERO SAFE (0 in Rule)`: **Green** -> Eligible for `struct` fields, locals, and parameters.
    - `EXCLUDES ZERO (0 not in Rule)`: **Amber Warning** -> Eligible for function parameters and initialized locals ONLY; barred on `struct` fields (`NITPICK-TYPE-077`). One-click button generates a safe wrapper pattern!
  - **Live Boundary Scratchpad**: Auto-generates boundary test inputs (`min`, `max`, `0`, `-1`, off-by-one neighbors) and lets the developer type custom Nitpick literals (`0FFhexu8`, `1T01tri`) to test rule satisfaction live.
  - **Z3 Rule Subsumption Checker (`limit-subsume`)**: Select `Rules<int32>:r_sub` and `Rules<int32>:r_super` -> Z3 proves whether `$\forall x.\ r\_sub(x) \implies r\_super(x)$` so passing a `limit<r_sub>` value into a `limit<r_super>` parameter can have its `LimitViolated` check completely elided under `--elide`!
  - **Address-Taking Refactor Assist (`NITPICK-TYPE-063`)**: Detects `$$m pump.rate` on a `limit`-guarded field and rewrites to whole-struct access (`Pump->:p = @pump; p.rate = new_rate;`).
- **Termination (`decreases` / `unbounded`) Navigator**:
  - Lists every `while`/`when` loop and every Tarjan Strongly Connected Component (`recursion.npk`) in the module, flagging missing `decreases E` / `unbounded` clauses (`NITPICK-TYPE-072`, `074`, `075`) and showing whether Z3 proved `terminate` + `loop-step`.

---

### 2.4 Pane 4 — Z3 Proof Cockpit (All 22 Obligation Kinds), `--elide` Profiler & NIKOS Inspector

**Problem Solved**: Making formal verification (`npkc --obligations`, `npkg verify`, `npkc --elide`, and `nikos` v2.4.0) tangible, fast, and actionable on every save rather than an opaque batch CLI step.

**UI & Interactive Mechanics**:
- **6-State Editor Gutter Badges**:
  - `o` Gray Dot: `queued`
  - `~` Spinning Ring: `verifying` (Tier 1 or Tier 2 running)
  - `[v]` Green Shield: `discharged` (`unsat` — runtime trap elided to `llvm.assume` under `--elide`!)
  - `[X]` Red Shield: `open` (`sat` — candidate counterexample witness ready)
  - `[!]` Orange Gauge: `budget` (`unknown` at Tier-1 `rlimit`; one-click `[Escalate to Tier-2 .t2.smt2]` button)
  - `[?]` Slate Dashed Shield: `unencoded` / `checker` / `stale` (fail-closed opacity preserved; runtime trap retained safely)
- **22-Kind Obligation Filter & `--elide` Heatmap**:
  - Filter workspace obligations by all 22 `smt_kinds.npk` categories (`div-zero`, `div-min`, `overflow`, `bounds`, `cast-range`, `exhaustive`, `requires`, `ensures`, `invariant`, `limit`, `limit-subsume`, `terminate`, `stack-depth`, `err-exit`, `failsafe-post`, `prove`, `assert-static`, `loop-step`, `shift-range`, `disjoint`, `floor-spec`, `floor-model`).
  - Displays **`rlimit` Brittleness Bar** (`rlimit_used / rlimit_cap` from deterministic Z3 run): warns at `>70%` budget consumption and offers a **Dafny-style Brittleness Probe** (runs 5 randomized `smt.random_seed` trials in background to flag fragile proofs!).
- **Inline Counterexample Ghost Values & One-Click `.npk` Repro Generator**:
  - Clicking an `open` obligation renders concrete Z3 `get-model` bindings inline above variables in the editor (formatted in both decimal and the variable's source base suffix, e.g., `steps = 0i32`, `mask = 0FFhexu8`, `state = 0T1tri`), explicitly badged **`Candidate Counterexample (Abstract SMT Model)`**.
  - **`[Generate Repro Unit Test]` Button**: Emits a ready-to-run `[[test]]` harness block substituting the counterexample inputs so the developer (or AI agent) can verify empirically whether the abstract counterexample triggers a real runtime `failsafe` trap!
- **NIKOS v2.4.0 Static Analyzer Tab**:
  - Orchestrates `ikos-pp` -> `ikos-analyzer` -> `ikos-report --format=sarif` across all 21 checkers (`boa`, `dbz`, `taint`, `concurrency`, `uaf`, `uam`, etc.), rendering abstract value intervals (e.g. `idx in [0, 63]`) on hover and noting known Cycle 1.6 intrinsic caveats (`llvm.*.with.overflow` / `llvm.assume`).

---

### 2.5 Panes 5–8 — High-Leverage Power & Onboarding Tools

5. **Pane 5 — Dual `-O0` vs `-O2` Differential Divergence Runner ("Cycle 1.5 Fuzz Lens")**:
   - Compiles the current `.npk` file or `[[test]]` target simultaneously through `llc -O0` and `opt -O2` + `llc -O2`, executes both binaries under deterministic timeouts, and compares exit codes, stdout/stderr, `failsafe` trap codes, `wild_live_count()`, and normalized LLVM IR side-by-side. Directly accelerates Cycle 1.5 compiler bug hunting and porting audits.
6. **Pane 6 — Concurrency Lock-Level DAG & `extern:"driver"` Bridge Inspector**:
   - Visualizes `Mutex<T, LEVEL>` acquisition graphs from `locks.npk` (`acquires N` / `acquires <= N`), highlighting any path attempting out-of-order lock acquisition, thread `joins <Duration>` budgets, and `nbridge.npk` out-of-process driver IPC ring buffers & `Duration` timeout contracts (`03_DRIVER_MODEL_GUIDE.md`).
7. **Pane 7 — Numeric Base/Ternary Lens & Taint/Precedence Quick-Fix Assistant**:
   - Hovering over any numeric literal (`42i32`, `0DEADBEEFhexu64`, `1T01tri`, `1A2non`, `frac32`, `tbb64`, `tfp64`) pops up a live bit/trit/nit layout & multi-base converter (including 3-valued `ERR` kleene truth tables from `12_TERNARY_NONARY.md`).
   - Instant AST quick-fixes for top newcomer traps: `0xFF` -> `0FFhexu8` (`NITPICK-LEX-003`), `if (!r.is_error && r.value > 0)` -> nested taint-safe `if` (`NITPICK-TAINT-001`), `a() ?! E1 + 1i32` -> `(a() ?! E1) + 1i32`, and bare call -> `drop` (`_?`) / `discard` (`_~`) (`NITPICK-TYPE-039`).
8. **Pane 8 — Embedded Offline Documentation & Spec Reader (`nitpick-docs` + `meta/specs`)**:
   - Bundles the entire `nitpick-docs` tree (`01_QUICK_START.md`..`12_TERNARY_NONARY.md` + `examples/01_hello`..`04_limits`) and all 22 `nitpick/meta/specs/*.md` reference manuals inside the IDE binary/package.
   - Sub-10ms offline search via SQLite FTS5 + optional local `qwen3-embedding:8b` vector search when Ollama is active.
   - Pressing `F1` on any keyword (`pick`, `relay`, `wildx`, `Rules`, `decreases`), builtin type (`trit`, `tbb64`, `OwnedFd`, `Handle<T>`), or compiler error (`NITPICK-REACH-002`) opens the exact tutorial section *and* authoritative `meta/specs/` clause side-by-side, with `[Open Example in Scratchpad]` for every bundled example.

---

## 3. Staged Debugger Integration (`npkdb` DAP Proxy & Compiler DWARF Handoff)

Because `npkc` currently emits raw LLVM 20 IR (`out.ll`) without `!DI*` DWARF records:

### 3.1 Stage 2A — Zero-Compiler-Change IR & `failsafe` Trap Debugger (`npkdb-ir-dap`)
- Wraps LLVM `20.1.8`'s `lldb-dap` binary (`~/.local/llvm-20.1.8/bin/lldb-dap`).
- **Pre-DWARF `.ll` Source Mapper**: Annotates or side-tables emitted `.ll` functions and basic blocks back to `.npk` function/statement spans, generating synthetic DWARF `.loc` directives via `llvm-mc` / debug-infuser pass on `out.ll` prior to `llc -O0` so developers can step functions and inspect local SSA slots immediately!
- **First-Chance `failsafe` Trap Breakpoint**: Automatically sets breakpoints on internal trap dispatchers in `runtime/npkrt.ll` (before `func:failsafe` exits the process), capturing the exact `Error:e` code, offending PC, and full native call stack whenever `IntOverflow`, `OutOfBounds`, `LimitViolated`, `StaleHandle`, or `?!` fires!

### 3.2 Stage 3A — Coordinated `npkc -g` DWARF v5 Spec & LLDB Synthetic Formatters
- Delivers a minimal, self-contained **Compiler Handoff Specification** (for the compiler team to implement in `nitpick/src/backend/ir/*.npk` under `-g` / `[build] debug = true`):
  1. Emit `!DICompileUnit` (`DW_LANG_lo_user + 0x4E50` `"Nitpick"`) and `!DIFile` per module in `module_graph.npk`.
  2. Emit `!DISubprogram` per lowered `func` and attach `!dbg !N` (`!DILocation`) to emitted LLVM IR instructions (simultaneously unlocking line-accurate `nikos` v2.4.0 diagnostics per roadmap `1.6.0.md`!).
  3. Emit distinct `!DICompositeType` tag names (`npk::Result<T>`, `npk::String`, `npk::List<T>`, `npk::Handle<T>`, `npk::Trit`, `npk::Tryte`, `npk::Nit`, `npk::Nyte`) so `npk_lldb_formatters.py` renders clean structured values in the IDE Variables Pane (`Ok(42i32)`, `Err(pump.EDryRun)`, `"hello" (len=5)`, `Handle<Widget>{idx=3, gen=7}`, `1T01tri (-6)`).

---

## 4. Maximal Customization & Configuration Architecture

Following the principle *"lots of customization and configuration options is much better than too few"*, every subsystem is controllable across **4 deterministic precedence layers**:
1. **Built-in Profile Defaults** (`learner`, `standard`, `formal-strict`, `compiler-hacker`).
2. **User Global Config** (`~/.config/nitpick-ide/config.toml`).
3. **Workspace Config** (`.nitpick/ide.toml` — team-shareable or gitignored) + project `nitpick.toml`.
4. **Live GUI Preferences Editor** (bi-directionally synced to `.nitpick/ide.toml` using comment-preserving `toml_edit`, never clobbering hand-written TOML comments!).

**Configurable Domains** (full reference in `examples-and-configs.toml`):
- **Toolchain Paths & Flags**: Custom `npkc`, `npkg`, `llvm-20.1.8` (`llc`, `opt`, `ld.lld`, `lldb-dap`), `z3`, and `nikos` binary paths; `--extra-picky=no-wildx` toggle; shadow-check debounce (`ms`).
- **Verification & Prover Policies**: Verify-on-type vs verify-on-save vs manual; Tier-1 & Tier-2 `rlimit` budgets and wall-clock watchdogs; per-obligation-kind enable/disable filters (all 22 kinds); brittleness probe seed count; NIKOS domain (`interval`, `octagon`, APRON) and 21-checker selection.
- **Editor, Keymaps & Themes**: VS Code, Vim/Neovim modal, Emacs, and Helix keymaps; Nitpick semantic token colorizer themes (distinguishing `wild`/`wildx` blocks with subtle hazard background tints, `$$m` mutable borrows in amber underline, `never fails` calls in crisp teal, and unelided trap operators `?!`/`!!!`/`/` in high-contrast badges); configurable inlay hints (inferred `Result<T>`, borrow durations, Z3 `rlimit` cost pills).
- **Formatter (`npkfmt`) Knobs**: Max line width (`100` default), indent width (`4`), trailing semicolon enforcement diagnostics, alignment of `=` in `struct`/`Rules` blocks, wrap policy on `requires`/`ensures`/`decreases` clauses.
- **AI Harness & MCP Security Policy**: Enable/disable inverted MCP server; socket transport (`uds_only` vs `loopback_http`); per-tool auto-approve vs prompt-every-time matrix (`read_thread`, `post_message`, `propose_diff`, `run_gated`); outbound BYO provider profiles, Ollama model routing per task (completion vs chat vs embeddings), and hard USD/token circuit breakers.
