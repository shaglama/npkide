#!/usr/bin/env python3
"""Live end-to-end integration & security test harness for Anvil + nitpickd (WP-53).

Checks that need the compiler, Z3 or LLVM 20 run when the daemon's doctor finds
them and are listed as skipped otherwise, so a green run says what it covered.
With NITPICK_REQUIRE_TOOLS=1 a check that cannot run is a failure instead.
"""
from __future__ import annotations

from collections.abc import Callable
import hashlib
import http.client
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
TOOLS_REQUIRED = os.environ.get("NITPICK_REQUIRE_TOOLS", "") not in ("", "0")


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


def running(mark: str) -> list[str]:
    """The command lines of every process started with `mark` in an argument."""
    found = []
    for path in Path("/proc").glob("[0-9]*/cmdline"):
        try:
            line = path.read_bytes().decode("utf-8", errors="replace")
        except OSError:
            continue
        if mark in line:
            found.append(line)
    return found


def wait_for(done: Callable[[], bool], what: str) -> None:
    deadline = time.monotonic() + 30
    while not done():
        assert time.monotonic() < deadline, what
        time.sleep(0.05)


def check_abandoned_runs(base_url: str, ws: Path) -> None:
    """A program without an end stops with the request that started it."""
    text = (REPO_ROOT / "packaging" / "onboarding" / "trapdemo.npk").read_text(encoding="utf-8")
    text = text.replace("mod:trapdemo;", "mod:endless;").replace(
        "int32:r = second(zero) ?| 0i32;",
        "int32:r = second(1i32) ?| 0i32;\n    while (zero < 99i32) unbounded { r = 1i32; }",
    )
    (ws / "endless.npk").write_text(text, encoding="utf-8")
    mark = f"abandoned-{ws.name}"
    body = json.dumps({
        "relPath": "endless.npk", "args": [mark],
        "expectedBaseSha256": hashlib.sha256(text.encode("utf-8")).hexdigest(),
    })
    host = base_url.removeprefix("http://")
    for action, program in (("trap", "/prog_-O0"), ("diffopt", "/program")):
        conn = http.client.HTTPConnection(host, timeout=30)
        conn.request("POST", f"/api/workbench/{action}", body,
                     {"Content-Type": "application/json", "x-nitpick-ui-token": UI_TOKEN})
        # The program itself, not the debugger that is given its arguments.
        wait_for(lambda: any(f"{program}\0{mark}" in line for line in running(mark)),
                 f"{action} never ran the program")
        conn.close()
        wait_for(lambda: not running(mark), f"{action} left a process: {running(mark)}")
    (ws / "endless.npk").unlink()


def check_transports() -> None:
    """MCP settings apply at startup, independently of serving the editor."""
    for setting, serve_ui in (("enabled=false", True), ("transport='uds_only'", True),
                              ("transport='uds_only'", False)):
        with (
            tempfile.TemporaryDirectory(prefix="anvil-transports-") as td,
            tempfile.TemporaryDirectory(prefix="npk-rt-") as rt_td,
        ):
            root = Path(td)
            rt_root = Path(rt_td)
            env = {**os.environ, "XDG_RUNTIME_DIR": rt_td, "XDG_CONFIG_HOME": td,
                   "XDG_STATE_HOME": rt_td}
            cfg = root / ".nitpick" / "ide.toml"
            cfg.parent.mkdir()
            cfg.write_text(f"[mcp_server]\n{setting}\n")
            pointer = cfg.parent / "mcp-endpoint.json"
            args = ["--serve-ui", "--ui-dist", str(UI_DIST)] if serve_ui else ["--mcp"]
            with subprocess.Popen(
                [NITPICKD, *args, "--workspace", root], env=env, text=True, stdout=subprocess.PIPE,
            ) as server:
                try:
                    assert server.stdout
                    line = server.stdout.readline()
                    assert "listening" in line, line
                    if serve_ui:
                        base = line.strip().split()[-1]
                        assert http_req(base)[0] == 200
                        assert http_req(f"{base}/mcp", "POST", {"method": "ping"})[0] == 404
                    else:
                        assert "http://" not in line
                    if setting == "enabled=false":
                        assert not pointer.exists() and not (rt_root / "nitpick").exists()
                        disabled = subprocess.run([NITPICKD, "--mcp", "--workspace", root],
                                                  env=env, timeout=10, capture_output=True)
                        assert disabled.returncode and b"disabled" in disabled.stderr
                    else:
                        session = json.loads(pointer.read_text())
                        assert "httpEndpoint" not in session
                        socket = Path(session["unixSocket"])
                        assert socket.is_socket()
                        assert socket.parent.stat().st_mode & 0o777 == 0o700
                        result = subprocess.run(
                            [NITPICKD.with_name("nitpick-mcp-stdio"), "--workspace", root],
                            env=env, text=True, capture_output=True, timeout=10, check=True,
                            input='{"jsonrpc":"2.0","method":"ping","id":87}\n',
                        )
                        reply = json.loads(result.stdout)
                        assert reply["id"] == 87 and reply["result"] == {}, reply
                finally:
                    server.terminate()
                    assert server.wait(timeout=10) == 0
            assert not pointer.exists()
            if setting != "enabled=false":
                assert not socket.exists()
                assert not Path(session["bearerTokenFile"]).exists()
    print("Disabled MCP and socket-only bridge checks passed")


def main() -> None:
    global UI_TOKEN
    check_transports()
    assert NITPICKD.is_file(), f"missing {NITPICKD}"
    assert (UI_DIST / "index.html").is_file(), f"missing {UI_DIST / 'index.html'}"

    with (
        tempfile.TemporaryDirectory(prefix="npkide-e2e-", dir=REPO_ROOT / "target") as td,
        tempfile.TemporaryDirectory(prefix="npk-rt-") as rt_td,
    ):
        ws = Path(td)
        rt_root = Path(rt_td)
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
            env={**os.environ, "XDG_RUNTIME_DIR": rt_td, "XDG_CONFIG_HOME": str(ws),
                 "XDG_STATE_HOME": rt_td},
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            assert proc.stdout is not None
            base_url = None
            link = None
            t_end = time.time() + 10
            while time.time() < t_end and link is None:
                line = proc.stdout.readline()
                if not line:
                    break
                m = re.search(r"listening on (http://127\.0\.0\.1:\d+)", line)
                if m:
                    base_url = m.group(1)
                # The workbench token comes only in this address's fragment.
                m = re.search(r"Open Anvil\s*:\s*(http://127\.0\.0\.1:\d+)/#token=([0-9a-f]{64})$", line.strip())
                if m:
                    link = m
            assert base_url is not None, "nitpickd did not print listening URL"
            assert link is not None and link.group(1) == base_url, "nitpickd did not print the Open Anvil link"

            session = json.loads((ws / ".nitpick" / "mcp-endpoint.json").read_text(encoding="utf-8"))
            token = Path(session["bearerTokenFile"]).read_text(encoding="utf-8").strip()
            assert len(token) == 64
            assert Path(session["bearerTokenFile"]).stat().st_mode & 0o777 == 0o600
            for origin in ("null", "http://localhost.example", "http://127.0.0.1.example"):
                st, _ = http_req(f"{base_url}/api/workbench/files", headers={"Origin": origin})
                assert st == 403, origin

            # 1. Static UI served. Anything that reaches the port can fetch
            # the page, so it must not carry the workbench token.
            UI_TOKEN = link.group(2)
            st, html = http_req(f"{base_url}/")
            assert st == 200 and "<title>Anvil — Nitpick IDE</title>" in html
            assert UI_TOKEN not in html and "nitpick-ui-token" not in html, "served page carries the token"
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

            def skip(what: str) -> None:
                assert not TOOLS_REQUIRED, f"NITPICK_REQUIRE_TOOLS is set, but not checked: {what}"
                skipped.append(what)

            if not have_npkc:
                skip("compiler analysis, diagnostics and gated checks (no npkc)")
            if not have_z3:
                skip("Z3 obligations (no npkc or z3)")
            if not have_llvm:
                skip("-O0/-O2 comparison (no npkc, npkrt.o or LLVM 20 tools)")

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
            excerpt = d142_card["markdownExcerpt"]
            assert excerpt.endswith("…"), excerpt
            assert st == 200 and d142["markdown"].startswith(excerpt.rstrip(" \n…"))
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

            # 3. Formatter + new static workbench APIs (borrows, limits/eval, proof/repro, empty chat 400)
            st, fmt_txt = http_req(
                f"{base_url}/api/workbench/format",
                method="POST",
                body={"content": "mod:a;int32:x=1i32+2i32;"},
            )
            assert st == 200
            assert "int32:x = 1i32 + 2i32;" in json.loads(fmt_txt)["formattedText"]

            st, bor_txt = http_req(
                f"{base_url}/api/workbench/borrows",
                method="POST",
                body={"relPath": "hello.npk", "content": hello_text, "fnName": "main"},
            )
            bor_json = json.loads(bor_txt)
            assert st == 200 and bor_json["borrows"]["fnName"] == "main"
            assert "main" in [f["name"] for f in bor_json["functions"]]

            # The function around a line, in an `impl` too. What the compiler
            # said of the same text replaces the reports read from it.
            impl_src = (
                "mod:claims;\nstruct:Box = { int32:v; };\n"
                "impl:Box = {\n    func:get = int32(Self->:self) never fails {\n"
                "        int32:x = 1i32;\n        int32->:w = $$m x;\n"
                "        x = 2i32;\n        pass <-w;\n    };\n};\n"
            )
            impl_req = {"relPath": "claims.npk", "content": impl_src, "line": 7}
            st, est_txt = http_req(
                f"{base_url}/api/workbench/borrows", method="POST", body=impl_req
            )
            est_json = json.loads(est_txt)
            assert st == 200 and est_json["borrows"]["fnName"] == "Box.get"
            assert est_json["functions"] == [{"name": "Box.get", "startLine": 4, "endLine": 9}]
            assert [v["code"] for v in est_json["borrows"]["escapeViolations"]] == ["NITPICK-BORROW-013"]
            st, clean_txt = http_req(
                f"{base_url}/api/workbench/borrows",
                method="POST",
                body={**impl_req, "cleanExit": True, "diagnostics": []},
            )
            assert st == 200 and json.loads(clean_txt)["borrows"]["escapeViolations"] == []

            rules_src = (
                "Rules<int32>:r_sub = { $ >= 1i32, $ <= 10i32 };\n"
                "Rules<int32>:r_sup = { $ >= 0i32, $ <= 10i32, $ != 5i32 };\n"
            )
            st, lim_txt = http_req(
                f"{base_url}/api/workbench/limits/eval",
                method="POST",
                body={
                    "content": rules_src,
                    "ruleName": "r_sub",
                    "samples": ["5i32", "0i32"],
                    "subRule": "r_sub",
                    "superRule": "r_sup",
                },
            )
            lim_json = json.loads(lim_txt)
            assert st == 200 and lim_json["subsumption"]["subsumed"] is False
            assert lim_json["subsumption"]["counterexample"] == "5i32"

            st, repro_txt = http_req(
                f"{base_url}/api/workbench/proof/repro",
                method="POST",
                body={
                    "obligationId": "0001_1",
                    "symbol": "@main",
                    "kind": "div-zero",
                    "line": 5,
                    "relPath": "hello.npk",
                    "counterexample": {"divisor": "0"},
                },
            )
            repro_json = json.loads(repro_txt)
            assert st == 200 and "func:failsafe" in repro_json["code"]

            st, _ = http_req(
                f"{base_url}/api/workbench/chat",
                method="POST",
                body={"threadId": "default", "markdown": "   "},
            )
            assert st == 400, f"expected 400 for empty chat message, got {st}"

            # Hover: an operator's reference row, a number in every base, and
            # nothing for the same characters inside a comment.
            hover_src = "int32:v = f() ?! E9; // ?! again\ntryte:t = 0T10t;\n"
            def hover(line: int, col: int) -> dict | None:
                st, txt = http_req(f"{base_url}/api/workbench/hover", "POST", {
                    "content": hover_src, "line": line, "col": col,
                })
                assert st == 200, txt
                return json.loads(txt)
            card = hover(1, 15)
            assert card and card["markdown"].startswith("**`?!`** — Emphatic Unwrap"), card
            assert card["range"] == {"startLine": 1, "startCol": 15, "endLine": 1, "endCol": 17}
            assert hover(1, 26) is None
            assert "| decimal | `-6` |" in hover(2, 11)["markdown"]

            # Every answer tells the browser not to frame the page or guess a type.
            for path in ("/", "/api/workbench/files", "/assets/missing.js"):
                try:
                    with urllib.request.urlopen(urllib.request.Request(
                        f"{base_url}{path}", headers={"x-nitpick-ui-token": UI_TOKEN},
                    ), timeout=15) as resp:
                        hdrs = resp.headers
                except urllib.error.HTTPError as e:
                    assert path == "/assets/missing.js" and e.code == 404, (path, e.code)
                    hdrs = e.headers
                assert hdrs["x-frame-options"] == "DENY", path
                assert hdrs["content-security-policy"] == "frame-ancestors 'none'", path
                assert hdrs["x-content-type-options"] == "nosniff", path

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
                assert bad_json["failsafe"] is None and not bad_json["armEdits"]
                assert "before reporting reachability" in bad_json["sectionErrors"]["failsafe"]
                assert bad_json["diagnostics"][0]["relPath"] == "hello.npk"
                assert bad_json["quickfixes"][0]["edits"][0]["newText"] == "0FFhex"

                # Open sibling drafts, including brand-new modules, participate
                # only in this analysis. Neither the disk nor MCP sees a write.
                with_import = hello_text.replace("mod:hello;", 'mod:hello;\nuse "./helper.npk".*;').replace(
                    "exit 0i32;", "exit raw answer();"
                )
                req = {"relPath": "hello.npk", "content": with_import,
                       "moduleDrafts": {"helper.npk": "mod:helper;\npub func:answer = int32() never fails { pass 0i32; };\n"}}
                st, response = http_req(f"{base_url}/api/workbench/analyze", "POST", req)
                assert st == 200 and json.loads(response)["cleanExit"], response
                assert not (ws / "helper.npk").exists()
                # A call whose result is left over is written as its function
                # needs, which is declared in another draft.
                left_over = with_import.replace("exit raw answer();", "answer();\n    exit 0i32;")
                st, response = http_req(f"{base_url}/api/workbench/analyze", "POST", {**req, "content": left_over})
                titles = [fix["title"] for fix in json.loads(response)["quickfixes"]]
                assert st == 200 and titles == ["Throw its value away: `discard(raw answer());`"], titles
                st, response = http_req(f"{base_url}/api/workbench/analyze", "POST", {
                    "relPath": "hello.npk", "content": with_import,
                })
                assert st == 200 and not json.loads(response)["cleanExit"], response
                # Multiple individually small drafts can exceed the ordinary 2 MiB body limit.
                req["moduleDrafts"].update({f"extra{i}.npk": "//" + "a" * (1024 * 1024) for i in range(2)})
                st, response = http_req(f"{base_url}/api/workbench/analyze", "POST", req)
                assert st == 200 and json.loads(response)["cleanExit"], response
                req["moduleDrafts"] = {"../bad.npk": ""}
                st, _ = http_req(f"{base_url}/api/workbench/analyze", "POST", req)
                assert st == 400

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

                # The UI opts into the asynchronous queue. Check a mixed batch
                # where checker and unencoded rows must never consume a verdict.
                surface = (HELLO_SRC.parent / "11_verification_surface.npk").read_text(encoding="utf-8")
                st, response = http_req(f"{base_url}/api/workbench/analyze", "POST", {
                    "relPath": "verification_surface.npk", "content": surface,
                    "runObligations": True, "proofTier": 2,
                })
                queued = json.loads(response)
                assert st == 200 and queued["proofJobId"], queued.get("analysisError", response)
                job = f"{base_url}/api/workbench/proof/{queued['proofJobId']}"
                for _ in range(120):
                    st, response = http_req(job)
                    assert st == 200, response
                    rows = json.loads(response)["obligations"]
                    if not any(r["state"] in ("verifying", "queued") for r in rows):
                        break
                    time.sleep(0.1)
                assert len(rows) == 68, len(rows)
                assert sum(row["state"] == "unencoded" for row in rows) == 3
                assert sum(row["state"] == "checker" for row in rows) == 3
                assert sum(row["state"] in ("open", "discharged", "budget") and row["tier"] == 2 for row in rows) == 62
                assert http_req(job, "DELETE")[0] == 204
                assert http_req(job)[0] == 400

            for action in ("trap", "diffopt"):
                st, response = http_req(f"{base_url}/api/workbench/{action}", "POST", {
                    "relPath": "hello.npk", "expectedBaseSha256": "stale",
                })
                assert st == 409 and "changed on disk" in json.loads(response)["error"]
            if have_llvm and doctor["lldb"]["ok"]:
                src = REPO_ROOT / "packaging" / "onboarding" / "trapdemo.npk"
                (ws / "trapdemo.npk").write_bytes(src.read_bytes())
                st, response = http_req(f"{base_url}/api/workbench/trap", "POST", {
                    "relPath": "trapdemo.npk", "expectedBaseSha256": hashlib.sha256(src.read_bytes()).hexdigest(),
                })
                report = json.loads(response)
                assert st == 200 and report["trapped"], report
                assert [(f["function"], f["declaredAtLine"]) for f in report["frames"]] == [
                    ("third", 3), ("second", 7), ("main", 12)
                ], report
                assert report["errorName"] == "DivByZero", report
                assert [(s["file"], s["line"], s["source"]) for s in report["errorPath"]] == [
                    ("trapdemo.npk", 4, "pass 100i32 / d;")
                ], report
                # Files are named from the workspace, wherever the program lies.
                (ws / "deep" / "lib").mkdir(parents=True)
                library = "mod:helper;\npub func:third = int32(int32:d) {\n    pass 100i32 / d;\n};\n"
                (ws / "deep" / "lib" / "helper.npk").write_text(library, encoding="utf-8")
                nested = src.read_text(encoding="utf-8").replace("mod:trapdemo;", "mod:app;")
                start, end = nested.index("func:third"), nested.index("func:second")
                nested = nested[:start] + 'use "./lib/helper.npk".*;\n' + nested[end:]
                (ws / "deep" / "app.npk").write_text(nested, encoding="utf-8")
                st, response = http_req(f"{base_url}/api/workbench/trap", "POST", {
                    "relPath": "deep/app.npk",
                    "expectedBaseSha256": hashlib.sha256(nested.encode("utf-8")).hexdigest(),
                })
                report = json.loads(response)
                assert st == 200 and report["errorPath"][0]["file"] == "deep/lib/helper.npk", report
                assert report["frames"][0]["declaredInFile"] == "deep/lib/helper.npk", report
                assert report["frames"][0]["moduleLine"] == 2, report
                # Passing program args ["one"] exercises trapdemo's clean exit 101.
                st, clean_resp = http_req(f"{base_url}/api/workbench/trap", "POST", {
                    "relPath": "trapdemo.npk",
                    "expectedBaseSha256": hashlib.sha256(src.read_bytes()).hexdigest(),
                    "args": ["one"],
                })
                clean_rep = json.loads(clean_resp)
                assert st == 200 and not clean_rep["trapped"] and clean_rep["exitStatus"] == 101, clean_rep
                check_abandoned_runs(base_url, ws)
            else:
                skip("trap backtrace (no compiler, runtime, LLVM or LLDB)")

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
                same = json.loads(diff_txt)
                assert st == 200 and same["identicalBehavior"] is True and same["differsIn"] == [], same
                assert same["legO0"]["stdoutBytes"] == len(same["legO0"]["stdout"]), same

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

            # A hunk that is not at the line its header names is refused when
            # it is proposed, with where its lines really are, and changes nothing.
            applied_text = hello_file.read_text(encoding="utf-8")
            wrong_line = applied_text.splitlines()[1]
            st, refused_txt = http_req(f"{base_url}/mcp", "POST", {
                "jsonrpc": "2.0", "id": 6, "method": "tools/call",
                "params": {"name": "ide.chat.propose_diff", "arguments": {
                    "agentBadge": "Codex", "title": "Misplaced", "rationaleMarkdown": "E2E",
                    "hunks": [{
                        "relPath": "hello.npk",
                        "expectedBaseSha256": hashlib.sha256(applied_text.encode("utf-8")).hexdigest(),
                        "unifiedDiff": f"@@ -5,1 +5,1 @@\n-{wrong_line}\n+// moved\n",
                    }],
                }},
            }, {"Authorization": f"Bearer {token}"})
            assert "does not match the file at line 5" in refused_txt, refused_txt
            assert "those lines are at line 2" in refused_txt, refused_txt
            assert hello_file.read_text(encoding="utf-8") == applied_text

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
            templates = mcp("resources/templates/list", {})
            assert any(
                t.get("uriTemplate") == "nitpick://docs/spec/{slug}"
                for t in templates.get("resourceTemplates", [])
            ), templates

            # The reference: a result's section comes back whole, by id or as a page.
            hit = call("nitpick.docs.lookup", {"query": "D-142 npk_trap route"})["results"][0]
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
            if have_llvm and doctor["lldb"]["ok"]:
                traced = call("ide.pane.get_snapshot", {"pane": "trap"})
                assert traced["relPath"] == "trapdemo.npk" and traced["exitStatus"] == 101, traced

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

            if have_npkc:
                # A refusal the compiler words as a warning and a note reaches the
                # editor as those, instead of "npkc exited with 1".
                (ws / "src" / "util.npk").write_text(
                    "mod:util;\n\npub func:helper = int32() never fails {\n    pass 1i32;\n};\n",
                    encoding="utf-8",
                )
                shadowing = (
                    "mod:main;\nuse \"./util.npk\".*;\n\nfunc:helper = int32() never fails {\n    pass 2i32;\n};\n\n"
                    "func:main = int32(cstring[]:_~argv) {\n    exit raw helper();\n};\n\n"
                    "func:failsafe = int32(Error:e) {\n    pick (e) {\n        (*) {exit 99i32;\n        }\n    }\n    exit 99i32;\n};\n"
                )
                st, response = http_req(f"{base_url}/api/workbench/analyze", "POST", {
                    "relPath": "src/main.npk", "content": shadowing, "includeSemanticTokens": False,
                })
                shadow_report = json.loads(response)
                kinds = [
                    (d["severity"], d["range"]["startLine"])
                    for d in shadow_report["diagnostics"] if d["code"] == "NITPICK-RESOLVE-008"
                ]
                assert st == 200 and kinds == [("warning", 2), ("info", 4)], shadow_report
                # And since npkc called nothing an error, the first line says
                # that there is no build.
                first = shadow_report["diagnostics"][0]
                assert (first["code"], first["severity"]) == ("NPKC-NO-ERROR-LINE", "error"), first
                assert first["relPath"] == "src/main.npk" and first["range"]["startLine"] == 1, first

            # 9. A stopped server exits cleanly and leaves no endpoint or token behind.
            token_file = Path(session["bearerTokenFile"])
            assert token_file.is_file(), token_file
            proc.terminate()
            assert proc.wait(timeout=10) == 0, proc.returncode
            assert not (ws / ".nitpick" / "mcp-endpoint.json").exists()
            assert not list((rt_root / "nitpick").glob("ide-session*.json")), list((rt_root / "nitpick").iterdir())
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
