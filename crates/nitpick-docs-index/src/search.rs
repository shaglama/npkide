//! Which sections answer a question, the best one first.
//!
//! Two thirds of the bundled sections are design decisions: the record of how
//! the language came about, often of what was given up. They name everything,
//! so ranking by the text alone puts them in front of the sections that teach
//! or specify the thing. Here the text's rank counts, and with it whether the
//! section's title names what is asked for and which kind of file it is in.

use nitpick_proto::error::ProtoResult;
use rusqlite::Connection;

use crate::{storage, BundleEntry};

/// What the ranking needs to know about a section besides its text.
#[derive(Debug)]
pub(crate) struct Subject {
    /// Whether its file teaches or specifies the language. The others are its
    /// record: decisions, reviews, drafts that were compared.
    pub teaches: bool,
    /// The title without its number, its marks and the notes behind it, in
    /// lower case: `defer` for "4.5 `defer`".
    name: String,
    /// What the title shows as code: `limit<Rules>`.
    code: Vec<String>,
}

impl Subject {
    pub(crate) fn new(entry: &BundleEntry) -> Self {
        let file = entry.rel_path.rsplit('/').next().unwrap_or_default();
        let title = entry.title.replace('\\', "");
        let numbered = |c: char| c.is_ascii_digit() || matches!(c, '.' | 'a'..='d');
        let name = match title.split_once(' ') {
            Some((number, rest))
                if number.starts_with(|c: char| c.is_ascii_digit())
                    && number.chars().all(numbered) =>
            {
                rest
            }
            _ => title.as_str(),
        };
        let name = name.split(" (").next().unwrap_or(name);
        Self {
            teaches: entry.source_kind == "tutorial"
                || file.ends_with("_REFERENCE.md")
                || file == "SAFETY_ARCHITECTURE.md",
            name: name.replace('`', "").trim().to_lowercase(),
            code: title
                .split('`')
                .skip(1)
                .step_by(2)
                .map(str::to_owned)
                .collect(),
        }
    }

    /// Whether the title shows `asked` as code, alone or with what belongs to
    /// it: `limit` is named by `limit<Rules>`, `Rules` is not.
    fn names(&self, asked: &str) -> bool {
        self.code.iter().any(|code| {
            code.strip_prefix(asked)
                .is_some_and(|rest| !rest.starts_with(is_word) || !asked.ends_with(is_word))
                && (code == asked || asked.ends_with(is_word))
        })
    }

    /// How much more than its text's rank this section counts.
    fn weight(&self, asked: &str) -> f64 {
        let kind = if self.teaches { 1.0 } else { 0.4 };
        let title = if self.name == asked.to_lowercase() {
            4.0
        } else if self.names(asked) {
            3.0
        } else {
            1.0
        };
        kind * title
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The full form of an error code: the documentation often writes
/// `NITPICK-REACH-004` as REACH-004.
pub(crate) fn error_code(text: &str) -> Option<String> {
    let text = text.trim().to_ascii_uppercase();
    let short = text.strip_prefix("NITPICK-").unwrap_or(&text);
    let (family, number) = short.split_once('-')?;
    (family.len() > 1
        && family.chars().all(|c| c.is_ascii_uppercase())
        && number.len() == 3
        && number.chars().all(|c| c.is_ascii_digit()))
    .then(|| format!("NITPICK-{short}"))
}

/// Whether `sign` stands in the text as an operator of its own: `=>` does not
/// in `a =>! b`. In a table, a bar is written `\|`.
fn has_sign(text: &str, sign: &str) -> bool {
    let part = |c: char| c.is_ascii_punctuation() && !"`()[]{},;\"'\\".contains(c);
    let end_word = sign.ends_with(is_word);
    let stands = |haystack: &str, sign: &str| {
        haystack.match_indices(sign).any(|(at, _)| {
            !haystack[..at].ends_with(part)
                && !haystack[at + sign.len()..].starts_with(part)
                && (!end_word || !haystack[at + sign.len()..].starts_with(is_word))
        })
    };
    if sign == "|" {
        // Bare `|` separates Markdown table columns; only match escaped `\|`,
        // inline code spans inside table rows, or non-table lines.
        return stands(text, "\\|")
            || text.lines().any(|line| {
                if line.trim_start().starts_with('|') {
                    line.split('`')
                        .skip(1)
                        .step_by(2)
                        .any(|code| stands(code, "|"))
                } else {
                    stands(line, "|")
                }
            });
    }
    stands(text, sign) || (sign.contains('|') && stands(text, &sign.replace('|', "\\|")))
}

/// Words of a question that say nothing about its subject. The ones that are
/// keywords of Nitpick (`for`, `in`, `is`, `when`, `with`) are not here.
const SMALL_WORDS: [&str; 20] = [
    "a", "an", "and", "are", "be", "can", "do", "does", "how", "i", "it", "my", "of", "or", "the",
    "to", "what", "which", "why", "you",
];

/// The ids of the sections for `query`, the best first.
pub(crate) fn find(
    conn: &Connection,
    sections: &[BundleEntry],
    subjects: &[Subject],
    query: &str,
) -> ProtoResult<Vec<usize>> {
    let query = query.trim();
    let (mut words, signs): (Vec<&str>, Vec<&str>) = query
        .split_whitespace()
        // SQLite indexes the letter of a claim operator as a word on its
        // own, so a search for `$$m` would find every variable called `m`.
        .partition(|part| part.contains(char::is_alphanumeric) && !matches!(*part, "$$m" | "$$i"));
    let small = |word: &&str| SMALL_WORDS.contains(&word.to_lowercase().as_str());
    if !words.iter().all(small) {
        words.retain(|word| !small(word));
    }
    let with_signs = |id: &usize| {
        let text = sections.get(*id).map_or("", |s| s.markdown.as_str());
        signs.iter().all(|sign| has_sign(text, sign))
    };

    let mut found: Vec<(f64, usize)> = Vec::new();
    if let Some(code) = error_code(query) {
        found = ranked(conn, &format!("error_codes : {}", quoted(&code)))?;
    } else if !words.is_empty() {
        let quoted: Vec<String> = words.iter().map(|w| quoted(w)).collect();
        found = ranked(conn, &quoted.join(" AND "))?;
        if words.len() > 1 {
            // Behind them, the sections that have some of the words only.
            let known: Vec<usize> = found.iter().map(|(_, id)| *id).collect();
            let some = ranked(conn, &quoted.join(" OR "))?;
            let least = found.iter().map(|(rank, _)| *rank).fold(f64::MAX, f64::min);
            let best = some.iter().map(|(rank, _)| *rank).fold(0.0, f64::max);
            let scale = if found.is_empty() {
                1.0
            } else {
                least / best.max(f64::MIN_POSITIVE)
            };
            found.extend(
                some.into_iter()
                    .filter(|(_, id)| !known.contains(id))
                    .map(|(rank, id)| (rank * scale * 0.25, id)),
            );
        }
        if !signs.is_empty() && found.iter().any(|(_, id)| with_signs(id)) {
            found.retain(|(_, id)| with_signs(id));
        }
    }
    if found.is_empty() && !signs.is_empty() {
        found = (0..sections.len())
            .filter(with_signs)
            .map(|id| (1.0, id))
            .collect();
    }

    for (rank, id) in &mut found {
        if let Some(subject) = subjects.get(*id) {
            *rank *= subject.weight(query);
        }
        // "D-179" is the decision of that number, not one that refers to it.
        if starts_with_id(&sections[*id].title, query) {
            *rank = f64::INFINITY;
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    Ok(found.into_iter().map(|(_, id)| id).collect())
}

/// Whether a title begins with a decision's number, which is all of `query`.
fn starts_with_id(title: &str, query: &str) -> bool {
    query.starts_with(['D', 'd'])
        && query.contains('-')
        && title
            .get(..query.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(query))
        && title[query.len()..].starts_with(' ')
}

fn quoted(word: &str) -> String {
    format!("\"{}\"", word.replace('"', ""))
}

/// The sections that match, each with how well its text does.
fn ranked(conn: &Connection, matching: &str) -> ProtoResult<Vec<(f64, usize)>> {
    // The columns: title, source_kind, rel_path, markdown, decisions, error_codes.
    let mut statement = conn
        .prepare_cached(
            "SELECT rowid, -bm25(docs_fts, 8.0, 0.0, 0.5, 1.0, 1.0, 2.0)
             FROM docs_fts WHERE docs_fts MATCH ?1",
        )
        .map_err(storage)?;
    let rows = statement
        .query_map([matching], |row| Ok((row.get(1)?, row.get::<_, usize>(0)?)))
        .map_err(storage)?;
    rows.map(|row| {
        let (rank, rowid) = row.map_err(storage)?;
        Ok((rank, rowid.saturating_sub(1)))
    })
    .collect()
}
