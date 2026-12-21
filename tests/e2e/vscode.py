"""Run the packaged extension in VS Code with an isolated profile and workspace."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from package_release import build_vsix, read_workspace_version


def run() -> None:
    binary = Path(os.environ.get("NITPICKD_BIN", ROOT / "target/debug/nitpickd")).resolve(strict=True)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as temp:
        root = Path(temp)
        profile = root / "profile"
        settings = profile / "User/settings.json"
        settings.parent.mkdir(parents=True)
        settings.write_text(json.dumps({
            "nitpick.serverPath": str(binary),
            "nitpick.compilerDiagnostics": False,
            "telemetry.telemetryLevel": "off",
            "update.mode": "none",
        }))
        project = root / "project"
        project.mkdir()
        (project / "main.npk").write_text(
            'mod:main;\nuse "./helper.npk".*;\nfunc:main = int32() {\n'
            "    int32:x=0xFF;\n    exit raw twice(x);\n};\n"
        )
        (project / "helper.npk").write_text(
            "mod:helper;\npub func:twice = int32(int32:n) never fails { pass n + n; };\n"
        )
        with zipfile.ZipFile(build_vsix(read_workspace_version(), root)) as packaged:
            packaged.extractall(root)
        # Do not let the CLI redirect to an already-open editor window.
        env = os.environ.copy()
        env.pop("VSCODE_IPC_HOOK_CLI", None)
        subprocess.run([
            os.environ.get("CODE_BIN", "code"), "--wait", "--new-window", "--disable-extensions",
            "--disable-workspace-trust", "--disable-gpu", "--skip-welcome", "--skip-release-notes",
            "--user-data-dir", profile, "--extensions-dir", root / "extensions",
            f"--extensionDevelopmentPath={root / 'extension'}",
            f"--extensionTestsPath={ROOT / 'tests/e2e/vscode.cjs'}",
            project,
        ], env=env, timeout=90, check=True)
        assert (root / "passed").is_file(), "VS Code exited before running the extension tests"
        print("VS Code checks passed")


if __name__ == "__main__":
    run()
