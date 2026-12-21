import { useState } from "react";

export interface UiChatMessage {
  readonly seq: number;
  readonly msgId: string;
  readonly role: string;
  readonly agentBadge: string;
  readonly markdown: string;
  /** ISO-8601 UTC, or `epoch:<seconds>` in chats stored before 0.0.3. */
  readonly timestampUtc?: string;
}

/** A message's time of day in the reader's zone, or nothing if it has none. */
export function messageTime(timestampUtc: string | undefined): string {
  if (!timestampUtc) return "";
  const legacy = /^epoch:(\d+)$/.exec(timestampUtc);
  const date = legacy ? new Date(Number(legacy[1]) * 1000) : new Date(timestampUtc);
  if (Number.isNaN(date.getTime())) return "";
  const sameDay = date.toDateString() === new Date().toDateString();
  return sameDay
    ? date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
    : date.toLocaleString([], {
        month: "short",
        day: "numeric",
        hour: "2-digit",
        minute: "2-digit",
      });
}

export interface UiDiffProposal {
  readonly proposalId: string;
  readonly status: string;
  readonly request: {
    readonly agentBadge: string;
    readonly title: string;
    readonly rationaleMarkdown: string;
    readonly hunks: readonly {
      readonly relPath: string;
      readonly unifiedDiff: string;
    }[];
  };
}

export interface InvertedChatDockProps {
  readonly messages: readonly UiChatMessage[];
  readonly proposals: readonly UiDiffProposal[];
  /** Local Ollama models, or `null` when Ollama has not answered. */
  readonly ollamaModels: readonly string[] | null;
  /** Resolves `false` when the send failed, so the draft can be kept. */
  readonly onSendMessage?: (markdown: string) => Promise<boolean> | boolean | void;
  readonly onApproveProposal?: (proposalId: string) => void;
  readonly onRejectProposal?: (proposalId: string) => void;
  /** Proposal whose decision is in flight; its buttons are disabled. */
  readonly busyProposalId?: string | null;
}

export function InvertedChatDock({
  messages,
  proposals,
  ollamaModels,
  onSendMessage,
  onApproveProposal,
  onRejectProposal,
  busyProposalId,
}: InvertedChatDockProps) {
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const pending = proposals.filter((p) => p.status === "pending_user_approval");

  return (
    <div className="npk-pane npk-chat-dock">
      <div className="npk-pane-header">
        <span className="npk-pane-title">Inverted MCP AI Chat & Gated Diffs</span>
        {ollamaModels === null ? (
          <span className="npk-badge npk-badge-muted">Ollama: unknown</span>
        ) : ollamaModels.length > 0 ? (
          <span className="npk-badge npk-badge-ok">Ollama: {ollamaModels.length} local</span>
        ) : (
          <span className="npk-badge npk-badge-warn">Ollama: 0 local</span>
        )}
      </div>

      <div className="npk-sub">
        External harnesses (<code>agy</code>, <code>codex</code>, <code>muse</code>,{" "}
        <code>grok</code>, <code>claude</code>) connect over authenticated loopback MCP without
        touching provider OAuth tokens.
      </div>

      {pending.length > 0 ? (
        <div className="npk-section">
          <div className="npk-section-label">Pending Human-Gated Diff Proposals</div>
          {pending.map((p) => (
            <div key={p.proposalId} className="npk-card npk-diff-card">
              <div className="npk-card-title-row">
                <strong>{p.request.title}</strong>
                <span className="npk-badge npk-badge-warn">{p.request.agentBadge}</span>
              </div>
              <div className="npk-sub">{p.request.rationaleMarkdown}</div>
              {p.request.hunks.map((h, idx) => (
                <div key={`${h.relPath}-${idx}`}>
                  <div className="npk-mono npk-sub">{h.relPath}</div>
                  <pre className="npk-pre">{h.unifiedDiff}</pre>
                </div>
              ))}
              <div className="npk-inline-row">
                <button
                  type="button"
                  className="npk-btn npk-btn-primary"
                  disabled={busyProposalId === p.proposalId}
                  onClick={() => onApproveProposal?.(p.proposalId)}
                >
                  Accept &amp; Apply
                </button>
                <button
                  type="button"
                  className="npk-btn"
                  disabled={busyProposalId === p.proposalId}
                  onClick={() => onRejectProposal?.(p.proposalId)}
                >
                  Reject
                </button>
              </div>
            </div>
          ))}
        </div>
      ) : null}

      <div className="npk-chat-scroll">
        {messages.length === 0 ? (
          <div className="npk-empty">
            No messages yet. Post a message below or connect an external MCP client to{" "}
            <code>/mcp</code>.
          </div>
        ) : (
          messages.map((m) => (
            <div key={m.msgId} className={`npk-chat-msg npk-chat-${m.role}`}>
              <div className="npk-card-title-row">
                <span className="npk-badge npk-badge-info">{m.agentBadge}</span>
                <span className="npk-sub" title={m.timestampUtc}>
                  {messageTime(m.timestampUtc)} #{m.seq}
                </span>
              </div>
              <div className="npk-chat-body">{m.markdown}</div>
            </div>
          ))
        )}
      </div>

      <form
        className="npk-inline-row"
        onSubmit={(e) => {
          e.preventDefault();
          const trimmed = draft.trim();
          if (trimmed.length === 0 || sending) return;
          setSending(true);
          // The draft is cleared only after the send succeeds; a failed
          // send used to destroy the typed message.
          void Promise.resolve(onSendMessage?.(trimmed))
            .then((sent) => {
              if (sent !== false) setDraft("");
            })
            .finally(() => setSending(false));
        }}
      >
        <input
          type="text"
          className="npk-input"
          aria-label="Message connected agents"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          placeholder="Message connected agents (@agy, @codex, @muse)..."
        />
        <button type="submit" className="npk-btn npk-btn-primary" disabled={sending}>
          Send
        </button>
      </form>
    </div>
  );
}
