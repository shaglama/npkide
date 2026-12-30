# Contributing to Anvil

Anvil is a local IDE for the [Nitpick](https://github.com/alternative-intelligence-cp/nitpick)
programming language: compiler diagnostics, Z3 verification, a language
server and daemon (`nitpickd`), a workbench, and VS Code and Neovim
integrations. It is licensed under the [Apache License, Version
2.0](LICENSE), and contributions are made under the same license.

This file is the short version. The README's "Build from source" and
"Verify a checkout" sections are the canonical build and check lists;
when the two disagree, the README wins and this file wants a fix.

## Before you start

- For anything larger than a small fix, open an issue first and say
  what you mean to change. It is cheaper to settle the shape of a
  change before the code exists.
- If the change you want is to the Nitpick language or the compiler
  itself, it belongs in the
  [nitpick repository](https://github.com/alternative-intelligence-cp/nitpick),
  not here. Where Anvil is blocked on compiler behaviour, the pattern
  in this repo is a written handoff under `docs/compiler-handoffs/`.

## Prerequisites

A recent stable Rust toolchain (the repo's `rust-toolchain.toml` pins
the channel and components), a C compiler, Node.js 24 or newer,
npm 10 or newer, and Python 3.11 or newer, on Linux. The full build:

```sh
cargo build --locked --workspace
npm ci
npm run build
```

## Verify your change

Build first, then run the checks before opening a pull request. CI
runs the same list without the compiler, and once more with it, the
browser suites and both editors.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
NITPICK_REQUIRE_TOOLS=1 cargo test --locked --workspace
npm run typecheck
npm test
npm run verify:contracts
python3 tests/e2e/run_e2e.py
python3 tests/e2e/stdio.py
npm run test:browser
python3 -B -m unittest discover -s tests/packaging
```

`NITPICK_REQUIRE_TOOLS=1` fails a Rust test whose tool (the compiler,
Z3 or lldb) is not installed. Leave it out if you do not have them all,
and the test prints a `SKIPPED` line and passes instead.

The e2e and editor suites skip the legs whose tools are not installed,
and say so in their output, unless the same variable is set; a skip is
not a pass. `nitpickd --doctor` reports what it can find.

If your change touches the lexer, the formatter, highlighting, or
anything else that stands on `crates/nitpick-syntax`, also run the
lexer parity check. It holds the editor's lexer to the compiler's own,
token by token, and needs a checkout of the compiler repository
alongside this one (or passed with `--nitpick`), with `npkc` built:

```sh
cargo build --locked -p nitpick-syntax --example lexdump
python3 scripts/check_lexer_parity.py --formatter
```

If it touches the Tree-sitter grammar, run
`python3 scripts/check_tree_sitter.py --write` and commit the parser it
writes. It needs the `tree-sitter` command in the version the script
names.

## House rules

- **A defect fix starts from a reproduction.** Show the wrong
  behaviour first (a failing test is the usual form), then fix it,
  then show the test passing. A fix without a reproduction is a guess.
- **Tests land with the change.** New behaviour comes with tests for
  it; a behaviour change updates the tests that pinned the old one.
- **Format and lint are not optional.** `cargo fmt --check` and
  clippy with `-D warnings` are clean on main and stay that way.
- **Record the change in `meta/unreleased.md`.** Do not bump version
  numbers: versions are taken when a release is cut, and the notes
  accumulate in `meta/unreleased.md` until then. Each release folds the
  file into its own note and removes it, so if it is not there, start it.
- **Docs move with behaviour.** If a change alters something the
  README or `docs/` describes, update the description in the same
  change.
- **Credit whoever did the work.** This repository's history credits
  its authors and co-authors — human and AI alike — in commit
  trailers, and contributions are expected to keep that up: say who
  did the work, including the model and tooling when an AI did some
  or all of it.

## Pull requests

Keep a pull request to one change. Say what the change does and why,
and list the verification you actually ran (the pull request template
has the checklist). If a check could not run, say which and why,
rather than leaving it out.

## Reporting bugs

Use the bug report template. The details that make a report fixable:
the Anvil version or commit, the component (workbench, `nitpickd`,
an analyzer, an editor integration, `npkfmt`, `npkdb`), the operating
system, and the smallest `.npk` file or steps that reproduce it.
