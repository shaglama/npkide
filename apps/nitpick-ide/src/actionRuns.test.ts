import { describe, expect, it } from "vitest";
import { ActionRuns, IDLE_ACTIONS, withBusy } from "./actionRuns.js";

describe("Format and Compare runs", () => {
  it("starting one leaves the other in flight current", () => {
    const runs = new ActionRuns();
    const format = runs.start("format");
    const compare = runs.start("compare");
    expect(runs.isCurrent(format)).toBe(true);
    expect(runs.isCurrent(compare)).toBe(true);
  });

  it("a newer run of the same action retires the older one", () => {
    const runs = new ActionRuns();
    const first = runs.start("compare");
    const second = runs.start("compare");
    expect(runs.isCurrent(first)).toBe(false);
    expect(runs.isCurrent(second)).toBe(true);
  });

  it("a change to the document retires every run", () => {
    const runs = new ActionRuns();
    const before = runs.documentRevision;
    const started = [runs.start("format"), runs.start("compare")];
    expect(runs.documentRevision).toBe(before);
    runs.invalidate();
    expect(runs.documentRevision).not.toBe(before);
    for (const run of started) expect(runs.isCurrent(run)).toBe(false);
    expect(runs.isCurrent(runs.start("format"))).toBe(true);
  });

  it("each action is busy on its own", () => {
    let busy = withBusy(IDLE_ACTIONS, "compare", true);
    busy = withBusy(busy, "format", true);
    expect(busy).toEqual({ format: true, compare: true });
    busy = withBusy(busy, "format", false);
    expect(busy).toEqual({ format: false, compare: true });
    expect(IDLE_ACTIONS).toEqual({ format: false, compare: false });
  });
});
