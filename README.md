# npkide — Nitpick IDE (*Anvil*) & `nitpickd`

Turnkey desktop/web IDE (**Anvil**) and unified language/verification daemon (**`nitpickd`**) for the [Nitpick](https://github.com/shaglama/nitpick) programming language (`.npk`).

## What's Included

- **`nitpickd`**: Unified daemon serving:
  - **LSP 3.17** plus 12 `nitpick/*` safety and verification extensions
  - **MCP `2026-07-28`** (with `2025-11-25` compatibility) zero-trust loopback server with 16 tools, 6 resources, 5 prompts, bearer auth, Origin validation, and human-gated diff approval
  - **Static & verification engines**: lossless Rowan CST (`nitpick-syntax`), `ItemTree` + BLAKE3 interface hashing (`nitpick-hir`), `nitpick.lock` v1 (`nitpick-pkg`), isolated `npkc` shadow compiler oracle (`nitpick-oracle`), `REACH-001..004` failsafe DAG (`nitpick-failsafe`), borrow/W^X modeling (`nitpick-borrow`), limit interval checks (`nitpick-limits`), Z3 solver cockpit (`nitpick-z3`), NIKOS SARIF adapter (`nitpick-nikos`), `-O0` vs `-O2` LLVM IR differential runner (`nitpick-diffopt`), and embedded SQLite FTS5 offline docs (`nitpick-docs-index`)
  - **Static UI hosting & Workbench IPC** (`/api/workbench/*`) for *Anvil*
- **Anvil (`apps/nitpick-ide`)**: Vite 6 + React 19 + Monaco Editor 0.58 (170-keyword Monarch tokenizer, 3 themes) + `dockview-react` 8.11 (3 layout presets) + 9 diagnostic views (`@nitpick/ui-views`), usable in a browser via `nitpickd --serve-ui` or in Electron.
- **`npkfmt`**: Lossless Nitpick source formatter gated by token-equivalence and idempotence checks (`// npkfmt: off` / `// npkfmt: on`).
- **`npkdb`**: DAP adapter / wrapper over `lldb-dap-20` with `npk_failsafe` trap breakpoints and balanced-ternary LLDB formatters (`tools/lldb/npk_lldb_formatters.py`).
- **`nitpick-mcp-stdio`**: Stdio-to-loopback-HTTP MCP proxy and client config generator (`agy`, `codex`, `muse`, `claude`, `grok`).
- **Editor integrations**: VS Code / Open-VSX extension (`packages/nitpick-vscode`, packaged as `.vsix`), Neovim Lua plugin (`editors/neovim-nitpick`), TextMate and Tree-sitter grammars (`grammars/`), and 6 guided onboarding lessons (`packaging/onboarding/`).

## Quick Start (Release Tarball)

Extract `npkide-<version>-linux-x86_64.tar.gz` and run:

```bash
cd npkide-<version>-linux-x86_64

# 1. Check host toolchain (npkc, LLVM, Z3, lldb-dap-20, Ollama, optional ikos-analyzer)
./bin/nitpickd --doctor

# 2. Launch Anvil in your browser
./bin/anvil --port 4317 --workspace /path/to/your/nitpick/project
# Open http://127.0.0.1:4317

# 3. Format a .npk file
./bin/npkfmt path/to/file.npk

# 4. Generate MCP config for an external AI harness (agy, codex, muse, claude, grok)
./bin/nitpick-mcp-stdio print-config --client agy
```

To run `nitpickd` as an LSP server directly:

```bash
./bin/nitpickd --lsp
```

## Building from Source

Prerequisites: Rust stable (with `rustfmt` and `clippy`), Node.js >= 24, npm >= 10, Python 3.11+. Optional runtime tools probed by `nitpickd --doctor`: `npkc`, `npkrt.o`, LLVM (`llc`, `opt`, `ld.lld`, `lldb`, `lldb-dap-20`), `z3`, `ollama`.

```bash
# Build Rust release binaries (nitpickd, npkfmt, nitpick-mcp-stdio, npkdb)
cargo build --release --workspace

# Install dependencies and build TypeScript packages & Anvil web bundle
npm ci
npm run build

# Verify contracts, lints, tests, and live E2E suite
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
npm run typecheck && npm test && npm run verify:contracts
python3 tests/e2e/run_e2e.py

# Package release artifacts into release/v<version>/
python3 scripts/package_release.py
```

## Editor Integrations

- **VS Code / Open-VSX**: Install `nitpick-vscode-<version>.vsix` via `code --install-extension nitpick-vscode-<version>.vsix`.
- **Neovim**: Extract `neovim-nitpick-<version>.tar.gz` into your Neovim plugin manager / runtimepath.
- **Electron Desktop Shell**: Run `npm run start:electron -w @nitpick/ide` (prefers `NITPICKD_BIN`, then `target/release/nitpickd`, `target/debug/nitpickd`, or `nitpickd` on `PATH`).

## Architecture & Decisions

- [Q1 — IDE Shell Decision (`docs/decisions/Q1-ide-shell.md`)](docs/decisions/Q1-ide-shell.md): Why *Anvil* uses Electron + Vite + React 19 + Monaco + `dockview-react` + localhost HTTP/WS mode instead of Eclipse Theia.
- [Q2 — `npkc` Shadow Oracle Budgets (`docs/decisions/Q2-npkc-shadow.md`)](docs/decisions/Q2-npkc-shadow.md): Empirical `npkc` flag latencies and Tier-2 vs Tier-3 debouncing strategy.
- [DWARF v5 Compiler Handoff (`docs/compiler-handoffs/DWARF-V5-SPEC.md`)](docs/compiler-handoffs/DWARF-V5-SPEC.md): Debug info specification for `npkc` and `npkdb`.
- Blueprint & research specs are archived intact under [`research/`](research/).

## License

Apache-2.0 — see [LICENSE](LICENSE).
