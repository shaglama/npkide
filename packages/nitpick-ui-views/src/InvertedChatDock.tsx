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
  readonly onRejectProposal?: (proposalId: string, feedback?: string) => void;
  readonly onOpenFile?: (relPath: string) => void;
  readonly proposalError?: string | null;
  /** Proposal whose decision is in flight; its buttons are disabled. */
  readonly busyProposalId?: string | null;
}

function renderDiffLines(diff: string) {
  return diff.split("\n").map((line, i) => {
    const cls = line.startsWith("@@")
      ? "npk-diff-hunk"
      : line.startsWith("+") && !line.startsWith("+++")
        ? "npk-diff-add"
        : line.startsWith("-") && !line.startsWith("---")
          ? "npk-diff-del"
          : undefined;
    return (
      <span key={i} className={cls} style={{ display: "block" }}>
        {line}
      </span>
    );
  });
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
  onOpenFile,
  proposalError,
  busyProposalId,
}: InvertedChatDockProps) {
  const [drafts, setDrafts] = useState(() => new Map<string, string>());
  const [rejectNotes, setRejectNotes] = useState(() => new Map<string, string>());
  const [addingThread, setAddingThread] = useState(false);
  const [newThreadName, setNewThreadName] = useState("");
  const draft = drafts.get(threadId) ?? "";
  const [sending, setSending] = useState(false);
  const pending = proposals.filter((p) => p.status === "pending_user_approval");
  const resolved = proposals.filter((p) => p.status !== "pending_user_approval");
  const allThreads = threads.includes(threadId) ? threads : [...threads, threadId];

  // Quick choices belong only to the very last message in the thread.
  const latestMessage = messages.at(-1);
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
        <span className="npk-pane-title">Inverted MCP AI Chat &amp; Gated Diffs</span>
        {ollamaModels === null ? (
          <span className="npk-badge npk-badge-muted">Ollama: unknown</span>
        ) : ollamaModels.length > 0 ? (
          <span className="npk-badge npk-badge-ok">Ollama: {ollamaModels.length} local</span>
        ) : (
          <span className="npk-badge npk-badge-warn">Ollama: 0 local</span>
        )}
      </div>

      {onThreadChange ? (
        <div className="npk-inline-row" style={{ flexWrap: "wrap" }}>
          <label className="npk-inline-row" style={{ flex: 1, minWidth: 0 }}>
            Chat thread
            <select
              className="npk-select"
              aria-label="Chat thread"
              style={{ minWidth: 0, flex: 1 }}
              value={threadId}
              disabled={sending || !!busyProposalId}
              onChange={(e) => onThreadChange(e.target.value)}
            >
              {allThreads.map((id) => (
                <option key={id} value={id}>
                  {id}
                </option>
              ))}
            </select>
          </label>
          <button
            type="button"
            className="npk-btn"
            disabled={sending || !!busyProposalId}
            onClick={() => setAddingThread((v) => !v)}
          >
            + New thread
          </button>
        </div>
      ) : null}

      {addingThread && onThreadChange ? (
        <form
          className="npk-inline-row"
          onSubmit={(e) => {
            e.preventDefault();
            const clean = newThreadName.trim();
            if (!clean) return;
            onThreadChange(clean);
            setNewThreadName("");
            setAddingThread(false);
          }}
        >
          <input
            type="text"
            className="npk-input npk-mono"
            aria-label="New thread name"
            value={newThreadName}
            onChange={(e) => setNewThreadName(e.target.value)}
            placeholder="e.g. audit-borrows"
          />
          <button type="submit" className="npk-btn npk-btn-primary">
            Create
          </button>
        </form>
      ) : null}

      {proposalError ? (
        <div className="npk-alert npk-alert-err" role="alert">
          {proposalError}
        </div>
      ) : null}

      {pending.length > 0 ? (
        <div className="npk-section">
          <div className="npk-section-label">Pending Human-Gated Diff Proposals</div>
          {pending.map((p) => {
            const note = rejectNotes.get(p.proposalId) ?? "";
            return (
              <div key={p.proposalId} className="npk-card npk-diff-card">
                <div className="npk-card-title-row">
                  <strong>{p.request.title}</strong>
                  <span className="npk-badge npk-badge-warn">{p.request.agentBadge}</span>
                </div>
                <div className="npk-sub">{p.request.rationaleMarkdown}</div>
                {p.request.hunks.map((h, idx) => (
                  <div key={`${h.relPath}-${idx}`}>
                    {onOpenFile ? (
                      <button
                        type="button"
                        className="npk-link-btn npk-sub"
                        onClick={() => onOpenFile(h.relPath)}
                      >
                        {h.relPath}
                      </button>
                    ) : (
                      <div className="npk-mono npk-sub">{h.relPath}</div>
                    )}
                    <pre className="npk-pre">{renderDiffLines(h.unifiedDiff)}</pre>
                  </div>
                ))}
                <input
                  type="text"
                  className="npk-input"
                  aria-label={`Rejection feedback for ${p.request.title}`}
                  value={note}
                  onChange={(e) => {
                    const val = e.target.value;
                    setRejectNotes((prev) => new Map(prev).set(p.proposalId, val));
                  }}
                  placeholder="Optional feedback when rejecting…"
                />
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
                    onClick={() =>
                      onRejectProposal?.(p.proposalId, note.trim() || undefined)
                    }
                  >
                    Reject
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      ) : null}

      {resolved.length > 0 ? (
        <details className="npk-sub">
          <summary>Resolved proposals ({resolved.length})</summary>
          <div className="npk-section" style={{ marginTop: 6 }}>
            {resolved.map((p) => (
              <div key={p.proposalId} className="npk-card">
                <div className="npk-card-title-row">
                  <strong>{p.request.title}</strong>
                  <span
                    className={`npk-badge ${p.status === "applied" ? "npk-badge-ok" : "npk-badge-muted"}`}
                  >
                    {p.status}
                  </span>
                </div>
              </div>
            ))}
          </div>
        </details>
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
            <code className="npk-code">/mcp</code>.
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
              {m === latestMessage && m.quickChoices?.length ? (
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
