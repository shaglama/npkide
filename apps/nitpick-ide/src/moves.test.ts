import type * as Monaco from "monaco-editor/editor/editor.api.js";
import { beforeAll, describe, expect, it } from "vitest";
import { Moves } from "./moves.js";
import { stubBrowser } from "./testing/browserGlobals.js";

let monaco: typeof Monaco;
beforeAll(async () => {
  stubBrowser();
  monaco = await import("monaco-editor/editor/editor.api.js");
}, 60_000);

/** Numbers that are as good as random and the same each time. */
function numbers(seed: number) {
  let state = seed;
  return (below: number) => {
    state = (state * 1_103_515_245 + 12_345) % 2_147_483_648;
    return Math.floor((state / 2_147_483_648) * below);
  };
}

describe("Moves", () => {
  it("finds everything that is still there, whatever was typed around it", () => {
    for (let seed = 1; seed <= 60; seed++) {
      const below = numbers(seed);
      // One letter each: what is cut in two could be put together again.
      const words = Array.from({ length: 40 }, (_, i) => String.fromCharCode(0x4e00 + i));
      const text = words.map((w) => w + ["\n", " and ", "\n\n  "][below(3)]).join("");
      const model = monaco.editor.createModel(text, "plaintext");
      const where = (word: string) => {
        const at = model.getValue().indexOf(word);
        const { lineNumber: line, column } = model.getPositionAt(Math.max(at, 0));
        return at < 0 ? null : { line, column };
      };
      const before = new Map(words.map((w) => [w, where(w)!]));
      const moves = new Moves();
      model.onDidChangeContent(({ changes }) => moves.record("a.npk", changes));
      for (let edit = 0; edit < 12; edit++) {
        // One edit can change several places, as a rename does.
        const length = model.getValueLength();
        const cuts = Array.from({ length: 2 * (1 + below(3)) }, () => below(length + 1));
        cuts.sort((a, b) => a - b);
        const edits = [];
        for (let i = 0; i + 1 < cuts.length; i += 2) {
          const [from, to] = [cuts[i]!, Math.min(cuts[i + 1]!, cuts[i]! + below(12))];
          const range = monaco.Range.fromPositions(
            model.getPositionAt(from),
            model.getPositionAt(to),
          );
          edits.push({ range, text: ["", "x", "\n", "one\ntwo", "\n\n"][below(5)]! });
        }
        model.pushEditOperations([], edits, () => null);
      }
      for (const word of words) {
        const now = where(word);
        const { line, column } = before.get(word)!;
        if (now) expect(moves.now("a.npk", line, column), `${seed} ${word}`).toEqual(now);
      }
      model.dispose();
    }
  });

  it("puts what is gone where it was, and leaves other files alone", () => {
    const moves = new Moves();
    const range = { startLineNumber: 2, startColumn: 3, endLineNumber: 5, endColumn: 1 };
    moves.record("a.npk", [{ range, text: "" }]);
    expect(moves.now("a.npk", 3, 7)).toEqual({ line: 2, column: 3 });
    expect(moves.now("a.npk", 6)).toEqual({ line: 3, column: 1 });
    expect(moves.now("b.npk", 6)).toEqual({ line: 6, column: 1 });
    moves.clear();
    expect(moves.now("a.npk", 6)).toEqual({ line: 6, column: 1 });
  });
});
