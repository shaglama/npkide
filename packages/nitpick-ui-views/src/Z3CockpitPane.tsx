import type { ProofObligationRow, ProofState, ProofStatusResponse } from "@nitpick/protocol";
import { useMemo, useState } from "react";

export interface Z3CockpitPaneProps {
  readonly data: ProofStatusResponse;
  readonly onRunObligations?: () => void;
  readonly onCancel?: () => void;
  readonly onRunTier2?: () => void;
  /** Opens the place a row is about. Not offered for code outside the workspace. */
  readonly onOpenSite?: (relPath: string, line: number) => void;
  readonly onGenerateRepro?: (row: ProofObligationRow) => void;
}

/** What needs the reader's attention comes first; what is settled, last. */
const RANK: Readonly<Record<ProofState, number>> = {
  open: 0,
  budget: 1,
  stale: 2,
  unencoded: 3,
  verifying: 4,
  queued: 5,
  discharged: 6,
  checker: 7,
};

/** Rows drawn at first, and added by each "Show more". A program can have
 * thousands, and drawing them all makes every progress update slow. */
const PAGE = 200;

/** `@"npk.lexer.next<int32>"` is the function `lexer.next<int32>`. */
export function functionName(symbol: string): string {
  if (symbol === "@npk_failsafe") return "failsafe";
  return symbol.replace(/^@"?(npk\.)?/, "").replace(/"$/, "");
}

function Site({ row, onOpen }: { row: ProofObligationRow; onOpen?: Z3CockpitPaneProps["onOpenSite"] }) {
  const { relPath, line } = row;
  const name = functionName(row.symbol);
  if (!relPath) {
    return <span title="Not in a file of this program">{name}</span>;
  }
  const place = `${relPath}:${line}`;
  return (
    <>
      <span title={row.symbol}>{name}</span>{" "}
      {onOpen && !relPath.startsWith("/") ? (
        <button type="button" className="npk-link-btn" onClick={() => onOpen(relPath, line)}>
          {place}
        </button>
      ) : (
        <span className="npk-mono">{place}</span>
      )}
    </>
  );
}

function witness(row: ProofObligationRow): string {
  if (row.candidateCounterexample) {
    return Object.entries(row.candidateCounterexample)
      .map(([name, value]) => `${name}=${value}`)
      .join(", ");
  }
  if (row.kind === "stack-depth" && row.state === "open") {
    return "The recursion states no decreases measure, or one of its calls is not proven to make it smaller.";
  }
  return "-";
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
  onOpenSite,
  onGenerateRepro,
}: Z3CockpitPaneProps) {
  const [kindFilter, setKindFilter] = useState("all");
  const [shown, setShown] = useState(PAGE);
  const { total, discharged, open, budget } = data.elisionSummary;
  const counts = useMemo(() => {
    const byState = new Map<ProofState, number>();
    for (const { state } of data.obligations) byState.set(state, (byState.get(state) ?? 0) + 1);
    return byState;
  }, [data.obligations]);
  const count = (state: ProofState) => counts.get(state) ?? 0;
  const kinds = useMemo(
    () => [...new Set(data.obligations.map((o) => o.kind))].sort(),
    [data.obligations],
  );
  const checkerCount = count("checker");
  const remaining = count("verifying") + count("queued");
  const resolved = discharged + checkerCount;
  // Never round an incomplete proof to a green 100%.
  const pct = total > 0 ? Math.floor((Math.min(total, resolved) / total) * 100) : 0;
  const allCleared =
    total > 0 && open === 0 && budget === 0 && remaining === 0 && pct === 100;
  const [stateFilter, setStateFilter] = useState("all");
  const filtered = useMemo(
    () =>
      data.obligations
        .filter(
          (o) =>
            (kindFilter === "all" || o.kind === kindFilter) &&
            (stateFilter === "all" ||
              (stateFilter === "unresolved"
                ? o.state !== "discharged" && o.state !== "checker"
                : o.state === stateFilter)),
        )
        .sort((a, b) => RANK[a.state] - RANK[b.state]),
    [data.obligations, kindFilter, stateFilter],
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
          {kinds.map((kind) => (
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
            filtered.slice(0, shown).map((ob) => (
              <tr key={ob.id}>
                <td>
                  <Site row={ob} {...(onOpenSite ? { onOpen: onOpenSite } : {})} />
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
                    <span>{witness(ob)}</span>
                    {ob.state === "open" && ob.kind !== "stack-depth" && onGenerateRepro ? (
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
      {filtered.length > shown ? (
        <div className="npk-inline-row">
          <span>
            Showing {shown} of {filtered.length}
          </span>
          <button type="button" className="npk-btn" onClick={() => setShown((n) => n + PAGE)}>
            Show more
          </button>
        </div>
      ) : null}
    </div>
  );
}
