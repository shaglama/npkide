import type * as Monaco from "monaco-editor/editor/editor.api.js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { DraftText } from "./apiClient.js";
import type * as Documents from "./documents.js";
import type * as Module from "./draftKeeper.js";
import { stubBrowser } from "./testing/browserGlobals.js";

let monaco: typeof Monaco;
let documents: typeof Documents;
let keeper: typeof Module;

beforeAll(async () => {
  stubBrowser();
  monaco = await import("monaco-editor/editor/editor.api.js");
  documents = await import("./documents.js");
  keeper = await import("./draftKeeper.js");
}, 60_000);

const pages: Documents.Documents[] = [];
beforeEach(() => void vi.useFakeTimers());
afterEach(() => {
  for (const all of pages.splice(0)) all.closeAll();
  vi.useRealTimers();
});

const hash = (content: string) => `#${content}`;

/** What the daemon does with drafts. */
class Store implements Module.DraftStore {
  readonly kept = new Map<string, DraftText>();
  readonly asked: string[] = [];
  reachable = true;
  /** Set to let answers wait until `go`. */
  slow = false;
  private waiting: (() => void)[] = [];

  go(): void {
    for (const done of this.waiting.splice(0)) done();
  }

  private async answer<T>(asked: string, work: () => T): Promise<T | "unreachable"> {
    this.asked.push(asked);
    if (!this.reachable) return "unreachable";
    const answer = work();
    if (this.slow) await new Promise<void>((done) => this.waiting.push(done));
    return answer;
  }

  private stored(path: string): string {
    const draft = this.kept.get(path);
    return draft ? hash(draft.content) : "";
  }

  keep(draft: DraftText, known: string) {
    return this.answer(`keep ${draft.content}`, () => {
      const stored = this.stored(draft.relPath);
      if (stored !== known && stored !== hash(draft.content)) return { stored };
      this.kept.set(draft.relPath, draft);
      return { sha256: hash(draft.content) };
    });
  }

  drop({ relPath, sha256 }: { relPath: string; sha256: string }) {
    return this.answer(`drop ${relPath}`, () => {
      const stored = this.stored(relPath);
      if (stored !== sha256) return { stored };
      this.kept.delete(relPath);
      return { sha256: "" };
    });
  }
}

/** A page with one file: its documents, its keeper, and what that said. */
function page(store: Store, news?: Module.DraftNews) {
  const said: string[] = [];
  const drafts = new keeper.DraftKeeper(
    store,
    (path, why) => said.push(why ? `${path}: ${why}` : `${path} is kept`),
    news,
  );
  const all = new documents.Documents(() => drafts.watch(all.drafts()));
  // Every page counts its files from one, and Monaco has them all at once here.
  for (const _ of pages) all.add("", "", "");
  pages.push(all);
  return { all, drafts, said, file: all.add("a.npk", "a", hash("a")) };
}

function type(doc: Documents.Document, text: string): void {
  const end = doc.model.getFullModelRange().getEndPosition();
  doc.model.pushStackElement();
  doc.model.pushEditOperations([], [{ range: monaco.Range.fromPositions(end), text }], () => null);
}

/** Undo is part of every model, but Monaco leaves it out of its types. */
const undo = (doc: Documents.Document) =>
  (doc.model as unknown as { undo(): Promise<void> | void }).undo();

const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);

describe("DraftKeeper", () => {
  it("stores a text soon after the last key, and now and then while someone types", async () => {
    const store = new Store();
    const { file, drafts } = page(store);
    for (const key of ["b", "c", "d"]) {
      type(file, key);
      await pass(200);
    }
    expect(store.asked).toEqual([]);
    expect(drafts.unkept()).toEqual([file]);
    await pass(300);
    expect(store.asked).toEqual(["keep abcd"]);
    const draft = { relPath: "a.npk", baseSha256: hash("a"), content: "abcd" };
    expect(store.kept.get("a.npk")).toEqual(draft);
    expect(drafts.unkept()).toEqual([]);

    for (let i = 0; i < 40; i++) {
      type(file, "x");
      await pass(200);
    }
    // Eight seconds without a pause.
    expect(store.asked.length).toBe(3);
    await pass(500);
    expect(store.kept.get("a.npk")?.content).toBe(`abcd${"x".repeat(40)}`);
    // Nothing more is said about it.
    const { length } = store.asked;
    drafts.watch([file]);
    await pass(60_000);
    expect(store.asked.length).toBe(length);
  });

  it("drops it when it is undone or thrown away", async () => {
    const store = new Store();
    const { file, all, drafts } = page(store);
    type(file, "b");
    await pass(500);
    await undo(file);
    expect(store.kept.size).toBe(1);
    await pass(500);
    expect(store.kept.size).toBe(0);
    expect(drafts.unkept()).toEqual([]);

    const fresh = all.add("new.npk", "n", null);
    drafts.watch(all.drafts());
    await pass(500);
    expect(store.kept.get("new.npk")?.baseSha256).toBe("");
    drafts.forget(fresh);
    all.close(fresh);
    await pass(0);
    expect(store.kept.size).toBe(0);
    // One that is thrown away before it was stored never is.
    const brief = all.add("brief.npk", "b", null);
    drafts.watch(all.drafts());
    drafts.forget(brief);
    all.close(brief);
    await pass(5_000);
    expect(store.asked).not.toContain("keep b");
  });

  it("stores at once what is not stored yet when the page may go", async () => {
    const store = new Store();
    const { file, drafts } = page(store);
    type(file, "b");
    drafts.flush();
    await pass(0);
    expect(store.asked).toEqual(["keep ab"]);
    expect(drafts.unkept()).toEqual([]);
    drafts.flush();
    await pass(5_000);
    expect(store.asked).toEqual(["keep ab"]);
  });

  it("lets a save take it along, and stores what was typed meanwhile", async () => {
    const store = new Store();
    const { file, all, drafts } = page(store);
    store.slow = true;
    type(file, "b");
    await pass(500);
    // The first text is on its way. A save waits until it is known what is stored.
    const ready = vi.fn();
    const taken = drafts.pause(file).then((draft) => (ready(), draft));
    await pass(1_000);
    expect(ready).not.toHaveBeenCalled();
    store.go();
    expect(await taken).toEqual({ relPath: "a.npk", sha256: hash("ab") });

    const version = file.model.getAlternativeVersionId();
    type(file, "c");
    await pass(5_000);
    expect(store.asked).toEqual(["keep ab"]);
    // The daemon drops the draft with the save.
    store.slow = false;
    store.kept.clear();
    all.saved(file, hash("ab"), version);
    drafts.resume(file, true);
    await pass(500);
    const draft = { relPath: "a.npk", baseSha256: hash("ab"), content: "abc" };
    expect(store.kept.get("a.npk")).toEqual(draft);

    // A save that is refused leaves the draft, and so does one under way.
    const before = await drafts.pause(file);
    expect(before.sha256).toBe(hash("abc"));
    drafts.resume(file, false);
    await pass(5_000);
    expect(store.kept.get("a.npk")).toEqual(draft);
    expect(drafts.unkept()).toEqual([]);
  });

  it("follows a document to its new name", async () => {
    const store = new Store();
    const { file, all, drafts, said } = page(store);
    const saveAs = (path: string) => {
      store.kept.clear();
      all.move(file, path);
      all.saved(file, hash("x"), file.model.getAlternativeVersionId());
      drafts.resume(file, true);
    };
    type(file, "b");
    await pass(500);
    expect(await drafts.pause(file)).toEqual({ relPath: "a.npk", sha256: hash("ab") });
    saveAs("b.npk");
    type(file, "c");
    await pass(500);
    expect([...store.kept.keys()]).toEqual(["b.npk"]);
    // What was wrong under the old name is not under the new one.
    store.reachable = false;
    type(file, "d");
    await pass(500);
    store.reachable = true;
    await drafts.pause(file);
    saveAs("c.npk");
    expect(said).toEqual(["b.npk: nitpickd does not answer", "b.npk is kept"]);
  });

  it("warns on close when undo returns to a draft being replaced or dropped", async () => {
    const store = new Store();
    const { file, drafts } = page(store);
    type(file, "b");
    await pass(500);
    for (const drop of [false, true]) {
      store.slow = true;
      if (drop) await undo(file);
      else type(file, "c");
      await pass(500);
      if (drop) await (file.model as unknown as { redo(): void }).redo();
      else await undo(file);
      expect(file.model.getValue()).toBe("ab");
      expect(store.kept.get("a.npk")?.content).not.toBe("ab");
      drafts.flush();
      expect(drafts.unkept().length).toBe(1);
      expect(drafts.has(file, hash("ab"))).toBe(false);
      store.slow = false;
      store.go();
      await pass(500);
      expect(store.kept.get("a.npk")?.content).toBe("ab");
      expect(drafts.unkept()).toEqual([]);
    }
  });

  it("stores the newest text after one that was on its way", async () => {
    const store = new Store();
    const { file } = page(store);
    store.slow = true;
    type(file, "b");
    await pass(500);
    type(file, "c");
    await pass(5_000);
    expect(store.asked).toEqual(["keep ab"]);
    store.go();
    await pass(500);
    store.go();
    await pass(0);
    expect(store.asked).toEqual(["keep ab", "keep abc"]);
    expect(store.kept.get("a.npk")?.content).toBe("abc");
  });

  it("does not take the place of what another window has", async () => {
    const store = new Store();
    const { file, drafts, said } = page(store);
    const theirs = { relPath: "a.npk", baseSha256: hash("a"), content: "a, theirs" };
    store.kept.set("a.npk", theirs);
    type(file, "b");
    await pass(500);
    expect(store.kept.get("a.npk")).toBe(theirs);
    expect(drafts.unkept()).toEqual([file]);
    expect(said).toEqual(["a.npk: another window has other unsaved changes to it"]);
    // It is not asked over and over, but again after a while.
    drafts.watch([file]);
    drafts.back();
    await pass(10_000);
    drafts.watch([file]);
    expect(store.asked.length).toBe(1);
    await pass(6_000);
    drafts.watch([file]);
    await pass(500);
    expect(store.asked.length).toBe(2);
    expect(said.length).toBe(1);
    // The other window saved its text.
    store.kept.clear();
    type(file, "c");
    await pass(500);
    expect(store.kept.get("a.npk")?.content).toBe("abc");
    expect(said.at(-1)).toBe("a.npk is kept");
    expect(drafts.unkept()).toEqual([]);
  });

  it("goes on when nitpickd answers again", async () => {
    const store = new Store();
    const { file, drafts, said } = page(store);
    store.reachable = false;
    type(file, "b");
    await pass(500);
    expect(said).toEqual(["a.npk: nitpickd does not answer"]);
    type(file, "c");
    await pass(100);
    // The wait begins anew: not every key is a question.
    expect(store.asked.length).toBe(1);
    await pass(400);
    expect(store.asked.length).toBe(2);
    store.reachable = true;
    // As soon as nitpickd is reached again, it tries without waiting out the backoff.
    drafts.back();
    await pass(500);
    expect(store.kept.get("a.npk")?.content).toBe("abc");
    expect(said).toEqual(["a.npk: nitpickd does not answer", "a.npk is kept"]);

    // What cannot be dropped is not asked for over and over either.
    store.reachable = false;
    await undo(file);
    await undo(file);
    await pass(5_000);
    const { length } = store.asked;
    expect(length).toBe(4);
    store.reachable = true;
    await pass(15_000);
    drafts.watch([]);
    await pass(500);
    expect(store.kept.size).toBe(0);
    expect(said.length).toBe(2);
  });

  it("takes over what was stored before the page was opened", async () => {
    const store = new Store();
    store.kept.set("a.npk", { relPath: "a.npk", baseSha256: hash("a"), content: "ab" });
    const { file, drafts } = page(store);
    type(file, "b");
    drafts.found(file, hash("ab"));
    await pass(60_000);
    expect(store.asked).toEqual([]);
    expect(drafts.has(file, hash("ab"))).toBe(true);
    type(file, "c");
    expect(drafts.has(file, hash("ab"))).toBe(false);
    await pass(500);
    expect(store.kept.get("a.npk")?.content).toBe("abc");
  });

  it("keeps the text of a file that disappears from the disk", async () => {
    const store = new Store();
    const { file, all, drafts } = page(store);
    all.lost(file);
    drafts.watch(all.drafts());
    await pass(500);
    // It is known which file it was, should it come back.
    expect(store.kept.get("a.npk")).toEqual({
      relPath: "a.npk",
      baseSha256: hash("a"),
      content: "a",
    });
    all.found(file);
    drafts.watch(all.drafts());
    await pass(500);
    expect(store.kept.size).toBe(0);
  });

  it("stores a text again that another window dropped or replaced", async () => {
    const store = new Store();
    const heard: { relPath: string; sha256: string }[] = [];
    const one = page(store, { postMessage: (draft) => void heard.push(draft) });
    type(one.file, "b");
    await pass(500);
    expect(heard).toEqual([{ relPath: "a.npk", sha256: hash("ab") }]);
    // The second window was opened with it, and undoes it.
    const two = page(store);
    type(two.file, "b");
    two.drafts.found(two.file, hash("ab"));
    two.drafts.heard({ relPath: "a.npk", sha256: hash("ab") });
    await undo(two.file);
    await pass(500);
    expect(store.kept.size).toBe(0);
    one.drafts.heard({ relPath: "b.npk", sha256: "" });
    expect(one.drafts.unkept()).toEqual([]);
    one.drafts.heard({ relPath: "a.npk", sha256: "" });
    expect(one.drafts.unkept()).toEqual([one.file]);
    await pass(500);
    expect(store.kept.get("a.npk")?.content).toBe("ab");

    // Where another text has its place, this one is not kept, until it is free.
    const theirs = { relPath: "a.npk", baseSha256: hash("a"), content: "a, theirs" };
    store.kept.set("a.npk", theirs);
    one.drafts.heard({ relPath: "a.npk", sha256: hash("a, theirs") });
    await pass(500);
    expect(one.drafts.unkept()).toEqual([one.file]);
    expect(store.kept.get("a.npk")).toBe(theirs);
    store.kept.clear();
    one.drafts.heard({ relPath: "a.npk", sha256: "" });
    await pass(500);
    expect(store.kept.get("a.npk")?.content).toBe("ab");
    expect(one.said).toEqual([
      "a.npk: another window has other unsaved changes to it",
      "a.npk is kept",
    ]);
  });

  it("keeps its draft aligned across rename/move and server-side deletion", async () => {
    const store = new Store();
    const heard: { relPath: string; sha256: string }[] = [];
    const { file, all, drafts } = page(store, { postMessage: (d) => void heard.push(d) });
    type(file, "b");
    await pass(500);
    expect(store.kept.get("a.npk")?.content).toBe("ab");

    // Daemon moves the file & its stored draft row from a.npk -> b.npk.
    await drafts.pause(file);
    const row = store.kept.get("a.npk")!;
    store.kept.delete("a.npk");
    store.kept.set("b.npk", { ...row, relPath: "b.npk" });
    all.move(file, "b.npk");
    drafts.moved(file, "b.npk", true);
    type(file, "c");
    await pass(500);
    expect([...store.kept.keys()]).toEqual(["b.npk"]);
    expect(store.kept.get("b.npk")?.content).toBe("abc");

    // Scratch rename drops the old stored draft and writes under the new path.
    const scratch = all.add("scratch.npk", "mod:scratch;\n", null);
    drafts.watch(all.drafts());
    await pass(500);
    expect(store.kept.has("scratch.npk")).toBe(true);
    await drafts.pause(scratch);
    all.move(scratch, "renamed.npk");
    drafts.moved(scratch, "renamed.npk", false);
    await pass(500);
    expect(store.kept.has("scratch.npk")).toBe(false);
    expect(store.kept.get("renamed.npk")?.content).toBe("mod:scratch;\n");

    // Server-side delete removes locally without firing an extra DELETE request.
    const asksBefore = store.asked.length;
    await drafts.pause(file);
    store.kept.delete("b.npk");
    drafts.discardedOnServer(file);
    all.close(file);
    await pass(5_000);
    expect(store.asked.length).toBe(asksBefore);
    expect(heard.at(-1)).toEqual({ relPath: "b.npk", sha256: "" });
  });

  it("stops with the page", async () => {
    const store = new Store();
    const { file, all, drafts } = page(store);
    type(file, "b");
    drafts.close();
    all.closeAll();
    await pass(60_000);
    expect(store.asked).toEqual([]);
  });

  it("clears saving on forget, retries unreachable drops, and persists scratch moves safely", async () => {
    const store = new Store();
    const { file, all, drafts } = page(store);
    type(file, "b");
    await pass(500);
    expect(store.kept.has("a.npk")).toBe(true);

    // Pause then forget while store is unreachable: back() must retry dropping.
    await drafts.pause(file);
    store.reachable = false;
    drafts.forget(file);
    await pass(0);
    expect(store.kept.has("a.npk")).toBe(true);
    store.reachable = true;
    drafts.back();
    await pass(500);
    expect(store.kept.has("a.npk")).toBe(false);

    // Scratch move keeps the old stored draft until the new path is stored.
    const scratch = all.add("scratch.npk", "mod:scratch;\n", null);
    drafts.watch(all.drafts());
    await pass(500);
    expect(store.kept.has("scratch.npk")).toBe(true);
    store.reachable = false;
    await drafts.pause(scratch);
    all.move(scratch, "moved.npk");
    drafts.moved(scratch, "moved.npk", false);
    await pass(0);
    // While nitpickd is unreachable, the old stored copy must still exist!
    expect(store.kept.has("scratch.npk")).toBe(true);
    store.reachable = true;
    drafts.back();
    await pass(500);
    expect(store.kept.has("scratch.npk")).toBe(false);
    expect(store.kept.get("moved.npk")?.content).toBe("mod:scratch;\n");
  });
});
