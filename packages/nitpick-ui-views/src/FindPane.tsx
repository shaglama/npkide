import type { KeyboardEvent } from "react";

/** A place that can be opened. */
export interface FindRow {
  readonly relPath: string;
  readonly line: number;
  readonly col: number;
  /** A name, or a line of source. */
  readonly label: string;
  /** The part of the label it is about. */
  readonly mark?: readonly [start: number, end: number];
  /** What more there is to say, such as `function · src/util.npk:12`. */
  readonly detail: string;
}

export interface FindGroup {
  readonly title: string;
  readonly rows: readonly FindRow[];
}

export type FindMode = "names" | "text";

export interface FindPaneProps {
  readonly query: string;
  readonly onQuery: (query: string) => void;
  /** What the groups are, or why there are none. */
  readonly summary: string;
  readonly groups: readonly FindGroup[];
  readonly onOpen: (row: FindRow) => void;
  readonly mode?: FindMode;
  readonly onModeChange?: (mode: FindMode) => void;
  readonly caseSensitive?: boolean;
  readonly onCaseSensitiveChange?: (value: boolean) => void;
  readonly wholeWord?: boolean;
  readonly onWholeWordChange?: (value: boolean) => void;
}

/** The rows a list of any length shows. More are no help to anyone. */
const MAX_ROWS = 1000;

/** Up and down move from the search field through the rows and back. */
function moveFocus(event: KeyboardEvent<HTMLElement>): void {
  const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
  if (!step) return;
  const stops = [...event.currentTarget.querySelectorAll<HTMLElement>("[data-stop]")];
  const next = stops[stops.indexOf(document.activeElement as HTMLElement) + step];
  if (!next) return;
  event.preventDefault();
  next.focus();
}

function Label({ row: { label, mark } }: { row: FindRow }) {
  // The indentation says nothing in a list.
  const text = label.trimStart();
  if (!mark) return <>{text}</>;
  const [start, end] = mark.map((at) => Math.max(0, at - (label.length - text.length)));
  return (
    <>
      {text.slice(0, start)}
      <mark>{text.slice(start, end)}</mark>
      {text.slice(end)}
    </>
  );
}

/** Finds files and declarations by name, lists references, and searches text across files. */
export function FindPane({
  query,
  onQuery,
  summary,
  groups,
  onOpen,
  mode = "names",
  onModeChange,
  caseSensitive = false,
  onCaseSensitiveChange,
  wholeWord = false,
  onWholeWordChange,
}: FindPaneProps) {
  const total = groups.reduce((sum, group) => sum + group.rows.length, 0);
  let left = MAX_ROWS;
  const textMode = mode === "text";
  return (
    <div className="npk-pane" onKeyDown={moveFocus}>
      {onModeChange ? (
        <div className="npk-find-bar">
          <div className="npk-inline-row npk-find-modes" role="group" aria-label="Search mode">
            <button
              type="button"
              className={`npk-btn npk-btn-xs ${!textMode ? "npk-find-opt-active" : ""}`}
              aria-pressed={!textMode}
              onClick={() => onModeChange("names")}
            >
              Names &amp; Files
            </button>
            <button
              type="button"
              className={`npk-btn npk-btn-xs ${textMode ? "npk-find-opt-active" : ""}`}
              aria-pressed={textMode}
              onClick={() => onModeChange("text")}
            >
              Text in Files
            </button>
          </div>
          {textMode && (onCaseSensitiveChange || onWholeWordChange) ? (
            <div className="npk-inline-row npk-find-opts">
              {onCaseSensitiveChange ? (
                <button
                  type="button"
                  className={`npk-btn npk-btn-xs npk-mono ${caseSensitive ? "npk-find-opt-active" : ""}`}
                  aria-label="Match case"
                  title="Match case"
                  aria-pressed={caseSensitive}
                  onClick={() => onCaseSensitiveChange(!caseSensitive)}
                >
                  Aa
                </button>
              ) : null}
              {onWholeWordChange ? (
                <button
                  type="button"
                  className={`npk-btn npk-btn-xs npk-mono ${wholeWord ? "npk-find-opt-active" : ""}`}
                  aria-label="Match whole word"
                  title="Match whole word"
                  aria-pressed={wholeWord}
                  onClick={() => onWholeWordChange(!wholeWord)}
                >
                  ab
                </button>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}
      <input
        type="search"
        className="npk-input npk-mono npk-find-query"
        aria-label={textMode ? "Search text in files" : "Find a file or a name"}
        placeholder={textMode ? "Search text across workspace…" : "Find a file or a name…"}
        data-stop
        value={query}
        onChange={(event) => onQuery(event.target.value)}
        onKeyDown={(event) => {
          const first = groups.find((group) => group.rows.length)?.rows[0];
          if (event.key === "Enter" && query && first) onOpen(first);
        }}
      />
      <div className="npk-sub" role="status">
        {summary}
        {total > MAX_ROWS ? ` The first ${MAX_ROWS} are shown.` : null}
      </div>
      {groups.map((group) => {
        const rows = group.rows.slice(0, left);
        left -= rows.length;
        if (!rows.length) return null;
        return (
          <section key={group.title} className="npk-section" aria-label={group.title}>
            <div className="npk-find-title npk-mono">
              {group.title} <span className="npk-sub">({group.rows.length})</span>
            </div>
            {rows.map((row, i) => (
              <button
                key={i}
                type="button"
                className="npk-find-row"
                data-stop
                // A file outside the workspace is named by its full path, and
                // the workbench opens workspace files only.
                disabled={row.relPath.startsWith("/")}
                title={row.relPath.startsWith("/") ? "Outside the workspace" : undefined}
                onClick={() => onOpen(row)}
              >
                <span className="npk-find-label npk-mono">
                  <Label row={row} />
                </span>
                <span className="npk-sub">{row.detail}</span>
              </button>
            ))}
          </section>
        );
      })}
    </div>
  );
}
