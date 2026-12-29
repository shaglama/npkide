"""Exercise real LSP framing and the MCP bridge in an isolated directory."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
BIN = Path(os.environ.get("NITPICK_BIN_DIR", ROOT / "target" / "debug")).resolve()


def request(method: str, params: dict, seq: int | None = None) -> dict[str, Any]:
    message: dict[str, Any] = {"jsonrpc": "2.0", "method": method, "params": params}
    if seq is not None:
        message["id"] = seq
    return message


def frame(message: dict) -> bytes:
    payload = json.dumps(message, ensure_ascii=False).encode("utf-8")
    return f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload


def edited(text, edits):
    """`text` as an editor makes it with `edits`, whose columns are UTF-16 code units."""
    lines = text.split("\n")

    def offset(at):
        before = lines[at["line"]].encode("utf-16-le")[: 2 * at["character"]]
        return sum(len(line) + 1 for line in lines[: at["line"]]) + len(before.decode("utf-16-le"))

    for edit in reversed(edits):
        start, end = (offset(edit["range"][side]) for side in ("start", "end"))
        text = text[:start] + edit["newText"] + text[end:]
    return text


def lsp() -> None:
    uri = "file:///example.npk"
    doc = {"uri": uri}
    text = "mod:example;\nfunc:main = int32() {\n   /* 🌍 */ int32:x=0xFF;\n   exit 0i32;\n};"
    cursor = {"line": 2, "character": 21}
    messages = [
        request("initialize", {"processId": None, "rootUri": None, "capabilities": {}}, 1),
        request("initialized", {}),
        request("textDocument/didOpen", {"textDocument": {
            **doc, "text": text, "languageId": "nitpick", "version": 1,
        }}),
        request("textDocument/codeAction", {
            "textDocument": doc, "range": {"start": cursor, "end": cursor},
            "context": {"diagnostics": []},
        }, 2),
        request("textDocument/documentSymbol", {"textDocument": doc}, 3),
        request("textDocument/formatting", {
            "textDocument": doc, "options": {"tabSize": 4, "insertSpaces": True},
        }, 4),
        request("textDocument/rangeFormatting", {
            "textDocument": doc,
            "range": {"start": {"line": 2, "character": 0}, "end": {"line": 2, "character": 25}},
            "options": {"tabSize": 4, "insertSpaces": True},
        }, 10),
        request("textDocument/foldingRange", {"textDocument": doc}, 11),
        request("textDocument/semanticTokens/full", {"textDocument": doc}, 12),
        request("nitpick/borrowRanges", {"textDocument": doc, "position": {"line": 2, "character": 15}}, 13),
        request("nitpick/limitInference", {"textDocument": doc}, 14),
        request("textDocument/didChange", {
            "textDocument": {**doc, "version": 2}, "contentChanges": [{"text": "failsafe"}],
        }),
        request("textDocument/hover", {"textDocument": doc, "position": {"line": 0, "character": 3}}, 5),
        request("textDocument/didClose", {"textDocument": doc}),
        request("shutdown", {}, 6),
        request("exit", {}),
    ]
    data = subprocess.run(
        [BIN / "nitpickd", "--lsp"], input=b"".join(map(frame, messages)),
        stdout=subprocess.PIPE, timeout=20, check=True,
    ).stdout
    replies = {}
    diagnostics = []
    while data:
        header, data = data.split(b"\r\n\r\n", 1)
        size = int(header.split(b":")[1])
        msg, data = json.loads(data[:size]), data[size:]
        if msg.get("method") == "textDocument/publishDiagnostics":
            diagnostics.append(msg["params"]["diagnostics"])
        else:
            assert "result" in msg, msg
            replies[msg["id"]] = msg["result"]
    assert len(replies) == 11
    assert diagnostics[0][0]["code"] == "NITPICK-LEX-003" and diagnostics[1:] == [[], []]
    edit = replies[2][0]["edit"]["changes"][uri][0]
    assert edit["newText"] == "0FFhex" and edit["range"] == diagnostics[0][0]["range"]
    assert replies[3][0]["name"] == "main" and replies[3][0]["selectionRange"]["start"]["line"] == 1
    tidy_line = "    /* 🌍 */ int32:x = 0xFF;"
    lines = text.split("\n")
    assert edited(text, replies[4]) == "\n".join(
        [*lines[:2], tidy_line, "    exit 0i32;", "};", ""])
    assert edited(text, replies[10]) == "\n".join([*lines[:2], tidy_line, *lines[3:]])
    assert isinstance(replies[11], list) and len(replies[11]) >= 1
    assert isinstance(replies[12]["data"], list) and len(replies[12]["data"]) >= 5
    assert replies[13]["fnName"] == "main"
    assert "rules" in replies[14]
    assert "failsafe" in replies[5]["contents"]["value"].lower()


def read_frame(stream) -> dict[str, Any] | None:
    header = b""
    while not header.endswith(b"\r\n\r\n"):
        byte = stream.read(1)
        if not byte:
            return None
        header += byte
    return json.loads(stream.read(int(header.split(b":")[1])))


def lsp_workspace(root: Path) -> None:
    """Definitions across files, and the compiler's own errors on open and save."""
    src = root / "src"
    src.mkdir()
    helper = "mod:helper;\npub func:twice = int32(int32:n) never fails { pass n + n; };\n"
    main = (
        "mod:main;\nuse \"./helper.npk\".*;\n\n"
        "func:main = int32(cstring[]:_~argv) {\n"
        "    int32:total = raw twice(21i32);\n"
        "    /* 🌎 */ exit missing_name;\n};\n\n"
        "func:failsafe = int32(Error:e) {\n    pick (e) {\n"
        + "".join(
            f"        ({name}) {{ exit {code}i32; }},\n"
            for code, name in enumerate((
                "Unreachable", "HeapOom", "HeapBadRequest", "WildLeak",
                "StackExhausted", "MachineFault", "IntOverflow",
            ), start=91)
        )
        + "        (*) { exit 99i32; }\n    }\n    exit 99i32;\n};\n"
    )
    (src / "helper.npk").write_text(helper)
    (src / "main.npk").write_text(main)
    uri = (src / "main.npk").as_uri()
    doc = {"uri": uri}
    with subprocess.Popen(
        [BIN / "nitpickd", "--lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
    ) as server:
        assert server.stdin and server.stdout
        # A reply that never comes must fail the run, not hang it.
        watchdog = threading.Timer(90, server.kill)
        watchdog.daemon = True
        watchdog.start()
        published: list[dict[str, Any]] = []

        def send(method: str, params: dict, seq: int | None = None) -> None:
            server.stdin.write(frame(request(method, params, seq)))
            server.stdin.flush()

        def reply(seq: int) -> Any:
            while True:
                msg = read_frame(server.stdout)
                assert msg is not None, "language server closed its output"
                if msg.get("method") == "textDocument/publishDiagnostics":
                    published.append(msg["params"])
                elif msg.get("id") == seq:
                    assert "result" in msg, msg
                    return msg["result"]

        def compiler_says(version: int, code: str | None) -> list[dict]:
            """Each edit has a lexical publish, followed by the compiler's report."""
            while True:
                mine = [p for p in published if p["uri"] == uri and p.get("version") == version]
                if len(mine) >= 2:
                    compiler = [d for d in mine[-1]["diagnostics"] if d["source"] == "npkc"]
                    if code is None:
                        assert compiler == [], compiler
                    else:
                        assert code in [d["code"] for d in compiler], compiler
                    return compiler
                msg = read_frame(server.stdout)
                assert msg is not None, "language server closed its output"
                if msg.get("method") == "textDocument/publishDiagnostics":
                    published.append(msg["params"])

        def save(version: int, text: str) -> None:
            send("textDocument/didChange", {
                "textDocument": {**doc, "version": version}, "contentChanges": [{"text": text}],
            })
            send("textDocument/didSave", {"textDocument": doc})

        send("initialize", {"processId": None, "rootUri": root.as_uri(), "capabilities": {}}, 1)
        caps = reply(1)["capabilities"]
        assert caps["definitionProvider"] and caps["textDocumentSync"]["save"]
        assert caps["workspaceSymbolProvider"]
        send("initialized", {})
        send("textDocument/didOpen", {"textDocument": {
            **doc, "text": main, "languageId": "nitpick", "version": 1,
        }})
        send("textDocument/definition", {"textDocument": doc, "position": {"line": 4, "character": 24}}, 2)
        target = reply(2)[0]
        assert target["uri"] == (src / "helper.npk").as_uri(), target
        assert target["range"]["start"] == {"line": 1, "character": 9}
        send("textDocument/definition", {"textDocument": doc, "position": {"line": 5, "character": 14}}, 3)
        assert reply(3) == []
        send("textDocument/hover", {"textDocument": doc, "position": {"line": 4, "character": 24}}, 4)
        assert "pub func:twice" in reply(4)["contents"]["value"]
        send("workspace/symbol", {"query": "WIC"}, 5)
        assert reply(5) == [{"name": "twice", "kind": 12, "location": target}]
        send("textDocument/references", {
            "textDocument": doc, "position": {"line": 4, "character": 24},
            "context": {"includeDeclaration": True},
        }, 7)
        refs = reply(7)
        helper_uri = (src / "helper.npk").as_uri()
        assert [r["uri"] for r in refs] == [helper_uri, uri], refs
        here = {"textDocument": doc, "position": {"line": 4, "character": 24}}
        send("textDocument/rename", {**here, "newName": "double"}, 10)
        changes = reply(10)["changes"]
        assert {file: [e["range"]["start"] for e in edits] for file, edits in changes.items()} == {
            helper_uri: [{"line": 1, "character": 9}], uri: [{"line": 4, "character": 22}],
        }, changes
        send("textDocument/completion", here, 11)
        offered = {i["label"]: i for i in reply(11)["items"]}
        assert offered["twice"]["detail"].startswith("pub func:twice"), offered.keys()
        send("textDocument/signatureHelp", {
            "textDocument": doc, "position": {"line": 4, "character": 28},
        }, 12)
        assert reply(12)["signatures"][0]["parameters"] == [{"label": "int32:n"}]
        if shutil.which("npkc") or os.environ.get("NPKC"):
            # npkc emits a byte column. The editor counts UTF-16 code units.
            diags = compiler_says(1, "NITPICK-RESOLVE-002")
            assert diags[0]["range"] == {
                "start": {"line": 5, "character": 18}, "end": {"line": 5, "character": 30},
            }, diags
            # The unsaved buffer is what gets compiled. Fix it and save.
            fixed = main.replace("exit missing_name;", "exit total;")
            save(2, fixed)
            compiler_says(2, None)
            send("nitpick/failsafePaths", {"textDocument": doc}, 6)
            assert reply(6)["requiredArms"]
            send("nitpick/syncFailsafeArms", {"textDocument": doc, "defaultExitCode": 65}, 8)
            sync_res = reply(8)
            assert sync_res["uri"] == uri and sync_res["missingArms"] == [], sync_res
            # The compiler must see both the strict profile and its override
            # when settings change on disk without restarting the server.
            config = root / ".nitpick" / "ide.toml"
            config.parent.mkdir(exist_ok=True)
            config.write_text('profile = "formal-strict"\n')
            page = fixed.replace("exit total;", (
                "wildx uint8->:page = wildx_alloc(64i64) =>! wildx uint8->;\n"
                "    wildx_free(page);\n    exit total;"
            ))
            save(3, page)
            compiler_says(3, "NITPICK-WILDX-003")
            config.write_text('profile = "formal-strict"\n[toolchain]\nextra_picky_no_wildx = false\n')
            save(4, page)
            compiler_says(4, None)
        else:
            required = os.environ.get("NITPICK_REQUIRE_TOOLS", "") not in ("", "0")
            assert not required, "NITPICK_REQUIRE_TOOLS is set, but there is no npkc"
            print("skipped: compiler diagnostics on open and save (no npkc)")
        send("shutdown", {}, 9)
        reply(9)
        send("exit", {})
        server.stdin.close()
        assert server.wait(timeout=20) == 0
        watchdog.cancel()


def invalid_args(root: Path) -> None:
    for args in (
        ("nitpickd", "--mcp", "--workspace"),
        ("nitpickd", "--serve-ui", "--workspace", "--port", "0"),
        ("nitpickd", "--mcp", "--ui-dist", "."),
        ("nitpickd", "--serve-ui", "--mcp"),
        ("nitpickd", "--mcp", "--port", "65536"),
        ("nitpick-mcp-stdio", "--workspace"),
        ("nitpick-mcp-stdio", "--wrong-option", "."),
    ):
        result = subprocess.run(
            [BIN / args[0], *args[1:]], cwd=root, capture_output=True, timeout=5,
            env={**os.environ, "XDG_RUNTIME_DIR": str(root), "XDG_CONFIG_HOME": str(root),
                 "XDG_STATE_HOME": str(root)},
        )
        assert result.returncode == 2 and result.stderr, (args, result)
    assert not (root / ".nitpick").exists()


def mcp(root: Path) -> None:
    with tempfile.TemporaryDirectory(prefix="npk-rt-") as rt_td:
        rt_root = Path(rt_td)
        env = {**os.environ, "XDG_RUNTIME_DIR": rt_td, "XDG_CONFIG_HOME": str(root),
               "XDG_STATE_HOME": rt_td}
        with subprocess.Popen(
            [BIN / "nitpickd", "--mcp", "--workspace", root],
            stdout=subprocess.PIPE, text=True, env=env,
        ) as server:
            try:
                assert server.stdout and "listening" in server.stdout.readline()
                messages = [
                    request("initialize", {"protocolVersion": "2025-11-25"}, 1),
                    request("notifications/initialized", {}),
                    request("tools/list", {}, 2),
                    request("ping", {}, 3),
                ]
                result = subprocess.run(
                    [BIN / "nitpick-mcp-stdio", "--workspace", root],
                    input="".join(json.dumps(msg) + "\n" for msg in messages) + "{not-json\n",
                    text=True, stdout=subprocess.PIPE, env=env,
                    check=True, timeout=15,
                )
                lines = [json.loads(line) for line in result.stdout.splitlines()]
                by_id = {m.get("id"): m for m in lines if m.get("id") is not None}
                assert by_id[1]["result"]["protocolVersion"] == "2025-11-25"
                assert len(by_id[2]["result"]["tools"]) == 16
                assert by_id[3]["result"] == {}
                parse_errs = [m for m in lines if m.get("error", {}).get("code") == -32700]
                assert len(parse_errs) == 1, lines
                # A copied session pointer must not connect another project: the
                # bridge goes by the session in the runtime directory, which only
                # this user can write, and there is none for that workspace.
                other = root / "other"
                (other / ".nitpick").mkdir(parents=True)
                pointer = Path(".nitpick/mcp-endpoint.json")
                (other / pointer).write_bytes((root / pointer).read_bytes())
                wrong = subprocess.run(
                    [BIN / "nitpick-mcp-stdio", "--workspace", other], input="", text=True,
                    capture_output=True, env=env, timeout=5,
                )
                assert wrong.returncode == 1 and "no nitpickd session" in wrong.stderr, wrong
                # Nor does a pointer a checkout ships decide where the token goes.
                # This one names the right workspace and a real token file, and an
                # endpoint of its own; the bridge never reads it, and the request
                # is answered by the real server.
                shipped = json.loads((root / pointer).read_text())
                real = (root / pointer).read_bytes()
                shipped.pop("unixSocket", None)
                shipped["httpEndpoint"] = "http://127.0.0.1:9/mcp"
                (root / pointer).write_text(json.dumps(shipped))
                still = subprocess.run(
                    [BIN / "nitpick-mcp-stdio", "--workspace", root],
                    input=json.dumps(request("ping", {}, 4)) + "\n",
                    text=True, stdout=subprocess.PIPE, env=env, check=True, timeout=15,
                )
                assert json.loads(still.stdout.splitlines()[0]) == {"jsonrpc": "2.0", "id": 4, "result": {}}, still.stdout
                (root / pointer).write_bytes(real)
                # A session file in the runtime directory that names another
                # workspace is refused as well.
                session_file = next((rt_root / "nitpick").glob("ide-session-*.json"))
                session = session_file.read_text()
                session_file.write_text(session.replace(str(root), str(other)))
                moved = subprocess.run(
                    [BIN / "nitpick-mcp-stdio", "--workspace", root], input="", text=True,
                    capture_output=True, env=env, timeout=5,
                )
                assert moved.returncode == 1 and "different workspace" in moved.stderr, moved
                # Nor does a session that names another workspace's token.
                session_file.write_text(session.replace("token-", "token-0"))
                borrowed = subprocess.run(
                    [BIN / "nitpick-mcp-stdio", "--workspace", root], input="", text=True,
                    capture_output=True, env=env, timeout=5,
                )
                assert borrowed.returncode == 1 and "invalid token location" in borrowed.stderr, borrowed
                session_file.write_text(session)
                # A session file another user made is not the server's, even in a
                # directory that is private by now. (Giving a file away needs root.)
                if os.geteuid() == 0:
                    os.chown(session_file, 65534, -1)
                    planted = subprocess.run(
                        [BIN / "nitpick-mcp-stdio", "--workspace", root], input="", text=True,
                        capture_output=True, env=env, timeout=5,
                    )
                    assert planted.returncode == 1 and "not written by this user" in planted.stderr, planted
                    os.chown(session_file, 0, -1)
                # A dead daemon must produce a reply carrying the request's id,
                # not silence: hard-kill leaves the session files in place.
                server.kill()
                server.wait(timeout=5)
                dead = subprocess.run(
                    [BIN / "nitpick-mcp-stdio", "--workspace", root],
                    input=json.dumps(request("tools/list", {}, 7)) + "\n",
                    text=True, stdout=subprocess.PIPE,
                    env=env,
                    check=True, timeout=15,
                )
                reply = json.loads(dead.stdout.splitlines()[0])
                assert reply["id"] == 7 and reply["error"]["code"] == -32000, reply
            finally:
                server.terminate()


def bridge(root: Path) -> None:
    """One bridge process: slow calls, cancelled calls, and a restarted server."""
    with tempfile.TemporaryDirectory(prefix="npk-rt-") as rt_td:
        env = {**os.environ, "XDG_RUNTIME_DIR": rt_td, "XDG_CONFIG_HOME": str(root),
               "XDG_STATE_HOME": rt_td}

        def start() -> subprocess.Popen:
            server = subprocess.Popen(
                [BIN / "nitpickd", "--mcp", "--workspace", root],
                stdout=subprocess.PIPE, text=True, env=env,
            )
            assert server.stdout and "listening" in server.stdout.readline()
            return server

        server = start()
        client = subprocess.Popen(
            [BIN / "nitpick-mcp-stdio", "--workspace", root],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env,
        )
        assert client.stdin and client.stdout
        # A reply that never comes must fail the run, not hang it.
        watchdog = threading.Timer(60, client.kill)
        watchdog.daemon = True
        watchdog.start()

        def send(message: Any) -> None:
            client.stdin.write(json.dumps(message) + "\n")
            client.stdin.flush()

        def reply() -> dict[str, Any]:
            line = client.stdout.readline()
            assert line, "the bridge closed its output"
            return json.loads(line)

        def ask(question: str, wait: int, seq: int) -> dict[str, Any]:
            return request("tools/call", {"name": "ide.chat.await_user_reply", "arguments": {
                "promptMarkdown": question, "timeoutSec": wait,
            }}, seq)

        try:
            # A call that waits for a person must not hold up the others.
            send(ask("Which port?", 3, 1))
            send(request("ping", {}, 2))
            send(request("tools/list", {}, 3))
            order = [reply()["id"] for _ in range(3)]
            assert order == [2, 3, 1], order

            # A cancelled call gets no reply, and the bridge does not wait for it.
            send(ask("Still there?", 50, 4))
            send(request("notifications/cancelled", {"requestId": 4, "reason": "changed my mind"}))
            send(request("ping", {}, 5))
            assert reply()["id"] == 5

            # Messages posted without waiting for each reply arrive in order.
            for n in range(20):
                send(request("tools/call", {"name": "ide.chat.post_message", "arguments": {
                    "markdown": f"{n};", "correlationId": "stream-1",
                    "stream": {"chunkIndex": n, "final": n == 19},
                }}, 100 + n))
            for n in range(20):
                posted = reply()
                assert posted["id"] == 100 + n and "result" in posted, posted

            # What is not a request is refused, not left without an answer.
            send([request("ping", {}, 6)])
            refused = reply()
            assert refused["id"] is None and refused["error"]["code"] == -32600, refused

            # The server goes away: the next call says so and the bridge stays.
            server.terminate()
            assert server.wait(timeout=10) == 0
            send(request("ping", {}, 7))
            gone = reply()
            assert gone["id"] == 7 and gone["error"]["code"] == -32000, gone
            assert "start nitpickd" in gone["error"]["message"], gone

            # It comes back with another socket and token: the same bridge finds it.
            server = start()
            send(request("ping", {}, 8))
            assert reply() == {"jsonrpc": "2.0", "id": 8, "result": {}}

            client.stdin.close()
            assert client.wait(timeout=10) == 0
        finally:
            watchdog.cancel()
            client.kill()
            client.wait()
            server.kill()
            server.wait()


if __name__ == "__main__":
    lsp()
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as temp:
        lsp_workspace(Path(temp))
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as temp:
        invalid_args(Path(temp))
        mcp(Path(temp))
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as temp:
        bridge(Path(temp))
    print("LSP and MCP stdio checks passed")
