import type { BorrowRangesResponse } from "@nitpick/protocol";

export interface BorrowSwimlanePaneProps {
  readonly data: BorrowRangesResponse;
  readonly functions?: readonly string[];
  readonly onSelectFunction?: (fnName: string) => void;
  readonly onJumpToLine?: (line: number) => void;
}

export function BorrowSwimlanePane({
  data,
  functions,
  onSelectFunction,
  onJumpToLine,
}: BorrowSwimlanePaneProps) {
  const minLine = data.claims.reduce((m, c) => Math.min(m, c.declLine), Infinity);
  const maxLine = data.claims.reduce((m, c) => Math.max(m, c.lexicalEndLine), 0);
  const spanTotal = Number.isFinite(minLine) && maxLine >= minLine ? Math.max(1, maxLine - minLine + 1) : 1;

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <div className="npk-inline-row">
          <span className="npk-pane-title">Borrows, Moves &amp; wild/wildx</span>
          {functions && functions.length > 1 && onSelectFunction ? (
            <select
              aria-label="Function for borrows"
              className="npk-select npk-mono"
              value={data.fnName}
              onChange={(e) => onSelectFunction(e.target.value)}
            >
              {functions.map((fn) => (
                <option key={fn} value={fn}>
                  fn: {fn}
                </option>
              ))}
            </select>
          ) : (
            <span className="npk-badge npk-badge-muted">fn: {data.fnName}</span>
          )}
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
          <div className="npk-empty">
            No borrows in <code className="npk-code">{data.fnName}</code>.
          </div>
        ) : (
          <div className="npk-swimlane-list">
            {data.claims.map((c) => {
              const isMut = c.sigil === "$$m";
              const conflict = c.conflictsWith.length > 0;
              const leftPct = Number.isFinite(minLine)
                ? ((c.declLine - minLine) / spanTotal) * 100
                : 0;
              const widthPct = Math.max(
                8,
                ((Math.max(c.declLine, c.lexicalEndLine) - c.declLine + 1) / spanTotal) * 100,
              );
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
                  <div className="npk-span-track" aria-hidden="true">
                    <div
                      className={`npk-span-bar ${conflict ? "npk-span-err" : isMut ? "npk-span-mut" : "npk-span-imm"}`}
                      style={{ left: `${leftPct}%`, width: `${Math.min(100 - leftPct, widthPct)}%` }}
                    />
                  </div>
                  <span className="npk-mono">
                    L{c.declLine}–L{c.lexicalEndLine}
                  </span>
                  <span className={`npk-badge ${conflict ? "npk-badge-err" : "npk-badge-muted"}`}>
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
              <th scope="col">Name</th>
              <th scope="col">Type</th>
              <th scope="col">Flags</th>
              <th scope="col">Init</th>
              <th scope="col">Moved</th>
            </tr>
          </thead>
          <tbody>
            {data.bindings.map((b) => (
              <tr key={b.name}>
                <th scope="row" className="npk-mono">
                  {b.name}
                </th>
                <td className="npk-mono">{b.typeName}</td>
                <td>
                  {b.isFixed ? <span className="npk-badge npk-badge-info">fixed</span> : null}{" "}
                  {b.isOwning ? <span className="npk-badge npk-badge-warn">owning</span> : null}
                </td>
                <td>
                  {b.initLine != null && onJumpToLine ? (
                    <button
                      type="button"
                      className="npk-link-btn"
                      onClick={() => onJumpToLine(b.initLine!)}
                    >
                      L{b.initLine}
                    </button>
                  ) : (
                    (b.initLine ?? "-")
                  )}
                </td>
                <td>
                  {b.movedAtLine != null && onJumpToLine ? (
                    <button
                      type="button"
                      className="npk-link-btn"
                      onClick={() => onJumpToLine(b.movedAtLine!)}
                    >
                      L{b.movedAtLine}
                    </button>
                  ) : (
                    (b.movedAtLine ?? "-")
                  )}
                </td>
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
            Potential WildLeak allocations at lines:{" "}
            <span className="npk-inline-row">
              {data.wildUnpairedAllocLines.map((ln) =>
                onJumpToLine ? (
                  <button
                    key={ln}
                    type="button"
                    className="npk-link-btn"
                    onClick={() => onJumpToLine(ln)}
                  >
                    L{ln}
                  </button>
                ) : (
                  <span key={ln}>{ln}</span>
                ),
              )}
            </span>
          </div>
        ) : null}
        {data.wildxViolations.map((w, idx) => (
          <div key={`${w.code}-${idx}`} className="npk-alert npk-alert-err">
            <button
              type="button"
              className="npk-link-btn"
              onClick={() => onJumpToLine?.(w.range.startLine)}
            >
              {w.code} (L{w.range.startLine})
            </button>{" "}
            {w.message}
          </div>
        ))}
      </div>
    </div>
  );
}
