import type { LineColRange, TextEditHunk } from "@nitpick/protocol";
import * as monaco from "monaco-editor/editor/editor.api.js";
import type { Document } from "./documents.js";
import {
  coloursOf,
  completionAt,
  highlightsAt,
  NAME_KINDS,
  outlineOf,
  placesOf,
  renameableAt,
  renameAt,
  signatureAt,
  type Candidate,
  type FileEdits,
  type NameKind,
  type OutlineEntry,
  type Place,
  type Texts,
} from "./names.js";

/** What the editor's features need of the workbench around them. */
export interface Workbench {
  /** The file that a model shows. */
  documentOf(model: monaco.editor.ITextModel): Document | undefined;
  /** What to ask about a file with: its text and the other files' drafts. */
  texts(doc: Document): Texts;
  /** A file as it is now, without showing it; `null` if it cannot be opened. */
  load(relPath: string): Promise<Document | null>;
  /** Shows a place of a file, once the file is there. */
  goTo(relPath: string, line: number, column: number): Promise<void>;
  /** The cursor is about to jump within its file: remembers where it is. */
  leaving(): void;
  /** To the place before the last jump, and the other way. */
  back(): void;
  forward(): void;
  showReferences(name: string, places: readonly Place[]): void;
  /** Shows a section of the reference. */
  readOn(sectionId: number): void;
  /** Tells the person something. */
  say(message: string): void;
}

let workbench: Workbench | null = null;

/** Connects the editor's features to the workbench on the page. */
export function connectWorkbench(to: Workbench | null): void {
  workbench = to;
}

/** The file that a model shows, if the workbench has it open. */
export const documentOf = (model: monaco.editor.ITextModel): Document | undefined =>
  workbench?.documentOf(model);

/** Tells the person something, in the status line. */
export const tell = (message: string): void => workbench?.say(message);

/** Shows a section of the reference. */
export const readOn = (sectionId: number): void => workbench?.readOn(sectionId);

/** The workbench and what to ask the daemon with, for a file it shows. */
function asked(model: monaco.editor.ITextModel) {
  const doc = workbench?.documentOf(model);
  return workbench && doc ? { doc, bench: workbench, texts: workbench.texts(doc) } : null;
}

/** The texts a question about this model is asked with. */
export const textsOf = (model: monaco.editor.ITextModel): Texts | null =>
  asked(model)?.texts ?? null;

export const rangeOf = (r: LineColRange): monaco.Range =>
  new monaco.Range(r.startLine, r.startCol, r.endLine, r.endCol);

export const textEdit = (e: TextEditHunk): monaco.languages.TextEdit => ({
  range: rangeOf(e.range),
  text: e.newText,
});

const { CompletionItemKind, SymbolKind } = monaco.languages;

const COMPLETION_KINDS: Readonly<Record<NameKind, monaco.languages.CompletionItemKind>> = {
  module: CompletionItemKind.Module,
  function: CompletionItemKind.Function,
  method: CompletionItemKind.Method,
  struct: CompletionItemKind.Struct,
  enum: CompletionItemKind.Enum,
  variant: CompletionItemKind.EnumMember,
  trait: CompletionItemKind.Interface,
  impl: CompletionItemKind.Class,
  error: CompletionItemKind.EnumMember,
  rules: CompletionItemKind.Class,
  unit: CompletionItemKind.Unit,
  macro: CompletionItemKind.Function,
  type: CompletionItemKind.Class,
  typeParameter: CompletionItemKind.TypeParameter,
  field: CompletionItemKind.Field,
  constant: CompletionItemKind.Constant,
  variable: CompletionItemKind.Variable,
  parameter: CompletionItemKind.Variable,
  label: CompletionItemKind.Reference,
  keyword: CompletionItemKind.Keyword,
  file: CompletionItemKind.File,
  folder: CompletionItemKind.Folder,
};

const SYMBOL_KINDS: Readonly<Record<NameKind, monaco.languages.SymbolKind>> = {
  module: SymbolKind.Module,
  function: SymbolKind.Function,
  method: SymbolKind.Method,
  struct: SymbolKind.Struct,
  enum: SymbolKind.Enum,
  variant: SymbolKind.EnumMember,
  trait: SymbolKind.Interface,
  impl: SymbolKind.Class,
  error: SymbolKind.Constant,
  rules: SymbolKind.Constant,
  unit: SymbolKind.Constant,
  macro: SymbolKind.Constant,
  type: SymbolKind.Class,
  typeParameter: SymbolKind.TypeParameter,
  field: SymbolKind.Field,
  constant: SymbolKind.Constant,
  variable: SymbolKind.Variable,
  parameter: SymbolKind.Variable,
  label: SymbolKind.Variable,
  keyword: SymbolKind.Variable,
  file: SymbolKind.File,
  folder: SymbolKind.File,
};

/** Whether what was typed at `column` between two states of a line goes on
 *  past the end of the word there. */
function typedPastWord(before: string, now: string, column: number): boolean {
  const behind = before.length - (column - 1);
  return /\W/.test(now.slice(column - 1, Math.max(0, now.length - behind)));
}

const completion: monaco.languages.CompletionItemProvider = {
  // Behind a dot members are offered, behind `#` macros, and in the path of
  // an import files.
  triggerCharacters: [".", "#", '"', "/"],
  async provideCompletionItems(model, position, context) {
    const at = asked(model);
    const before = model.getLineContent(position.lineNumber);
    const done = at && (await completionAt(at.texts, position, context.triggerCharacter));
    // The answer holds the names for the word that was being typed. When the
    // next one has begun, the editor would look among them for that one too;
    // told nothing, it asks again.
    if (!done || model.isDisposed() || position.lineNumber > model.getLineCount()) return null;
    if (typedPastWord(before, model.getLineContent(position.lineNumber), position.column)) return null;
    const range = rangeOf(done.range);
    const item = (c: Candidate): monaco.languages.CompletionItem => ({
      label: c.label,
      kind: COMPLETION_KINDS[c.kind],
      detail: c.detail,
      insertText: c.insert ?? c.label,
      sortText: c.sort,
      range,
      ...(c.comment ? { documentation: c.comment } : {}),
      ...(c.import
        ? { additionalTextEdits: [textEdit(c.import)] }
        : {}),
    });
    return { incomplete: done.incomplete, suggestions: done.candidates.map(item) };
  },
};

const signature: monaco.languages.SignatureHelpProvider = {
  signatureHelpTriggerCharacters: ["(", ","],
  async provideSignatureHelp(model, position) {
    const at = asked(model);
    const call = at && (await signatureAt(at.texts, position));
    if (!call) return null;
    const parameters = call.parameters.map(([start, end]) => ({
      label: [start, end] as [number, number],
    }));
    const documentation = call.comment ? { documentation: call.comment } : {};
    return {
      value: {
        signatures: [{ label: call.label, parameters, ...documentation }],
        activeSignature: 0,
        activeParameter: call.active,
      },
      dispose() {},
    };
  },
};

/** A path outside the workspace is written in full. */
const isOutside = (relPath: string) => relPath.startsWith("/");

const definition: monaco.languages.DefinitionProvider = {
  async provideDefinition(model, position) {
    const at = asked(model);
    const places = at && (await placesOf("definition", at.texts, position));
    if (!at || !places) return null;
    const found: monaco.languages.Location[] = [];
    // The editor looks into the files before it offers a choice of places.
    for (const place of places.slice(0, 20)) {
      const doc = isOutside(place.relPath)
        ? null
        : place.relPath === at.doc.path
          ? at.doc
          : await at.bench.load(place.relPath);
      if (doc) found.push({ uri: doc.model.uri, range: rangeOf(place.range) });
    }
    const [first] = places;
    if (first && !found.length)
      at.bench.say(
        `Declared at ${first.relPath}:${first.range.startLine}, ` +
          (isOutside(first.relPath) ? "outside this workspace" : "which could not be opened"),
      );
    return found;
  },
};

const highlights: monaco.languages.DocumentHighlightProvider = {
  async provideDocumentHighlights(model, position) {
    const at = asked(model);
    const found = at && (await highlightsAt(at.texts, position));
    const { Read, Write } = monaco.languages.DocumentHighlightKind;
    return found?.map((h) => ({ range: rangeOf(h.range), kind: h.written ? Write : Read }));
  },
};

const symbols: monaco.languages.DocumentSymbolProvider = {
  displayName: "Nitpick",
  async provideDocumentSymbols(model) {
    const at = asked(model);
    const outline = at && (await outlineOf(at.texts));
    const symbol = (entry: OutlineEntry): monaco.languages.DocumentSymbol => ({
      name: entry.name,
      detail: entry.detail,
      kind: SYMBOL_KINDS[entry.kind],
      tags: [],
      range: rangeOf(entry.range),
      // Choosing it puts the cursor on the name, not on a comment above it.
      selectionRange: rangeOf(entry.nameRange),
      children: entry.children.map(symbol),
    });
    return outline?.map(symbol);
  },
};

const count = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;

/** A file whose text is another one than the question was asked with. */
function overtaken(before: Texts, now: Texts): string | undefined {
  if (before.relPath !== now.relPath || before.content !== now.content) return now.relPath;
  const drafts = Object.keys({ ...before.moduleDrafts, ...now.moduleDrafts });
  return drafts.find((path) => before.moduleDrafts[path] !== now.moduleDrafts[path]);
}

/** Renames everywhere, or changes nothing and says why. The changed files are
 *  unsaved then, so that the person can look at them and undo each. */
async function renameTo(
  model: monaco.editor.ITextModel,
  position: monaco.Position,
  newName: string,
): Promise<string> {
  const at = asked(model);
  if (!at) return "This file cannot be renamed in.";
  const [here, answer] = await Promise.all([
    renameableAt(at.texts, position),
    renameAt(at.texts, position, newName),
  ]);
  if ("refused" in here) return here.refused;
  if ("refused" in answer) return answer.refused;
  const changes: { doc: Document; file: FileEdits; edits: monaco.editor.IIdentifiedSingleEditOperation[] }[] = [];
  for (const file of answer.files) {
    const doc = file.relPath === at.texts.relPath ? at.doc : await at.bench.load(file.relPath);
    if (!doc) return `${file.relPath} could not be opened. Nothing was renamed.`;
    changes.push({
      doc,
      file,
      edits: file.edits.map(textEdit),
    });
  }
  // A text can have changed since the daemon read it: someone typed, and the
  // new text may use the name as well, or another program wrote the file.
  const stale = at.bench.documentOf(model) !== at.doc
    ? at.texts.relPath
    : overtaken(at.texts, at.bench.texts(at.doc)) ??
      changes.find(({ doc, file, edits }) => {
        if (doc.path !== file.relPath || at.bench.documentOf(doc.model) !== doc) return true;
        // The request supplied the editor text and drafts. For everything
        // read from disk, an added reference can leave every old range intact.
        const fromDisk = doc !== at.doc && !Object.hasOwn(at.texts.moduleDrafts, doc.path);
        if (fromDisk && doc.sha256 !== file.sha256) return true;
        return edits.some(({ range }) => doc.model.getValueInRange(range) !== here.name);
      })?.file.relPath;
  if (stale) return `${stale} changed meanwhile. Nothing was renamed; try again.`;
  let places = 0;
  for (const { doc, edits } of changes) {
    doc.model.pushStackElement();
    doc.model.pushEditOperations([], edits, () => null);
    doc.model.pushStackElement();
    places += edits.length;
  }
  return (
    `Renamed ${here.name} to ${newName} in ${count(places, "place")}, ` +
    `${count(changes.length, "file")} · not saved yet`
  );
}

const rename: monaco.languages.RenameProvider = {
  async resolveRenameLocation(model, position) {
    const nowhere = { range: monaco.Range.fromPositions(position), text: "" };
    const at = asked(model);
    if (!at) return nowhere;
    const name = await renameableAt(at.texts, position);
    if ("refused" in name) return { ...nowhere, rejectReason: name.refused };
    return { range: rangeOf(name.range), text: name.name };
  },
  async provideRenameEdits(model, position, newName) {
    const bench = workbench;
    // As it was typed: a blank around it is a slip and no part of the name.
    const outcome = await renameTo(model, position, newName.trim());
    bench?.say(outcome);
    // The edits are made, or refused: the editor itself can change only the
    // file it shows, and shows a refusal to nobody. A reason keeps it from
    // announcing a rename of its own, "in 0 files".
    return { edits: [], rejectReason: outcome };
  },
};

const LEGEND: monaco.languages.SemanticTokensLegend = {
  tokenTypes: [...NAME_KINDS],
  tokenModifiers: ["declaration", "language"],
};

/** Past this length a text is coloured by its spelling alone: the names of
 *  the whole file are looked up again after every pause in typing. */
const MAX_COLOURED = 2_000_000;

const colours: monaco.languages.DocumentSemanticTokensProvider = {
  getLegend: () => LEGEND,
  async provideDocumentSemanticTokens(model) {
    const at = model.getValueLength() > MAX_COLOURED ? null : asked(model);
    const names = at && (await coloursOf(at.texts));
    if (!names) return null;
    const data: number[] = [];
    let [line, column] = [1, 1];
    for (const [l, c, length, kind, declared, language] of names) {
      const type = NAME_KINDS.indexOf(kind);
      if (type < 0) continue;
      const bits = (declared ? 1 : 0) | (language ? 2 : 0);
      data.push(l - line, l === line ? c - column : c - 1, length, type, bits);
      [line, column] = [l, c];
    }
    return { data: Uint32Array.from(data) };
  },
  releaseDocumentSemanticTokens() {},
};

/** Every place that uses the name at the cursor, listed beside the editor. */
async function findReferences(editor: monaco.editor.ICodeEditor): Promise<void> {
  const model = editor.getModel();
  const position = editor.getPosition();
  const at = model && asked(model);
  if (!at || !position) return;
  const name = model.getWordAtPosition(position)?.word;
  const places = await placesOf("references", at.texts, position);
  if (!places) at.bench.say("nitpickd did not answer.");
  else if (!name || !places.length) at.bench.say("No name with known references is at the cursor.");
  else at.bench.showReferences(name, places);
}

export const onMac = () => /Mac|iPhone|iPad/.test(navigator.platform);

/** Registers everything that needs to know what a name refers to. */
export function registerNameFeatures(): void {
  const language = "nitpick";
  monaco.languages.registerCompletionItemProvider(language, completion);
  monaco.languages.registerSignatureHelpProvider(language, signature);
  monaco.languages.registerDefinitionProvider(language, definition);
  monaco.languages.registerDocumentHighlightProvider(language, highlights);
  monaco.languages.registerDocumentSymbolProvider(language, symbols);
  monaco.languages.registerRenameProvider(language, rename);
  monaco.languages.registerDocumentSemanticTokensProvider(language, colours);
  monaco.editor.addEditorAction({
    id: "anvil.findReferences",
    label: "Find All References",
    keybindings: [monaco.KeyMod.Shift | monaco.KeyCode.F12],
    precondition: "editorLangId == nitpick",
    contextMenuGroupId: "navigation",
    contextMenuOrder: 1.6,
    run: findReferences,
  });
  const { KeyCode, KeyMod } = monaco;
  monaco.editor.addEditorAction({
    id: "anvil.back",
    label: "Go Back",
    // On a Mac, Option and an arrow move by a word.
    keybindings: [onMac() ? KeyMod.WinCtrl | KeyCode.Minus : KeyMod.Alt | KeyCode.LeftArrow],
    run: () => workbench?.back(),
  });
  monaco.editor.addEditorAction({
    id: "anvil.forward",
    label: "Go Forward",
    keybindings: [
      onMac()
        ? KeyMod.WinCtrl | KeyMod.Shift | KeyCode.Minus
        : KeyMod.Alt | KeyCode.RightArrow,
    ],
    run: () => workbench?.forward(),
  });
  // A definition can be in a file that the editor does not show.
  monaco.editor.registerEditorOpener({
    async openCodeEditor(source, resource, place) {
      const model = monaco.editor.getModel(resource);
      const doc = model && workbench?.documentOf(model);
      if (!workbench || !doc) return false;
      if (model === source.getModel()) {
        // The editor goes there by itself.
        workbench.leaving();
        return false;
      }
      const start =
        place && "startLineNumber" in place ? monaco.Range.getStartPosition(place) : place;
      await workbench.goTo(doc.path, start?.lineNumber ?? 1, start?.column ?? 1);
      return true;
    },
  });
}
