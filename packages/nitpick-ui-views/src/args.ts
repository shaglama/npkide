/**
 * Splits a line into program arguments the way a shell does: quotes keep
 * blanks together and a backslash takes the next character as it is. Nothing
 * is expanded. A quote that is never closed runs to the end of the line.
 */
export function programArgs(line: string): string[] {
  const args: string[] = [];
  let current: string | null = null;
  let quote: string | null = null;
  for (let i = 0; i < line.length; i += 1) {
    const c = line[i]!;
    const next = line[i + 1];
    const escapes =
      c === "\\" &&
      next !== undefined &&
      (quote === null || (quote === '"' && (next === '"' || next === "\\")));
    if (escapes) {
      current = (current ?? "") + next;
      i += 1;
    } else if (quote !== null) {
      if (c === quote) quote = null;
      else current = (current ?? "") + c;
    } else if (c === '"' || c === "'") {
      quote = c;
      current ??= "";
    } else if (/\s/.test(c)) {
      if (current !== null) args.push(current);
      current = null;
    } else {
      current = (current ?? "") + c;
    }
  }
  if (current !== null) args.push(current);
  return args;
}

export const ARGS_PLACEHOLDER = 'Optional program arguments, e.g. one "two words"';
