import { describe, expect, it } from "vitest";
import { whyNotFolder, whyNotNamed } from "./newFile.js";

describe("the name of a new file", () => {
  const files = ["nitpick.toml", "src/main.npk", "src/build/steps.npk"];
  const dirs = ["src", "src/build", "docs"];

  it("may be any valid path in the project", () => {
    for (const name of [
      "b.npk",
      "src/util.npk",
      "docs/a b.md",
      "src/build/more.npk",
      "src/target/x.npk",
      "notes.txt",
      "Makefile",
      ".gitignore",
      "config/settings.json",
    ])
      expect(whyNotNamed(name, files, dirs), name).toBeNull();
  });

  it("is refused with what is wrong with it", () => {
    const why = (name: string) => whyNotNamed(name, files, dirs);
    expect(why("src/main.npk")).toBe("src/main.npk exists already.");
    expect(why("docs")).toBe("docs exists already.");
    expect(why("nitpick.toml/child.txt")).toBe("nitpick.toml is a file, not a folder.");
    for (const name of ["", "/a.npk", "a/../b.npk", "./a.npk", "a//b.npk", "a.npk/", "a\\b.npk"])
      expect(why(name), name).toMatch(/^Enter a path in this project/);
    for (const name of ["my-file.npk", "src/1st.npk", ".npk"])
      expect(why(name), name).toMatch(/named after its module/);
  });

  it("is not in a folder whose files are not listed", () => {
    for (const name of [
      ".git/a.md",
      ".nitpick/a.toml",
      "x/node_modules/a.npk",
      "build/a.npk",
      "target/a.npk",
    ])
      expect(whyNotNamed(name, files, dirs), name).toMatch(/are not listed/);
    // Here `build` is a folder of the project.
    expect(whyNotNamed("build/a.npk", ["build/b.npk"])).toBeNull();
    expect(whyNotNamed("build/a.npk", [], ["build"])).toBeNull();
  });
});

describe("the name of a folder", () => {
  const files = ["nitpick.toml", "src/main.npk"];
  const dirs = ["src", "src/math"];

  it("treats a folder containing only a scratch file as occupied", () => {
    const scratch = ["lib/a.npk"];
    const move = { ignorePath: "src" };
    expect(whyNotFolder("lib", scratch, dirs, move)).toMatch(/exists already/);
    expect(whyNotNamed("lib", scratch, dirs)).toMatch(/exists already/);
    expect(whyNotNamed("lib", scratch, [], { ignorePath: "lib/a.npk" })).toBeNull();
    expect(whyNotFolder("library", scratch, dirs, move)).toBeNull();
  });

  it("allows valid folder paths and rejects invalid, colliding, or self-nested ones", () => {
    expect(whyNotFolder("lib", files, dirs)).toBeNull();
    expect(whyNotFolder("src/core/util", files, dirs)).toBeNull();
    expect(whyNotFolder("src", files, dirs)).toBe("src exists already.");
    expect(whyNotFolder("nitpick.toml", files, dirs)).toBe("nitpick.toml exists already.");
    expect(whyNotFolder("nitpick.toml/sub", files, dirs)).toBe(
      "nitpick.toml is a file, not a folder.",
    );
    expect(whyNotFolder("src/sub", files, dirs, { ignorePath: "src" })).toBe(
      "Cannot move src inside itself.",
    );
    expect(whyNotFolder(".git", files, dirs)).toMatch(/are not listed/);
    expect(whyNotFolder("target", files, dirs)).toMatch(/are not listed/);
    expect(whyNotFolder("target/sub", files, ["target"])).toBeNull();
  });
});
