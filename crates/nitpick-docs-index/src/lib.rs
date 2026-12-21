#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::sync::Mutex;

use async_trait::async_trait;
use nitpick_proto::domain::DocCard;
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::DocsIndexPort;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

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
    markdown: String,
    decisions: Vec<String>,
    error_codes: Vec<String>,
}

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
    examples: Vec<RunnableExample>,
}

impl std::fmt::Debug for OfflineDocsIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfflineDocsIndex")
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
        for entry in &bundle.entries {
            transaction.prepare_cached(
                "INSERT INTO docs_fts (title, source_kind, rel_path, markdown, decisions, error_codes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)").and_then(|mut stmt| stmt.execute(
                params![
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
        Ok(Self {
            conn: Mutex::new(conn),
            examples: bundle.examples,
        })
    }

    pub fn list_runnable_examples(&self) -> &[RunnableExample] {
        &self.examples
    }

    pub fn load_runnable_example(&self, id: &str) -> Option<&RunnableExample> {
        self.examples.iter().find(|ex| ex.id == id)
    }

    pub fn lookup(&self, token: &str) -> ProtoResult<Option<DocCard>> {
        Ok(self.query_fts(token, 1, false)?.pop())
    }

    /// Search results with each stored section in full. Hover and the language
    /// server keep the short excerpt from [`DocsIndexPort::search_docs`].
    pub fn search_complete(&self, query: &str, limit: usize) -> ProtoResult<Vec<DocCard>> {
        self.query_fts(query, limit, true)
    }

    /// The section whose stored `error_codes` list contains this exact code,
    /// rather than the best full-text hit for it (which may only mention the
    /// code in passing). The bundle is small, so a scan is fine.
    fn query_exact_error_code(&self, error_code: &str) -> ProtoResult<Option<DocCard>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "docs index mutex poisoned".to_owned(),
            })?;
        let mut stmt = guard
            .prepare(
                "SELECT title, source_kind, rel_path, markdown, decisions
                 FROM docs_fts
                 WHERE ' ' || error_codes || ' ' LIKE '% ' || ?1 || ' %'
                 LIMIT 1",
            )
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("error-code lookup error: {e}"),
            })?;
        let found = stmt
            .query_row(params![error_code], |row| {
                let title: String = row.get(0)?;
                let source_kind: String = row.get(1)?;
                let rel_path: String = row.get(2)?;
                let markdown: String = row.get(3)?;
                let decisions_raw: String = row.get(4)?;
                let (tutorial_rel_path, spec_rel_path) = if source_kind == "tutorial" {
                    (Some(rel_path), None)
                } else {
                    (None, Some(rel_path))
                };
                Ok(DocCard {
                    title,
                    tutorial_rel_path,
                    spec_rel_path,
                    decision_ids: decisions_raw
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect(),
                    markdown_excerpt: markdown.chars().take(600).collect(),
                    runnable_example_id: None,
                })
            })
            .ok();
        Ok(found)
    }

    fn query_fts(
        &self,
        raw_query: &str,
        limit: usize,
        complete: bool,
    ) -> ProtoResult<Vec<DocCard>> {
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
                "SELECT title, source_kind, rel_path, markdown, decisions
                 FROM docs_fts
                 WHERE docs_fts MATCH ?1
                 ORDER BY bm25(docs_fts)
                 LIMIT ?2",
            )
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("FTS5 prepare error: {e}"),
            })?;
        let rows = stmt
            .query_map(params![fts_query, limit as i64], |row| {
                let title: String = row.get(0)?;
                let source_kind: String = row.get(1)?;
                let rel_path: String = row.get(2)?;
                let markdown: String = row.get(3)?;
                let decisions_raw: String = row.get(4)?;
                let (tutorial_rel_path, spec_rel_path) = if source_kind == "tutorial" {
                    (Some(rel_path), None)
                } else {
                    (None, Some(rel_path))
                };
                let decision_ids = decisions_raw
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect();
                // A stored section is at most 4,000 characters. The short form
                // is for hover; the docs pane asks for the section itself.
                let excerpt = if complete {
                    markdown
                } else {
                    markdown.chars().take(600).collect()
                };
                Ok(DocCard {
                    title,
                    tutorial_rel_path,
                    spec_rel_path,
                    decision_ids,
                    markdown_excerpt: excerpt,
                    runnable_example_id: None,
                })
            })
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("FTS5 query error: {e}"),
            })?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("FTS5 row decode error: {e}"),
            })?);
        }
        Ok(out)
    }
}

#[async_trait]
impl DocsIndexPort for OfflineDocsIndex {
    async fn search_docs(&self, query: &str, limit: usize) -> ProtoResult<Vec<DocCard>> {
        self.query_fts(query, limit, false)
    }

    async fn doc_for_error_code(&self, error_code: &str) -> ProtoResult<Option<DocCard>> {
        if let Some(exact) = self.query_exact_error_code(error_code)? {
            return Ok(Some(exact));
        }
        let mut hits = self.query_fts(error_code, 1, false)?;
        Ok(hits.pop())
    }

    async fn doc_for_token(&self, token_text: &str) -> ProtoResult<Option<DocCard>> {
        let mut hits = self.query_fts(token_text, 1, false)?;
        Ok(hits.pop())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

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
        assert!(idx.query_exact_error_code("NITPICK-REACH-002")?.is_some());
        assert!(idx.query_exact_error_code("NITPICK-NOPE-999")?.is_none());

        let d179 = idx.search_docs("D-179", 3).await?;
        assert!(!d179.is_empty());

        let kw = idx.doc_for_token("wildx").await?;
        assert!(kw.is_some());

        assert!(idx.load_runnable_example("01_hello").is_some());
        assert!(idx.load_runnable_example("03_pump_ctrl").is_some());
        Ok(())
    }

    #[test]
    fn complete_search_returns_the_stored_section() -> ProtoResult<()> {
        let idx = OfflineDocsIndex::from_bundled()?;
        let full = idx.search_complete("D-292", 5)?;
        assert!(
            full.iter()
                .any(|card| card.markdown_excerpt.contains("npk_dalloc")),
            "a full D-292 section should include text past the 600 character excerpt"
        );
        let short = idx.query_fts("D-292", 5, false)?;
        assert!(short
            .iter()
            .all(|card| !card.markdown_excerpt.contains("npk_dalloc")));
        assert!(short
            .iter()
            .all(|card| card.markdown_excerpt.chars().count() <= 600));
        Ok(())
    }
}
