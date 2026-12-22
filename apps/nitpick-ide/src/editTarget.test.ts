import { describe, expect, it } from "vitest";
import { editTargetMismatch } from "./editTarget.js";

describe("editTargetMismatch", () => {
  it("allows edits on the file that was analyzed", () => {
    expect(editTargetMismatch("src/a.npk", "src/a.npk")).toBeNull();
  });

  it("refuses edits on another file, naming the analyzed one", () => {
    const why = editTargetMismatch("src/a.npk", "src/b.npk");
    expect(why).not.toBeNull();
    expect(why).toContain("src/a.npk");
  });

  it("refuses edits when no analysis is current", () => {
    expect(editTargetMismatch(null, "src/a.npk")).not.toBeNull();
    expect(editTargetMismatch("src/a.npk", undefined)).not.toBeNull();
  });
});
