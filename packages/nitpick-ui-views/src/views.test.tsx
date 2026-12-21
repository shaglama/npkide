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
import { evalClause, parseSimpleLiteral } from "./LimitStudioPane.js";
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
    expect(html).toContain("Links point to function declarations");
  });
});
