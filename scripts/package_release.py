#!/usr/bin/env python3
"""Reproducible release packager for npkide (Anvil IDE + nitpickd).

Pure Python 3.11+ standard library only.
Produces:
  - npkide-<version>-linux-x86_64.tar.gz
  - nitpick-vscode-<version>.vsix
  - neovim-nitpick-<version>.tar.gz
  - SHA256SUMS.txt
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import stat
import sys
import tarfile
import tomllib
import zipfile

REPO_ROOT = Path(__file__).resolve().parent.parent
BINARIES = ("nitpickd", "npkfmt", "nitpick-mcp-stdio", "npkdb")

ANVIL_WRAPPER = """#!/usr/bin/env sh
set -eu
SELF_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
UI_DIST="$SELF_DIR/../share/nitpick-ide/ui-dist"
exec "$SELF_DIR/nitpickd" --serve-ui --ui-dist "$UI_DIST" "$@"
"""

CONTENT_TYPES_XML = """<?xml version="1.0" encoding="utf-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension=".json" ContentType="application/json" />
  <Default Extension=".js" ContentType="application/javascript" />
  <Default Extension=".map" ContentType="application/octet-stream" />
  <Default Extension=".ts" ContentType="text/plain" />
  <Default Extension=".md" ContentType="text/markdown" />
  <Default Extension=".vsixmanifest" ContentType="text/xml" />
  <Default Extension=".xml" ContentType="text/xml" />
  <Override PartName="/extension/LICENSE" ContentType="text/plain" />
</Types>
"""


def read_workspace_version() -> str:
    cargo_toml = tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    return str(cargo_toml["workspace"]["package"]["version"])


def add_bytes_to_tar(tf: tarfile.TarFile, arcname: str, data: bytes, mode: int) -> None:
    info = tarfile.TarInfo(name=arcname)
    info.size = len(data)
    info.mode = mode
    info.mtime = 0
    info.uid = 0
    info.gid = 0
    info.uname = ""
    info.gname = ""
    tf.addfile(info, io.BytesIO(data))


def add_file_to_tar(tf: tarfile.TarFile, src: Path, arcname: str, mode: int | None = None) -> None:
    data = src.read_bytes()
    if mode is None:
        st_mode = stat.S_IMODE(src.stat().st_mode)
        mode = 0o755 if (st_mode & 0o111) else 0o644
    add_bytes_to_tar(tf, arcname, data, mode)


def add_dir_to_tar(
    tf: tarfile.TarFile,
    src_dir: Path,
    arc_prefix: str,
    skip_dirs: set[str] | None = None,
) -> None:
    skip = skip_dirs or set()
    for root, dirs, files in os.walk(src_dir):
        dirs[:] = sorted(d for d in dirs if d not in skip)
        root_path = Path(root)
        rel_root = root_path.relative_to(src_dir)
        for fname in sorted(files):
            if fname.endswith(".tsbuildinfo"):
                continue
            fpath = root_path / fname
            rel_path = (rel_root / fname).as_posix() if str(rel_root) != "." else fname
            add_file_to_tar(tf, fpath, f"{arc_prefix}/{rel_path}")


def build_linux_bundle(version: str, out_dir: Path) -> Path:
    bundle_name = f"npkide-{version}-linux-x86_64"
    archive_path = out_dir / f"{bundle_name}.tar.gz"
    release_dir = REPO_ROOT / "target" / "release"
    ui_dist_dir = REPO_ROOT / "apps" / "nitpick-ide" / "dist"

    for bin_name in BINARIES:
        p = release_dir / bin_name
        if not p.is_file():
            raise FileNotFoundError(f"Missing release binary: {p}")
    if not (ui_dist_dir / "index.html").is_file():
        raise FileNotFoundError(f"Missing built UI bundle: {ui_dist_dir / 'index.html'}")

    with tarfile.open(archive_path, mode="w:gz") as tf:
        for bin_name in BINARIES:
            add_file_to_tar(
                tf,
                release_dir / bin_name,
                f"{bundle_name}/bin/{bin_name}",
                mode=0o755,
            )
        add_bytes_to_tar(
            tf,
            f"{bundle_name}/bin/anvil",
            ANVIL_WRAPPER.encode("utf-8"),
            mode=0o755,
        )
        add_dir_to_tar(tf, ui_dist_dir, f"{bundle_name}/share/nitpick-ide/ui-dist")
        add_file_to_tar(
            tf,
            REPO_ROOT / "tools" / "lldb" / "npk_lldb_formatters.py",
            f"{bundle_name}/share/nitpick-ide/lldb/npk_lldb_formatters.py",
            mode=0o755,
        )
        add_dir_to_tar(
            tf,
            REPO_ROOT / "packaging" / "onboarding",
            f"{bundle_name}/share/nitpick-ide/onboarding",
        )
        add_dir_to_tar(
            tf,
            REPO_ROOT / "grammars",
            f"{bundle_name}/share/nitpick-ide/grammars",
            skip_dirs={"node_modules", "build", ".git"},
        )
        add_file_to_tar(tf, REPO_ROOT / "README.md", f"{bundle_name}/README.md", mode=0o644)
        add_file_to_tar(tf, REPO_ROOT / "LICENSE", f"{bundle_name}/LICENSE", mode=0o644)

    return archive_path


def build_vsix(version: str, out_dir: Path) -> Path:
    vsix_path = out_dir / f"nitpick-vscode-{version}.vsix"
    vscode_dir = REPO_ROOT / "packages" / "nitpick-vscode"
    vscode_dist = vscode_dir / "dist"
    tm_dir = REPO_ROOT / "grammars" / "textmate"

    if not (vscode_dist / "extension.js").is_file():
        raise FileNotFoundError(f"Missing VS Code extension build: {vscode_dist / 'extension.js'}")

    pkg = json.loads((vscode_dir / "package.json").read_text(encoding="utf-8"))
    pkg["version"] = version
    for lang in pkg.get("contributes", {}).get("languages", []):
        if "configuration" in lang:
            lang["configuration"] = "./grammars/language-configuration.json"
    for gram in pkg.get("contributes", {}).get("grammars", []):
        if "path" in gram:
            gram["path"] = "./grammars/nitpick.tmLanguage.json"

    publisher = str(pkg.get("publisher", "alternative-intelligence-cp"))
    ext_id = str(pkg.get("name", "nitpick-vscode"))
    display_name = str(pkg.get("displayName", "Nitpick (Anvil Language Support)"))
    description = str(pkg.get("description", ""))

    vsix_manifest = f"""<?xml version="1.0" encoding="utf-8"?>
<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011">
  <Metadata>
    <Identity Language="en-US" Id="{ext_id}" Version="{version}" Publisher="{publisher}" />
    <DisplayName>{display_name}</DisplayName>
    <Description xml:space="preserve">{description}</Description>
    <License>extension/LICENSE</License>
    <Categories>Programming Languages,Linters,Debuggers,Formatters</Categories>
    <Properties>
      <Property Id="Microsoft.VisualStudio.Code.Engine" Value="^1.90.0" />
    </Properties>
  </Metadata>
  <Installation>
    <InstallationTarget Id="Microsoft.VisualStudio.Code" />
  </Installation>
  <Dependencies />
  <Assets>
    <Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true" />
    <Asset Type="Microsoft.VisualStudio.Services.Content.Details" Path="extension/README.md" Addressable="true" />
    <Asset Type="Microsoft.VisualStudio.Services.Content.License" Path="extension/LICENSE" Addressable="true" />
  </Assets>
</PackageManifest>
"""

    def write_zip_bytes(zf: zipfile.ZipFile, name: str, data: bytes) -> None:
        info = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = 0o644 << 16
        zf.writestr(info, data)

    with zipfile.ZipFile(vsix_path, mode="w", compression=zipfile.ZIP_DEFLATED) as zf:
        write_zip_bytes(zf, "[Content_Types].xml", CONTENT_TYPES_XML.encode("utf-8"))
        write_zip_bytes(zf, "extension.vsixmanifest", vsix_manifest.encode("utf-8"))
        write_zip_bytes(
            zf,
            "extension/package.json",
            (json.dumps(pkg, indent=2) + "\n").encode("utf-8"),
        )
        for root, dirs, files in os.walk(vscode_dist):
            dirs.sort()
            root_path = Path(root)
            rel_root = root_path.relative_to(vscode_dist)
            for fname in sorted(files):
                fpath = root_path / fname
                rel = (rel_root / fname).as_posix() if str(rel_root) != "." else fname
                write_zip_bytes(zf, f"extension/dist/{rel}", fpath.read_bytes())
        write_zip_bytes(
            zf,
            "extension/grammars/language-configuration.json",
            (tm_dir / "language-configuration.json").read_bytes(),
        )
        write_zip_bytes(
            zf,
            "extension/grammars/nitpick.tmLanguage.json",
            (tm_dir / "nitpick.tmLanguage.json").read_bytes(),
        )
        write_zip_bytes(zf, "extension/LICENSE", (REPO_ROOT / "LICENSE").read_bytes())
        write_zip_bytes(zf, "extension/README.md", (REPO_ROOT / "README.md").read_bytes())

    return vsix_path


def build_neovim_bundle(version: str, out_dir: Path) -> Path:
    bundle_name = f"neovim-nitpick-{version}"
    archive_path = out_dir / f"{bundle_name}.tar.gz"
    nvim_dir = REPO_ROOT / "editors" / "neovim-nitpick"

    with tarfile.open(archive_path, mode="w:gz") as tf:
        add_dir_to_tar(tf, nvim_dir, bundle_name)
        add_file_to_tar(tf, REPO_ROOT / "LICENSE", f"{bundle_name}/LICENSE", mode=0o644)

    return archive_path


def write_checksums(out_dir: Path, artifacts: list[Path]) -> Path:
    lines: list[str] = []
    for path in sorted(artifacts, key=lambda p: p.name):
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        lines.append(f"{digest}  {path.name}")
    sums_path = out_dir / "SHA256SUMS.txt"
    sums_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return sums_path


def main() -> int:
    parser = argparse.ArgumentParser(description="Package npkide release artifacts.")
    parser.add_argument("--version", default=read_workspace_version(), help="Release version (default: Cargo.toml workspace version)")
    parser.add_argument("--out-dir", default=None, help="Output directory (default: release/v<version>)")
    args = parser.parse_args()

    version: str = args.version
    out_dir = Path(args.out_dir) if args.out_dir else (REPO_ROOT / "release" / f"v{version}")
    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    linux_bundle = build_linux_bundle(version, out_dir)
    vsix = build_vsix(version, out_dir)
    nvim_bundle = build_neovim_bundle(version, out_dir)
    sums = write_checksums(out_dir, [linux_bundle, vsix, nvim_bundle])

    for p in (linux_bundle, vsix, nvim_bundle, sums):
        print(f"{p.name} ({p.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
