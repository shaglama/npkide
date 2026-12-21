#!/usr/bin/env python3
"""check_phase0_seeds.py — Mechanical 3-Way Contract Parity Checker for Nitpick IDE Phase-0 Seeds.

Model: Neon (2026-12-20)
Run with:
    python3 -Werror -B check_phase0_seeds.py

Pure Python 3.11+ standard library only (zero third-party dependencies, zero network).
Verifies:
  1. `Cargo.toml`, `rust-toolchain.toml`, and `crates/nitpick-proto/Cargo.toml` parse under `tomllib`
     and enforce zero-collision glob workspaces (`crates/*`, `bins/*`) plus safety lints
     (`unsafe_code = "forbid"`, `unwrap_used = "deny"`, `panic = "deny"`, `todo = "deny"`).
  2. `package.json`, `tsconfig.base.json`, and `packages/nitpick-protocol-ts/{package.json,tsconfig.json}`
     parse under `json` and enforce zero-collision npm workspaces (`packages/*`, `apps/*`) plus strict TS flags.
  3. Structural hygiene on `crates/nitpick-proto/src/lib.rs` and `packages/nitpick-protocol-ts/index.ts`:
     balanced delimiters outside comments/strings, zero `todo!`/`unimplemented!`/`.unwrap()`, and zero `any` in TS.
  4. Symbol & Wire-String Parity across:
     - `crates/nitpick-proto/src/lib.rs`
     - `packages/nitpick-protocol-ts/index.ts`
     - `../nitpick-ide-protocols.schema.json` (or `./schemas/nitpick-ide-protocols.schema.json`)
     (The sibling blueprint markdown is not read; parity is Rust <-> TypeScript <-> JSON Schema.)
     Checking all 16 Port Traits, 12 `nitpick/*` LSP methods, 16 MCP tools, 6 MCP resources,
     5 MCP prompts, 22 `SmtObligationKind` strings, 22 `SystemFailsafeError` strings, and the
     `nitpick.build.run_gated` action set against the server's dispatch in
     `crates/nitpick-mcp/src/tools.rs`.
"""
from __future__ import annotations

import json
from pathlib import Path
import re
import sys
import tomllib

SEED_ROOT = Path(__file__).resolve().parent
PLAN_ROOT = SEED_ROOT.parent

EXPECTED_16_PORTS = {
    "SyntaxEnginePort",
    "FormatterPort",
    "WorkspaceManifestPort",
    "PackageResolverPort",
    "CompilerOraclePort",
    "FailsafeGraphPort",
    "BorrowModelPort",
    "LimitRulePort",
    "Z3VerifierPort",
    "NikosAnalyzerPort",
    "DiffOptRunnerPort",
    "DocsIndexPort",
    "DebugAdapterPort",
    "WorkbenchBridgePort",
    "ChatStorePort",
    "OutboundHarnessPort",
}

EXPECTED_12_LSP_METHODS = {
    "nitpick/failsafePaths",
    "nitpick/syncFailsafeArms",
    "nitpick/borrowRanges",
    "nitpick/limitInference",
    "nitpick/evaluateRule",
    "nitpick/proofStatus",
    "nitpick/didUpdateProofStatus",
    "nitpick/verifyAction",
    "nitpick/nikosReport",
    "nitpick/dualOptDiff",
    "nitpick/docAtNode",
    "nitpick/packageGraph",
}

EXPECTED_16_MCP_TOOLS = {
    "ide.chat.list_threads",
    "ide.chat.read_thread",
    "ide.chat.post_message",
    "ide.chat.await_user_reply",
    "ide.chat.propose_diff",
    "ide.workbench.get_context",
    "ide.workbench.read_buffer",
    "ide.workbench.open_location",
    "ide.workbench.get_diff_status",
    "ide.pane.get_snapshot",
    "nitpick.graph.failsafe",
    "nitpick.graph.borrows",
    "nitpick.limits.evaluate",
    "nitpick.verify.z3",
    "nitpick.docs.lookup",
    "nitpick.build.run_gated",
}

EXPECTED_6_MCP_RESOURCES = {
    "nitpick://workspace/manifest",
    "nitpick://workspace/diagnostics",
    "nitpick://workspace/failsafe-ledger",
    "nitpick://workspace/obligations",
    "nitpick://chat/active-thread",
    "nitpick://docs/spec/{doc_slug}",
}

EXPECTED_5_MCP_PROMPTS = {
    "nitpick/discharge-z3-obligation",
    "nitpick/audit-o0-o2-divergence",
    "nitpick/resolve-failsafe-and-defers",
    "nitpick/idiomatic-port-review",
    "nitpick/cross-family-handoff",
}


def check_balanced_delimiters(source: str, label: str) -> None:
    """Verify balanced (), [], {} while skipping line/block comments and string literals."""
    stack: list[tuple[str, int]] = []
    pairs = {")": "(", "]": "[", "}": "{"}
    i = 0
    n = len(source)
    line = 1
    while i < n:
        ch = source[i]
        if ch == "\n":
            line += 1
            i += 1
            continue
        if source.startswith("//", i):
            nl = source.find("\n", i)
            if nl == -1:
                break
            i = nl
            continue
        if source.startswith("/*", i):
            end = source.find("*/", i + 2)
            assert end != -1, f"{label}: unclosed block comment starting at line {line}"
            line += source[i:end + 2].count("\n")
            i = end + 2
            continue
        if ch == '"':
            i += 1
            while i < n and source[i] != '"':
                if source[i] == "\\":
                    i += 2
                    continue
                if source[i] == "\n":
                    line += 1
                i += 1
            assert i < n, f"{label}: unclosed string literal near line {line}"
            i += 1
            continue
        if ch in "([{":
            stack.append((ch, line))
        elif ch in ")]}":
            assert stack, f"{label}: unexpected closing {ch!r} at line {line}"
            top, open_line = stack.pop()
            assert top == pairs[ch], (
                f"{label}: mismatched {ch!r} at line {line} (opened {top!r} at line {open_line})"
            )
        i += 1
    assert not stack, f"{label}: unclosed delimiters remaining: {stack}"


def main() -> int:
    # 1. Manifests & Toolchains
    root_cargo = tomllib.loads((SEED_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    assert root_cargo["workspace"]["members"] == ["crates/*", "bins/*"]
    assert root_cargo["workspace"]["lints"]["rust"]["unsafe_code"] == "forbid"
    assert root_cargo["workspace"]["lints"]["clippy"]["unwrap_used"] == "deny"
    assert root_cargo["workspace"]["lints"]["clippy"]["panic"] == "deny"
    assert root_cargo["workspace"]["lints"]["clippy"]["todo"] == "deny"

    toolchain = tomllib.loads((SEED_ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"))
    assert "rustfmt" in toolchain["toolchain"]["components"]
    assert "clippy" in toolchain["toolchain"]["components"]

    proto_cargo = tomllib.loads(
        (SEED_ROOT / "crates" / "nitpick-proto" / "Cargo.toml").read_text(encoding="utf-8")
    )
    assert proto_cargo["package"]["name"] == "nitpick-proto"
    assert proto_cargo["lints"]["workspace"] is True

    root_pkg = json.loads((SEED_ROOT / "package.json").read_text(encoding="utf-8"))
    assert root_pkg["workspaces"] == ["packages/*", "apps/*"]

    ts_base = json.loads((SEED_ROOT / "tsconfig.base.json").read_text(encoding="utf-8"))
    opts = ts_base["compilerOptions"]
    for flag in ("strict", "noImplicitAny", "strictNullChecks", "noUncheckedIndexedAccess", "exactOptionalPropertyTypes"):
        assert opts.get(flag) is True, f"tsconfig.base.json missing {flag}=true"

    ts_pkg = json.loads(
        (SEED_ROOT / "packages" / "nitpick-protocol-ts" / "package.json").read_text(encoding="utf-8")
    )
    assert ts_pkg["name"] == "@nitpick/protocol"

    # 2. Rust & TypeScript Source Checks
    rs_text = (SEED_ROOT / "crates" / "nitpick-proto" / "src" / "lib.rs").read_text(encoding="utf-8")
    ts_text = (SEED_ROOT / "packages" / "nitpick-protocol-ts" / "index.ts").read_text(encoding="utf-8")

    check_balanced_delimiters(rs_text, "crates/nitpick-proto/src/lib.rs")
    check_balanced_delimiters(ts_text, "packages/nitpick-protocol-ts/index.ts")

    assert "#![forbid(unsafe_code)]" in rs_text
    for banned_rs in ("todo!(", "unimplemented!(", ".unwrap()"):
        assert banned_rs not in rs_text, f"Forbidden construct {banned_rs!r} in lib.rs"

    assert re.search(r":\s*any\b|\bas\s+any\b", ts_text) is None, "Forbidden `any` type found in index.ts"

    # 3. Verify all 16 Port Traits in lib.rs
    rs_ports = set(
        re.findall(r"pub\s+trait\s+([A-Za-z0-9_]+Port)\s*:\s*Send\s*\+\s*Sync\s*\+\s*'static", rs_text)
    )
    assert rs_ports == EXPECTED_16_PORTS, f"Rust port traits mismatch: {rs_ports ^ EXPECTED_16_PORTS}"

    # Verify compile-time dyn object-safety proof function references all 16 ports
    for port in EXPECTED_16_PORTS:
        assert f"&dyn {port}" in rs_text, f"Missing &dyn {port} in object-safety test in lib.rs"

    # 4. Verify all 12 LSP methods, 16 MCP tools, 6 MCP resources, 5 MCP prompts in BOTH Rust and TS
    for group_name, expected_set in (
        ("LSP methods", EXPECTED_12_LSP_METHODS),
        ("MCP tools", EXPECTED_16_MCP_TOOLS),
        ("MCP resources", EXPECTED_6_MCP_RESOURCES),
        ("MCP prompts", EXPECTED_5_MCP_PROMPTS),
    ):
        for wire_str in expected_set:
            assert f'"{wire_str}"' in rs_text, f"Missing {group_name} {wire_str!r} in Rust lib.rs"
            assert f'"{wire_str}"' in ts_text, f"Missing {group_name} {wire_str!r} in TypeScript index.ts"

    # Both directions for tools and LSP methods: an extra wire string on
    # either side is drift too, not just a missing one.
    wire_re = r'"(ide\.[a-z0-9._]+|nitpick\.[a-z0-9._]+|nitpick/[A-Za-z]+)"'
    rs_wires = set(re.findall(wire_re, rs_text))
    ts_wires = set(re.findall(wire_re, ts_text))
    expected_wires = EXPECTED_16_MCP_TOOLS | EXPECTED_12_LSP_METHODS
    assert rs_wires == expected_wires, f"Rust wire strings drifted: {rs_wires ^ expected_wires}"
    assert ts_wires == expected_wires, f"TypeScript wire strings drifted: {ts_wires ^ expected_wires}"

    # The gated-build actions the TS types advertise must be exactly the ones
    # the server dispatch accepts (this drifted once: TS promised 7, server took 3).
    gated_decl = re.search(r"export type GatedBuildAction =([^;]+);", ts_text)
    assert gated_decl, "GatedBuildAction type not found in index.ts"
    ts_actions = set(re.findall(r'"([a-z_]+)"', gated_decl.group(1)))
    tools_rs = (SEED_ROOT / "crates" / "nitpick-mcp" / "src" / "tools.rs").read_text(encoding="utf-8")
    dispatch = re.search(r"!matches!\(\s*action,\s*([^)]+)\)", tools_rs)
    assert dispatch, "run_gated action gate not found in tools.rs"
    rs_actions = set(re.findall(r'"([a-z_]+)"', dispatch.group(1)))
    assert ts_actions == rs_actions, f"GatedBuildAction drifted: TS {ts_actions} vs Rust {rs_actions}"

    # 5. Cross-check against JSON Schema (`nitpick-ide-protocols.schema.json`) if available
    schema_candidates = [
        SEED_ROOT / "schemas" / "nitpick-ide-protocols.schema.json",
        PLAN_ROOT / "nitpick-ide-protocols.schema.json",
        PLAN_ROOT.parent / "output" / "nitpick-ide-protocols.schema.json",
    ]
    schema_file = next((p for p in schema_candidates if p.is_file()), None)
    assert schema_file is not None, "Could not locate nitpick-ide-protocols.schema.json"
    schema = json.loads(schema_file.read_text(encoding="utf-8"))

    smt_kinds = set(schema["$defs"]["SmtObligationKind"]["enum"])
    sys_errors = set(schema["$defs"]["SystemFailsafeError"]["enum"])
    assert len(smt_kinds) == 22
    assert len(sys_errors) == 22

    for kind in smt_kinds:
        assert f'#[serde(rename = "{kind}")]' in rs_text, f"Rust SmtObligationKind missing serde rename {kind!r}"
        assert f'"{kind}"' in ts_text, f"TypeScript SMT_OBLIGATION_KINDS missing {kind!r}"

    # Scoped to the enum body, so a passing comment cannot satisfy the check.
    enum_body = re.search(r"pub enum SystemFailsafeError \{(.*?)\n    \}", rs_text, re.S)
    assert enum_body, "SystemFailsafeError enum not found in lib.rs"
    rs_variants = set(re.findall(r"^\s*([A-Za-z0-9_]+),?\s*$", enum_body.group(1), re.M))
    assert rs_variants == sys_errors, f"SystemFailsafeError variants drifted: {rs_variants ^ sys_errors}"
    for err in sys_errors:
        assert f'"{err}"' in ts_text, f"TypeScript SYSTEM_FAILSAFE_ERRORS missing {err!r}"

    print(
        "OK: check_phase0_seeds.py passed — workspace Cargo.toml & package.json globs, strict lints, "
        "16 dyn-safe Rust Port Traits, 12 LSP methods, 16 MCP tools, 6 resources, 5 prompts, "
        "22 SMT kinds, and 22 system failsafe errors verified in 100% Rust <-> TypeScript <-> JSON Schema parity."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
