"""The release packager packs what is committed, never stray files.

Run: python3 -B -m unittest discover -s tests/packaging -v
"""

from __future__ import annotations

import importlib.util
import io
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
_spec = importlib.util.spec_from_file_location("package_release", REPO / "scripts" / "package_release.py")
assert _spec and _spec.loader
package_release = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(package_release)


def git(root: Path, *args: str) -> None:
    subprocess.run(
        ["git", "-C", str(root), "-c", "user.name=test", "-c", "user.email=test@example.invalid",
         "-c", "commit.gpgsign=false", *args],
        check=True, capture_output=True,
    )


class SourceFiles(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        git(self.root, "init", "-q")
        (self.root / "docs" / "sub").mkdir(parents=True)
        (self.root / "docs" / "a.md").write_text("a\n", encoding="utf-8")
        (self.root / "docs" / "sub" / "b.md").write_text("b\n", encoding="utf-8")
        (self.root / ".gitignore").write_text("*.log\n", encoding="utf-8")
        git(self.root, "add", "-A")
        git(self.root, "commit", "-q", "-m", "files")

    def packed(self) -> list[str]:
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w") as tf:
            package_release.add_source_dir_to_tar(tf, self.root, "docs", "pkg/docs")
        with tarfile.open(fileobj=io.BytesIO(buf.getvalue())) as tf:
            return sorted(tf.getnames())

    def test_only_tracked_files_are_packed(self) -> None:
        (self.root / "docs" / "stray.md").write_text("not committed\n", encoding="utf-8")
        (self.root / "docs" / "build.log").write_text("ignored\n", encoding="utf-8")
        self.assertEqual(self.packed(), ["pkg/docs/a.md", "pkg/docs/sub/b.md"])

    def test_changed_and_untracked_files_are_reported(self) -> None:
        self.assertEqual(package_release.dirty_paths(self.root), [])
        (self.root / "docs" / "a.md").write_text("changed\n", encoding="utf-8")
        (self.root / "docs" / "new.md").write_text("new\n", encoding="utf-8")
        (self.root / "docs" / "build.log").write_text("ignored\n", encoding="utf-8")
        dirty = package_release.dirty_paths(self.root)
        self.assertTrue(any(d.endswith("docs/a.md") for d in dirty), dirty)
        self.assertTrue(any(d.endswith("docs/new.md") for d in dirty), dirty)
        self.assertFalse(any("build.log" in d for d in dirty), dirty)


    def test_a_changed_tree_is_never_packed(self) -> None:
        (self.root / "docs" / "new.md").write_text("new\n", encoding="utf-8")
        out = self.root / "out"
        stderr = io.StringIO()
        with (
            mock.patch.object(package_release, "REPO_ROOT", self.root),
            mock.patch.object(package_release, "read_workspace_version", return_value="1.2.3"),
            mock.patch.object(package_release, "check_version_consistency"),
            # Nothing past the check may run, whatever it would do.
            mock.patch.object(package_release.tempfile, "TemporaryDirectory",
                              side_effect=AssertionError("packing went on")),
            mock.patch("sys.argv", ["package_release.py", "--version", "1.2.3", "--out-dir", str(out)]),
            mock.patch("sys.stderr", stderr),
            self.assertRaises(SystemExit) as stopped,
        ):
            package_release.main()
        self.assertNotEqual(stopped.exception.code, 0)
        self.assertIn("docs/new.md", stderr.getvalue())
        self.assertFalse(out.exists())


class CrateNotices(unittest.TestCase):
    """The archive carries the notices of the crates its programs contain."""

    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.packages: list[dict] = []
        self.nodes: list[dict] = []

    def crate(self, name: str, deps: dict[str, str | None], files: dict[str, str], *, ours: bool = False) -> None:
        folder = self.root / name
        folder.mkdir()
        for file, text in files.items():
            (folder / file).write_text(text, encoding="utf-8")
        self.packages.append({"id": name, "name": name, "version": "1.0.0", "license": "MIT",
                              "source": None if ours else "registry",
                              "manifest_path": str(folder / "Cargo.toml")})
        self.nodes.append({"id": name, "deps": [
            {"pkg": dep, "dep_kinds": [{"kind": kind}]} for dep, kind in deps.items()]})

    def notices(self) -> str:
        metadata = {"packages": self.packages, "resolve": {"nodes": self.nodes}}
        return package_release.crate_notices(metadata, ("tool",)).decode("utf-8")

    def test_every_shipped_crate_is_listed_with_its_notice(self) -> None:
        self.crate("tool", {"ours": None}, {}, ours=True)
        self.crate("ours", {"direct": None, "tester": "dev", "builder": "build"}, {}, ours=True)
        self.crate("direct", {"deep": None}, {"LICENSE-MIT": "Copyright Direct\n", "NOTICE": "Made by Direct\n"})
        self.crate("deep", {}, {"license.txt": "Copyright Deep\n"})
        self.crate("twin", {}, {"LICENSE": "Copyright Direct\n"})
        self.nodes[-2]["deps"].append({"pkg": "twin", "dep_kinds": [{"kind": None}]})
        self.crate("tester", {}, {"LICENSE": "Copyright Tester\n"})
        self.crate("builder", {}, {"LICENSE": "Copyright Builder\n"})
        self.crate("unrelated", {}, {"LICENSE": "Copyright Unrelated\n"})
        text = self.notices()
        for expected in ("deep 1.0.0 (MIT)", "direct 1.0.0 (MIT)", "twin 1.0.0 (MIT)",
                         "Copyright Deep", "Made by Direct"):
            self.assertIn(expected, text)
        # A text two crates share is printed once, under both names.
        self.assertEqual(text.count("Copyright Direct"), 1)
        for absent in ("Tester", "Builder", "Unrelated", "ours 1.0.0"):
            self.assertNotIn(absent, text)

    def test_a_crate_without_a_notice_stops_the_release(self) -> None:
        self.crate("tool", {"bare": None}, {}, ours=True)
        self.crate("bare", {}, {"README.md": "no licence here\n"})
        with self.assertRaisesRegex(FileNotFoundError, "bare"):
            self.notices()


class ReadmeVersion(unittest.TestCase):
    """Every place the README names this release is checked, not only its links."""

    README = (
        "[Download 1.2.3](https://example.invalid/releases/tag/1.2.3) and "
        "[what changed in 1.2.3](meta/1.2.3.md).\n"
        "If the 1.2.3 downloads are missing, build from source.\n"
        "[Archive](https://example.invalid/releases/download/1.2.3/npkide-1.2.3-linux-x86_64.tar.gz)\n"
        "tar -xzf npkide-1.2.3-linux-x86_64.tar.gz\n"
        "code --install-extension nitpick-vscode-1.2.3.vsix\n"
        "tar -xzf neovim-nitpick-1.2.3.tar.gz\n"
        "(cd release/v1.2.3 && sha256sum --check SHA256SUMS.txt)\n"
        "Open 127.0.0.1:4317. Z3 4.8.12 is older; use VS Code 1.90 or later.\n"
    )

    def problems(self, readme: str, unreleased: str | None = None) -> list[str]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "meta").mkdir()
            (root / "meta" / "1.2.3.md").write_text("notes\n", encoding="utf-8")
            if unreleased is not None:
                (root / "meta" / "unreleased.md").write_text(unreleased, encoding="utf-8")
            (root / "README.md").write_text(readme, encoding="utf-8")
            with mock.patch.object(package_release, "REPO_ROOT", root):
                try:
                    package_release.check_version_consistency("1.2.3")
                except ValueError as e:
                    return str(e).splitlines()[1:]
        return []

    def test_a_readme_that_names_only_this_release_passes(self) -> None:
        self.assertEqual(self.problems(self.README), [])

    def test_each_stale_mention_is_reported(self) -> None:
        for current, stale in (
            ("Download 1.2.3", "Download 1.2.2"),
            ("changed in 1.2.3", "changed in 1.2.2"),
            ("meta/1.2.3.md", "meta/1.2.2.md"),
            ("the 1.2.3 downloads", "the 1.2.2 downloads"),
            ("xzf npkide-1.2.3", "xzf npkide-1.2.2"),
            ("nitpick-vscode-1.2.3", "nitpick-vscode-1.2.2"),
            ("neovim-nitpick-1.2.3", "neovim-nitpick-1.2.2"),
            ("release/v1.2.3", "release/v1.2.2"),
        ):
            with self.subTest(stale=stale):
                self.assertEqual(self.README.count(current), 1)
                found = self.problems(self.README.replace(current, stale))
                self.assertEqual(len(found), 1, found)
                self.assertIn("1.2.2", found[0])

    def test_a_link_to_notes_that_a_release_took_in_is_reported(self) -> None:
        link = "Since then: [notes](meta/unreleased.md).\n"
        found = self.problems(self.README + link)
        self.assertEqual(len(found), 1, found)
        self.assertIn("meta/unreleased.md", found[0])
        self.assertEqual(self.problems(self.README + link, unreleased="more\n"), [])


class ShippedScripts(unittest.TestCase):
    def test_anvil_starts_through_a_link(self) -> None:
        """`ln -s .../bin/anvil ~/.local/bin/anvil` looked for nitpickd beside the link."""
        with tempfile.TemporaryDirectory(prefix="a folder ") as tmp:
            bin_dir = Path(tmp) / "npkide" / "bin"
            bin_dir.mkdir(parents=True)
            for name, text in (
                ("anvil", package_release.ANVIL_WRAPPER),
                ("nitpickd", "#!/bin/sh\nprintf '%s\\n' \"$0\" \"$@\"\n"),
            ):
                (bin_dir / name).write_text(text, encoding="utf-8")
                (bin_dir / name).chmod(0o755)
            links = Path(tmp) / "links"
            links.mkdir()
            (links / "anvil").symlink_to(Path("..") / "npkide" / "bin" / "anvil")
            (links / "again").symlink_to("anvil")
            for start in (bin_dir / "anvil", links / "anvil", links / "again"):
                with self.subTest(start=start.name):
                    run = subprocess.run(
                        [str(start), "--workspace", "my project"],
                        capture_output=True, text=True, check=True,
                    )
                    real = bin_dir.resolve()
                    self.assertEqual(run.stdout.splitlines(), [
                        str(real / "nitpickd"), "--serve-ui",
                        "--ui-dist", f"{real}/../share/nitpick-ide/ui-dist",
                        "--workspace", "my project",
                    ])

    def test_the_neovim_plugin_brings_the_grammar_along(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            bundle = package_release.build_neovim_bundle("1.2.3", Path(tmp))
            with tarfile.open(bundle) as tf:
                names = {name.removeprefix("neovim-nitpick-1.2.3/") for name in tf.getnames()}
        self.assertLessEqual({
            "LICENSE", "README.md", "ftdetect/nitpick.lua", "ftplugin/nitpick.lua",
            "indent/nitpick.lua", "lua/nitpick/init.lua", "plugin/nitpick.lua",
            "queries/nitpick/highlights.scm", "tree-sitter/parser.c", "tree-sitter/scanner.c",
            "tree-sitter/tree_sitter/parser.h",
        }, names)

    def test_the_lldb_formatters_pass_their_own_checks(self) -> None:
        subprocess.run(
            [sys.executable, "-B", str(REPO / "tools" / "lldb" / "npk_lldb_formatters.py"), "--self-test"],
            check=True, capture_output=True,
        )


if __name__ == "__main__":
    unittest.main()
