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
import {
  CONDITIONAL_TRAP_ERRORS,
  UNCONDITIONAL_FLOOR_ERRORS,
  type DocCard,
  type TextEditHunk,
} from "@nitpick/protocol";
import { formatCode, searchDocs, type AnalyzePayload } from "./apiClient.js";
import { ALL_170_KEYWORDS, NITPICK_MONARCH } from "./nitpickMonarch.js";

type Quickfix = AnalyzePayload["quickfixes"][number];

const SYSTEM_ERRORS: readonly string[] = [
  ...UNCONDITIONAL_FLOOR_ERRORS,
  ...CONDITIONAL_TRAP_ERRORS,
];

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

const hoverDocCache = new Map<string, DocCard | null>();

interface LocalDecl {
  name: string;
  kind: monaco.languages.SymbolKind;
  line: number;
  column: number;
  signature: string;
}

const ITEM_DECL_RE =
  /^\s*(?:pub\s+|async\s+|inline\s+|noinline\s+|pure\s+|fixed\s+|comptime\s+|thread\s+|sealed\s+|opaque\s+|nodrop\s+)*(func|struct|enum|error|trait|impl|unit|macro|mod)\s*:\s*([A-Za-z_]\w*)/;
const RULES_DECL_RE = /^\s*(?:pub\s+)?Rules\s*<[^>]+>\s*:\s*([A-Za-z_]\w*)/;
const LOCAL_DECL_RE =
  /^\s*(?:fixed\s+|wild\s+|wildx\s+|nodrop\s+|stack\s+|limit<[^>]+>\s+)*[A-Za-z_][\w<>\[\]?-]*\s*:\s*(?:_~)?([A-Za-z_]\w*)\s*(?:=|;)/;

function collectLocalDecls(model: monaco.editor.ITextModel): LocalDecl[] {
  const decls: LocalDecl[] = [];
  const count = model.getLineCount();
  for (let line = 1; line <= count; line++) {
    const raw = model.getLineContent(line);
    const m = ITEM_DECL_RE.exec(raw);
    if (m?.[1] && m[2]) {
      const col = raw.indexOf(m[2]) + 1;
      const kind =
        m[1] === "func"
          ? monaco.languages.SymbolKind.Function
          : m[1] === "struct"
            ? monaco.languages.SymbolKind.Struct
            : m[1] === "enum"
              ? monaco.languages.SymbolKind.Enum
              : m[1] === "trait"
                ? monaco.languages.SymbolKind.Interface
                : m[1] === "mod"
                  ? monaco.languages.SymbolKind.Module
                  : monaco.languages.SymbolKind.Constant;
      decls.push({ name: m[2], kind, line, column: col, signature: raw.trim() });
      continue;
    }
    const rm = RULES_DECL_RE.exec(raw);
    if (rm?.[1]) {
      const col = raw.indexOf(rm[1]) + 1;
      decls.push({
        name: rm[1],
        kind: monaco.languages.SymbolKind.Constant,
        line,
        column: col,
        signature: raw.trim(),
      });
      continue;
    }
    const lm = LOCAL_DECL_RE.exec(raw);
    if (lm?.[1]) {
      const col = raw.indexOf(lm[1]) + 1;
      decls.push({
        name: lm[1],
        kind: monaco.languages.SymbolKind.Variable,
        line,
        column: col,
        signature: raw.trim(),
      });
    }
  }
  return decls;
}

const SIGILS = [
  "$$m",
  "$$i",
  "??!",
  "=>!",
  "!!!",
  "?!",
  "?|",
  "??",
  "?.",
  "=>",
  "<-",
  "->",
  "_?",
  "_!",
  "_~",
  "_^",
];

function tokenAtPosition(
  model: monaco.editor.ITextModel,
  position: monaco.Position,
): { token: string; range: monaco.IRange } | null {
  const line = model.getLineContent(position.lineNumber);
  const idx = position.column - 1;
  // Check Nitpick sigils overlapping the cursor.
  for (const sig of SIGILS) {
    const startMin = Math.max(0, idx - sig.length + 1);
    for (let s = startMin; s <= Math.min(idx, line.length - sig.length); s++) {
      if (line.slice(s, s + sig.length) === sig) {
        return {
          token: sig,
          range: new monaco.Range(
            position.lineNumber,
            s + 1,
            position.lineNumber,
            s + sig.length + 1,
          ),
        };
      }
    }
  }
  // Check hyphenated code (NITPICK-*, D-179) or plain identifier.
  let s = idx;
  while (s > 0 && /[A-Za-z0-9_-]/.test(line[s - 1] ?? "")) s--;
  let e = idx;
  while (e < line.length && /[A-Za-z0-9_-]/.test(line[e] ?? "")) e++;
  const raw = line.slice(s, e);
  if (/^(?:NITPICK-[A-Z0-9-]+|D-\d+)$/.test(raw)) {
    return {
      token: raw,
      range: new monaco.Range(position.lineNumber, s + 1, position.lineNumber, e + 1),
    };
  }
  const word = model.getWordAtPosition(position);
  if (!word) return null;
  return {
    token: word.word,
    range: new monaco.Range(
      position.lineNumber,
      word.startColumn,
      position.lineNumber,
      word.endColumn,
    ),
  };
}

let registered = false;

export function ensureNitpickMonacoRegistered(): void {
  if (registered) return;
  registered = true;

  globalThis.MonacoEnvironment = { getWorker: () => new EditorWorker() };

  monaco.languages.register({ id: "nitpick", extensions: [".npk"] });
  monaco.languages.registerCompletionItemProvider("nitpick", {
    triggerCharacters: [":", ".", "$", "_"],
    provideCompletionItems(model, position) {
      const word = model.getWordUntilPosition(position);
      const range = new monaco.Range(
        position.lineNumber,
        word.startColumn,
        position.lineNumber,
        word.endColumn,
      );
      const seen = new Set<string>();
      const suggestions: monaco.languages.CompletionItem[] = [];
      for (const label of ALL_170_KEYWORDS) {
        seen.add(label);
        suggestions.push({
          label,
          insertText: label,
          kind: monaco.languages.CompletionItemKind.Keyword,
          range,
        });
      }
      for (const err of SYSTEM_ERRORS) {
        if (seen.has(err)) continue;
        seen.add(err);
        suggestions.push({
          label: err,
          insertText: err,
          detail: "System failsafe error",
          kind: monaco.languages.CompletionItemKind.EnumMember,
          range,
        });
      }
      for (const decl of collectLocalDecls(model)) {
        if (seen.has(decl.name)) continue;
        seen.add(decl.name);
        suggestions.push({
          label: decl.name,
          insertText: decl.name,
          detail: decl.signature,
          kind:
            decl.kind === monaco.languages.SymbolKind.Function
              ? monaco.languages.CompletionItemKind.Function
              : decl.kind === monaco.languages.SymbolKind.Struct
                ? monaco.languages.CompletionItemKind.Struct
                : monaco.languages.CompletionItemKind.Variable,
          range,
        });
      }
      return { suggestions };
    },
  });

  monaco.languages.registerDefinitionProvider("nitpick", {
    provideDefinition(model, position) {
      const word = model.getWordAtPosition(position);
      if (!word) return null;
      const hits = collectLocalDecls(model).filter((d) => d.name === word.word);
      if (!hits.length) return null;
      return hits.map((d) => ({
        uri: model.uri,
        range: new monaco.Range(d.line, d.column, d.line, d.column + d.name.length),
      }));
    },
  });

  monaco.languages.registerDocumentSymbolProvider("nitpick", {
    provideDocumentSymbols(model) {
      return collectLocalDecls(model)
        .filter((d) => d.kind !== monaco.languages.SymbolKind.Variable)
        .map((d) => {
          const lineLen = model.getLineMaxColumn(d.line);
          const range = new monaco.Range(d.line, 1, d.line, lineLen);
          const selectionRange = new monaco.Range(d.line, d.column, d.line, d.column + d.name.length);
          return {
            name: d.name,
            detail: d.signature,
            kind: d.kind,
            tags: [],
            range,
            selectionRange,
          };
        });
    },
  });

  monaco.languages.registerHoverProvider("nitpick", {
    async provideHover(model, position) {
      const found = tokenAtPosition(model, position);
      if (!found) return null;
      const local = collectLocalDecls(model).find((d) => d.name === found.token);
      if (local) {
        return {
          range: found.range,
          contents: [{ value: `\`\`\`nitpick\n${local.signature}\n\`\`\`` }],
        };
      }
      if (!hoverDocCache.has(found.token)) {
        const res = await searchDocs(found.token);
        const top = res?.hits?.[0] ?? null;
        if (hoverDocCache.size > 120) hoverDocCache.clear();
        hoverDocCache.set(found.token, top);
      }
      const card = hoverDocCache.get(found.token);
      if (!card) return null;
      return {
        range: found.range,
        contents: [
          { value: `**${card.title}**` },
          { value: card.markdownExcerpt },
        ],
      };
    },
  });

  monaco.languages.setLanguageConfiguration("nitpick", {
    comments: { lineComment: "//", blockComment: ["/*", "*/"] },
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
        const actions: monaco.languages.CodeAction[] = publishedFixes.fixes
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
        if (publishedFixes.armEdits.length > 0) {
          actions.push({
            title: "Add missing failsafe arm(s)",
            kind: "quickfix",
            isPreferred: false,
            edit: {
              edits: publishedFixes.armEdits.map((e) => ({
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
          });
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
    ],
    colors: {
      "editor.background": "#000000",
      "editor.foreground": "#FFFFFF",
    },
  });
}

export { monaco };
