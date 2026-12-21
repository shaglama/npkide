import type { BorrowRangesResponse } from "@nitpick/protocol";

export interface BorrowSwimlanePaneProps {
  readonly data: BorrowRangesResponse;
  readonly onJumpToLine?: (line: number) => void;
}

export function BorrowSwimlanePane({ data, onJumpToLine }: BorrowSwimlanePaneProps) {
  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <div>
          <span className="npk-pane-title">Borrows, Moves & wild/wildx</span>
          <span className="npk-badge npk-badge-muted">fn: {data.fnName}</span>
        </div>
        <span className="npk-badge npk-badge-info">{data.claims.length} claims</span>
      </div>

      {data.escapeViolations.length > 0 ? (
        <div className="npk-alert npk-alert-err">
          <strong>Borrow / Escape Violations ({data.escapeViolations.length})</strong>
          {data.escapeViolations.map((v, idx) => (
            <div key={`${v.code}-${idx}`} className="npk-hazard-row">
              <button
                type="button"
                className="npk-link-btn"
                onClick={() => onJumpToLine?.(v.range.startLine)}
              >
                {v.code} (L{v.range.startLine})
              </button>{" "}
              {v.message}
            </div>
          ))}
        </div>
      ) : null}

      <div className="npk-section">
        <div className="npk-section-label">Lexical Second-Class Claims ($$i / $$m / @)</div>
        {data.claims.length === 0 ? (
          <div className="npk-empty">No borrows in `{data.fnName}`.</div>
        ) : (
          <div className="npk-swimlane-list">
            {data.claims.map((c) => {
              const isMut = c.sigil === "$$m";
              const conflict = c.conflictsWith.length > 0;
              return (
                <div
                  key={c.claimId}
                  className={`npk-swimlane-row ${conflict ? "npk-swimlane-err" : isMut ? "npk-swimlane-mut" : "npk-swimlane-imm"}`}
                >
                  <button
                    type="button"
                    className="npk-link-btn"
                    onClick={() => onJumpToLine?.(c.declLine)}
                  >
                    {c.sigil} {c.binding}
                  </button>
                  <span className="npk-mono">
                    L{c.declLine}–L{c.lexicalEndLine}
                  </span>
                  <span className="npk-badge npk-badge-muted">
                    {conflict ? `conflict: ${c.conflictsWith.join(", ")}` : "ok"}
                  </span>
                </div>
              );
            })}
          </div>
        )}
      </div>

      <div className="npk-section">
        <div className="npk-section-label">Binding Lifecycle (fixed / owning / moved)</div>
        <table className="npk-table">
          <thead>
            <tr>
              <th>Name</th>
              <th>Type</th>
              <th>Flags</th>
              <th>Init</th>
              <th>Moved</th>
            </tr>
          </thead>
          <tbody>
            {data.bindings.map((b) => (
              <tr key={b.name}>
                <td className="npk-mono">{b.name}</td>
                <td className="npk-mono">{b.typeName}</td>
                <td>
                  {b.isFixed ? <span className="npk-badge npk-badge-info">fixed</span> : null}{" "}
                  {b.isOwning ? <span className="npk-badge npk-badge-warn">owning</span> : null}
                </td>
                <td>{b.initLine ?? "-"}</td>
                <td>{b.movedAtLine ?? "-"}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>

      <div className="npk-section">
        <div className="npk-section-label">wildx W^X One-Way State Machine</div>
        <div className="npk-state-flow">
          <span className="npk-chip npk-chip-dim">ALLOCATED_RW</span>
          <span className="npk-hop-arrow">→</span>
          <span className="npk-chip npk-chip-ok">SEALED_RX</span>
          <span className="npk-hop-arrow">→</span>
          <span className="npk-chip npk-chip-muted">FREED</span>
        </div>
        {data.wildUnpairedAllocLines.length > 0 ? (
          <div className="npk-alert npk-alert-warn">
            Potential WildLeak allocations at lines: {data.wildUnpairedAllocLines.join(", ")}
          </div>
        ) : null}
        {data.wildxViolations.map((w, idx) => (
          <div key={`${w.code}-${idx}`} className="npk-alert npk-alert-err">
            {w.code} (L{w.range.startLine}): {w.message}
          </div>
        ))}
      </div>
    </div>
  );
}
