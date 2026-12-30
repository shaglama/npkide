import { describe, expect, it } from "vitest";
import {
  ancestorDirs,
  buildFileTree,
  dropDestination,
  filterFileTree,
  flattenVisibleTree,
} from "./fileTree.js";

describe("fileTree", () => {
  it("builds a sorted tree with folders first, empty dirs, drafts, and rolled-up counts", () => {
    const tree = buildFileTree({
      files: ["README.md", "src/util.npk", "src/main.npk", "nitpick.toml"],
      dirs: ["docs", "src", "src/empty"],
      drafts: ["src/util.npk", "src/fresh.npk"],
      scratchPaths: ["src/fresh.npk"],
      diagnostics: {
        "src/main.npk": { errors: 2, warnings: 1 },
        "src/util.npk": { errors: 0, warnings: 3 },
      },
      gitStatuses: {
        "src/main.npk": "M",
        "README.md": "?",
      },
    });

    expect(tree.map((n) => `${n.kind}:${n.name}`)).toEqual([
      "dir:docs",
      "dir:src",
      "file:nitpick.toml",
      "file:README.md",
    ]);

    const src = tree[1]!;
    expect(src.dirty).toBe(true);
    expect(src.gitChanged).toBe(true);
    expect(tree[0]!.gitChanged).toBe(false);
    expect(tree[3]!).toMatchObject({ path: "README.md", gitStatus: "?", gitChanged: true });
    expect(src.errors).toBe(2);
    expect(src.warnings).toBe(4);
    expect(src.children.map((n) => `${n.kind}:${n.name}`)).toEqual([
      "dir:empty",
      "file:fresh.npk",
      "file:main.npk",
      "file:util.npk",
    ]);
    expect(src.children[1]).toMatchObject({ path: "src/fresh.npk", dirty: true, scratch: true });
    expect(src.children[2]).toMatchObject({ path: "src/main.npk", gitStatus: "M", gitChanged: true });
    expect(src.children[3]).toMatchObject({ path: "src/util.npk", dirty: true, scratch: false });
  });

  it("filters branches and flattens visible rows", () => {
    const tree = buildFileTree({
      files: ["src/core/calc.npk", "src/main.npk", "README.md"],
      dirs: ["src", "src/core"],
    });
    expect(flattenVisibleTree(tree, new Set()).map((n) => n.path)).toEqual(["src", "README.md"]);
    expect(flattenVisibleTree(tree, new Set(["src"])).map((n) => n.path)).toEqual([
      "src",
      "src/core",
      "src/main.npk",
      "README.md",
    ]);

    const filtered = filterFileTree(tree, "calc");
    expect(flattenVisibleTree(filtered, new Set(), true).map((n) => n.path)).toEqual([
      "src",
      "src/core",
      "src/core/calc.npk",
    ]);
  });

  it("computes ancestor dirs and validates drag-and-drop destinations", () => {
    expect(ancestorDirs("src/core/calc.npk")).toEqual(["src", "src/core"]);
    expect(ancestorDirs("main.npk")).toEqual([]);

    expect(dropDestination("src/util.npk", "file", "src/core")).toBe("src/core/util.npk");
    expect(dropDestination("src/util.npk", "file", "")).toBe("util.npk");
    expect(dropDestination("src/util.npk", "file", "src")).toBeNull();
    expect(dropDestination("main.npk", "file", "")).toBeNull();
    expect(dropDestination("src/core", "dir", "src/core")).toBeNull();
    expect(dropDestination("src/core", "dir", "src/core/deep")).toBeNull();
    expect(dropDestination("src/core", "dir", "lib")).toBe("lib/core");
  });
});
