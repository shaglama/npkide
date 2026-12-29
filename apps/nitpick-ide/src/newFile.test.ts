import { describe, expect, it } from "vitest";
import { whyNotNamed } from "./newFile.js";

describe("the name of a new file", () => {
  const files = ["nitpick.toml", "src/main.npk", "src/build/steps.npk"];

  it("may be any path in the project", () => {
    for (const name of ["b.npk", "src/util.npk", "docs/a b.md", "src/build/more.npk", "src/target/x.npk"])
      expect(whyNotNamed(name, files), name).toBeNull();
  });

  it("is refused with what is wrong with it", () => {
    const why = (name: string) => whyNotNamed(name, files);
    expect(why("src/main.npk")).toBe("src/main.npk exists already.");
    for (const name of ["", "/a.npk", "a/../b.npk", "./a.npk", "a//b.npk"])
      expect(why(name), name).toMatch(/^Enter a path in this project/);
    for (const name of ["a.txt", "a", "src/npk", "a.npk/"])
      expect(why(name), name).not.toBeNull();
    expect(why("a.txt")).toMatch(/ends in \.npk, \.toml or \.md/);
    for (const name of ["my-file.npk", "src/1st.npk", ".npk"])
      expect(why(name), name).toMatch(/named after its module/);
  });

  it("is not in a folder whose files are not listed", () => {
    for (const name of [".git/a.md", ".nitpick/a.toml", "x/node_modules/a.npk", "build/a.npk", "target/a.npk"])
      expect(whyNotNamed(name, files), name).toMatch(/are not listed/);
    // Here `build` is a folder of the project.
    expect(whyNotNamed("build/a.npk", ["build/b.npk"])).toBeNull();
  });
});
