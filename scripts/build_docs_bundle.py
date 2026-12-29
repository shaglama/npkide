#!/usr/bin/env python3
"""Build assets/docs-bundle from checkouts of nitpick-docs and nitpick.

docs_bundle.json holds the documentation. Each heading of level 1 to 3 starts a
section. Sections are stored whole, with their heading level, so the workbench can
show a section together with the subsections under it. Lines inside fenced code
blocks are never headings.

prelude.npk declares what a Nitpick program can use without an import: the
compiler's built-in functions, from their reference, and its prelude.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import subprocess
import textwrap

REPO_ROOT = Path(__file__).resolve().parent.parent
FIXTURES_DIR = REPO_ROOT / "fixtures" / "npk"
OUT_FILE = REPO_ROOT / "assets" / "docs-bundle" / "docs_bundle.json"
PRELUDE_NAME = "prelude.npk"

DECISION_RE = re.compile(r"\bD-\d{1,4}\b")
ERROR_CODE_RE = re.compile(r"\bNITPICK-([A-Z]+)-\d{3}\b")
HEADING_RE = re.compile(r"^(#{1,3})\s+(.+?)\s*$")
FENCE_OPEN_RE = re.compile(r"^\s{0,3}(`{3,}|~{3,})(.*)$")
FENCE_CLOSE_RE = re.compile(r"^\s{0,3}(`{3,}|~{3,})[ \t]*$")


def section(title: str, level: int, body: str) -> dict[str, object]:
    return {
        "title": title,
        "level": level,
        "markdown": body,
        "decisions": sorted(set(DECISION_RE.findall(body))),
        "error_codes": sorted({code.group() for code in ERROR_CODE_RE.finditer(body)}),
    }


def add_short_codes(entries: list[dict[str, object]]) -> None:
    """Lists `NITPICK-REACH-004` for a section that writes it as REACH-004."""
    texts = [str(entry["markdown"]) for entry in entries]
    families = sorted({code.group(1) for text in texts for code in ERROR_CODE_RE.finditer(text)})
    short = re.compile(rf"(?<![\w-])(?:{'|'.join(families)})-\d{{3}}\b")
    for entry, text in zip(entries, texts):
        entry["error_codes"] = sorted({*entry["error_codes"], *(f"NITPICK-{c}" for c in short.findall(text))})


def split_sections(markdown: str, default_title: str) -> list[dict[str, object]]:
    """Splits a document at its headings, skipping `#` lines in CommonMark code fences."""
    lines = markdown.splitlines(keepends=True)
    starts: list[tuple[int, int, str]] = []
    fence_char: str | None = None
    fence_len = 0
    for idx, line in enumerate(lines):
        if fence_char is None:
            opened = FENCE_OPEN_RE.match(line)
            if opened:
                marker = opened.group(1)
                info = opened.group(2)
                # CommonMark: backtick info strings cannot contain backticks.
                if marker[0] == "~" or "`" not in info:
                    fence_char = marker[0]
                    fence_len = len(marker)
                    continue
            heading = HEADING_RE.match(line)
            if heading:
                starts.append((idx, len(heading.group(1)), heading.group(2).strip()))
        else:
            closed = FENCE_CLOSE_RE.match(line)
            if closed and closed.group(1)[0] == fence_char and len(closed.group(1)) >= fence_len:
                fence_char = None
                fence_len = 0
    if not starts:
        body = markdown.strip()
        return [section(default_title, 0, body)] if body else []
    sections: list[dict[str, object]] = []
    preamble = "".join(lines[: starts[0][0]]).strip()
    if preamble:
        sections.append(section(default_title, 0, preamble))
    for pos, (start, level, title) in enumerate(starts):
        end = starts[pos + 1][0] if pos + 1 < len(starts) else len(lines)
        body = "".join(lines[start:end]).strip()
        if body:
            sections.append(section(title, level, body))
    return sections


def head_commit(checkout: Path) -> str | None:
    """The commit a git checkout stands at, so a bundle says what it was built from."""
    try:
        out = subprocess.run(
            ["git", "-C", str(checkout), "rev-parse", "HEAD"],
            check=True,
            capture_output=True,
            text=True,
        )
    except (OSError, subprocess.CalledProcessError):
        return None
    return out.stdout.strip() or None


BUILTIN_TABLE_RE = re.compile(r"<!-- builtins:begin -->(.*?)<!-- builtins:end -->", re.S)
CELL = r"((?:\\\||[^|])*)\|"
BUILTIN_ROW_RE = re.compile(r"^\|\s*`(\w+)`\s*\|\s*`([^`]+)`\s*\|" + CELL + CELL)
# `(D-150, 1.5.2e)` and `(0.10.0)`: references into the compiler's own records.
RECORD_RE = re.compile(r"\s*\((?:[^()]*\b)?(?:(?:D|DEF|B|S|TYPE)-\d|\d+\.\d+\.\d|v\d §)[^()]*\)")
INTERNAL_RE = re.compile(r"\*\*SPECIAL\*\*\s*—\s*(?:typed by a bespoke [^.]*\.?)?")
MAX_NOTE = 320


def builtin_note(cell: str) -> str:
    """The first sentences of a built-in function's notes, without its records."""
    text = INTERNAL_RE.sub("", cell.split("**ABI:**", 1)[0])
    text = RECORD_RE.sub("", text).replace("**", "").replace("\\|", "|")
    text = re.sub(r"\s+", " ", text).strip()
    text = text[:1].upper() + text[1:]
    kept = ""
    for sentence in re.split(r"(?<=[.!?])\s+(?=[A-Z(`#])", text):
        if kept and len(kept) + len(sentence) >= MAX_NOTE:
            break
        kept = f"{kept} {sentence}".strip()
    return kept


def builtin_declarations(reference: str) -> list[str]:
    """The compiler's built-in functions as declarations without a body."""
    out: list[str] = []
    for line in "\n".join(BUILTIN_TABLE_RE.findall(reference)).splitlines():
        row = BUILTIN_ROW_RE.match(line)
        if not row or "**Prelude-only**" in row.group(3):
            continue
        name, signature, notes, fails = row.groups()
        params, arrow, result = (part.strip() for part in signature.partition("→"))
        if not arrow or not result:
            raise SystemExit(f"BUILTIN_REFERENCE.md: cannot read the signature of `{name}`")
        if not params.startswith("("):
            params = f"({params})"
        never = " never fails" if "never fails" in fails else ""
        wrapped = re.fullmatch(r"Result<(.*)>", result)
        note = builtin_note(notes)
        if note:
            out.extend(
                textwrap.wrap(
                    note,
                    90,
                    initial_indent="// ",
                    subsequent_indent="// ",
                    break_on_hyphens=False,
                    break_long_words=False,
                )
            )
        out.append(f"pub func:{name} = {wrapped.group(1) if wrapped else result}{params}{never};")
        out.append("")
    return out


def prelude_text(nitpick: Path, commit: str | None) -> str:
    reference = (nitpick / "meta" / "specs" / "BUILTIN_REFERENCE.md").read_text(encoding="utf-8")
    prelude = (nitpick / "src" / "prelude" / "prelude.npk").read_text(encoding="utf-8")
    header = "mod:prelude;"
    _, found, body = prelude.partition(f"\n{header}\n")
    builtins = builtin_declarations(reference)
    if not found or not builtins:
        raise SystemExit(f"Expected `{header}` in the prelude and built-in functions in their reference")
    return "\n".join(
        [
            "// What a Nitpick program can use without an import: the compiler's built-in",
            "// functions, then its prelude. Written by scripts/build_docs_bundle.py from",
            f"// nitpick commit {commit or 'unknown'}; do not edit.",
            header,
            "",
            *builtins,
        ]
    ) + body


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--docs",
        type=Path,
        default=REPO_ROOT.parent / "nitpick-docs",
        help="checkout of nitpick-docs (default: beside this repository)",
    )
    parser.add_argument(
        "--nitpick",
        type=Path,
        default=REPO_ROOT.parent / "nitpick",
        help="checkout of nitpick (default: beside this repository)",
    )
    parser.add_argument("--out", type=Path, default=OUT_FILE)
    args = parser.parse_args()
    docs_dir = args.docs.resolve()
    specs_dir = args.nitpick.resolve() / "meta" / "specs"
    if not docs_dir.is_dir() or not specs_dir.is_dir():
        raise SystemExit(f"Expected {docs_dir} and {specs_dir}; pass --docs and --nitpick")
    entries: list[dict[str, object]] = []

    for md in sorted(docs_dir.glob("*.md")):
        text = md.read_text(encoding="utf-8", errors="replace")
        for sec in split_sections(text, md.stem):
            entries.append(
                {
                    "source_kind": "tutorial",
                    "rel_path": md.name,
                    "title": sec["title"],
                    "level": sec["level"],
                    "markdown": sec["markdown"],
                    "decisions": sec["decisions"],
                    "error_codes": sec["error_codes"],
                }
            )

    for md in sorted(specs_dir.glob("*.md")):
        text = md.read_text(encoding="utf-8", errors="replace")
        for sec in split_sections(text, md.stem):
            entries.append(
                {
                    "source_kind": "spec",
                    "rel_path": f"meta/specs/{md.name}",
                    "title": sec["title"],
                    "level": sec["level"],
                    "markdown": sec["markdown"],
                    "decisions": sec["decisions"],
                    "error_codes": sec["error_codes"],
                }
            )

    add_short_codes(entries)

    examples: list[dict[str, str]] = []
    example_sources = [
        ("01_hello", "Hello World (Result & failsafe)", docs_dir / "examples" / "01_hello" / "hello.npk"),
        ("02_literals", "Base suffixes and balanced ternary", REPO_ROOT / "packaging" / "onboarding" / "lesson_02.npk"),
        ("03_pump_ctrl", "Pump Controller (Rules, Borrows, Z3)", FIXTURES_DIR / "03_pump_ctrl.npk"),
        ("04_trapdemo", "Trace a division trap (LLDB)", REPO_ROOT / "packaging" / "onboarding" / "trapdemo.npk"),
    ]
    for ex_id, title, path in example_sources:
        if not path.is_file():
            raise FileNotFoundError(f"Missing required bundle example {ex_id}: {path}")
        examples.append(
            {
                "id": ex_id,
                "title": title,
                "filename": "pump_ctrl.npk" if ex_id == "03_pump_ctrl" else path.name,
                "source": path.read_text(encoding="utf-8", errors="replace"),
            }
        )

    sources = [
        {"repository": "nitpick-docs", "commit": head_commit(docs_dir)},
        {"repository": "nitpick", "commit": head_commit(specs_dir.parent.parent)},
    ]
    args.out.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "schema_version": 2,
        "sources": sources,
        "entry_count": len(entries),
        "example_count": len(examples),
        "entries": entries,
        "examples": examples,
    }
    args.out.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"Wrote {args.out} ({len(entries)} sections, {len(examples)} examples)")
    prelude = args.out.with_name(PRELUDE_NAME)
    prelude.write_text(prelude_text(args.nitpick.resolve(), head_commit(args.nitpick)), encoding="utf-8")
    print(f"Wrote {prelude}")


if __name__ == "__main__":
    main()
