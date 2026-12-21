import type { TrapReport } from "@nitpick/protocol";
import { useState } from "react";

export interface DebugTrapPaneProps {
  readonly lldbDapAvailable?: boolean;
  readonly source?: string;
  readonly tracing?: boolean;
  readonly report?: TrapReport | { error: string } | null;
  readonly onRun?: () => void;
  readonly onJumpToLine?: (line: number) => void;
}

function toBalancedTernary(num: number): string {
  if (!Number.isFinite(num) || num === 0) return "0tri";
  let n = Math.trunc(num);
  const digits: string[] = [];
  while (n !== 0) {
    let rem = ((n % 3) + 3) % 3;
    n = Math.floor(n / 3);
    if (rem === 2) {
      rem = -1;
      n += 1;
    }
    digits.push(rem === 1 ? "1" : rem === -1 ? "T" : "0");
  }
  return `${digits.reverse().join("")}tri`;
}

export function DebugTrapPane({
  lldbDapAvailable = false, source, tracing, report, onRun, onJumpToLine,
}: DebugTrapPaneProps) {
  const [decInput, setDecInput] = useState("5");
  const parsed = Number.parseInt(decInput, 10);
  const valid = /^[+-]?\d+$/.test(decInput.trim()) && parsed >= -2147483648 && parsed <= 2147483647;

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <span className="npk-pane-title">First trap · {source || "Open a Nitpick file"}</span>
        {onRun && (
          <button className="npk-btn npk-btn-primary" type="button" disabled={!source || tracing} onClick={onRun}>
            {tracing ? "Tracing…" : "Trace first trap"}
          </button>
        )}
      </div>
      <div className="npk-sub">
        LLDB runs the saved program without arguments and stops at the first trap.
        Links point to function declarations in the entry file.
      </div>
      {report && ("error" in report ? (
        <div className="npk-alert npk-alert-err" role="alert">{report.error}</div>
      ) : report.trapped ? (
        <div className="npk-section">
          <div className="npk-section-label">Call chain · innermost first</div>
          {report.frames.length === 0 && <p>LLDB stopped without named Nitpick frames.</p>}
          {report.frames.map((frame, index) => {
            const line = frame.declaredAtLine;
            const name = frame.module ? `${frame.module}.${frame.function}` : frame.function;
            return (
              <div className="npk-inline-row npk-mono" key={index}>
                <span className="npk-sub">#{index}</span>
                {line && onJumpToLine ? (
                  <button type="button" className="npk-link-btn" onClick={() => onJumpToLine(line)}>
                    {name}:{line}
                  </button>
                ) : <span>{name}</span>}
              </div>
            );
          })}
        </div>
      ) : (
        <div className="npk-card">No trap · exit {report.exitStatus}</div>
      ))}
      <details className="npk-sub">
        <summary>Debugger reference</summary>
        Trap symbol <code>npk_trap</code> · handler <code>npk_failsafe</code> ·
        {" "}lldb-dap {lldbDapAvailable ? "found" : "unavailable"}.
        Source stepping needs compiler debug information.
      </details>

      <div className="npk-section">
        <div className="npk-section-label">Nitpick literals and balanced ternary</div>
        <input
          type="text"
          className="npk-input npk-mono"
          aria-label="Decimal integer to convert"
          value={decInput}
          onChange={(e) => setDecInput(e.target.value)}
          placeholder="Enter decimal integer (e.g. 5 or -6 or 255)"
        />
        {valid ? (
          <table className="npk-table">
            <tbody>
              <tr>
                <td>Decimal</td>
                <td className="npk-mono">{parsed}i32</td>
              </tr>
              <tr>
                <td>Hex suffix</td>
                <td className="npk-mono">
                  {parsed >= 0 ? `0${parsed.toString(16).toUpperCase()}hexu32` : "signed"}
                </td>
              </tr>
              <tr>
                <td>Binary suffix</td>
                <td className="npk-mono">
                  {parsed >= 0 ? `${parsed.toString(2)}binu32` : "signed"}
                </td>
              </tr>
              <tr>
                <td>Octal suffix</td>
                <td className="npk-mono">
                  {parsed >= 0 ? `${parsed.toString(8)}octu32` : "signed"}
                </td>
              </tr>
              <tr>
                <td>Balanced Ternary</td>
                <td className="npk-mono">{toBalancedTernary(parsed)}</td>
              </tr>
            </tbody>
          </table>
        ) : <span role="alert">Enter a signed 32-bit decimal integer.</span>}
      </div>
    </div>
  );
}
