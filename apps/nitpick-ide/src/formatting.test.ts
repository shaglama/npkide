import type * as Monaco from "monaco-editor/editor/editor.api.js";
import { beforeAll, describe, expect, it } from "vitest";
import type * as DocumentsModule from "./documents.js";
import type * as Module from "./formatting.js";
import { stubBrowser } from "./testing/browserGlobals.js";

let monaco: typeof Monaco;
let documents: typeof DocumentsModule;
let formatting: typeof Module;

beforeAll(async () => {
  stubBrowser();
  monaco = await import("monaco-editor/editor/editor.api.js");
  documents = await import("./documents.js");
  formatting = await import("./formatting.js");
}, 60_000);

type Doc = DocumentsModule.Document;

/** Undo is part of every model, but Monaco leaves it out of its types. */
const step = (doc: Doc, way: "undo" | "redo") =>
  (doc.model as unknown as Record<typeof way, () => Promise<void> | void>)[way]();

function type(doc: Doc, text: string): void {
  const end = doc.model.getFullModelRange().getEndPosition();
  doc.model.pushStackElement();
  doc.model.pushEditOperations([], [{ range: monaco.Range.fromPositions(end), text }], () => null);
  doc.model.pushStackElement();
}

/** A formatter that wants a blank around every `=`. */
const neat = async (text: string) => {
  const formattedText = text.replace(/ *= */g, " = ");
  return { formattedText, changed: formattedText !== text };
};

describe("a save", () => {
  it("formats a file that the formatter laid out, or that is new", async () => {
    const open = new documents.Documents(() => {});
    for (const [name, sha256, formatted] of [
      ["neat.npk", "1", true],
      ["new.npk", null, undefined],
      // The formatter could not be asked when the file was opened.
      ["unknown.npk", "1", null],
    ] as const) {
      const doc = open.add(name, "a = 1;\n", sha256, formatted);
      type(doc, "b=2;\n");
      expect(await formatting.layOut(doc, neat)).toBe("");
      expect(doc.model.getValue()).toBe("a = 1;\nb = 2;\n");
      // It is one step of its own.
      await step(doc, "undo");
      expect(doc.model.getValue()).toBe("a = 1;\nb=2;\n");
      await step(doc, "undo");
      expect(doc.model.getValue()).toBe("a = 1;\n");
      // The next save does it again.
      type(doc, "c=3;\n");
      await formatting.layOut(doc, neat);
      expect(doc.model.getValue()).toBe("a = 1;\nc = 3;\n");
    }
    open.closeAll();
  });

  it("leaves a file its own layout until the person formats it", async () => {
    const open = new documents.Documents(() => {});
    const doc = open.add("own.npk", "a   = 1;\n", "1", false);
    type(doc, "b=2;\n");
    const kept = " · kept its own layout";
    expect(await formatting.layOut(doc, neat)).toBe(kept);
    expect(doc.model.getValue()).toBe("a   = 1;\nb=2;\n");
    // An external formatter did not save this window's own layout.
    expect(await formatting.savesAs(doc, "a = 1;\nb = 2;\n", neat)).toBe(false);
    expect(await formatting.savesAs(doc, doc.model.getValue(), neat)).toBe(true);

    expect(await formatting.format(doc, neat)).toMatch(/^Formatted/);
    expect(doc.model.getValue()).toBe("a = 1;\nb = 2;\n");
    type(doc, "c=3;\n");
    expect(await formatting.layOut(doc, neat)).toBe("");
    expect(doc.model.getValue()).toBe("a = 1;\nb = 2;\nc = 3;\n");

    // Undo as far as the layout it had: that is what the person wants.
    while (doc.model.getValue() !== "a   = 1;\nb=2;\n") await step(doc, "undo");
    // Redoing restores the explicit format so saving formats again.
    await step(doc, "redo");
    expect(doc.model.getValue()).toBe("a = 1;\nb = 2;\n");
    type(doc, "r=9;\n");
    expect(await formatting.layOut(doc, neat)).toBe("");
    expect(doc.model.getValue()).toBe("a = 1;\nb = 2;\nr = 9;\n");
    while (doc.model.getValue() !== "a   = 1;\nb=2;\n") await step(doc, "undo");
    type(doc, "d=4;\n");
    expect(await formatting.layOut(doc, neat)).toBe(kept);
    expect(doc.model.getValue()).toBe("a   = 1;\nb=2;\nd=4;\n");

    // Laid out by hand as the formatter would do it, it is the formatter's.
    open.replace(doc, { content: "a = 1;\n", sha256: "2", formatted: false });
    expect(await formatting.layOut(doc, neat)).toBe("");
    type(doc, "e=5;\n");
    await formatting.layOut(doc, neat);
    expect(doc.model.getValue()).toBe("a = 1;\ne = 5;\n");
    // Another program gives it a layout of its own once more.
    open.replace(doc, { content: "a  = 1;\n", sha256: "3", formatted: false });
    expect(await formatting.layOut(doc, neat)).toBe(kept);
    open.closeAll();
  });

  it("goes on when the formatter does not answer, or not to this text", async () => {
    const open = new documents.Documents(() => {});
    const doc = open.add("a.npk", "a = 1;\n", "1", true);
    type(doc, "b=2;\n");
    const refuse = async () => ({ error: "it would lose a token" });
    expect(await formatting.layOut(doc, refuse)).toBe(" · not formatted: it would lose a token");
    // The settings do not want it.
    expect(await formatting.layOut(doc, async () => ({ changed: false }))).toBe("");
    expect(doc.model.getValue()).toBe("a = 1;\nb=2;\n");
    // Someone types on while it is asked.
    const slow = async (text: string) => {
      type(doc, "c=3;\n");
      return neat(text);
    };
    expect(await formatting.layOut(doc, slow)).toBe("");
    expect(doc.model.getValue()).toBe("a = 1;\nb=2;\nc=3;\n");
    expect(await formatting.format(doc, slow)).toMatch(/^Not formatted/);
    expect(doc.model.getValue()).toBe("a = 1;\nb=2;\nc=3;\nc=3;\n");
    const slowRefuse = async () => {
      type(doc, "x=1;\n");
      return { error: "stale syntax error" };
    };
    expect(await formatting.layOut(doc, slowRefuse)).toBe("");
    expect(await formatting.format(doc, slowRefuse)).toBe("Not formatted: the text changed meanwhile");
    expect(await formatting.format(doc, refuse)).toBe("Format refused · it would lose a token");
    // Only Nitpick files are formatted.
    const notes = open.add("notes.md", "a=1\n", "1");
    expect(await formatting.layOut(notes, neat)).toBe("");
    expect(notes.model.getValue()).toBe("a=1\n");
    open.closeAll();
  });

  it("is recognised in a window that has the same text unsaved", async () => {
    const open = new documents.Documents(() => {});
    const doc = open.add("a.npk", "a = 1;\n", "1", true);
    type(doc, "b=2;\n");
    expect(await formatting.savesAs(doc, "a = 1;\nb = 2;\n", neat)).toBe(true);
    expect(await formatting.savesAs(doc, "a = 1;\nb = 3;\n", neat)).toBe(false);
    expect(await formatting.savesAs(doc, "x", async () => ({ changed: false }))).toBe(false);
    expect(await formatting.savesAs(doc, "x", async () => ({ error: "refused" }))).toBe(false);
    const slow = async (text: string) => {
      type(doc, "c=3;\n");
      return neat(text);
    };
    expect(await formatting.savesAs(doc, "a = 1;\nb = 2;\n", slow)).toBe(false);
    open.closeAll();
  });

  it("knows the layout of a file whose unsaved text was stored", async () => {
    const open = new documents.Documents(() => {});
    const draft = (relPath: string, baseSha256 = "1") => ({
      relPath,
      baseSha256,
      content: "a = 1;\nb=2;\n",
    });
    const saved = async (doc: Doc) => {
      const said = await formatting.layOut(doc, neat);
      return said ? "own" : doc.model.getValue().includes("b = 2") ? "formatted" : "neither";
    };
    const disk = { content: "a = 1;\n", sha256: "1" };
    expect(await saved(open.restore(draft("a.npk"), { ...disk, formatted: true }))).toBe("formatted");
    expect(await saved(open.restore(draft("b.npk"), { ...disk, formatted: false }))).toBe("own");
    expect(await saved(open.restore(draft("new.npk", ""), null))).toBe("formatted");
    // Nobody knows any more how this one was laid out.
    expect(await saved(open.restore(draft("gone.npk"), null))).toBe("own");
    open.closeAll();
  });
});
