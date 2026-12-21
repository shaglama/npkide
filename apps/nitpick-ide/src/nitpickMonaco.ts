/// <reference types="vite/client" />
import * as monaco from "monaco-editor/editor/editor.api.js";
import "monaco-editor/editor/browser/coreCommands.js";
import "monaco-editor/editor/contrib/find/browser/findController.js";
import "monaco-editor/editor/contrib/hover/browser/hoverContribution.js";
import "monaco-editor/editor/contrib/gotoError/browser/gotoError.js";
import "monaco-editor/editor/contrib/wordOperations/browser/wordOperations.js";
import "monaco-editor/editor/contrib/linesOperations/browser/linesOperations.js";
import "monaco-editor/editor/contrib/bracketMatching/browser/bracketMatching.js";
import "monaco-editor/editor/contrib/folding/browser/folding.js";
import "monaco-editor/editor/contrib/suggest/browser/suggestController.js";
import "monaco-editor/editor/contrib/contextmenu/browser/contextmenu.js";
import "monaco-editor/editor/contrib/clipboard/browser/clipboard.js";
import "monaco-editor/editor/contrib/tokenization/browser/tokenization.js";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";
import { ALL_170_KEYWORDS, NITPICK_MONARCH } from "./nitpickMonarch.js";

let registered = false;

export function ensureNitpickMonacoRegistered(): void {
  if (registered) return;
  registered = true;

  globalThis.MonacoEnvironment = { getWorker: () => new EditorWorker() };

  monaco.languages.register({ id: "nitpick", extensions: [".npk"] });
  monaco.languages.registerCompletionItemProvider("nitpick", {
    provideCompletionItems(model, position) {
      const word = model.getWordUntilPosition(position);
      const range = new monaco.Range(
        position.lineNumber,
        word.startColumn,
        position.lineNumber,
        word.endColumn,
      );
      return {
        suggestions: ALL_170_KEYWORDS.map((label) => ({
          label,
          insertText: label,
          kind: monaco.languages.CompletionItemKind.Keyword,
          range,
        })),
      };
    },
  });
  monaco.languages.setLanguageConfiguration("nitpick", {
    comments: { lineComment: "//", blockComment: ["/*", "*/"] },
    brackets: [
      ["{", "}"],
      ["[", "]"],
      ["(", ")"],
      ["<", ">"],
    ],
    autoClosingPairs: [
      { open: "{", close: "}" },
      { open: "[", close: "]" },
      { open: "(", close: ")" },
      { open: '"', close: '"' },
      { open: "`", close: "`" },
    ],
  });

  monaco.languages.setMonarchTokensProvider(
    "nitpick",
    NITPICK_MONARCH as monaco.languages.IMonarchLanguage,
  );

  monaco.editor.defineTheme("anvil-dark", {
    base: "vs-dark",
    inherit: true,
    rules: [
      { token: "keyword", foreground: "7CC4FA", fontStyle: "bold" },
      { token: "keyword.unsafe", foreground: "F59E0B", fontStyle: "bold" },
      { token: "operator.borrow", foreground: "FBBF24", fontStyle: "bold" },
      { token: "operator.trap", foreground: "F87171", fontStyle: "bold" },
      { token: "operator.result", foreground: "2DD4BF", fontStyle: "bold" },
      { token: "number.ternary", foreground: "34D399" },
      { token: "number.nonary", foreground: "34D399" },
      { token: "invalid", foreground: "FFFFFF", background: "DC2626" },
    ],
    colors: {
      "editor.background": "#10141B",
      "editor.foreground": "#E5EAF2",
      "editorLineNumber.foreground": "#4B5668",
      "editor.lineHighlightBackground": "#161C26",
    },
  });

  monaco.editor.defineTheme("anvil-light", {
    base: "vs",
    inherit: true,
    rules: [
      { token: "keyword", foreground: "0369A1", fontStyle: "bold" },
      { token: "keyword.unsafe", foreground: "B45309", fontStyle: "bold" },
      { token: "operator.borrow", foreground: "D97706", fontStyle: "bold" },
      { token: "operator.trap", foreground: "DC2626", fontStyle: "bold" },
      { token: "operator.result", foreground: "0F766E", fontStyle: "bold" },
      { token: "invalid", foreground: "FFFFFF", background: "DC2626" },
    ],
    colors: {
      "editor.background": "#F8FAFC",
      "editor.foreground": "#0F172A",
    },
  });

  monaco.editor.defineTheme("anvil-high-contrast", {
    base: "hc-black",
    inherit: true,
    rules: [
      { token: "keyword", foreground: "7DD3FC", fontStyle: "bold" },
      { token: "operator.trap", foreground: "FF5555", fontStyle: "bold" },
      { token: "operator.borrow", foreground: "FFD166", fontStyle: "bold" },
    ],
    colors: {
      "editor.background": "#000000",
      "editor.foreground": "#FFFFFF",
    },
  });
}

export { monaco };
