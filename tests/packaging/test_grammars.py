"""The TextMate grammar names a declaration, not only its keyword.

Run: python3 -B -m unittest discover -s tests/packaging -v
"""

from __future__ import annotations

import json
from pathlib import Path
import re
import unittest

REPO = Path(__file__).resolve().parents[2]
GRAMMAR = json.loads((REPO / "grammars" / "textmate" / "nitpick.tmLanguage.json").read_text(encoding="utf-8"))


def first_rule(line: str) -> dict:
    """The rule an editor applies first: the earliest match in the line, and of
    several at one place the one listed first."""
    rules = [
        rule
        for entry in GRAMMAR["patterns"]
        for rule in GRAMMAR["repository"][entry["include"].removeprefix("#")]["patterns"]
    ]
    found = [(m.start(), order, rule) for order, rule in enumerate(rules)
             if (m := re.search(rule.get("match") or rule["begin"], line))]
    return min(found, key=lambda f: f[:2])[2]


class Declarations(unittest.TestCase):
    def test_the_declared_name_has_a_scope(self) -> None:
        for line, scope in (
            ("func:main = int32() {", "entity.name.function.nitpick"),
            ("struct:Point = {", "entity.name.type.nitpick"),
            ("error:EBadInput;", "entity.name.type.nitpick"),
        ):
            with self.subTest(line=line):
                captures = first_rule(line).get("captures", {})
                self.assertEqual(captures.get("1", {}).get("name"), "keyword.declaration.nitpick")
                self.assertEqual(captures.get("2", {}).get("name"), scope)

    def test_a_keyword_alone_is_still_a_keyword(self) -> None:
        self.assertEqual(first_rule("struct p").get("name"), "keyword.declaration.nitpick")


if __name__ == "__main__":
    unittest.main()
