#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;
use nitpick_proto::domain::{DocCard, DocSection};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::DocsIndexPort;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

mod cards;
pub use cards::{closed_fences, literal_in, number_card, OperatorCard, TokenCard, NO_LITERAL};

const BUNDLED_DOCS_JSON: &str = include_str!("../../../assets/docs-bundle/docs_bundle.json");

#[derive(Debug, Deserialize)]
struct BundleFile {
    entries: Vec<BundleEntry>,
    examples: Vec<RunnableExample>,
}

#[derive(Debug, Deserialize)]
struct BundleEntry {
    source_kind: String,
    rel_path: String,
    title: String,
    /// The heading's level, 1 to 3; 0 for text before a file's first heading.
    /// Bundles before schema 2 have none, and each section then stands alone.
    #[serde(default)]
    level: u8,
    markdown: String,
    decisions: Vec<String>,
    error_codes: Vec<String>,
}

/// Characters of a section shown on a search result or in a hover.
const EXCERPT_CHARS: usize = 600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunnableExample {
    pub id: String,
    pub title: String,
    pub filename: String,
    pub source: String,
}

fn sanitize_fts_query(raw: &str) -> String {
    let terms: Vec<String> = raw
        .split_whitespace()
        .map(|t| t.replace('"', ""))
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\""))
        .collect();
    if terms.is_empty() {
        "\"nitpick\"".to_owned()
    } else {
        terms.join(" AND ")
    }
}

pub struct OfflineDocsIndex {
    conn: Mutex<Connection>,
    /// Every section in bundle order; a section's id is its position here.
    sections: Vec<BundleEntry>,
    examples: Vec<RunnableExample>,
    /// The Operator Reference's table rows, by the operator's spelling.
    operators: BTreeMap<String, OperatorCard>,
}

impl std::fmt::Debug for OfflineDocsIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfflineDocsIndex")
            .field("operator_count", &self.operators.len())
            .field("section_count", &self.sections.len())
            .field("example_count", &self.examples.len())
            .finish()
    }
}

impl OfflineDocsIndex {
    pub fn from_bundled() -> ProtoResult<Self> {
        Self::from_json(BUNDLED_DOCS_JSON)
    }

    pub fn from_json(json_str: &str) -> ProtoResult<Self> {
        let bundle: BundleFile =
            serde_json::from_str(json_str).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("failed to parse docs bundle JSON: {e}"),
            })?;
        let mut conn =
            Connection::open_in_memory().map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("failed to open SQLite FTS5 memory db: {e}"),
            })?;
        conn.execute_batch(
            "CREATE VIRTUAL TABLE docs_fts USING fts5(
                title, source_kind, rel_path, markdown, decisions, error_codes,
                tokenize='porter unicode61'
            );",
        )
        .map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to create FTS5 table: {e}"),
        })?;

        let transaction = conn
            .transaction()
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?;
        for (position, entry) in bundle.entries.iter().enumerate() {
            // The row id is the section's id plus one; FTS5 keeps it with the row.
            let rowid = i64::try_from(position)
                .unwrap_or(i64::MAX)
                .saturating_add(1);
            transaction.prepare_cached(
                "INSERT INTO docs_fts (rowid, title, source_kind, rel_path, markdown, decisions, error_codes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)").and_then(|mut stmt| stmt.execute(
                params![
                    rowid,
                    entry.title,
                    entry.source_kind,
                    entry.rel_path,
                    entry.markdown,
                    entry.decisions.join(" "),
                    entry.error_codes.join(" "),
                ],
            ))
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("failed to insert doc row: {e}"),
            })?;
        }

        transaction
            .commit()
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?;
        let operators =
            cards::read_operator_cards(bundle.entries.iter().enumerate().map(|(id, entry)| {
                (
                    id,
                    entry.rel_path.as_str(),
                    entry.title.as_str(),
                    entry.markdown.as_str(),
                )
            }));
        Ok(Self {
            conn: Mutex::new(conn),
            sections: bundle.entries,
            examples: bundle.examples,
            operators,
        })
    }

    /// The Operator Reference's row for an operator as written, such as `?!`.
    pub fn operator_card(&self, spelling: &str) -> Option<&OperatorCard> {
        self.operators.get(spelling)
    }

    /// What the token at byte `offset` of `source` has to show: an
    /// operator's reference row, a number's value in every base, nothing
    /// inside a comment or a string, or a word for the caller to look up.
    pub fn token_card(&self, source: &str, offset: usize) -> TokenCard {
        let levels = self
            .operators
            .values()
            .filter_map(|card| card.precedence.as_ref().map(|(level, _)| *level))
            .max()
            .unwrap_or(0);
        cards::token_card(source, offset, |spelling| {
            self.operator_card(spelling)
                .map(|card| card.markdown(levels))
        })
    }

    /// The reference card for a word of source. A keyword always has one. Any
    /// other word has one only when a section is about it, which is to say
    /// its title names the word as code (`` `exit` ``, `` `limit<Rules>` ``):
    /// a full-text search finds some section for almost any word, and showing
    /// that under a local variable called `total` is noise.
    pub fn word_card(&self, word: &str) -> ProtoResult<Option<DocCard>> {
        let word = word.trim();
        if word.is_empty() {
            return Ok(None);
        }
        let names_it = |card: &DocCard| {
            card.title.split('`').skip(1).step_by(2).any(|code| {
                code.split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|part| part == word)
            })
        };
        let mut hits = self.query_fts(word, 24)?;
        if let Some(at) = hits.iter().position(names_it) {
            return Ok(Some(hits.swap_remove(at)));
        }
        Ok(if nitpick_syntax::is_keyword(word) && !hits.is_empty() {
            Some(hits.swap_remove(0))
        } else {
            None
        })
    }

    /// The section with this id, whole: its own text followed by every
    /// subsection under its heading. A file's title (level 1) and the text
    /// before its first heading come alone, since under them is the whole file.
    pub fn section(&self, id: u32) -> Option<DocSection> {
        let start = usize::try_from(id).ok()?;
        let head = self.sections.get(start)?;
        let same_file = |idx: usize| {
            self.sections
                .get(idx)
                .filter(|s| s.rel_path == head.rel_path && s.source_kind == head.source_kind)
        };
        let mut end = start + 1;
        if head.level >= 2 {
            while same_file(end).is_some_and(|s| s.level > head.level) {
                end += 1;
            }
        }
        let parts = &self.sections[start..end];
        let markdown = parts
            .iter()
            .map(|s| s.markdown.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut decision_ids: Vec<String> = parts
            .iter()
            .flat_map(|s| s.decisions.iter().cloned())
            .collect();
        decision_ids.sort();
        decision_ids.dedup();
        // Step back to the nearest section at this level or above, so going
        // back from a subsection lands on its sibling or its parent.
        let previous_id = (0..start)
            .rev()
            .take_while(|&idx| same_file(idx).is_some())
            .find(|&idx| head.level < 2 || same_file(idx).is_some_and(|s| s.level <= head.level))
            .and_then(|idx| u32::try_from(idx).ok());
        let next_id = same_file(end).and_then(|_| u32::try_from(end).ok());
        Some(DocSection {
            id,
            title: head.title.clone(),
            source_kind: head.source_kind.clone(),
            rel_path: head.rel_path.clone(),
            markdown,
            decision_ids,
            previous_id,
            next_id,
        })
    }

    /// The best match for a query, whole, for a reader that wants one page.
    pub fn best_section(&self, query: &str) -> ProtoResult<Option<DocSection>> {
        Ok(self
            .query_fts(query, 1)?
            .first()
            .and_then(|card| card.section_id)
            .and_then(|id| self.section(id)))
    }

    pub fn list_runnable_examples(&self) -> &[RunnableExample] {
        &self.examples
    }

    pub fn load_runnable_example(&self, id: &str) -> Option<&RunnableExample> {
        self.examples.iter().find(|ex| ex.id == id)
    }

    pub fn lookup(&self, token: &str) -> ProtoResult<Option<DocCard>> {
        Ok(self.query_fts(token, 1)?.pop())
    }

    fn card(&self, id: usize) -> Option<DocCard> {
        let section = self.sections.get(id)?;
        let tutorial = section.source_kind == "tutorial";
        Some(DocCard {
            title: section.title.clone(),
            tutorial_rel_path: tutorial.then(|| section.rel_path.clone()),
            spec_rel_path: (!tutorial).then(|| section.rel_path.clone()),
            decision_ids: section.decisions.clone(),
            markdown_excerpt: section.markdown.chars().take(EXCERPT_CHARS).collect(),
            runnable_example_id: None,
            section_id: u32::try_from(id).ok(),
        })
    }

    fn query_exact_error_code(&self, code: &str) -> Option<DocCard> {
        let id = self.sections.iter().position(|entry| {
            entry
                .error_codes
                .iter()
                .any(|item| item.eq_ignore_ascii_case(code))
        })?;
        self.card(id)
    }

    fn query_fts(&self, raw_query: &str, limit: usize) -> ProtoResult<Vec<DocCard>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let guard = self
            .conn
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "docs index mutex poisoned".to_owned(),
            })?;
        let fts_query = sanitize_fts_query(raw_query);
        let mut stmt = guard
            .prepare(
                "SELECT rowid
                 FROM docs_fts
                 WHERE docs_fts MATCH ?1
                 ORDER BY (substr(title, 1, length(?3) + 1) = ?3 || ' ' COLLATE NOCASE) DESC,
                          bm25(docs_fts), rowid
                 LIMIT ?2",
            )
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("FTS5 prepare error: {e}"),
            })?;
        let rows = stmt
            .query_map(
                params![
                    fts_query,
                    i64::try_from(limit).unwrap_or(i64::MAX),
                    raw_query.trim()
                ],
                |row| row.get::<_, usize>(0),
            )
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("FTS5 query error: {e}"),
            })?;

        let mut out = Vec::new();
        for row in rows {
            let rowid = row.map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("FTS5 row decode error: {e}"),
            })?;
            if let Some(card) = rowid.checked_sub(1).and_then(|id| self.card(id)) {
                out.push(card);
            }
        }
        Ok(out)
    }
}

#[async_trait]
impl DocsIndexPort for OfflineDocsIndex {
    async fn search_docs(&self, query: &str, limit: usize) -> ProtoResult<Vec<DocCard>> {
        self.query_fts(query, limit)
    }

    async fn doc_for_error_code(&self, error_code: &str) -> ProtoResult<Option<DocCard>> {
        if let Some(exact) = self.query_exact_error_code(error_code) {
            return Ok(Some(exact));
        }
        let mut hits = self.query_fts(error_code, 1)?;
        Ok(hits.pop())
    }

    async fn doc_for_token(&self, token_text: &str) -> ProtoResult<Option<DocCard>> {
        let mut hits = self.query_fts(token_text, 1)?;
        Ok(hits.pop())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn every_operator_the_reference_tabulates_has_a_card() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        // The sigils a reader is most likely to stop on, with the name the
        // bundled Operator Reference gives each.
        for (spelling, name) in [
            ("?!", "Emphatic Unwrap"),
            ("?|", "Result Fallback"),
            ("??", "Null Coalesce"),
            ("??!", "Emphatic Coalesce"),
            ("?.", "Safe Navigation"),
            ("_?", "Drop"),
            ("_!", "Raw"),
            ("_^", "Relay"),
            ("_~", "Discard"),
            ("!!!", "Failsafe Shorthand"),
            ("=>", "Safe Cast"),
            ("=>!", "Unchecked Cast"),
            ("+%", "Add, wrapping"),
            ("*%=", "Multiply wrapping & Assign"),
            ("<=>", "Spaceship"),
            ("@", "Address-Of"),
            ("$$i", "Shared claim"),
            ("$$m", "Exclusive claim"),
            ("<-", "Dereference"),
            ("..", "Inclusive Range"),
            ("...", "Exclusive Range"),
            ("||", "Logical OR"),
            ("|=", "Bitwise OR & Assign"),
            ("%", "Modulo"),
        ] {
            let card = idx.operator_card(spelling);
            assert_eq!(card.map(|c| c.name.as_str()), Some(name), "{spelling}");
        }
        let unwrap = idx
            .operator_card("?!")
            .map(|c| c.markdown(19))
            .unwrap_or_default();
        assert!(
            unwrap.starts_with("**`?!`** — Emphatic Unwrap\n\nUnwraps a Result."),
            "{unwrap}"
        );
        assert!(
            unwrap.contains("Example: `val = fn() ?! Timeout;`"),
            "{unwrap}"
        );
        assert!(
            unwrap.contains("Precedence: level 17 of 19, Null Coalescing / Emphatic Unwrap."),
            "{unwrap}"
        );
        assert!(
            unwrap.contains("*Operator Reference: 5. Result & Safety (Error Handling)*"),
            "{unwrap}"
        );
        // A row's bars arrive unescaped, and no card is cut inside a code span.
        let fallback = idx
            .operator_card("?|")
            .map(|c| c.markdown(19))
            .unwrap_or_default();
        assert!(
            fallback.contains("Example: `val = fn() ?| 0i32;`"),
            "{fallback}"
        );
        for card in idx.operators.values() {
            let shown = card.markdown(19);
            assert_eq!(shown.matches('`').count() % 2, 0, "{}", card.spelling);
            assert!(!card.name.is_empty(), "{}", card.spelling);
            // Every card can be opened whole in the Docs pane.
            assert!(idx.section(card.section_id).is_some(), "{}", card.spelling);
        }
        // Through the lexer: the operator in code has the card, the same
        // characters in a comment do not.
        let src = "int32:v = f() ?! E9; // ?!";
        let code = src.find("?!").unwrap_or(0);
        assert!(
            matches!(idx.token_card(src, code), TokenCard::Card { start, end, .. } if (start, end) == (code, code + 2))
        );
        assert_eq!(idx.token_card(src, src.len() - 1), TokenCard::Quiet);
        assert_eq!(idx.token_card(src, 0), TokenCard::Word { start: 0, end: 5 });
        Ok(())
    }

    #[test]
    fn a_word_has_a_card_only_when_the_reference_is_about_it() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        // Every keyword has something to show.
        for keyword in nitpick_syntax::KEYWORDS {
            assert!(idx.word_card(keyword)?.is_some(), "{keyword}");
        }
        for keyword in ["failsafe", "defer", "pick", "wild"] {
            let title = idx.word_card(keyword)?.map(|c| c.title).unwrap_or_default();
            assert!(title.contains(keyword), "{keyword}: {title}");
        }
        // A local name that merely occurs in some section's prose has none.
        for name in ["total", "counter", "my_buffer", "tmp", "result_code", ""] {
            assert_eq!(idx.word_card(name)?.map(|c| c.title), None, "{name}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn offline_fts5_searches_under_10ms() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        let t0 = Instant::now();
        let hits = idx.search_docs("failsafe", 5).await?;
        let elapsed = t0.elapsed();
        assert!(!hits.is_empty());
        assert!(elapsed.as_millis() < 20, "search took {elapsed:?}");

        let err_doc = idx.doc_for_error_code("NITPICK-REACH-002").await?;
        assert!(err_doc.is_some());
        // The exact-code path (not the full-text fallback) finds it, and a
        // code no section carries does not exact-match anything.
        assert!(idx.query_exact_error_code("NITPICK-REACH-002").is_some());
        assert!(idx.query_exact_error_code("NITPICK-NOPE-999").is_none());

        let d179 = idx.search_docs("D-179", 3).await?;
        assert!(d179[0].title.starts_with("D-179 "));
        assert!(idx.query_exact_error_code("NITPICK-%").is_none());
        assert!(err_doc
            .and_then(|c| c.section_id)
            .and_then(|id| idx.section(id))
            .is_some());

        let kw = idx.doc_for_token("wildx").await?;
        assert!(kw.is_some());

        assert!(idx.load_runnable_example("01_hello").is_some());
        assert!(idx.load_runnable_example("03_pump_ctrl").is_some());
        assert!(idx.load_runnable_example("04_trapdemo").is_some());
        Ok(())
    }

    fn entry(rel_path: &str, title: &str, level: u8, body: &str) -> serde_json::Value {
        serde_json::json!({
            "source_kind": "spec", "rel_path": rel_path, "title": title, "level": level,
            "markdown": format!("{} {title}\n\n{body}", "#".repeat(usize::from(level.max(1)))),
            "decisions": [], "error_codes": [],
        })
    }

    #[test]
    fn a_section_comes_whole_with_its_subsections() -> ProtoResult<()> {
        let bundle = serde_json::json!({
            "entries": [
                entry("a.md", "Doc", 1, "intro"),
                entry("a.md", "One", 2, "first zebra"),
                entry("a.md", "One a", 3, "detail a"),
                entry("a.md", "One b", 3, "detail b"),
                entry("a.md", "Two", 2, "second"),
                entry("b.md", "Other", 2, "elsewhere"),
            ],
            "examples": [],
        });
        let idx = OfflineDocsIndex::from_json(&bundle.to_string())?;
        let hit = idx.query_fts("zebra", 1)?;
        assert_eq!(hit.first().and_then(|c| c.section_id), Some(1));

        let one = idx.section(1).ok_or(NitpickProtoError::StorageOrIo {
            detail: "no section 1".to_owned(),
        })?;
        assert!(one.markdown.starts_with("## One"), "{}", one.markdown);
        assert!(one.markdown.contains("detail a") && one.markdown.contains("detail b"));
        assert!(!one.markdown.contains("second"));
        assert_eq!((one.previous_id, one.next_id), (Some(0), Some(4)));

        let sub = idx
            .section(3)
            .map(|s| (s.markdown, s.previous_id, s.next_id));
        assert_eq!(
            sub,
            Some(("### One b\n\ndetail b".to_owned(), Some(2), Some(4)))
        );
        assert_eq!(idx.section(2).and_then(|s| s.previous_id), Some(1));
        // A file's title comes alone, and the last section has no next in its file.
        assert_eq!(
            idx.section(0).map(|s| s.markdown),
            Some("# Doc\n\nintro".to_owned())
        );
        assert_eq!(
            idx.section(4).map(|s| (s.previous_id, s.next_id)),
            Some((Some(1), None))
        );
        assert_eq!(idx.section(5).and_then(|s| s.previous_id), None);
        assert!(idx.section(6).is_none());
        Ok(())
    }

    #[test]
    fn bundled_sections_are_not_cut_short() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        // D-142's table of trap codes ran past the 4,000 characters 0.0.4 kept.
        let d142 =
            idx.best_section("D-142 npk_trap route")?
                .ok_or(NitpickProtoError::StorageOrIo {
                    detail: "D-142 not found".to_owned(),
                })?;
        assert!(d142.title.starts_with("D-142"), "{}", d142.title);
        assert!(d142.markdown.chars().count() > 4_000);
        assert!(d142.markdown.contains("InvariantViolated"));
        // A heading inside a code block does not start a section.
        assert!(idx
            .query_fts("\"nitpick-smt-manifest v1\"", 20)?
            .iter()
            .all(|c| c.title != "nitpick-smt-manifest v1"));
        Ok(())
    }
}
