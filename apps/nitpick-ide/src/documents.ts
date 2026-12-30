// @ts-expect-error Monaco ships these internals without type declarations.
import { DefaultLinesDiffComputer } from "monaco-editor/editor/common/diff/defaultLinesDiffComputer/defaultLinesDiffComputer.js";
import * as monaco from "monaco-editor/editor/editor.api.js";
import type { DraftText } from "./apiClient.js";
import type { Change } from "./moves.js";

/** A file in the workbench. */
export interface Document {
  path: string;
  readonly model: monaco.editor.ITextModel;
  /** Where the cursor was, and what was in sight, when it was last shown. */
  view: monaco.editor.ICodeEditorViewState | null;
  /** The version of the text that is on disk; -1 when none of them is. */
  savedVersion: number;
  /** Of the text on disk this one started from. Empty for a file that is not
   *  on disk yet, or not any more. */
  sha256: string;
  /** Another program wrote the file while it had unsaved changes here. */
  overtaken: boolean;
  /** What was known of the file before it disappeared from the disk. It can
   *  come back: `git switch` and many programs delete a file and write it
   *  again. */
  away: { readonly sha256: string; readonly savedVersion: number } | null;
  /** The version from which on a save formats the text. `null` for a file
   *  that has a layout of its own, which saving does not take from it. */
  formattedSince: number | null;
}

export interface OnDisk {
  readonly content: string;
  readonly sha256: string;
  /** Whether it has the formatter's layout, where that is known. */
  readonly formatted?: boolean | null;
}

const formattedFrom = (formatted?: boolean | null): number | null =>
  formatted === false ? null : 0;

export function changed(doc: Document): boolean {
  return doc.model.getAlternativeVersionId() !== doc.savedVersion;
}

function languageOf(path: string): string {
  return path.endsWith(".npk") ? "nitpick" : "plaintext";
}

interface Replaced {
  readonly originalRange: monaco.IRange;
  readonly modifiedRange: monaco.IRange;
}

/** Whether a column stands between the two halves of a character. */
function splits(line: string | undefined, column: number): boolean {
  const code = line?.codePointAt(column - 2);
  return code !== undefined && code > 0xffff;
}

/** The edits that make one text of the other. They touch only what differs,
 *  so a cursor stays with the text around it. */
function textEdits(
  before: readonly string[],
  after: readonly string[],
  ending: string,
): monaco.editor.IIdentifiedSingleEditOperation[] {
  const { changes } = new DefaultLinesDiffComputer().computeDiff(before, after, {
    ignoreTrimWhitespace: false,
    // Out of time, it answers with fewer and larger changes.
    maxComputationTimeMs: 300,
    computeMoves: false,
  }) as { changes: readonly { readonly innerChanges: readonly Replaced[] }[] };
  return changes.flatMap(({ innerChanges }) =>
    innerChanges.map(({ originalRange: from, modifiedRange: to }) => {
      // The half that both texts have is replaced along with the other one.
      const left = splits(before[from.startLineNumber - 1], from.startColumn) ? 1 : 0;
      const right = splits(before[from.endLineNumber - 1], from.endColumn) ? 1 : 0;
      const lines = after.slice(to.startLineNumber - 1, to.endLineNumber);
      lines.push((lines.pop() ?? "").slice(0, to.endColumn - 1 + right));
      lines[0] = (lines[0] ?? "").slice(to.startColumn - 1 - left);
      const text = lines.join(ending);
      const range = new monaco.Range(
        from.startLineNumber,
        from.startColumn - left,
        from.endLineNumber,
        from.endColumn + right,
      );
      // Where something is added, the cursor goes with what follows it, but
      // for lines added behind its own.
      return { range, text, forceMoveMarkers: range.isEmpty() && !text.startsWith(ending) };
    }),
  );
}

/** The line ending most lines of a text have, as Monaco chooses it. */
function lineEnding(text: string, fallback: string): string {
  const all = text.match(/\r\n|\r|\n/g)?.length ?? 0;
  const returns = text.match(/\r/g)?.length ?? 0;
  if (!all) return fallback;
  return returns > all / 2 ? "\r\n" : "\n";
}

/** Makes `text` the text of a model. One undo brings the other one back.
 *  Returns whether anything changed. */
export function rewrite(model: monaco.editor.ITextModel, text: string): boolean {
  const { EndOfLineSequence } = monaco.editor;
  const ending = lineEnding(text, model.getEOL());
  const edits = textEdits(model.getLinesContent(), text.split(/\r\n|\r|\n/), ending);
  const otherEnding = ending !== model.getEOL();
  if (!edits.length && !otherEnding) return false;
  model.pushStackElement();
  if (otherEnding)
    model.pushEOL(ending === "\n" ? EndOfLineSequence.LF : EndOfLineSequence.CRLF);
  if (edits.length) model.pushEditOperations([], edits, () => null);
  model.pushStackElement();
  return true;
}

/** Files without unsaved changes that are kept, so that going back to one
 *  finds its cursor and its undo history. */
const MAX_CLEAN = 24;

/** The files open in the workbench, each with its own editor model. */
export class Documents {
  /** The one used last comes last. */
  private readonly open = new Map<string, Document>();
  private serial = 0;
  /** What was changed so far, while the text on disk takes the place of
   *  another one. */
  private replacing: Change[] | null = null;

  /** `edited` is told of every change of a text, by typing or otherwise. */
  constructor(
    private readonly edited: (doc: Document, changes: readonly Change[]) => void,
  ) {}

  get(path: string): Document | undefined {
    return this.open.get(path);
  }

  /** All open documents, clean and dirty. */
  all(): Document[] {
    return [...this.open.values()];
  }

  /** The file that a model of an editor shows. */
  of(uri: monaco.Uri): Document | undefined {
    const key = uri.toString();
    return [...this.open.values()].find((doc) => doc.model.uri.toString() === key);
  }

  /** The files with unsaved changes, by path. */
  drafts(): Document[] {
    return [...this.open.values()]
      .filter(changed)
      .sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  }

  /** The unsaved text of every Nitpick file but one. A compiler or a search
   *  request carries it. It is kept out of polling, persisted state and other
   *  clients' buffers. */
  moduleDrafts(except?: Document | null): Record<string, string> {
    return Object.fromEntries(
      this.drafts()
        .filter((doc) => doc !== except && doc.path.endsWith(".npk"))
        .map((doc) => [doc.path, doc.model.getValue()]),
    );
  }

  /** The unsaved text of every `nitpick.toml`. */
  manifestDrafts(): Record<string, string> {
    return Object.fromEntries(
      this.drafts()
        .filter((doc) => doc.path.split("/").at(-1) === "nitpick.toml")
        .map((doc) => [doc.path, doc.model.getValue()]),
    );
  }

  /** Opens a file: its text on disk, or a new one that is not there yet. */
  add(
    path: string,
    content: string,
    sha256: string | null,
    formatted?: boolean | null,
  ): Document {
    const before = this.open.get(path);
    // A model's address is unique. The path in it is the one the file had
    // when it was opened, which a peek at a definition shows.
    const uri = monaco.Uri.from({ scheme: "anvil", authority: `${++this.serial}`, path: `/${path}` });
    const model = monaco.editor.createModel(content, languageOf(path), uri);
    const doc: Document = {
      path,
      model,
      view: null,
      savedVersion: sha256 === null ? -1 : model.getAlternativeVersionId(),
      sha256: sha256 ?? "",
      overtaken: false,
      away: null,
      formattedSince: formattedFrom(formatted),
    };
    let restorableFormat: number | null = null;
    model.onDidChangeContent(({ changes, isEolChange, isUndoing, isRedoing }) => {
      const alt = model.getAlternativeVersionId();
      if (doc.formattedSince !== null && doc.formattedSince > 0) {
        restorableFormat = doc.formattedSince;
      }
      // Undone past the formatting that a person had asked for.
      if (isUndoing && alt < (doc.formattedSince ?? 0)) {
        doc.formattedSince = null;
      } else if (isRedoing && doc.formattedSince === null && restorableFormat !== null && alt >= restorableFormat) {
        doc.formattedSince = restorableFormat;
      } else if (!isUndoing && !isRedoing && doc.formattedSince === null) {
        restorableFormat = null;
      }
      // Other line endings count as a change of all the text. They move
      // nothing in it.
      const moving = isEolChange ? [] : changes;
      if (this.replacing) this.replacing = [...this.replacing, ...moving];
      else this.edited(doc, moving);
    });
    this.open.delete(path);
    this.open.set(path, doc);
    if (before) disposeLater(before.model);
    return doc;
  }

  /** Opens a file with a text that was not saved when the page was closed.
   *  `disk` is what the file holds now, `null` when it is not there. */
  restore({ relPath, content, baseSha256 }: DraftText, disk: OnDisk | null): Document {
    if (disk?.sha256 === baseSha256) {
      const doc = this.add(relPath, disk.content, disk.sha256, disk.formatted);
      // As someone typed it: undo goes back to the text on disk.
      rewrite(doc.model, content);
      return doc;
    }
    // How a file was laid out that is gone, nobody knows.
    const doc = this.add(relPath, content, null, disk ? disk.formatted : !baseSha256);
    if (disk) {
      doc.sha256 = baseSha256;
      doc.overtaken = true;
    } else if (baseSha256) doc.away = { sha256: baseSha256, savedVersion: -1 };
    return doc;
  }

  /** Shows the text that is on disk now. With `quiet`, catching up a clean
   *  background buffer does not notify listeners as an edit of the program. */
  replace(doc: Document, disk: OnDisk, quiet = false): void {
    const { model } = doc;
    this.replacing = [];
    let different = false;
    let changes: readonly Change[] = [];
    try {
      different = rewrite(model, disk.content);
      changes = this.replacing;
    } finally {
      this.replacing = null;
    }
    this.saved(doc, disk.sha256, model.getAlternativeVersionId());
    doc.formattedSince = formattedFrom(disk.formatted);
    if (different && !quiet) this.edited(doc, changes);
  }

  /** The text of this version of the model is the one on disk. */
  saved(doc: Document, sha256: string, version: number): void {
    doc.savedVersion = version;
    doc.sha256 = sha256;
    doc.overtaken = false;
    doc.away = null;
  }

  /** The file is not on disk any more. Its text exists only here, as that of
   *  a new file does. */
  lost(doc: Document): void {
    const { sha256, savedVersion } = doc;
    this.saved(doc, "", -1);
    doc.away = { sha256, savedVersion };
  }

  /** The file is on disk again. What was unsaved in it before, or was typed
   *  since, is so still, and nothing else. */
  found(doc: Document): void {
    if (doc.away) this.saved(doc, doc.away.sha256, doc.away.savedVersion);
  }

  /** The file has another name from now on. */
  move(doc: Document, path: string): void {
    const before = this.open.get(path);
    this.open.delete(doc.path);
    this.open.delete(path);
    this.open.set(path, doc);
    doc.path = path;
    monaco.editor.setModelLanguage(doc.model, languageOf(path));
    if (before && before !== doc) disposeLater(before.model);
  }

  close(doc: Document): void {
    if (this.open.get(doc.path) === doc) this.open.delete(doc.path);
    disposeLater(doc.model);
  }

  /** `doc` was used just now. Files that were not used for long and have no
   *  unsaved changes are closed. */
  used(doc: Document): void {
    if (this.open.get(doc.path) !== doc) return;
    this.open.delete(doc.path);
    this.open.set(doc.path, doc);
    const clean = [...this.open.values()].filter((d) => d !== doc && !changed(d));
    for (const old of clean.slice(0, Math.max(0, clean.length - MAX_CLEAN))) this.close(old);
  }

  closeAll(): void {
    for (const doc of this.open.values()) doc.model.dispose();
    this.open.clear();
  }
}

/** An editor still bound to the model saves its place from it first. */
function disposeLater(model: monaco.editor.ITextModel): void {
  setTimeout(() => {
    if (!model.isDisposed()) model.dispose();
  }, 0);
}
