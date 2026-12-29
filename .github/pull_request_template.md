**What this changes**


**Why**


**Verification actually run**

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --locked --workspace --all-targets -- -D warnings`
- [ ] `NITPICK_REQUIRE_TOOLS=1 cargo test --locked --workspace` (without the variable if a tool is missing)
- [ ] `npm run typecheck` and `npm test`
- [ ] `npm run verify:contracts`
- [ ] `python3 tests/e2e/run_e2e.py` and `python3 tests/e2e/stdio.py`
- [ ] `python3 -B -m unittest discover -s tests/packaging`
- [ ] Lexer parity (`scripts/check_lexer_parity.py --formatter`), if the change touches the lexer, formatter, highlighting, or analyzers
- [ ] `scripts/check_tree_sitter.py`, if the change touches the Tree-sitter grammar

List anything on the list that could not run, and why. A skipped e2e
leg (missing compiler, Z3, lldb, or Chrome) is not a pass — say which
legs skipped.

**Also**

- [ ] The change is recorded in `meta/unreleased.md`, with no version numbers bumped
- [ ] README or `docs/` updated, if behaviour they describe changed
- [ ] Authorship is credited in the commits, including AI authorship where it applies
