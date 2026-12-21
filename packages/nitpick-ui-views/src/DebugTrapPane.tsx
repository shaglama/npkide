import type { TrapFrame, TrapReport } from "@nitpick/protocol";
import { useState } from "react";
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
      ) : extFile && extLine && onJumpToFile ? (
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
            onClick={() =>
              onRun(
                argsInput
                  .trim()
                  .split(/\s+/)
                  .filter(Boolean),
              )
            }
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
            placeholder="Optional program arguments (space-separated)"
          />
        </div>
      ) : null}
      <div className="npk-sub">
        LLDB runs the saved program and stops at the first trap. Links point to function
        declarations in the entry file.
      </div>
      {report &&
        ("error" in report ? (
          <div className="npk-alert npk-alert-err" role="alert">
            {report.error}
          </div>
        ) : report.trapped ? (
          <div className="npk-section">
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
