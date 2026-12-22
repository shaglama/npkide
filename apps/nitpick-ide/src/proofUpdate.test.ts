import type { BorrowRangesResponse, ProofStatusResponse } from "@nitpick/protocol";
import { describe, expect, it } from "vitest";
import type { AnalyzePayload } from "./apiClient.js";
import { proofUpdate } from "./proofUpdate.js";

const borrowsOf = (fnName: string): BorrowRangesResponse => ({
  fnName,
  claims: [],
  bindings: [],
  escapeViolations: [],
  wildUnpairedAllocLines: [],
  wildxViolations: [],
});

const proofOf = (discharged: number): ProofStatusResponse => ({
  obligations: [],
  elisionSummary: { total: 2, discharged, open: 0, budget: 0 },
});

const started: AnalyzePayload = {
  cleanExit: true,
  armEdits: [],
  diagnostics: [],
  quickfixes: [],
  borrows: borrowsOf("main"),
  functions: ["main", "helper"],
  proofStatus: proofOf(0),
  proofJobId: "job-1",
};

describe("news from a running proof job", () => {
  it("keeps a Borrows function chosen after the analysis arrived", () => {
    const shown: AnalyzePayload = { ...started, borrows: borrowsOf("helper") };
    const next = proofUpdate(started, { proofStatus: proofOf(2) })(shown);
    expect(next?.borrows?.fnName).toBe("helper");
    expect(next?.proofStatus?.elisionSummary.discharged).toBe(2);
  });

  it("keeps the Borrows choice when the job fails", () => {
    const shown: AnalyzePayload = { ...started, borrows: borrowsOf("helper") };
    const next = proofUpdate(started, {
      proofStatus: null,
      proofJobId: null,
      analysisError: "Z3 went away",
    })(shown);
    expect(next?.borrows?.fnName).toBe("helper");
    expect(next?.analysisError).toBe("Z3 went away");
    expect(next?.proofJobId).toBeNull();
  });

  it("leaves an analysis of another job, or none, as it is", () => {
    const other: AnalyzePayload = { ...started, proofJobId: "job-2" };
    expect(proofUpdate(started, { proofStatus: proofOf(2) })(other)).toBe(other);
    expect(proofUpdate(started, { proofStatus: proofOf(2) })(null)).toBeNull();
  });
});
