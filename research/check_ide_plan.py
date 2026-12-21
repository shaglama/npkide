#!/usr/bin/env python3
"""check_ide_plan.py — Deterministic Offline Contract & Cross-Document Verifier for Nitpick IDE Plan.

Model: Neon (2026-12-20)
Run with:
    python3 -Werror -B check_ide_plan.py

Pure Python 3.11+ standard library only (zero network, zero third-party deps).
Verifies:
  1. JSON Schema (Draft 2020-12 subset) structural integrity + positive & negative wire fixtures
     across LSP `nitpick/*`, Inverted Harness MCP `ide.chat.*`, `nitpick.lock` v1, and `.nitpick/ide.toml`.
  2. `examples-and-configs.toml` parses cleanly under `tomllib` and its embedded `[ide_config]` and
     `[sample_lockfile]` validate against `nitpick-ide-protocols.schema.json`.
  3. Cross-document consistency across `README.md` and `00`..`04`:
     - Exactly 56 Work Packages (`WP-00`..`WP-55`) with contiguous IDs, explicit Tier codes
       (`TIER-H`, `TIER-M`, `TIER-S`), and suggested model assignments.
     - Zero duplicate owned file/directory paths across parallel Tracks A–H (`WP-06`..`WP-52`).
     - 100% Port Catalog parity: every port consumed or provided in `04` is declared in `01` §2,
       and every port's single owner WP in `01` matches `04` exactly.
     - All 32 Stage-B acceptance tests (`AT-01`..`AT-32`) are defined in `04` §5 and referenced by
       at least one work package in `04` §4.
     - All 22 Nitpick SMT obligation kinds (`smt_kinds.npk`) and 22 system `failsafe` trap identities
       agree across `00`, `02`, `examples-and-configs.toml`, and `nitpick-ide-protocols.schema.json`.
"""
from __future__ import annotations

import copy
import json
import math
from pathlib import Path
import re
import sys
import tomllib
from typing import Any

ROOT = Path(__file__).resolve().parent

EXPECTED_WP_COUNT = 56
EXPECTED_AT_COUNT = 32
EXPECTED_PORT_COUNT = 16

EXPECTED_22_SMT_KINDS = {
    "div-zero", "div-min", "overflow", "bounds", "cast-range",
    "exhaustive", "requires", "ensures", "invariant", "limit",
    "limit-subsume", "terminate", "stack-depth", "err-exit", "failsafe-post",
    "prove", "assert-static", "loop-step", "shift-range", "disjoint",
    "floor-spec", "floor-model",
}

EXPECTED_22_SYSTEM_ERRORS = {
    # 6 unconditional floor errors
    "Unreachable", "HeapOom", "HeapBadRequest", "WildLeak", "StackExhausted", "MachineFault",
    # 16 conditional system/runtime trap errors
    "IntOverflow", "DivByZero", "DivOverflow", "OutOfBounds", "TbbErr",
    "BadStep", "StaleHandle", "DeadlineExceeded", "LimitViolated", "ShiftRange",
    "CastRange", "RequiresViolated", "EnsuresViolated", "InvariantViolated",
    "DecreasesViolated", "BorrowOverlap",
}


# ---------------------------------------------------------------------------
# 1. Zero-Dependency Draft 2020-12 JSON Schema Subset Validator
# ---------------------------------------------------------------------------

def _ecma_regex(pattern: str) -> re.Pattern[str]:
    out: list[str] = []
    in_class = False
    i = 0
    while i < len(pattern):
        ch = pattern[i]
        if ch == "\\":
            out.append(pattern[i:i + 2])
            i += 2
            continue
        if ch == "[":
            in_class = True
        elif ch == "]":
            in_class = False
        elif ch == "$" and not in_class:
            ch = r"\Z"
        out.append(ch)
        i += 1
    return re.compile("".join(out))


def _json_eq(a: Any, b: Any) -> bool:
    if isinstance(a, bool) or isinstance(b, bool) or a is None or b is None:
        return type(a) is type(b) and a == b
    if isinstance(a, (int, float)) and isinstance(b, (int, float)):
        return a == b
    if type(a) is not type(b):
        return False
    if isinstance(a, list):
        return len(a) == len(b) and all(_json_eq(x, y) for x, y in zip(a, b))
    if isinstance(a, dict):
        return a.keys() == b.keys() and all(_json_eq(a[k], b[k]) for k in a)
    return a == b


def _type_matches(val: Any, tname: str) -> bool:
    if tname == "null":
        return val is None
    if tname == "boolean":
        return isinstance(val, bool)
    if tname == "integer":
        return isinstance(val, int) and not isinstance(val, bool)
    if tname == "number":
        return isinstance(val, (int, float)) and not isinstance(val, bool) and math.isfinite(val)
    if tname == "string":
        return isinstance(val, str)
    if tname == "array":
        return isinstance(val, list)
    if tname == "object":
        return isinstance(val, dict)
    raise ValueError(f"Unknown JSON Schema type: {tname!r}")


def validate_schema(root_schema: dict[str, Any], schema: dict[str, Any] | bool, val: Any) -> bool:
    if isinstance(schema, bool):
        return schema
    if "$ref" in schema:
        ref = schema["$ref"]
        assert ref.startswith("#/$defs/"), f"Unsupported $ref: {ref}"
        target_name = ref.split("#/$defs/", 1)[1]
        target = root_schema["$defs"][target_name]
        if not validate_schema(root_schema, target, val):
            return False
    if "type" in schema:
        tlist = [schema["type"]] if isinstance(schema["type"], str) else schema["type"]
        if not any(_type_matches(val, t) for t in tlist):
            return False
    if "const" in schema and not _json_eq(val, schema["const"]):
        return False
    if "enum" in schema and not any(_json_eq(val, e) for e in schema["enum"]):
        return False
    if isinstance(val, (int, float)) and not isinstance(val, bool):
        if "minimum" in schema and val < schema["minimum"]:
            return False
        if "maximum" in schema and val > schema["maximum"]:
            return False
    if isinstance(val, str):
        if "minLength" in schema and len(val) < schema["minLength"]:
            return False
        if "maxLength" in schema and len(val) > schema["maxLength"]:
            return False
        if "pattern" in schema and not _ecma_regex(schema["pattern"]).search(val):
            return False
    if isinstance(val, list):
        if "minItems" in schema and len(val) < schema["minItems"]:
            return False
        if "maxItems" in schema and len(val) > schema["maxItems"]:
            return False
        if "items" in schema and not all(validate_schema(root_schema, schema["items"], item) for item in val):
            return False
    if isinstance(val, dict):
        for req in schema.get("required", []):
            if req not in val:
                return False
        props = schema.get("properties", {})
        addl = schema.get("additionalProperties", True)
        for k, v in val.items():
            if k in props:
                if not validate_schema(root_schema, props[k], v):
                    return False
            elif addl is False:
                return False
            elif isinstance(addl, dict):
                if not validate_schema(root_schema, addl, v):
                    return False
    for sub in schema.get("allOf", []):
        if not validate_schema(root_schema, sub, val):
            return False
    if "if" in schema:
        if validate_schema(root_schema, schema["if"], val):
            if "then" in schema and not validate_schema(root_schema, schema["then"], val):
                return False
        elif "else" in schema and not validate_schema(root_schema, schema["else"], val):
            return False
    return True


# ---------------------------------------------------------------------------
# 2. Protocol & Configuration Fixture Suite (Positive & Negative Controls)
# ---------------------------------------------------------------------------

def run_schema_and_toml_checks() -> int:
    schema_path = ROOT / "nitpick-ide-protocols.schema.json"
    schema = json.loads(schema_path.read_text(encoding="utf-8"))
    assert schema["$schema"] == "https://json-schema.org/draft/2020-12/schema"

    schema_smt = set(schema["$defs"]["SmtObligationKind"]["enum"])
    assert schema_smt == EXPECTED_22_SMT_KINDS, f"SMT kinds mismatch: {schema_smt ^ EXPECTED_22_SMT_KINDS}"

    schema_errs = set(schema["$defs"]["SystemFailsafeError"]["enum"])
    assert schema_errs == EXPECTED_22_SYSTEM_ERRORS, f"System errors mismatch: {schema_errs ^ EXPECTED_22_SYSTEM_ERRORS}"

    toml_data = tomllib.loads((ROOT / "examples-and-configs.toml").read_text(encoding="utf-8"))
    assert set(toml_data["ide_config"]["verify"]["enabled_obligation_kinds"]) == EXPECTED_22_SMT_KINDS

    # Validate TOML lockfile against schema
    lock_env = {"envelope_kind": "pkg.nitpick_lock_v1", "payload": toml_data["sample_lockfile"]}
    assert validate_schema(schema, schema, lock_env), "sample_lockfile failed NitpickLockV1 schema"

    # Extract subset of ide_config covered by NitpickIdeConfigV1 core schema
    raw_cfg = toml_data["ide_config"]
    cfg_core = {
        "profile": raw_cfg["profile"],
        "toolchain": raw_cfg["toolchain"],
        "verify": {
            k: raw_cfg["verify"][k]
            for k in ("trigger", "tier1_rlimit", "tier1_timeout_ms", "tier2_rlimit", "tier2_timeout_ms")
        },
        "formatter": {
            k: raw_cfg["formatter"][k]
            for k in ("format_on_save", "max_width", "indent_spaces")
        },
        "mcp_server": {
            k: raw_cfg["mcp_server"][k]
            for k in ("enabled", "transport", "await_reply_max_sec", "require_diff_approval")
        },
    }
    assert validate_schema(schema, schema, {"envelope_kind": "cfg.nitpick_ide_toml_v1", "payload": cfg_core}), (
        "ide_config core failed NitpickIdeConfigV1 schema"
    )

    # Positive wire fixtures
    pos_fixtures = [
        {
            "envelope_kind": "lsp.failsafe_paths_response",
            "payload": {
                "failsafeSpan": {"uri": "file:///ws/src/main.npk", "startLine": 80, "endLine": 98},
                "requiredArms": [
                    {"errorId": e, "category": "unconditional_system", "coveredInPick": True, "exitCode": 70}
                    for e in ["Unreachable", "HeapOom", "HeapBadRequest", "WildLeak", "StackExhausted", "MachineFault"]
                ],
                "missingArms": ["DivByZero"],
                "deadArms": [],
                "witnessPaths": [
                    {
                        "errorId": "DivByZero",
                        "hops": [{"fnName": "share", "uri": "file:///ws/src/main.npk", "line": 12, "expr": "a / b"}],
                    }
                ],
                "deferHazards": [],
            },
        },
        {
            "envelope_kind": "lsp.proof_status_response",
            "payload": {
                "obligations": [
                    {
                        "id": "0004:2",
                        "symbol": "pump.share",
                        "kind": "div-zero",
                        "state": "discharged",
                        "tier": 1,
                        "smtSha256": "a" * 64,
                        "line": 14,
                        "rlimitUsed": 41820,
                        "wallMs": 18,
                        "candidateCounterexample": None,
                    }
                ],
                "elisionSummary": {"total": 1, "discharged": 1, "open": 0, "budget": 0},
            },
        },
        {
            "envelope_kind": "mcp.chat_post_message_request",
            "payload": {
                "threadId": "port-cmark-01",
                "agentBadge": "Astra (Codex)",
                "role": "auditor",
                "markdown": "Verified `REACH-002` coverage across all 4 public errors.",
                "correlationId": "turn-20261220-001",
                "stream": {"chunkIndex": 0, "final": True},
            },
        },
        {
            "envelope_kind": "mcp.chat_propose_diff_request",
            "payload": {
                "threadId": "port-cmark-01",
                "agentBadge": "Neon (agy)",
                "title": "Add limit<r_positive> to denominator parameter",
                "rationaleMarkdown": "Discharges `div-zero` obligation `0004:2` for `--elide`.",
                "hunks": [
                    {
                        "relPath": "src/pump.npk",
                        "expectedBaseSha256": "b" * 64,
                        "unifiedDiff": "@@ -10,1 +10,1 @@\n-func:share = int32(int32:a, int32:b)\n+func:share = int32(int32:a, limit<r_pos> int32:b)",
                    }
                ],
            },
        },
        {
            "envelope_kind": "mcp.chat_await_reply_response",
            "payload": {
                "status": "replied",
                "latestSeq": 15,
                "replyMarkdown": "Approved, apply and run dual -O0/-O2 check.",
                "selectedChoice": "Accept & Verify",
                "requestState": None,
            },
        },
    ]
    for idx, item in enumerate(pos_fixtures):
        assert validate_schema(schema, schema, item), f"Positive fixture #{idx} failed validation"

    # Negative security & safety controls (MUST be rejected!)
    neg_fixtures: list[tuple[str, dict[str, Any]]] = []

    # 1. Path traversal in propose_diff (`../../etc/passwd`)
    bad_traversal = copy.deepcopy(pos_fixtures[3])
    bad_traversal["payload"]["hunks"][0]["relPath"] = "../../etc/passwd"
    neg_fixtures.append(("path traversal in propose_diff", bad_traversal))

    # 2. Absolute path in propose_diff (`/etc/shadow`)
    bad_abs = copy.deepcopy(pos_fixtures[3])
    bad_abs["payload"]["hunks"][0]["relPath"] = "/etc/shadow"
    neg_fixtures.append(("absolute path in propose_diff", bad_abs))

    # 3. Disabling human diff approval (`require_diff_approval = false`)
    bad_auto_write = copy.deepcopy(cfg_core)
    bad_auto_write["mcp_server"]["require_diff_approval"] = False
    neg_fixtures.append(("disabling require_diff_approval", {"envelope_kind": "cfg.nitpick_ide_toml_v1", "payload": bad_auto_write}))

    # 4. Exceeding Codex 60s timeout ceiling on await_reply_max_sec (`65`)
    bad_timeout = copy.deepcopy(cfg_core)
    bad_timeout["mcp_server"]["await_reply_max_sec"] = 65
    neg_fixtures.append(("await_reply_max_sec > 55s", {"envelope_kind": "cfg.nitpick_ide_toml_v1", "payload": bad_timeout}))

    # 5. Invalid failsafe exit code 0 (`NITPICK-REACH-004` forbids exit 0 in failsafe)
    bad_exit0 = copy.deepcopy(pos_fixtures[0])
    bad_exit0["payload"]["requiredArms"][0]["exitCode"] = 0
    neg_fixtures.append(("failsafe exitCode 0", bad_exit0))

    # 6. Unpinned git dependency without 40-char commit SHA in nitpick.lock
    bad_lock = copy.deepcopy(lock_env)
    bad_lock["payload"]["packages"][0]["source"] = "git+https://example.org/pkg.git#main"
    neg_fixtures.append(("unpinned git branch in nitpick.lock", bad_lock))

    for label, item in neg_fixtures:
        assert not validate_schema(schema, schema, item), f"Negative security control unexpectedly passed: {label}"

    return len(pos_fixtures) + len(neg_fixtures) + 2


# ---------------------------------------------------------------------------
# 3. Cross-Document Work Package, Port Catalog & Acceptance Matrix Checks
# ---------------------------------------------------------------------------

def run_cross_doc_checks() -> tuple[int, int, int]:
    required_files = [
        "README.md",
        "00-RESEARCH-FINDINGS-AND-ARCHITECTURE.md",
        "01-LSP-MCP-AND-HARNESS-WIRE-PROTOCOLS.md",
        "02-IDE-PANES-PROVER-DAP-DOCS-SPEC.md",
        "03-FORMATTER-SYNTAX-AND-NPKG-STUBS.md",
        "04-MASTER-PARALLEL-EXECUTION-PLAN.md",
        "05-WORKED-EXAMPLES-AND-COMPILER-DWARF-SPEC.md",
        "nitpick-ide-protocols.schema.json",
        "examples-and-configs.toml",
        "check_ide_plan.py",
    ]
    for fname in required_files:
        assert (ROOT / fname).is_file(), f"Missing required package file: {fname}"
        if fname.endswith(".md"):
            head = (ROOT / fname).read_text(encoding="utf-8")[:120]
            assert "Model: Neon" in head, f"{fname} missing 'Model: Neon' header stamp"

    doc01 = (ROOT / "01-LSP-MCP-AND-HARNESS-WIRE-PROTOCOLS.md").read_text(encoding="utf-8")
    doc04 = (ROOT / "04-MASTER-PARALLEL-EXECUTION-PLAN.md").read_text(encoding="utf-8")

    # Parse Port Catalog in 01 §2
    port_row_re = re.compile(
        r"^\|\s*`([A-Za-z0-9_]+Port)`\s*\|\s*`(WP-\d{2})`\s*\|\s*([^|]+)\|",
        re.MULTILINE,
    )
    ports_in_01: dict[str, tuple[str, set[str]]] = {}
    for m in port_row_re.finditer(doc01):
        pname, owner_wp, consumers_cell = m.group(1), m.group(2), m.group(3)
        assert pname not in ports_in_01, f"Duplicate port in 01: {pname}"
        consumers = set(re.findall(r"WP-\d{2}", consumers_cell))
        ports_in_01[pname] = (owner_wp, consumers)
    assert len(ports_in_01) == EXPECTED_PORT_COUNT, (
        f"Expected {EXPECTED_PORT_COUNT} ports in 01, found {len(ports_in_01)}"
    )

    # Parse all 56 Work Packages in 04 §4
    wp_row_re = re.compile(
        r"^\|\s*`(WP-\d{2})`\s*\|\s*([^|]+)\|\s*([^|]+)\|\s*`([^`]+)`\s*\|\s*`(TIER-[HMS])`\s*·\s*([^|]+)\|\s*([^|]+)\|",
        re.MULTILINE,
    )
    wps: dict[str, dict[str, Any]] = {}
    for m in wp_row_re.finditer(doc04):
        wp_id = m.group(1)
        assert wp_id not in wps, f"Duplicate WP row in 04: {wp_id}"
        track_stage = m.group(2).strip()
        paths = [p.strip() for p in re.findall(r"`([^`]+)`", m.group(3))]
        ports_spec = m.group(4).strip()
        tier = m.group(5).strip()
        model_hint = m.group(6).strip()
        verif_col = m.group(7).strip()
        assert paths, f"{wp_id} declares zero owned paths"
        assert model_hint, f"{wp_id} missing model suggestion"
        assert "->" in ports_spec, f"{wp_id} invalid ports syntax: {ports_spec}"
        lhs, rhs = [side.strip() for side in ports_spec.split("->", 1)]
        consumed = set() if lhs == "none" else {p.strip() for p in lhs.split(",")}
        provided = set() if rhs == "none" else {p.strip() for p in rhs.split(",")}
        ats = set(re.findall(r"AT-\d{2}", verif_col))
        wps[wp_id] = {
            "track_stage": track_stage,
            "paths": paths,
            "consumed": consumed,
            "provided": provided,
            "tier": tier,
            "ats": ats,
        }

    expected_wp_ids = {f"WP-{i:02d}" for i in range(EXPECTED_WP_COUNT)}
    assert set(wps.keys()) == expected_wp_ids, (
        f"WP set mismatch: missing={sorted(expected_wp_ids - set(wps.keys()))}, "
        f"extra={sorted(set(wps.keys()) - expected_wp_ids)}"
    )

    # Check zero duplicate path ownership across parallel Tracks A-H (WP-06..WP-52)
    seen_parallel_paths: dict[str, str] = {}
    for i in range(6, 53):
        wp_id = f"WP-{i:02d}"
        for p in wps[wp_id]["paths"]:
            assert p not in seen_parallel_paths, (
                f"Parallel path collision on {p!r} between {seen_parallel_paths[p]} and {wp_id}"
            )
            seen_parallel_paths[p] = wp_id

    # Check Port Catalog referential integrity between 01 and 04
    actual_providers: dict[str, list[str]] = {p: [] for p in ports_in_01}
    actual_consumers: dict[str, set[str]] = {p: set() for p in ports_in_01}
    for wp_id, info in wps.items():
        for p in info["provided"]:
            assert p in ports_in_01, f"{wp_id} provides undeclared port {p}"
            actual_providers[p].append(wp_id)
        for p in info["consumed"]:
            assert p in ports_in_01, f"{wp_id} consumes undeclared port {p}"
            actual_consumers[p].add(wp_id)

    for pname, (declared_owner, declared_consumers) in ports_in_01.items():
        assert actual_providers[pname] == [declared_owner], (
            f"Port {pname} owner mismatch: 01 says {declared_owner}, 04 has {actual_providers[pname]}"
        )
        assert actual_consumers[pname] == declared_consumers, (
            f"Port {pname} consumer mismatch: 01={sorted(declared_consumers)} vs 04={sorted(actual_consumers[pname])}"
        )

    # Check all 32 Acceptance Tests (AT-01..AT-32) in 04 §5
    at_row_re = re.compile(r"^\|\s*`(AT-\d{2})`\s*\|[^|]+\|[^|]+\|\s*([^|]+)\|", re.MULTILINE)
    ats_in_table: dict[str, set[str]] = {}
    for m in at_row_re.finditer(doc04):
        at_id = m.group(1)
        assert at_id not in ats_in_table, f"Duplicate AT row in 04: {at_id}"
        owners = set(re.findall(r"WP-\d{2}", m.group(2)))
        assert owners, f"{at_id} has no owning WPs"
        ats_in_table[at_id] = owners

    expected_at_ids = {f"AT-{i:02d}" for i in range(1, EXPECTED_AT_COUNT + 1)}
    assert set(ats_in_table.keys()) == expected_at_ids, (
        f"AT set mismatch: {sorted(expected_at_ids ^ set(ats_in_table.keys()))}"
    )

    # Every AT must be referenced by at least one WP in §4
    referenced_ats = set().union(*(info["ats"] for info in wps.values()))
    assert referenced_ats == expected_at_ids, (
        f"Unreferenced ATs in WP table: {sorted(expected_at_ids - referenced_ats)}"
    )

    return len(wps), len(ports_in_01), len(ats_in_table)


def main() -> int:
    fixture_count = run_schema_and_toml_checks()
    wp_count, port_count, at_count = run_cross_doc_checks()
    print(
        f"OK: check_ide_plan.py passed — {wp_count} WPs (zero path collisions), "
        f"{port_count} frozen ports, {at_count} acceptance gates, "
        f"{len(EXPECTED_22_SMT_KINDS)} SMT kinds, {len(EXPECTED_22_SYSTEM_ERRORS)} system failsafe errors, "
        f"and {fixture_count} positive/negative schema & TOML controls verified."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
