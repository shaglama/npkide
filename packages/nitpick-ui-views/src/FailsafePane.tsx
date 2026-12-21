import type { FailsafePathsResponse } from "@nitpick/protocol";
import { CONDITIONAL_TRAP_ERRORS, UNCONDITIONAL_FLOOR_ERRORS } from "@nitpick/protocol";

export interface FailsafePaneProps {
  readonly data: FailsafePathsResponse;
  readonly onJumpToLine?: (line: number) => void;
  readonly onSyncMissingArms?: () => void;
}

export function FailsafePane({ data, onJumpToLine, onSyncMissingArms }: FailsafePaneProps) {
  const armMap = new Map(data.requiredArms.map((a) => [a.errorId, a]));
  const userArms = data.requiredArms.filter((a) => a.category === "user_error");

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <div>
          <span className="npk-pane-title">Failsafe Reachability (REACH-002)</span>
          <span className="npk-badge npk-badge-muted">
            {data.requiredArms.length} required · {data.missingArms.length} missing
          </span>
        </div>
        {onSyncMissingArms ? (
          <button
            type="button"
            className="npk-btn npk-btn-primary"
            disabled={data.missingArms.length === 0}
            onClick={onSyncMissingArms}
          >
            Sync Missing Arms ({data.missingArms.length})
          </button>
        ) : null}
      </div>

      {data.deferHazards.length > 0 ? (
        <div className="npk-alert npk-alert-warn">
          <strong>Trap-Bypassed Defer Hazards ({data.deferHazards.length})</strong>
          {data.deferHazards.map((h, idx) => (
            <div key={`${h.fnName}-${idx}`} className="npk-hazard-row">
              <button
                type="button"
                className="npk-link-btn"
                onClick={() => onJumpToLine?.(h.trapLine)}
              >
                {h.fnName}:{h.trapLine}
              </button>{" "}
              <code>{h.trapExpr}</code> — {h.warning} (defer line {h.deferLine})
            </div>
          ))}
        </div>
      ) : null}

      <div className="npk-section">
        <div className="npk-section-label">Unconditional Floor (6)</div>
        <div className="npk-chip-grid">
          {UNCONDITIONAL_FLOOR_ERRORS.map((err) => {
            const st = armMap.get(err);
            const covered = st?.coveredInPick ?? false;
            return (
              <span
                key={err}
                className={`npk-chip ${covered ? "npk-chip-ok" : "npk-chip-missing"}`}
              >
                {err} {st?.exitCode != null ? `(${st.exitCode})` : ""}
              </span>
            );
          })}
        </div>
      </div>

      <div className="npk-section">
        <div className="npk-section-label">Conditional Runtime Traps (16)</div>
        <div className="npk-chip-grid">
          {CONDITIONAL_TRAP_ERRORS.map((err) => {
            const st = armMap.get(err);
            const cls = !st
              ? "npk-chip-dim"
              : st.coveredInPick
                ? "npk-chip-ok"
                : "npk-chip-err";
            return (
              <span key={err} className={`npk-chip ${cls}`}>
                {err}
                {st?.exitCode != null ? ` (${st.exitCode})` : st && !st.coveredInPick ? " (MISSING)" : ""}
              </span>
            );
          })}
        </div>
      </div>

      {userArms.length > 0 ? (
        <div className="npk-section">
          <div className="npk-section-label">User & Module Errors ({userArms.length})</div>
          <div className="npk-chip-grid">
            {userArms.map((u) => (
              <span
                key={u.errorId}
                className={`npk-chip ${u.coveredInPick ? "npk-chip-ok" : "npk-chip-err"}`}
              >
                {u.errorId} {u.exitCode != null ? `(${u.exitCode})` : u.coveredInPick ? "" : "(MISSING)"}
              </span>
            ))}
          </div>
        </div>
      ) : null}

      <div className="npk-section">
        <div className="npk-section-label">Witness Call Chains</div>
        {data.witnessPaths.length === 0 ? (
          <div className="npk-empty">No witness trap paths recorded.</div>
        ) : (
          data.witnessPaths.map((chain) => (
            <div key={chain.errorId + "-" + chain.hops.map(h => h.line).join("-")} className="npk-card">
              <div className="npk-card-title">{chain.errorId}</div>
              <div className="npk-hops">
                {chain.hops.map((hop, idx) => (
                  <div key={`${hop.fnName}-${hop.line}-${idx}`} className="npk-hop-row">
                    <span className="npk-hop-arrow">{idx === 0 ? "●" : "↳"}</span>
                    <button
                      type="button"
                      className="npk-link-btn"
                      onClick={() => onJumpToLine?.(hop.line)}
                    >
                      {hop.fnName}:{hop.line}
                    </button>
                    <code className="npk-code-inline">{hop.expr}</code>
                    {hop.smtDischarged === true ? (
                      <span className="npk-badge npk-badge-ok">Z3 elidable</span>
                    ) : null}
                  </div>
                ))}
              </div>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
