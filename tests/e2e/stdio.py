"""Exercise real LSP framing and the MCP bridge in an isolated directory."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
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
    assert len(replies) == 6
    assert diagnostics[0][0]["code"] == "NITPICK-LEX-003" and diagnostics[1:] == [[], []]
    edit = replies[2][0]["edit"]["changes"][uri][0]
    assert edit["newText"] == "0FFhexu8" and edit["range"] == diagnostics[0][0]["range"]
    assert replies[3][0]["name"] == "main" and replies[3][0]["selectionRange"]["start"]["line"] == 1
    assert replies[4][0]["range"]["end"] == {"line": 4, "character": 2}
    assert "failsafe" in replies[5]["contents"]["value"].lower()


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
            env={**os.environ, "XDG_RUNTIME_DIR": str(root)},
        )
        assert result.returncode == 2 and result.stderr, (args, result)
    assert not (root / ".nitpick").exists()


def mcp(root: Path) -> None:
    with subprocess.Popen(
        [BIN / "nitpickd", "--mcp", "--workspace", root],
        stdout=subprocess.PIPE, text=True, env={**os.environ, "XDG_RUNTIME_DIR": str(root)},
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
                input="".join(json.dumps(msg) + "\n" for msg in messages),
                text=True, stdout=subprocess.PIPE, env={**os.environ, "XDG_RUNTIME_DIR": str(root)},
                check=True, timeout=15,
            )
            init, tools, ping = map(json.loads, result.stdout.splitlines())
            assert init["result"]["protocolVersion"] == "2025-11-25"
            assert len(tools["result"]["tools"]) == 16
            assert ping["result"] == {} and ping["id"] == 3
            # A copied session pointer must not silently connect to another project.
            other = root / "other"
            (other / ".nitpick").mkdir(parents=True)
            pointer = Path(".nitpick/mcp-endpoint.json")
            (other / pointer).write_bytes((root / pointer).read_bytes())
            wrong = subprocess.run(
                [BIN / "nitpick-mcp-stdio", "--workspace", other], input="", text=True,
                capture_output=True, env={**os.environ, "XDG_RUNTIME_DIR": str(root)}, timeout=5,
            )
            assert wrong.returncode == 1 and "different workspace" in wrong.stderr
        finally:
            server.terminate()


if __name__ == "__main__":
    lsp()
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as temp:
        invalid_args(Path(temp))
        mcp(Path(temp))
    print("LSP and MCP stdio checks passed")
