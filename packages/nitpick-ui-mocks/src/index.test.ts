import {
  isSafeRelPath,
  isSha256Hex,
  isSmtObligationKind,
  isSystemFailsafeError,
} from "@nitpick/protocol";
import { describe, expect, it } from "vitest";
import {
  MOCK_AWAIT_REPLY,
  MOCK_BORROW_RANGES,
  MOCK_CHAT_POST,
  MOCK_DIFF_PROPOSAL,
  MOCK_DOC_CARD,
  MOCK_DUAL_OPT_DIFF,
  MOCK_FAILSAFE_PATHS,
  MOCK_IDE_CONFIG,
  MOCK_LIMIT_INFERENCE,
  MOCK_LOCK_V1,
  MOCK_NIKOS_REPORT,
  MOCK_PACKAGE_GRAPH,
  MOCK_PROOF_STATUS,
} from "./index.js";

describe("@nitpick/ui-mocks contracts", () => {
  it("validates hashes, relative paths, SMT kinds, and failsafe errors", () => {
    for (const pkg of MOCK_LOCK_V1.packages) {
      expect(isSha256Hex(pkg.tree_sha256)).toBe(true);
      for (const trap of pkg.conditional_traps_introduced) {
        expect(isSystemFailsafeError(trap)).toBe(true);
      }
    }
    for (const ob of MOCK_PROOF_STATUS.obligations) {
      expect(isSmtObligationKind(ob.kind)).toBe(true);
      expect(isSha256Hex(ob.smtSha256)).toBe(true);
    }
    for (const hunk of MOCK_DIFF_PROPOSAL.hunks) {
      expect(isSafeRelPath(hunk.relPath)).toBe(true);
      expect(isSha256Hex(hunk.expectedBaseSha256)).toBe(true);
    }
  });

  it("populates all 8 pane mock datasets and chat bridge DTOs", () => {
    expect(MOCK_IDE_CONFIG.mcp_server.require_diff_approval).toBe(true);
    expect(MOCK_PACKAGE_GRAPH.rootProject).toBe("pump_ctrl");
    expect(MOCK_FAILSAFE_PATHS.missingArms).toContain("DivByZero");
    expect(MOCK_BORROW_RANGES.claims.length).toBe(2);
    expect(MOCK_LIMIT_INFERENCE.rules.length).toBe(2);
    expect(MOCK_NIKOS_REPORT.domain).toBe("interval");
    expect(MOCK_DUAL_OPT_DIFF.identicalBehavior).toBe(true);
    expect(MOCK_DOC_CARD.decisionIds).toContain("D-179");
    expect(MOCK_CHAT_POST.agentBadge).toContain("Neon");
    expect(MOCK_AWAIT_REPLY.status).toBe("replied");
  });
});
