import type { LimitInferenceResponse } from "@nitpick/protocol";
import { useState } from "react";

export interface LimitStudioPaneProps {
  readonly data: LimitInferenceResponse;
  readonly onJumpToLine?: (line: number) => void;
}

export function parseSimpleLiteral(raw: string): bigint | null {
  const s = raw.trim().replace(/_/g, "");
  const literal = s.replace(/[iu](8|16|32|64|128|256|512|1024|2048|4096)$/, "");
  if (/^-?\d+$/.test(literal)) return BigInt(literal);
  if (/^\d[\da-fA-F]*hex$/.test(literal)) return BigInt("0x" + literal.slice(0, -3));
  if (/^[01]+bin$/.test(literal)) return BigInt("0b" + literal.slice(0, -3));
  if (/^[0-7]+oct$/.test(literal)) return BigInt("0o" + literal.slice(0, -3));
  return null;
}

export function evalClause(
  clause: string,
  val: bigint,
  rulesByName?: ReadonlyMap<string, readonly string[]>,
  visiting?: ReadonlySet<string>,
): boolean | null {
  const ref = /^\s*limit\s*<\s*([A-Za-z_]\w*)\s*>\s*$/.exec(clause);
  if (ref?.[1]) {
    const name = ref[1];
    const inner = rulesByName?.get(name);
    if (!inner || visiting?.has(name)) return null;
    const seen = new Set(visiting ?? []);
    seen.add(name);
    const checks = inner.map((cl) => evalClause(cl, val, rulesByName, seen));
    if (checks.includes(false)) return false;
    return checks.includes(null) ? null : true;
  }
  const mod = /^\s*\$\s*%\s*(\S+)\s*(==|!=)\s*(\S+)\s*$/.exec(clause);
  if (mod?.[1] && mod[3]) {
    const k = parseSimpleLiteral(mod[1]);
    const r = parseSimpleLiteral(mod[3]);
    if (k === null || r === null || k === 0n) return null;
    const rem = ((val % k) + k) % k;
    return mod[2] === "==" ? rem === r : rem !== r;
  }
  const match = /^\s*\$\s*(>=|<=|==|!=|>|<)\s*(\S+)\s*$/.exec(clause);
  if (!match?.[2]) return null;
  const bound = parseSimpleLiteral(match[2]);
  if (bound === null) return null;
  switch (match[1]) {
    case ">=":
      return val >= bound;
    case "<=":
      return val <= bound;
    case ">":
      return val > bound;
    case "<":
      return val < bound;
    case "==":
      return val === bound;
    case "!=":
      return val !== bound;
    default:
      return null;
  }
}

function evaluate(
  clauses: readonly string[],
  value: bigint | null,
  rulesByName: ReadonlyMap<string, readonly string[]>,
  selfName: string,
) {
  if (!clauses.length || value === null) return null;
  const checks = clauses.map((cl) => evalClause(cl, value, rulesByName, new Set([selfName])));
  if (checks.includes(false)) return false;
  return checks.includes(null) ? null : true;
}

export function LimitStudioPane({ data, onJumpToLine }: LimitStudioPaneProps) {
  const [sampleInput, setSampleInput] = useState("0i32");
  const sampleVal = parseSimpleLiteral(sampleInput);
  const rulesByName = new Map(data.rules.map((r) => [r.ruleName, r.clauses]));

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <span className="npk-pane-title">limit&lt;Rules&gt; & decreases Studio</span>
        <span className="npk-badge npk-badge-muted">{data.rules.length} rules</span>
      </div>

      <div className="npk-section">
        <div className="npk-section-label">
          Live Boundary Scratchpad (accepts 50i32, 0FFhexu8, 1010binu8)
        </div>
        <div className="npk-inline-row">
          <input
            type="text"
            className="npk-input npk-mono"
            aria-label="Sample literal to test against the rules"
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
            const passed = evaluate(r.clauses, sampleVal, rulesByName, r.ruleName);
            const zero = evaluate(r.clauses, 0n, rulesByName, r.ruleName);
            return (
              <div key={r.ruleName} className="npk-card">
                <div className="npk-card-title-row">
                  <span className="npk-mono">
                    Rules&lt;{r.targetType}&gt;:{r.ruleName}
                  </span>
                  <span
                    className={`npk-badge ${zero === null ? "npk-badge-muted" : zero ? "npk-badge-ok" : "npk-badge-warn"}`}
                  >
                    {zero === null
                      ? "VACANT-ZERO UNKNOWN"
                      : zero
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
                    <strong
                      className={
                        passed === null ? "npk-sub" : passed ? "npk-text-ok" : "npk-text-err"
                      }
                    >
                      {passed === null ? "UNSUPPORTED CLAUSE" : passed ? "PASS" : "LIMIT VIOLATED"}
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
          <div className="npk-section-label">Recursive call cycles</div>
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
