"""Run the packaged extension in VS Code with an isolated profile and workspace."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from package_release import build_vsix, read_workspace_version


# Runs nitpickd and is slow to pass on the names it offers, as the server is
# when a large project has just been opened.
SLOW_SERVER = """#!{python}
import subprocess, sys, time
server = subprocess.Popen([{binary!r}, *sys.argv[1:]], stdout=subprocess.PIPE)
while head := server.stdout.readline():
    while not head.endswith(b"\\r\\n\\r\\n"):
        head += server.stdout.readline()
    body = server.stdout.read(int(head.split(b"Content-Length: ")[1].split()[0]))
    if b'"isIncomplete"' in body:
        time.sleep(0.5)
    sys.stdout.buffer.write(head + body)
    sys.stdout.buffer.flush()
"""


def run() -> None:
    binary = Path(os.environ.get("NITPICKD_BIN", ROOT / "target/debug/nitpickd")).resolve(strict=True)
    code_bin = os.environ.get("CODE_BIN", "code")
    npkc = shutil.which(os.environ.get("NPKC") or "npkc")
    version = read_workspace_version()
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as temp:
        root = Path(temp)
        profile = root / "profile"
        ext_dir = root / "extensions"
        settings = profile / "User/settings.json"
        settings.parent.mkdir(parents=True)
        ext_dir.mkdir(parents=True)
        settings.write_text(json.dumps({
            "nitpick.serverPath": str(binary),
            "nitpick.compilerDiagnostics": npkc is not None,
            "telemetry.telemetryLevel": "off",
            "update.mode": "none",
        }))
        # Two open folders: the project both editor suites use, and one more.
        project = root / "project"
        shutil.copytree(ROOT / "tests/e2e/editors", project)
        other = root / "other"
        other.mkdir()
        (other / "half.npk").write_text(
            "mod:half;\n\npub func:half = int32(int32:n) never fails { pass n / 2i32; };\n"
        )
        (other / "uses.npk").write_text(
            'mod:uses;\nuse "./half.npk".*;\n'
            "pub func:quarter = int32(int32:n) never fails { pass raw half(raw half(n)); };\n"
        )
        slow_server = root / "slow-nitpickd"
        slow_server.write_text(SLOW_SERVER.format(python=sys.executable, binary=str(binary)))
        slow_server.chmod(0o755)
        window = root / "both.code-workspace"
        window.write_text(json.dumps({"folders": [{"path": "project"}, {"path": "other"}]}))
        vsix_path = build_vsix(version, root)
        # Do not let the CLI redirect to an already-open editor window, and
        # keep the files that VS Code writes beside its profile out of the
        # home folder of whoever runs this.
        env = os.environ.copy()
        env.pop("VSCODE_IPC_HOOK_CLI", None)
        env["HOME"] = str(root / "home")
        for name in ("CONFIG", "STATE", "DATA", "CACHE"):
            env.pop(f"XDG_{name}_HOME", None)
        (root / "home").mkdir()
        env["NITPICK_E2E_NPKC"] = "1" if npkc else ""
        # Install the built .vsix directly into the isolated extensions directory
        # to validate OPC packaging, manifest metadata, and CLI installation.
        subprocess.run([
            code_bin, "--user-data-dir", profile, "--extensions-dir", ext_dir,
            "--install-extension", str(vsix_path), "--force",
        ], env=env, timeout=60, check=True)
        listed = subprocess.check_output([
            code_bin, "--user-data-dir", profile, "--extensions-dir", ext_dir,
            "--list-extensions", "--show-versions",
        ], env=env, text=True, timeout=30)
        expected = f"alternative-intelligence-cp.nitpick-vscode@{version}"
        assert expected in listed, f"Expected {expected!r} in installed extensions:\n{listed}"
        installed_ext = next(ext_dir.glob("alternative-intelligence-cp.nitpick-vscode-*"))
        # Run VS Code's extension test host directly against the VSIX-installed folder.
        subprocess.run([
            code_bin, "--wait", "--new-window", "--disable-extensions",
            "--disable-workspace-trust", "--disable-gpu", "--no-sandbox",
            "--skip-welcome", "--skip-release-notes",
            "--user-data-dir", profile, "--extensions-dir", ext_dir,
            f"--extensionDevelopmentPath={installed_ext}",
            f"--extensionTestsPath={ROOT / 'tests/e2e/vscode.cjs'}",
            window,
        ], env=env, timeout=90, check=False)
        failed = root / "failed"
        assert not failed.exists(), failed.read_text()
        assert (root / "passed").is_file(), "VS Code exited before running the extension tests"
        if npkc is None:
            required = os.environ.get("NITPICK_REQUIRE_TOOLS", "") not in ("", "0")
            assert not required, "NITPICK_REQUIRE_TOOLS is set, but there is no npkc"
            print("skipped: compiler diagnostics and the failsafe report (no npkc)")
        print("VS Code checks passed")


if __name__ == "__main__":
    run()
