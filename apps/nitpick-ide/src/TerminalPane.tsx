import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  attachTerminalSession,
  createTerminalSession,
  deleteTerminalSession,
  listTerminalSessions,
  terminalWsUrl,
  type TerminalSessionInfo,
  type TerminalTicket,
} from "./apiClient.js";
import {
  encodeTerminalInput,
  encodeTerminalResize,
  parseTerminalControl,
  shellBasename,
  terminalTheme,
  type AnvilTheme,
} from "./terminalHelpers.js";

export interface TerminalPaneProps {
  readonly theme: AnvilTheme;
  readonly online: boolean;
  readonly visible: boolean;
  readonly workspaceRoot: string;
  readonly onStatus?: (message: string) => void;
}

type ConnState = "idle" | "connecting" | "connected" | "exited" | "error";

export function TerminalPane({
  theme,
  online,
  visible,
  workspaceRoot,
  onStatus,
}: TerminalPaneProps) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const connectingRef = useRef(0);
  const bootstrappedRef = useRef(false);
  // While what was printed earlier is shown again, xterm answers the questions
  // in it (where the cursor is, what terminal this is) once more. The program
  // that asked is gone, and the shell would take the answer for typed text.
  const replayingRef = useRef(false);
  const replayIdRef = useRef(0);
  const themeRef = useRef(theme);
  themeRef.current = theme;

  const [sessions, setSessions] = useState<readonly TerminalSessionInfo[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [connState, setConnState] = useState<ConnState>("idle");
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const activeSession = sessions.find((s) => s.sessionId === activeId) ?? null;

  const closeSocket = useCallback(() => {
    const ws = wsRef.current;
    wsRef.current = null;
    if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
      ws.close();
    }
  }, []);

  const measureSize = useCallback((): { cols: number; rows: number } => {
    const fit = fitRef.current;
    const host = hostRef.current;
    if (fit && host && host.clientWidth > 40 && host.clientHeight > 40) {
      try {
        fit.fit();
      } catch {
        // Container may still be settling.
      }
    }
    const term = termRef.current;
    return {
      cols: term?.cols ?? 80,
      rows: term?.rows ?? 24,
    };
  }, []);

  const connectWithTicket = useCallback(
    (ticketInfo: TerminalTicket) => {
      const seq = ++connectingRef.current;
      ++replayIdRef.current;
      closeSocket();
      const term = termRef.current;
      if (term) {
        term.write("", () => {
          if (seq !== connectingRef.current) return;
          term.reset();
        });
      }
      setActiveId(ticketInfo.sessionId);
      setErrorMsg(null);
      setConnState(ticketInfo.exited ? "exited" : "connecting");

      let exited = false;
      let replayNext = false;
      replayingRef.current = false;
      const ws = new WebSocket(terminalWsUrl(ticketInfo.sessionId, ticketInfo.ticket));
      ws.binaryType = "arraybuffer";
      wsRef.current = ws;

      ws.onopen = () => {
        if (seq !== connectingRef.current) {
          ws.close();
          return;
        }
        setConnState(ticketInfo.exited ? "exited" : "connected");
        const { cols, rows } = measureSize();
        ws.send(encodeTerminalResize(cols, rows));
        termRef.current?.focus();
      };

      ws.onmessage = (event) => {
        if (seq !== connectingRef.current) return;
        if (event.data instanceof ArrayBuffer) {
          const bytes = new Uint8Array(event.data);
          const currentTerm = termRef.current;
          if (!currentTerm) return;
          if (!replayNext) {
            currentTerm.write(bytes);
            return;
          }
          replayNext = false;
          const id = ++replayIdRef.current;
          // Serialize reset and replay suppression inside xterm's async
          // write queue so prior buffered chunks flush before the reset,
          // and overlapping replays cannot clear suppression early.
          currentTerm.write("", () => {
            if (seq !== connectingRef.current) return;
            currentTerm.reset();
            replayingRef.current = true;
          });
          currentTerm.write(bytes, () => {
            if (seq === connectingRef.current && id === replayIdRef.current) {
              replayingRef.current = false;
            }
          });
          return;
        }
        if (typeof event.data === "string") {
          const ctrl = parseTerminalControl(event.data);
          if (ctrl?.type === "replay") {
            replayNext = true;
          } else if (ctrl?.type === "exit") {
            exited = true;
            setConnState("exited");
            setSessions((prev) =>
              prev.map((s) =>
                s.sessionId === ticketInfo.sessionId
                  ? { ...s, exited: true, exitCode: ctrl.code }
                  : s,
              ),
            );
            const codeText = ctrl.code === null ? "signal" : String(ctrl.code);
            termRef.current?.write(`\r\n\x1b[90m[Process exited (${codeText})]\x1b[0m\r\n`);
          }
        }
      };

      ws.onerror = () => {
        if (seq !== connectingRef.current) return;
        setConnState("error");
        setErrorMsg("Terminal connection lost.");
      };

      ws.onclose = () => {
        if (seq !== connectingRef.current) return;
        if (wsRef.current === ws) wsRef.current = null;
        setConnState((prev) => (prev === "exited" || prev === "error" ? prev : "idle"));
        if (!ticketInfo.exited && !exited) {
          termRef.current?.write(
            "\r\n\x1b[90m[Disconnected. Click the shell's tab to connect again.]\x1b[0m\r\n",
          );
        }
      };
    },
    [closeSocket, measureSize],
  );

  const spawnNew = useCallback(async () => {
    if (!online) return;
    setBusy(true);
    setErrorMsg(null);
    try {
      const { cols, rows } = measureSize();
      const created = await createTerminalSession(cols, rows);
      if ("error" in created) {
        if (!wsRef.current) setConnState("error");
        setErrorMsg(created.error);
        onStatus?.(created.error);
        return;
      }
      setSessions((prev) => [
        ...prev.filter((s) => s.sessionId !== created.sessionId),
        created,
      ]);
      connectWithTicket(created);
    } finally {
      setBusy(false);
    }
  }, [connectWithTicket, measureSize, onStatus, online]);

  const attachExisting = useCallback(
    async (sessionId: string) => {
      if (!online) return;
      setBusy(true);
      setErrorMsg(null);
      try {
        const ticket = await attachTerminalSession(sessionId);
        if ("error" in ticket) {
          if (!wsRef.current) setConnState("error");
          setErrorMsg(ticket.error);
          // nitpickd may have been started again, without the shells of before.
          const running = await listTerminalSessions();
          if (!("error" in running)) setSessions(running);
          return;
        }
        setSessions((prev) => {
          const exists = prev.some((s) => s.sessionId === ticket.sessionId);
          return exists
            ? prev.map((s) => (s.sessionId === ticket.sessionId ? ticket : s))
            : [...prev, ticket];
        });
        connectWithTicket(ticket);
      } finally {
        setBusy(false);
      }
    },
    [connectWithTicket, online],
  );

  const killSession = useCallback(
    async (sessionId: string) => {
      setBusy(true);
      try {
        if (activeId === sessionId) {
          ++connectingRef.current;
          closeSocket();
          termRef.current?.reset();
        }
        await deleteTerminalSession(sessionId);
        const remaining = sessions.filter((s) => s.sessionId !== sessionId);
        setSessions(remaining);
        if (activeId === sessionId) {
          const next = remaining[0];
          if (next) {
            await attachExisting(next.sessionId);
          } else {
            setActiveId(null);
            setConnState("idle");
          }
        }
      } finally {
        setBusy(false);
      }
    },
    [activeId, attachExisting, closeSocket, sessions],
  );

  const restartActive = useCallback(async () => {
    if (activeId) {
      ++connectingRef.current;
      closeSocket();
      await deleteTerminalSession(activeId);
      setSessions((prev) => prev.filter((s) => s.sessionId !== activeId));
      setActiveId(null);
    }
    await spawnNew();
  }, [activeId, closeSocket, spawnNew]);

  // Create one xterm.js instance for this pane's lifetime.
  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    const term = new Terminal({
      theme: terminalTheme(themeRef.current),
      fontFamily: "JetBrains Mono, Fira Code, ui-monospace, SFMono-Regular, Menlo, monospace",
      fontSize: 13,
      lineHeight: 1.25,
      cursorBlink: true,
      scrollback: 5000,
      convertEol: false,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host);
    termRef.current = term;
    fitRef.current = fit;

    term.attachCustomKeyEventHandler((e) => {
      // Let Ctrl+` bubble to window so it toggles focus between Terminal and Editor.
      if ((e.ctrlKey || e.metaKey) && e.key === "`") return false;
      // Ctrl+Shift+C copies selection on Linux/Windows terminals.
      if (e.type === "keydown" && e.ctrlKey && e.shiftKey && e.key.toLowerCase() === "c") {
        const selected = term.getSelection();
        if (selected) {
          void navigator.clipboard?.writeText(selected);
          return false;
        }
      }
      return true;
    });

    const dataSub = term.onData((data) => {
      const ws = wsRef.current;
      if (!replayingRef.current && ws && ws.readyState === WebSocket.OPEN) {
        ws.send(encodeTerminalInput(data));
      }
    });

    const resizeSub = term.onResize(({ cols, rows }) => {
      const ws = wsRef.current;
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(encodeTerminalResize(cols, rows));
      }
    });

    let resizeTimer: ReturnType<typeof setTimeout> | undefined;
    const ro = new ResizeObserver(() => {
      clearTimeout(resizeTimer);
      resizeTimer = setTimeout(() => {
        if (host.clientWidth > 40 && host.clientHeight > 40) {
          try {
            fit.fit();
          } catch {
            // Ignore transient hidden-panel geometry.
          }
        }
      }, 30);
    });
    ro.observe(host);

    return () => {
      clearTimeout(resizeTimer);
      ro.disconnect();
      dataSub.dispose();
      resizeSub.dispose();
      ++connectingRef.current;
      closeSocket();
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
      bootstrappedRef.current = false;
    };
  }, [closeSocket]);

  // Keep xterm colors synced with Anvil's Dark / Light / High Contrast themes.
  useEffect(() => {
    if (termRef.current) {
      termRef.current.options.theme = terminalTheme(theme);
    }
  }, [theme]);

  // Lazily reattach or spawn the first shell when the Terminal tab becomes visible.
  useEffect(() => {
    if (!visible) return;
    if (hostRef.current && hostRef.current.clientWidth > 40 && hostRef.current.clientHeight > 40) {
      try {
        fitRef.current?.fit();
      } catch {
        // Ignore transient geometry.
      }
    }
    if (!online) return;
    if (bootstrappedRef.current) {
      termRef.current?.focus();
      return;
    }
    bootstrappedRef.current = true;
    void (async () => {
      const existing = await listTerminalSessions();
      if ("error" in existing) {
        bootstrappedRef.current = false;
        setConnState("error");
        setErrorMsg(existing.error);
        return;
      }
      if (existing.length > 0) {
        setSessions(existing);
        await attachExisting(existing[0]!.sessionId);
      } else {
        await spawnNew();
      }
    })();
  }, [attachExisting, online, spawnNew, visible]);

  const statusBadge = !online
    ? { label: "Offline", cls: "npk-badge-warn" }
    : connState === "connected"
      ? { label: "Running", cls: "npk-badge-ok" }
      : connState === "connecting"
        ? { label: "Connecting…", cls: "npk-badge-info" }
        : connState === "exited"
          ? {
              label:
                activeSession?.exitCode !== null && activeSession?.exitCode !== undefined
                  ? `Exited (${activeSession.exitCode})`
                  : "Exited",
              cls: "npk-badge-muted",
            }
          : connState === "error"
            ? { label: "Error", cls: "npk-badge-err" }
            : activeSession
              ? { label: "Disconnected", cls: "npk-badge-warn" }
              : { label: "Idle", cls: "npk-badge-muted" };

  return (
    <div className="npk-pane npk-terminal-pane">
      <div className="npk-pane-header npk-terminal-bar">
        <div className="npk-inline-row npk-terminal-tabs">
          {sessions.length > 0 ? (
            sessions.map((s, idx) => (
              <button
                key={s.sessionId}
                type="button"
                className={`npk-btn npk-btn-xs npk-mono ${s.sessionId === activeId ? "npk-terminal-tab-active" : ""}`}
                aria-pressed={s.sessionId === activeId}
                disabled={busy}
                title={`${s.shell} in ${s.cwd}`}
                onClick={() => {
                  const attached = connState !== "idle" && connState !== "error";
                  if (s.sessionId !== activeId || !attached) void attachExisting(s.sessionId);
                  else termRef.current?.focus();
                }}
              >
                {shellBasename(s.shell)} {idx + 1}
                {s.exited ? " (exited)" : ""}
              </button>
            ))
          ) : (
            <span className="npk-sub npk-mono" title={workspaceRoot}>
              {workspaceRoot || "Workspace shell"}
            </span>
          )}
          <span className={`npk-badge ${statusBadge.cls}`}>{statusBadge.label}</span>
        </div>
        <div className="npk-inline-row npk-terminal-actions">
          <button
            type="button"
            className="npk-btn npk-btn-xs"
            disabled={!online || busy}
            onClick={() => void spawnNew()}
            title="Start a new shell in the workspace folder"
          >
            + Shell
          </button>
          {activeSession && (
            <>
              <button
                type="button"
                className="npk-btn npk-btn-xs"
                disabled={!online || busy}
                onClick={() => termRef.current?.clear()}
                title="Clear terminal screen"
              >
                Clear
              </button>
              <button
                type="button"
                className="npk-btn npk-btn-xs"
                disabled={!online || busy}
                onClick={() => void restartActive()}
                title="Restart this shell"
              >
                Restart
              </button>
              <button
                type="button"
                className="npk-btn npk-btn-xs"
                disabled={busy}
                aria-label="Kill shell"
                title="Terminate this shell"
                onClick={() => void killSession(activeSession.sessionId)}
              >
                Kill
              </button>
            </>
          )}
        </div>
      </div>
      {errorMsg && <div className="npk-alert npk-alert-err">{errorMsg}</div>}
      <div
        ref={hostRef}
        className="npk-terminal-host"
        aria-label="Integrated terminal"
        onClick={() => termRef.current?.focus()}
      />
    </div>
  );
}
