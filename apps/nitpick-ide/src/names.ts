import type { LineColRange, TextEditHunk } from "@nitpick/protocol";
import { apiFetch } from "./apiClient.js";

/** The texts a question is about: the file in the editor, and the unsaved
 *  text of the other Nitpick files in this window. */
export interface Texts {
  /** Empty when the editor shows no Nitpick file. */
  readonly relPath: string;
  readonly content: string;
  readonly moduleDrafts: Readonly<Record<string, string>>;
}

/** One-based, the column in UTF-16 units: a position of the editor. */
export interface At {
  readonly lineNumber: number;
  readonly column: number;
}

/** What a name can be, as the daemon calls it. */
export const NAME_KINDS = [
  "module",
  "function",
  "method",
  "struct",
  "enum",
  "variant",
  "trait",
  "impl",
  "error",
  "rules",
  "unit",
  "macro",
  "type",
  "typeParameter",
  "field",
  "constant",
  "variable",
  "parameter",
  "label",
  "keyword",
  "file",
  "folder",
] as const;

export type NameKind = (typeof NAME_KINDS)[number];

/** A name of a file: line, column, length, what it is, whether it is declared
 *  here, and whether it belongs to the language. */
export type ColouredName = readonly [number, number, number, NameKind, boolean, boolean];

/** A place where a name is written. One outside the workspace has its full
 *  path, and the workbench does not open it. */
export interface Place {
  readonly relPath: string;
  readonly range: LineColRange;
  /** The line of source it is on. */
  readonly line: string;
}

export interface Candidate {
  readonly label: string;
  readonly kind: NameKind;
  readonly detail: string;
  readonly comment: string | null;
  /** What is written, when that is not the label. */
  readonly insert: string | null;
  readonly sort: string;
  /** The import that the name needs first. */
  readonly import: TextEditHunk | null;
}

export interface Completion {
  /** The letters that are there already. */
  readonly range: LineColRange;
  readonly incomplete: boolean;
  readonly candidates: readonly Candidate[];
}

export interface Signature {
  readonly label: string;
  /** Where each parameter stands in the label. */
  readonly parameters: readonly (readonly [number, number])[];
  readonly active: number;
  readonly comment: string | null;
}

export interface OutlineEntry {
  readonly name: string;
  readonly detail: string;
  readonly kind: NameKind;
  readonly range: LineColRange;
  readonly nameRange: LineColRange;
  readonly children: readonly OutlineEntry[];
}

export interface FoundName {
  readonly name: string;
  readonly kind: NameKind;
  /** The type, `impl` or inline module it is written in. */
  readonly container: string | null;
  readonly relPath: string;
  readonly range: LineColRange;
}

export interface FileEdits {
  readonly relPath: string;
  /** Hash of the source the daemon used for these edits. */
  readonly sha256: string;
  readonly edits: readonly TextEditHunk[];
}

export interface Refused {
  readonly refused: string;
}

/** Asks the daemon; `null` when it did not answer. */
async function ask<T>(
  texts: Texts,
  question: { readonly ask: string; readonly [key: string]: unknown },
  at?: At,
): Promise<T | null> {
  try {
    const where = at ? { line: at.lineNumber, col: at.column } : {};
    const res = await apiFetch(
      "/api/workbench/names",
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ ...texts, ...where, ...question }),
      },
      15_000,
    );
    return res.ok ? ((await res.json()) as T) : null;
  } catch {
    return null;
  }
}

/** `trigger` is the character whose typing made the editor ask by itself. */
export const completionAt = (texts: Texts, at: At, trigger?: string) =>
  ask<Completion>(texts, { ask: "completion", ...(trigger ? { trigger } : {}) }, at);

export const signatureAt = (texts: Texts, at: At) =>
  ask<Signature>(texts, { ask: "signature" }, at);

export const outlineOf = async (texts: Texts) =>
  (await ask<{ outline: OutlineEntry[] }>(texts, { ask: "outline" }))?.outline ?? null;

export const coloursOf = async (texts: Texts) =>
  (await ask<{ colours: ColouredName[] }>(texts, { ask: "colours" }))?.colours ?? null;

export const highlightsAt = async (texts: Texts, at: At) =>
  (
    await ask<{ highlights: { range: LineColRange; written: boolean }[] }>(
      texts,
      { ask: "highlights" },
      at,
    )
  )?.highlights ?? null;

/** Where the name at a place is declared, or every place that uses it. */
export const placesOf = async (which: "definition" | "references", texts: Texts, at: At) =>
  (await ask<{ places: Place[] }>(texts, { ask: which }, at))?.places ?? null;

export const findNames = (texts: Texts, query: string) =>
  ask<{ found: FoundName[]; more: boolean }>(texts, { ask: "find", query });

const NO_ANSWER: Refused = { refused: "nitpickd did not answer. Nothing was renamed." };

/** The name a rename at this place would change. */
export const renameableAt = async (texts: Texts, at: At) =>
  (await ask<{ range: LineColRange; name: string } | Refused>(texts, { ask: "renameable" }, at)) ??
  NO_ANSWER;

export const renameAt = async (texts: Texts, at: At, newName: string) =>
  (await ask<{ files: FileEdits[] } | Refused>(texts, { ask: "rename", newName }, at)) ?? NO_ANSWER;
