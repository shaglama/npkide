/** One change of a text, as Monaco reports it. */
export interface Change {
  readonly range: {
    readonly startLineNumber: number;
    readonly startColumn: number;
    readonly endLineNumber: number;
    readonly endColumn: number;
  };
  readonly text: string;
}

export interface Place {
  readonly line: number;
  readonly column: number;
}

function moved(at: Place, { range, text }: Change): Place {
  const { startLineNumber, startColumn, endLineNumber, endColumn } = range;
  const before = (line: number, column: number) =>
    at.line < line || (at.line === line && at.column < column);
  if (before(startLineNumber, startColumn)) return at;
  // It stood in what is gone.
  if (before(endLineNumber, endColumn)) return { line: startLineNumber, column: startColumn };
  const lines = text.split(/\r\n|\r|\n/);
  const last = lines.at(-1)!.length + (lines.length > 1 ? 1 : startColumn);
  return {
    line: at.line - endLineNumber + startLineNumber + lines.length - 1,
    column: at.line === endLineNumber ? at.column - endColumn + last : at.column,
  };
}

/** Where the places of a text went that has changed since, by file. */
export class Moves {
  private readonly since = new Map<string, Change[]>();

  /** What one edit changed. The changes are of the text before it, and the
   *  last one in the file comes first, so none moves another. */
  record(path: string, changes: readonly Change[]): void {
    this.since.set(path, [...(this.since.get(path) ?? []), ...changes]);
  }

  /** Where the text at a place is now. */
  now(path: string, line: number, column = 1): Place {
    return (this.since.get(path) ?? []).reduce<Place>(moved, { line, column });
  }

  clear(): void {
    this.since.clear();
  }
}
