"""The release packager packs what is committed, never stray files.

Run: python3 -B -m unittest discover -s tests/packaging -v
"""

from __future__ import annotations

import importlib.util
import io
from pathlib import Path
import subprocess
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

    def problems(self, readme: str) -> list[str]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "meta").mkdir()
            (root / "meta" / "1.2.3.md").write_text("notes\n", encoding="utf-8")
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


if __name__ == "__main__":
    unittest.main()
