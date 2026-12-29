import type * as Monaco from "monaco-editor/editor/editor.api.js";
import { beforeAll, describe, expect, it } from "vitest";
import type * as Module from "./documents.js";
import { Moves } from "./moves.js";
import { stubBrowser } from "./testing/browserGlobals.js";

let monaco: typeof Monaco;
let documents: typeof Module;

beforeAll(async () => {
  stubBrowser();
  monaco = await import("monaco-editor/editor/editor.api.js");
  documents = await import("./documents.js");
}, 60_000);

/** Undo is part of every model, but Monaco leaves it out of its types. */
const undo = (doc: Module.Document) =>
  (doc.model as unknown as { undo(): Promise<void> | void }).undo();

function type(doc: Module.Document, text: string): void {
  const end = doc.model.getFullModelRange().getEndPosition();
  doc.model.pushEditOperations([], [{ range: monaco.Range.fromPositions(end), text }], () => null);
}

describe("rewrite", () => {
  /** The text after it, and where a cursor at `|` in the text before is. */
  const rewritten = (before: string, after: string) => {
    const at = before.indexOf("|");
    const model = monaco.editor.createModel(before.replace("|", ""), "plaintext");
    const position = model.getPositionAt(Math.max(at, 0));
    const [mark] = model.deltaDecorations([], [
      { range: monaco.Range.fromPositions(position), options: {} },
    ]);
    documents.rewrite(model, after);
    const text = model.getValue();
    const place = model.getDecorationRange(mark!)!.getStartPosition();
    const now = model.getOffsetAt(place);
    model.dispose();
    return at < 0 ? text : `${text.slice(0, now)}|${text.slice(now)}`;
  };

  it("gives the other text, whatever the two are", () => {
    const lines = ["", "  a", "🌍", "🌎x"];
    const texts = lines.flatMap((x) => [
      x,
      `${x}\n`,
      ...lines.flatMap((y) => [`${x}\n${y}`, `${x}\n${y}\na\n`, `b\n${x}\na\n${y}`]),
    ]);
    for (const before of texts)
      for (const after of texts) expect(rewritten(before, after)).toBe(after);
  }, 30_000);

  it("leaves the cursor with the text around it", () => {
    for (const [before, after] of [
      // Lines come and go above it, or the lines around it are laid out anew.
      ["one\nt|wo\nthree\n", "zero\none\nt|wo\n3\n"],
      ["one\n|two\nthree\n", "one\n1\n2\n|two\nthree\n"],
      ["one\n1\n2\n|two\nthree\n", "one\n|two\nthree\n"],
      ["f {\n  a = b|;\n}\n", "f {\n    a = b|;\n}\n"],
      ["f {\n      |a=b;\n}\n", "f {\n    |a = b;\n}\n"],
      ["one\ntwo|", "one\ntwo|\nthree"],
      ["one\ntwo|\n", "one\ntwo|\nthree\n"],
      ["one\n// ty|ped\ntwo\n", "one\n|two\n"],
    ] as const)
      expect(rewritten(before, after.replace("|", ""))).toBe(after);
  });
});

describe("Documents", () => {
  it("shows the text on disk without losing the cursor's line or the undo history", async () => {
    const edits: string[] = [];
    const open = new documents.Documents((doc) => edits.push(doc.path));
    const doc = open.add("src/a.npk", "mod:a;\none\ntwo\nthree\n", "1");
    expect(documents.changed(doc)).toBe(false);
    // A decoration moves with its line, as the cursor does.
    const [mark] = doc.model.deltaDecorations([], [
      { range: new monaco.Range(4, 1, 4, 1), options: {} },
    ]);
    open.replace(doc, { content: "mod:a;\nzero\none\n2\nthree\n", sha256: "2" });
    expect(doc.model.getValue()).toBe("mod:a;\nzero\none\n2\nthree\n");
    expect(documents.changed(doc)).toBe(false);
    expect(doc.sha256).toBe("2");
    expect(doc.model.getDecorationRange(mark!)?.startLineNumber).toBe(5);
    expect(edits).toEqual(["src/a.npk"]);

    // What the reload took away can be brought back, as an unsaved change.
    await undo(doc);
    expect(doc.model.getValue()).toBe("mod:a;\none\ntwo\nthree\n");
    expect(documents.changed(doc)).toBe(true);

    // The same text again is no change.
    open.replace(doc, { content: doc.model.getValue(), sha256: "3" });
    expect(documents.changed(doc)).toBe(false);
    expect(edits).toHaveLength(2);
    open.closeAll();
  });

  it("is as before when a file was away for a moment", () => {
    const open = new documents.Documents(() => {});
    const clean = open.add("clean.npk", "mod:clean;\n", "1");
    const before = open.add("before.npk", "mod:before;\n", "2");
    const later = open.add("later.npk", "mod:later;\n", "3");
    type(before, "// typed\n");
    for (const doc of [clean, before, later]) open.lost(doc);
    // The text is nowhere else now.
    for (const doc of [clean, before, later]) {
      expect(documents.changed(doc)).toBe(true);
      expect(doc.sha256).toBe("");
    }
    type(later, "// typed\n");
    for (const doc of [clean, before, later]) open.found(doc);
    expect(documents.changed(clean)).toBe(false);
    expect(documents.changed(before)).toBe(true);
    expect(documents.changed(later)).toBe(true);
    expect([clean, before, later].map((d) => d.sha256)).toEqual(["1", "2", "3"]);
    expect(clean.away).toBeNull();
    // One that was never away stays as it is.
    open.found(clean);
    expect(clean.sha256).toBe("1");
    // Another text on disk ends it as well.
    open.lost(clean);
    open.replace(clean, { content: "mod:clean;\n// new\n", sha256: "4" });
    expect(clean.away).toBeNull();
    expect(documents.changed(clean)).toBe(false);
    open.closeAll();
  });

  it("opens a text again that was not saved when the page was closed", async () => {
    const open = new documents.Documents(() => {});
    const draft = (relPath: string, baseSha256 = "1") => ({ relPath, baseSha256, content: "a\nb\n" });
    // Nothing else happened to the file. Undo has the text on disk.
    const same = open.restore(draft("same.npk"), { content: "a\n", sha256: "1" });
    expect(same.model.getValue()).toBe("a\nb\n");
    expect(documents.changed(same)).toBe(true);
    await undo(same);
    expect(same.model.getValue()).toBe("a\n");
    expect(documents.changed(same)).toBe(false);
    // Another program wrote it. Saving must not take its text for the one the
    // draft began with.
    const other = open.restore(draft("other.npk"), { content: "x\n", sha256: "2" });
    expect(other.model.getValue()).toBe("a\nb\n");
    expect(documents.changed(other)).toBe(true);
    expect([other.sha256, other.overtaken]).toEqual(["1", true]);
    // It is gone, and may come back.
    const gone = open.restore(draft("gone.npk"), null);
    expect([gone.sha256, gone.overtaken]).toEqual(["", false]);
    expect(documents.changed(gone)).toBe(true);
    open.found(gone);
    expect(gone.sha256).toBe("1");
    expect(documents.changed(gone)).toBe(true);
    // It never was on disk, but now another file has its name.
    const fresh = open.restore(draft("fresh.npk", ""), null);
    expect([fresh.sha256, fresh.overtaken, fresh.away]).toEqual(["", false, null]);
    const taken = open.restore(draft("taken.npk", ""), { content: "x\n", sha256: "2" });
    expect([taken.sha256, taken.overtaken]).toEqual(["", true]);
    open.closeAll();
  });

  it("takes over other line endings", () => {
    const open = new documents.Documents(() => {});
    const doc = open.add("a.npk", "a\nb\n", "1");
    open.replace(doc, { content: "a\r\nb\r\nc\r\n", sha256: "2" });
    expect(doc.model.getValue()).toBe("a\r\nb\r\nc\r\n");
    open.replace(doc, { content: "a\r\nb\nc\n", sha256: "3" });
    expect(doc.model.getValue()).toBe("a\nb\nc\n");
    expect(documents.changed(doc)).toBe(false);
    open.closeAll();
  });

  it("tells where the text went, however it was changed", () => {
    const moves = new Moves();
    let told = 0;
    const all = new documents.Documents((doc, changes) => {
      ++told;
      moves.record(doc.path, changes);
    });
    const doc = all.add("a.npk", "one\ntwo\nthree", "1");
    type(doc, "\nfour");
    expect(moves.now("a.npk", 3, 2)).toEqual({ line: 3, column: 2 });
    // In one go, with other line endings.
    all.replace(doc, { content: "zero\r\none\r\n2\r\nthree\r\nfour", sha256: "2" });
    expect(told).toBe(2);
    expect(moves.now("a.npk", 3, 2)).toEqual({ line: 4, column: 2 });
    all.replace(doc, { content: "zero\none\n2\nthree\nfour", sha256: "3" });
    expect(told).toBe(3);
    expect(moves.now("a.npk", 3, 2)).toEqual({ line: 4, column: 2 });
    // Catching up a clean background buffer leaves listeners and moves alone.
    all.replace(doc, { content: "quiet\nzero\none\n2\nthree\nfour", sha256: "4" }, true);
    expect(told).toBe(3);
    expect(doc.sha256).toBe("4");
    expect(documents.changed(doc)).toBe(false);
    expect(moves.now("a.npk", 3, 2)).toEqual({ line: 4, column: 2 });
    all.closeAll();
  });

  it("keeps drafts and what was used lately, and closes the rest", async () => {
    const open = new documents.Documents(() => {});
    const draft = open.add("draft.npk", "mod:draft;\n", null);
    const first = open.add("f0.npk", "x", "0");
    for (let i = 1; i < 40; i++) open.used(open.add(`f${i}.npk`, "x", `${i}`));
    expect(open.get("draft.npk")).toBe(draft);
    expect(open.get("f0.npk")).toBeUndefined();
    expect(open.get("f39.npk")).toBeDefined();
    expect(open.get("f15.npk")).toBeDefined();
    expect(open.get("f14.npk")).toBeUndefined();
    await new Promise((done) => setTimeout(done, 5));
    expect(first.model.isDisposed()).toBe(true);
    expect(draft.model.isDisposed()).toBe(false);
    open.closeAll();
  });

  it("names the drafts of other Nitpick files", () => {
    const open = new documents.Documents(() => {});
    const a = open.add("a.npk", "mod:a;\n", "1");
    const b = open.add("b.npk", "mod:b;\n", "2");
    const notes = open.add("notes.md", "# n\n", "3");
    for (const doc of [a, b, notes]) type(doc, "// more\n");
    expect(open.drafts().map((d) => d.path)).toEqual(["a.npk", "b.npk", "notes.md"]);
    expect(open.moduleDrafts(a)).toEqual({ "b.npk": "mod:b;\n// more\n" });
    open.closeAll();
  });

  it("finds a file by its model, also under a new name", () => {
    monaco.languages.register({ id: "nitpick" });
    const open = new documents.Documents(() => {});
    const doc = open.add("old.md", "text", null);
    const other = open.add("old2.md", "text", "1");
    expect(open.of(doc.model.uri)).toBe(doc);
    open.move(doc, "new.npk");
    expect(open.of(doc.model.uri)).toBe(doc);
    expect(open.get("old.md")).toBeUndefined();
    expect(open.get("new.npk")).toBe(doc);
    expect(doc.model.getLanguageId()).toBe("nitpick");
    // The same file opened again is another model.
    const again = open.add("old2.md", "text", "1");
    expect(again.model.uri.toString()).not.toBe(other.model.uri.toString());
    open.closeAll();
  });
});
