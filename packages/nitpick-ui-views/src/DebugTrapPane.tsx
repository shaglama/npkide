import type { TrapErrorStep, TrapFrame, TrapReport } from "@nitpick/protocol";
import { useState } from "react";
import { ARGS_PLACEHOLDER, programArgs } from "./args.js";
import { type LiteralBase, NO_LITERAL, literalIn, parseSignedNitpickInt } from "./literals.js";

export interface DebugTrapPaneProps {
  readonly lldbDapAvailable?: boolean;
  readonly source?: string;
  readonly tracing?: boolean;
  readonly report?: TrapReport | { error: string } | null;
  readonly onRun?: (args: readonly string[]) => void;
  readonly onJumpToLine?: (line: number) => void;
  readonly onJumpToFile?: (relPath: string, line: number) => void;
}

/** The rows of the converter: one value as a literal of each base. */
export function literalRows(value: bigint): readonly (readonly [string, string])[] {
  const row = (label: string, base: LiteralBase) =>
    [label, literalIn(value, base) ?? NO_LITERAL] as const;
  return [
    row("Decimal", "decimal"),
    row("Hexadecimal", "hex"),
    row("Binary", "binary"),
    row("Octal", "octal"),
    row("Balanced ternary", "ternary"),
    row("Balanced nonary", "nonary"),
  ];
}

/** A file of the workspace, which the editor can open. */
const inWorkspace = (file: string | null | undefined): file is string =>
  !!file && !file.startsWith("/");

/** The error in words: its name, or its number when nothing here is called that. */
export function trapError(report: TrapReport): string {
  if (report.errorName) return report.errorName;
  return report.errorCode != null ? `error number ${report.errorCode}` : "an unknown error";
}

/** Where the program stopped, as `file:line`; empty when that is not known. */
export function trapPlace(report: TrapReport): string {
  const last = report.errorPath?.at(-1);
  return last && !report.omittedSteps ? `${last.file ?? last.module}:${last.line}` : "";
}

function errorStep(
  step: TrapErrorStep,
  index: number,
  onJumpToFile: ((relPath: string, line: number) => void) | undefined,
) {
  const { file, line } = step;
  const place = `${file ?? step.module}:${line}`;
  return (
    <div className="npk-inline-row npk-mono" key={index}>
      <span className="npk-sub">{index === 0 ? "raised" : "passed on"}</span>
      {inWorkspace(file) && onJumpToFile ? (
        <button type="button" className="npk-link-btn" onClick={() => onJumpToFile(file, line)}>
          {place}
        </button>
      ) : (
        <span>{place}</span>
      )}
      {step.source ? <span className="npk-sub">{step.source}</span> : null}
    </div>
  );
}

function frameRow(
  frame: TrapFrame,
  index: number,
  onJumpToLine: ((line: number) => void) | undefined,
  onJumpToFile: ((relPath: string, line: number) => void) | undefined,
) {
  const line = frame.declaredAtLine;
  const name = frame.module ? `${frame.module}.${frame.function}` : frame.function;
  const extFile = frame.declaredInFile;
  const extLine = frame.moduleLine;
  return (
    <div className="npk-inline-row npk-mono" key={index}>
      <span className="npk-sub">#{index}</span>
      {line && onJumpToLine ? (
        <button type="button" className="npk-link-btn" onClick={() => onJumpToLine(line)}>
          {name}:{line}
        </button>
      ) : inWorkspace(extFile) && extLine && onJumpToFile ? (
        <button
          type="button"
          className="npk-link-btn"
          onClick={() => onJumpToFile(extFile, extLine)}
        >
          {name} ({extFile}:{extLine})
        </button>
      ) : (
        <span>{name}</span>
      )}
    </div>
  );
}

export function DebugTrapPane({
  lldbDapAvailable = false,
  source,
  tracing,
  report,
  onRun,
  onJumpToLine,
  onJumpToFile,
}: DebugTrapPaneProps) {
  const [decInput, setDecInput] = useState("5");
  const [argsInput, setArgsInput] = useState("");
  // Any literal can go in, in any base: `-6`, `0FFhex`, `1T01t`, `0D4n`.
  const parsed = parseSignedNitpickInt(decInput.replace(/\s+/g, ""));

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <span className="npk-pane-title">First trap · {source || "Open a Nitpick file"}</span>
        {onRun && (
          <button
            className="npk-btn npk-btn-primary"
            type="button"
            disabled={!source || tracing}
            onClick={() => onRun(programArgs(argsInput))}
          >
            {tracing ? "Tracing…" : "Trace first trap"}
          </button>
        )}
      </div>
      {onRun ? (
        <div className="npk-inline-row">
          <input
            type="text"
            className="npk-input npk-mono"
            aria-label="Program arguments for trap trace"
            value={argsInput}
            onChange={(e) => setArgsInput(e.target.value)}
            placeholder={ARGS_PLACEHOLDER}
          />
        </div>
      ) : null}
      <div className="npk-sub">
        LLDB runs the saved program in the project folder and stops at the first trap. The
        error&apos;s own lines are exact; in the call chain, links point to function declarations.
      </div>
      {report &&
        ("error" in report ? (
          <div className="npk-alert npk-alert-err" role="alert">
            {report.error}
          </div>
        ) : report.trapped ? (
          <div className="npk-section">
            <div className="npk-alert npk-alert-err">
              Trapped with <code className="npk-code">{trapError(report)}</code>
              {report.signal ? ` (${report.signal})` : ""}
              {report.errorPath?.length ? "." : ". The runtime names no source line for it."}
            </div>
            {report.errorPath?.length ? (
              <>
                <div className="npk-section-label">
                  Lines the failure went through · first to last
                </div>
                {report.errorPath.map((step, index) => errorStep(step, index, onJumpToFile))}
                {(report.omittedSteps ?? 0) > 0 && (
                  <div className="npk-inline-row npk-sub">
                    … {report.omittedSteps!.toLocaleString("en-US")} more lines …
                  </div>
                )}
              </>
            ) : null}
            <div className="npk-section-label">Call chain · innermost first</div>
            {report.frames.length === 0 && <p>LLDB stopped without named Nitpick frames.</p>}
            {report.frames.map((frame, index) =>
              frameRow(frame, index, onJumpToLine, onJumpToFile),
            )}
            {(report.omittedFrames ?? 0) > 0 && (
              <>
                <div className="npk-inline-row npk-sub">
                  … {report.omittedFrames!.toLocaleString("en-US")} more frames …
                </div>
                {(report.outerFrames ?? []).map((frame, index) =>
                  frameRow(
                    frame,
                    report.frames.length + report.omittedFrames! + index,
                    onJumpToLine,
                    onJumpToFile,
                  ),
                )}
              </>
            )}
          </div>
        ) : (
          <div className="npk-card">No trap · exit {report.exitStatus}</div>
        ))}
      <details className="npk-sub">
        <summary>Debugger reference</summary>
        Trap symbol <code className="npk-code">npk_trap</code> · handler{" "}
        <code className="npk-code">npk_failsafe</code> · lldb-dap{" "}
        {lldbDapAvailable ? "found" : "unavailable"}. Source stepping needs compiler debug
        information.
      </details>

      <div className="npk-section">
        <div className="npk-section-label">One value as a literal of every base</div>
        <input
          type="text"
          className="npk-input npk-mono"
          aria-label="Integer literal to convert"
          value={decInput}
          onChange={(e) => setDecInput(e.target.value)}
          placeholder="A number in any base, e.g. 19, -6, 0FFhex, 1T01t or 0D4n"
        />
        {parsed !== null ? (
          <table className="npk-table">
            <tbody>
              {literalRows(parsed).map(([label, literal]) => (
                <tr key={label}>
                  <th scope="row">{label}</th>
                  <td className="npk-mono">{literal}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <span className="npk-sub">
            Enter an integer literal: digits, then hex, bin, oct, t or n for the base. A literal
            starts with a digit, so write 0FFhex and 0T10t.
          </span>
        )}
      </div>
    </div>
  );
}
