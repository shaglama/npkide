import type { LimitInferenceResponse } from "@nitpick/protocol";
import { useState } from "react";

export interface SubsumptionOutcome {
  readonly subsumed: boolean;
  readonly counterexample: string | null;
}

export interface LimitStudioPaneProps {
  readonly data: LimitInferenceResponse;
  readonly onJumpToLine?: (line: number) => void;
  readonly onCheckSubsumption?: (
    subRule: string,
    superRule: string,
  ) => Promise<SubsumptionOutcome | null>;
}

function parseBalancedTernary(digits: string): bigint | null {
  if (!digits.length) return null;
  let acc = 0n;
  for (const ch of digits) {
    if (ch === "0") acc = acc * 3n;
    else if (ch === "1") acc = acc * 3n + 1n;
    else if (ch === "T" || ch === "t") acc = acc * 3n - 1n;
    else return null;
  }
  return acc;
}

function parseBalancedNonary(digits: string): bigint | null {
  if (!digits.length) return null;
  let acc = 0n;
  for (const ch of digits) {
    if (ch >= "0" && ch <= "4") acc = acc * 9n + BigInt(ch.charCodeAt(0) - 48);
    else if (ch >= "a" && ch <= "d") acc = acc * 9n - BigInt(ch.charCodeAt(0) - 96);
    else if (ch >= "A" && ch <= "D") acc = acc * 9n - BigInt(ch.charCodeAt(0) - 64);
    else return null;
  }
  return acc;
}

export function parseSimpleLiteral(raw: string): bigint | null {
  const trimmed = raw.trim().replace(/_/g, "");
  if (!trimmed) return null;
  const neg = trimmed.startsWith("-");
  const body = neg ? trimmed.slice(1) : trimmed;
  const literal = body.replace(/[iu](4096|2048|1024|512|256|128|64|32|16|8)$/, "");
  if (!literal) return null;
  let val: bigint | null = null;
  if (/^\d+$/.test(literal)) val = BigInt(literal);
  else if (/^\d[\da-fA-F]*hex$/.test(literal)) val = BigInt("0x" + literal.slice(0, -3));
  else if (/^[01]+bin$/.test(literal)) val = BigInt("0b" + literal.slice(0, -3));
  else if (/^[0-7]+oct$/.test(literal)) val = BigInt("0o" + literal.slice(0, -3));
  else if (/^[01][01Tt]*(?:tri|ter|t)$/.test(literal)) {
    const digits = literal.replace(/(?:tri|ter|t)$/, "");
    val = parseBalancedTernary(digits);
  } else if (/^[0-4][0-4A-Da-d]*(?:non|n)$/.test(literal)) {
    const digits = literal.replace(/(?:non|n)$/, "");
    val = parseBalancedNonary(digits);
  }
  if (val === null) return null;
  return neg ? -val : val;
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
    const rem = ((val % k) + k) % k;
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
            <div className="npk-sub">
              {subsumption.subsumed ? (
                <strong className="npk-text-ok">
                  SUBSUMED · every value in {effectiveSub} satisfies {effectiveSuper}
                </strong>
              ) : (
                <strong className="npk-text-err">
                  NOT SUBSUMED · counterexample{" "}
                  <code className="npk-code">{subsumption.counterexample ?? "unknown"}</code>
                </strong>
              )}
            </div>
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
            const localZero = evaluate(r.clauses, 0n, rulesByName, r.ruleName);
            const zero = localZero !== null ? localZero : r.includesVacantZero;
            return (
              <div key={r.ruleName} className="npk-card">
                <div className="npk-card-title-row">
                  <span className="npk-mono">
                    Rules&lt;{r.targetType}&gt;:{r.ruleName}
                  </span>
                  <span className={`npk-badge ${zero ? "npk-badge-ok" : "npk-badge-warn"}`}>
                    {zero ? "VACANT-ZERO SAFE" : "EXCLUDES 0 (NO STRUCT FIELD)"}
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
