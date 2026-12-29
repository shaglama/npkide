"""The lexer parity check fails when it compared nothing, and answers the same
whether it works on one file at a time or on several.

Run: python3 -B -m unittest discover -s tests/packaging -v
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
_spec = importlib.util.spec_from_file_location("check_lexer_parity", REPO / "scripts" / "check_lexer_parity.py")
assert _spec and _spec.loader
parity = importlib.util.module_from_spec(_spec)
# The processes that share the work look the module up by its name.
sys.modules["check_lexer_parity"] = parity
_spec.loader.exec_module(parity)


# Stands in for both lexers: `x` is an identifier wherever it is written, the
# editor's one is wrong about a file with a `?` in it, and the compiler's one
# stops on a file with a `!`.
COMPILER_LEXER = r"""#!/usr/bin/env python3
import re, sys
text = open(sys.argv[1], encoding="utf-8").read()
if "!" in text:
    sys.exit(3)
with open(sys.argv[2], "w") as out:
    for word in re.finditer("x", text):
        out.write(f"T 1 {word.start()} 1\n")
"""
EDITOR_LEXER = r"""#!/usr/bin/env python3
import re, sys
for path in open(sys.argv[2], encoding="utf-8").read().splitlines():
    print("F", path)
    try:
        text = open(path, encoding="utf-8").read()
    except UnicodeDecodeError:
        print("X", path)
        continue
    for word in re.finditer("x", text):
        print("T", "INT_LIT" if "?" in text else "IDENT", word.start(), 1)
"""


class SeveralFilesAtOnce(unittest.TestCase):
    def report(self, root: Path, jobs: int) -> tuple[int, str]:
        argv = ["check_lexer_parity.py", "--nitpick", str(root), "--corpus", str(root / "corpus"),
                "--ide-lexdump", str(root / "editor"), "--jobs", str(jobs)]
        out = io.StringIO()
        with (
            mock.patch.object(sys, "argv", argv),
            mock.patch.object(parity, "token_kind_names", return_value={1: "Ident"}),
            mock.patch.object(parity, "build_compiler_lexdump", return_value=root / "compiler"),
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(out),
        ):
            code = parity.main()
        return code, out.getvalue()

    def test_the_report_is_the_same(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, text in (("compiler", COMPILER_LEXER), ("editor", EDITOR_LEXER)):
                (root / name).write_text(text, encoding="utf-8")
                (root / name).chmod(0o755)
            corpus = root / "corpus"
            corpus.mkdir()
            for index in range(60):
                mark = {7: "?", 20: "!", 41: "?"}.get(index, "")
                (corpus / f"f{index:02d}.npk").write_text("x " * index + mark, encoding="utf-8")
            (corpus / "f99.npk").write_bytes(b"\xff\xfe")
            with mock.patch.object(parity, "written_cases", return_value=[]):
                one_code, one = self.report(root, jobs=1)
                four_code, four = self.report(root, jobs=4)
        self.assertEqual(one, four)
        self.assertEqual((one_code, four_code), (1, 1))
        self.assertIn("59 files compared", one)
        self.assertIn("2 differ, 1 skipped (not UTF-8)", one)
        self.assertLess(one.index("f07.npk"), one.index("f41.npk"))
        self.assertIn("f20.npk (exit 3)", one)


class NothingComparedFails(unittest.TestCase):
    def run_with_a_dumper_that_always_stops(self) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "a.npk"
            source.write_text("mod:a;\n", encoding="utf-8")
            # The compiler-side dumper exits without writing its answer, as it
            # does when the compiler's own lexer stops.
            dumper = root / "dumper"
            dumper.write_text("#!/bin/sh\nexit 3\n", encoding="utf-8")
            dumper.chmod(0o755)
            argv = ["check_lexer_parity.py", "--nitpick", str(root), "--corpus", str(source),
                    "--ide-lexdump", str(dumper)]
            out = io.StringIO()
            with (
                mock.patch.object(sys, "argv", argv),
                mock.patch.object(parity, "token_kind_names", return_value={}),
                mock.patch.object(parity, "build_compiler_lexdump", return_value=dumper),
                mock.patch.object(parity, "written_cases", return_value=[]),
                mock.patch.object(parity, "ide_views", side_effect=lambda _l, paths, _w: {
                    str(p): ([], []) for p in paths
                }),
                contextlib.redirect_stdout(out),
                contextlib.redirect_stderr(out),
            ):
                code = parity.main()
            return code, out.getvalue()

    def test_zero_files_compared_is_a_failure(self) -> None:
        code, output = self.run_with_a_dumper_that_always_stops()
        self.assertIn("0 files compared", output)
        self.assertNotEqual(code, 0, output)
        self.assertIn("nothing was compared", output)


if __name__ == "__main__":
    unittest.main()
