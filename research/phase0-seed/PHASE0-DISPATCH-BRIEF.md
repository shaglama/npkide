Model: Neon
Date: 2026-12-20
Project: Nitpick Toolchain, Unified LSP/MCP Daemon (`nitpickd`), and Turnkey IDE (`nitpick-ide`)
Target Path: `gemini-workspace/gemini-build/ide/phase0-seed/PHASE0-DISPATCH-BRIEF.md`

# Phase-0 Seed Bundle & `Muse` Multi-Worker Dispatch Brief (`WP-00` through `WP-05`)

This folder (`phase0-seed/`) contains the pre-seeded workspace root manifests and frozen contract implementations so `Muse` can initialize the `nitpick-ide` repository and dispatch all six Stage-0 work packages on Day 1 without merge conflicts.

## 1. Seeded Directory Layout

```text
phase0-seed/
├── PHASE0-DISPATCH-BRIEF.md                  # This orchestration & seat-dispatch runbook
├── Cargo.toml                                # Root Rust workspace (`crates/*`, `bins/*` globs + forbid(unsafe_code))
├── rust-toolchain.toml                       # Pinned Rust 1.83.0 + rustfmt + clippy
├── package.json                              # Root Node >=24 npm workspaces (`packages/*`, `apps/*` globs)
├── tsconfig.base.json                        # Strict TypeScript compiler baseline (zero implicit any)
├── check_phase0_seeds.py                     # Offline Python 3.11+ 4-way Rust/TS/Schema/Plan parity verifier
├── crates/
│   └── nitpick-proto/
│       ├── Cargo.toml                        # Frozen Phase-0 Rust contract crate manifest
│       └── src/
│           └── lib.rs                        # All 16 dyn-compatible Port Traits, 12 LSP methods, 16 MCP tools, 22 SMT kinds, 22 failsafe errors
└── packages/
    └── nitpick-protocol-ts/
        ├── package.json                      # `@nitpick/protocol` TypeScript contract package
        ├── tsconfig.json                     # Composite strict build config
        └── index.ts                          # Exact TypeScript mirror + zero-dep runtime validators
```

## 2. Immediate Bootstrap Commands for `Muse` (After VPS/Local Sync)

```sh
# 1. Verify 4-way parity across plan docs, Draft 2020-12 schema, Rust traits, and TS contracts:
python3 -Werror -B ../check_ide_plan.py
python3 -Werror -B check_phase0_seeds.py

# 2. Initialize target repo from phase0-seed/ and copy schemas/:
mkdir -p schemas
cp ../nitpick-ide-protocols.schema.json schemas/

# 3. Compile & test the frozen Rust & TypeScript contracts on the workstation:
cargo test --workspace
npm install && npm run typecheck
```

## 3. Ready-to-Dispatch Seat Assignments (`WP-00` through `WP-05`)

1. **`WP-00` (`Muse` via `muse cli` — `TIER-S`, Immediate)**:
   - Run `cargo generate-lockfile` and `npm install --package-lock-only` on the seeded workspace root, verify `cargo clippy --workspace --all-targets -- -D warnings` and `npm run typecheck` pass with zero warnings, and commit initial commit on `main`.
2. **`WP-01` & `WP-02` Cross-Check (`Codex High` + `Gemini 4 via agy` — `TIER-H`, Parallel Day 1)**:
   - Audit `crates/nitpick-proto/src/lib.rs`, `packages/nitpick-protocol-ts/index.ts`, and `schemas/nitpick-ide-protocols.schema.json` against `01-LSP-MCP-AND-HARNESS-WIRE-PROTOCOLS.md` for any subtle edge case before freezing.
3. **`WP-03` (`Grok 4.7` or `Gemini 4 Neon via agy` — `TIER-M`, Starts Once `WP-00` Lands)**:
   - Implement `crates/nitpick-testkit/` (scripted `Mock<Port>` doubles for all 16 traits in `nitpick_proto::ports`) and `packages/nitpick-ui-mocks/` + copy 25 golden `.npk` fixtures from `nitpick-docs/examples` + negative diagnostic cases. Once `cargo test -p nitpick-testkit` passes, `Muse` tags **`v0.1.0-contracts`** and opens all 8 Parallel Tracks (`Tracks A`–`H`, `WP-06`..`WP-52`).
4. **`WP-04` (`Muse` on ThinkStation P920 Linux Mint X11 + Dual RTX 3090 — `TIER-M`, Parallel Day 1 Spike)**:
   - Build a minimal Eclipse Theia desktop shell mounting one Lumino React Canvas pane; record cold-start latency (`<1.8s` target), idle RSS, and GPU resize smoothness into `docs/decisions/Q1-ide-shell.md`.
5. **`WP-05` (`Gemini 4 via agy` or `Codex` — `TIER-M`, Parallel Day 1 Spike)**:
   - Benchmark `npkc --reach --dump-refs --obligations` over a tmpfs shadow directory on both a 300-line `.npk` module and the self-hosted `nitpick/src/` tree; record optimal `shadow_debounce_ms` in `docs/decisions/Q2-npkc-shadow.md`.
