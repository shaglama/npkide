#!/usr/bin/env python3
"""Live end-to-end integration & security test harness for Anvil + nitpickd (WP-53)."""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time
import urllib.error
import urllib.request

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
NITPICKD = REPO_ROOT / "target" / "debug" / "nitpickd"
UI_DIST = REPO_ROOT / "apps" / "nitpick-ide" / "dist"
HELLO_SRC = REPO_ROOT / "fixtures" / "npk" / "01_hello.npk"


def http_req(
    url: str,
    method: str = "GET",
    body: dict[str, object] | None = None,
    headers: dict[str, str] | None = None,
) -> tuple[int, str]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    hdrs = dict(headers or {})
    if body is not None:
        hdrs.setdefault("Content-Type", "application/json")
    req = urllib.request.Request(url, data=data, method=method, headers=hdrs)
    try:
        with urllib.request.urlopen(req, timeout=15) as resp:
            return resp.status, resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", errors="replace")


def main() -> None:
    assert NITPICKD.is_file(), f"missing {NITPICKD}"
    assert (UI_DIST / "index.html").is_file(), f"missing {UI_DIST / 'index.html'}"

    with tempfile.TemporaryDirectory(prefix="npkide-e2e-") as td:
        ws = Path(td)
        hello_file = ws / "hello.npk"
        hello_text = HELLO_SRC.read_text(encoding="utf-8")
        hello_file.write_text(hello_text, encoding="utf-8")

        proc = subprocess.Popen(
            [
                str(NITPICKD),
                "--serve-ui",
                "--port",
                "0",
                "--workspace",
                str(ws),
                "--ui-dist",
                str(UI_DIST),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            assert proc.stdout is not None
            base_url = None
            t_end = time.time() + 10
            while time.time() < t_end:
                line = proc.stdout.readline()
                if not line:
                    break
                m = re.search(r"(http://127\.0\.0\.1:\d+)", line)
                if m:
                    base_url = m.group(1)
                    break
            assert base_url is not None, "nitpickd did not print listening URL"

            session = json.loads((ws / ".nitpick" / "mcp-endpoint.json").read_text(encoding="utf-8"))
            token = Path(session["bearerTokenFile"]).read_text(encoding="utf-8").strip()
            assert len(token) == 64

            # 1. Static UI served
            st, html = http_req(f"{base_url}/")
            assert st == 200 and "<title>Anvil — Nitpick IDE</title>" in html

            # 2. Doctor, files, offline docs
            st, doc_txt = http_req(f"{base_url}/api/workbench/doctor")
            assert st == 200 and json.loads(doc_txt)["npkc"]["ok"] is True

            st, files_txt = http_req(f"{base_url}/api/workbench/files")
            assert st == 200 and "hello.npk" in json.loads(files_txt)["files"]

            st, docs_txt = http_req(f"{base_url}/api/workbench/docs?q=failsafe")
            assert st == 200 and len(json.loads(docs_txt)["hits"]) >= 1

            # 3. Formatter
            st, fmt_txt = http_req(
                f"{base_url}/api/workbench/format",
                method="POST",
                body={"content": "mod:a;int32:x=1i32+2i32;"},
            )
            assert st == 200
            assert "int32:x = 1i32 + 2i32;" in json.loads(fmt_txt)["formattedText"]

            # 4. Real npkc shadow analysis (clean + unsaved LEX-003 overlay without mutating disk)
            st, ok_txt = http_req(
                f"{base_url}/api/workbench/analyze",
                method="POST",
                body={"relPath": "hello.npk", "content": hello_text},
            )
            assert st == 200 and json.loads(ok_txt)["cleanExit"] is True

            bad_content = "mod:hello;\nfunc:main = int32(cstring[]:_~argv) { int32:x = 0xFF; discard(x); exit 0i32; };\n"
            st, bad_txt = http_req(
                f"{base_url}/api/workbench/analyze",
                method="POST",
                body={"relPath": "hello.npk", "content": bad_content},
            )
            bad_json = json.loads(bad_txt)
            assert st == 200 and any(d["code"] == "NITPICK-LEX-003" for d in bad_json["diagnostics"])
            assert hello_file.read_text(encoding="utf-8") == hello_text  # Disk untouched!

            # 5. Real -O0 vs -O2 dual-opt runner
            st, diff_txt = http_req(
                f"{base_url}/api/workbench/diffopt",
                method="POST",
                body={"relPath": "hello.npk"},
            )
            assert st == 200 and json.loads(diff_txt)["identicalBehavior"] is True

            # 6. Full MCP 2026-07-28 security & chat/diff tests
            st, _ = http_req(f"{base_url}/mcp", method="GET")
            assert st == 405

            st, _ = http_req(
                f"{base_url}/mcp",
                method="POST",
                body={"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
            )
            assert st == 401

            st, _ = http_req(
                f"{base_url}/mcp",
                method="POST",
                body={"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
                headers={"Authorization": f"Bearer {token}", "Origin": "https://evil.example"},
            )
            assert st == 403

            st, _ = http_req(
                f"{base_url}/mcp",
                method="POST",
                body={
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {"name": "ide.chat.list_threads", "arguments": {}},
                },
                headers={
                    "Authorization": f"Bearer {token}",
                    "MCP-Protocol-Version": "2026-07-28",
                    "Mcp-Method": "tools/call",
                    "Mcp-Name": "wrong.tool",
                },
            )
            assert st == 400

            st, tools_txt = http_req(
                f"{base_url}/mcp",
                method="POST",
                body={"jsonrpc": "2.0", "id": 3, "method": "tools/list"},
                headers={"Authorization": f"Bearer {token}"},
            )
            assert st == 200 and len(json.loads(tools_txt)["result"]["tools"]) == 16

            # Post message -> visible in workbench chat API
            st, _ = http_req(
                f"{base_url}/mcp",
                method="POST",
                body={
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": {
                        "name": "ide.chat.post_message",
                        "arguments": {
                            "agentBadge": "Neon · agy",
                            "markdown": "E2E smoke ok",
                            "correlationId": "e2e-1",
                        },
                    },
                },
                headers={"Authorization": f"Bearer {token}"},
            )
            assert st == 200
            st, chat_txt = http_req(f"{base_url}/api/workbench/chat")
            assert st == 200 and "E2E smoke ok" in chat_txt

            # Human-gated diff proposal -> untouched until approve
            sha = hashlib.sha256(hello_text.encode("utf-8")).hexdigest()
            st, prop_txt = http_req(
                f"{base_url}/mcp",
                method="POST",
                body={
                    "jsonrpc": "2.0",
                    "id": 5,
                    "method": "tools/call",
                    "params": {
                        "name": "ide.chat.propose_diff",
                        "arguments": {
                            "agentBadge": "Codex",
                            "title": "Add header comment",
                            "rationaleMarkdown": "E2E approval test",
                            "hunks": [
                                {
                                    "relPath": "hello.npk",
                                    "expectedBaseSha256": sha,
                                    "unifiedDiff": "@@ -1,1 +1,2 @@\n+// approved by E2E\n",
                                }
                            ],
                        },
                    },
                },
                headers={"Authorization": f"Bearer {token}"},
            )
            prop_id = json.loads(prop_txt)["result"]["structuredContent"]["proposalId"]
            assert hello_file.read_text(encoding="utf-8") == hello_text

            st, app_txt = http_req(
                f"{base_url}/api/workbench/proposals/{prop_id}/approve",
                method="POST",
                body={},
            )
            assert st == 200 and json.loads(app_txt)["status"] == "applied"
            assert "// approved by E2E" in hello_file.read_text(encoding="utf-8")

            print("OK: tests/e2e/run_e2e.py passed ALL live HTTP, npkc, -O0/-O2, MCP 2026-07-28, chat, and gated-diff gates!")
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
            _ = shutil


if __name__ == "__main__":
    main()
