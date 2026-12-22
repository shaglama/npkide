#!/usr/bin/env python3
"""Compare the editor's lexer with the Nitpick compiler's own, token by token.

The formatter, the quick fixes, the highlighting and the analyzers all stand on
`crates/nitpick-syntax`'s lexer, and each is only right while that lexer splits
a file into the same tokens the compiler does. This script checks exactly that.
It builds a small Nitpick program around the compiler's lexer
(`tools/lexer-parity/lexdump.npk`), runs it and the editor's lexer over every
`.npk` file under a folder, and reports each file where they differ in

  * where a token begins or ends, or what class it is (for a file neither lexer
    complains about), or
  * which lexical diagnostics (NITPICK-LEX-001 to -009) are reported, and where.

With `--formatter` it also formats each file with `npkfmt` and checks that the
compiler's lexer reads the same tokens from the result, which is the promise the
formatter makes, checked by the compiler instead of by the editor's own lexer.

Needs: a Nitpick checkout (default `../nitpick`), `npkc`, LLVM 20's `llc` and
`ld.lld` on PATH, the runtime object `npkrt.o` (beside `npkc`, or `NPKRT_O`),
and a built workspace (`cargo build --locked --workspace` and
`cargo build --locked -p nitpick-syntax --example lexdump`). Nothing is written
into the checkout. Exit status: 0 when every file agrees, 1 when any differs,
2 when the comparison could not be set up.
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
TEMPLATE = REPO / "tools" / "lexer-parity" / "lexdump.npk"
CASES = REPO / "tools" / "lexer-parity" / "cases.json"

# How the editor's kinds map onto the classes compared. Anything not listed is
# an operator or punctuation mark, which the token's own text settles.
IDE_CLASS = {
    "IDENT": "ident",
    "KEYWORD": "keyword",
    "INT_LIT": "int",
    "INVALID_PREFIX_NUM": "int",
    "FLOAT_LIT": "float",
    "CHAR_LIT": "char",
    "STRING_LIT": "string",
    "RAW_STRING_LIT": "raw-string",
    "BLOCK_STRING_LIT": "block-string",
    "TEMPLATE_STRING": "template",
    "ERROR": "error",
}
COMPILER_CLASS = {
    "Ident": "ident",
    "IntLit": "int",
    "FloatLit": "float",
    "CharLit": "char",
    "StringLit": "string",
    "RawStringLit": "raw-string",
    "MultiStringLit": "block-string",
    "Error": "error",
}


class SetupError(Exception):
    pass


def run(cmd, **kwargs):
    return subprocess.run(cmd, capture_output=True, text=True, **kwargs)


def find_tool(name: str) -> str:
    path = shutil.which(name)
    if not path:
        raise SetupError(f"`{name}` is not on PATH")
    return path


def runtime_object(npkc: str) -> str:
    candidates = [os.environ.get("NPKRT_O"), str(Path(npkc).resolve().parent / "npkrt.o")]
    for candidate in candidates:
        if candidate and Path(candidate).is_file():
            return candidate
    raise SetupError("npkrt.o was not found beside npkc; set NPKRT_O")


def token_kind_names(frontend: Path) -> dict[int, str]:
    text = (frontend / "token_kind.npk").read_text(encoding="utf-8")
    names = {int(value): name for name, value in re.findall(r"^\s*(\w+)\s*=\s*(\d+)i32;", text, re.M)}
    for needed in ("Eof", "TemplateStart", "TemplateEnd", "Ident", "IntLit"):
        if needed not in names.values():
            raise SetupError(f"token_kind.npk has no `{needed}`; has the compiler's token table changed?")
    return names


def build_compiler_lexdump(nitpick: Path, work: Path) -> Path:
    """Builds the dumper against `nitpick` inside `work` and returns the binary."""
    frontend = (nitpick / "src" / "frontend").resolve()
    if not (frontend / "lexer.npk").is_file():
        raise SetupError(f"{nitpick} is not a Nitpick checkout (no src/frontend/lexer.npk)")
    npkc, llc, lld = find_tool("npkc"), find_tool("llc"), find_tool("ld.lld")
    runtime = runtime_object(npkc)
    template = TEMPLATE.read_text(encoding="utf-8").replace("@FRONTEND@", str(frontend))
    source = work / "lexdump.npk"

    # First pass with no named arms: the compiler refuses it, and its reach
    # listing says which arms this compiler version wants.
    source.write_text(template.replace("@ARMS@\n", ""), encoding="utf-8")
    reach = work / "reach.txt"
    run([npkc, str(source), "-o", str(work / "probe.ll"), "--reach", str(reach)])
    if not reach.is_file():
        raise SetupError("npkc wrote no reach listing for the dumper; is this npkc too old for --reach?")
    arms = []
    for line in reach.read_text(encoding="utf-8").splitlines():
        module, sep, names = line.partition(":")
        if not sep or not re.fullmatch(r"\w+", module.strip()):
            continue
        for name in names.split():
            if not re.fullmatch(r"\w+", name):
                continue
            arm = name if module.strip() == "bare" else f"{module.strip()}.{name}"
            arms.append(f"        ({arm}) {{ exit 90i32; }},")
    source.write_text(template.replace("@ARMS@", "\n".join(arms)), encoding="utf-8")

    ir, obj, binary = work / "lexdump.ll", work / "lexdump.o", work / "lexdump"
    built = run([npkc, str(source), "-o", str(ir)])
    if built.returncode != 0 or not ir.is_file():
        raise SetupError(f"npkc could not build the dumper:\n{built.stderr.strip()[:2000]}")
    for cmd in (
        [llc, "-O0", "-filetype=obj", "-relocation-model=static", str(ir), "-o", str(obj)],
        [lld, "-static", "-o", str(binary), str(obj), runtime],
    ):
        step = run(cmd)
        if step.returncode != 0:
            raise SetupError(f"{Path(cmd[0]).name} failed on the dumper:\n{step.stderr.strip()[:2000]}")
    return binary


def compiler_view(binary: Path, path: Path, out: Path, kinds: dict[int, str]):
    """The compiler's tokens (templates folded into one) and diagnostics for one file."""
    out.unlink(missing_ok=True)
    done = subprocess.run([str(binary), str(path), str(out)], capture_output=True)
    if not out.is_file():
        return None, f"exit {done.returncode}"
    tokens, diags = [], []
    depth, open_start = 0, 0
    for line in out.read_text(encoding="ascii").splitlines():
        parts = line.split()
        if parts[0] == "D":
            diags.append((parts[1], int(parts[2])))
            continue
        name = kinds.get(int(parts[1]), f"#{parts[1]}")
        offset, length = int(parts[2]), int(parts[3])
        if name == "Eof":
            continue
        if name == "TemplateStart":
            if depth == 0:
                open_start = offset
            depth += 1
            continue
        if name == "TemplateEnd" and depth > 0:
            depth -= 1
            if depth == 0:
                tokens.append(("template", open_start, offset + length - open_start))
            continue
        if depth > 0:
            continue
        cls = COMPILER_CLASS.get(name) or ("keyword" if name.startswith("Kw") else "op")
        tokens.append((cls, offset, length))
    if depth > 0:
        # The file ended inside a template (in an interpolation, say, where the
        # compiler's lexer has no complaint of its own): it runs to the end.
        tokens.append(("template", open_start, path.stat().st_size - open_start))
    return (tokens, diags), None


def ide_views(lexdump: Path, paths: list[Path], work: Path):
    """The editor's tokens and diagnostics for every file, from one run."""
    listing = work / "files.txt"
    listing.write_text("".join(f"{p}\n" for p in paths), encoding="utf-8")
    done = subprocess.run([str(lexdump), "--list", str(listing)], capture_output=True, text=True)
    if done.returncode != 0:
        raise SetupError(f"the editor's lexdump failed:\n{done.stderr.strip()[:2000]}")
    views: dict[str, object] = {}
    current = None
    for line in done.stdout.splitlines():
        tag, _, rest = line.partition(" ")
        if tag == "F":
            current = ([], [])
            views[rest] = current
        elif tag == "X":
            views[list(views)[-1]] = None
            current = None
        elif current is not None and tag == "T":
            kind, offset, length = rest.split()
            current[0].append((IDE_CLASS.get(kind, "op"), int(offset), int(length)))
        elif current is not None and tag == "D":
            code, offset = rest.split()
            current[1].append((code, int(offset)))
    return views


def normalise_diags(diags):
    """Diagnostics as a sorted set. An unterminated template is compared by
    code alone: the compiler marks the last part it read, the editor the
    opening backtick."""
    return sorted({(code, -1 if code == "NITPICK-LEX-006" else offset) for code, offset in diags})


def describe(source: bytes, token) -> str:
    cls, offset, length = token
    text = source[offset : offset + length].decode("utf-8", "replace")
    if len(text) > 40:
        text = text[:37] + "..."
    line = source.count(b"\n", 0, offset) + 1
    return f"line {line}: {cls} {text!r} (offset {offset}, {length} bytes)"


def compare_file(path: Path, compiler, ide) -> list[str]:
    source = path.read_bytes()
    c_tokens, c_diags = compiler
    i_tokens, i_diags = ide
    problems = []
    cd, idg = normalise_diags(c_diags), normalise_diags(i_diags)
    # The compiler keeps at most 256 diagnostics; past that, compare the part it kept.
    if len(c_diags) >= 256:
        idg = [d for d in idg if d in cd]
    if cd != idg:
        only_c = [d for d in cd if d not in idg]
        only_i = [d for d in idg if d not in cd]
        if only_c:
            problems.append("only the compiler reports: " + ", ".join(f"{c} at {o}" for c, o in only_c[:6]))
        if only_i:
            problems.append("only the editor reports: " + ", ".join(f"{c} at {o}" for c, o in only_i[:6]))
    if not c_diags and not i_diags and c_tokens != i_tokens:
        for index, (a, b) in enumerate(zip(c_tokens, i_tokens)):
            if a != b:
                problems.append(f"token {index} differs: compiler {describe(source, a)}; editor {describe(source, b)}")
                break
        else:
            problems.append(f"token count differs: compiler {len(c_tokens)}, editor {len(i_tokens)}")
    return problems


def formatter_check(npkfmt: Path, binary: Path, path: Path, work: Path, kinds, original) -> list[str]:
    """Formats `path` and has the compiler's lexer confirm the tokens are the same."""
    done = subprocess.run([str(npkfmt), "--stdin"], input=path.read_bytes(), capture_output=True)
    if done.returncode not in (0, 1):
        return [f"npkfmt refused the file: {done.stderr.decode('utf-8', 'replace').strip()[:200]}"]
    formatted = work / "formatted.npk"
    formatted.write_bytes(done.stdout)
    view, error = compiler_view(binary, formatted, work / "formatted.txt", kinds)
    if error:
        return [f"after formatting: {error}"]
    before, after = path.read_bytes(), done.stdout

    def texts(source: bytes, tokens):
        return [(cls, source[offset : offset + length]) for cls, offset, length in tokens]

    if texts(before, original[0]) != texts(after, view[0]):
        return ["npkfmt changed the tokens the compiler reads"]
    again = subprocess.run([str(npkfmt), "--stdin"], input=after, capture_output=True)
    if again.stdout != after:
        return ["npkfmt's output changes again on a second run"]
    return []


# Pieces that tend to start, end or break a token. The fuzzer drops them into
# real code to see whether the two lexers still agree on what is wrong with it.
FUZZ_PIECES = [
    '"', "'", "`", "\\", '"""', 'r"', "&{", "{", "}", "/*", "*/", "//", "\n", " ",
    "0x1F", "0b10", "1.", ".5", "1.5e+", "e-3", "_", "1_", "9t", "4non", "f512", "i7",
    "'\\u{", "'\\x4", "\\q", "\\\n", "\u00e9", "\U0001f641", "\f", "\x00", "@", "#",
    "$$m", "?", "!", ".", "+%", "<=", ">", "|", "99999999999999999999", "'ab'", "''",
]


def fuzz_cases(paths: list[Path], count: int, seed: int, work: Path) -> list[Path]:
    """Writes `count` mutated snippets of real code and returns their paths."""
    import random

    rng = random.Random(seed)
    pool = [p for p in paths if p.stat().st_size < 64_000]
    folder = work / "fuzz"
    folder.mkdir()
    cases = []
    while len(cases) < count and pool:
        try:
            lines = rng.choice(pool).read_text(encoding="utf-8").splitlines(keepends=True)
        except UnicodeDecodeError:
            continue
        if not lines:
            continue
        start = rng.randrange(len(lines))
        text = "".join(lines[start : start + rng.randint(1, 8)])
        for _ in range(rng.randint(1, 3)):
            at = rng.randint(0, len(text))
            if text and rng.random() < 0.25:
                text = text[:at] + text[at + 1 :]
            else:
                piece = rng.choice(FUZZ_PIECES)
                text = text[:at] + piece + text[at:]
        case = folder / f"case{len(cases):06d}.npk"
        case.write_text(text, encoding="utf-8")
        cases.append(case)
    return cases


def written_cases(work: Path) -> list[Path]:
    """The hand-picked snippets of tools/lexer-parity/cases.json, one file each.
    They are the inputs the lexer's unit tests assert on, so a run of this
    script is what ties those expectations to the compiler."""
    import json

    folder = work / "cases"
    folder.mkdir()
    paths = []
    for index, text in enumerate(json.loads(CASES.read_text(encoding="utf-8"))):
        case = folder / f"case{index:04d}.npk"
        case.write_bytes(text.encode("utf-8"))
        paths.append(case)
    return paths


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--nitpick", type=Path, default=REPO.parent / "nitpick", help="a Nitpick checkout (default: ../nitpick)")
    parser.add_argument("--corpus", type=Path, action="append", help="a file or folder of .npk files to compare (default: the checkout, plus this repository's fixtures and lessons); may be given more than once")
    parser.add_argument("--formatter", action="store_true", help="also format every file the lexers accept and check the compiler reads the same tokens")
    parser.add_argument("--ide-lexdump", type=Path, default=REPO / "target" / "debug" / "examples" / "lexdump")
    parser.add_argument("--npkfmt", type=Path, default=REPO / "target" / "debug" / "npkfmt")
    parser.add_argument("--fuzz", type=int, default=0, metavar="N", help="also compare N snippets of the corpus with random damage, which is where the diagnostics get exercised")
    parser.add_argument("--seed", type=int, default=1, help="seed for --fuzz (default 1)")
    parser.add_argument("--keep-failures", type=Path, metavar="DIR", help="copy each differing fuzz case into DIR")
    parser.add_argument("--max-report", type=int, default=25, help="how many differing files to print in full")
    args = parser.parse_args()

    try:
        if not args.ide_lexdump.is_file():
            raise SetupError(f"{args.ide_lexdump} is missing; run `cargo build --locked -p nitpick-syntax --example lexdump`")
        if args.formatter and not args.npkfmt.is_file():
            raise SetupError(f"{args.npkfmt} is missing; run `cargo build --locked --workspace`")
        roots = args.corpus or [args.nitpick, REPO / "fixtures" / "npk", REPO / "packaging" / "onboarding"]
        paths: list[Path] = []
        for root in roots:
            if root.is_file():
                paths.append(root.resolve())
            else:
                paths.extend(sorted(p.resolve() for p in root.rglob("*.npk") if p.is_file()))
        if not paths:
            raise SetupError("no .npk files to compare")
        kinds = token_kind_names(args.nitpick / "src" / "frontend")
        with tempfile.TemporaryDirectory(prefix="npk-lexer-parity-") as tmp:
            work = Path(tmp)
            binary = build_compiler_lexdump(args.nitpick, work)
            fuzzed = fuzz_cases(paths, args.fuzz, args.seed, work) if args.fuzz else []
            generated = written_cases(work) + fuzzed
            paths = paths + generated
            ide = ide_views(args.ide_lexdump, paths, work)
            differing, stopped, skipped, formatted = [], [], 0, 0
            token_total = diag_total = 0
            for path in paths:
                ide_view = ide.get(str(path))
                if ide_view is None:
                    skipped += 1
                    continue
                view, error = compiler_view(binary, path, work / "out.txt", kinds)
                is_fuzz_case = path.parent.parent == work
                if error:
                    # The compiler's lexer itself stopped (its `failsafe` ran)
                    # before it could answer. There is nothing to compare, and
                    # it is the compiler's to fix, so it is listed apart.
                    shown = repr(path.read_bytes().decode("utf-8", "replace")) if is_fuzz_case else str(path)
                    stopped.append(f"{shown} ({error})")
                    continue
                problems = compare_file(path, view, ide_view)
                token_total += len(view[0])
                diag_total += len(view[1])
                if not problems and args.formatter and not view[1] and not is_fuzz_case:
                    problems = formatter_check(args.npkfmt, binary, path, work, kinds, view)
                    formatted += 1
                if problems:
                    if is_fuzz_case:
                        # The temporary folder goes away, so show the case itself.
                        problems.append("case: " + repr(path.read_bytes().decode("utf-8", "replace")))
                        if args.keep_failures:
                            args.keep_failures.mkdir(parents=True, exist_ok=True)
                            shutil.copy(path, args.keep_failures / path.name)
                    differing.append((path, problems))
    except SetupError as err:
        print(f"check_lexer_parity: {err}", file=sys.stderr)
        return 2

    for path, problems in differing[: args.max_report]:
        print(path)
        for problem in problems:
            print(f"    {problem}")
    if len(differing) > args.max_report:
        print(f"... and {len(differing) - args.max_report} more")
    if stopped:
        print(f"The compiler's own lexer stopped without an answer on {len(stopped)} file(s), which were left out:")
        for entry in stopped[: args.max_report]:
            print(f"    {entry}")
    compared = len(paths) - skipped - len(stopped)
    summary = (
        f"{compared} files compared ({token_total} tokens and {diag_total} lexical "
        f"diagnostics from the compiler), {len(differing)} differ"
    )
    if skipped:
        summary += f", {skipped} skipped (not UTF-8)"
    if args.fuzz:
        summary += f"; {len(fuzzed)} of the files were damaged snippets (seed {args.seed})"
    summary += f"; {len(generated) - len(fuzzed)} were the written cases"
    if args.formatter:
        summary += f"; formatter checked on {formatted}"
    print(summary)
    if compared == 0:
        # Agreeing on nothing proves nothing: say so and fail.
        print("check_lexer_parity: nothing was compared, so parity is not shown", file=sys.stderr)
        return 1
    if args.formatter and formatted == 0:
        print("check_lexer_parity: --formatter checked no file", file=sys.stderr)
        return 1
    return 1 if differing else 0


if __name__ == "__main__":
    sys.exit(main())
