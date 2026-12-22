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


if __name__ == "__main__":
    unittest.main()
