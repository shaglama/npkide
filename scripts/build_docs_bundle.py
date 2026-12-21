#!/usr/bin/env python3
"""Build assets/docs-bundle/docs_bundle.json from nitpick-docs and nitpick/meta/specs.

Each heading of level 1 to 3 starts a section. Sections are stored whole, with
their heading level, so the workbench can show a section together with the
subsections under it. Lines inside fenced code blocks are never headings.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import subprocess

REPO_ROOT = Path(__file__).resolve().parent.parent
FIXTURES_DIR = REPO_ROOT / "fixtures" / "npk"
OUT_FILE = REPO_ROOT / "assets" / "docs-bundle" / "docs_bundle.json"

DECISION_RE = re.compile(r"\bD-\d{1,4}\b")
ERROR_CODE_RE = re.compile(r"\bNITPICK-(?:[A-Z]+-)*\d{3}\b")
HEADING_RE = re.compile(r"^(#{1,3})\s+(.+?)\s*$")
FENCE_OPEN_RE = re.compile(r"^\s{0,3}(`{3,}|~{3,})(.*)$")
FENCE_CLOSE_RE = re.compile(r"^\s{0,3}(`{3,}|~{3,})[ \t]*$")


def section(title: str, level: int, body: str) -> dict[str, object]:
    return {
        "title": title,
        "level": level,
        "markdown": body,
        "decisions": sorted(set(DECISION_RE.findall(body))),
        "error_codes": sorted(set(ERROR_CODE_RE.findall(body))),
    }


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


if __name__ == "__main__":
    main()
