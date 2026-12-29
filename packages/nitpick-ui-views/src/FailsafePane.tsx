import type { FailsafePathsResponse } from "@nitpick/protocol";
import { CONDITIONAL_TRAP_ERRORS, UNCONDITIONAL_FLOOR_ERRORS } from "@nitpick/protocol";

export interface FailsafePaneProps {
  readonly data: FailsafePathsResponse;
  readonly onJumpToLine?: (line: number) => void;
  readonly onJumpToFile?: (relPath: string, line: number) => void;
  readonly onSyncMissingArms?: () => void;
}

function uriToRelHint(uri: string): string | undefined {
  if (!uri) return undefined;
  return uri.startsWith("file:///") ? uri.slice("file:///".length) : uri;
}

export function FailsafePane({
  data,
  onJumpToLine,
  onJumpToFile,
  onSyncMissingArms,
}: FailsafePaneProps) {
  const armMap = new Map(data.requiredArms.map((a) => [a.errorId, a]));
  const missing = new Set(data.missingArms);
  // A module without `main` leaves its errors to the programs that use it.
  const isModule = data.requiredArms.length > 0 && !data.requiredArms.some((a) => a.coveredInPick || missing.has(a.errorId));
  const userArms = data.requiredArms.filter((a) => a.category === "user_error");

  const jumpHop = (uri: string, line: number) => {
    if (onJumpToFile && uri && uri !== data.failsafeSpan.uri) {
      const target = uriToRelHint(uri);
      if (target) {
        onJumpToFile(target, line);
        return;
      }
    }
    onJumpToLine?.(line);
  };

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <div>
          <span className="npk-pane-title">Failsafe Reachability (REACH-002)</span>
          <span className="npk-badge npk-badge-muted">
            {data.requiredArms.length} required · {data.missingArms.length} missing
            {data.deadArms.length > 0 ? ` · ${data.deadArms.length} dead` : ""}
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

      {isModule ? (
        <div className="npk-alert">
          This file has no <code className="npk-code">main</code>, so it needs no{" "}
          <code className="npk-code">failsafe</code>. A program that uses it must name these errors
          in its own.
        </div>
      ) : null}

      {data.deferHazards.length > 0 ? (
        <div className="npk-alert npk-alert-warn">
          <strong>Trap-Bypassed Defer Hazards ({data.deferHazards.length})</strong>
          {data.deferHazards.map((h, idx) => (
            <div key={`${h.fnName}-${h.trapLine}-${idx}`} className="npk-hazard-row">
              <button
                type="button"
                className="npk-link-btn"
                onClick={() => jumpHop(h.uri, h.trapLine)}
              >
                {h.fnName}:{h.trapLine}
              </button>{" "}
              <code className="npk-code">{h.trapExpr}</code> — {h.warning} (
              <button
                type="button"
                className="npk-link-btn"
                onClick={() => jumpHop(h.uri, h.deferLine)}
              >
                defer line {h.deferLine}
              </button>
              )
            </div>
          ))}
        </div>
      ) : null}

      <div className="npk-section">
        <div className="npk-section-label">Unconditional Floor (6)</div>
        <div className="npk-chip-grid">
          {UNCONDITIONAL_FLOOR_ERRORS.map((err) => {
            const st = armMap.get(err);
            const cls = st?.coveredInPick
              ? "npk-chip-ok"
              : isModule
                ? "npk-chip-dim"
                : "npk-chip-missing";
            return (
              <span key={err} className={`npk-chip ${cls}`}>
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
                : missing.has(err)
                  ? "npk-chip-err"
                  : "npk-chip-warn";
            return (
              <span key={err} className={`npk-chip ${cls}`}>
                {err}
                {st?.exitCode != null
                  ? ` (${st.exitCode})`
                  : missing.has(err)
                    ? " (MISSING)"
                    : ""}
              </span>
            );
          })}
        </div>
      </div>

      {userArms.length > 0 ? (
        <div className="npk-section">
          <div className="npk-section-label">User &amp; Module Errors ({userArms.length})</div>
          <div className="npk-chip-grid">
            {userArms.map((u) => (
              <span
                key={u.errorId}
                className={`npk-chip ${
                  u.coveredInPick
                    ? "npk-chip-ok"
                    : missing.has(u.errorId)
                      ? "npk-chip-err"
                      : "npk-chip-warn"
                }`}
              >
                {u.errorId}{" "}
                {u.exitCode != null
                  ? `(${u.exitCode})`
                  : missing.has(u.errorId)
                    ? "(MISSING)"
                    : ""}
              </span>
            ))}
          </div>
        </div>
      ) : null}

      {data.deadArms.length > 0 ? (
        <div className="npk-section">
          <div className="npk-section-label">
            Unreachable / Dead Arms ({data.deadArms.length})
          </div>
          <div className="npk-chip-grid">
            {data.deadArms.map((arm) => (
              <span
                key={arm}
                className="npk-chip npk-chip-warn"
                title="Listed in failsafe pick, but no reachable trap emits this error"
              >
                {arm} (dead)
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
          data.witnessPaths.map((chain, cIdx) => (
            <div
              key={`${chain.errorId}-${chain.hops.map((h) => h.line).join("-")}-${cIdx}`}
              className="npk-card"
            >
              <div className="npk-card-title">{chain.errorId}</div>
              <div className="npk-hops">
                {chain.hops.map((hop, idx) => (
                  <div key={`${hop.fnName}-${hop.line}-${idx}`} className="npk-hop-row">
                    <span className="npk-hop-arrow">{idx === 0 ? "●" : "↳"}</span>
                    <button
                      type="button"
                      className="npk-link-btn"
                      onClick={() => jumpHop(hop.uri, hop.line)}
                    >
                      {hop.fnName}:{hop.line}
                    </button>
                    <code className="npk-code-inline">{hop.expr}</code>
                    {hop.smtDischarged === true ? (
                      <span
                        className="npk-badge npk-badge-ok"
                        title="Z3 proved that this never divides by zero"
                      >
                        Proven safe
                      </span>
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
