# Q2 — `npkc` Shadow-Dir Latency & Wire Format Spike (`WP-05`)

> Historical measurements and proposals. [Section 4](#4-analysis-and-verification-in-008) describes the 0.0.8 implementation.

- **Date**: 2026-12-20
- **Compiler Binary**: `../nitpick/build/npkc` (unmodified, run strictly in temporary `/tmp/npk-*-spike-*` directories with automatic cleanup).
- **CLI Usage (exact output)**:
  ```text
  usage: npkc <root.npk> [-o out.ll] [--obligations DIR] [--elide nitpick.obligations] [--dump-refs FILE] [--reach FILE] [--extra-picky=no-wildx]
  ```
  *(Note: `--help` is rejected with `unknown argument: --help`.)*

## 1. Empirical Latency Measurements

| Input | Flags | Exit Code | Elapsed (ms) | Notes |
|---|---|---:|---:|---|
| `lex_err.npk` (intentional `0xFF`) | `-o out.ll` | `1` | `50 ms` | Fails fast in lexer. |
| `reach_err.npk` (`raw` on fallible fn) | `-o out.ll` | `1` | `109 ms` | Fails in type checker. |
| `reach_err2.npk` (missing `EBoom` arm) | `-o out.ll` | `1` | `178 ms` | Fails in reachability checker. |
| `01_hello/hello.npk` | `-o out.ll` | `0` | `274–276 ms` | Plain IR emission. |
| `01_hello/hello.npk` | `-o out.ll --reach` | `0` | `282 ms` | `+6 ms` overhead over plain! |
| `01_hello/hello.npk` | `-o out.ll --dump-refs` | `0` | `282 ms` | `+6 ms` overhead over plain! |
| `01_hello/hello.npk` | `-o out.ll --obligations` | `0` | `3651 ms` | **`+3375 ms` overhead** (dominant cost!). |
| `01_hello/hello.npk` (3 runs) | `-o out.ll --reach --dump-refs --obligations` | `0` | `3838 / 3681 / 3668 ms` | Consistent `~3.7 s`. |
| `tests/verify/divz_literal.npk` | `-o out.ll --obligations --reach --dump-refs` | `0` | `3689 ms` | Same `~3.7 s` baseline regardless of small module size. |
| `nitpick/src/npkc.npk` (self-hosted compiler) | `-o out.ll --reach --dump-refs` | `124` (timeout) | `>30046 ms` | Exceeded 30 s timeout; needs background-only / cancellable execution. |

## 2. Verbatim Captured Output Formats

### 2.1 `stderr` Diagnostics (single line per error)
```text
NITPICK-LEX-003 lex_err.npk:3:15: digit is not valid for this base
NITPICK-TYPE-042 reach_err.npk:5:15: `raw` is licensed only by a `never fails` callee (D-163): declare the callee `never fails` if it cannot fail, or handle the error — `relay` it, `?|` a default, or `?!` a trap code
NITPICK-REACH-002 reach_err2.npk:10:5: `failsafe` does not name `reach_err2.EBoom`, which can reach it (D-179): add the arm — `(*)` counts for nothing here, so a new failure mode is always acknowledged before the program compiles again
```
Format regex: `^(NITPICK-[A-Z]+-\d+)\s+([^:]+):(\d+):(\d+):\s+(.*)$` (also handle optional warning/note lines cleanly).

### 2.2 `--reach <file>` Output
```text
the identities `failsafe` must name (D-179), by the arm's spelling -- `bare` is `(Name)`, a module is `(module.Name)`:
hello: E9
bare: Unreachable HeapOom HeapBadRequest WildLeak StackExhausted MachineFault
```
Each non-header line is `<scope>: <space-separated error names>`, where `bare` holds built-in system errors and `<module>` holds module-qualified errors (`module.Name`).

### 2.3 `--dump-refs <file>` Output (`1061` lines for `hello.npk`, includes prelude functions at file idx `0`)
```text
FN 2063 list_remove 0:2395:1
  SUM pass=1
  LOAD 1
  FLOW j=0 pass=1
  MUT k=0 f460 f459/x
FN 2071 main 1:3:1
  SUM pass=0
FN 2074 failsafe 1:11:1
  SUM pass=0
REF stmt=2257 0:1594:9 ptr=0
    PASS read root=wsrc place=0:1594:42 rel= full=
    DIRECT root=wsrc place=0:1594:51 rel= full=f153
```
Record types observed: `FN <id> <name> <file_idx>:<line>:<col>`, indented `SUM`, `LOAD`, `FLOW`, `MUT`, and `REF stmt=<id> <file_idx>:<line>:<col> ptr=<0|1>` with indented `PASS` / `DIRECT` entries (`root=`, `place=`, `rel=`, `full=`).

### 2.4 `--obligations <dir>` Output
Files emitted: `index.txt`, `rows.txt`, and `NNNN.smt2` (`0001.smt2`, `0002.smt2`, ...).

**`index.txt`** (5 TSV columns: `file_num`, `fn_symbol`, `smt_check_count`, `col3`, `col4`):
```text
0001	@main	7	0	0
0002	@npk_failsafe	13	0	0
```

**`rows.txt`** (12 TSV columns: `file_num`, `obl_idx`, `kind`, `sha256`, `tier_or_checker`, `fn_symbol`, `file_idx:byte_off`, `origin`, `span_id`, `flag`, `sort`, `extra`):
```text
0001	1	div-zero	824afddf17b6e2d3d46025ff1a628ae30f2ab29ee371fc83b574c48c922da85a	1	@main	0:6381	guard	6381	1	int	0
0002	1	exhaustive	21da854a0df3d61ef45f34d0211960acae5045ad5ec45fd7465da90e1e524379	c	@npk_failsafe	1:2915	guard	2915	0	-	0
```
*(Notice: column 7 is `<file_idx>:<byte_offset>`, NOT line:col; the `.smt2` comment header lines DO contain `<line>:<col>`!)*

**`0001.smt2`** (header comments + incremental `(push)/(assert)/(check-sat)/(pop)`):
```smt2
; @npk_failsafe
; o1 exhaustive 21da854a0df3d61ef45f34d0211960acae5045ad5ec45fd7465da90e1e524379 12:5 checker
; o2 failsafe-post 1bd65589e4834f77fbc8037cea5dc0b1db6ca0d74adf346aa52dda159326514a 13:28
; checks 9
(set-logic QF_LIA)
(push)
(assert (! (not (> 9 0)) :named o2))
(check-sat)
(pop)
```

## 3. Recommended Daemon Defaults (`nitpickd` Track B/C)

1. **Split Tier-2 vs Tier-3 `npkc` invocations**:
   - **Tier 2 (live edit / debounced check)**: invoke `npkc <entry> -o <shadow>/out.ll --reach <shadow>/reach.txt --dump-refs <shadow>/refs.txt` — only **~282 ms** on small modules (`+12 ms` over plain compile). Default **`shadow_debounce_ms = 350`** (`500 ms` on workspaces > 10 modules).
   - **Tier 3 (on-save / explicit verify)**: invoke `--obligations <shadow>/smt` separately (`~3.7 s` baseline on small modules) so live diagnostics, failsafe arms, and borrow refs never block behind SMT emission.
2. **Large-project guardrails**: default subprocess timeout `30 s` for Tier-2 (configurable) and `120 s` for Tier-3/self-hosted builds, with `$/cancelRequest` process-group kill.
3. **Zero working-tree mutation**: copy/symlink project sources into a temp shadow directory and overlay unsaved buffers before spawning `npkc`; verified `../nitpick` and `../nitpick-docs` remain untouched.

## 4. Analysis and verification in 0.0.8

**Analyze** and **Verify Z3** are explicit actions. Anvil sends the active `content` and a `moduleDrafts` map of workspace-relative Nitpick paths to text. The daemon validates paths and overlays these files only in the temporary workspace for the request. The active entry wins. The combined JSON body limit for this route is 16 MiB. A failed compile preserves diagnostics and any usable reachability. Coverage stays unavailable if the compiler stopped before reporting reachable errors.

After a successful compile the daemon requires valid `reach.txt` and nonempty `refs.txt`. For verification it matches five-column `index.txt` entries to twelve-column `rows.txt` records, each script's obligation site comments and the actual count of `check-sat` commands. A missing site, malformed hash or mismatched identity fails the analysis. Checker (`c`) and unencoded (`0`) rows consume no solver results. The mixed verification fixture exercises 68 rows, including three of each kind.

A workbench client can POST `/api/workbench/analyze` with `runObligations: true` and `proofTier: 1` or `2`. Once compilation finishes it receives `proofJobId` and initial `proofStatus`. Use GET on `/api/workbench/proof/{id}` to follow the job or DELETE to cancel it. Only the solver phase can be cancelled this way. Two jobs may run concurrently, and verdicts are persisted across restarts in `z3_cache.sqlite3` (keyed by tier and query hash). Since 0.1.0 that file is in the user's state folder, `$XDG_STATE_HOME/nitpick-ide/`, and one that a project ships is never read; 0.0.8 kept it in the project's `.nitpick/state/`. For `open` (`sat`) rows in batch verification, the daemon runs a targeted `(get-model)` query to extract concrete counterexample bindings and exposes `/api/workbench/proof/repro` to synthesize an `npkc`-compilable Nitpick reproducer harness. The stdio LSP server bounds concurrent background `npkc` checks with a 2-slot `CompilePermitPool`. Omitting `proofTier` keeps the synchronous response. MCP verification also waits for results.
