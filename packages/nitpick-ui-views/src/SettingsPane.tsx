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

const HARNESS_SNIPPETS: readonly { readonly name: string; readonly cmd: string }[] = [
  { name: "agy", cmd: "agy mcp add nitpick-ide --command nitpick-mcp-stdio --args '--workspace .'" },
  { name: "codex", cmd: "codex mcp add nitpick-ide -- nitpick-mcp-stdio --workspace ." },
  { name: "muse", cmd: "muse mcp register nitpick-ide --stdio 'nitpick-mcp-stdio --workspace .'" },
  { name: "claude", cmd: "claude mcp add nitpick-ide -- nitpick-mcp-stdio --workspace ." },
  { name: "grok", cmd: "grok mcp add nitpick-ide --command 'nitpick-mcp-stdio --workspace .'" },
];

export function SettingsPane({ config, doctor, onPatchConfig }: SettingsPaneProps) {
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
              <td>Shadow debounce (ms)</td>
              <td className="npk-mono">{config.toolchain.shadow_debounce_ms}</td>
            </tr>
            <tr>
              <td>Verify trigger</td>
              <td className="npk-mono">{config.verify.trigger}</td>
            </tr>
            <tr>
              <td>Tier-1 Z3 rlimit</td>
              <td className="npk-mono">{config.verify.tier1_rlimit.toLocaleString()}</td>
            </tr>
            <tr>
              <td>Inverted MCP transport</td>
              <td className="npk-mono">{config.mcp_server.transport}</td>
            </tr>
            <tr>
              <td>Require diff approval</td>
              <td className="npk-mono">{String(config.mcp_server.require_diff_approval)}</td>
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
                  <td className="npk-mono npk-sub">{info.path ?? info.detail ?? ""}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : null}

      <div className="npk-section">
        <div className="npk-section-label">Inverted AI Harness MCP Registrations</div>
        {HARNESS_SNIPPETS.map((s) => (
          <div key={s.name} className="npk-card">
            <div className="npk-card-title">{s.name}</div>
            <code className="npk-code-block">{s.cmd}</code>
          </div>
        ))}
      </div>
    </div>
  );
}
