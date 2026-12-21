import type { LimitInferenceResponse } from "@nitpick/protocol";
import { useState } from "react";

export interface LimitStudioPaneProps {
  readonly data: LimitInferenceResponse;
  readonly onJumpToLine?: (line: number) => void;
}

function parseSimpleLiteral(raw: string): number | null {
  const s = raw.trim().replace(/_/g, "");
  const m = /^(-?[0-9]+)(?:[iu](?:8|16|32|64|128))?$/.exec(s);
  if (m?.[1] !== undefined) {
    return Number(m[1]);
  }
  const h = /^([0-9][0-9A-Fa-f]*)hex(?:[iu](?:8|16|32|64))?$/.exec(s);
  if (h?.[1] !== undefined) {
    return Number.parseInt(h[1], 16);
  }
  const b = /^([01]+)bin(?:[iu](?:8|16|32|64))?$/.exec(s);
  if (b?.[1] !== undefined) {
    return Number.parseInt(b[1], 2);
  }
  return null;
}

function evalClause(clause: string, val: number): boolean {
  const c = clause.trim();
  const numMatch = /(-?[0-9]+)/.exec(c.replace(/\$/g, ""));
  if (numMatch?.[1] === undefined) return true;
  const bound = Number(numMatch[1]);
  if (c.includes(">=")) return val >= bound;
  if (c.includes("<=")) return val <= bound;
  if (c.includes(">")) return val > bound;
  if (c.includes("<")) return val < bound;
  if (c.includes("==")) return val === bound;
  if (c.includes("!=")) return val !== bound;
  return true;
}

export function LimitStudioPane({ data, onJumpToLine }: LimitStudioPaneProps) {
  const [sampleInput, setSampleInput] = useState("0i32");
  const sampleVal = parseSimpleLiteral(sampleInput);

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <span className="npk-pane-title">limit&lt;Rules&gt; & decreases Studio</span>
        <span className="npk-badge npk-badge-muted">{data.rules.length} rules</span>
      </div>

      <div className="npk-section">
        <div className="npk-section-label">Live Boundary Scratchpad (accepts 50i32, 0FFhexu8, 1010binu8)</div>
        <div className="npk-inline-row">
          <input
            type="text"
            className="npk-input npk-mono"
            value={sampleInput}
            onChange={(e) => setSampleInput(e.target.value)}
            placeholder="e.g. 0i32 or 0FFhexu8"
          />
          <span className="npk-badge npk-badge-info">
            parsed: {sampleVal !== null ? String(sampleVal) : "invalid literal"}
          </span>
        </div>
      </div>

      <div className="npk-section">
        <div className="npk-section-label">Declared Rules&lt;T&gt;</div>
        {data.rules.length === 0 ? (
          <div className="npk-empty">No `Rules&lt;T&gt;` declarations in active file.</div>
        ) : (
          data.rules.map((r) => {
            const passed =
              sampleVal !== null && r.clauses.every((cl) => evalClause(cl, sampleVal));
            return (
              <div key={r.ruleName} className="npk-card">
                <div className="npk-card-title-row">
                  <span className="npk-mono">
                    Rules&lt;{r.targetType}&gt;:{r.ruleName}
                  </span>
                  <span
                    className={`npk-badge ${r.includesVacantZero ? "npk-badge-ok" : "npk-badge-warn"}`}
                  >
                    {r.includesVacantZero
                      ? "VACANT-ZERO SAFE"
                      : "EXCLUDES 0 (NO STRUCT FIELD)"}
                  </span>
                </div>
                <div className="npk-mono npk-sub">
                  {r.intervalSummary} · {r.clauses.join(", ")}
                </div>
                {sampleVal !== null ? (
                  <div className="npk-sub">
                    Sample <code>{sampleInput}</code>:{" "}
                    <strong className={passed ? "npk-text-ok" : "npk-text-err"}>
                      {passed ? "PASS" : "LIMIT VIOLATED"}
                    </strong>
                  </div>
                ) : null}
              </div>
            );
          })
        )}
      </div>

      {[
        ...data.vacantZeroStructViolations,
        ...data.addressTakenViolations,
        ...data.unboundedOrMissingDecreases,
      ].map((d, idx) => (
        <div key={`${d.code}-${idx}`} className="npk-alert npk-alert-err">
          <button
            type="button"
            className="npk-link-btn"
            onClick={() => onJumpToLine?.(d.range.startLine)}
          >
            {d.code} (L{d.range.startLine})
          </button>{" "}
          {d.message}
        </div>
      ))}

      {data.recursiveSccs.length > 0 ? (
        <div className="npk-section">
          <div className="npk-section-label">Recursive Tarjan SCCs</div>
          {data.recursiveSccs.map((scc, idx) => (
            <div key={idx} className="npk-chip npk-chip-warn">
              {scc.join(" ↔ ")}
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}
