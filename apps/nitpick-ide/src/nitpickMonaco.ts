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

const ALL_170_KEYWORDS = [
  "as",
  "fd",
  "if",
  "in",
  "is",
  "on",
  "ERR",
  "NIL",
  "any",
  "cfg",
  "dyn",
  "end",
  "for",
  "gid",
  "mod",
  "nit",
  "old",
  "pid",
  "pub",
  "raw",
  "tid",
  "uid",
  "use",
  "NULL",
  "Self",
  "bool",
  "drop",
  "else",
  "enum",
  "exit",
  "fail",
  "fall",
  "func",
  "give",
  "impl",
  "int8",
  "loop",
  "move",
  "nyte",
  "pass",
  "pick",
  "prot",
  "pure",
  "simd",
  "tbb8",
  "then",
  "till",
  "trit",
  "true",
  "unit",
  "when",
  "wild",
  "with",
  "Guard",
  "Mutex",
  "Rules",
  "arena",
  "array",
  "assoc",
  "async",
  "await",
  "break",
  "char8",
  "defer",
  "error",
  "fails",
  "false",
  "fixed",
  "flt32",
  "flt64",
  "fmode",
  "frac8",
  "gives",
  "int16",
  "int32",
  "int64",
  "joins",
  "limit",
  "macro",
  "never",
  "prove",
  "range",
  "relay",
  "stack",
  "tbb16",
  "tbb32",
  "tbb64",
  "tfp32",
  "tfp64",
  "trait",
  "tryte",
  "uint8",
  "where",
  "while",
  "wildx",
  "Future",
  "Handle",
  "RGuard",
  "Result",
  "RwLock",
  "atomic",
  "buffer",
  "char16",
  "char32",
  "derive",
  "dim256",
  "extern",
  "flt128",
  "flt256",
  "flt512",
  "frac16",
  "frac32",
  "frac64",
  "hidden",
  "inline",
  "int128",
  "int256",
  "int512",
  "is_err",
  "mflags",
  "nodrop",
  "oflags",
  "opaque",
  "result",
  "return",
  "sealed",
  "string",
  "struct",
  "tbb128",
  "tbb256",
  "tfp128",
  "tfp256",
  "thread",
  "uint16",
  "uint32",
  "uint64",
  "Barrier",
  "Channel",
  "CondVar",
  "OwnedFd",
  "acq_rel",
  "acquire",
  "complex",
  "cstring",
  "discard",
  "ensures",
  "int1024",
  "int2048",
  "int4096",
  "relaxed",
  "release",
  "seq_cst",
  "uint128",
  "uint256",
  "uint512",
  "Optional",
  "acquires",
  "comptime",
  "continue",
  "defaults",
  "noinline",
  "requires",
  "uint1024",
  "uint2048",
  "uint4096",
  "decreases",
  "invariant",
  "unbounded",
  "shared_arena",
  "assert_static",
];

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

  monaco.languages.setMonarchTokensProvider("nitpick", {
    keywords: ALL_170_KEYWORDS,
    tokenizer: {
      root: [
        [/\/\/.*$/, "comment"],
        [/\/\*/, "comment", "@blockComment"],
        [/\b0[xXbBoO][0-9A-Fa-f_]+\b/, "invalid"],
        [/\b[0-9][0-9A-Fa-f_]*hex(?:u8|u16|u32|u64|u128|i8|i16|i32|i64|i128)?\b/, "number.hex"],
        [/\b[01][01_]*bin(?:u8|u16|u32|u64|i8|i16|i32|i64)?\b/, "number.binary"],
        [/\b[0-7][0-7_]*oct(?:u8|u16|u32|u64|i8|i16|i32|i64)?\b/, "number.octal"],
        [/\b[01T][01T_]*(?:tri|ter|t)\b/, "number.ternary"],
        [/\b[0-4A-D][0-4A-D_]*(?:non|n)\b/, "number.nonary"],
        [
          /\b[0-9][0-9_]*(?:\.[0-9_]+)?(?:[iu](?:8|16|32|64|128|256|512|1024|2048|4096)|f(?:32|64|128|256|512))?\b/,
          "number",
        ],
        [/_\?|_!|_~|_\^/, "operator.result"],
        [/\$\$m|\$\$i/, "operator.borrow"],
        [/!!!|\?!/, "operator.trap"],
        [/=>!|=>|\?\||<-|->/, "operator"],
        [/`/, "string.template", "@templateString"],
        [/"([^"\\]|\\.)*"/, "string"],
        [
          /[A-Za-z_][A-Za-z0-9_]*/,
          {
            cases: {
              "wild|wildx": "keyword.unsafe",
              "@keywords": "keyword",
              "@default": "identifier",
            },
          },
        ],
      ],
      blockComment: [
        [/[^/*]+/, "comment"],
        [/\*\//, "comment", "@pop"],
        [/[/*]/, "comment"],
      ],
      templateString: [
        [/&\{/, { token: "delimiter.bracket", next: "@root" }],
        [/`/, "string.template", "@pop"],
        [/[^&`]+/, "string.template"],
      ],
    },
  });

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
