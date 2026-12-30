import { formatCode, formatForSave } from "./apiClient.js";
import { rewrite, type Document } from "./documents.js";

/** The text as it is after formatting, which `npkfmt` can also refuse. A save
 *  gets none when the settings do not have files formatted then. */
type Formatter = (
  text: string,
) => Promise<{ readonly formattedText?: string; readonly changed: boolean } | { readonly error: string }>;

/** Asks for the text of a file as it is now. `null` when it is another one by
 *  the time the answer is there. */
async function asked(doc: Document, formatter: Formatter) {
  const { model } = doc;
  const version = model.getVersionId();
  const answer = await formatter(model.getValue());
  return !model.isDisposed() && model.getVersionId() === version ? answer : null;
}

function take(doc: Document, text: string): void {
  rewrite(doc.model, text);
  doc.formattedSince ??= doc.model.getAlternativeVersionId();
}

/** Formats a file because the person wants it, and says what came of it. From
 *  then on a save formats it as well. */
export async function format(doc: Document, formatter: Formatter = formatCode): Promise<string> {
  const answer = await asked(doc, formatter);
  if (!answer) return "Not formatted: the text changed meanwhile";
  if ("error" in answer) return `Format refused · ${answer.error}`;
  if (answer.formattedText !== undefined) take(doc, answer.formattedText);
  return answer.changed ? "Formatted · undo with Ctrl/Cmd+Z" : "Already formatted";
}

/** Formats a file that is about to be saved, as the settings want it, and
 *  returns what to add to the word that it is saved. */
export async function layOut(doc: Document, formatter: Formatter = formatForSave): Promise<string> {
  if (!doc.path.endsWith(".npk")) return "";
  const answer = await asked(doc, formatter);
  // What was typed meanwhile is formatted by the next save.
  if (!answer) return "";
  if ("error" in answer) return ` · not formatted: ${answer.error}`;
  if (answer.formattedText === undefined) return "";
  if (answer.changed && doc.formattedSince === null) return " · kept its own layout";
  take(doc, answer.formattedText);
  return "";
}

/** Whether this is the text that a save would make of a file: another window
 *  with the same unsaved text has saved it then. */
export async function savesAs(
  doc: Document,
  text: string,
  formatter: Formatter = formatForSave,
): Promise<boolean> {
  if (!doc.path.endsWith(".npk")) return false;
  if (doc.model.isDisposed()) return false;
  if (doc.model.getValue() === text) return true;
  // A save would keep this layout, even if the external text happens to
  // equal the formatter's output.
  if (doc.formattedSince === null) return false;
  const answer = await asked(doc, formatter);
  return !!answer && !("error" in answer) && answer.formattedText === text;
}
