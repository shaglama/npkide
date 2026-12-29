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
from contextlib import contextmanager
import gzip
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import tempfile
import stat
import sys
import tarfile
import tomllib
import zipfile
from xml.sax.saxutils import escape

REPO_ROOT = Path(__file__).resolve().parent.parent
BINARIES = ("nitpickd", "npkfmt", "nitpick-mcp-stdio", "npkdb")

ANVIL_WRAPPER = """#!/usr/bin/env sh
set -eu
# A link to this file, as in ~/.local/bin, is followed to the real folder.
SELF="$(readlink -f -- "$0")"
SELF_DIR="$(CDPATH= cd -- "$(dirname -- "$SELF")" && pwd)"
UI_DIST="$SELF_DIR/../share/nitpick-ide/ui-dist"
exec "$SELF_DIR/nitpickd" --serve-ui --ui-dist "$UI_DIST" "$@"
"""

CONTENT_TYPES_XML = """<?xml version="1.0" encoding="utf-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="json" ContentType="application/json" />
  <Default Extension="js" ContentType="application/javascript" />
  <Default Extension="map" ContentType="application/octet-stream" />
  <Default Extension="ts" ContentType="text/plain" />
  <Default Extension="txt" ContentType="text/plain" />
  <Default Extension="md" ContentType="text/markdown" />
  <Default Extension="vsixmanifest" ContentType="text/xml" />
  <Default Extension="xml" ContentType="text/xml" />
  <Override PartName="/extension/LICENSE" ContentType="text/plain" />
</Types>
"""

DEFAULT_SKIP_DIRS = {".nitpick", ".git", "__pycache__", "node_modules", "build", "target"}


def read_workspace_version() -> str:
    cargo_toml = tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    return str(cargo_toml["workspace"]["package"]["version"])


# Where the README names this release outside its download and tag links.
# Other versions in it, such as the solver's, are not this project's.
README_VERSION = r"(\d+\.\d+\.\d+)"
README_MENTIONS = (
    rf"\b(?:npkide|nitpick-vscode|neovim-nitpick)-{README_VERSION}",
    rf"\brelease/v{README_VERSION}",
    rf"\bmeta/{README_VERSION}\.md",
    rf"\b[Dd]ownload {README_VERSION}",
    rf"\bchanged in {README_VERSION}",
    rf"\b{README_VERSION} downloads\b",
)


def stale_readme_mentions(readme: str, version: str) -> list[str]:
    """README lines that name another release in a file name, path or sentence."""
    core = version.split("-", 1)[0]
    return [
        f"README.md:{number}: {match.group(0)!r} names {match.group(1)}, not {version}"
        for number, line in enumerate(readme.splitlines(), start=1)
        for pattern in README_MENTIONS
        for match in re.finditer(pattern, line)
        if match.group(1) != core
    ]


def check_version_consistency(version: str) -> None:
    """Every place the version is written down must agree, or the release
    ships an archive whose own README downloads the previous release."""
    problems: list[str] = []
    manifests = [
        REPO_ROOT / "package.json",
        *REPO_ROOT.glob("apps/*/package.json"),
        *REPO_ROOT.glob("packages/*/package.json"),
        REPO_ROOT / "grammars" / "tree-sitter-nitpick" / "package.json",
    ]
    for manifest in manifests:
        if not manifest.is_file():
            continue
        pkg = json.loads(manifest.read_text(encoding="utf-8"))
        if pkg.get("version") != version:
            problems.append(f"{manifest.relative_to(REPO_ROOT)}: version {pkg.get('version')!r}")
        for section in ("dependencies", "devDependencies", "peerDependencies"):
            for name, spec in pkg.get(section, {}).items():
                if name.startswith("@nitpick/") and spec != version:
                    problems.append(
                        f"{manifest.relative_to(REPO_ROOT)}: {name} pinned to {spec!r}"
                    )
    grammar = REPO_ROOT / "grammars" / "tree-sitter-nitpick" / "tree-sitter.json"
    if grammar.is_file():
        stated = json.loads(grammar.read_text(encoding="utf-8"))["metadata"]["version"]
        if stated != version:
            problems.append(f"{grammar.relative_to(REPO_ROOT)}: version {stated!r}")
    readme = (REPO_ROOT / "README.md").read_text(encoding="utf-8")
    linked = set(re.findall(r"releases/download/([^/]+)/", readme))
    if linked != {version}:
        problems.append(f"README.md download links point at {sorted(linked)}, not {version}")
    tagged = set(re.findall(r"releases/tag/([^/)\s]+)", readme))
    if tagged and tagged != {version}:
        problems.append(f"README.md tag links point at {sorted(tagged)}, not {version}")
    problems.extend(stale_readme_mentions(readme, version))
    unreleased = "meta/unreleased.md"
    if unreleased in readme and not (REPO_ROOT / unreleased).is_file():
        problems.append(f"README.md links to {unreleased}, whose notes are in meta/{version}.md now")
    if not (REPO_ROOT / "meta" / f"{version}.md").is_file():
        problems.append(f"meta/{version}.md (this release's notes) is missing")
    if problems:
        raise ValueError("version consistency check failed:\n  " + "\n  ".join(problems))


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
    skip = DEFAULT_SKIP_DIRS | (skip_dirs or set())
    for root, dirs, files in os.walk(src_dir):
        dirs[:] = sorted(d for d in dirs if d not in skip)
        root_path = Path(root)
        rel_root = root_path.relative_to(src_dir)
        for fname in sorted(files):
            if fname.endswith((".tsbuildinfo", ".pyc")):
                continue
            fpath = root_path / fname
            rel_path = (rel_root / fname).as_posix() if str(rel_root) != "." else fname
            add_file_to_tar(tf, fpath, f"{arc_prefix}/{rel_path}")


def git_lines(root: Path, *args: str) -> list[str]:
    """Runs git in `root` and returns its NUL-separated output."""
    out = subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True).stdout
    return [entry for entry in out.decode("utf-8", "surrogateescape").split("\0") if entry]


def dirty_paths(root: Path) -> list[str]:
    """Changed, staged or untracked files (`git status`), ignored ones left out.

    A release is packed from the commit, so these must not exist.
    """
    return git_lines(root, "status", "--porcelain=v1", "-z", "--untracked-files=all")


def tracked_files(root: Path, rel_dir: str) -> list[str]:
    """The files git tracks under `rel_dir`, as repository paths."""
    return sorted(git_lines(root, "ls-files", "-z", "--", rel_dir))


def add_source_dir_to_tar(tf: tarfile.TarFile, root: Path, rel_dir: str, arc_prefix: str,
                          skip_dirs: set[str] | None = None) -> None:
    """Adds the files git tracks under `rel_dir`, never untracked or ignored ones."""
    skip = DEFAULT_SKIP_DIRS | (skip_dirs or set())
    for rel in tracked_files(root, rel_dir):
        sub = PurePosixPath(rel).relative_to(rel_dir)
        if skip.intersection(sub.parts[:-1]) or sub.name.endswith((".tsbuildinfo", ".pyc")):
            continue
        add_file_to_tar(tf, root / rel, f"{arc_prefix}/{sub.as_posix()}")


@contextmanager
def reproducible_tar(path: Path):
    # Tar member times alone do not control the timestamp in the gzip header.
    with gzip.GzipFile(filename=str(path), mode="wb", mtime=0) as gz:
        with tarfile.open(fileobj=gz, mode="w") as tf:
            yield tf


def npm_notices(packages: tuple[str, ...]) -> bytes:
    """Collect notices for the JS packages shipped in the compiled assets."""
    notices = []
    for name in packages:
        root = REPO_ROOT / "node_modules" / name
        if not (root / "package.json").is_file() and "/node_modules/" in name:
            # Support npm hoisting (e.g. vscode-languageclient/node_modules/semver -> semver).
            hoisted = REPO_ROOT / "node_modules" / name.rsplit("/node_modules/", 1)[-1]
            if (hoisted / "package.json").is_file():
                root = hoisted
        package = json.loads((root / "package.json").read_text(encoding="utf-8"))
        files = sorted(p for p in root.iterdir() if p.is_file() and
                       p.name.lower().startswith(("license", "licence", "thirdpartynotices")))
        if not files:
            raise FileNotFoundError(f"Missing notice for {name}")
        notices.append(f"{package['name']} {package['version']}")
        notices.extend(p.read_text(encoding="utf-8").strip() for p in files)
    return ("\n\n".join(notices) + "\n").encode("utf-8")


NOTICE_FILE = re.compile(r"(?:licen[sc]e|copying|copyright|notice|unlicense)", re.IGNORECASE)


def crate_notices(metadata: dict, binaries: tuple[str, ...]) -> bytes:
    """Collect notices for the crates compiled into `binaries`.

    `metadata` is what `cargo metadata` prints. Crates used only to build or to
    test are left out. A text that several crates share is given once.
    """
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    pending = [i for i, p in packages.items() if p["source"] is None and p["name"] in binaries]
    shipped: set[str] = set()
    while pending:
        current = pending.pop()
        if current in shipped:
            continue
        shipped.add(current)
        pending.extend(dep["pkg"] for dep in nodes[current]["deps"]
                       if any(kind["kind"] is None for kind in dep["dep_kinds"]))
    crates = sorted((packages[i] for i in shipped if packages[i]["source"] is not None),
                    key=lambda p: (p["name"], p["version"]))
    users: dict[str, list[str]] = {}
    for crate in crates:
        folder = Path(crate["manifest_path"]).parent
        files = sorted(p for p in folder.iterdir() if p.is_file() and NOTICE_FILE.match(p.name))
        if not files:
            raise FileNotFoundError(f"Missing notice for {crate['name']} {crate['version']}")
        for path in files:
            text = path.read_text(encoding="utf-8").strip()
            names = users.setdefault(text, [])
            if (name := f"{crate['name']} {crate['version']}") not in names:
                names.append(name)
    listing = [f"{c['name']} {c['version']} ({c['license']})" for c in crates]
    parts = ["Rust crates compiled into the programs in bin/, with the licence each states:",
             "\n".join(listing)]
    for text, names in users.items():
        parts.append("=" * 72 + "\n" + ", ".join(names) + "\n" + "=" * 72)
        parts.append(text)
    return ("\n\n".join(parts) + "\n").encode("utf-8")


def cargo_metadata() -> dict:
    """The locked dependency graph for the archive's own platform."""
    out = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1",
         "--filter-platform", "x86_64-unknown-linux-gnu"],
        cwd=REPO_ROOT, check=True, capture_output=True,
    ).stdout
    return json.loads(out)


def rust_library_notice() -> bytes:
    """The Rust standard library's own notice, which rustc installs."""
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], cwd=REPO_ROOT, text=True).strip()
    return (Path(sysroot) / "share" / "doc" / "rust" / "COPYRIGHT-library.html").read_bytes()


def build_linux_bundle(version: str, out_dir: Path) -> Path:
    bundle_name = f"npkide-{version}-linux-x86_64"
    archive_path = out_dir / f"{bundle_name}.tar.gz"
    release_dir = REPO_ROOT / "target" / "release"
    ui_dist_dir = REPO_ROOT / "apps" / "nitpick-ide" / "dist"

    for bin_name in BINARIES:
        p = release_dir / bin_name
        if not p.is_file():
            raise FileNotFoundError(f"Missing release binary: {p}")
        reported = subprocess.check_output([p, "--version"], text=True, timeout=10).strip()
        if reported != f"{bin_name} {version}":
            raise ValueError(f"Version mismatch for {p}: {reported}")
    if not (ui_dist_dir / "index.html").is_file():
        raise FileNotFoundError(f"Missing built UI bundle: {ui_dist_dir / 'index.html'}")

    with reproducible_tar(archive_path) as tf:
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
        add_source_dir_to_tar(
            tf,
            REPO_ROOT,
            "packaging/onboarding",
            f"{bundle_name}/share/nitpick-ide/onboarding",
        )
        add_source_dir_to_tar(
            tf,
            REPO_ROOT,
            "grammars",
            f"{bundle_name}/share/nitpick-ide/grammars",
            skip_dirs={"node_modules", "build", ".git"},
        )
        add_source_dir_to_tar(tf, REPO_ROOT, "docs", f"{bundle_name}/docs")
        for rel in (
            "README.md",
            "packages/nitpick-vscode/README.md",
            "editors/neovim-nitpick/README.md",
            "packaging/onboarding/06_inverted_mcp_harness.md",
        ):
            add_file_to_tar(tf, REPO_ROOT / rel, f"{bundle_name}/{rel}", mode=0o644)
        # Every release record, discovered rather than listed: a hardcoded
        # list silently omitted the newest release's own notes.
        for rel in tracked_files(REPO_ROOT, "meta"):
            meta_file = PurePosixPath(rel)
            if meta_file.parent.as_posix() != "meta" or meta_file.suffix != ".md":
                continue
            add_file_to_tar(
                tf, REPO_ROOT / rel, f"{bundle_name}/meta/{meta_file.name}", mode=0o644,
            )
        notices = npm_notices((
            "react", "react-dom", "scheduler", "dockview", "dockview-react", "dockview-core",
            "monaco-editor", "@vscode/diff", "@xterm/xterm", "@xterm/addon-fit", "dompurify",
            "marked",
        ))
        add_bytes_to_tar(tf, f"{bundle_name}/UI-NOTICES.txt", notices, 0o644)
        add_bytes_to_tar(tf, f"{bundle_name}/RUST-NOTICES.txt",
                         crate_notices(cargo_metadata(), BINARIES), 0o644)
        add_bytes_to_tar(tf, f"{bundle_name}/RUST-LIBRARY-NOTICES.html", rust_library_notice(), 0o644)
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
    if pkg["version"] != version:
        raise ValueError("VS Code manifest and workspace versions differ")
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
    engine = str(pkg.get("engines", {}).get("vscode", "^1.90.0"))

    vsix_manifest = f"""<?xml version="1.0" encoding="utf-8"?>
<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011">
  <Metadata>
    <Identity Language="en-US" Id="{escape(ext_id)}" Version="{escape(version)}" Publisher="{escape(publisher)}" />
    <DisplayName>{escape(display_name)}</DisplayName>
    <Description xml:space="preserve">{escape(description)}</Description>
    <License>extension/LICENSE</License>
    <Categories>Programming Languages,Formatters</Categories>
    <Properties>
      <Property Id="Microsoft.VisualStudio.Code.Engine" Value="{escape(engine)}" />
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
        write_zip_bytes(zf, "extension/dist/extension.js", (vscode_dist / "extension.js").read_bytes())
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
        write_zip_bytes(zf, "extension/README.md", (vscode_dir / "README.md").read_bytes())
        notices = npm_notices((
            "vscode-languageclient", "vscode-jsonrpc", "vscode-languageserver-protocol",
            "vscode-languageserver-types", "vscode-languageclient/node_modules/semver",
            "minimatch", "brace-expansion", "balanced-match",
        ))
        write_zip_bytes(zf, "extension/THIRD-PARTY-NOTICES.txt", notices)

    return vsix_path


def build_neovim_bundle(version: str, out_dir: Path) -> Path:
    bundle_name = f"neovim-nitpick-{version}"
    archive_path = out_dir / f"{bundle_name}.tar.gz"

    grammar = "grammars/tree-sitter-nitpick"
    with reproducible_tar(archive_path) as tf:
        add_source_dir_to_tar(tf, REPO_ROOT, "editors/neovim-nitpick", bundle_name)
        # The queries where Neovim looks for them, and what the README's
        # command compiles the parser from.
        add_source_dir_to_tar(tf, REPO_ROOT, f"{grammar}/queries", f"{bundle_name}/queries/nitpick")
        for rel in tracked_files(REPO_ROOT, f"{grammar}/src"):
            if rel.endswith((".c", ".h")):
                inside = PurePosixPath(rel).relative_to(f"{grammar}/src")
                add_file_to_tar(tf, REPO_ROOT / rel, f"{bundle_name}/tree-sitter/{inside}")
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
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[\w.-]+)?", version):
        parser.error("expected a release version such as 0.0.3")
    if version != read_workspace_version():
        parser.error(
            f"--version {version} does not match the Cargo.toml workspace version "
            f"{read_workspace_version()}; bump the workspace version instead"
        )
    check_version_consistency(version)
    # Pack the commit: the archives' source files come from git, and a
    # changed or untracked file would make them differ from it.
    dirty = dirty_paths(REPO_ROOT)
    if dirty:
        parser.error(
            "commit or remove these changes first; a release is packed from the commit:\n  "
            + "\n  ".join(dirty)
        )
    out_dir.mkdir(parents=True, exist_ok=True)
    # Never remove user files from --out-dir. Publish only the four artifacts
    # after all builds and checksums have succeeded.
    with tempfile.TemporaryDirectory(dir=out_dir) as staging:
        stage = Path(staging)
        artifacts = [
            build_linux_bundle(version, stage),
            build_vsix(version, stage),
            build_neovim_bundle(version, stage),
        ]
        artifacts.append(write_checksums(stage, artifacts))
        for p in artifacts:
            print(f"{p.name} ({p.stat().st_size} bytes)")
            p.replace(out_dir / p.name)
    return 0


if __name__ == "__main__":
    sys.exit(main())
