import type { ITheme } from "@xterm/xterm";

export type AnvilTheme = "anvil-dark" | "anvil-light" | "anvil-high-contrast";

export function terminalTheme(theme: AnvilTheme): ITheme {
  if (theme === "anvil-light") {
    return {
      background: "#ffffff",
      foreground: "#0f172a",
      cursor: "#0369a1",
      cursorAccent: "#ffffff",
      selectionBackground: "rgba(3, 105, 161, 0.22)",
      black: "#0f172a",
      red: "#b91c1c",
      green: "#047857",
      yellow: "#b45309",
      blue: "#0369a1",
      magenta: "#7e22ce",
      cyan: "#0e7490",
      white: "#64748b",
      brightBlack: "#475569",
      brightRed: "#dc2626",
      brightGreen: "#059669",
      brightYellow: "#d97706",
      brightBlue: "#0284c7",
      brightMagenta: "#9333ea",
      brightCyan: "#0891b2",
      brightWhite: "#0f172a",
    };
  }
  if (theme === "anvil-high-contrast") {
    return {
      background: "#000000",
      foreground: "#ffffff",
      cursor: "#7dd3fc",
      cursorAccent: "#000000",
      selectionBackground: "rgba(125, 211, 252, 0.35)",
      black: "#000000",
      red: "#ff6b6b",
      green: "#4ade80",
      yellow: "#fde047",
      blue: "#7dd3fc",
      magenta: "#e879f9",
      cyan: "#22d3ee",
      white: "#ffffff",
      brightBlack: "#9ca3af",
      brightRed: "#ff8787",
      brightGreen: "#86efac",
      brightYellow: "#fef08a",
      brightBlue: "#bae6fd",
      brightMagenta: "#f0abfc",
      brightCyan: "#67e8f9",
      brightWhite: "#ffffff",
    };
  }
  return {
    background: "#0e141d",
    foreground: "#e5eaf2",
    cursor: "#38bdf8",
    cursorAccent: "#061018",
    selectionBackground: "rgba(56, 189, 248, 0.28)",
    black: "#131922",
    red: "#f87171",
    green: "#34d399",
    yellow: "#f59e0b",
    blue: "#38bdf8",
    magenta: "#c084fc",
    cyan: "#22d3ee",
    white: "#cbd5e1",
    brightBlack: "#64748b",
    brightRed: "#fca5a5",
    brightGreen: "#6ee7b7",
    brightYellow: "#fcd34d",
    brightBlue: "#7dd3fc",
    brightMagenta: "#d8b4fe",
    brightCyan: "#67e8f9",
    brightWhite: "#f8fafc",
  };
}

export function shellBasename(shellPath: string): string {
  const parts = shellPath.split(/[\\/]/).filter(Boolean);
  return parts.at(-1) ?? "shell";
}

export function encodeTerminalInput(data: string): string {
  return JSON.stringify({ type: "input", data });
}

export function encodeTerminalResize(cols: number, rows: number): string {
  return JSON.stringify({ type: "resize", cols, rows });
}

export type TerminalControlEvent =
  | { readonly type: "exit"; readonly code: number | null }
  /** The next bytes are all that was printed so far, from the beginning. */
  | { readonly type: "replay" }
  | { readonly type: "pong" };

export function parseTerminalControl(raw: string): TerminalControlEvent | null {
  try {
    const parsed = JSON.parse(raw) as { type?: unknown; code?: unknown };
    if (parsed.type === "exit") {
      return {
        type: "exit",
        code: typeof parsed.code === "number" ? parsed.code : null,
      };
    }
    if (parsed.type === "replay") return { type: "replay" };
    if (parsed.type === "pong") return { type: "pong" };
  } catch {
    return null;
  }
  return null;
}
