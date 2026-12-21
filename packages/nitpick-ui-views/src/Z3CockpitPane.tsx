import type { NikosReportResponse, ProofState, ProofStatusResponse } from "@nitpick/protocol";
import { useState } from "react";

export interface Z3CockpitPaneProps {
  readonly data: ProofStatusResponse;
  readonly nikos?: NikosReportResponse;
  readonly onRunObligations?: () => void;
  readonly onJumpToLine?: (line: number) => void;
}

function badgeClass(state: ProofState): string {
  switch (state) {
    case "discharged":
      return "npk-badge-ok";
    case "open":
      return "npk-badge-err";
    case "budget":
      return "npk-badge-warn";
    default:
      return "npk-badge-muted";
  }
}

export function Z3CockpitPane({ data, nikos, onRunObligations, onJumpToLine }: Z3CockpitPaneProps) {
  const [kindFilter, setKindFilter] = useState("all");
  const { total, discharged, open, budget } = data.elisionSummary;
  const pct = total > 0 ? Math.round((discharged / total) * 100) : 0;
  const filtered =
    kindFilter === "all"
      ? data.obligations
      : data.obligations.filter((o) => o.kind === kindFilter);

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <div>
          <span className="npk-pane-title">Z3 22-Kind Proof Cockpit</span>
          <span className="npk-badge npk-badge-ok">{pct}% elidable</span>
        </div>
        {onRunObligations ? (
          <button type="button" className="npk-btn npk-btn-primary" onClick={onRunObligations}>
            Run --obligations + Z3
          </button>
        ) : null}
      </div>

      <div className="npk-progress-wrap">
        <div className="npk-progress-bar" style={{ width: `${pct}%` }} />
      </div>
      <div className="npk-kpi-row">
        <span>Total: {total}</span>
        <span className="npk-text-ok">Discharged: {discharged}</span>
        <span className="npk-text-err">Open: {open}</span>
        <span className="npk-text-warn">Budget: {budget}</span>
      </div>

      <div className="npk-inline-row">
        <label className="npk-section-label" htmlFor="z3-kind-filter">
          Filter kind:
        </label>
        <select
          id="z3-kind-filter"
          className="npk-select"
          value={kindFilter}
          onChange={(e) => setKindFilter(e.target.value)}
        >
          <option value="all">all kinds ({total})</option>
          <option value="div-zero">div-zero</option>
          <option value="div-min">div-min</option>
          <option value="overflow">overflow</option>
          <option value="bounds">bounds</option>
          <option value="limit-subsume">limit-subsume</option>
          <option value="failsafe-post">failsafe-post</option>
          <option value="exhaustive">exhaustive</option>
        </select>
      </div>

      <table className="npk-table">
        <thead>
          <tr>
            <th>Site</th>
            <th>Kind</th>
            <th>State</th>
            <th>rlimit</th>
            <th>Witness</th>
          </tr>
        </thead>
        <tbody>
          {filtered.length === 0 ? (
            <tr>
              <td colSpan={5} className="npk-empty">
                No obligations loaded yet. Click &quot;Run --obligations + Z3&quot;.
              </td>
            </tr>
          ) : (
            filtered.map((ob) => (
              <tr key={ob.id}>
                <td>
                  <button
                    type="button"
                    className="npk-link-btn"
                    onClick={() => onJumpToLine?.(ob.line)}
                  >
                    {ob.symbol}:{ob.line}
                  </button>
                </td>
                <td className="npk-mono">{ob.kind}</td>
                <td>
                  <span className={`npk-badge ${badgeClass(ob.state)}`}>{ob.state}</span>
                </td>
                <td className="npk-mono">{ob.rlimitUsed ?? "-"}</td>
                <td className="npk-mono">
                  {ob.candidateCounterexample
                    ? Object.entries(ob.candidateCounterexample)
                        .map(([k, v]) => `${k}=${v}`)
                        .join(", ")
                    : "-"}
                </td>
              </tr>
            ))
          )}
        </tbody>
      </table>

      {nikos ? (
        <div className="npk-section">
          <div className="npk-section-label">
            NIKOS v2.4.0 SARIF ({nikos.domain}) · !dbg:{" "}
            {nikos.debugInfoPresent ? "present" : "absent"}
          </div>
          {nikos.findings.length === 0 ? (
            <div className="npk-empty">Zero NIKOS findings loaded.</div>
          ) : (
            nikos.findings.map((f, idx) => (
              <div key={`${f.code}-${idx}`} className="npk-sub">
                <span className="npk-badge npk-badge-warn">{f.code}</span> {f.message}
              </div>
            ))
          )}
        </div>
      ) : null}
    </div>
  );
}
