import type {
  BehaviorDifference,
  DualOptDiffResponse,
  OptLegOutcome,
  PackageGraphResponse,
} from "@nitpick/protocol";
import { useState } from "react";
import { ARGS_PLACEHOLDER, programArgs } from "./args.js";

/** Characters of the IR diff shown in the pane. */
const IR_PREVIEW_CHARS = 2400;

/** Says which `failsafe` arm a leg ended in, or nothing when that is not known. */
export function failsafeArmText(leg: OptLegOutcome): string | null {
  const arm = leg.trappedFailsafeError;
  if (!arm) return null;
  return arm === "*"
    ? `Exit ${leg.exitCode} is the failsafe catch-all arm (*).`
    : `Exit ${leg.exitCode} is the failsafe arm for ${arm}.`;
}

const DIFFERENCE_NAMES: Record<BehaviorDifference, string> = {
  exitCode: "exit code",
  stdout: "stdout",
  stderr: "stderr",
};

/** The first line two texts do not share, counted from one. */
export function firstDifferentLine(
  a: string,
  b: string,
): { readonly line: number; readonly a: string | null; readonly b: string | null } | null {
  const [left, right] = [a.split("\n"), b.split("\n")];
  for (let i = 0; i < Math.max(left.length, right.length); i += 1) {
    if (left[i] !== right[i]) return { line: i + 1, a: left[i] ?? null, b: right[i] ?? null };
  }
  return null;
}

/** Show the same columns on both sides, including the first difference. */
function excerpts(a: string | null, b: string | null): [string, string] {
  const left = Array.from(a ?? "");
  const right = Array.from(b ?? "");
  let column = 0;
  while (column < left.length && left[column] === right[column]) column++;
  const start = Math.max(0, column - 200);
  const excerpt = (line: string[]) =>
    (start ? "…" : "") +
    line.slice(start, start + 400).join("") +
    (line.length > start + 400 ? "…" : "");
  return [a === null ? "(ended)" : excerpt(left), b === null ? "(ended)" : excerpt(right)];
}

/** Where the outputs part ways, for each stream in which they do. */
function outputDifferences(diffOpt: DualOptDiffResponse) {
  return diffOpt.differsIn
    .filter((part): part is "stdout" | "stderr" => part !== "exitCode")
    .map((stream) => {
      const at = firstDifferentLine(diffOpt.legO0[stream], diffOpt.legO2[stream]);
      if (!at)
        return (
          <div className="npk-sub" key={stream}>
            {stream}: the parts shown are the same. The outputs differ after them, or in bytes that
            are not text.
          </div>
        );
      const [left, right] = excerpts(at.a, at.b);
      return (
        <div key={stream}>
          <div className="npk-section-label">
            {stream} first differs in line {at.line.toLocaleString("en-US")}
          </div>
          <pre className="npk-pre">
            <span className="npk-diff-del" style={{ display: "block" }}>
              -O0 {left}
            </span>
            <span className="npk-diff-add" style={{ display: "block" }}>
              -O2 {right}
            </span>
          </pre>
        </div>
      );
    });
}

function renderColorizedDiff(text: string) {
  return text.split("\n").map((line, i) => {
    const cls = line.startsWith("@@")
      ? "npk-diff-hunk"
      : line.startsWith("+") && !line.startsWith("+++")
        ? "npk-diff-add"
        : line.startsWith("-") && !line.startsWith("---")
          ? "npk-diff-del"
          : undefined;
    return (
      <span key={i} className={cls} style={{ display: "block" }}>
        {line}
      </span>
    );
  });
}

export interface DiffOptLocksPaneProps {
  readonly diffOpt?: DualOptDiffResponse | null;
  readonly packageGraph?: PackageGraphResponse;
  readonly onRunDualOpt?: (args: readonly string[]) => void;
  readonly busy?: boolean;
}

export function DiffOptLocksPane({
  diffOpt,
  packageGraph,
  onRunDualOpt,
  busy = false,
}: DiffOptLocksPaneProps) {
  const [wholeIr, setWholeIr] = useState(false);
  const [argsInput, setArgsInput] = useState("");
  const differing = (diffOpt?.differsIn ?? []).map((part) => DIFFERENCE_NAMES[part]);
  const showStderr = !!diffOpt?.legO0.stderr || !!diffOpt?.legO2.stderr;

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <div>
          <span className="npk-pane-title">Optimization comparison</span>
          {diffOpt ? (
            <span
              className={`npk-badge ${diffOpt.identicalBehavior ? "npk-badge-ok" : "npk-badge-err"}`}
            >
              {diffOpt.identicalBehavior ? "MATCH" : "DIVERGENCE"}
            </span>
          ) : null}
        </div>
        {onRunDualOpt ? (
          <button
            type="button"
            className="npk-btn npk-btn-primary"
            disabled={busy}
            onClick={() => onRunDualOpt(programArgs(argsInput))}
          >
            Run -O0 vs -O2
          </button>
        ) : null}
      </div>

      {onRunDualOpt ? (
        <div className="npk-inline-row">
          <input
            type="text"
            className="npk-input npk-mono"
            aria-label="Program arguments for -O0/-O2"
            value={argsInput}
            onChange={(e) => setArgsInput(e.target.value)}
            placeholder={ARGS_PLACEHOLDER}
          />
        </div>
      ) : null}

      {!diffOpt ? (
        <div className="npk-empty">
          Compare stdout, stderr and exit codes for the saved file at -O0 vs -O2. Each run starts in
          an empty folder of its own, with nothing to read on stdin.
        </div>
      ) : (
        <>
          {differing.length > 0 ? (
            <div className="npk-alert npk-alert-err">
              The two builds differ in {differing.join(", ")}.
            </div>
          ) : null}
          {outputDifferences(diffOpt)}

          <div className="npk-split-2">
            {[diffOpt.legO0, diffOpt.legO2].map((leg) => (
              <div className="npk-card" key={leg.optLabel}>
                <div className="npk-card-title">Leg {leg.optLabel}</div>
                <div className="npk-mono">exit: {leg.exitCode}</div>
                {failsafeArmText(leg) ? (
                  <div className="npk-sub" title="Read from the failsafe arms in the source">
                    {failsafeArmText(leg)}
                  </div>
                ) : null}
                <pre className="npk-pre">{leg.stdout || "(empty stdout)"}</pre>
                {showStderr ? (
                  <>
                    <div className="npk-section-label">stderr</div>
                    <pre className="npk-pre">{leg.stderr || "(empty stderr)"}</pre>
                  </>
                ) : null}
              </div>
            ))}
          </div>

          {diffOpt.irDiffUnified ? (
            <div className="npk-section">
              <div className="npk-section-label">Unified LLVM IR diff (preview)</div>
              <pre className="npk-pre npk-pre-tall">
                {renderColorizedDiff(
                  wholeIr
                    ? diffOpt.irDiffUnified
                    : diffOpt.irDiffUnified.slice(0, IR_PREVIEW_CHARS),
                )}
              </pre>
              {diffOpt.irDiffUnified.length > IR_PREVIEW_CHARS ? (
                <div className="npk-inline-row">
                  {!wholeIr ? (
                    <>
                      <span className="npk-sub">
                        Showing the first {IR_PREVIEW_CHARS.toLocaleString("en-US")} of{" "}
                        {diffOpt.irDiffUnified.length.toLocaleString("en-US")} characters.
                      </span>
                      <button type="button" className="npk-btn" onClick={() => setWholeIr(true)}>
                        Show the whole diff
                      </button>
                    </>
                  ) : (
                    <button type="button" className="npk-btn" onClick={() => setWholeIr(false)}>
                      Collapse diff
                    </button>
                  )}
                </div>
              ) : null}
            </div>
          ) : null}
        </>
      )}

      {packageGraph ? (
        <div className="npk-section">
          <div className="npk-section-label">
            Package Capability Rollup ({packageGraph.rootProject})
          </div>
          <div className="npk-chip-grid">
            <span
              className={`npk-chip ${packageGraph.capabilityRollup.usesWild ? "npk-chip-warn" : "npk-chip-ok"}`}
            >
              wild: {String(packageGraph.capabilityRollup.usesWild)}
            </span>
            <span
              className={`npk-chip ${packageGraph.capabilityRollup.usesWildx ? "npk-chip-err" : "npk-chip-ok"}`}
            >
              wildx: {String(packageGraph.capabilityRollup.usesWildx)}
            </span>
            <span className="npk-chip npk-chip-dim">
              locks: {packageGraph.capabilityRollup.lockLevelsUsed.join(", ") || "none"}
            </span>
          </div>
          {packageGraph.stubWarnings.map((w, idx) => (
            <div key={idx} className="npk-alert npk-alert-warn">
              {w.code}: {w.message}
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}
