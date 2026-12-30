import { describe, expect, it } from "vitest";
import type { GitStatus } from "./apiClient.js";
import {
  branchDisplayName,
  gitFileStatusMap,
  gitStatusBadgeClass,
  gitStatusLabel,
  splitFilePath,
  totalGitChanges,
} from "./gitHelpers.js";

const BASE: GitStatus = {
  available: true,
  isRepo: true,
  repoRoot: "/repo",
  branch: "main",
  headOid: "abc1234",
  detached: false,
  unborn: false,
  upstream: "origin/main",
  ahead: 1,
  behind: 0,
  hasRemote: true,
  staged: [{ relPath: "src/a.npk", status: "M", origPath: null }],
  unstaged: [
    { relPath: "src/a.npk", status: "M", origPath: null },
    { relPath: "src/b.npk", status: "D", origPath: null },
  ],
  untracked: [{ relPath: "notes.txt", status: "?", origPath: null }],
  conflicts: [],
  stagedOutside: [],
  merging: false,
  branches: [],
  recentCommits: [],
};

describe("git helpers", () => {
  it("labels statuses and picks badge classes cleanly", () => {
    expect(gitStatusLabel("M")).toBe("Modified");
    expect(gitStatusLabel("A")).toBe("Added");
    expect(gitStatusLabel("D")).toBe("Deleted");
    expect(gitStatusLabel("?")).toBe("Untracked");
    expect(gitStatusLabel("UU")).toBe("Conflict");
    expect(gitStatusBadgeClass("A")).toBe("npk-git-badge-add");
    expect(gitStatusBadgeClass("D")).toBe("npk-git-badge-del");
    expect(gitStatusBadgeClass("M")).toBe("npk-git-badge-mod");
    expect(gitStatusBadgeClass("UU")).toBe("npk-git-badge-conflict");
  });

  it("deduplicates files appearing in both staged and unstaged lists", () => {
    expect(totalGitChanges(BASE)).toBe(3);
    expect(totalGitChanges(null)).toBe(0);
    expect(totalGitChanges({ ...BASE, isRepo: false })).toBe(0);
  });

  it("formats normal and detached branch names and splits file paths", () => {
    expect(branchDisplayName(BASE)).toBe("main");
    expect(branchDisplayName({ ...BASE, detached: true, branch: null })).toBe(
      "detached @ abc1234",
    );
    expect(splitFilePath("src/math/util.npk")).toEqual({ name: "util.npk", dir: "src/math" });
    expect(splitFilePath("README.md")).toEqual({ name: "README.md", dir: "" });
  });

  it("maps explorer file statuses with conflict > unstaged > staged > untracked priority", () => {
    expect(gitFileStatusMap(null)).toEqual({});
    expect(
      gitFileStatusMap({
        ...BASE,
        staged: [{ relPath: "src/added.npk", status: "A", origPath: null }],
        conflicts: [{ relPath: "src/b.npk", status: "UU", origPath: null }],
      }),
    ).toEqual({
      "notes.txt": "?",
      "src/added.npk": "A",
      "src/a.npk": "M",
      "src/b.npk": "!",
    });
  });
});
