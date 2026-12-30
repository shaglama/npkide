import type { FindGroup, FindRow } from "@nitpick/ui-views";
import type { FoundName, NameKind, Place } from "./names.js";

const KIND_WORDS: Partial<Record<NameKind, string>> = {
  typeParameter: "type parameter",
  rules: "limit rules",
};

/** Every place that uses a name, by file. */
export function referenceGroups(places: readonly Place[]): FindGroup[] {
  const files = new Map<string, FindRow[]>();
  for (const { relPath, range, line } of places) {
    const rows = files.get(relPath) ?? [];
    files.set(relPath, rows);
    rows.push({
      relPath,
      line: range.startLine,
      col: range.startCol,
      label: line,
      mark: [range.startCol - 1, range.endCol - 1],
      detail: `line ${range.startLine}`,
    });
  }
  return [...files].map(([title, rows]) => ({ title, rows }));
}

/** The files whose path has every part of the query, the best first: those
 *  whose own name has it, at its start before elsewhere, and short paths. */
export function matchingFiles(files: readonly string[], query: string, limit: number): string[] {
  const parts = query.toLowerCase().split(/[\s/]+/).filter(Boolean);
  const last = parts.at(-1);
  if (!last) return [];
  const found: { file: string; rank: number }[] = [];
  for (const file of files) {
    const path = file.toLowerCase();
    if (!parts.every((part) => path.includes(part))) continue;
    const at = path.slice(path.lastIndexOf("/") + 1).indexOf(last);
    found.push({ file, rank: (at < 0 ? 2 : at === 0 ? 0 : 1) * 10_000 + file.length });
  }
  return found
    .sort((a, b) => a.rank - b.rank || (a.file < b.file ? -1 : 1))
    .slice(0, limit)
    .map(({ file }) => file);
}

/** What a search shows: files first, then declarations. */
export function searchGroups(files: readonly string[], names: readonly FoundName[]): FindGroup[] {
  const fileRows = files.map((relPath) => ({
    relPath,
    line: 1,
    col: 1,
    label: relPath,
    detail: "",
  }));
  const nameRows = names.map((found) => ({
    relPath: found.relPath,
    line: found.range.startLine,
    col: found.range.startCol,
    label: found.name,
    detail: [
      KIND_WORDS[found.kind] ?? found.kind,
      ...(found.container ? [`in ${found.container}`] : []),
      `${found.relPath}:${found.range.startLine}`,
    ].join(" · "),
  }));
  return [
    { title: "Files", rows: fileRows },
    { title: "Names", rows: nameRows },
  ].filter((group) => group.rows.length);
}

export interface TextMatch {
  readonly relPath: string;
  readonly line: number;
  readonly col: number;
  readonly endCol: number;
  readonly lineText: string;
  readonly mark: readonly [number, number];
}

/** Workspace full-text search matches, grouped by file with marked spans. */
export function textSearchGroups(matches: readonly TextMatch[]): FindGroup[] {
  const files = new Map<string, FindRow[]>();
  for (const { relPath, line, col, lineText, mark } of matches) {
    const rows = files.get(relPath) ?? [];
    files.set(relPath, rows);
    rows.push({
      relPath,
      line,
      col,
      label: lineText,
      mark,
      detail: `line ${line}`,
    });
  }
  return [...files].map(([title, rows]) => ({ title, rows }));
}
