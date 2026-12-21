import type { TrapReport } from "@nitpick/protocol";
import { useState } from "react";

export interface DebugTrapPaneProps {
  readonly lldbDapAvailable?: boolean;
  readonly source?: string;
  readonly tracing?: boolean;
  readonly report?: TrapReport | { error: string } | null;
  readonly onRun?: (args: readonly string[]) => void;
  readonly onJumpToLine?: (line: number) => void;
  readonly onJumpToFile?: (relPath: string, line: number) => void;
}

const I64_MIN = -(1n << 63n);
const I64_MAX = (1n << 63n) - 1n;

export function toBalancedTernary(num: bigint): string {
  if (num === 0n) return "0tri";
  let n = num;
  const digits: string[] = [];
  while (n !== 0n) {
    let rem = ((n % 3n) + 3n) % 3n;
    n = (n - rem) / 3n;
    if (rem === 2n) {
      rem = -1n;
      n += 1n;
    }
    digits.push(rem === 1n ? "1" : rem === -1n ? "T" : "0");
  }
  const s = digits.reverse().join("");
  return s.startsWith("T") ? `0${s}tri` : `${s}tri`;
}

export function toBalancedNonary(num: bigint): string {
  if (num === 0n) return "0non";
  let n = num;
  const digits: string[] = [];
  while (n !== 0n) {
    let rem = ((n % 9n) + 9n) % 9n;
    n = (n - rem) / 9n;
    if (rem > 4n) {
      rem -= 9n;
      n += 1n;
    }
    if (rem >= 0n) digits.push(String(rem));
    else if (rem === -1n) digits.push("A");
    else if (rem === -2n) digits.push("B");
    else if (rem === -3n) digits.push("C");
    else digits.push("D");
  }
  const s = digits.reverse().join("");
  return /^[A-D]/.test(s) ? `0${s}non` : `${s}non`;
}

function formatHexLiteral(n: bigint): string {
  const hex = n.toString(16).toUpperCase();
  const sfx = n <= 0xffffffffn ? "hexu32" : "hexu64";
  return /^[A-F]/.test(hex) ? `0${hex}${sfx}` : `${hex}${sfx}`;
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
  const trimmed = decInput.trim();
  const parsed = /^[+-]?\d+$/.test(trimmed) ? BigInt(trimmed) : null;
  const valid = parsed !== null && parsed >= I64_MIN && parsed <= I64_MAX;
  const intSuffix =
    parsed !== null && parsed >= -2147483648n && parsed <= 2147483647n ? "i32" : "i64";
  const unsignedSuffix = parsed !== null && parsed <= 0xffffffffn ? "u32" : "u64";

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
            {report.frames.map((frame, index) => {
              const line = frame.declaredAtLine;
              const name = frame.module ? `${frame.module}.${frame.function}` : frame.function;
              const extFile = frame.declaredInFile;
              const extLine = frame.moduleLine;
              return (
                <div className="npk-inline-row npk-mono" key={index}>
                  <span className="npk-sub">#{index}</span>
                  {line && onJumpToLine ? (
                    <button
                      type="button"
                      className="npk-link-btn"
                      onClick={() => onJumpToLine(line)}
                    >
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
            })}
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
        <div className="npk-section-label">Nitpick literals, balanced ternary &amp; nonary</div>
        <input
          type="text"
          className="npk-input npk-mono"
          aria-label="Decimal integer to convert"
          value={decInput}
          onChange={(e) => setDecInput(e.target.value)}
          placeholder="Enter signed 64-bit integer (e.g. 5, -6, 255)"
        />
        {valid && parsed !== null ? (
          <table className="npk-table">
            <tbody>
              <tr>
                <th scope="row">Decimal</th>
                <td className="npk-mono">
                  {String(parsed)}
                  {intSuffix}
                </td>
              </tr>
              <tr>
                <th scope="row">Hex suffix</th>
                <td className="npk-mono">
                  {parsed >= 0n ? formatHexLiteral(parsed) : "signed"}
                </td>
              </tr>
              <tr>
                <th scope="row">Binary suffix</th>
                <td className="npk-mono">
                  {parsed >= 0n ? `${parsed.toString(2)}bin${unsignedSuffix}` : "signed"}
                </td>
              </tr>
              <tr>
                <th scope="row">Octal suffix</th>
                <td className="npk-mono">
                  {parsed >= 0n ? `${parsed.toString(8)}oct${unsignedSuffix}` : "signed"}
                </td>
              </tr>
              <tr>
                <th scope="row">Balanced Ternary</th>
                <td className="npk-mono">{toBalancedTernary(parsed)}</td>
              </tr>
              <tr>
                <th scope="row">Balanced Nonary</th>
                <td className="npk-mono">{toBalancedNonary(parsed)}</td>
              </tr>
            </tbody>
          </table>
        ) : (
          <span className="npk-sub">Enter a signed 64-bit decimal integer.</span>
        )}
      </div>
    </div>
  );
}
