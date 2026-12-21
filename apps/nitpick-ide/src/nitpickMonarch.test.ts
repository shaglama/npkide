// @ts-expect-error Monaco ships these internals without type declarations.
import { compile } from "monaco-editor/editor/standalone/common/monarch/monarchCompile.js";
// @ts-expect-error Monaco ships these internals without type declarations.
import { MonarchTokenizer } from "monaco-editor/editor/standalone/common/monarch/monarchLexer.js";
import { describe, expect, it } from "vitest";
import { ALL_170_KEYWORDS, NITPICK_MONARCH } from "./nitpickMonarch.js";

// Monaco's own tokenizer, with the services it only needs for embedded languages stubbed.
const tokenizer = new MonarchTokenizer(
  {
    languageIdCodec: { encodeLanguageId: () => 1, decodeLanguageId: () => "nitpick" },
    isRegisteredLanguageId: () => true,
    requestBasicLanguageFeatures() {},
  },
  null,
  "nitpick",
  compile("nitpick", NITPICK_MONARCH),
  { getValue: () => 20000, onDidChangeConfiguration: () => ({ dispose() {} }) },
);

function tokens(lines: string[]): [string, string][] {
  let state = tokenizer.getInitialState();
  const found: [string, string][] = [];
  for (const line of lines) {
    const result = tokenizer.tokenize(line, true, state);
    state = result.endState;
    result.tokens.forEach((token: { offset: number; type: string }, i: number) => {
      const text = line.slice(token.offset, result.tokens[i + 1]?.offset ?? line.length);
      if (text.trim()) found.push([text.trim(), token.type.replace(/\.nitpick$/, "")]);
    });
  }
  return found;
}

describe("Nitpick Monarch grammar", () => {
  it("lists each keyword once", () => {
    expect(ALL_170_KEYWORDS).toHaveLength(170);
    expect(new Set(ALL_170_KEYWORDS).size).toBe(170);
  });

  it("returns to the string after an interpolation, nested braces included", () => {
    const found = tokens(["string:s = `val=&{ map({a: 1}) } tail`; pass s;"]);
    expect(found).toContainEqual(["`val=", "string.template"]);
    expect(found).toContainEqual(["map", "identifier"]);
    expect(found).toContainEqual(["tail`", "string.template"]);
    // Code after the closing backtick is code again, not string.
    expect(found.slice(-3)).toEqual([
      ["pass", "keyword"],
      ["s", "identifier"],
      [";", "source"],
    ]);
  });

  it("keeps a template string open across lines and through an escaped backtick", () => {
    const found = tokens(["`one \\` still", "two` exit"]);
    expect(found.at(-1)).toEqual(["exit", "keyword"]);
    expect(found.filter(([, type]) => type === "string.template").length).toBeGreaterThan(1);
  });

  it("highlights char literals as strings, escapes included", () => {
    expect(tokens(["char:c = 'a';"])).toContainEqual(["'a'", "string"]);
    expect(tokens([String.raw`char:c = '\'';`])).toContainEqual([String.raw`'\''`, "string"]);
  });

  it("reads a signed exponent and a width suffix as one number", () => {
    for (const literal of ["4.9e-201f64", "2e+10", "1.5e-3f64", "12i32", "3.5flt64", "1_000u64"]) {
      expect(tokens([`x = ${literal};`])).toContainEqual([literal, "number"]);
    }
    expect(tokens(["0FFhexu8"])).toEqual([["0FFhexu8", "number.hex"]]);
    expect(tokens(["0xFF"])).toEqual([["0xFF", "invalid"]]);
    expect(tokens(["wild x"])[0]).toEqual(["wild", "keyword.unsafe"]);
  });
});
