> Historical design material. The paths, milestones and proposed capabilities below predate Anvil. See the [project README](../README.md) and [release record](../meta/0.0.7.md) for the current tools and their limits.

Model: Neon
Date: 2026-12-20
Project: Nitpick Toolchain, Unified LSP/MCP Daemon (`nitpickd`), and Turnkey IDE (`nitpick-ide`)
Target Path: `gemini-workspace/gemini-build/ide/README.md`

# Nitpick Turnkey IDE (`nitpick-ide`) & Unified LSP/MCP Daemon (`nitpickd`) — Master Blueprint

This directory (`gemini-workspace/gemini-build/ide/`) holds the complete research synthesis, frozen Phase-0 wire contracts, Nitpick-specific safety/prover UI specifications, formatter and package-manager stub architectures, and a **56-work-package (`WP-00`..`WP-55`), 8-track zero-collision parallel execution plan** ready for local multi-agent workers (`Grok 4.7`, `Gemini 4 via agy`, `OpenAI via Codex`, `Muse via muse cli`, local `ThinkStation P920 Ollama`, and minimal high-leverage `Claude` review).

---

## 1. Package Manifest & Reading Order

| File | Purpose & Audience |
|---|---|
| [`00-RESEARCH-FINDINGS-AND-ARCHITECTURE.md`](./00-RESEARCH-FINDINGS-AND-ARCHITECTURE.md) | Verified Nitpick Cycle 1.5/1.6 compiler & ecosystem ground truth (`npkc`, `reach.npk`, `escape.npk`, `alias.npk`, `recursion.npk`, `locks.npk`, 22-kind Z3 SMT pipeline, `nikos` v2.4.0, `nitpick-docs`, and the missing DWARF `!DI*` gap), symmetric 4-option IDE architecture trade-off matrix (Code-OSS/VSCodium vs. Eclipse Theia vs. Zed/GPUI vs. Tauri v2 + Monaco/Dockview on Linux Mint + dual RTX 3090s), and 2026 provider ToS compliance analysis. |
| [`01-LSP-MCP-AND-HARNESS-WIRE-PROTOCOLS.md`](./01-LSP-MCP-AND-HARNESS-WIRE-PROTOCOLS.md) | Normative `nitpickd` architecture (Rowan red-green CST + Salsa snapshots + `npkc` shadow-dir oracle), frozen **16-Port Catalog**, 12 custom `nitpick/*` LSP 3.17 extensions, and the **Inverted AI Harness MCP `2026-07-28` + `2025-11-25` Control Plane** (16 MCP tools including bidirectional `ide.chat.*` & human-gated `propose_diff`, 6 resources, 5 prompts). |
| [`02-IDE-PANES-PROVER-DAP-DOCS-SPEC.md`](./02-IDE-PANES-PROVER-DAP-DOCS-SPEC.md) | Functional & UX specification for all **8 Nitpick-specific IDE panes** (Failsafe `REACH-002` & Trap-vs-Defer Explorer, Second-Class Borrow/Move/`wildx` Swimlanes, `limit<Rules>` & `decreases` Studio, 22-Kind Z3 Proof Cockpit + `--elide` Profiler + NIKOS SARIF View, `-O0` vs `-O2` Fuzz Lens, Lock-Hierarchy & `nbridge` Monitor, Ternary/Nonary & Taint Quick-Fix Lens, and Embedded Offline `nitpick-docs` + `meta/specs`), plus Stage-2A IR/Trap Debugger & Stage-3A `npkc -g` DWARF v5 Spec. |
| [`03-FORMATTER-SYNTAX-AND-NPKG-STUBS.md`](./03-FORMATTER-SYNTAX-AND-NPKG-STUBS.md) | Multi-layered syntax highlighting (TextMate + Tree-sitter + semantic tokens for all 170 `keywords.npk`, base-suffix numbers, `_?`/`_!`/`_~`/`_^`, and `` `&{}` `` templates), lossless Wadler–Lindig `npkfmt` formatter with token-equivalence safety gate, and forward-compatible `npkg` package manager stubs (`nitpick.toml`, capability-audited `nitpick.lock` v1, `PackageResolver` traits). |
| [`04-MASTER-PARALLEL-EXECUTION-PLAN.md`](./04-MASTER-PARALLEL-EXECUTION-PLAN.md) | Staged 6-milestone roadmap (`Stage 0`..`Stage 5`), 8 zero-overlap parallel directory tracks (`Tracks A`..`H`), **56 work packages (`WP-00`..`WP-55`)** with explicit model tier assignments, **32 Stage-B acceptance tests (`AT-01`..`AT-32`)**, 4-family adversarial audit rules, and clean descope order. |
| [`05-WORKED-EXAMPLES-AND-COMPILER-DWARF-SPEC.md`](./05-WORKED-EXAMPLES-AND-COMPILER-DWARF-SPEC.md) | End-to-end worked `.npk` module (`pump_ctrl.npk`) with exact borrow/Z3 wire outputs, `npkfmt` token-drift safety walkthrough, verbatim MCP `2026-07-28` `agy` + `codex` multi-agent HTTP traces, and the standalone Compiler Team `npkc -g` DWARF v5 + `npk_lldb_formatters.py` specification. |
| [`nitpick-ide-protocols.schema.json`](./nitpick-ide-protocols.schema.json) | Machine-checkable JSON Schema (Draft 2020-12) covering `nitpick/*` LSP payloads, Inverted Harness `ide.chat.*` MCP payloads, `nitpick.lock` v1, and `.nitpick/ide.toml`. |
| [`examples-and-configs.toml`](./examples-and-configs.toml) | Parseable TOML 1.0 reference bundle containing a complete `.nitpick/ide.toml`, extended `nitpick.toml`, `nitpick.lock` v1, and one-line MCP registration commands for `codex`, `agy`, `muse`, `claude`, and `grok`. |
| [`check_ide_plan.py`](./check_ide_plan.py) | Zero-dependency Python 3.11+ offline contract & cross-document consistency checker verifying schema metaschema rules, positive/negative wire fixtures, TOML validity, 56 work packages, zero parallel path collisions, 16-port referential integrity, 32 acceptance gates, 22 SMT kinds, and 22 system `failsafe` errors. |

---

## 2. Offline Self-Verification (Runs Today, Zero External Dependencies)

From inside `gemini-workspace/gemini-build/ide/`:

```sh
python3 -Werror -B check_ide_plan.py
```

Every revision or Contract Change Request (`CCR-NNN.md`) must pass `python3 -Werror -B check_ide_plan.py` with `0` warnings and `0` errors before dispatching parallel worker seats.
