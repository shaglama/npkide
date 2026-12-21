import type { ProofObligationRow, ProofState, ProofStatusResponse } from "@nitpick/protocol";
import { useState } from "react";

export interface Z3CockpitPaneProps {
  readonly data: ProofStatusResponse;
  readonly onRunObligations?: () => void;
  readonly onCancel?: () => void;
  readonly onRunTier2?: () => void;
  readonly onJumpToLine?: (line: number) => void;
  readonly onGenerateRepro?: (row: ProofObligationRow) => void;
}

function badgeClass(state: ProofState): string {
  switch (state) {
    case "discharged":
    case "checker":
      return "npk-badge-ok";
    case "open":
      return "npk-badge-err";
    case "budget":
    case "stale":
      return "npk-badge-warn";
    default:
      return "npk-badge-muted";
  }
}

export function Z3CockpitPane({
  data,
  onRunObligations,
  onRunTier2,
  onCancel,
  onJumpToLine,
  onGenerateRepro,
}: Z3CockpitPaneProps) {
  const [kindFilter, setKindFilter] = useState("all");
  const { total, discharged, open, budget } = data.elisionSummary;
  const count = (state: ProofState) => data.obligations.filter((o) => o.state === state).length;
  const checkerCount = count("checker");
  const remaining = count("verifying") + count("queued");
  const resolved = discharged + checkerCount;
  // Never round an incomplete proof to a green 100%.
  const pct = total > 0 ? Math.floor((Math.min(total, resolved) / total) * 100) : 0;
  const allCleared =
    total > 0 && open === 0 && budget === 0 && remaining === 0 && pct === 100;
  const [stateFilter, setStateFilter] = useState("all");
  const filtered = data.obligations.filter(
    (o) =>
      (kindFilter === "all" || o.kind === kindFilter) &&
      (stateFilter === "all" ||
        (stateFilter === "unresolved"
          ? o.state !== "discharged" && o.state !== "checker"
          : o.state === stateFilter)),
  );

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <div>
          <span className="npk-pane-title">Z3 proof obligations</span>
          <span
            className={`npk-badge ${total === 0 ? "npk-badge-muted" : allCleared ? "npk-badge-ok" : "npk-badge-warn"}`}
          >
            {pct}% discharged
          </span>
        </div>
        {remaining > 0 ? (
          <div className="npk-inline-row">
            <span role="status">{remaining} remaining</span>
            {onCancel && (
              <button type="button" className="npk-btn" onClick={onCancel}>
                Cancel verification
              </button>
            )}
          </div>
        ) : (
          <div className="npk-inline-row">
            {onRunObligations && (
              <button type="button" className="npk-btn" onClick={onRunObligations}>
                Run tier 1
              </button>
            )}
            {onRunTier2 && (
              <button type="button" className="npk-btn npk-btn-primary" onClick={onRunTier2}>
                Run tier 2
              </button>
            )}
          </div>
        )}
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
        <span title="Checked by the compiler without a solver query">
          Checker: {checkerCount}
        </span>
        <span title="The compiler could not produce a solver query">
          Unencoded: {count("unencoded")}
        </span>
      </div>

      <div className="npk-inline-row" style={{ flexWrap: "wrap" }}>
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
          {Array.from(new Set(data.obligations.map((o) => o.kind)))
            .sort()
            .map((kind) => (
              <option key={kind} value={kind}>
                {kind}
              </option>
            ))}
        </select>
        <label className="npk-section-label" htmlFor="z3-state-filter">
          State
        </label>
        <select
          id="z3-state-filter"
          className="npk-select"
          value={stateFilter}
          onChange={(e) => setStateFilter(e.target.value)}
        >
          <option value="all">All states</option>
          <option value="unresolved">Unresolved</option>
          {[
            "open",
            "budget",
            "stale",
            "checker",
            "unencoded",
            "discharged",
            "queued",
            "verifying",
          ].map((state) => (
            <option key={state} value={state}>
              {state}
            </option>
          ))}
        </select>
        <button
          type="button"
          className="npk-btn"
          aria-pressed={stateFilter === "unresolved"}
          onClick={() => setStateFilter((cur) => (cur === "unresolved" ? "all" : "unresolved"))}
        >
          Unresolved only
        </button>
      </div>

      <table className="npk-table">
        <thead>
          <tr>
            <th scope="col">Site</th>
            <th scope="col">Kind</th>
            <th scope="col">State</th>
            <th scope="col">Tier / Time</th>
            <th scope="col">Witness</th>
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
                <td className="npk-mono">
                  {ob.tier ? `T${ob.tier}` : "–"}
                  {ob.wallMs != null ? ` · ${ob.wallMs}ms` : ""}
                </td>
                <td className="npk-mono">
                  <div className="npk-inline-row" style={{ flexWrap: "wrap" }}>
                    <span>
                      {ob.candidateCounterexample
                        ? Object.entries(ob.candidateCounterexample)
                            .map(([k, v]) => `${k}=${v}`)
                            .join(", ")
                        : "-"}
                    </span>
                    {ob.state === "open" && onGenerateRepro ? (
                      <button
                        type="button"
                        className="npk-btn"
                        onClick={() => onGenerateRepro(ob)}
                      >
                        Repro
                      </button>
                    ) : null}
                  </div>
                </td>
              </tr>
            ))
          )}
        </tbody>
      </table>
    </div>
  );
}
