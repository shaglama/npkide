import type { Known } from "./checks.js";

/**
 * Quick fixes and missing failsafe arms come from the analysis of one text of
 * one file, at that text's line numbers. A jump into another file keeps the
 * analysis on screen, and so does typing until there is a newer one, so its
 * edits must not be applied to whatever is in the editor now. Returns why the
 * edits cannot be applied to `activePath`, or null.
 */
export function editTargetMismatch(
  { path, result, stale }: Pick<Known, "path" | "result" | "stale">,
  activePath: string | undefined,
): string | null {
  if (!result || activePath === undefined) {
    return "Analyze this file again before applying its fixes";
  }
  if (path !== activePath) {
    return `These edits are for ${path}. Open it and analyze it again to apply them.`;
  }
  return stale ? "The text has changed since. The next check brings these edits up to date." : null;
}
