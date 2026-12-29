import type { DocCard, DocSection } from "@nitpick/protocol";
import { useEffect, useRef, useState } from "react";
import { Markdown } from "./Markdown.js";

export interface OfflineDocsExample {
  readonly id: string;
  readonly title: string;
  readonly filename: string;
  readonly source: string;
}

export interface OfflineDocsPaneProps {
  readonly initialQuery?: string;
  readonly hits: readonly DocCard[];
  readonly examples: readonly OfflineDocsExample[];
  /** The section being read whole; results show again when it is `null`. */
  readonly section?: DocSection | null;
  readonly onSearch?: (query: string) => void;
  readonly onLoadExample?: (ex: OfflineDocsExample) => void;
  /** Opens a section, or the one that a link in it leads to. */
  readonly onOpenSection?: (sectionId: number, link?: string) => void;
  readonly onCloseSection?: () => void;
}

function SectionReader({
  section,
  onOpenSection,
  onCloseSection,
  onSearch,
}: {
  readonly section: DocSection;
  readonly onOpenSection?: (sectionId: number, link?: string) => void;
  readonly onCloseSection?: () => void;
  readonly onSearch?: (query: string) => void;
}) {
  const { id, previousId, nextId } = section;
  // A section is read from its beginning, wherever the page before it stood.
  const top = useRef<HTMLDivElement>(null);
  useEffect(() => {
    top.current?.scrollIntoView?.({ block: "nearest" });
  }, [id]);
  return (
    <div className="npk-section">
      <div className="npk-inline-row" ref={top}>
        {onCloseSection ? (
          <button type="button" className="npk-btn" onClick={onCloseSection}>
            Back to results
          </button>
        ) : null}
        {onOpenSection ? (
          <>
            <button
              type="button"
              className="npk-btn"
              disabled={previousId === null}
              onClick={() => previousId !== null && onOpenSection(previousId)}
            >
              Previous section
            </button>
            <button
              type="button"
              className="npk-btn"
              disabled={nextId === null}
              onClick={() => nextId !== null && onOpenSection(nextId)}
            >
              Next section
            </button>
          </>
        ) : null}
      </div>
      <div className="npk-card">
        <div className="npk-card-title-row">
          <strong>
            <Markdown inline text={section.title} />
          </strong>
          <span className="npk-mono npk-sub">{section.relPath}</span>
        </div>
        {section.decisionIds.length > 0 ? (
          <div className="npk-chip-grid">
            {section.decisionIds.map((d) =>
              onSearch ? (
                <button
                  key={d}
                  type="button"
                  className="npk-badge npk-badge-info"
                  style={{ cursor: "pointer" }}
                  onClick={() => onSearch(d)}
                >
                  {d}
                </button>
              ) : (
                <span key={d} className="npk-badge npk-badge-info">
                  {d}
                </span>
              ),
            )}
          </div>
        ) : null}
        <div className="npk-doc-section">
          <Markdown
            text={section.markdown}
            heading={section.title}
            {...(onOpenSection ? { onFollow: (link: string) => onOpenSection(id, link) } : {})}
          />
        </div>
      </div>
    </div>
  );
}

export function OfflineDocsPane({
  initialQuery = "failsafe",
  hits,
  examples,
  section = null,
  onSearch,
  onLoadExample,
  onOpenSection,
  onCloseSection,
}: OfflineDocsPaneProps) {
  const [query, setQuery] = useState(initialQuery);
  useEffect(() => {
    setQuery(initialQuery);
  }, [initialQuery]);

  const searchFor = (term: string) => {
    setQuery(term);
    onSearch?.(term);
  };

  return (
    <div className="npk-pane">
      <div className="npk-pane-header">
        <span className="npk-pane-title">Offline Docs &amp; Specs (SQLite FTS5)</span>
        <span className="npk-badge npk-badge-ok">100% offline</span>
      </div>

      <form
        className="npk-inline-row"
        onSubmit={(e) => {
          e.preventDefault();
          onSearch?.(query);
        }}
      >
        <input
          type="text"
          className="npk-input"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          aria-label="Search offline documentation"
          placeholder="Search while, ?!, borrow a string, REACH-002, D-179..."
        />
        <button type="submit" className="npk-btn npk-btn-primary">
          Search
        </button>
      </form>

      {section ? (
        <SectionReader
          section={section}
          {...(onOpenSection ? { onOpenSection } : {})}
          {...(onCloseSection ? { onCloseSection } : {})}
          {...(onSearch ? { onSearch: searchFor } : {})}
        />
      ) : (
        <>
          {examples.length > 0 ? (
            <div className="npk-section">
              <div className="npk-section-label">Runnable Scratchpad Examples</div>
              <div className="npk-chip-grid">
                {examples.map((ex) => (
                  <button
                    key={ex.id}
                    type="button"
                    className="npk-btn"
                    onClick={() => onLoadExample?.(ex)}
                  >
                    Open {ex.title}
                  </button>
                ))}
              </div>
            </div>
          ) : null}

          <div className="npk-section">
            <div className="npk-section-label">Results ({hits.length})</div>
            {hits.length === 0 && (
              <p className="npk-empty">No results. Try a keyword or a decision ID such as D-179.</p>
            )}
            {hits.map((doc, idx) => {
              const sectionId = doc.sectionId ?? null;
              return (
                <div key={`${doc.title}-${idx}`} className="npk-card">
                  <div className="npk-card-title-row">
                    <strong>
                      <Markdown inline text={doc.title} />
                    </strong>
                    <span className="npk-mono npk-sub">
                      {doc.tutorialRelPath ?? doc.specRelPath ?? ""}
                    </span>
                  </div>
                  {doc.decisionIds.length > 0 ? (
                    <div className="npk-chip-grid">
                      {doc.decisionIds.slice(0, 6).map((d) =>
                        onSearch ? (
                          <button
                            key={d}
                            type="button"
                            className="npk-badge npk-badge-info"
                            style={{ cursor: "pointer" }}
                            onClick={() => searchFor(d)}
                          >
                            {d}
                          </button>
                        ) : (
                          <span key={d} className="npk-badge npk-badge-info">
                            {d}
                          </span>
                        ),
                      )}
                    </div>
                  ) : null}
                  <Markdown
                    text={doc.markdownExcerpt}
                    heading={doc.title}
                    {...(sectionId !== null && onOpenSection
                      ? { onFollow: (link: string) => onOpenSection(sectionId, link) }
                      : {})}
                  />
                  {sectionId !== null && onOpenSection ? (
                    <button
                      type="button"
                      className="npk-btn"
                      onClick={() => onOpenSection(sectionId)}
                    >
                      Read whole section
                    </button>
                  ) : null}
                </div>
              );
            })}
          </div>
        </>
      )}
    </div>
  );
}
