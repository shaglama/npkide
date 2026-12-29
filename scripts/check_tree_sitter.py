#!/usr/bin/env python3
"""Check the Tree-sitter grammar, and write its parser.

    python3 scripts/check_tree_sitter.py [--write] [--nitpick DIR]

The parser in `grammars/tree-sitter-nitpick/src/` is generated from
`grammar.js` and committed, so that an editor needs a C compiler and nothing
else to build it. This script checks that

  * the committed parser is the one `grammar.js` gives (`--write` writes it),
  * the corpus tests pass and the queries only name what the grammar has,
  * every `.npk` file of this repository parses, and every one of the
    compiler's (default `../nitpick`, left out when there is no checkout),
    except those that the compiler refuses for their syntax as well.

Needs the `tree-sitter` command, on PATH or named by TREE_SITTER, and a C
compiler. The generated files are compared byte by byte, so use the version
named below: https://github.com/tree-sitter/tree-sitter/releases
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
GRAMMAR = REPO / "grammars" / "tree-sitter-nitpick"
VERSION = "0.27.3"
# The newest interface that Neovim 0.10 reads.
ABI = "14"
GENERATED = (
    "src/parser.c",
    "src/grammar.json",
    "src/node-types.json",
    "src/tree_sitter/alloc.h",
    "src/tree_sitter/array.h",
    "src/tree_sitter/parser.h",
)
SYNTAX_REFUSED = re.compile(r"^// expect-error: NITPICK-(?:LEX|PARSE|MACRO)-", re.MULTILINE)
# The built-in functions as their reference writes them, and a template.
NOT_PROGRAMS = {"assets/docs-bundle/prelude.npk", "tools/lexer-parity/lexdump.npk"}


def tracked_programs(checkout: Path) -> list[Path]:
    listed = subprocess.run(
        ["git", "-C", str(checkout), "ls-files", "-z", "--", "*.npk"],
        check=True, capture_output=True, text=True,
    ).stdout
    return [checkout / name for name in listed.split("\0") if name]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--write", action="store_true", help="write the generated parser")
    parser.add_argument("--nitpick", type=Path, default=REPO.parent / "nitpick",
                        help="a checkout of the compiler (default: ../nitpick)")
    args = parser.parse_args()

    command = shutil.which(os.environ.get("TREE_SITTER") or "tree-sitter")
    if command is None:
        print("no `tree-sitter` command on PATH or in TREE_SITTER", file=sys.stderr)
        return 2
    version = subprocess.run([command, "--version"], check=True, capture_output=True, text=True)
    if version.stdout.split()[1:2] != [VERSION]:
        print(f"tree-sitter {VERSION} is needed, this is {version.stdout.strip()}", file=sys.stderr)
        return 2

    problems: list[str] = []
    with tempfile.TemporaryDirectory() as temp:
        # A copy, and a home of its own: the command writes into both.
        copy = Path(temp) / GRAMMAR.name
        shutil.copytree(GRAMMAR, copy)
        env = {
            **os.environ, "NO_COLOR": "1",
            "XDG_CACHE_HOME": f"{temp}/cache", "XDG_CONFIG_HOME": f"{temp}/config",
        }

        def run(*arguments: str) -> subprocess.CompletedProcess[str]:
            return subprocess.run([command, *arguments], cwd=copy, env=env, check=False,
                                  capture_output=True, text=True)

        made = run("generate", "--abi", ABI)
        if made.returncode != 0:
            print(made.stderr, file=sys.stderr)
            return 1
        for name in GENERATED:
            committed = GRAMMAR / name
            if args.write:
                committed.parent.mkdir(exist_ok=True)
                shutil.copyfile(copy / name, committed)
            elif not committed.is_file() or committed.read_bytes() != (copy / name).read_bytes():
                problems.append(f"{name} is not what grammar.js gives: run this with --write")

        corpus = run("test")
        if corpus.returncode != 0:
            problems.append(f"the corpus tests failed:\n{corpus.stdout}{corpus.stderr}")

        checkouts = [REPO, *([args.nitpick] if args.nitpick.is_dir() else [])]
        programs = [
            path for checkout in checkouts for path in tracked_programs(checkout)
            if path.relative_to(checkout).as_posix() not in NOT_PROGRAMS
        ]
        for query in sorted((copy / "queries").glob("*.scm")):
            result = run("query", str(query), str(programs[0]))
            if result.returncode != 0:
                problems.append(f"{query.name}: {result.stderr.strip()}")

        names = Path(temp) / "programs.txt"
        names.write_text("".join(f"{path}\n" for path in programs), encoding="utf-8")
        parsed = run("parse", "--quiet", "--paths", str(names))
        # A line for each file: its name, the time, and where the first error is.
        refused = {
            line.split("\t")[0].strip(): line.split("(", 1)[1]
            for line in parsed.stdout.splitlines()
            if "(ERROR" in line or "(MISSING" in line
        }
        for name, where in refused.items():
            if not SYNTAX_REFUSED.search(Path(name).read_text(encoding="utf-8")):
                problems.append(f"{name} does not parse: ({where}")
        if parsed.returncode != 0 and not refused:
            problems.append(f"tree-sitter parse: {parsed.stderr.strip()}")

    for problem in problems:
        print(problem, file=sys.stderr)
    if not problems:
        where = " and ".join(checkout.name for checkout in checkouts)
        print(f"Tree-sitter: {len(programs)} programs of {where} parse as the compiler has it")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
