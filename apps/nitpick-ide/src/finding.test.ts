import { describe, expect, it } from "vitest";
import { matchingFiles, referenceGroups, searchGroups, textSearchGroups } from "./finding.js";
import { Trail } from "./trail.js";

const range = (startLine: number, startCol: number, endCol: number) => ({
  startLine,
  startCol,
  endLine: startLine,
  endCol,
});

describe("the find pane's lists", () => {
  it("groups references by file and marks the name in its line", () => {
    const groups = referenceGroups([
      { relPath: "a.npk", range: range(4, 9, 12), line: "    use two;" },
      { relPath: "a.npk", range: range(9, 1, 4), line: "two();" },
      { relPath: "b.npk", range: range(1, 6, 9), line: "func:two = int32() {" },
    ]);
    expect(groups.map((g) => [g.title, g.rows.length])).toEqual([
      ["a.npk", 2],
      ["b.npk", 1],
    ]);
    const [row] = groups[0]!.rows;
    expect(row?.label.slice(...row.mark!)).toBe("two");
    expect([row?.line, row?.col]).toEqual([4, 9]);
  });

  it("puts the file one means first", () => {
    const files = [
      "docs/parser.md",
      "src/deep/down/parser.npk",
      "src/parser.npk",
      "src/parser/table.npk",
      "src/reparser.npk",
      "test/main.npk",
    ];
    expect(matchingFiles(files, "parser", 10)).toEqual([
      "docs/parser.md",
      "src/parser.npk",
      "src/deep/down/parser.npk",
      "src/reparser.npk",
      "src/parser/table.npk",
    ]);
    expect(matchingFiles(files, "src Par", 1)).toEqual(["src/parser.npk"]);
    expect(matchingFiles(files, "parser/ta", 10)).toEqual(["src/parser/table.npk"]);
    expect(matchingFiles(files, "  ", 10)).toEqual([]);
    expect(matchingFiles(files, "nothing", 10)).toEqual([]);
  });

  it("says what a found name is and where", () => {
    const groups = searchGroups([], [
      { name: "x", kind: "typeParameter", container: "Pair", relPath: "a.npk", range: range(3, 5, 6) },
    ]);
    expect(groups).toEqual([
      {
        title: "Names",
        rows: [
          { relPath: "a.npk", line: 3, col: 5, label: "x", detail: "type parameter · in Pair · a.npk:3" },
        ],
      },
    ]);
  });

  it("groups workspace text search matches by file with exact mark spans", () => {
    const groups = textSearchGroups([
      { relPath: "src/a.npk", line: 2, col: 5, endCol: 10, lineText: "    hello world", mark: [4, 9] },
      { relPath: "src/a.npk", line: 9, col: 1, endCol: 6, lineText: "HELLO", mark: [0, 5] },
      // The part of a long line that has the match.
      { relPath: "README.md", line: 1, col: 3000, endCol: 3005, lineText: "… hello", mark: [2, 7] },
    ]);
    expect(groups.map((g) => [g.title, g.rows.length])).toEqual([
      ["src/a.npk", 2],
      ["README.md", 1],
    ]);
    const [first] = groups[0]!.rows;
    expect(first?.label.slice(...first.mark!)).toBe("hello");
    const [far] = groups[1]!.rows;
    expect([far?.label.slice(...far.mark!), far?.col]).toEqual(["hello", 3000]);
    expect([first?.line, first?.col, first?.detail]).toEqual([2, 5, "line 2"]);
  });
});

describe("Trail", () => {
  const spot = (path: string, line: number) => ({ path, line, column: 1 });

  it("goes back and forward between the places jumps left", () => {
    const trail = new Trail();
    expect(trail.back(spot("a", 1))).toBeNull();
    trail.leave(spot("a", 1));
    trail.leave(spot("b", 5));
    expect(trail.back(spot("c", 9))).toEqual(spot("b", 5));
    expect(trail.back(spot("b", 5))).toEqual(spot("a", 1));
    expect(trail.back(spot("a", 1))).toBeNull();
    expect(trail.forward(spot("a", 1))).toEqual(spot("b", 5));
    expect(trail.forward(spot("b", 5))).toEqual(spot("c", 9));
    expect(trail.forward(spot("c", 9))).toBeNull();
    // A new jump ends the way forward.
    expect(trail.back(spot("c", 9))).toEqual(spot("b", 5));
    trail.leave(spot("b", 6));
    expect(trail.forward(spot("d", 1))).toBeNull();
  });
});
