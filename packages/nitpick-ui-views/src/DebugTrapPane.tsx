import { useState } from "react";

export interface DebugTrapPaneProps {
  readonly lldbDapAvailable?: boolean;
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

export function DebugTrapPane({ lldbDapAvailable = true }: DebugTrapPaneProps) {
  const [decInput, setDecInput] = useState("5");
  const parsed = Number.parseInt(decInput, 10);
  const valid = /^[+-]?\d+$/.test(decInput.trim()) && parsed >= -2147483648 && parsed <= 2147483647;

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <span className="npk-pane-title">Base &amp; Ternary Lens (reference)</span>
        <span className={`npk-badge ${lldbDapAvailable ? "npk-badge-ok" : "npk-badge-warn"}`}>
          lldb-dap-20: {lldbDapAvailable ? "found" : "not found"}
        </span>
      </div>

      <div className="npk-sub">
        This pane is a reference card, not a live debugger: the compiler emits no debug
        information yet, so there is no interactive session behind it. For a trap
        backtrace today, run <code>npkdb --trap &lt;file.npk&gt;</code> in a terminal.
      </div>

      <div className="npk-section">
        <div className="npk-section-label">Failsafe breakpoint</div>
        <div className="npk-card">
          <div>
            Suggested LLDB breakpoint: <code>@npk_failsafe</code>
          </div>
          <div className="npk-sub">
            DWARF v5 proposal in <code>docs/compiler-handoffs/DWARF-V5-SPEC.md</code>{" "}
            with LLDB formatters in <code>tools/lldb/npk_lldb_formatters.py</code>.
          </div>
        </div>
      </div>

      <div className="npk-section">
        <div className="npk-section-label">Live Nitpick Literal & Balanced Ternary Converter</div>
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
