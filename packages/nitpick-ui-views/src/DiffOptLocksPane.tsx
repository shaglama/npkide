import type { DualOptDiffResponse, OptLegOutcome, PackageGraphResponse } from "@nitpick/protocol";
import { useState } from "react";

/** Characters of the IR diff shown in the pane. */
const IR_PREVIEW_CHARS = 2400;

/** Says which `failsafe` arm a leg ended in, or nothing when that is not known. */
export function failsafeArmText(leg: OptLegOutcome): string | null {
  const arm = leg.trappedFailsafeError;
  if (!arm) return null;
  return arm === "*"
    ? `Exit ${leg.exitCode} is the failsafe catch-all arm (*).`
    : `Exit ${leg.exitCode} is the failsafe arm for ${arm}.`;
}

export interface DiffOptLocksPaneProps {
  readonly diffOpt: DualOptDiffResponse;
  readonly packageGraph?: PackageGraphResponse;
  readonly onRunDualOpt?: () => void;
}

export function DiffOptLocksPane({
  diffOpt,
  packageGraph,
  onRunDualOpt,
}: DiffOptLocksPaneProps) {
  const { legO0, legO2 } = diffOpt;
  const [wholeIr, setWholeIr] = useState(false);
  // Say what differs, so a mismatch in stderr alone is not a puzzle.
  const differing = [
    legO0.exitCode !== legO2.exitCode ? "exit code" : null,
    legO0.stdout !== legO2.stdout ? "stdout" : null,
    legO0.stderr !== legO2.stderr ? "stderr" : null,
  ].filter((part): part is string => part !== null);
  const showStderr = !!legO0.stderr || !!legO2.stderr;
  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <div>
          <span className="npk-pane-title">Optimization comparison</span>
          <span
            className={`npk-badge ${diffOpt.identicalBehavior ? "npk-badge-ok" : "npk-badge-err"}`}
          >
            {diffOpt.identicalBehavior ? "MATCH" : "DIVERGENCE"}
          </span>
        </div>
        {onRunDualOpt ? (
          <button type="button" className="npk-btn npk-btn-primary" onClick={onRunDualOpt}>
            Run -O0 vs -O2
          </button>
        ) : null}
      </div>

      {differing.length > 0 ? (
        <div className="npk-alert npk-alert-err">
          The two builds differ in {differing.join(", ")}.
        </div>
      ) : null}

      <div className="npk-split-2">
        {[diffOpt.legO0, diffOpt.legO2].map((leg) => (
          <div className="npk-card" key={leg.optLabel}>
            <div className="npk-card-title">Leg {leg.optLabel}</div>
            <div className="npk-mono">exit: {leg.exitCode}</div>
            {failsafeArmText(leg) ? (
              <div className="npk-sub" title="Read from the failsafe arms in the source">
                {failsafeArmText(leg)}
              </div>
            ) : null}
            <pre className="npk-pre">{leg.stdout || "(empty stdout)"}</pre>
            {showStderr ? (
              <>
                <div className="npk-section-label">stderr</div>
                <pre className="npk-pre">{leg.stderr || "(empty stderr)"}</pre>
              </>
            ) : null}
          </div>
        ))}
      </div>

      {diffOpt.irDiffUnified ? (
        <div className="npk-section">
          <div className="npk-section-label">Unified LLVM IR diff (preview)</div>
          <pre className="npk-pre npk-pre-tall">
            {wholeIr ? diffOpt.irDiffUnified : diffOpt.irDiffUnified.slice(0, IR_PREVIEW_CHARS)}
          </pre>
          {diffOpt.irDiffUnified.length > IR_PREVIEW_CHARS && !wholeIr ? (
            <div className="npk-inline-row">
              <span className="npk-sub">
                Showing the first {IR_PREVIEW_CHARS.toLocaleString("en-US")} of{" "}
                {diffOpt.irDiffUnified.length.toLocaleString("en-US")} characters.
              </span>
              <button type="button" className="npk-btn" onClick={() => setWholeIr(true)}>
                Show the whole diff
              </button>
            </div>
          ) : null}
        </div>
      ) : null}

      {packageGraph ? (
        <div className="npk-section">
          <div className="npk-section-label">
            Package Capability Rollup ({packageGraph.rootProject})
          </div>
          <div className="npk-chip-grid">
            <span
              className={`npk-chip ${packageGraph.capabilityRollup.usesWild ? "npk-chip-warn" : "npk-chip-ok"}`}
            >
              wild: {String(packageGraph.capabilityRollup.usesWild)}
            </span>
            <span
              className={`npk-chip ${packageGraph.capabilityRollup.usesWildx ? "npk-chip-err" : "npk-chip-ok"}`}
            >
              wildx: {String(packageGraph.capabilityRollup.usesWildx)}
            </span>
            <span className="npk-chip npk-chip-dim">
              locks: {packageGraph.capabilityRollup.lockLevelsUsed.join(", ") || "none"}
            </span>
          </div>
          {packageGraph.stubWarnings.map((w, idx) => (
            <div key={idx} className="npk-alert npk-alert-warn">
              {w.code}: {w.message}
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}
