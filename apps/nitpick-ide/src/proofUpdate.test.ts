import type {
  BorrowRangesResponse,
  FailsafePathsResponse,
  ProofObligationRow,
  ProofStatusResponse,
} from "@nitpick/protocol";
import { describe, expect, it } from "vitest";
import type { AnalyzePayload } from "./apiClient.js";
import { markProven, mergeProgress, proofUpdate } from "./proofUpdate.js";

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
  functions: [
    { name: "main", startLine: 1, endLine: 3 },
    { name: "helper", startLine: 4, endLine: 6 },
  ],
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

describe("a proof table", () => {
  const row = (id: string, state: ProofObligationRow["state"]): ProofObligationRow => ({
    id,
    symbol: "@main",
    kind: "bounds",
    state,
    tier: 1,
    smtSha256: "a",
    relPath: "main.npk",
    line: 1,
    rlimitUsed: null,
    wallMs: null,
    candidateCounterexample: null,
  });
  const table: ProofStatusResponse = {
    obligations: [row("1_1", "queued"), row("1_2", "checker"), row("2_1", "queued")],
    elisionSummary: { total: 3, discharged: 0, open: 0, budget: 0 },
  };

  it("takes the changed rows in their places and keeps the others", () => {
    const next = mergeProgress(table, {
      revision: 4,
      changed: [row("2_1", "open"), row("1_1", "discharged")],
      elisionSummary: { total: 3, discharged: 1, open: 1, budget: 0 },
    });
    expect(next.obligations.map((r) => [r.id, r.state])).toEqual([
      ["1_1", "discharged"],
      ["1_2", "checker"],
      ["2_1", "open"],
    ]);
    expect(next.obligations[1]).toBe(table.obligations[1]);
    expect(next.elisionSummary.open).toBe(1);
  });

  it("marks a division as proven only when all of its own rows are", () => {
    const hop = (line: number, expr: string) => ({ fnName: "main", uri: "file:///w/main.npk", line, expr });
    const paths: FailsafePathsResponse = {
      failsafeSpan: { uri: "file:///w/main.npk", startLine: 1, endLine: 1 },
      requiredArms: [],
      missingArms: [],
      deadArms: [],
      deferHazards: [],
      witnessPaths: [
        { errorId: "DivByZero", hops: [hop(2, "f();"), hop(5, "int32:x = a / b;")] },
        { errorId: "DivByZero", hops: [hop(8, "int32:y = a / b\n    + c / d;")] },
        { errorId: "DivByZero", hops: [hop(20, "int32:z = a / b;")] },
        { errorId: "EBoom", hops: [hop(5, "!!! EBoom;")] },
      ],
    };
    const division = (id: string, line: number, over: Partial<ProofObligationRow> = {}) => ({
      ...row(id, "discharged"),
      kind: "div-zero" as const,
      line,
      ...over,
    });
    const proven = (rows: ProofObligationRow[]) =>
      markProven(paths, { ...table, obligations: rows }, "main.npk").witnessPaths.map((path) =>
        path.hops.map((h) => h.smtDischarged ?? false),
      );
    const done = [division("a", 5), division("b", 8), division("c", 9)];
    expect(proven(done)).toEqual([[false, true], [true], [false], [false]]);
    // One division on the statement's second line is still open.
    expect(proven([...done.slice(0, 2), division("c", 9, { state: "open" })])[1]).toEqual([false]);
    // The same line of another file, or another check on this line, says nothing.
    expect(proven([division("a", 5, { relPath: "util.npk" })])[0]).toEqual([false, false]);
    expect(proven([division("a", 5, { kind: "overflow" })])[0]).toEqual([false, false]);
    expect(markProven(paths, null, "main.npk")).toBe(paths);
  });
});
