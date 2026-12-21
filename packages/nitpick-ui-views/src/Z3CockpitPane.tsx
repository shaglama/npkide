import type { ProofState, ProofStatusResponse } from "@nitpick/protocol";
import { useState } from "react";

export interface Z3CockpitPaneProps {
  readonly data: ProofStatusResponse;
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

export function Z3CockpitPane({ data, onRunObligations, onJumpToLine }: Z3CockpitPaneProps) {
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
          <span className="npk-pane-title">Z3 proof obligations</span>
          <span
            className={`npk-badge ${total === 0 ? "npk-badge-muted" : pct === 100 ? "npk-badge-ok" : "npk-badge-warn"}`}
          >
            {pct}% discharged
          </span>
        </div>
        {onRunObligations ? (
          <button type="button" className="npk-btn npk-btn-primary" onClick={onRunObligations}>
            Run --obligations + Z3
          </button>
        ) : null}
      </div>

      <div
        className="npk-progress-wrap"
        role="progressbar"
        aria-label="Obligations discharged"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={pct}
      >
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
          {Array.from(new Set(data.obligations.map(o => o.kind))).sort().map(kind => (
            <option key={kind} value={kind}>{kind}</option>
          ))}
        </select>
      </div>

      <table className="npk-table">
        <thead>
          <tr>
            <th>Site</th>
            <th>Kind</th>
            <th>State</th>
            <th>Tier</th>
            <th>Witness</th>
          </tr>
        </thead>
        <tbody>
          {filtered.length === 0 ? (
            <tr>
              <td colSpan={5} className="npk-empty">
                No matching obligations.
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
                <td className="npk-mono">{ob.tier || "–"}</td>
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
    </div>
  );
}
