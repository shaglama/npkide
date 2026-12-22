/**
 * Quick fixes and missing failsafe arms come from the analysis of one file,
 * at that file's line numbers. A jump into another file keeps the analysis
 * on screen, so its edits must not be applied to whatever file is open now.
 * Returns why the edits cannot be applied to `activePath`, or null.
 */
export function editTargetMismatch(
  analyzedPath: string | null,
  activePath: string | undefined,
): string | null {
  if (analyzedPath === null || activePath === undefined) {
    return "Analyze this file again before applying its fixes";
  }
  if (analyzedPath !== activePath) {
    return `These edits are for ${analyzedPath}. Open it and analyze it again to apply them.`;
  }
  return null;
}
