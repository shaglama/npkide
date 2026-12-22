"""The lexer parity check fails when it compared nothing.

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
_spec.loader.exec_module(parity)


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
