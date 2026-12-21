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
import { messageTime } from "./InvertedChatDock.js";
import { literalRows } from "./DebugTrapPane.js";
import { evalClause, parseSimpleLiteral } from "./LimitStudioPane.js";
import { literalIn, parseNitpickInt, parseSignedNitpickInt } from "./literals.js";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import {
  BorrowSwimlanePane,
  DebugTrapPane,
  DiffOptLocksPane,
  FailsafePane,
  InvertedChatDock,
  LimitStudioPane,
  OfflineDocsPane,
  SettingsPane,
  Z3CockpitPane,
} from "./index.js";

describe("@nitpick/ui-views SSR smoke suite", () => {
  it("renders all 9 Nitpick IDE panels cleanly", () => {
    expect(renderToStaticMarkup(<FailsafePane data={MOCK_FAILSAFE_PATHS} />)).toContain(
      "REACH-002",
    );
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
          legO2: { ...MOCK_DUAL_OPT_DIFF.legO2, stderr: "trap: IntOverflow", exitCode: 93 },
        }}
      />,
    );
    expect(noisy).toContain("DIVERGENCE");
    expect(noisy).toContain("The two builds differ in exit code, stderr.");
    expect(noisy).toContain("trap: IntOverflow");
    expect(noisy).not.toContain("failsafe arm");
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
    expect(reader).toContain("Why `(*)` counts for nothing");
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

  it("only links frames with a known declaration in the entry file", () => {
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
    expect(html).toContain("Links point to function declarations");
  });
});
