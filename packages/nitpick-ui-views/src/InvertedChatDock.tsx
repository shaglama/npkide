import type { ChatMessageRecord } from "@nitpick/protocol";
import { useLayoutEffect, useRef, useState } from "react";

export interface UiChatMessage extends Pick<
  ChatMessageRecord,
  "seq" | "msgId" | "role" | "agentBadge" | "markdown" | "stream" | "quickChoices"
> {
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
  readonly threadId?: string;
  readonly threads?: readonly string[];
  readonly onThreadChange?: (threadId: string) => void;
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
  threadId = "default",
  threads = ["default"],
  onThreadChange,
  messages,
  proposals,
  ollamaModels,
  onSendMessage,
  onApproveProposal,
  onRejectProposal,
  busyProposalId,
}: InvertedChatDockProps) {
  const [drafts, setDrafts] = useState(() => new Map<string, string>());
  const draft = drafts.get(threadId) ?? "";
  const [sending, setSending] = useState(false);
  const pending = proposals.filter((p) => p.status === "pending_user_approval");

  const latestTurn = [...messages].reverse().find((m) => m.role === "user" || m.quickChoices);
  const scroll = useRef<HTMLDivElement>(null);
  const atEnd = useRef(true);

  useLayoutEffect(() => {
    atEnd.current = true;
  }, [threadId]);

  // Keep an incoming answer in view unless the reader scrolled up.
  useLayoutEffect(() => {
    const box = scroll.current;
    if (box && atEnd.current) box.scrollTop = box.scrollHeight;
  }, [messages]);

  async function send(markdown: string, fromDraft: boolean) {
    if (!onSendMessage || sending || !markdown.trim()) return;
    setSending(true);
    try {
      const sent = await onSendMessage(markdown);
      // Preserve a draft when choosing an answer, on failure, or when the
      // person started typing the next message before the response arrived.
      if (sent !== false && fromDraft) {
        setDrafts((prev) => {
          if (prev.get(threadId) !== draft) return prev;
          const next = new Map(prev);
          next.delete(threadId);
          return next;
        });
      }
    } finally {
      setSending(false);
    }
  }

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

      {onThreadChange ? (
        <label className="npk-inline-row">
          Chat thread
          <select
            className="npk-select"
            aria-label="Chat thread"
            style={{ minWidth: 0, flex: 1 }}
            value={threadId}
            disabled={sending || !!busyProposalId}
            onChange={(e) => onThreadChange(e.target.value)}
          >
            {threads.map((id) => (
              <option key={id} value={id}>{id}</option>
            ))}
          </select>
        </label>
      ) : null}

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

      <div
        className="npk-chat-scroll"
        ref={scroll}
        onScroll={(e) => {
          const box = e.currentTarget;
          atEnd.current = box.scrollHeight - box.clientHeight - box.scrollTop < 24;
        }}
      >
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
                  {m.stream && !m.stream.final ? "Streaming · " : null}
                  {messageTime(m.timestampUtc)} #{m.seq}
                </span>
              </div>
              <div className="npk-chat-body">{m.markdown}</div>
              {m === latestTurn && m.quickChoices?.length ? (
                <div
                  role="group"
                  aria-label="Quick replies"
                  className="npk-inline-row"
                  style={{ flexWrap: "wrap", marginTop: 8 }}
                >
                  {m.quickChoices.map((choice, idx) => (
                    <button
                      type="button"
                      className="npk-btn"
                      disabled={sending || !onSendMessage}
                      key={idx}
                      onClick={() => void send(choice, false)}
                    >
                      {choice}
                    </button>
                  ))}
                </div>
              ) : null}
            </div>
          ))
        )}
      </div>

      <form
        className="npk-inline-row"
        onSubmit={(e) => {
          e.preventDefault();
          void send(draft.trim(), true);
        }}
      >
        <input
          type="text"
          className="npk-input"
          aria-label="Message connected agents"
          value={draft}
          onChange={(e) => {
            const text = e.target.value;
            setDrafts((prev) => new Map(prev).set(threadId, text));
          }}
          placeholder="Message connected agents (@agy, @codex, @muse)..."
        />
        <button type="submit" className="npk-btn npk-btn-primary" disabled={sending}>
          Send
        </button>
      </form>
    </div>
  );
}
