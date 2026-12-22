import { describe, expect, it } from "vitest";
import { ActionRuns, IDLE_ACTIONS, withBusy } from "./actionRuns.js";

describe("Analyze, Format and Compare runs", () => {
  it("starting Format or Compare leaves an Analyze in flight current", () => {
    const runs = new ActionRuns();
    const analyze = runs.start("analyze");
    const format = runs.start("format");
    const compare = runs.start("compare");
    expect(runs.isCurrent(analyze)).toBe(true);
    expect(runs.isCurrent(format)).toBe(true);
    expect(runs.isCurrent(compare)).toBe(true);
  });

  it("a newer run of the same action retires the older one", () => {
    const runs = new ActionRuns();
    const first = runs.start("analyze");
    const second = runs.start("analyze");
    expect(runs.isCurrent(first)).toBe(false);
    expect(runs.isCurrent(second)).toBe(true);
  });

  it("a change to the document retires every run", () => {
    const runs = new ActionRuns();
    const before = runs.documentRevision;
    const started = [runs.start("analyze"), runs.start("format"), runs.start("compare")];
    expect(runs.documentRevision).toBe(before);
    runs.invalidate();
    expect(runs.documentRevision).not.toBe(before);
    for (const run of started) expect(runs.isCurrent(run)).toBe(false);
    expect(runs.isCurrent(runs.start("format"))).toBe(true);
  });

  it("a status written for an older moment is known to be out of date", () => {
    const runs = new ActionRuns();
    const seen = runs.latestEvent;
    runs.start("compare");
    expect(runs.latestEvent).not.toBe(seen);
  });

  it("each action is busy on its own", () => {
    let busy = withBusy(IDLE_ACTIONS, "analyze", true);
    busy = withBusy(busy, "format", true);
    expect(busy).toEqual({ analyze: true, format: true, compare: false });
    busy = withBusy(busy, "format", false);
    expect(busy).toEqual({ analyze: true, format: false, compare: false });
    expect(IDLE_ACTIONS).toEqual({ analyze: false, format: false, compare: false });
  });
});
