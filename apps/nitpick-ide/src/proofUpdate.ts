import type { FailsafePathsResponse, ProofProgress, ProofStatusResponse } from "@nitpick/protocol";

/** The proof table with the rows that changed put in their places. */
export function mergeProgress(
  table: ProofStatusResponse,
  progress: ProofProgress,
): ProofStatusResponse {
  const changed = new Map(progress.changed.map((row) => [row.id, row]));
  return {
    obligations: table.obligations.map((row) => changed.get(row.id) ?? row),
    elisionSummary: progress.elisionSummary,
  };
}

/**
 * The failure paths of `file`, with each division Z3 has proven safe marked.
 * A path ends with the statement that divides, which may span several lines.
 */
export function markProven(
  paths: FailsafePathsResponse,
  proof: ProofStatusResponse | null | undefined,
  file: string,
): FailsafePathsResponse {
  const divisions =
    proof?.obligations.filter((row) => row.kind === "div-zero" && row.relPath === file) ?? [];
  if (!divisions.length) return paths;
  return {
    ...paths,
    witnessPaths: paths.witnessPaths.map((path) => {
      const last = path.hops.at(-1);
      if (path.errorId !== "DivByZero" || !last) return path;
      const end = last.line + last.expr.split("\n").length - 1;
      const rows = divisions.filter((row) => row.line >= last.line && row.line <= end);
      if (!rows.length || rows.some((row) => row.state !== "discharged")) return path;
      return { ...path, hops: [...path.hops.slice(0, -1), { ...last, smtDischarged: true }] };
    }),
  };
}
