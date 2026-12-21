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

function splitArgs(raw: string): string[] {
  return raw
    .trim()
    .split(/\s+/)
    .filter(Boolean);
}

function renderColorizedDiff(text: string) {
  return text.split("\n").map((line, i) => {
    const cls = line.startsWith("@@")
      ? "npk-diff-hunk"
      : line.startsWith("+") && !line.startsWith("+++")
        ? "npk-diff-add"
        : line.startsWith("-") && !line.startsWith("---")
          ? "npk-diff-del"
          : undefined;
    return (
      <span key={i} className={cls} style={{ display: "block" }}>
        {line}
      </span>
    );
  });
}

export interface DiffOptLocksPaneProps {
  readonly diffOpt?: DualOptDiffResponse | null;
  readonly packageGraph?: PackageGraphResponse;
  readonly onRunDualOpt?: (args: readonly string[]) => void;
  readonly busy?: boolean;
}

export function DiffOptLocksPane({
  diffOpt,
  packageGraph,
  onRunDualOpt,
  busy = false,
}: DiffOptLocksPaneProps) {
  const [wholeIr, setWholeIr] = useState(false);
  const [argsInput, setArgsInput] = useState("");
  const differing = diffOpt
    ? [
        diffOpt.legO0.exitCode !== diffOpt.legO2.exitCode ? "exit code" : null,
        diffOpt.legO0.stdout !== diffOpt.legO2.stdout ? "stdout" : null,
        diffOpt.legO0.stderr !== diffOpt.legO2.stderr ? "stderr" : null,
      ].filter((part): part is string => part !== null)
    : [];
  const showStderr = !!diffOpt?.legO0.stderr || !!diffOpt?.legO2.stderr;

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <div>
          <span className="npk-pane-title">Optimization comparison</span>
          {diffOpt ? (
            <span
              className={`npk-badge ${diffOpt.identicalBehavior ? "npk-badge-ok" : "npk-badge-err"}`}
            >
              {diffOpt.identicalBehavior ? "MATCH" : "DIVERGENCE"}
            </span>
          ) : null}
        </div>
        {onRunDualOpt ? (
          <button
            type="button"
            className="npk-btn npk-btn-primary"
            disabled={busy}
            onClick={() => onRunDualOpt(splitArgs(argsInput))}
          >
            Run -O0 vs -O2
          </button>
        ) : null}
      </div>

      {onRunDualOpt ? (
        <div className="npk-inline-row">
          <input
            type="text"
            className="npk-input npk-mono"
            aria-label="Program arguments for -O0/-O2"
            value={argsInput}
            onChange={(e) => setArgsInput(e.target.value)}
            placeholder="Optional program arguments (space-separated)"
          />
        </div>
      ) : null}

      {!diffOpt ? (
        <div className="npk-empty">
          Compare stdout, stderr and exit codes for the saved file at -O0 vs -O2.
        </div>
      ) : (
        <>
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
                {renderColorizedDiff(
                  wholeIr
                    ? diffOpt.irDiffUnified
                    : diffOpt.irDiffUnified.slice(0, IR_PREVIEW_CHARS),
                )}
              </pre>
              {diffOpt.irDiffUnified.length > IR_PREVIEW_CHARS ? (
                <div className="npk-inline-row">
                  {!wholeIr ? (
                    <>
                      <span className="npk-sub">
                        Showing the first {IR_PREVIEW_CHARS.toLocaleString("en-US")} of{" "}
                        {diffOpt.irDiffUnified.length.toLocaleString("en-US")} characters.
                      </span>
                      <button type="button" className="npk-btn" onClick={() => setWholeIr(true)}>
                        Show the whole diff
                      </button>
                    </>
                  ) : (
                    <button type="button" className="npk-btn" onClick={() => setWholeIr(false)}>
                      Collapse diff
                    </button>
                  )}
                </div>
              ) : null}
            </div>
          ) : null}
        </>
      )}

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
