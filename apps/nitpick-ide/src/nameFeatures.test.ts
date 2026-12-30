import type * as Monaco from "monaco-editor/editor/editor.api.js";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type * as DocumentsModule from "./documents.js";
import type * as Features from "./nameFeatures.js";
import type { Place } from "./names.js";
import { stubBrowser } from "./testing/browserGlobals.js";

type Languages = typeof Monaco.languages;
type Question = Record<string, unknown> & { ask: string };

let monaco: typeof Monaco;
let features: typeof Features;
let documents: DocumentsModule.Documents;
let connect: typeof Features.connectWorkbench;
let opener: Monaco.editor.ICodeEditorOpener;
/** The providers the editor was given, by the name of what registers them. */
const given = new Map<string, unknown>();
const provider = <K extends keyof Languages>(name: K) =>
  given.get(name) as Languages[K] extends (_: never, provider: infer P) => unknown ? P : never;

/** What the daemon answers a question with, and what it was asked. */
let answers: Record<string, unknown>;
let asked: Question[];
/** What the workbench was told to do. */
let said: string[];
let shown: unknown[];
/** The files that are on disk and not open. */
let disk: Record<string, string>;

beforeAll(async () => {
  stubBrowser();
  vi.stubGlobal("sessionStorage", { getItem: () => null });

  monaco = await import("monaco-editor/editor/editor.api.js");
  const { Documents } = await import("./documents.js");
  documents = new Documents(() => {});
  features = await import("./nameFeatures.js");
  connect = features.connectWorkbench;
  for (const name of Object.keys(monaco.languages).filter((n) => /^register.*Provider$/.test(n)))
    vi.spyOn(monaco.languages, name as "registerRenameProvider").mockImplementation(
      (_language, one) => {
        given.set(name, one);
        return { dispose() {} };
      },
    );
  vi.spyOn(monaco.editor, "addEditorAction").mockReturnValue({ dispose() {} });
  vi.spyOn(monaco.editor, "registerEditorOpener").mockImplementation((one) => {
    opener = one;
    return { dispose() {} };
  });
  features.registerNameFeatures();
}, 60_000);

beforeEach(() => {
  [answers, asked, said, shown, disk] = [{}, [], [], [], {}];
  documents.closeAll();
  vi.stubGlobal("fetch", async (_path: string, init: RequestInit) => {
    const question = JSON.parse(String(init.body)) as Question;
    asked.push(question);
    const answer = answers[question.ask];
    return new Response(JSON.stringify(answer ?? null), { status: answer ? 200 : 500 });
  });
  connect({
    documentOf: (model) => documents.of(model.uri),
    texts: (doc) => ({
      relPath: doc.path,
      content: doc.model.getValue(),
      moduleDrafts: documents.moduleDrafts(doc),
    }),
    load: async (path) => {
      const text = disk[path];
      return documents.get(path) ?? (text === undefined ? null : documents.add(path, text, "1"));
    },
    goTo: async (...place) => void shown.push(place),
    leaving: () => void shown.push("leaving"),
    back() {},
    forward() {},
    showReferences: (name: string, places: readonly Place[]) => void shown.push([name, places]),
    readOn() {},
    say: (message) => void said.push(message),
  });
});

const range = (line: number, from: number, to: number) => ({
  startLine: line,
  startCol: from,
  endLine: line,
  endCol: to,
});
const never = { isCancellationRequested: false, onCancellationRequested: () => ({ dispose() {} }) };

describe("a rename", () => {
  const rename = (typed: string) => {
    const doc = documents.get("a.npk") ?? documents.add("a.npk", "raw twice(1);\ntwice", "1");
    const newName = typed.trim();
    answers.renameable = { range: range(1, 5, 10), name: "twice" };
    answers.rename = {
      files: [
        {
          relPath: "a.npk",
          edits: [
            { range: range(1, 5, 10), newText: newName },
            { range: range(2, 1, 6), newText: newName },
          ],
        },
        { relPath: "b.npk", sha256: "1", edits: [{ range: range(1, 6, 11), newText: newName }] },
      ],
    };
    const at = new monaco.Position(1, 6);
    return provider("registerRenameProvider").provideRenameEdits(doc.model, at, typed, never);
  };
  const text = (path: string) => documents.get(path)?.model.getValue();

  it("is made in every file, and leaves nothing for the editor to announce", async () => {
    disk = { "b.npk": "func:twice = 1;" };
    const result = await rename("double");
    expect(text("a.npk")).toBe("raw double(1);\ndouble");
    expect(text("b.npk")).toBe("func:double = 1;");
    expect(documents.drafts().map((d) => d.path)).toEqual(["a.npk", "b.npk"]);
    expect(said).toEqual(["Renamed twice to double in 3 places, 2 files · not saved yet"]);
    expect(result).toEqual({ edits: [], rejectReason: said[0] });
  });

  it("leaves out blanks typed around the new name", async () => {
    disk = { "b.npk": "func:twice = 1;" };
    await rename(" double ");
    expect(text("a.npk")).toBe("raw double(1);\ndouble");
    expect(said[0]).toMatch(/^Renamed twice to double in/);
    expect(asked.at(-1)).toMatchObject({ newName: "double" });
  });

  it("changes nothing when one of the files cannot be opened", async () => {
    await rename("double");
    expect(text("a.npk")).toBe("raw twice(1);\ntwice");
    expect(said).toEqual(["b.npk could not be opened. Nothing was renamed."]);
  });

  it("changes nothing when a file has other text by now", async () => {
    documents.add("b.npk", "// new\nfunc:twice = 1;", "1");
    await rename("double");
    expect(text("a.npk")).toBe("raw twice(1);\ntwice");
    expect(said).toEqual(["b.npk changed meanwhile. Nothing was renamed; try again."]);
  });

  it("rejects a new disk revision even if the old ranges still spell the name", async () => {
    documents.add("b.npk", "func:twice = 1;\nraw twice(2);", "2");
    await rename("double");
    expect(text("a.npk")).toBe("raw twice(1);\ntwice");
    expect(documents.drafts()).toHaveLength(0);
    expect(said[0]).toMatch(/b.npk changed meanwhile/);
  });

  it("changes nothing if a target tab was closed while waiting", async () => {
    disk = { "b.npk": "func:twice = 1;" };
    const pending = rename("double");
    documents.close(documents.get("a.npk")!);
    await pending;
    expect(documents.drafts()).toHaveLength(0);
    expect(said[0]).toMatch(/a.npk changed meanwhile/);
  });

  it("changes nothing when something was typed while it was worked out", async () => {
    disk = { "b.npk": "func:twice = 1;" };
    const type = (path: string, line: string) => {
      const model = documents.get(path)!.model;
      const end = monaco.Range.fromPositions(model.getFullModelRange().getEndPosition());
      model.pushEditOperations([], [{ range: end, text: line }], () => null);
    };
    // The edits still fit, but would leave out what was typed.
    let renamed = rename("double");
    type("a.npk", "\ntwice");
    await renamed;
    expect(text("a.npk")).toBe("raw twice(1);\ntwice\ntwice");
    expect(said).toEqual(["a.npk changed meanwhile. Nothing was renamed; try again."]);
    // In a file that nothing would have been renamed in as well.
    documents.add("c.npk", "mod:c;", "1");
    renamed = rename("double");
    type("c.npk", "\ntwice");
    await renamed;
    expect(text("a.npk")).toBe("raw twice(1);\ntwice\ntwice");
    expect(said[1]).toBe("c.npk changed meanwhile. Nothing was renamed; try again.");
    // The next try has it all.
    await rename("double");
    expect(said[2]).toMatch(/^Renamed twice to double/);
    expect(asked.at(-1)).toMatchObject({ moduleDrafts: { "c.npk": "mod:c;\ntwice" } });
  });

  it("says why it is refused", async () => {
    disk = { "b.npk": "func:twice = 1;" };
    const doc = documents.add("a.npk", "raw twice(1);\ntwice", "1");
    answers.renameable = { range: range(1, 5, 10), name: "twice" };
    answers.rename = { refused: "`pass` cannot be a name in Nitpick" };
    const { provideRenameEdits, resolveRenameLocation } = provider("registerRenameProvider");
    const at = new monaco.Position(1, 6);
    await provideRenameEdits(doc.model, at, "pass", never);
    expect(said).toEqual(["`pass` cannot be a name in Nitpick"]);
    answers.renameable = { refused: "This is a keyword." };
    expect(await resolveRenameLocation?.(doc.model, at, never)).toMatchObject({
      rejectReason: "This is a keyword.",
    });
    expect(documents.drafts()).toEqual([]);
  });
});

describe("a definition", () => {
  const definition = (places: object[]) => {
    const doc = documents.get("a.npk") ?? documents.add("a.npk", "raw twice(1);", "1");
    answers.definition = { places };
    return provider("registerDefinitionProvider").provideDefinition(
      doc.model,
      new monaco.Position(1, 6),
      never,
    );
  };

  it("is in a file that is opened for it", async () => {
    disk = { "b.npk": "func:twice = 1;" };
    const found = await definition([{ relPath: "b.npk", range: range(1, 6, 11), line: "" }]);
    const b = documents.get("b.npk");
    expect(found).toEqual([{ uri: b?.model.uri, range: new monaco.Range(1, 6, 1, 11) }]);
    expect(said).toEqual([]);
  });

  it("outside the workspace is told, not opened", async () => {
    disk = { "/usr/lib/x.npk": "func:twice = 1;" };
    const place = { relPath: "/usr/lib/x.npk", range: range(3, 6, 11), line: "" };
    expect(await definition([place])).toEqual([]);
    expect(said).toEqual(["Declared at /usr/lib/x.npk:3, outside this workspace"]);
  });

  it("in another file is shown by the workbench, in the same one by the editor", async () => {
    const a = documents.add("a.npk", "raw twice(1);", "1");
    const b = documents.add("b.npk", "func:twice = 1;", "1");
    const editor = { getModel: () => a.model } as unknown as Monaco.editor.ICodeEditor;
    const place = new monaco.Range(1, 6, 1, 11);
    expect(await opener.openCodeEditor(editor, b.model.uri, place)).toBe(true);
    expect(shown).toEqual([["b.npk", 1, 6]]);
    expect(await opener.openCodeEditor(editor, a.model.uri, place)).toBe(false);
    expect(shown).toEqual([["b.npk", 1, 6], "leaving"]);
  });
});

describe("what can be written", () => {
  it("comes with its import, and is asked for with what was typed", async () => {
    const doc = documents.add("a.npk", "mod:a;\nraw thr", "1");
    const candidate = { detail: "", comment: null, insert: null, sort: "00", import: null };
    answers.completion = {
      range: range(2, 5, 8),
      incomplete: true,
      candidates: [
        {
          ...candidate,
          label: "thrice",
          kind: "function",
          import: { range: range(1, 7, 7), newText: "\nuse" },
        },
        { ...candidate, label: "x", kind: "field", insert: "x: ", comment: "Across." },
      ],
    };
    const { Function, Field } = monaco.languages.CompletionItemKind;
    const context = { triggerKind: 1, triggerCharacter: "." };
    const at = new monaco.Position(2, 8);
    const list = await provider("registerCompletionItemProvider").provideCompletionItems(
      doc.model,
      at,
      context,
      never,
    );
    expect(asked[0]).toMatchObject({ ask: "completion", line: 2, col: 8, trigger: "." });
    expect(list).toMatchObject({
      incomplete: true,
      suggestions: [
        {
          insertText: "thrice",
          kind: Function,
          additionalTextEdits: [{ range: new monaco.Range(1, 7, 1, 7), text: "\nuse" }],
        },
        { insertText: "x: ", kind: Field, documentation: "Across." },
      ],
    });
  });

  it.each([
    // The text by the time the answer is there, and whether it is of use.
    ["(ra)", true],
    ["(raw)", true],
    ["(r)", true],
    ["(raw thr)", false],
    ["(raw.)", false],
    ["", true],
  ])("is about the word it was asked for: %j", async (later, useful) => {
    const doc = documents.add("a.npk", "mod:a;\n(ra)", "1");
    answers.completion = { range: range(2, 2, 4), incomplete: false, candidates: [] };
    const ask = provider("registerCompletionItemProvider").provideCompletionItems;
    const answer = ask(doc.model, new monaco.Position(2, 4), { triggerKind: 0 }, never);
    doc.model.setValue(`mod:a;\n${later}`);
    expect((await answer) !== null).toBe(useful);
  });

  it("is nothing when its line or its file is gone by then", async () => {
    answers.completion = { range: range(2, 1, 3), incomplete: false, candidates: [] };
    const ask = provider("registerCompletionItemProvider").provideCompletionItems;
    const at = new monaco.Position(2, 3);
    const doc = documents.add("a.npk", "mod:a;\nra", "1");
    const shortened = ask(doc.model, at, { triggerKind: 0 }, never);
    doc.model.setValue("mod:a;");
    expect(await shortened).toBeNull();
    doc.model.setValue("mod:a;\nra");
    const closed = ask(doc.model, at, { triggerKind: 0 }, never);
    documents.closeAll();
    expect(await closed).toBeNull();
  });

  it("is nothing when the daemon does not answer", async () => {
    const doc = documents.add("a.npk", "raw ", "1");
    const context = { triggerKind: 0 };
    const ask = provider("registerCompletionItemProvider").provideCompletionItems;
    expect(await ask(doc.model, new monaco.Position(1, 5), context, never)).toBeNull();
  });
});

describe("the colours of names", () => {
  it("are counted from the name before", async () => {
    const doc = documents.add("a.npk", "one two\nthree", "1");
    answers.colours = {
      colours: [
        [1, 1, 3, "function", true, false],
        [1, 5, 3, "not a kind", false, false],
        [1, 5, 3, "variable", false, false],
        [2, 1, 5, "error", false, true],
      ],
    };
    const colours = provider("registerDocumentSemanticTokensProvider");
    const { tokenTypes } = colours.getLegend();
    const kind = (name: string) => tokenTypes.indexOf(name);
    const tokens = await colours.provideDocumentSemanticTokens(doc.model, null, never);
    expect(tokens).toEqual({
      data: Uint32Array.from([
        ...[0, 0, 3, kind("function"), 1],
        ...[0, 4, 3, kind("variable"), 0],
        ...[1, 0, 5, kind("error"), 2],
      ]),
    });
  });
});
