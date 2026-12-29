import type { ChatMessageRecord } from "@nitpick/protocol";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Markdown, type MarkdownProps } from "./Markdown.js";

export interface UiChatMessage extends Pick<
  ChatMessageRecord,
  "seq" | "msgId" | "role" | "agentBadge" | "markdown" | "stream" | "quickChoices"
> {
  /** ISO-8601 UTC, or `epoch:<seconds>` in chats stored before 0.0.3. */
  readonly timestampUtc?: string;
}

/** The place in the project that a link in a message names: `src/a.npk`,
 *  `src/a.npk:12` or `src/a.npk#L12`. */
export function linkedPlace(link: string): { readonly relPath: string; readonly line: number } {
  const [, file = link, line] = /^(.*?)(?::|#L)(\d+)(?:[-:].*)?$/.exec(link) ?? [];
  let relPath = file.replace(/^\.\//, "").replace(/#.*$/, "");
  try {
    relPath = decodeURIComponent(relPath);
  } catch {
    // A percent sign of its own: the name is meant as it stands.
  }
  return { relPath, line: line ? Number(line) : 1 };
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

/** What was typed and not sent: a message by its thread, and the reason for a
 *  rejection by its proposal. */
export interface UnsentTexts {
  readonly messages: Map<string, string>;
  readonly reasons: Map<string, string>;
}

export const noUnsentTexts = (): UnsentTexts => ({ messages: new Map(), reasons: new Map() });

export interface InvertedChatDockProps {
  readonly threadId?: string;
  readonly threads?: readonly string[];
  /** Kept by the page, so that it outlives a pane that is closed or laid out
   *  anew. */
  readonly unsent?: UnsentTexts;
  readonly onThreadChange?: (threadId: string) => void;
  readonly messages: readonly UiChatMessage[];
  readonly proposals: readonly UiDiffProposal[];
  /** Local Ollama models, or `null` when Ollama has not answered. */
  readonly ollamaModels: readonly string[] | null;
  /** Resolves `false` when the send failed, so the draft can be kept. */
  readonly onSendMessage?: (markdown: string) => Promise<boolean> | boolean | void;
  readonly onApproveProposal?: (proposalId: string) => void;
  readonly onRejectProposal?: (proposalId: string, feedback?: string) => void;
  readonly onOpenFile?: (relPath: string, line: number) => void;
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

/** A text that is written down as it is typed. */
function useUnsent(texts: Map<string, string>, key: string) {
  const [text, setText] = useState(() => texts.get(key) ?? "");
  const write = (next: string) => {
    if (next) texts.set(key, next);
    else texts.delete(key);
    setText(next);
  };
  return [text, write] as const;
}

/** The field for a message. Its text is its own: a key pressed here leaves the
 *  messages above it alone. */
function Composer({
  threadId,
  texts,
  sending,
  onSend,
}: {
  threadId: string;
  texts: Map<string, string>;
  sending: boolean;
  /** Resolves to whether the message was sent. */
  onSend: (markdown: string) => Promise<boolean>;
}) {
  const [text, write] = useUnsent(texts, threadId);
  async function submit() {
    // A failed message stays, and so does one that was started meanwhile.
    if ((await onSend(text.trim())) && (texts.get(threadId) ?? "") === text) write("");
  }
  return (
    <form
      className="npk-inline-row npk-chat-composer"
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <textarea
        className="npk-input"
        rows={2}
        aria-label="Message connected agents"
        title="Enter sends, Shift+Enter starts a new line"
        value={text}
        onChange={(e) => write(e.target.value)}
        onKeyDown={(e) => {
          // An input method takes Enter for the word being put together.
          if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing) return;
          e.preventDefault();
          void submit();
        }}
        placeholder="Message connected agents (@agy, @codex, @muse)..."
      />
      <button type="submit" className="npk-btn npk-btn-primary" disabled={sending}>
        Send
      </button>
    </form>
  );
}

function PendingProposal({
  proposal,
  reasons,
  busy,
  onApprove,
  onReject,
  onOpenFile,
  links,
}: {
  proposal: UiDiffProposal;
  reasons: Map<string, string>;
  busy: boolean;
  onApprove: () => void;
  onReject: (feedback?: string) => void;
  onOpenFile: InvertedChatDockProps["onOpenFile"];
  links: Pick<MarkdownProps, "onFollow">;
}) {
  const { request } = proposal;
  const [reason, write] = useUnsent(reasons, proposal.proposalId);
  return (
    <div className="npk-card npk-diff-card">
      <div className="npk-card-title-row">
        <strong>{request.title}</strong>
        <span className="npk-badge npk-badge-warn">{request.agentBadge}</span>
      </div>
      <div className="npk-sub">
        <Markdown message text={request.rationaleMarkdown} {...links} />
      </div>
      {request.hunks.map((h, idx) => (
        <div key={`${h.relPath}-${idx}`}>
          {onOpenFile ? (
            <button
              type="button"
              className="npk-link-btn npk-sub"
              onClick={() => onOpenFile(h.relPath, 1)}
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
        aria-label={`Rejection feedback for ${request.title}`}
        value={reason}
        onChange={(e) => write(e.target.value)}
        placeholder="Optional feedback when rejecting…"
      />
      <div className="npk-inline-row">
        <button
          type="button"
          className="npk-btn npk-btn-primary"
          disabled={busy}
          onClick={onApprove}
        >
          Accept &amp; Apply
        </button>
        <button
          type="button"
          className="npk-btn"
          disabled={busy}
          onClick={() => onReject(reason.trim() || undefined)}
        >
          Reject
        </button>
      </div>
    </div>
  );
}

export function InvertedChatDock({
  threadId = "default",
  threads = ["default"],
  unsent,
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
  const [own] = useState(noUnsentTexts);
  const { messages: texts, reasons } = unsent ?? own;
  const [addingThread, setAddingThread] = useState(false);
  const [newThreadName, setNewThreadName] = useState("");
  const [sending, setSending] = useState(false);
  const pending = proposals.filter((p) => p.status === "pending_user_approval");
  const resolved = proposals.filter((p) => p.status !== "pending_user_approval");
  // A new thread is known to the daemon from its first message on.
  const allThreads = [...new Set([...threads, ...texts.keys(), threadId])];

  // Quick choices belong only to the very last message in the thread.
  const latestMessage = messages.at(-1);
  const scroll = useRef<HTMLDivElement>(null);
  // Where the reader scrolled up to; null at the end, where new messages show.
  const reading = useRef<number | null>(null);

  useLayoutEffect(() => {
    reading.current = null;
  }, [threadId]);

  // Keep an incoming answer in view unless the reader scrolled up.
  useLayoutEffect(() => {
    const box = scroll.current;
    if (box && reading.current === null) box.scrollTop = box.scrollHeight;
  }, [messages]);

  // A pane behind another tab is taken off the page, which forgets how far it
  // was scrolled. It has a height again when it comes back.
  useEffect(() => {
    const box = scroll.current;
    if (!box) return;
    const sized = new ResizeObserver(() => {
      if (box.clientHeight) box.scrollTop = reading.current ?? box.scrollHeight;
    });
    sized.observe(box);
    return () => sized.disconnect();
  }, []);

  // The same function each time, so that messages are not drawn again when
  // something else in the pane changes.
  const openFile = useRef(onOpenFile);
  openFile.current = onOpenFile;
  const openLink = useCallback((link: string) => {
    const { relPath, line } = linkedPlace(link);
    openFile.current?.(relPath, line);
  }, []);
  const links = onOpenFile ? { onFollow: openLink } : {};

  /** Returns whether the message was sent. */
  async function send(markdown: string): Promise<boolean> {
    if (!onSendMessage || sending || !markdown.trim()) return false;
    setSending(true);
    try {
      return (await onSendMessage(markdown)) !== false;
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
          {pending.map((p) => (
            <PendingProposal
              key={p.proposalId}
              proposal={p}
              reasons={reasons}
              busy={busyProposalId === p.proposalId}
              onApprove={() => onApproveProposal?.(p.proposalId)}
              onReject={(feedback) => onRejectProposal?.(p.proposalId, feedback)}
              onOpenFile={onOpenFile}
              links={links}
            />
          ))}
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
          if (!box.clientHeight) return;
          const below = box.scrollHeight - box.clientHeight - box.scrollTop;
          reading.current = below < 24 ? null : box.scrollTop;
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
              {/* What a person typed is shown as they typed it. */}
              <div className="npk-chat-body">
                {m.role === "user" ? m.markdown : <Markdown message text={m.markdown} {...links} />}
              </div>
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
                      onClick={() => void send(choice)}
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

      <Composer key={threadId} threadId={threadId} texts={texts} sending={sending} onSend={send} />
    </div>
  );
}
