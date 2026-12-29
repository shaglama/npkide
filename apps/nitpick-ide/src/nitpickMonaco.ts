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
import "monaco-editor/editor/contrib/comment/browser/comment.js";
import "monaco-editor/editor/contrib/cursorUndo/browser/cursorUndo.js";
import "monaco-editor/editor/contrib/gotoSymbol/browser/goToCommands.js";
import "monaco-editor/editor/contrib/gotoSymbol/browser/link/goToDefinitionAtPosition.js";
import "monaco-editor/editor/contrib/multicursor/browser/multicursor.js";
import "monaco-editor/editor/contrib/parameterHints/browser/parameterHints.js";
import "monaco-editor/editor/contrib/rename/browser/rename.js";
import "monaco-editor/editor/contrib/semanticTokens/browser/documentSemanticTokens.js";
import "monaco-editor/editor/contrib/smartSelect/browser/smartSelect.js";
import "monaco-editor/editor/contrib/toggleTabFocusMode/browser/toggleTabFocusMode.js";
import "monaco-editor/editor/contrib/wordHighlighter/browser/wordHighlighter.js";
import "monaco-editor/editor/standalone/browser/quickAccess/standaloneCommandsQuickAccess.js";
import "monaco-editor/editor/standalone/browser/quickAccess/standaloneGotoLineQuickAccess.js";
import "monaco-editor/editor/standalone/browser/quickAccess/standaloneGotoSymbolQuickAccess.js";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";
import type { TextEditHunk } from "@nitpick/protocol";
import { fetchHover, formatLines, type AnalyzePayload } from "./apiClient.js";
import { format } from "./formatting.js";
import {
  documentOf,
  rangeOf,
  readOn,
  registerNameFeatures,
  tell,
  textEdit,
  textsOf,
} from "./nameFeatures.js";
import type { NameKind } from "./names.js";
import { NITPICK_MONARCH } from "./nitpickMonarch.js";

type Quickfix = AnalyzePayload["quickfixes"][number];

let publishedFixes: {
  model: monaco.editor.ITextModel;
  fixes: readonly Quickfix[];
  armEdits: readonly TextEditHunk[];
} | null = null;

/** The quickfixes Ctrl+. offers for a model, from its latest analysis. */
export function publishQuickfixes(
  model: monaco.editor.ITextModel | null,
  fixes: readonly Quickfix[] = [],
  armEdits: readonly TextEditHunk[] = [],
): void {
  publishedFixes = model ? { model, fixes, armEdits } : null;
}

/** The colours of names, by what they name; everything else keeps the text's
 *  own colour. A theme rule goes by the kind, as `names.ts` lists them. */
function nameRules(colour: {
  callable: string;
  type: string;
  variant: string;
  field: string;
  constant: string;
}): monaco.editor.ITokenThemeRule[] {
  const kinds: [string, readonly NameKind[]][] = [
    [colour.callable, ["function", "method", "macro"]],
    [colour.type, ["struct", "enum", "trait", "impl", "type", "typeParameter", "rules", "unit"]],
    [colour.variant, ["variant", "error"]],
    [colour.field, ["field"]],
    [colour.constant, ["constant"]],
  ];
  return [
    ...kinds.flatMap(([foreground, names]) => names.map((token) => ({ token, foreground }))),
    { token: "parameter", fontStyle: "italic" },
  ];
}

/** The command behind a hover's link to a section of the reference. */
const READ_ON = "nitpick.readOn";

let registered = false;

export function ensureNitpickMonacoRegistered(): void {
  if (registered) return;
  registered = true;

  globalThis.MonacoEnvironment = { getWorker: () => new EditorWorker() };

  monaco.languages.register({ id: "nitpick", extensions: [".npk"] });
  registerNameFeatures();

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
  // Reference, on an integer literal its value in every base, on a name how
  // it is declared, and on a keyword what it does. The daemon decides from
  // the token, so a `?!` inside a comment or a string shows nothing.
  monaco.editor.registerCommand(READ_ON, (_accessor, sectionId: number) => {
    // The hover would stay open over the text while the section is read.
    for (const editor of monaco.editor.getEditors())
      editor.trigger(READ_ON, "editor.action.hideHover", null);
    readOn(sectionId);
  });
  monaco.languages.registerHoverProvider("nitpick", {
    async provideHover(model, position) {
      const texts = textsOf(model);
      const card = texts && (await fetchHover(texts, position.lineNumber, position.column));
      if (!card) return null;
      const contents: monaco.IMarkdownString[] = [{ value: card.markdown }];
      if (typeof card.sectionId === "number")
        contents.push({
          value: `[Read on in the Docs pane](command:${READ_ON}?${card.sectionId})`,
          // Only this link can run something: a card can quote a comment.
          isTrusted: { enabledCommands: [READ_ON] },
        });
      return { range: rangeOf(card.range), contents };
    },
  });

  // Format Document (Shift+Alt+F) does what the button in the toolbar does.
  monaco.languages.registerDocumentFormattingEditProvider("nitpick", {
    async provideDocumentFormattingEdits(model) {
      const doc = documentOf(model);
      if (doc) tell(await format(doc));
      return [];
    },
  });
  // Format Selection (Ctrl/Cmd+K Ctrl/Cmd+F) leaves every other line alone.
  monaco.languages.registerDocumentRangeFormattingEditProvider("nitpick", {
    async provideDocumentRangeFormattingEdits(model, range, _options, token) {
      const result = await formatLines(model.getValue(), {
        startLine: range.startLineNumber,
        startCol: range.startColumn,
        endLine: range.endLineNumber,
        endCol: range.endColumn,
      });
      // Someone typed on in the meantime: the editor drops the answer.
      if (token.isCancellationRequested) return [];
      if ("error" in result) {
        tell(`Format refused · ${result.error}`);
        return [];
      }
      if (result.edits.length > 0) {
        model.pushStackElement();
        model.pushEditOperations([], result.edits.map(textEdit), () => null);
        model.pushStackElement();
        tell("Formatted the selection");
      } else {
        tell("Already formatted");
      }
      return [];
    },
  });
  // On Linux, Monaco has only the key that opens a browser's developer tools.
  monaco.editor.addKeybindingRule({
    keybinding: monaco.KeyMod.Shift | monaco.KeyMod.Alt | monaco.KeyCode.KeyF,
    command: "editor.action.formatDocument",
    when: "editorTextFocus",
  });

  // Quick fixes (Ctrl+.) from the latest analysis of this exact model.
  monaco.languages.registerCodeActionProvider(
    "nitpick",
    {
      provideCodeActions(model, range) {
        if (!publishedFixes || publishedFixes.model !== model) {
          return { actions: [], dispose() {} };
        }
        const action = (
          title: string,
          edits: readonly TextEditHunk[],
        ): monaco.languages.CodeAction => ({
          title,
          kind: "quickfix",
          isPreferred: false,
          edit: {
            edits: edits.map((e) => ({
              resource: model.uri,
              versionId: model.getVersionId(),
              textEdit: textEdit(e),
            })),
          },
        });
        const actions: monaco.languages.CodeAction[] = publishedFixes.fixes
          .filter((fix) => {
            // A fix may change something in front of an expression and
            // something behind it, and is about all of it.
            const about = fix.edits
              .map((e) => rangeOf(e.range))
              .reduce((whole, part) => monaco.Range.plusRange(whole, part));
            return monaco.Range.areIntersectingOrTouching(range, about);
          })
          .map((fix) => action(fix.title, fix.edits));
        if (publishedFixes.armEdits.length > 0) {
          actions.push(action("Add missing failsafe arm(s)", publishedFixes.armEdits));
        }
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
      ...nameRules({
        callable: "C4B5FD",
        type: "F9A8D4",
        variant: "FDBA74",
        field: "BAE6FD",
        constant: "FDE68A",
      }),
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
      { token: "operator.borrow", foreground: "B45309", fontStyle: "bold" },
      { token: "operator.trap", foreground: "DC2626", fontStyle: "bold" },
      { token: "operator.result", foreground: "0F766E", fontStyle: "bold" },
      { token: "number.ternary", foreground: "047857" },
      { token: "number.nonary", foreground: "047857" },
      { token: "invalid", foreground: "FFFFFF", background: "DC2626" },
      ...nameRules({
        callable: "6D28D9",
        type: "BE185D",
        variant: "9A3412",
        field: "075985",
        constant: "854D0E",
      }),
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
      { token: "keyword.unsafe", foreground: "FDE047", fontStyle: "bold" },
      { token: "operator.borrow", foreground: "FFD166", fontStyle: "bold" },
      { token: "operator.trap", foreground: "FF5555", fontStyle: "bold" },
      { token: "operator.result", foreground: "5EEAD4", fontStyle: "bold" },
      { token: "number.ternary", foreground: "4ADE80" },
      { token: "number.nonary", foreground: "4ADE80" },
      { token: "invalid", foreground: "FFFFFF", background: "DC2626" },
      ...nameRules({
        callable: "DDD6FE",
        type: "FBCFE8",
        variant: "FED7AA",
        field: "BAE6FD",
        constant: "FEF08A",
      }),
    ],
    colors: {
      "editor.background": "#000000",
      "editor.foreground": "#FFFFFF",
    },
  });
}

export { monaco };
