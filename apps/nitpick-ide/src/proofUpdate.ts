import type { AnalyzePayload } from "./apiClient.js";

/** What a proof job's progress changes in the analysis on screen. */
export type ProofNews = Partial<Pick<AnalyzePayload, "proofStatus" | "proofJobId" | "analysisError">>;

/**
 * A state update that applies a proof job's news to the analysis on screen.
 * `started` is the analysis the job came with. Only the news is applied, so
 * anything that changed since it arrived (a Borrows function chosen at the
 * cursor) stays as it is. An analysis of another job, or none, is left alone.
 */
export function proofUpdate(
  started: AnalyzePayload,
  news: ProofNews,
): (shown: AnalyzePayload | null) => AnalyzePayload | null {
  const job = started.proofJobId;
  return (shown) => (shown && job && shown.proofJobId === job ? { ...shown, ...news } : shown);
}
