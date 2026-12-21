"""Run the packaged extension in VS Code with an isolated profile and workspace."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from package_release import build_vsix, read_workspace_version


def run() -> None:
    binary = Path(os.environ.get("NITPICKD_BIN", ROOT / "target/debug/nitpickd")).resolve(strict=True)
    code_bin = os.environ.get("CODE_BIN", "code")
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
        vsix_path = build_vsix(version, root)
        # Do not let the CLI redirect to an already-open editor window.
        env = os.environ.copy()
        env.pop("VSCODE_IPC_HOOK_CLI", None)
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
            "--disable-workspace-trust", "--disable-gpu", "--skip-welcome", "--skip-release-notes",
            "--user-data-dir", profile, "--extensions-dir", ext_dir,
            f"--extensionDevelopmentPath={installed_ext}",
            f"--extensionTestsPath={ROOT / 'tests/e2e/vscode.cjs'}",
            project,
        ], env=env, timeout=90, check=True)
        assert (root / "passed").is_file(), "VS Code exited before running the extension tests"
        print("VS Code checks passed")


if __name__ == "__main__":
    run()
