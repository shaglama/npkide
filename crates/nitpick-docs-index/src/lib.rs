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
mod keywords;
mod search;
pub use cards::{closed_fences, literal_in, number_card, OperatorCard, TokenCard, NO_LITERAL};
pub use keywords::KeywordCard;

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

/// The beginning of a section. Of a longer one it is whole lines, or whole
/// sentences where a paragraph is one long line, so that no word and no mark is
/// cut in two, and it ends with an ellipsis.
fn excerpt(markdown: &str) -> String {
    let Some((end, _)) = markdown.char_indices().nth(EXCERPT_CHARS) else {
        return markdown.to_owned();
    };
    let head = match markdown[..end].rfind('\n').filter(|at| at * 2 > end) {
        Some(at) => markdown[..at].trim_end(),
        None => return cards::shortened(markdown, EXCERPT_CHARS),
    };
    let open_fence = head
        .lines()
        .filter(|line| line.trim_start().starts_with("```"))
        .count()
        % 2
        == 1;
    if !open_fence {
        return format!("{head}\n…");
    }
    // Closing the fence adds `\n``` ` (4 chars) ahead of `\n…` (2 chars).
    let mut kept = head;
    while kept.chars().count() + 6 > EXCERPT_CHARS + 2 {
        let Some(prev) = kept.rfind('\n') else {
            break;
        };
        kept = kept[..prev].trim_end();
    }
    format!("{}\n…", cards::closed_fences(kept))
}

/// The name by which a link refers to a heading, by GitHub's rule: the words
/// in lower case, without their marks and joined by hyphens.
fn anchor_of(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .flat_map(char::to_lowercase)
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

fn storage(error: impl std::fmt::Display) -> NitpickProtoError {
    NitpickProtoError::StorageOrIo {
        detail: format!("docs index: {error}"),
    }
}

pub struct OfflineDocsIndex {
    conn: Mutex<Connection>,
    /// Every section in bundle order; a section's id is its position here.
    sections: Vec<BundleEntry>,
    /// What each section is about, by the same id.
    subjects: Vec<search::Subject>,
    examples: Vec<RunnableExample>,
    /// The Operator Reference's table rows, by the operator's spelling.
    operators: BTreeMap<String, OperatorCard>,
    /// What each keyword does, by the keyword.
    keywords: BTreeMap<String, KeywordCard>,
}

impl std::fmt::Debug for OfflineDocsIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfflineDocsIndex")
            .field("operator_count", &self.operators.len())
            .field("keyword_count", &self.keywords.len())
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
            subjects: bundle.entries.iter().map(search::Subject::new).collect(),
            keywords: keywords::read_keyword_cards(&bundle.entries),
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
                .map(|card| (card.markdown(levels), card.section_id))
        })
    }

    /// What a keyword does, or a program's `main` or `failsafe`, with the
    /// section to read on in. Any other word has no card: a search finds some
    /// section for almost any word, and showing that under a local variable
    /// called `total` is noise.
    pub fn keyword_card(&self, word: &str) -> Option<&KeywordCard> {
        self.keywords.get(word)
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

    /// The section that a link in section `id` leads to, whole. Such a link
    /// names a file beside its own and may name a heading in it, as in
    /// `10_MODULES.md#sealed-and-hidden-fields`. `None` when the bundle does
    /// not have that file.
    pub fn linked_section(&self, id: u32, link: &str) -> Option<DocSection> {
        let from = self.sections.get(usize::try_from(id).ok()?)?;
        let (file, anchor) = link.split_once('#').unwrap_or((link, ""));
        let path = if file.is_empty() {
            from.rel_path.clone()
        } else {
            let mut folders: Vec<&str> = from.rel_path.split('/').collect();
            folders.pop();
            for part in file.split('/') {
                match part {
                    "." => {}
                    ".." => {
                        folders.pop()?;
                    }
                    _ => folders.push(part),
                }
            }
            folders.join("/")
        };
        let mut file = (0u32..)
            .zip(&self.sections)
            .filter(|(_, s)| s.source_kind == from.source_kind && s.rel_path == path)
            .peekable();
        // A heading that has been renamed since still leads to its page.
        let (top, _) = *file.peek()?;
        let named = file
            .find(|(_, s)| !anchor.is_empty() && anchor_of(&s.title) == anchor)
            .map(|(id, _)| id);
        self.section(named.unwrap_or(top))
    }

    /// The best match for a query, whole, for a reader that wants one page.
    pub fn best_section(&self, query: &str) -> ProtoResult<Option<DocSection>> {
        let best = self.find(query)?.first().copied();
        Ok(best
            .and_then(|id| u32::try_from(id).ok())
            .and_then(|id| self.section(id)))
    }

    pub fn list_runnable_examples(&self) -> &[RunnableExample] {
        &self.examples
    }

    pub fn load_runnable_example(&self, id: &str) -> Option<&RunnableExample> {
        self.examples.iter().find(|ex| ex.id == id)
    }

    /// The best match for a query, for a reader that wants its beginning.
    pub fn lookup(&self, query: &str) -> ProtoResult<Option<DocCard>> {
        Ok(self.search(query, 1)?.pop())
    }

    fn search(&self, query: &str, limit: usize) -> ProtoResult<Vec<DocCard>> {
        let found = self.find(query)?;
        let cards = found.into_iter().filter_map(|id| self.card(id));
        Ok(cards.take(limit).collect())
    }

    /// The ids of the sections for a query, the best first.
    fn find(&self, query: &str) -> ProtoResult<Vec<usize>> {
        let conn = self.conn.lock().map_err(storage)?;
        let mut found = search::find(&conn, &self.sections, &self.subjects, query)?;
        if let Some(about) = self.section_about(query) {
            found.retain(|id| *id != about);
            found.insert(0, about);
        }
        Ok(found)
    }

    /// The section about an operator or a keyword, where that is all the
    /// query asks for, or about several of one kind: `never fails`.
    fn section_about(&self, query: &str) -> Option<usize> {
        let mut sections = query.split_whitespace().map(|word| {
            let keyword = self.keywords.get(word).map(|card| card.section_id);
            keyword.or_else(|| self.operators.get(word).map(|card| card.section_id))
        });
        let about = sections.next()??;
        let all = sections.all(|section| section == Some(about));
        all.then_some(about)
            .and_then(|about| usize::try_from(about).ok())
    }

    fn card(&self, id: usize) -> Option<DocCard> {
        let section = self.sections.get(id)?;
        let tutorial = section.source_kind == "tutorial";
        Some(DocCard {
            title: section.title.clone(),
            tutorial_rel_path: tutorial.then(|| section.rel_path.clone()),
            spec_rel_path: (!tutorial).then(|| section.rel_path.clone()),
            decision_ids: section.decisions.clone(),
            markdown_excerpt: excerpt(&section.markdown),
            runnable_example_id: None,
            section_id: u32::try_from(id).ok(),
        })
    }
}

#[async_trait]
impl DocsIndexPort for OfflineDocsIndex {
    async fn search_docs(&self, query: &str, limit: usize) -> ProtoResult<Vec<DocCard>> {
        self.search(query, limit)
    }

    /// `None` for a code no section has, and for text that is no code: what a
    /// search finds for it would pass for its documentation.
    async fn doc_for_error_code(&self, error_code: &str) -> ProtoResult<Option<DocCard>> {
        search::error_code(error_code).map_or(Ok(None), |code| self.lookup(&code))
    }

    async fn doc_for_token(&self, token_text: &str) -> ProtoResult<Option<DocCard>> {
        self.lookup(token_text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_testkit::WorkClock;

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
            // The file has tables with a row for `tbb8` or `int32` too.
            assert!(!nitpick_syntax::is_keyword(&card.spelling));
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

    /// A refreshed bundle can rename a section or reword a line: the keywords
    /// that lose their place are named here.
    #[test]
    fn every_keyword_has_a_card_and_no_other_word() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        let mut words = nitpick_syntax::KEYWORDS.to_vec();
        words.extend(["main", "failsafe"]);
        let known = |word: &&str| idx.keyword_card(word).is_some();
        let lost: Vec<&&str> = words.iter().filter(|word| !known(word)).collect();
        assert!(lost.is_empty(), "{lost:?}");
        assert_eq!(idx.keywords.len(), words.len());
        for (word, card) in &idx.keywords {
            let shown = &card.markdown;
            assert!(shown.starts_with(&format!("**`{word}`**\n\n")), "{shown}");
            // Every card can be opened in the Docs pane, and says where.
            let section = idx.section(card.section_id);
            let file = section.map(|s| s.rel_path).unwrap_or_default();
            let file = file.rsplit('/').next().unwrap_or_default();
            assert!(shown.ends_with(&format!(" ({file})*")), "{shown}");
            // Nothing is cut inside a code span or a code block, and no link
            // is left that only the documentation's own pages could follow.
            assert_eq!(shown.matches('`').count() % 2, 0, "{shown}");
            assert!(!shown.contains("]("), "{shown}");
            assert!(shown.chars().count() < 1_200, "{shown}");
        }
        // A name of the program has none, even one that stands in many
        // sections, or is a keyword in another case.
        for name in ["total", "buffers", "tmp", "npk_failsafe", "While", ""] {
            assert_eq!(idx.keyword_card(name), None, "{name}");
        }
        Ok(())
    }

    #[test]
    fn a_keyword_card_tells_what_the_word_does() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        let shown = |word: &str| {
            let card = idx.keyword_card(word);
            card.map(|card| card.markdown.clone()).unwrap_or_default()
        };
        // The meaning and the example of a row of the cheat sheet.
        assert_eq!(
            shown("relay"),
            "**`relay`**\n\nYield the successful value, or return the same error to the caller; \
             like `fail`, not in `main`.\n\nExample: `int32:a = relay lookup(present); \
             int32:b = _^ lookup(present);`\n\n*Passing a failure up with `relay` (05_ERRORS.md)*"
        );
        // A list item, without its mark; a paragraph, up to the sentence that
        // introduces what is not shown.
        assert!(shown("is").contains("\n\n`is (cond) : a : b` is an expression that gives `a`"));
        let loops = shown("for");
        assert!(loops.contains("\n\n`for` goes through a range"), "{loops}");
        assert!(
            loops.contains("as shown below.)\n\nExample: `for ("),
            "{loops}"
        );
        // The beginning of a section, its code included.
        assert!(shown("error").contains("\n\n```nitpick\nerror:EOdd;\n```\n\n"));
        // A type's name alone is no example of its use.
        let flags = shown("oflags");
        assert!(!flags.contains("Example"), "{flags}");
        assert!(
            flags.contains("*8. Flag Types — the bitflag families as types (TYPE_REFERENCE.md)*")
        );
        // The functions that the language calls.
        assert!(shown("failsafe").contains("and every trap ends there"));
        assert!(shown("main").contains("takes the command line and returns an `int32`"));
        // The two words of a pair have their own headings and one meaning.
        assert_eq!(shown("then").replace("`then`**", "`end`**"), shown("end"));
        Ok(())
    }

    #[tokio::test]
    async fn offline_fts5_searches_under_10ms() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        let clock = WorkClock::start();
        let hits = idx.search_docs("failsafe", 5).await?;
        let elapsed = clock.elapsed();
        assert!(!hits.is_empty());
        assert!(elapsed.as_millis() < 20, "search took {elapsed:?}");

        assert!(idx.doc_for_token("wildx").await?.is_some());
        assert!(idx.load_runnable_example("01_hello").is_some());
        assert!(idx.load_runnable_example("03_pump_ctrl").is_some());
        assert!(idx.load_runnable_example("04_trapdemo").is_some());
        Ok(())
    }

    #[tokio::test]
    async fn an_error_code_is_found_however_the_documentation_writes_it() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        let full = idx.doc_for_error_code("NITPICK-REACH-002").await?;
        let id = full.and_then(|card| card.section_id);
        assert!(id.and_then(|id| idx.section(id)).is_some());
        // As the reference shortens it, and as someone types it.
        for short in ["REACH-002", "reach-002", " nitpick-reach-002 "] {
            let card = idx.doc_for_error_code(short).await?;
            assert_eq!(card.and_then(|card| card.section_id), id, "{short}");
            let hit = idx.search(short, 1)?.pop();
            assert_eq!(hit.and_then(|card| card.section_id), id, "{short}");
        }
        // This one stands nowhere in its long form.
        let short_only = idx.doc_for_error_code("NITPICK-TYPE-072").await?;
        assert!(short_only.is_some());
        // No section is passed off as being about a code it does not have.
        for none in [
            "NITPICK-NOPE-999",
            "NITPICK-%",
            "NITPICK-REACH-0021",
            "D-179",
            "",
        ] {
            assert!(idx.doc_for_error_code(none).await?.is_none(), "{none}");
        }
        Ok(())
    }

    /// The titles of the first sections found, each with its file.
    fn found(idx: &OfflineDocsIndex, query: &str, limit: usize) -> ProtoResult<Vec<String>> {
        let hits = idx.search(query, limit)?.into_iter();
        Ok(hits
            .map(|hit| {
                let path = hit.tutorial_rel_path.or(hit.spec_rel_path);
                format!("{} [{}]", hit.title, path.unwrap_or_default())
            })
            .collect())
    }

    #[test]
    fn what_teaches_or_specifies_comes_before_the_record() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        for query in [
            "failsafe",
            "List",
            "borrow",
            "loop invariant",
            "integer overflow",
            "template string",
            "how do I free memory",
        ] {
            let first = found(&idx, query, 1)?.pop().unwrap_or_default();
            assert!(!first.is_empty(), "{query}");
            assert!(!first.ends_with("DECISIONS.md]"), "{query}: {first}");
        }
        // A keyword, or several of one kind, asks for the section about them.
        for (query, title) in [
            ("in", "Walking a range or an array with `for`"),
            ("while", "Repeating with `while`"),
            ("never fails", "A function that can fail"),
            ("string", "A string owns its text"),
        ] {
            let first = found(&idx, query, 1)?.pop().unwrap_or_default();
            assert!(first.starts_with(title), "{query}: {first}");
        }
        // The number of a decision asks for that decision.
        for query in ["D-179", "d-179"] {
            let first = found(&idx, query, 1)?.pop().unwrap_or_default();
            assert!(first.starts_with("D-179 "), "{query}: {first}");
        }
        // Without a section that has all the words, some of them will do.
        assert!(!found(&idx, "quicksort of a borrow", 3)?.is_empty());
        assert_eq!(found(&idx, "quicksort", 3)?, [""; 0]);
        Ok(())
    }

    #[test]
    fn an_operator_can_be_searched_for() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        for (query, title) in [
            ("?!", "5. Result & Safety"),
            ("?|", "5. Result & Safety"),
            ("=>!", "7. Casting"),
            ("$$m", "6. Pointers & Memory"),
        ] {
            let first = found(&idx, query, 1)?.pop().unwrap_or_default();
            assert!(first.starts_with(title), "{query}: {first}");
        }
        // Beside words it narrows them down to the sections that have it.
        let with_words = found(&idx, "?! operator", 15)?;
        assert!(!with_words.is_empty());
        for hit in idx.search("?! operator", 15)? {
            let text = hit.section_id.and_then(|id| idx.section(id));
            assert!(text.is_some_and(|text| text.markdown.contains("?!")));
        }
        for query in ["$$m", "$$m claim", "$$i"] {
            let hits = idx.search(query, 15)?;
            assert!(!hits.is_empty());
            for hit in hits {
                let section = hit.section_id.and_then(|id| idx.section(id));
                assert!(
                    section.is_some_and(|s| s.markdown.contains(&query[..3])),
                    "{query}: {}",
                    hit.title
                );
            }
        }
        // Characters that mean something to the full-text search do not.
        for query in [
            "\"", "*", "a OR", "NEAR(", "^x", "title:", "- -", "(", "x < y", "\"a b",
        ] {
            found(&idx, query, 3)?;
        }
        assert_eq!(found(&idx, "  ", 3)?, [""; 0]);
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
        let hit = idx.search("zebra", 1)?;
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
    fn an_excerpt_ends_where_a_line_or_a_sentence_does() -> ProtoResult<()> {
        assert_eq!(excerpt("## Short\n\nAll of it."), "## Short\n\nAll of it.");
        let row = format!("| `a` | {} |\n", "x".repeat(90));
        let table = format!("## T\n\n| A | B |\n|---|---|\n{}", row.repeat(9));
        assert!(table.starts_with(excerpt(&table).trim_end_matches('…')));
        assert!(excerpt(&table).ends_with("x |\n…"), "{}", excerpt(&table));
        let sentence = "Größe is a `name` as any other. ";
        let paragraph = format!("## P\n\n{}", sentence.repeat(40));
        assert!(excerpt(&paragraph).ends_with("any other. …"));
        assert_eq!(excerpt(&"é".repeat(601)), format!("{} …", "é".repeat(600)));

        let idx = OfflineDocsIndex::from_bundled()?;
        for (id, section) in idx.sections.iter().enumerate() {
            let shown = idx.card(id).map(|c| c.markdown_excerpt);
            let shown = shown.ok_or_else(|| storage("no card"))?;
            let length = shown.chars().count();
            assert!(length <= EXCERPT_CHARS + 2, "{}: {length}", section.title);
            let whole = section.markdown.chars().count() <= EXCERPT_CHARS;
            assert_eq!(shown == section.markdown, whole, "{}", section.title);
            assert!(whole || shown.ends_with('…'), "{}", section.title);
            let fences = shown
                .lines()
                .filter(|line| line.trim_start().starts_with("```"))
                .count();
            assert_eq!(
                fences % 2,
                0,
                "unclosed code fence in excerpt of {}: {shown}",
                section.title
            );
        }
        Ok(())
    }

    #[test]
    fn sign_matching_checks_word_boundaries_and_ignores_table_pipes() -> ProtoResult<()> {
        let bundle = serde_json::json!({
            "entries": [
                entry("docs/a.md", "Table", 1, "| A | B |\n|---|---|\n| x | y |\n\n$$mut x"),
                entry("docs/b.md", "Bitwise", 1, "| Sign | Name |\n|---|---|\n| `\\|` | Bitwise OR |\n\n$$m x"),
            ],
            "examples": [],
        });
        let idx = OfflineDocsIndex::from_json(&bundle.to_string())?;
        assert_eq!(found(&idx, "$$m", 5)?, ["Bitwise [docs/b.md]"]);
        assert_eq!(found(&idx, "|", 5)?, ["Bitwise [docs/b.md]"]);
        Ok(())
    }

    #[test]
    fn a_link_leads_to_the_section_it_names() -> ProtoResult<()> {
        let bundle = serde_json::json!({
            "entries": [
                entry("docs/a.md", "Start", 1, "see [b](b.md)"),
                entry("docs/a.md", "`pick`, and *more*: all of it", 2, "arms"),
                entry("docs/b.md", "Other", 1, "intro"),
                entry("docs/b.md", "Snake_case and Größe", 3, "detail"),
                entry("top.md", "Top", 1, "above"),
            ],
            "examples": [],
        });
        let idx = OfflineDocsIndex::from_json(&bundle.to_string())?;
        let led = |from, link| idx.linked_section(from, link).map(|s| s.id);
        assert_eq!(led(0, "b.md"), Some(2));
        assert_eq!(led(0, "./b.md#snake_case-and-größe"), Some(3));
        assert_eq!(led(0, "#pick-and-more-all-of-it"), Some(1));
        assert_eq!(led(3, "../top.md"), Some(4));
        assert_eq!(led(4, "docs/a.md"), Some(0));
        // A heading that is gone leads to its page, a missing page nowhere.
        assert_eq!(led(0, "b.md#renamed-since"), Some(2));
        for nowhere in ["c.md", "../../b.md", "../b.md", "b.md/../../../x"] {
            assert_eq!(led(4, nowhere), None, "{nowhere}");
        }
        assert_eq!(led(9, "b.md"), None);
        Ok(())
    }

    /// Of the pages that the bundled documents link to, only the readmes of
    /// the examples are not in the bundle.
    #[test]
    fn links_between_the_bundled_documents_lead_somewhere() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        let mut followed = 0;
        for (id, section) in (0u32..).zip(&idx.sections) {
            for link in section.markdown.split("](").skip(1) {
                let link = link.split(')').next().unwrap_or_default();
                let file = link.split('#').next().unwrap_or_default();
                if !(file.ends_with(".md") || link.starts_with('#')) || link.contains(':') {
                    continue;
                }
                let found = idx.linked_section(id, link);
                if link.starts_with("examples/") {
                    assert!(found.is_none(), "{link}");
                    continue;
                }
                let led = found.ok_or_else(|| storage(format!("{link} leads nowhere")))?;
                assert!(file.is_empty() || led.rel_path.ends_with(file), "{link}");
                if let Some((_, anchor)) = link.split_once('#') {
                    assert_eq!(anchor_of(&led.title), anchor, "{link}");
                }
                followed += 1;
            }
        }
        assert!(followed > 50, "only {followed} links were looked at");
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
            .search("nitpick-smt-manifest v1", 20)?
            .iter()
            .all(|c| c.title != "nitpick-smt-manifest v1"));
        Ok(())
    }
}
