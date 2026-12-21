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
import "monaco-editor/editor/contrib/format/browser/formatActions.js";
import "monaco-editor/editor/contrib/codeAction/browser/codeActionContributions.js";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";
import { fetchHover, formatCode, type AnalyzePayload } from "./apiClient.js";
import { ALL_170_KEYWORDS, NITPICK_MONARCH } from "./nitpickMonarch.js";

type Quickfix = AnalyzePayload["quickfixes"][number];

let publishedFixes: { model: monaco.editor.ITextModel; fixes: readonly Quickfix[] } | null = null;

/** The quickfixes Ctrl+. offers for a model, from its latest analysis. */
export function publishQuickfixes(
  model: monaco.editor.ITextModel | null,
  fixes: readonly Quickfix[] = [],
): void {
  publishedFixes = model ? { model, fixes } : null;
}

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
    // `<` and `>` are not listed: they are comparisons, and halves of
    // `->`, `<-`, `=>` and `<=>`, far more often than they enclose a type
    // argument, and a bracket matcher cannot tell which.
    brackets: [
      ["{", "}"],
      ["[", "]"],
      ["(", ")"],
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

  // Resting the pointer on an operator shows its row of the Operator
  // Reference, on an integer literal its value in every base, and on a
  // keyword the start of its reference section. The daemon decides from the
  // token, so a `?!` inside a comment or a string shows nothing.
  monaco.languages.registerHoverProvider("nitpick", {
    async provideHover(model, position) {
      const card = await fetchHover(model.getValue(), position.lineNumber, position.column);
      if (!card) return null;
      const { startLine, startCol, endLine, endCol } = card.range;
      return {
        range: new monaco.Range(startLine, startCol, endLine, endCol),
        contents: [{ value: card.markdown }],
      };
    },
  });

  // Format Document (Shift+Alt+F) runs the same npkfmt as the toolbar.
  monaco.languages.registerDocumentFormattingEditProvider("nitpick", {
    async provideDocumentFormattingEdits(model) {
      const result = await formatCode(model.getValue());
      if ("error" in result || !result.changed) return [];
      return [{ range: model.getFullModelRange(), text: result.formattedText }];
    },
  });

  // Quick fixes (Ctrl+.) from the latest analysis of this exact model.
  monaco.languages.registerCodeActionProvider(
    "nitpick",
    {
      provideCodeActions(model, range) {
        if (!publishedFixes || publishedFixes.model !== model) {
          return { actions: [], dispose() {} };
        }
        const actions = publishedFixes.fixes
          .filter((fix) =>
            fix.edits.some((e) =>
              monaco.Range.areIntersectingOrTouching(
                range,
                new monaco.Range(
                  e.range.startLine,
                  e.range.startCol,
                  e.range.endLine,
                  e.range.endCol,
                ),
              ),
            ),
          )
          .map((fix) => ({
            title: fix.title,
            kind: "quickfix",
            isPreferred: false,
            edit: {
              edits: fix.edits.map((e) => ({
                resource: model.uri,
                versionId: model.getVersionId(),
                textEdit: {
                  range: new monaco.Range(
                    e.range.startLine,
                    e.range.startCol,
                    e.range.endLine,
                    e.range.endCol,
                  ),
                  text: e.newText,
                },
              })),
            },
          }));
        return { actions, dispose() {} };
      },
    },
    { providedCodeActionKinds: ["quickfix"] },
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
