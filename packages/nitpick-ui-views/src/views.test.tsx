import {
  MOCK_BORROW_RANGES,
  MOCK_DOC_CARD,
  MOCK_DUAL_OPT_DIFF,
  MOCK_FAILSAFE_PATHS,
  MOCK_IDE_CONFIG,
  MOCK_LIMIT_INFERENCE,
  MOCK_NIKOS_REPORT,
  MOCK_PACKAGE_GRAPH,
  MOCK_PROOF_STATUS,
} from "@nitpick/ui-mocks";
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
    expect(renderToStaticMarkup(<BorrowSwimlanePane data={MOCK_BORROW_RANGES} />)).toContain(
      "$$m",
    );
    expect(renderToStaticMarkup(<LimitStudioPane data={MOCK_LIMIT_INFERENCE} />)).toContain(
      "VACANT-ZERO",
    );
    expect(
      renderToStaticMarkup(
        <Z3CockpitPane data={MOCK_PROOF_STATUS} nikos={MOCK_NIKOS_REPORT} />,
      ),
    ).toContain("elidable");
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
