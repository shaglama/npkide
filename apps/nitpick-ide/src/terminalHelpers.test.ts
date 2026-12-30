import { describe, expect, it } from "vitest";
import {
  encodeTerminalInput,
  encodeTerminalResize,
  parseTerminalControl,
  shellBasename,
  terminalTheme,
} from "./terminalHelpers.js";

describe("terminal helpers", () => {
  it("maps each Anvil theme to a distinct xterm palette", () => {
    const dark = terminalTheme("anvil-dark");
    const light = terminalTheme("anvil-light");
    const hc = terminalTheme("anvil-high-contrast");
    expect(dark.background).not.toBe(light.background);
    expect(hc.background).toBe("#000000");
    expect(light.background).toBe("#ffffff");
  });

  it("extracts shell basenames and encodes/parses control frames", () => {
    expect(shellBasename("/bin/bash")).toBe("bash");
    expect(shellBasename("/usr/bin/zsh")).toBe("zsh");
    expect(shellBasename("")).toBe("shell");
    expect(JSON.parse(encodeTerminalInput("ls\n"))).toEqual({ type: "input", data: "ls\n" });
    expect(JSON.parse(encodeTerminalResize(120, 32))).toEqual({
      type: "resize",
      cols: 120,
      rows: 32,
    });
    expect(parseTerminalControl('{"type":"exit","code":0}')).toEqual({ type: "exit", code: 0 });
    expect(parseTerminalControl('{"type":"exit","code":null}')).toEqual({
      type: "exit",
      code: null,
    });
    expect(parseTerminalControl('{"type":"pong"}')).toEqual({ type: "pong" });
    expect(parseTerminalControl('{"type":"replay"}')).toEqual({ type: "replay" });
    expect(parseTerminalControl("not json")).toBeNull();
  });
});
