# Unreleased — post-0.0.8 bug-hunt round

Muse Wonder 1.0 is a coauthor of this round.

A bug-hunt pass over the 0.0.8 tree (head `98b367f`), in the shape of the
prior rounds: reproduce first, fix minimally, test the fix by exercising
it. No version was taken and nothing was released. No feature was added:
the two defects below were the round's yield, and a half-landed feature
would not have served the tree better than these fixes.

## Limit subsumption no longer fabricates counterexamples

`check_rule_subsumption` named a counterexample from the interval hulls
alone. When `sub`'s hull witness was excluded by one of `sub`'s own
clauses, the witness was reported anyway — a value that is not in `sub`
at all, presented as proof that `sub ⊄ super`. For
`sub = { $ >= 5i32, $ <= 6i32, $ != 6i32 }` (the set {5}) against
`super = [0, 5]`, the check answered NOT SUBSUMED with counterexample
`6i32`; the true answer is SUBSUMED. The sparse-witness direction was
wrong as well: with hulls equal, a witness far from every bound (the
single multiple of 99991 in [5, 100000], excluded by `super`) was missed
and the pair reported subsumed.

A counterexample is now only ever a value verified against both rules
(`eval(sub, v) == true`, `eval(super, v) == false`). Every value
satisfying `sub` lies in its interval hull, so a hull at most 100,000
wide is searched whole and decides the question; a wider or open hull
keeps the previous candidate search, extended with windows at both hull
ends and around the hull witness. When the hulls disagree and no
verified witness exists in the searched values, the check now errors
("cannot decide") instead of naming an unverified value, and an unknown
rule name is an error instead of the fabricated counterexample
`unknown_rule` (reachable through LSP `nitpick/evaluateRule`).

## Package blast radius reads literals by value

`nitpick-pkg` read integer literals with hand-rolled digit scans that
disagree with the compiler — and with `nitpick_syntax::int_literal`,
the workspace's one reader of literal values. A balanced literal with a
leading zero (`0T0t` is -3, `0A0n` is -9) was misread as zero, so
`x / 0T0t` added a spurious `DivByZero` to the package's conditional
traps, and a hex lock level (`acquires 0FFhex`, 255) was recorded as
level 0. Both readers now delegate to `int_literal`: divisors are
judged by value (a literal the compiler refuses proves nothing, so the
trap is still reported), and lock levels are the literal's value where
it fits in `u16`.

## Verification

- `cargo fmt --all -- --check` and
  `cargo clippy --locked --workspace --all-targets -- -D warnings`:
  clean.
- `cargo test --locked --workspace --no-fail-fast`: all suites pass
  except the two host limits below. New regression tests:
  `subsumption_reports_only_verified_counterexamples` (limits) and
  `balanced_and_hex_literals_are_read_by_value` (pkg, with a literal
  zero divisor as control). Each was observed failing on the pre-fix
  code and passing with the fix.
- `npm run build`, `npm run typecheck`, `npm test` (29 tests) and
  `npm run verify:contracts`: clean.
- `python3 tools/lldb/npk_lldb_formatters.py --self-test`: passed.
- `python3 -B scripts/check_lexer_parity.py --formatter` against
  `npkc` (`934cb5c2`): 3,711 files compared (12,265,154 tokens and
  73 lexical diagnostics from the compiler), 0 differ; formatter
  checked on 3,486 files — the baseline's figures, unchanged.
- `tests/e2e/run_e2e.py` and `tests/e2e/stdio.py` against the debug
  binaries: passed, with the same skips as the baseline on this host
  (no `z3`; the trap leg needs the compiler/LLDB toolchain serving).

## What could not be run on this host

- `nitpick-dap`'s `real_trap_reports_the_call_chain` fails because the
  LLVM prefix's `lldb` cannot load `libpython3.10.so.1.0` — the known
  baseline environment failure, unchanged.
- `nitpick-fmt`'s `formats_all_25_golden_fixtures_idempotently_and_fast`
  asserts each fixture formats in under 30 ms in a debug build.
  `04_whole_grammar.npk` sits on that threshold on this shared host and
  the test passes and fails intermittently under load (observed both
  ways on the untouched tree and with this round's changes, which do
  not touch `nitpick-fmt` or its dependency graph). Recorded, not
  adjusted.
- Legs needing `z3`, `lldb`/`lldb-dap`, `nvim`, `electron` or IKOS
  cannot run here (absent from the host).

## Observed, not fixed

- `ide.workbench.open_location` (MCP) truncates `line`/`col` with
  `as u32`, so a value above `u32::MAX` wraps to a small line instead
  of clamping; the neighbouring buffer-read tool already uses
  `usize::try_from`.
- `/api/workbench/format` accepts any `u32` as `maxWidth`, bypassing
  the 60..=200 range the settings layers enforce; the formatter
  degrades (contracts always break) rather than failing.
- A `NITPICKD_UI_TOKEN` pinned to the MCP bearer's exact value is
  accepted, collapsing the deliberate workbench/MCP secret separation
  for an operator who pins it so; random tokens are regenerated when
  they collide. The pin is operator-controlled, so this is recorded
  rather than changed.
- Subsumption beyond the searched windows (hulls wider than 100,000,
  or open hulls) remains a bounded search: within the windows it never
  fabricates a witness, and outside them the hull-disagreement case now
  errors instead of guessing.
