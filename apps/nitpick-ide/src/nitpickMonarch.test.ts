import { readFileSync } from "node:fs";
import { resolve } from "node:path";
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

  it("keeps a template open across lines and ends it at the next backtick, backslash or not", () => {
    const found = tokens(["`one", "two` exit"]);
    expect(found.at(-1)).toEqual(["exit", "keyword"]);
    expect(found.filter(([, type]) => type === "string.template").length).toBeGreaterThan(1);
    // A template has no escapes, so the backslash does not keep it open.
    expect(tokens(["`a \\` exit"]).at(-1)).toEqual(["exit", "keyword"]);
  });

  it("highlights char literals as strings, escapes included", () => {
    expect(tokens(["char:c = 'a';"])).toContainEqual(["'a'", "string"]);
    for (const literal of [String.raw`'\''`, String.raw`'\x41'`, String.raw`'\u{1F641}'`, "'é'"]) {
      expect(tokens([`char32:c = ${literal};`])).toContainEqual([literal, "string"]);
    }
  });

  it("reads raw and block strings as the compiler does", () => {
    // No escapes in a raw string: it ends at the first quote.
    expect(tokens([String.raw`p = r"C:\dir\"; exit`]).at(-1)).toEqual(["exit", "keyword"]);
    expect(tokens(['bar"x"'])[0]).toEqual(["bar", "identifier"]);
    // A block string spans lines and ends at the first triple quote.
    const block = tokens(['s = """', '  if "quoted" then', '""" exit']);
    expect(block.at(-1)).toEqual(["exit", "keyword"]);
    expect(block.some(([text, type]) => text === "if" && type === "keyword")).toBe(false);
    expect(tokens(['s = """a""b"""; exit']).at(-1)).toEqual(["exit", "keyword"]);
    expect(tokens(['s = "never closed'])).toContainEqual(['"never closed', "string.invalid"]);
  });

  it("reads numbers by the compiler's rules", () => {
    for (const literal of ["4.9e-201f64", "1.5e-3f64", "1_000.5f64", "0.5tfp128", "12.5dim256"]) {
      expect(tokens([`x = ${literal};`])).toContainEqual([literal, "number.float"]);
    }
    for (const literal of ["12i32", "1_000u64", "7char8", "1f32", "0"]) {
      expect(tokens([`x = ${literal};`])).toContainEqual([literal, "number"]);
    }
    expect(tokens(["0FFhexu8"])).toEqual([["0FFhexu8", "number.hex"]]);
    expect(tokens(["0binu8"])).toEqual([["0binu8", "number.binary"]]);
    expect(tokens(["1T01tri"])).toEqual([["1T01tri", "number.ternary"]]);
    expect(tokens(["44Dnon"])).toEqual([["44Dnon", "number.nonary"]]);
    // A float needs a point, an exponent its digit, and a real suffix.
    expect(tokens(["2e+10"]).map(([text]) => text)).toEqual(["2e", "+", "10"]);
    expect(tokens(["2e+10"])[0]).toEqual(["2e", "invalid"]);
    for (const refused of ["0xFF", "0b1010", "5i7", "1e5", "8t", "3.5flt64", "1.5f512"]) {
      expect(tokens([refused])).toEqual([[refused, "invalid"]]);
    }
    // A literal begins with a digit, so these are names.
    for (const name of ["T10tri", "Bn", "ABn", "Tter"]) {
      expect(tokens([name])).toEqual([[name, "identifier"]]);
    }
    // `0...4` is a range and `12i32.5` a member access, not floats.
    expect(tokens(["0...4"]).map(([text]) => text)).toEqual(["0", "...", "4"]);
    expect(tokens(["12i32.5"])[0]).toEqual(["12i32", "number"]);
    expect(tokens(["wild x"])[0]).toEqual(["wild", "keyword.unsafe"]);
  });

  it("keeps each compound operator whole", () => {
    for (const op of ["+%", "-%=", "*%", "<=>", "??", "??!", "?.", "|>", "<|", "..*", "..^", "...", "=>!", "?|"]) {
      const found = tokens([`a ${op} b`]);
      expect(found).toHaveLength(3);
      expect(found[1]?.[0]).toBe(op);
      expect(found[1]?.[1]).toMatch(/^operator/);
    }
  });

  it("keeps 170-keyword parity across Monarch, TextMate, and Tree-sitter grammars", () => {
    const repoRoot = resolve(import.meta.dirname, "../../..");
    const tm = JSON.parse(
      readFileSync(resolve(repoRoot, "grammars/textmate/nitpick.tmLanguage.json"), "utf8"),
    ) as { repository: { keywords: { patterns: Array<{ match: string }> } } };
    const tmKeywords = new Set<string>();
    for (const pat of tm.repository.keywords.patterns) {
      const m = /\(([^)]+)\)/.exec(pat.match);
      if (m?.[1]) {
        for (const kw of m[1].split("|")) tmKeywords.add(kw);
      }
    }
    for (const kw of ALL_170_KEYWORDS) {
      expect(tmKeywords.has(kw), `TextMate missing keyword ${kw}`).toBe(true);
    }
    const tsGrammar = readFileSync(
      resolve(repoRoot, "grammars/tree-sitter-nitpick/grammar.js"),
      "utf8",
    );
    // This grammar has the words where the syntax has them. Two are only
    // reserved, and `derive` is the name of an attribute.
    const withoutSyntax = new Set(["cfg", "defaults", "derive"]);
    for (const kw of ALL_170_KEYWORDS) {
      expect(tsGrammar.includes(`"${kw}"`), `${kw} in the Tree-sitter grammar`).toBe(
        !withoutSyntax.has(kw),
      );
    }
  });
});
