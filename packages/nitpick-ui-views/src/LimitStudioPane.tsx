import type { LimitInferenceResponse } from "@nitpick/protocol";
import { useState } from "react";
import { parseSignedNitpickInt } from "./literals.js";

/** A proof, a counterexample, or the reason there is neither. */
export type SubsumptionOutcome =
  | { readonly subsumed: boolean; readonly counterexample: string | null }
  | { readonly undecided: string };

export function SubsumptionResult({
  subRule,
  superRule,
  outcome,
}: {
  readonly subRule: string;
  readonly superRule: string;
  readonly outcome: SubsumptionOutcome;
}) {
  return (
    <div className="npk-sub" role="status">
      {"undecided" in outcome ? (
        <>
          <strong>NO ANSWER</strong> · {outcome.undecided}
        </>
      ) : outcome.subsumed ? (
        <strong className="npk-text-ok">
          SUBSUMED · every value in {subRule} satisfies {superRule}
        </strong>
      ) : (
        <strong className="npk-text-err">
          NOT SUBSUMED · counterexample{" "}
          <code className="npk-code">{outcome.counterexample ?? "unknown"}</code>
        </strong>
      )}
    </div>
  );
}

export interface LimitStudioPaneProps {
  readonly data: LimitInferenceResponse;
  readonly onJumpToLine?: (line: number) => void;
  readonly onCheckSubsumption?: (
    subRule: string,
    superRule: string,
  ) => Promise<SubsumptionOutcome | null>;
}

/** A number as a rule or a sample writes it: a Nitpick integer literal in
 *  any base, with an optional minus sign. */
export function parseSimpleLiteral(raw: string): bigint | null {
  return parseSignedNitpickInt(raw.replace(/\s+/g, ""));
}

function compareOp(op: string, lhs: bigint, rhs: bigint): boolean | null {
  switch (op) {
    case ">=":
      return lhs >= rhs;
    case "<=":
      return lhs <= rhs;
    case ">":
      return lhs > rhs;
    case "<":
      return lhs < rhs;
    case "==":
      return lhs === rhs;
    case "!=":
      return lhs !== rhs;
    default:
      return null;
  }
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
    // Nitpick's `%` keeps the dividend's sign, as BigInt's does: -7 % 2 is -1.
    const rem = val % k;
    return mod[2] === "==" ? rem === r : rem !== r;
  }
  const match = /^\s*\$\s*(>=|<=|==|!=|>|<)\s*(\S+)\s*$/.exec(clause);
  if (match?.[1] && match[2]) {
    const bound = parseSimpleLiteral(match[2]);
    if (bound === null) return null;
    return compareOp(match[1], val, bound);
  }
  const rev = /^\s*(\S+)\s*(>=|<=|==|!=|>|<)\s*\$\s*$/.exec(clause);
  if (rev?.[1] && rev[2]) {
    const bound = parseSimpleLiteral(rev[1]);
    if (bound === null) return null;
    return compareOp(rev[2], bound, val);
  }
  return null;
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

export function LimitStudioPane({
  data,
  onJumpToLine,
  onCheckSubsumption,
}: LimitStudioPaneProps) {
  const [sampleInput, setSampleInput] = useState("0i32");
  const [subRule, setSubRule] = useState(data.rules[0]?.ruleName ?? "");
  const [superRule, setSuperRule] = useState(data.rules[1]?.ruleName ?? data.rules[0]?.ruleName ?? "");
  const [subsumption, setSubsumption] = useState<SubsumptionOutcome | null>(null);
  const [checkingSub, setCheckingSub] = useState(false);

  const sampleVal = parseSimpleLiteral(sampleInput);
  const rulesByName = new Map(data.rules.map((r) => [r.ruleName, r.clauses]));
  const effectiveSub = rulesByName.has(subRule) ? subRule : (data.rules[0]?.ruleName ?? "");
  const effectiveSuper = rulesByName.has(superRule)
    ? superRule
    : (data.rules[1]?.ruleName ?? data.rules[0]?.ruleName ?? "");

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <span className="npk-pane-title">limit&lt;Rules&gt; &amp; decreases Studio</span>
        <span className="npk-badge npk-badge-muted">{data.rules.length} rules</span>
      </div>

      <div className="npk-section">
        <div className="npk-section-label">
          Live Boundary Scratchpad (50i32, 0FFhexu8, 1010binu8, 1T0tri, 1Anon)
        </div>
        <div className="npk-inline-row">
          <input
            type="text"
            className="npk-input npk-mono"
            aria-label="Sample literal to test against the rules"
            value={sampleInput}
            onChange={(e) => setSampleInput(e.target.value)}
            placeholder="e.g. 0i32, 0FFhexu8, 1T0tri, 0Bnon"
          />
          <span className="npk-badge npk-badge-info">
            parsed: {sampleVal !== null ? String(sampleVal) : "invalid literal"}
          </span>
        </div>
      </div>

      {data.rules.length >= 2 && onCheckSubsumption ? (
        <div className="npk-card">
          <div className="npk-section-label">Rule Subsumption Check (sub ⊆ super)</div>
          <div className="npk-inline-row" style={{ flexWrap: "wrap" }}>
            <select
              aria-label="Sub rule"
              className="npk-select npk-mono"
              value={effectiveSub}
              onChange={(e) => {
                setSubRule(e.target.value);
                setSubsumption(null);
              }}
            >
              {data.rules.map((r) => (
                <option key={r.ruleName} value={r.ruleName}>
                  {r.ruleName}
                </option>
              ))}
            </select>
            <span>⊆</span>
            <select
              aria-label="Super rule"
              className="npk-select npk-mono"
              value={effectiveSuper}
              onChange={(e) => {
                setSuperRule(e.target.value);
                setSubsumption(null);
              }}
            >
              {data.rules.map((r) => (
                <option key={r.ruleName} value={r.ruleName}>
                  {r.ruleName}
                </option>
              ))}
            </select>
            <button
              type="button"
              className="npk-btn"
              disabled={checkingSub || !effectiveSub || !effectiveSuper}
              onClick={async () => {
                setCheckingSub(true);
                try {
                  setSubsumption(await onCheckSubsumption(effectiveSub, effectiveSuper));
                } finally {
                  setCheckingSub(false);
                }
              }}
            >
              {checkingSub ? "Checking…" : "Check subsumption"}
            </button>
          </div>
          {subsumption ? (
            <SubsumptionResult subRule={effectiveSub} superRule={effectiveSuper} outcome={subsumption} />
          ) : null}
        </div>
      ) : null}

      <div className="npk-section">
        <div className="npk-section-label">Declared Rules&lt;T&gt;</div>
        {data.rules.length === 0 ? (
          <div className="npk-empty">
            No <code className="npk-code">Rules&lt;T&gt;</code> declarations in active file.
          </div>
        ) : (
          data.rules.map((r) => {
            const passed = evaluate(r.clauses, sampleVal, rulesByName, r.ruleName);
            const zero = r.includesVacantZero;
            return (
              <div key={r.ruleName} className="npk-card">
                <div className="npk-card-title-row">
                  <span className="npk-mono">
                    Rules&lt;{r.targetType}&gt;:{r.ruleName}
                  </span>
                  <span
                    className={`npk-badge ${
                      zero === null ? "npk-badge-muted" : zero ? "npk-badge-ok" : "npk-badge-warn"
                    }`}
                    title={
                      zero === null
                        ? "This pane cannot read one of the clauses. The compiler checks each struct field with this rule."
                        : "A struct field starts as zero, so the compiler refuses a rule on it that zero breaks"
                    }
                  >
                    {zero === null
                      ? "VACANT-ZERO NOT CHECKED"
                      : zero
                        ? "VACANT-ZERO SAFE"
                        : "NO STRUCT FIELD"}
                  </span>
                </div>
                <div className="npk-mono npk-sub">
                  {r.intervalSummary} · {r.clauses.join(", ")}
                </div>
                {sampleVal !== null ? (
                  <div className="npk-sub">
                    Sample <code className="npk-code">{sampleInput}</code>:{" "}
                    <strong
                      className={
                        passed === null ? "npk-sub" : passed ? "npk-text-ok" : "npk-text-err"
                      }
                    >
                      {passed === null
                        ? "UNSUPPORTED CLAUSE"
                        : passed
                          ? "PASS"
                          : "LIMIT VIOLATED"}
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
