import type { NitpickIdeConfigV1, VerifyTrigger } from "@nitpick/protocol";
import { useEffect, useState } from "react";

export interface DoctorEntry {
  readonly found: boolean;
  readonly ok: boolean;
  readonly path?: string;
  readonly detail?: string;
}

/** When the workbench has a program verified. */
const TRIGGERS: Readonly<Record<VerifyTrigger, string>> = {
  on_save: "after each save",
  on_type: "with every check",
  manual: "only when asked",
};

export interface SettingsPaneProps {
  readonly config: NitpickIdeConfigV1;
  readonly doctor?: Readonly<Record<string, DoctorEntry>>;
  readonly workspaceRoot?: string;
  readonly onRefreshDoctor?: () => void;
  readonly onPatchConfig?: (tomlPatch: string) => Promise<string | null | void> | void;
}

export function SettingsPane({
  config,
  doctor,
  workspaceRoot,
  onRefreshDoctor,
  onPatchConfig,
}: SettingsPaneProps) {
  const mcp = config.mcp_server;
  const access = !mcp.enabled
    ? "Disabled"
    : mcp.transport === "uds_only"
      ? "Unix socket only"
      : "Unix socket and loopback HTTP";

  const [maxWidth, setMaxWidth] = useState(String(config.formatter.max_width));
  const [pause, setPause] = useState(String(config.toolchain.shadow_debounce_ms));
  const [tier1Rlimit, setTier1Rlimit] = useState(String(config.verify.tier1_rlimit));
  const [tier1Timeout, setTier1Timeout] = useState(String(config.verify.tier1_timeout_ms));
  const [tier2Rlimit, setTier2Rlimit] = useState(String(config.verify.tier2_rlimit));
  const [tier2Timeout, setTier2Timeout] = useState(String(config.verify.tier2_timeout_ms));
  const [patchError, setPatchError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    setMaxWidth(String(config.formatter.max_width));
    setPause(String(config.toolchain.shadow_debounce_ms));
    setTier1Rlimit(String(config.verify.tier1_rlimit));
    setTier1Timeout(String(config.verify.tier1_timeout_ms));
    setTier2Rlimit(String(config.verify.tier2_rlimit));
    setTier2Timeout(String(config.verify.tier2_timeout_ms));
  }, [config]);

  async function applyPatch(toml: string) {
    setPatchError(null);
    const res = await onPatchConfig?.(toml);
    if (typeof res === "string" && res) setPatchError(res);
  }

  const stdioCommand = `nitpick-mcp-stdio --workspace ${workspaceRoot || "/absolute/path/to/project"}`;

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <span className="npk-pane-title">Settings (.nitpick/ide.toml) &amp; Toolchain Doctor</span>
        <span className="npk-badge npk-badge-info">profile: {config.profile}</span>
      </div>

      {patchError ? (
        <div className="npk-alert npk-alert-err" role="alert">
          {patchError}
        </div>
      ) : null}

      <div className="npk-section">
        <div className="npk-section-label">Profile Preset</div>
        <div className="npk-chip-grid">
          {(["learner", "standard", "formal-strict", "compiler-hacker"] as const).map((p) => (
            <button
              key={p}
              type="button"
              aria-pressed={config.profile === p}
              className={`npk-btn ${config.profile === p ? "npk-btn-primary" : ""}`}
              onClick={() => void applyPatch(`profile = "${p}"\n`)}
            >
              {p}
            </button>
          ))}
        </div>
      </div>

      <div className="npk-section">
        <div className="npk-section-label">Active Configuration</div>
        <table className="npk-table">
          <tbody>
            <tr>
              <th scope="row">Formatter max_width</th>
              <td className="npk-mono">
                {onPatchConfig ? (
                  <span className="npk-inline-row">
                    <input
                      type="number"
                      min={20}
                      max={400}
                      aria-label="Formatter max_width"
                      className="npk-input npk-mono"
                      style={{ maxWidth: 96 }}
                      value={maxWidth}
                      onChange={(e) => setMaxWidth(e.target.value)}
                    />
                    <button
                      type="button"
                      className="npk-btn"
                      onClick={() => {
                        const n = Number.parseInt(maxWidth, 10);
                        if (!Number.isFinite(n) || n < 20) {
                          setPatchError("max_width must be at least 20");
                          return;
                        }
                        void applyPatch(`[formatter]\nmax_width = ${n}\n`);
                      }}
                    >
                      Apply
                    </button>
                  </span>
                ) : (
                  config.formatter.max_width
                )}
              </td>
            </tr>
            <tr>
              <th scope="row">Format on save</th>
              <td className="npk-mono">
                {onPatchConfig ? (
                  <button
                    type="button"
                    className="npk-btn"
                    aria-label="Format on save"
                    aria-pressed={config.formatter.format_on_save}
                    onClick={() =>
                      void applyPatch(
                        `[formatter]\nformat_on_save = ${!config.formatter.format_on_save}\n`,
                      )
                    }
                  >
                    {String(config.formatter.format_on_save)}
                  </button>
                ) : (
                  String(config.formatter.format_on_save)
                )}
              </td>
            </tr>
            <tr>
              <th scope="row">Reject wildx (--extra-picky)</th>
              <td className="npk-mono">
                {onPatchConfig ? (
                  <button
                    type="button"
                    className="npk-btn"
                    aria-pressed={config.toolchain.extra_picky_no_wildx}
                    onClick={() =>
                      void applyPatch(
                        `[toolchain]\nextra_picky_no_wildx = ${!config.toolchain.extra_picky_no_wildx}\n`,
                      )
                    }
                  >
                    {String(config.toolchain.extra_picky_no_wildx)}
                  </button>
                ) : (
                  String(config.toolchain.extra_picky_no_wildx)
                )}
              </td>
            </tr>
            <tr>
              <th scope="row">Check while typing</th>
              <td className="npk-mono">
                {onPatchConfig ? (
                  <span className="npk-inline-row" style={{ flexWrap: "wrap" }}>
                    <input
                      type="number"
                      min={0}
                      max={5000}
                      step={50}
                      aria-label="Pause before a check in ms"
                      className="npk-input npk-mono"
                      style={{ maxWidth: 90 }}
                      value={pause}
                      onChange={(e) => setPause(e.target.value)}
                    />
                    <span className="npk-sub">ms after the last key · 0: never</span>
                    <button
                      type="button"
                      className="npk-btn"
                      onClick={() => {
                        const ms = Number(pause || Number.NaN);
                        if (!Number.isInteger(ms) || (ms !== 0 && (ms < 50 || ms > 5000))) {
                          setPatchError("The pause before a check is 0 or 50 to 5000 ms");
                          return;
                        }
                        void applyPatch(`[toolchain]\nshadow_debounce_ms = ${ms}\n`);
                      }}
                    >
                      Apply
                    </button>
                  </span>
                ) : config.toolchain.shadow_debounce_ms ? (
                  `${config.toolchain.shadow_debounce_ms} ms after the last key`
                ) : (
                  "never"
                )}
              </td>
            </tr>
            <tr>
              <th scope="row">Verify with Z3</th>
              <td className="npk-mono">
                {onPatchConfig ? (
                  <select
                    aria-label="Verify with Z3"
                    className="npk-select"
                    value={config.verify.trigger}
                    onChange={(e) => void applyPatch(`[verify]\ntrigger = "${e.target.value}"\n`)}
                  >
                    {Object.entries(TRIGGERS).map(([value, label]) => (
                      <option key={value} value={value}>
                        {label}
                      </option>
                    ))}
                  </select>
                ) : (
                  TRIGGERS[config.verify.trigger]
                )}
              </td>
            </tr>
            <tr>
              <th scope="row">Tier 1 · Z3 limit / time per check</th>
              <td className="npk-mono">
                {onPatchConfig ? (
                  <span className="npk-inline-row" style={{ flexWrap: "wrap" }}>
                    <input
                      type="number"
                      min={1000}
                      aria-label="Tier 1 Z3 rlimit"
                      className="npk-input npk-mono"
                      style={{ maxWidth: 110 }}
                      value={tier1Rlimit}
                      onChange={(e) => setTier1Rlimit(e.target.value)}
                    />
                    <input
                      type="number"
                      min={200}
                      aria-label="Tier 1 Z3 timeout ms"
                      className="npk-input npk-mono"
                      style={{ maxWidth: 90 }}
                      value={tier1Timeout}
                      onChange={(e) => setTier1Timeout(e.target.value)}
                    />
                    <span className="npk-sub">ms</span>
                    <button
                      type="button"
                      className="npk-btn"
                      onClick={() => {
                        const rl = Number.parseInt(tier1Rlimit, 10);
                        const tm = Number.parseInt(tier1Timeout, 10);
                        if (!Number.isFinite(rl) || rl < 1000 || !Number.isFinite(tm) || tm < 200) {
                          setPatchError("Tier 1 requires rlimit >= 1000 and timeout >= 200ms");
                          return;
                        }
                        void applyPatch(
                          `[verify]\ntier1_rlimit = ${rl}\ntier1_timeout_ms = ${tm}\n`,
                        );
                      }}
                    >
                      Apply
                    </button>
                  </span>
                ) : (
                  `${config.verify.tier1_rlimit.toLocaleString()} / ${config.verify.tier1_timeout_ms / 1000} s`
                )}
              </td>
            </tr>
            <tr>
              <th scope="row">Tier 2 · Z3 limit / time per check</th>
              <td className="npk-mono">
                {onPatchConfig ? (
                  <span className="npk-inline-row" style={{ flexWrap: "wrap" }}>
                    <input
                      type="number"
                      min={1000}
                      aria-label="Tier 2 Z3 rlimit"
                      className="npk-input npk-mono"
                      style={{ maxWidth: 110 }}
                      value={tier2Rlimit}
                      onChange={(e) => setTier2Rlimit(e.target.value)}
                    />
                    <input
                      type="number"
                      min={200}
                      aria-label="Tier 2 Z3 timeout ms"
                      className="npk-input npk-mono"
                      style={{ maxWidth: 90 }}
                      value={tier2Timeout}
                      onChange={(e) => setTier2Timeout(e.target.value)}
                    />
                    <span className="npk-sub">ms</span>
                    <button
                      type="button"
                      className="npk-btn"
                      onClick={() => {
                        const rl = Number.parseInt(tier2Rlimit, 10);
                        const tm = Number.parseInt(tier2Timeout, 10);
                        if (!Number.isFinite(rl) || rl < 1000 || !Number.isFinite(tm) || tm < 200) {
                          setPatchError("Tier 2 requires rlimit >= 1000 and timeout >= 200ms");
                          return;
                        }
                        void applyPatch(
                          `[verify]\ntier2_rlimit = ${rl}\ntier2_timeout_ms = ${tm}\n`,
                        );
                      }}
                    >
                      Apply
                    </button>
                  </span>
                ) : (
                  `${config.verify.tier2_rlimit.toLocaleString()} / ${config.verify.tier2_timeout_ms / 1000} s`
                )}
              </td>
            </tr>
            <tr>
              <th scope="row">MCP access at startup</th>
              <td>{access}</td>
            </tr>
            <tr>
              <th scope="row">MCP diff approval</th>
              <td>{config.mcp_server.require_diff_approval ? "Required" : "Not required"}</td>
            </tr>
          </tbody>
        </table>
      </div>

      {doctor ? (
        <div className="npk-section">
          <div className="npk-card-title-row">
            <div className="npk-section-label">Toolchain Doctor</div>
            {onRefreshDoctor ? (
              <button type="button" className="npk-btn" onClick={onRefreshDoctor}>
                Re-run Doctor
              </button>
            ) : null}
          </div>
          <table className="npk-table">
            <tbody>
              {Object.entries(doctor).map(([name, info]) => (
                <tr key={name}>
                  <th scope="row" className="npk-mono">
                    {name}
                  </th>
                  <td>
                    <span
                      className={`npk-badge ${info.ok ? "npk-badge-ok" : info.found ? "npk-badge-err" : "npk-badge-muted"}`}
                    >
                      {info.ok ? "OK" : info.found ? "BROKEN" : "MISSING"}
                    </span>
                  </td>
                  <td className="npk-mono npk-sub">
                    {info.ok ? (info.path ?? info.detail) : (info.detail ?? info.path)}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : null}

      {mcp.enabled && (
        <div className="npk-section">
          <div className="npk-card-title-row">
            <div className="npk-section-label">Connect an MCP client over stdio</div>
            <button
              type="button"
              className="npk-btn"
              onClick={() => {
                void navigator.clipboard?.writeText(stdioCommand);
                setCopied(true);
                window.setTimeout(() => setCopied(false), 1800);
              }}
            >
              {copied ? "Copied" : "Copy command"}
            </button>
          </div>
          <p className="npk-sub" style={{ margin: 0 }}>
            Use the absolute path to the workspace open in Anvil.
          </p>
          <code className="npk-code-block">{stdioCommand}</code>
        </div>
      )}
    </div>
  );
}
