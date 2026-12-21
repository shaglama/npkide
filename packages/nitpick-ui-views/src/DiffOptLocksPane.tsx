import type { DualOptDiffResponse, PackageGraphResponse } from "@nitpick/protocol";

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
  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <div>
          <span className="npk-pane-title">-O0 vs -O2 Fuzz Lens & Capabilities</span>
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

      <div className="npk-split-2">
        <div className="npk-card">
          <div className="npk-card-title">Leg {diffOpt.legO0.optLabel}</div>
          <div className="npk-mono">exit: {diffOpt.legO0.exitCode}</div>
          <pre className="npk-pre">{diffOpt.legO0.stdout || "(empty stdout)"}</pre>
        </div>
        <div className="npk-card">
          <div className="npk-card-title">Leg {diffOpt.legO2.optLabel}</div>
          <div className="npk-mono">exit: {diffOpt.legO2.exitCode}</div>
          <pre className="npk-pre">{diffOpt.legO2.stdout || "(empty stdout)"}</pre>
        </div>
      </div>

      {diffOpt.irDiffUnified ? (
        <div className="npk-section">
          <div className="npk-section-label">Unified LLVM 20 IR Diff (preview)</div>
          <pre className="npk-pre npk-pre-tall">
            {diffOpt.irDiffUnified.slice(0, 2400)}
          </pre>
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
