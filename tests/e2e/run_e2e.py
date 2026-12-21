#!/usr/bin/env python3
"""Live end-to-end integration & security test harness for Anvil + nitpickd (WP-53).

Checks that need the compiler, Z3 or LLVM 20 run when the daemon's doctor finds
them and are listed as skipped otherwise, so a green run says what it covered.
"""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
import urllib.error
import urllib.request

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
NITPICKD = Path(os.environ.get("NITPICK_BIN_DIR", REPO_ROOT / "target" / "debug")) / "nitpickd"
UI_DIST = Path(os.environ.get("ANVIL_DIST", REPO_ROOT / "apps" / "nitpick-ide" / "dist"))
HELLO_SRC = REPO_ROOT / "fixtures" / "npk" / "01_hello.npk"


UI_TOKEN = ""


def http_req(
    url: str,
    method: str = "GET",
    body: dict[str, object] | None = None,
    headers: dict[str, str] | None = None,
    *,
    ui_token: bool = True,
) -> tuple[int, str]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    hdrs = dict(headers or {})
    if body is not None:
        hdrs.setdefault("Content-Type", "application/json")
    if ui_token and UI_TOKEN and "/api/workbench/" in url:
        hdrs.setdefault("x-nitpick-ui-token", UI_TOKEN)
    req = urllib.request.Request(url, data=data, method=method, headers=hdrs)
    try:
        with urllib.request.urlopen(req, timeout=15) as resp:
            return resp.status, resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", errors="replace")


def main() -> None:
    global UI_TOKEN
    assert NITPICKD.is_file(), f"missing {NITPICKD}"
    assert (UI_DIST / "index.html").is_file(), f"missing {UI_DIST / 'index.html'}"

    with tempfile.TemporaryDirectory(prefix="npkide-e2e-", dir=REPO_ROOT / "target") as td:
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
            env={**os.environ, "XDG_RUNTIME_DIR": str(ws)},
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
            assert Path(session["bearerTokenFile"]).stat().st_mode & 0o777 == 0o600
            for origin in ("null", "http://localhost.example", "http://127.0.0.1.example"):
                st, _ = http_req(f"{base_url}/api/workbench/files", headers={"Origin": origin})
                assert st == 403, origin

            # 1. Static UI served, carrying the workbench token
            st, html = http_req(f"{base_url}/")
            assert st == 200 and "<title>Anvil — Nitpick IDE</title>" in html
            token_match = re.search(r'name="nitpick-ui-token" content="([0-9a-f]{64})"', html)
            assert token_match, "served page carries no workbench token"
            UI_TOKEN = token_match.group(1)
            assert UI_TOKEN != token, "workbench token must differ from the MCP bearer"

            # The API refuses callers without the token — including a caller
            # presenting the MCP bearer, so an agent cannot act as the UI.
            st, _ = http_req(f"{base_url}/api/workbench/files", ui_token=False)
            assert st == 401, st
            st, _ = http_req(
                f"{base_url}/api/workbench/files",
                headers={"x-nitpick-ui-token": token},
                ui_token=False,
            )
            assert st == 401, st

            # 2. Doctor, files, offline docs
            st, doc_txt = http_req(f"{base_url}/api/workbench/doctor")
            assert st == 200
            doctor = json.loads(doc_txt)
            have_npkc = doctor["npkc"]["ok"] is True
            have_z3 = have_npkc and doctor["z3"]["ok"] is True
            have_llvm = have_npkc and all(
                doctor[tool]["ok"] is True for tool in ("npkrt.o", "llc", "opt", "ld_lld")
            )
            skipped: list[str] = []
            if not have_npkc:
                skipped.append("compiler analysis, diagnostics and gated checks (no npkc)")
            if not have_z3:
                skipped.append("Z3 obligations (no npkc or z3)")
            if not have_llvm:
                skipped.append("-O0/-O2 comparison (no npkc, npkrt.o or LLVM 20 tools)")

            st, files_txt = http_req(f"{base_url}/api/workbench/files")
            assert st == 200 and "hello.npk" in json.loads(files_txt)["files"]

            st, docs_txt = http_req(f"{base_url}/api/workbench/docs?q=failsafe")
            assert st == 200 and len(json.loads(docs_txt)["hits"]) >= 1

            # A result opens as its whole section, which runs past the excerpt.
            st, d142_txt = http_req(f"{base_url}/api/workbench/docs?q=D-142%20npk_trap%20route")
            d142_card = json.loads(d142_txt)["hits"][0]
            assert st == 200 and d142_card["title"].startswith("D-142"), d142_card["title"]
            st, section_txt = http_req(
                f"{base_url}/api/workbench/docs/section?id={d142_card['sectionId']}"
            )
            d142 = json.loads(section_txt)
            assert st == 200 and d142["markdown"].startswith(d142_card["markdownExcerpt"])
            assert len(d142["markdown"]) > 4000 and "InvariantViolated" in d142["markdown"]
            st, _ = http_req(f"{base_url}/api/workbench/docs/section?id=999999")
            assert st == 404

            st, _ = http_req(f"{base_url}/api/workbench/file", "POST", {
                "relPath": "draft.npk", "content": "draft", "saveToDisk": False,
            })
            assert st == 200 and not (ws / "draft.npk").exists()
            st, saved = http_req(f"{base_url}/api/workbench/file", "POST", {
                "relPath": "draft.npk", "content": "mod:draft;", "saveToDisk": True, "expectedBaseSha256": "",
            })
            assert st == 200
            st, disk = http_req(f"{base_url}/api/workbench/file?relPath=draft.npk")
            assert st == 200 and not json.loads(disk)["isDirty"]
            (ws / "draft.npk").write_text("// changed elsewhere")
            st, _ = http_req(f"{base_url}/api/workbench/file", "POST", {
                "relPath": "draft.npk", "content": "stale", "saveToDisk": True,
                "expectedBaseSha256": json.loads(saved)["sha256"],
            })
            assert st == 409 and (ws / "draft.npk").read_text() == "// changed elsewhere"

            examples = json.loads(docs_txt)["examples"]
            bundled = json.loads(
                (REPO_ROOT / "assets" / "docs-bundle" / "docs_bundle.json").read_text(encoding="utf-8")
            )
            assert {e["filename"] for e in examples} == {
                e["filename"] for e in bundled["examples"]
            }
            sources = {e["filename"]: e["source"] for e in examples}
            for lesson in (REPO_ROOT / "packaging" / "onboarding").glob("*.npk"):
                sources[lesson.name] = lesson.read_text(encoding="utf-8")
            for name, src in sources.items() if have_npkc else ():
                st, response = http_req(f"{base_url}/api/workbench/analyze", "POST", {
                    "relPath": name, "content": src, "includeSemanticTokens": False,
                })
                report = json.loads(response)
                assert st == 200 and report["cleanExit"], (name, report["diagnostics"], report["analysisError"])
                if name == "lesson_01.npk":
                    # README's first-run promise: the Failsafe pane names this arm.
                    arms = report["failsafe"]["requiredArms"]
                    assert any(a["errorId"].endswith("EBadInput") for a in arms), arms

            # 3. Formatter
            st, fmt_txt = http_req(
                f"{base_url}/api/workbench/format",
                method="POST",
                body={"content": "mod:a;int32:x=1i32+2i32;"},
            )
            assert st == 200
            assert "int32:x = 1i32 + 2i32;" in json.loads(fmt_txt)["formattedText"]

            if have_npkc:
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

                assert len([d for d in bad_json["diagnostics"] if d["code"] == "NITPICK-LEX-003"]) == 1
                assert bad_json["diagnostics"][0]["relPath"] == "hello.npk"
                assert bad_json["quickfixes"][0]["edits"][0]["newText"] == "0FFhexu8"

            if have_z3:
                # Check per-file proof results, checker rows, and stale-result invalidation.
                divz = (HELLO_SRC.parent / "12_divz_literal.npk").read_text(encoding="utf-8")
                st, response = http_req(f"{base_url}/api/workbench/analyze", "POST", {
                    "relPath": "divz_literal.npk", "content": divz,
                    "runObligations": True, "includeSemanticTokens": False,
                })
                verified = json.loads(response)
                assert st == 200 and not verified["analysisError"], verified.get("analysisError")
                assert verified["proofStatus"]["elisionSummary"] == {
                    "total": 21, "discharged": 19, "open": 1, "budget": 0,
                }
                assert verified["semanticTokens"] is None
                assert any(row["state"] == "checker" for row in verified["proofStatus"]["obligations"])
                assert not (ws / "divz_literal.npk").exists()
                st, response = http_req(f"{base_url}/api/workbench/analyze", "POST", {
                    "relPath": "hello.npk", "content": hello_text,
                })
                assert st == 200 and json.loads(response)["proofStatus"] is None

            if have_llvm:
                # 5. Real -O0 vs -O2 dual-opt runner. A program that fails into its
                # own handler ends in the arm for its error in both builds.
                lesson = (REPO_ROOT / "packaging" / "onboarding" / "lesson_01.npk").read_text(encoding="utf-8")
                (ws / "lesson_01.npk").write_text(
                    lesson.replace("double_positive(21i32)", "double_positive(0i32)"), encoding="utf-8",
                )
                st, trap_txt = http_req(f"{base_url}/api/workbench/diffopt", "POST", {"relPath": "lesson_01.npk"})
                trapped = json.loads(trap_txt)
                assert st == 200 and trapped["legO0"]["exitCode"] == 66, trapped
                assert trapped["legO0"]["trappedFailsafeError"] == "lesson_01.EBadInput"
                assert trapped["legO2"]["trappedFailsafeError"] == "lesson_01.EBadInput"
                (ws / "lesson_01.npk").unlink()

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

            for action in ("check", "fmt_check", "verify", "build"):
                if (action == "check" and not have_npkc) or (action == "verify" and not have_z3):
                    continue
                st, result = http_req(f"{base_url}/mcp", "POST", {
                    "jsonrpc": "2.0", "id": 10, "method": "tools/call",
                    "params": {"name": "nitpick.build.run_gated",
                               "arguments": {"entryRelPath": "hello.npk", "action": action}},
                }, {"Authorization": f"Bearer {token}"})
                assert st == 200
                reply = json.loads(result)
                if action == "build":
                    # The specific rejection, not just any error envelope.
                    assert reply["error"]["code"] == -32602, reply
                    assert "unavailable" in reply["error"]["message"], reply
                elif action == "verify":
                    report = reply["result"]["structuredContent"]
                    assert "elisionSummary" in report, report
                else:
                    report = reply["result"]["structuredContent"]
                    assert report["action"] == action
                    if action == "check":
                        assert report["exitCode"] == 0, report
                    if action == "fmt_check":
                        # The golden fixture's hand spacing is not npkfmt-clean.
                        assert report["exitCode"] == 1 and report["changed"], report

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
                                    "unifiedDiff": "@@ -0,0 +1 @@\n+// approved by E2E\n",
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

            st, info = http_req(f"{base_url}/api/workbench/file?relPath=hello.npk")
            assert st == 200 and not json.loads(info)["isDirty"]
            assert json.loads(info)["content"] == "// approved by E2E\n" + hello_text

            # 7. What an agent is told about the tools, and what it sees of the editor
            def mcp(method: str, params: dict[str, object]) -> dict:
                st, txt = http_req(f"{base_url}/mcp", "POST", {
                    "jsonrpc": "2.0", "id": 20, "method": method, "params": params,
                }, {"Authorization": f"Bearer {token}"})
                assert st == 200, (method, txt)
                reply = json.loads(txt)
                assert "result" in reply, reply
                return reply["result"]

            def call(name: str, arguments: dict[str, object]) -> dict:
                return mcp("tools/call", {"name": name, "arguments": arguments})["structuredContent"]

            for tool in json.loads(tools_txt)["result"]["tools"]:
                assert len(tool["description"]) > 40, tool["name"]
                assert isinstance(tool["inputSchema"]["properties"], dict), tool["name"]
            prompts = mcp("prompts/list", {})["prompts"]
            assert len(prompts) == 5 and all(p["description"] and p["arguments"] for p in prompts)
            prompt = mcp("prompts/get", {
                "name": "nitpick/resolve-failsafe-and-defers", "arguments": {"entryRelPath": "hello.npk"},
            })["messages"][0]["content"]["text"]
            assert "`hello.npk`" in prompt and "nitpick.graph.failsafe" in prompt
            resources = mcp("resources/list", {})["resources"]
            assert len(resources) == 6 and all(r["description"] for r in resources)

            # The reference: a result's section comes back whole, by id or as a page.
            hit = call("nitpick.docs.lookup", {"query": "D-142 npk_trap route"})[0]
            whole = call("nitpick.docs.lookup", {"sectionId": hit["sectionId"]})
            assert whole["title"] == hit["title"] and whole["markdown"] == d142["markdown"]
            page = mcp("resources/read", {"uri": "nitpick://docs/spec/D-142%20npk_trap%20route"})
            assert "InvariantViolated" in page["contents"][0]["text"]

            current = hello_file.read_text(encoding="utf-8")
            part = call("ide.workbench.read_buffer", {"relPath": "hello.npk", "startLine": 2, "endLine": 3})
            assert part["sha256"] == hashlib.sha256(current.encode("utf-8")).hexdigest()
            assert part["content"] == "".join(line + "\n" for line in current.splitlines()[1:3])
            assert part["numberedContent"].splitlines()[0].split(" | ")[0].strip() == "2"
            assert part["totalLines"] == len(current.splitlines())

            # The UI reports what is open; an agent reads it back and can ask for a place to be shown.
            st, _ = http_req(f"{base_url}/api/workbench/context", "POST", {
                "activeFileRelPath": "hello.npk", "cursorLine": 4, "cursorCol": 9,
                "selectionText": "exit", "openTabs": ["hello.npk", "../outside.npk"],
            })
            assert st == 200
            seen = call("ide.workbench.get_context", {})
            assert seen["activeFileRelPath"] == "hello.npk" and seen["cursorLine"] == 4
            assert seen["selectionText"] == "exit" and seen["openTabs"] == ["hello.npk"]
            st, ctx_txt = http_req(f"{base_url}/api/workbench/context")
            assert st == 200 and json.loads(ctx_txt)["reveal"] is None
            assert call("ide.workbench.open_location", {"relPath": "draft.npk", "line": 1, "col": 3})["opened"]
            st, ctx_txt = http_req(f"{base_url}/api/workbench/context")
            assert json.loads(ctx_txt)["reveal"] == {"seq": 1, "relPath": "draft.npk", "line": 1, "col": 3}
            if have_llvm:
                assert call("ide.pane.get_snapshot", {"pane": "diffopt"})["relPath"] == "hello.npk"

            if have_npkc:
                # 8. A file in a subfolder: the compiler names it `main.npk`, the workbench by its path.
                (ws / "src").mkdir()
                nested = "mod:main;\nfunc:main = int32(cstring[]:_~argv) {\n    exit missing_name;\n};\n"
                st, response = http_req(f"{base_url}/api/workbench/analyze", "POST", {
                    "relPath": "src/main.npk", "content": nested, "includeSemanticTokens": False,
                })
                nested_report = json.loads(response)
                assert st == 200 and nested_report["diagnostics"], nested_report
                assert {d["relPath"] for d in nested_report["diagnostics"]} == {"src/main.npk"}

            # 9. A stopped server exits cleanly and leaves no endpoint or token behind.
            token_file = Path(session["bearerTokenFile"])
            assert token_file.is_file(), token_file
            proc.terminate()
            assert proc.wait(timeout=10) == 0, proc.returncode
            assert not (ws / ".nitpick" / "mcp-endpoint.json").exists()
            assert not list((ws / "nitpick").glob("ide-session*.json")), list((ws / "nitpick").iterdir())
            assert not token_file.exists()
            print("Workbench, docs, MCP, chat and proposal checks passed")
            for what in skipped:
                print(f"skipped: {what}")
            if not skipped:
                print("Compiler, Z3 and LLVM checks passed too")
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


if __name__ == "__main__":
    main()
