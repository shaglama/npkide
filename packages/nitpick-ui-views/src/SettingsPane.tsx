import type { NitpickIdeConfigV1 } from "@nitpick/protocol";

export interface DoctorEntry {
  readonly found: boolean;
  readonly ok: boolean;
  readonly path?: string;
  readonly detail?: string;
}

export interface SettingsPaneProps {
  readonly config: NitpickIdeConfigV1;
  readonly doctor?: Readonly<Record<string, DoctorEntry>>;
  readonly onPatchConfig?: (tomlPatch: string) => void;
}

export function SettingsPane({ config, doctor, onPatchConfig }: SettingsPaneProps) {
  const mcp = config.mcp_server;
  const access = !mcp.enabled ? "Disabled" : mcp.transport === "uds_only" ? "Unix socket only" : "Unix socket and loopback HTTP";
  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <span className="npk-pane-title">Settings (.nitpick/ide.toml) & Toolchain Doctor</span>
        <span className="npk-badge npk-badge-info">profile: {config.profile}</span>
      </div>

      <div className="npk-section">
        <div className="npk-section-label">Profile Preset</div>
        <div className="npk-chip-grid">
          {(["learner", "standard", "formal-strict", "compiler-hacker"] as const).map((p) => (
            <button
              key={p}
              type="button"
              className={`npk-btn ${config.profile === p ? "npk-btn-primary" : ""}`}
              onClick={() => onPatchConfig?.(`profile = "${p}"\n`)}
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
              <td>Formatter max_width</td>
              <td className="npk-mono">{config.formatter.max_width}</td>
            </tr>
            <tr>
              <td>Reject wildx (--extra-picky)</td>
              <td className="npk-mono">{String(config.toolchain.extra_picky_no_wildx)}</td>
            </tr>
            <tr>
              <td>Workbench verification</td>
              <td>Manual · Verify Z3</td>
            </tr>
            <tr>
              <td>Tier 1 · Z3 limit / timeout per batch</td>
              <td className="npk-mono">{config.verify.tier1_rlimit.toLocaleString()} / {config.verify.tier1_timeout_ms / 1000} s</td>
            </tr>
            <tr>
              <td>Tier 2 · Z3 limit / timeout per batch</td>
              <td className="npk-mono">{config.verify.tier2_rlimit.toLocaleString()} / {config.verify.tier2_timeout_ms / 1000} s</td>
            </tr>
            <tr>
              <td>MCP access at startup</td>
              <td>{access}</td>
            </tr>
            <tr>
              <td>MCP diff approval</td>
              <td>{config.mcp_server.require_diff_approval ? "Required" : "Not required"}</td>
            </tr>
          </tbody>
        </table>
      </div>

      {doctor ? (
        <div className="npk-section">
          <div className="npk-section-label">Toolchain Doctor</div>
          <table className="npk-table">
            <tbody>
              {Object.entries(doctor).map(([name, info]) => (
                <tr key={name}>
                  <td className="npk-mono">{name}</td>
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

      {mcp.enabled && <div className="npk-section">
        <div className="npk-section-label">Connect an MCP client over stdio</div>
        <p>Use the absolute path to the workspace open in Anvil.</p>
        <code className="npk-code-block">
          nitpick-mcp-stdio --workspace /absolute/path/to/project
        </code>
      </div>}
    </div>
  );
}
