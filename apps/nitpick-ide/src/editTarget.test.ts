import { describe, expect, it } from "vitest";
import { editTargetMismatch } from "./editTarget.js";

describe("editTargetMismatch", () => {
  const result = { cleanExit: true, armEdits: [], diagnostics: [], quickfixes: [] };
  const known = { path: "src/a.npk", result, stale: false };

  it("allows edits on the file that was analyzed", () => {
    expect(editTargetMismatch(known, "src/a.npk")).toBeNull();
  });

  it("refuses edits on another file, naming the analyzed one", () => {
    const why = editTargetMismatch(known, "src/b.npk");
    expect(why).not.toBeNull();
    expect(why).toContain("src/a.npk");
  });

  it("refuses edits on a text that has changed", () => {
    expect(editTargetMismatch({ ...known, stale: true }, "src/a.npk")).toContain("changed");
  });

  it("refuses edits when no analysis is current", () => {
    expect(editTargetMismatch({ ...known, result: null }, "src/a.npk")).not.toBeNull();
    expect(editTargetMismatch(known, undefined)).not.toBeNull();
  });
});
