import {
  MOCK_BORROW_RANGES,
  MOCK_DOC_CARD,
  MOCK_DOC_SECTION,
  MOCK_DUAL_OPT_DIFF,
  MOCK_FAILSAFE_PATHS,
  MOCK_IDE_CONFIG,
  MOCK_LIMIT_INFERENCE,
  MOCK_PACKAGE_GRAPH,
  MOCK_PROOF_STATUS,
} from "@nitpick/ui-mocks";
import type { ProofObligationRow, VerifyTrigger } from "@nitpick/protocol";
import { messageTime } from "./InvertedChatDock.js";
import { programArgs } from "./args.js";
import { literalRows, trapError, trapPlace } from "./DebugTrapPane.js";
import { firstDifferentLine } from "./DiffOptLocksPane.js";
import { evalClause, parseSimpleLiteral, SubsumptionResult, type SubsumptionOutcome } from "./LimitStudioPane.js";
import { literalIn, parseNitpickInt, parseSignedNitpickInt } from "./literals.js";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import {
  BorrowSwimlanePane,
  DebugTrapPane,
  DiffOptLocksPane,
  FailsafePane,
  FileExplorerPane,
  FindPane,
  InvertedChatDock,
  LimitStudioPane,
  OfflineDocsPane,
  SettingsPane,
  Z3CockpitPane,
} from "./index.js";

describe("@nitpick/ui-views SSR smoke suite", () => {
  it("renders all 10 Nitpick IDE panels cleanly", () => {
    expect(renderToStaticMarkup(<FailsafePane data={MOCK_FAILSAFE_PATHS} />)).toContain(
      "REACH-002",
    );
    const explorerHtml = renderToStaticMarkup(
      <FileExplorerPane
        workspaceName="demo"
        files={["src/main.npk", "README.md"]}
        dirs={["src", "empty"]}
        drafts={["src/main.npk"]}
        activePath="src/main.npk"
        diagnostics={{ "src/main.npk": { errors: 1, warnings: 0 } }}
        onOpen={() => undefined}
        onNewFile={() => undefined}
        onNewFolder={() => undefined}
        onRename={() => undefined}
        onDelete={() => undefined}
        onMove={() => undefined}
      />,
    );
    expect(explorerHtml).toContain("src");
    expect(explorerHtml).toContain("README.md");
    expect(explorerHtml).toContain("empty");
    expect(explorerHtml).toContain("npk-tree-dirty");
    expect(explorerHtml).toContain("npk-text-err");
    expect(renderToStaticMarkup(<BorrowSwimlanePane data={MOCK_BORROW_RANGES} />)).toContain("$$m");
    expect(renderToStaticMarkup(<LimitStudioPane data={MOCK_LIMIT_INFERENCE} />)).toContain(
      "VACANT-ZERO",
    );
    expect(renderToStaticMarkup(<Z3CockpitPane data={MOCK_PROOF_STATUS} />)).toContain(
      "% discharged",
    );
    expect(
      renderToStaticMarkup(
        <DiffOptLocksPane diffOpt={MOCK_DUAL_OPT_DIFF} packageGraph={MOCK_PACKAGE_GRAPH} />,
      ),
    ).toContain("MATCH");
    expect(renderToStaticMarkup(<DebugTrapPane lldbDapAvailable />)).toContain("npk_failsafe");
    expect(
      renderToStaticMarkup(<OfflineDocsPane hits={[MOCK_DOC_CARD]} examples={[]} />),
    ).toContain("D-179");
    expect(renderToStaticMarkup(<SettingsPane config={MOCK_IDE_CONFIG} />)).toContain(
      "nitpick-mcp-stdio",
    );
    expect(
      renderToStaticMarkup(
        <InvertedChatDock
          messages={[
            {
              seq: 1,
              msgId: "m1",
              role: "assistant",
              agentBadge: "Neon · agy",
              markdown: "Ready",
            },
          ]}
          proposals={[]}
          ollamaModels={["qwen3-coder:30b"]}
        />,
      ),
    ).toContain("Neon · agy");
  });
});

describe("Settings", () => {
  it("say when a program is checked and verified", () => {
    const show = (pause: number, trigger: VerifyTrigger, change = true) =>
      renderToStaticMarkup(
        <SettingsPane
          config={{
            ...MOCK_IDE_CONFIG,
            toolchain: { ...MOCK_IDE_CONFIG.toolchain, shadow_debounce_ms: pause },
            verify: { ...MOCK_IDE_CONFIG.verify, trigger },
          }}
          {...(change ? { onPatchConfig: async () => undefined } : {})}
        />,
      );
    expect(show(250, "on_type")).toMatch(/aria-label="Pause before a check in ms"[^>]*value="250"/);
    expect(show(250, "on_type")).toContain('<option value="on_type" selected="">with every check');
    expect(show(250, "manual", false)).toContain("250 ms after the last key");
    expect(show(250, "manual", false)).toContain("only when asked");
    expect(show(0, "on_save", false)).toContain("never");
  });
});

describe("Chat message times", () => {
  it("reads ISO and legacy epoch stamps and ignores anything else", () => {
    expect(messageTime(undefined)).toBe("");
    expect(messageTime("not a time")).toBe("");
    expect(messageTime("2020-06-01T12:30:00Z")).toMatch(/\d/);
    expect(messageTime("epoch:1590000000")).toBe(messageTime("2020-05-20T18:40:00Z"));
    expect(messageTime(new Date().toISOString())).toMatch(/^\d{1,2}[:.]\d{2}/);
  });
});

describe("Optimization comparison", () => {
  it("shows stderr and names what differs between the two builds", () => {
    const quiet = renderToStaticMarkup(<DiffOptLocksPane diffOpt={MOCK_DUAL_OPT_DIFF} />);
    expect(quiet).not.toContain("differ in");
    const noisy = renderToStaticMarkup(
      <DiffOptLocksPane
        diffOpt={{
          ...MOCK_DUAL_OPT_DIFF,
          identicalBehavior: false,
          differsIn: ["exitCode", "stderr"],
          legO2: { ...MOCK_DUAL_OPT_DIFF.legO2, stderr: "trap: IntOverflow", exitCode: 93 },
        }}
      />,
    );
    expect(noisy).toContain("DIVERGENCE");
    expect(noisy).toContain("The two builds differ in exit code, stderr.");
    expect(noisy).toContain("trap: IntOverflow");
    expect(noisy).not.toContain("failsafe arm");
  });

  it("shows where two outputs part ways", () => {
    expect(firstDifferentLine("a\nb\nc", "a\nb\nc")).toBeNull();
    expect(firstDifferentLine("a\nb\nc", "a\nx\nc")).toEqual({ line: 2, a: "b", b: "x" });
    expect(firstDifferentLine("a", "a\nmore")).toEqual({ line: 2, a: null, b: "more" });
    const differing = (stdout: string) =>
      renderToStaticMarkup(
        <DiffOptLocksPane
          diffOpt={{
            ...MOCK_DUAL_OPT_DIFF,
            identicalBehavior: false,
            differsIn: ["stdout"],
            legO2: { ...MOCK_DUAL_OPT_DIFF.legO2, stdout },
          }}
        />,
      );
    expect(differing("ok\nand more")).toContain("stdout first differs in line 2");
    expect(differing("ok\nand more")).toContain("-O2 and more");
    // The runs are compared whole; the pane has the first 256 KiB.
    expect(differing(MOCK_DUAL_OPT_DIFF.legO0.stdout)).toContain("The outputs differ after them");
  });

  it("keeps the first difference visible even far along a line", () => {
    const prefix = "a".repeat(601);
    const shown = renderToStaticMarkup(
      <DiffOptLocksPane
        diffOpt={{
          ...MOCK_DUAL_OPT_DIFF,
          identicalBehavior: false,
          differsIn: ["stdout"],
          legO0: { ...MOCK_DUAL_OPT_DIFF.legO0, stdout: prefix + "red" },
          legO2: { ...MOCK_DUAL_OPT_DIFF.legO2, stdout: prefix + "blue" },
        }}
      />,
    );
    expect(shown).toMatch(/-O0 …a+red</);
    expect(shown).toMatch(/-O2 …a+blue</);
  });

  it("splits program arguments as a shell does", () => {
    expect(programArgs("")).toEqual([]);
    expect(programArgs("  one\ttwo ")).toEqual(["one", "two"]);
    expect(programArgs(`"two words" 'and "more"' x"y z"`)).toEqual([
      "two words",
      'and "more"',
      "xy z",
    ]);
    expect(programArgs(String.raw`a\ b "q\"\\\n" '\n' "" \\`)).toEqual([
      "a b",
      String.raw`q"\\n`,
      String.raw`\n`,
      "",
      "\\",
    ]);
    expect(programArgs(`*  $HOME "open`)).toEqual(["*", "$HOME", "open"]);
  });

  it("names the failsafe arm a leg ended in", () => {
    const trapped = renderToStaticMarkup(
      <DiffOptLocksPane
        diffOpt={{
          ...MOCK_DUAL_OPT_DIFF,
          legO0: {
            ...MOCK_DUAL_OPT_DIFF.legO0,
            exitCode: 66,
            trappedFailsafeError: "lesson_01.EBadInput",
          },
          legO2: { ...MOCK_DUAL_OPT_DIFF.legO2, exitCode: 1, trappedFailsafeError: "*" },
        }}
      />,
    );
    expect(trapped).toContain("Exit 66 is the failsafe arm for lesson_01.EBadInput.");
    expect(trapped).toContain("Exit 1 is the failsafe catch-all arm (*).");
  });

  it("says when the IR diff preview is cut", () => {
    const long = renderToStaticMarkup(
      <DiffOptLocksPane diffOpt={{ ...MOCK_DUAL_OPT_DIFF, irDiffUnified: "x".repeat(5000) }} />,
    );
    expect(long).toContain("Showing the first 2,400 of 5,000 characters.");
    expect(renderToStaticMarkup(<DiffOptLocksPane diffOpt={MOCK_DUAL_OPT_DIFF} />)).not.toContain(
      "Showing the first",
    );
  });
});

describe("Offline docs", () => {
  it("offers a result's whole section and reads it with its subsections", () => {
    const results = renderToStaticMarkup(
      <OfflineDocsPane hits={[MOCK_DOC_CARD]} examples={[]} onOpenSection={() => undefined} />,
    );
    expect(results).toContain("Read whole section");
    // Without a way to open sections, the button is not offered.
    expect(
      renderToStaticMarkup(<OfflineDocsPane hits={[MOCK_DOC_CARD]} examples={[]} />),
    ).not.toContain("Read whole section");

    const reader = renderToStaticMarkup(
      <OfflineDocsPane
        hits={[MOCK_DOC_CARD]}
        examples={[]}
        section={MOCK_DOC_SECTION}
        onOpenSection={() => undefined}
        onCloseSection={() => undefined}
      />,
    );
    expect(reader).toContain('Why <code class="npk-code-inline">(*)</code> counts for nothing</h5>');
    // Its title stands above the text once, not twice.
    expect(reader.split(MOCK_DOC_SECTION.title)).toHaveLength(2);
    expect(reader).toContain("Back to results");
    expect(reader).not.toContain("Results (1)");
    const last = renderToStaticMarkup(
      <OfflineDocsPane
        hits={[]}
        examples={[]}
        section={{ ...MOCK_DOC_SECTION, nextId: null }}
        onOpenSection={() => undefined}
      />,
    );
    expect(last).toMatch(/<button[^>]*disabled=""[^>]*>Next section/);
  });
});

describe("Limit scratchpad", () => {
  it("keeps exact integers and never passes an unsupported comparison", () => {
    expect(parseSimpleLiteral("9_007_199_254_740_993u64")).toBe(9007199254740993n);
    expect(evalClause("$ <= 9007199254740992u64", 9007199254740993n)).toBe(false);
    expect(evalClause("$ == 0FFhexu8", 255n)).toBe(true);
    expect(evalClause("$ < maxValue", 3n)).toBeNull();
    expect(evalClause("$ % 2 == 0", 3n)).toBe(false);
    expect(evalClause("$ % 2i32 == 0i32", 4n)).toBe(true);
    expect(
      evalClause("limit<r_pos>", 5n, new Map([["r_pos", ["$ > 0i32"]]])),
    ).toBe(true);
    expect(evalClause("limit<r_pos>", 5n)).toBeNull();
    // D-147 balanced ternary/nonary, reversed comparisons, and wide suffixes.
    expect(parseSimpleLiteral("0Tt")).toBe(-1n);
    expect(parseSimpleLiteral("1T01tri")).toBe(19n);
    expect(parseSimpleLiteral("0Bnon")).toBe(-2n);
    expect(parseSimpleLiteral("1Dnon")).toBe(5n);
    expect(parseSimpleLiteral("-42i4096")).toBe(-42n);
    expect(evalClause("0i32 < $", 1n)).toBe(true);
    expect(evalClause("10i32 >= $", 11n)).toBe(false);
    expect(evalClause("$ == 0Bnon", -2n)).toBe(true);
  });

  it("says whether a struct field may have a rule, and when it cannot tell", () => {
    const badge = (includesVacantZero: boolean | null) =>
      renderToStaticMarkup(
        <LimitStudioPane
          data={{
            ...MOCK_LIMIT_INFERENCE,
            rules: [{ ...MOCK_LIMIT_INFERENCE.rules[0]!, includesVacantZero }],
          }}
        />,
      );
    expect(badge(true)).toContain("VACANT-ZERO SAFE");
    expect(badge(false)).toContain("NO STRUCT FIELD");
    expect(badge(null)).toContain("VACANT-ZERO NOT CHECKED");
  });

  it("renders Rule Subsumption Check controls when two or more rules exist", () => {
    const html = renderToStaticMarkup(
      <LimitStudioPane
        data={{
          ...MOCK_LIMIT_INFERENCE,
          rules: [
            ...MOCK_LIMIT_INFERENCE.rules,
            {
              ruleName: "r_positive",
              targetType: "int32",
              clauses: ["$ > 0i32"],
              intervalSummary: "[1, +inf)",
              includesVacantZero: false,
            },
          ],
        }}
        onCheckSubsumption={async () => ({ subsumed: true, counterexample: null })}
      />,
    );
    expect(html).toContain("Rule Subsumption Check");
    expect(html).toContain("Check subsumption");
  });
});

describe("the result of a subsumption check", () => {
  const show = (outcome: SubsumptionOutcome) =>
    renderToStaticMarkup(<SubsumptionResult subRule="r_a" superRule="r_b" outcome={outcome} />);

  it("shows the reason when the check cannot decide", () => {
    const html = show({ undecided: "a clause could not be evaluated" });
    expect(html).toContain("NO ANSWER");
    expect(html).toContain("a clause could not be evaluated");
    expect(html).not.toContain("SUBSUMED");
  });

  it("shows a proof and a counterexample", () => {
    expect(show({ subsumed: true, counterexample: null })).toContain("every value in r_a satisfies r_b");
    expect(show({ subsumed: false, counterexample: "7i32" })).toContain("7i32");
  });
});

describe("Nitpick integer literals", () => {
  it("reads every base as the compiler does", () => {
    // The same table as the Rust reader's test; npkc confirmed each value.
    const values: readonly (readonly [string, bigint])[] = [
      ["1T0t", 6n], ["0TTt", -4n], ["10t", 3n], ["1ter", 1n], ["10tri", 3n], ["11t", 4n],
      ["1t", 1n], ["4Anon", 35n], ["0Dn", -4n], ["0dn", -4n], ["1Bnon", 7n], ["12n", 11n],
      ["0n", 0n], ["0FFhex", 255n], ["0FFhexu8", 255n], ["101bin", 5n], ["17oct", 15n],
      ["1_000", 1000n], ["1__0", 10n], ["07FFFFFFFFFFFFFFFhex", 9223372036854775807n],
      ["10tbb8", 10n], ["97i32", 97n],
    ];
    for (const [text, value] of values) expect(parseNitpickInt(text), text).toBe(value);
    for (const bad of ["", "x1", "T0t", "0x1F", "8t", "5non", "10_", "1.5", "-1", "08000000000000000hex"]) {
      expect(parseNitpickInt(bad), bad).toBeNull();
    }
    expect(parseSignedNitpickInt(" -1_000i64 ")).toBe(-1000n);
    expect(parseSignedNitpickInt("--1")).toBeNull();
  });

  it("writes a value back as a literal of each base", () => {
    const bases = ["decimal", "hex", "binary", "octal", "ternary", "nonary"] as const;
    for (const value of [0n, 1n, -1n, 4n, -4n, 5n, 19n, -19n, 74n, -32n, 255n, -255n, 29524n, -29524n, 1000000n]) {
      for (const base of bases) {
        const written = literalIn(value, base) ?? "";
        // Every literal starts with a digit, after the sign if there is one.
        expect(written.replace(/^-/, ""), written).toMatch(/^\d/);
        expect(parseSignedNitpickInt(written), `${value} as ${written}`).toBe(value);
      }
    }
    // The tutorial's own examples, and the negative that used to lose its 0.
    expect(literalIn(19n, "ternary")).toBe("1T01t");
    expect(literalIn(-6n, "ternary")).toBe("0T10t");
    expect(literalIn(74n, "nonary")).toBe("1A2n");
    expect(literalIn(-32n, "nonary")).toBe("0D4n");
    expect(literalIn(255n, "hex")).toBe("0FFhex");
    expect(literalRows(-6n)).toEqual([
      ["Decimal", "-6"], ["Hexadecimal", "-6hex"], ["Binary", "-110bin"], ["Octal", "-6oct"],
      ["Balanced ternary", "0T10t"], ["Balanced nonary", "0A3n"],
    ]);
  });

  it("offers no literal the compiler would not read back", () => {
    // The balanced bases stop four short of the 64-bit ends, so the last
    // values have no balanced literal. Whatever is offered reads back.
    const bases = ["decimal", "hex", "binary", "octal", "ternary", "nonary"] as const;
    const top = 9223372036854775807n;
    let none = 0;
    for (let n = 0n; n < 16n; n += 1n) {
      for (const value of [top - n, -top + n]) {
        for (const base of bases) {
          const written = literalIn(value, base);
          if (written === null) none += 1;
          else expect(parseSignedNitpickInt(written), `${value} as ${written}`).toBe(value);
        }
      }
    }
    expect(none).toBeGreaterThan(0);
    expect(literalIn(top, "ternary")).toBeNull();
    expect(literalIn(top, "hex")).toBe("7FFFFFFFFFFFFFFFhex");
    expect(literalRows(top)[4]).toEqual(["Balanced ternary", "no literal this large"]);
  });

  it("evaluates a remainder rule with the dividend's sign", () => {
    // -7 % 2 is -1 in Nitpick, so an odd negative fails `== 1` and passes `== -1`.
    expect(evalClause("$ % 2i32 == 1i32", -7n)).toBe(false);
    expect(evalClause("$ % 2i32 == -1i32", -7n)).toBe(true);
    expect(evalClause("$ % 2i32 == 1i32", 7n)).toBe(true);
    expect(evalClause("$ <= 0FFhex", 255n)).toBe(true);
    expect(evalClause("$ >= 0TTt", -5n)).toBe(false);
  });
});

describe("Proof and trap reports", () => {
  it("does not round an incomplete proof up to 100%", () => {
    const html = renderToStaticMarkup(
      <Z3CockpitPane data={{
        obligations: [],
        elisionSummary: { total: 1000, discharged: 999, open: 1, budget: 0 },
      }} />,
    );
    expect(html).toContain("99% discharged");
    expect(html).toContain('aria-valuenow="99"');
    expect(html).not.toContain("npk-badge-ok");
  });

  it("shows green 100% when discharged + checker covers all obligations and offers Repro on open rows", () => {
    const completeHtml = renderToStaticMarkup(
      <Z3CockpitPane
        data={{
          obligations: [
            {
              id: "1_1",
              symbol: "@main",
              kind: "div-zero",
              state: "discharged",
              tier: 1,
              smtSha256: "a",
              line: 3,
            },
            {
              id: "1_2",
              symbol: "@npk_failsafe",
              kind: "exhaustive",
              state: "checker",
              tier: 1,
              smtSha256: "b",
              line: 9,
            },
          ],
          elisionSummary: { total: 2, discharged: 1, open: 0, budget: 0 },
        }}
      />,
    );
    expect(completeHtml).toContain("100% discharged");
    expect(completeHtml).toContain("npk-badge-ok");

    const openHtml = renderToStaticMarkup(
      <Z3CockpitPane
        data={MOCK_PROOF_STATUS}
        onGenerateRepro={() => undefined}
      />,
    );
    expect(openHtml).toContain(">Repro</button>");
  });

  const proofRow = (over: Partial<ProofObligationRow>): ProofObligationRow => ({
    id: "1_1",
    symbol: "@main",
    kind: "bounds",
    state: "open",
    tier: 1,
    smtSha256: "a",
    relPath: "src/main.npk",
    line: 3,
    rlimitUsed: null,
    wallMs: null,
    candidateCounterexample: null,
    ...over,
  });
  const cockpit = (obligations: ProofObligationRow[]) =>
    renderToStaticMarkup(
      <Z3CockpitPane
        data={{
          obligations,
          elisionSummary: { total: obligations.length, discharged: 0, open: 0, budget: 0 },
        }}
        onOpenSite={() => undefined}
        onGenerateRepro={() => undefined}
      />,
    );

  it("names each proof row's own file and links only files of the workspace", () => {
    const html = cockpit([
      proofRow({ symbol: '@"npk.lexer.Token:Show.text<int32>"', relPath: "src/lexer.npk", line: 41 }),
      proofRow({ id: "1_2", relPath: "/opt/shared/log.npk", line: 7 }),
      proofRow({ id: "1_3", symbol: '@"npk.prelude.assert"', relPath: null, line: 90 }),
    ]);
    expect(html).toContain("lexer.Token:Show.text&lt;int32&gt;</span>");
    expect(html).toContain(">src/lexer.npk:41</button>");
    expect(html).toContain('<span class="npk-mono">/opt/shared/log.npk:7</span>');
    expect(html).toContain("prelude.assert</span>");
    expect(html).not.toContain(":90");
  });

  it("puts unresolved rows first and draws a long table in parts", () => {
    const settled = Array.from({ length: 450 }, (_, i) =>
      proofRow({ id: `d${i}`, state: "discharged", line: 1000 + i }),
    );
    const html = cockpit([...settled, proofRow({ id: "last", line: 77 })]);
    expect(html.indexOf("src/main.npk:77")).toBeGreaterThan(0);
    expect(html.indexOf("src/main.npk:77")).toBeLessThan(html.indexOf("src/main.npk:1000"));
    expect(html).toContain("Showing 200 of 451");
    expect(html.match(/<tr>/g)).toHaveLength(201);
    expect(cockpit(settled.slice(0, 200))).not.toContain("Show more");
  });

  it("explains an unproven recursion, which has no inputs to reproduce", () => {
    const html = cockpit([proofRow({ kind: "stack-depth" })]);
    expect(html).toContain("decreases");
    expect(html).not.toContain(">Repro</button>");
  });

  it("only links frames with a known declaration in the entry file, plus sibling module links", () => {
    const html = renderToStaticMarkup(
      <DebugTrapPane onJumpToLine={() => undefined} report={{
        trapped: true, exitStatus: null,
        frames: [
          { symbol: "helper", module: "lib", function: "helper", declaredAtLine: null },
          { symbol: "main", module: "demo", function: "main", declaredAtLine: 7 },
        ],
      }} />,
    );
    expect(html).toContain("<span>lib.helper</span>");
    expect(html).toContain("demo.main:7</button>");
    expect(html).not.toContain("more frames");
    // A very deep stack shows both ends and says how much is between them.
    const deep = renderToStaticMarkup(
      <DebugTrapPane report={{
        trapped: true, exitStatus: null,
        frames: [{ symbol: "npk.demo.descend", module: "demo", function: "descend", declaredAtLine: 3 }],
        omittedFrames: 39858,
        outerFrames: [{ symbol: "main", module: null, function: "main", declaredAtLine: 9 }],
      }} />,
    );
    expect(deep).toContain("… 39,858 more frames …");
    expect(deep).toContain("#39859</span><span>main</span>");
    expect(html).toContain("links point to function declarations");

    const crossFile = renderToStaticMarkup(
      <DebugTrapPane
        onJumpToLine={() => undefined}
        onJumpToFile={() => undefined}
        report={{
          trapped: true,
          exitStatus: null,
          frames: [
            {
              symbol: "helper",
              module: "lib",
              function: "helper",
              declaredAtLine: null,
              declaredInFile: "lib.npk",
              moduleLine: 4,
            },
          ],
        }}
      />,
    );
    expect(crossFile).toContain("lib.helper (lib.npk:4)</button>");
    expect(crossFile).toContain("The runtime names no source line for it.");
    expect(crossFile).toContain("Balanced nonary");
  });

  it("shows the error, the line that raised it and the lines that passed it on", () => {
    const report = {
      trapped: true,
      errorName: "app.EStart",
      errorCode: 812,
      errorPath: [
        { module: "input", file: "lib/input.npk", line: 7, source: "fail EEmpty;" },
        { module: "vendor", file: "/opt/vendor.npk", line: 3, source: null },
        { module: "prelude", file: null, line: 2308, source: null },
        { module: "app", file: "src/app.npk", line: 13, source: "int32:v = load(n) ?! EStart;" },
      ],
      exitStatus: null,
      frames: [],
    };
    const html = renderToStaticMarkup(
      <DebugTrapPane report={report} onJumpToFile={() => undefined} />,
    );
    expect(html).toContain('Trapped with <code class="npk-code">app.EStart</code>.');
    expect(html).toContain("lib/input.npk:7</button>");
    expect(html).toContain("fail EEmpty;");
    // Only a file of the project can be opened.
    expect(html).toContain("<span>/opt/vendor.npk:3</span>");
    expect(html).toContain("<span>prelude:2308</span>");
    expect(trapPlace(report)).toBe("src/app.npk:13");
    expect(trapPlace({ ...report, omittedSteps: 2 })).toBe("");
    expect(trapPlace({ trapped: true, exitStatus: null, frames: [] })).toBe("");
    expect(trapError({ ...report, errorName: null })).toBe("error number 812");
    const fault = renderToStaticMarkup(
      <DebugTrapPane
        report={{
          trapped: true,
          errorName: "MachineFault",
          signal: "SIGSEGV: address not mapped to object (fault address=0x0)",
          exitStatus: null,
          frames: [],
        }}
      />,
    );
    expect(fault).toContain("(SIGSEGV: address not mapped to object (fault address=0x0))");
  });

  it("asks a module without main for no arms", () => {
    const module = renderToStaticMarkup(
      <FailsafePane
        data={{
          ...MOCK_FAILSAFE_PATHS,
          requiredArms: [
            { errorId: "HeapOom", category: "unconditional_system", coveredInPick: false },
            { errorId: "lib.EBoom", category: "user_error", coveredInPick: false },
          ],
          missingArms: [],
        }}
      />,
    );
    expect(module).toContain("A program that uses it must name these errors");
    expect(module).not.toContain("MISSING");
    const program = renderToStaticMarkup(<FailsafePane data={MOCK_FAILSAFE_PATHS} />);
    expect(program).not.toContain("A program that uses it");
  });

  it("renders dead failsafe arms, standalone package graph, and interactive settings controls", () => {
    const fsHtml = renderToStaticMarkup(
      <FailsafePane
        data={{ ...MOCK_FAILSAFE_PATHS, deadArms: ["UnusedErr"] }}
      />,
    );
    expect(fsHtml).toContain("Unreachable / Dead Arms (1)");
    expect(fsHtml).toContain("UnusedErr");

    const pkgOnlyHtml = renderToStaticMarkup(
      <DiffOptLocksPane packageGraph={MOCK_PACKAGE_GRAPH} onRunDualOpt={() => undefined} />,
    );
    expect(pkgOnlyHtml).toContain("Package Capability Rollup");
    expect(pkgOnlyHtml).toContain("Run -O0 vs -O2");

    const settingsHtml = renderToStaticMarkup(
      <SettingsPane
        config={MOCK_IDE_CONFIG}
        workspaceRoot="/tmp/demo-ws"
        doctor={{ npkc: { ok: true, detail: "npkc 0.1" } }}
        onPatchConfig={async () => undefined}
        onRefreshDoctor={() => undefined}
      />,
    );
    expect(settingsHtml).toContain("/tmp/demo-ws");
    expect(settingsHtml).toContain("Re-run Doctor");
    expect(settingsHtml).toContain(">Apply</button>");
  });
});

describe("FindPane", () => {
  const row = (relPath: string, label: string, mark?: readonly [number, number]) => ({
    relPath,
    line: 3,
    col: 5,
    label,
    detail: "line 3",
    ...(mark ? { mark } : {}),
  });
  const show = (groups: Parameters<typeof FindPane>[0]["groups"]) =>
    renderToStaticMarkup(
      <FindPane query="" onQuery={() => {}} summary="2 places" groups={groups} onOpen={() => {}} />,
    );

  it("marks the name in its line, without the indentation", () => {
    const html = show([{ title: "a.npk", rows: [row("a.npk", "    pass two;", [9, 12])] }]);
    expect(html).toContain("pass <mark>two</mark>;");
    expect(html).toContain('aria-label="a.npk"');
    expect(html).not.toContain("disabled");
  });

  it("does not offer to open a file outside the workspace", () => {
    const html = show([{ title: "/lib/x.npk", rows: [row("/lib/x.npk", "func:x", [5, 6])] }]);
    expect(html).toContain('disabled="" title="Outside the workspace"');
  });

  it("shows a thousand rows at most and says so", () => {
    const rows = Array.from({ length: 900 }, () => row("a.npk", "x"));
    const html = show([
      { title: "a.npk", rows },
      { title: "b.npk", rows },
      { title: "c.npk", rows },
    ]);
    expect(html.match(/npk-find-row/g)).toHaveLength(1000);
    expect(html).toContain("The first 1000 are shown.");
    expect(html).not.toContain("c.npk");
  });

  it("renders mode switches and text-search options when enabled", () => {
    const html = renderToStaticMarkup(
      <FindPane
        query="needle"
        onQuery={() => {}}
        summary="1 match"
        groups={[]}
        onOpen={() => {}}
        mode="text"
        onModeChange={() => {}}
        caseSensitive={true}
        onCaseSensitiveChange={() => {}}
        wholeWord={false}
        onWholeWordChange={() => {}}
      />,
    );
    expect(html).toContain("Text in Files");
    expect(html).toContain('aria-label="Search text in files"');
    expect(html).toContain('aria-label="Match case"');
    expect(html).toContain('aria-label="Match whole word"');
  });
});
