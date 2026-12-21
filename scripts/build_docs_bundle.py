#!/usr/bin/env python3
"""Build assets/docs-bundle/docs_bundle.json from nitpick-docs and nitpick/meta/specs."""
from __future__ import annotations

import json
from pathlib import Path
import re

REPO_ROOT = Path(__file__).resolve().parent.parent
DOCS_DIR = REPO_ROOT.parent / "nitpick-docs"
SPECS_DIR = REPO_ROOT.parent / "nitpick" / "meta" / "specs"
FIXTURES_DIR = REPO_ROOT / "fixtures" / "npk"
OUT_FILE = REPO_ROOT / "assets" / "docs-bundle" / "docs_bundle.json"

DECISION_RE = re.compile(r"\bD-\d{3}\b")
ERROR_CODE_RE = re.compile(r"\bNITPICK-[A-Z]+-\d{3}\b")
HEADING_RE = re.compile(r"^(#{1,3})\s+(.+?)\s*$", re.MULTILINE)


def split_sections(markdown: str, default_title: str) -> list[dict[str, object]]:
    matches = list(HEADING_RE.finditer(markdown))
    if not matches:
        body = markdown.strip()
        return [
            {
                "title": default_title,
                "markdown": body[:4000],
                "decisions": sorted(set(DECISION_RE.findall(body))),
                "error_codes": sorted(set(ERROR_CODE_RE.findall(body))),
            }
        ]
    sections: list[dict[str, object]] = []
    for idx, m in enumerate(matches):
        title = m.group(2).strip()
        start = m.start()
        end = matches[idx + 1].start() if idx + 1 < len(matches) else len(markdown)
        body = markdown[start:end].strip()
        if not body:
            continue
        sections.append(
            {
                "title": title,
                "markdown": body[:4000],
                "decisions": sorted(set(DECISION_RE.findall(body))),
                "error_codes": sorted(set(ERROR_CODE_RE.findall(body))),
            }
        )
    return sections


def main() -> None:
    if not DOCS_DIR.is_dir() or not SPECS_DIR.is_dir():
        raise SystemExit("Expected sibling nitpick-docs and nitpick/meta/specs directories")
    entries: list[dict[str, object]] = []

    if DOCS_DIR.is_dir():
        for md in sorted(DOCS_DIR.glob("*.md")):
            text = md.read_text(encoding="utf-8", errors="replace")
            for sec in split_sections(text, md.stem):
                entries.append(
                    {
                        "source_kind": "tutorial",
                        "rel_path": md.name,
                        "title": sec["title"],
                        "markdown": sec["markdown"],
                        "decisions": sec["decisions"],
                        "error_codes": sec["error_codes"],
                    }
                )

    if SPECS_DIR.is_dir():
        for md in sorted(SPECS_DIR.glob("*.md")):
            text = md.read_text(encoding="utf-8", errors="replace")
            for sec in split_sections(text, md.stem):
                entries.append(
                    {
                        "source_kind": "spec",
                        "rel_path": f"meta/specs/{md.name}",
                        "title": sec["title"],
                        "markdown": sec["markdown"],
                        "decisions": sec["decisions"],
                        "error_codes": sec["error_codes"],
                    }
                )

    examples: list[dict[str, str]] = []
    example_sources = [
        ("01_hello", "Hello World (Result & failsafe)", DOCS_DIR / "examples" / "01_hello" / "hello.npk"),
        ("02_literals", "Base suffixes and balanced ternary", REPO_ROOT / "packaging" / "onboarding" / "lesson_02.npk"),
        ("03_pump_ctrl", "Pump Controller (Rules, Borrows, Z3)", FIXTURES_DIR / "03_pump_ctrl.npk"),
    ]
    for ex_id, title, path in example_sources:
        if path.is_file():
            examples.append(
                {
                    "id": ex_id,
                    "title": title,
                    "filename": "pump_ctrl.npk" if ex_id == "03_pump_ctrl" else path.name,
                    "source": path.read_text(encoding="utf-8", errors="replace"),
                }
            )

    OUT_FILE.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "schema_version": 1,
        "entry_count": len(entries),
        "example_count": len(examples),
        "entries": entries,
        "examples": examples,
    }
    OUT_FILE.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"Wrote {OUT_FILE} ({len(entries)} sections, {len(examples)} examples)")


if __name__ == "__main__":
    main()
