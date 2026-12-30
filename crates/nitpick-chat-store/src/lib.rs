#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use nitpick_proto::domain::{
    AwaitReplyStatus, ChatMessageRecord, ChatRole, McpChatAwaitReplyResponse,
    McpChatPostMessageRequest, StreamChunkMeta,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::ChatStorePort;
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use tokio::sync::Notify;

fn now_utc_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    iso_utc(secs)
}

/// `2026-12-21T05:04:03Z` for seconds since the Unix epoch. The date comes
/// from the usual days-to-civil conversion, so no calendar crate is needed.
fn iso_utc(epoch_secs: u64) -> String {
    let days = epoch_secs / 86_400;
    let secs_of_day = epoch_secs % 86_400;
    // Shift the epoch to 0000-03-01 so a leap day is the last day of its year.
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs_of_day / 3_600,
        secs_of_day % 3_600 / 60,
        secs_of_day % 60
    )
}

fn role_to_str(role: ChatRole) -> &'static str {
    match role {
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
        ChatRole::Auditor => "auditor",
        ChatRole::System => "system",
    }
}

fn role_from_str(s: &str) -> ChatRole {
    match s {
        "user" => ChatRole::User,
        "auditor" => ChatRole::Auditor,
        "system" => ChatRole::System,
        _ => ChatRole::Assistant,
    }
}

pub struct SqliteChatStore {
    conn: Mutex<Connection>,
    reply_notify: Notify,
}

impl std::fmt::Debug for SqliteChatStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteChatStore").finish()
    }
}

fn storage_error(error: impl ToString) -> NitpickProtoError {
    NitpickProtoError::StorageOrIo {
        detail: error.to_string(),
    }
}

fn invalid_request(detail: &str) -> NitpickProtoError {
    NitpickProtoError::InvalidChatRequest {
        detail: detail.to_owned(),
    }
}

fn message(row: &Row<'_>) -> rusqlite::Result<ChatMessageRecord> {
    let stream = match row.get::<_, Option<bool>>("stream_final")? {
        Some(is_final) => Some(StreamChunkMeta {
            chunk_index: row.get("chunk_index")?,
            is_final,
        }),
        None => None,
    };
    let quick_choices = row
        .get::<_, Option<String>>("quick_choices")?
        .map(|json| serde_json::from_str(&json))
        .transpose()
        .map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(
                row.as_ref()
                    .column_index("quick_choices")
                    .unwrap_or_default(),
                rusqlite::types::Type::Text,
                Box::new(err),
            )
        })?;
    Ok(ChatMessageRecord {
        seq: row.get("seq")?,
        msg_id: row.get("msg_id")?,
        thread_id: row.get("thread_id")?,
        role: role_from_str(&row.get::<_, String>("role")?),
        agent_badge: row.get("agent_badge")?,
        markdown: row.get("markdown")?,
        diff_proposal_id: row.get("diff_proposal_id")?,
        timestamp_utc: row.get("timestamp_utc")?,
        stream,
        quick_choices,
    })
}

fn init_schema(conn: &mut Connection) -> rusqlite::Result<()> {
    // SQLite requires a table rebuild to replace the old UNIQUE constraint.
    // Hold the writer lock from schema detection through migration.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let legacy = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='chat_messages' AND type='table')",
        [],
        |row| row.get::<_, bool>(0),
    )? && !tx
        .prepare("SELECT * FROM chat_messages")?
        .column_names()
        .contains(&"stream_final");
    if legacy {
        tx.execute_batch("ALTER TABLE chat_messages RENAME TO chat_messages_legacy;")?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_messages (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            msg_id TEXT NOT NULL,
            thread_id TEXT NOT NULL,
            role TEXT NOT NULL,
            agent_badge TEXT NOT NULL,
            markdown TEXT NOT NULL,
            correlation_id TEXT NOT NULL,
            chunk_index INTEGER NOT NULL,
            diff_proposal_id TEXT,
            timestamp_utc TEXT NOT NULL,
            stream_final INTEGER,
            quick_choices TEXT,
            first_seq INTEGER,
            UNIQUE(thread_id, correlation_id)
        );",
    )?;
    let placed = tx
        .prepare("SELECT * FROM chat_messages")?
        .column_names()
        .contains(&"first_seq");
    if !placed {
        tx.execute_batch("ALTER TABLE chat_messages ADD COLUMN first_seq INTEGER;")?;
    }
    if legacy {
        // The old schema discarded the final flag. Treat historical streams as
        // complete and retain their last seq so existing read cursors still work.
        tx.execute_batch(
            "INSERT INTO chat_messages
                (seq, msg_id, thread_id, role, agent_badge, markdown, correlation_id,
                 chunk_index, diff_proposal_id, timestamp_utc, stream_final, first_seq)
             SELECT MAX(seq),
                    CASE WHEN COUNT(*) = 1 THEN msg_id ELSE correlation_id || '_0' END,
                    thread_id, role, agent_badge,
                    group_concat(markdown, '' ORDER BY chunk_index),
                    correlation_id, MAX(chunk_index), diff_proposal_id, MIN(timestamp_utc),
                    CASE WHEN MAX(chunk_index) > 0 THEN 1 END,
                    CASE WHEN COUNT(*) > 1 THEN MIN(seq) END
             FROM chat_messages_legacy GROUP BY thread_id, correlation_id;
             DROP TABLE chat_messages_legacy;",
        )?;
    }
    tx.execute_batch("CREATE INDEX IF NOT EXISTS thread_seq ON chat_messages(thread_id, seq);")?;
    tx.commit()
}

impl SqliteChatStore {
    pub fn in_memory() -> ProtoResult<Self> {
        let conn = Connection::open_in_memory().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to open chat sqlite: {e}"),
        })?;
        Self::init(conn)
    }

    pub fn open_file(path: &Path) -> ProtoResult<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to open chat sqlite {}: {e}", path.display()),
        })?;
        let _ = conn.busy_timeout(Duration::from_millis(2_000));
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL;");
        Self::init(conn)
    }

    fn init(mut conn: Connection) -> ProtoResult<Self> {
        init_schema(&mut conn).map_err(storage_error)?;
        Ok(Self {
            conn: Mutex::new(conn),
            reply_notify: Notify::new(),
        })
    }

    fn connection(&self) -> ProtoResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(storage_error)
    }

    pub fn list_threads(&self) -> ProtoResult<Vec<String>> {
        let guard = self.connection()?;
        let mut stmt = guard
            .prepare(
                "SELECT thread_id FROM chat_messages UNION SELECT 'default' ORDER BY thread_id",
            )
            .map_err(storage_error)?;
        let rows = stmt.query_map([], |r| r.get(0)).map_err(storage_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage_error)
    }

    /// Grows with every new message and every chunk added to one, in any
    /// thread. While it stays the same, so does everything that can be read.
    pub fn revision(&self) -> ProtoResult<u64> {
        self.connection()?
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM chat_messages",
                [],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }

    pub fn submit_user_reply(
        &self,
        thread_id: &str,
        markdown: &str,
    ) -> ProtoResult<ChatMessageRecord> {
        let record =
            self.insert_message(thread_id, ChatRole::User, "User", markdown, "", None, None)?;
        self.reply_notify.notify_waiters();
        Ok(record)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_message(
        &self,
        thread_id: &str,
        role: ChatRole,
        agent_badge: &str,
        markdown: &str,
        correlation_id: &str,
        stream: Option<&StreamChunkMeta>,
        quick_choices: Option<&[String]>,
    ) -> ProtoResult<ChatMessageRecord> {
        if stream.is_some() && correlation_id.trim().is_empty() {
            return Err(invalid_request("streaming requires a correlationId"));
        }
        let mut guard = self.connection()?;
        let tx = guard
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let generated;
        let correlation_id = if correlation_id.is_empty() {
            generated = tx
                .query_row("SELECT lower(hex(randomblob(16)))", [], |row| {
                    row.get::<_, String>(0)
                })
                .map_err(storage_error)?;
            generated.as_str()
        } else {
            correlation_id
        };
        let existing = tx
            .query_row(
                "SELECT * FROM chat_messages WHERE thread_id = ?1 AND correlation_id = ?2",
                params![thread_id, correlation_id],
                message,
            )
            .optional()
            .map_err(storage_error)?;
        let chunk_index = stream.map_or(0, |s| s.chunk_index);
        if let Some(previous) = existing {
            // A retry returns the current message, even after more chunks arrived.
            let last = previous.stream.as_ref();
            if chunk_index <= last.map_or(0, |s| s.chunk_index) {
                return Ok(previous);
            }
            let Some(last) = last.filter(|s| !s.is_final) else {
                return Err(invalid_request("the message is already complete"));
            };
            if chunk_index != last.chunk_index + 1 {
                return Err(invalid_request("stream chunks must be consecutive"));
            }
            if previous.role != role || previous.agent_badge != agent_badge {
                return Err(invalid_request(
                    "stream role and agentBadge must stay the same",
                ));
            }
        } else if chunk_index != 0 {
            return Err(invalid_request("the first stream chunk must have index 0"));
        }

        // Move a growing message to the newest sequence number. A client
        // polling afterSeq sees the updated text and replaces it by msgId.
        // The number it had first is kept: that is its place for a reader.
        let choices = quick_choices
            .map(serde_json::to_string)
            .transpose()
            .map_err(storage_error)?;
        let record = tx
            .query_row(
                "INSERT INTO chat_messages
                (msg_id, thread_id, role, agent_badge, markdown, correlation_id,
                 chunk_index, timestamp_utc, stream_final, quick_choices)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(thread_id, correlation_id) DO UPDATE SET
                first_seq = COALESCE(chat_messages.first_seq, chat_messages.seq),
                seq = excluded.seq, markdown = chat_messages.markdown || excluded.markdown,
                chunk_index = excluded.chunk_index, stream_final = excluded.stream_final
             RETURNING *",
                params![
                    format!("{correlation_id}_0"),
                    thread_id,
                    role_to_str(role),
                    agent_badge,
                    markdown,
                    correlation_id,
                    chunk_index,
                    now_utc_iso(),
                    stream.map(|s| s.is_final),
                    choices
                ],
                message,
            )
            .map_err(storage_error)?;
        tx.commit().map_err(storage_error)?;
        Ok(record)
    }

    /// The newest messages of a thread, in the order in which they began.
    pub async fn read_latest(
        &self,
        thread_id: &str,
        limit: usize,
    ) -> ProtoResult<Vec<ChatMessageRecord>> {
        let guard = self.connection()?;
        let mut stmt = guard
            .prepare("SELECT * FROM chat_messages WHERE thread_id = ?1 ORDER BY seq DESC LIMIT ?2")
            .map_err(storage_error)?;
        let mut messages = stmt
            .query_map(params![thread_id, limit], |row| {
                let record = message(row)?;
                let began = row.get::<_, Option<u64>>("first_seq")?;
                Ok((began.unwrap_or(record.seq), record))
            })
            .map_err(storage_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)?;
        messages.sort_by_key(|(began, _)| *began);
        Ok(messages.into_iter().map(|(_, record)| record).collect())
    }

    /// Resume an earlier question without duplicating it. The request state
    /// names the immutable question, including the choices offered at the time.
    pub async fn resume_user_reply(
        &self,
        thread_id: Option<&str>,
        request_state: &str,
        timeout_sec: u32,
    ) -> ProtoResult<McpChatAwaitReplyResponse> {
        let invalid = || invalid_request("requestState must identify a question in this thread");
        let (tid, seq) = request_state
            .strip_prefix("thread=")
            .and_then(|s| s.rsplit_once(";after="))
            .ok_or_else(invalid)?;
        if thread_id.is_some_and(|id| id != tid) {
            return Err(invalid());
        }
        let seq = seq.parse::<i64>().map_err(|_| invalid())?;
        let question = self.connection()?.query_row(
            "SELECT * FROM chat_messages WHERE thread_id = ?1 AND seq = ?2 AND quick_choices IS NOT NULL",
            params![tid, seq], message,
        ).optional().map_err(storage_error)?.ok_or_else(invalid)?;
        self.wait_for_reply(&question, timeout_sec).await
    }

    async fn wait_for_reply(
        &self,
        question: &ChatMessageRecord,
        timeout_sec: u32,
    ) -> ProtoResult<McpChatAwaitReplyResponse> {
        let tid = &question.thread_id;
        let baseline = question.seq;
        let deadline =
            tokio::time::Instant::now() + Duration::from_secs(u64::from(timeout_sec.min(55)));
        loop {
            // Subscribe and register before reading so a reply cannot slip
            // between query and wait.
            let notified = self.reply_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let reply = self
                .connection()?
                .query_row(
                    "SELECT seq, markdown FROM chat_messages
                 WHERE thread_id = ?1 AND seq > ?2 AND role = 'user' ORDER BY seq LIMIT 1",
                    params![tid, baseline],
                    |row| Ok((row.get(0)?, row.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(storage_error)?;
            if let Some((seq, markdown)) = reply {
                let selected = question
                    .quick_choices
                    .as_ref()
                    .is_some_and(|choices| choices.contains(&markdown));
                return Ok(McpChatAwaitReplyResponse {
                    status: AwaitReplyStatus::Replied,
                    latest_seq: seq,
                    selected_choice: selected.then(|| markdown.clone()),
                    reply_markdown: Some(markdown),
                    request_state: None,
                });
            }
            if timeout_sec == 0 || tokio::time::Instant::now() >= deadline {
                break;
            }
            // On timeout read once more in case a reply and timer raced.
            let _ = tokio::time::timeout_at(deadline, notified).await;
        }
        let latest = self
            .connection()?
            .query_row(
                "SELECT MAX(seq) FROM chat_messages WHERE thread_id = ?1",
                [tid],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        Ok(McpChatAwaitReplyResponse {
            status: if timeout_sec == 0 {
                AwaitReplyStatus::InputRequired
            } else {
                AwaitReplyStatus::Timeout
            },
            latest_seq: latest,
            reply_markdown: None,
            selected_choice: None,
            request_state: Some(format!("thread={tid};after={baseline}")),
        })
    }
}

#[async_trait]
impl ChatStorePort for SqliteChatStore {
    async fn read_thread(
        &self,
        thread_id: Option<&str>,
        after_seq: u64,
        limit: usize,
    ) -> ProtoResult<Vec<ChatMessageRecord>> {
        let guard = self.connection()?;
        let mut stmt = guard
            .prepare(
                "SELECT * FROM chat_messages
             WHERE thread_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
            )
            .map_err(storage_error)?;
        let after = i64::try_from(after_seq).unwrap_or(i64::MAX);
        let rows = stmt
            .query_map(
                params![thread_id.unwrap_or("default"), after, limit],
                message,
            )
            .map_err(storage_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(storage_error)
    }

    async fn post_message(
        &self,
        req: &McpChatPostMessageRequest,
    ) -> ProtoResult<ChatMessageRecord> {
        self.insert_message(
            req.thread_id.as_deref().unwrap_or("default"),
            req.role.unwrap_or(ChatRole::Assistant),
            &req.agent_badge,
            &req.markdown,
            &req.correlation_id,
            req.stream.as_ref(),
            None,
        )
    }

    async fn await_user_reply(
        &self,
        thread_id: Option<&str>,
        prompt_markdown: &str,
        quick_choices: &[String],
        timeout_sec: u32,
    ) -> ProtoResult<McpChatAwaitReplyResponse> {
        let question = self.insert_message(
            thread_id.unwrap_or("default"),
            ChatRole::Auditor,
            "Question",
            prompt_markdown,
            "",
            None,
            Some(quick_choices),
        )?;
        self.wait_for_reply(&question, timeout_sec).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_iso_8601_utc() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso_utc(1_709_251_199), "2024-02-29T23:59:59Z");
        assert_eq!(iso_utc(1_798_002_243), "2026-12-23T05:04:03Z");
        assert!(now_utc_iso().ends_with('Z'));
    }

    fn chunk(
        thread: &str,
        chunk_index: u32,
        text: &str,
        is_final: bool,
    ) -> McpChatPostMessageRequest {
        McpChatPostMessageRequest {
            thread_id: Some(thread.to_owned()),
            agent_badge: "Reviewer".to_owned(),
            role: None,
            markdown: text.to_owned(),
            correlation_id: "turn".to_owned(),
            stream: Some(StreamChunkMeta {
                chunk_index,
                is_final,
            }),
        }
    }

    #[tokio::test]
    async fn stream_updates_have_a_stable_id_and_a_fresh_cursor_per_thread() -> ProtoResult<()> {
        let store = SqliteChatStore::in_memory()?;
        let first = chunk("a", 0, "Hello ", false);
        let a = store.post_message(&first).await?;
        let b = store.post_message(&chunk("b", 0, "Other", true)).await?;
        assert_eq!(b.thread_id, "b");
        assert_eq!(b.markdown, "Other");
        let reply = store.submit_user_reply("a", "Interleaved")?;
        let final_chunk = chunk("a", 1, "world", true);
        let updated = store.post_message(&final_chunk).await?;
        assert_eq!(updated.msg_id, a.msg_id);
        assert_eq!(updated.markdown, "Hello world");
        assert_eq!(updated.stream, final_chunk.stream);
        assert!(updated.seq > reply.seq);
        assert_eq!(store.post_message(&first).await?, updated);
        assert_eq!(store.post_message(&final_chunk).await?, updated);
        assert_eq!(
            store.read_thread(Some("a"), a.seq, 10).await?,
            [reply, updated.clone()]
        );
        assert_eq!(store.read_latest("a", 1).await?, [updated]);
        assert_eq!(store.read_latest("b", 10).await?, [b]);
        assert!(store.read_thread(Some("a"), u64::MAX, 10).await?.is_empty());
        Ok(())
    }

    /// A person reads a conversation from top to bottom: what was said while
    /// an answer was still being written stays below the answer.
    #[tokio::test]
    async fn a_growing_answer_stays_where_it_began() -> ProtoResult<()> {
        let tmp = tempfile::tempdir().map_err(storage_error)?;
        let path = tmp.path().join("chat.sqlite3");
        let store = SqliteChatStore::open_file(&path)?;
        let read = |store: SqliteChatStore| async move {
            let messages = store.read_latest("a", 10).await?;
            let texts = messages.into_iter().map(|m| m.markdown);
            ProtoResult::Ok(texts.collect::<Vec<_>>())
        };
        store.submit_user_reply("a", "Question")?;
        store.post_message(&chunk("a", 0, "An ", false)).await?;
        store.submit_user_reply("a", "One more thing")?;
        for (index, text) in ["answer", " in", " parts"].iter().enumerate() {
            let index = u32::try_from(index).map_err(storage_error)? + 1;
            store
                .post_message(&chunk("a", index, text, index == 3))
                .await?;
        }
        store.submit_user_reply("a", "Thanks")?;
        let all = ["Question", "An answer in parts", "One more thing", "Thanks"];
        assert_eq!(read(store).await?, all);
        assert_eq!(read(SqliteChatStore::open_file(&path)?).await?, all);

        // A history from before the place was kept is read as it was.
        let old = Connection::open(&path).map_err(storage_error)?;
        old.execute_batch("ALTER TABLE chat_messages DROP COLUMN first_seq;")
            .map_err(storage_error)?;
        drop(old);
        let kept = read(SqliteChatStore::open_file(&path)?).await?;
        assert_eq!(kept, ["Question", all[2], all[1], "Thanks"]);
        Ok(())
    }

    #[tokio::test]
    async fn the_revision_changes_with_every_message_and_chunk() -> ProtoResult<()> {
        let store = SqliteChatStore::in_memory()?;
        let mut seen = vec![store.revision()?];
        store.post_message(&chunk("a", 0, "x", false)).await?;
        seen.push(store.revision()?);
        store.post_message(&chunk("a", 1, "y", true)).await?;
        seen.push(store.revision()?);
        store.submit_user_reply("another thread", "z")?;
        seen.push(store.revision()?);
        assert!(seen.windows(2).all(|pair| pair[0] < pair[1]), "{seen:?}");
        // The same chunk again changes nothing.
        store.post_message(&chunk("a", 1, "y", true)).await?;
        assert_eq!(store.revision()?, seen[3]);
        Ok(())
    }

    #[tokio::test]
    async fn malformed_chunks_leave_the_last_valid_message_alone() -> ProtoResult<()> {
        let store = SqliteChatStore::in_memory()?;
        let mut no_key = chunk("a", 0, "start", false);
        no_key.correlation_id.clear();
        assert!(store.post_message(&no_key).await.is_err());
        assert!(store
            .post_message(&chunk("a", 1, "gap", true))
            .await
            .is_err());
        let first = store.post_message(&chunk("a", 0, "start", false)).await?;
        let mut changed = chunk("a", 1, "x", true);
        changed.agent_badge = "Somebody else".to_owned();
        assert!(store.post_message(&changed).await.is_err());
        assert!(store
            .post_message(&chunk("a", 2, "gap", true))
            .await
            .is_err());
        assert_eq!(store.read_latest("a", 10).await?, [first]);
        let finished = store.post_message(&chunk("a", 1, "", true)).await?;
        assert!(store
            .post_message(&chunk("a", 2, "extra", true))
            .await
            .is_err());
        assert_eq!(store.read_latest("a", 10).await?, [finished]);
        Ok(())
    }

    #[tokio::test]
    async fn legacy_history_survives_reopening_with_thread_scoped_keys() -> ProtoResult<()> {
        let tmp = tempfile::tempdir().map_err(storage_error)?;
        let path = tmp.path().join("chat.sqlite3");
        Connection::open(&path)
            .map_err(storage_error)?
            .execute_batch(
                "CREATE TABLE chat_messages (
                seq INTEGER PRIMARY KEY AUTOINCREMENT, msg_id TEXT, thread_id TEXT, role TEXT,
                agent_badge TEXT, markdown TEXT, correlation_id TEXT, chunk_index INTEGER,
                diff_proposal_id TEXT, timestamp_utc TEXT, UNIQUE(correlation_id,chunk_index)
             );
             CREATE INDEX thread_seq ON chat_messages(thread_id,seq);
             INSERT INTO chat_messages VALUES
                (3,'turn_0','a','assistant','Agent','A','turn',0,NULL,'epoch:10'),
                (4,'user_0','b','user','User','Hi','user',0,NULL,'epoch:11'),
                (5,'turn_1','a','assistant','Agent','B','turn',1,NULL,'epoch:12');",
            )
            .map_err(storage_error)?;
        let store = SqliteChatStore::open_file(&path)?;
        let old = store.read_thread(Some("a"), 3, 10).await?;
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].seq, 5);
        assert_eq!(old[0].markdown, "AB");
        assert_eq!(old[0].timestamp_utc, "epoch:10");
        let fresh = store.post_message(&chunk("b", 0, "new", false)).await?;
        assert!(fresh.seq > 5);
        drop(store);
        let reopened = SqliteChatStore::open_file(&path)?;
        assert_eq!(reopened.read_latest("a", 10).await?, old);
        reopened.post_message(&chunk("b", 1, " text", true)).await?;
        let other = reopened.read_latest("b", 10).await?;
        assert_eq!(other.len(), 2);
        assert_eq!(other[0].msg_id, "user_0");
        assert_eq!(other[1].markdown, "new text");
        Ok(())
    }

    #[tokio::test]
    async fn legacy_migration_keeps_first_seq_for_interleaved_stream() -> ProtoResult<()> {
        let tmp = tempfile::tempdir().map_err(storage_error)?;
        let path = tmp.path().join("chat.sqlite3");
        let raw = Connection::open(&path).map_err(storage_error)?;
        raw.execute_batch(
            "CREATE TABLE chat_messages (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                msg_id TEXT NOT NULL UNIQUE,
                thread_id TEXT NOT NULL,
                role TEXT NOT NULL,
                agent_badge TEXT NOT NULL,
                markdown TEXT NOT NULL,
                correlation_id TEXT NOT NULL,
                chunk_index INTEGER NOT NULL,
                diff_proposal_id TEXT,
                timestamp_utc TEXT NOT NULL,
                UNIQUE(correlation_id, chunk_index)
            );
            INSERT INTO chat_messages VALUES
                (3, 's_0', 'a', 'assistant', 'A', 'first ', 's', 0, NULL, 'epoch:10'),
                (4, 'u_0', 'a', 'user', 'User', 'interleaved', 'u', 0, NULL, 'epoch:11'),
                (5, 's_1', 'a', 'assistant', 'A', 'second', 's', 1, NULL, 'epoch:12');",
        )
        .map_err(storage_error)?;
        drop(raw);
        let store = SqliteChatStore::open_file(&path)?;
        let msgs = store.read_latest("a", 10).await?;
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].markdown, "first second");
        assert_eq!(msgs[1].markdown, "interleaved");
        Ok(())
    }

    #[tokio::test]
    async fn quick_choices_and_reply_cursors_survive_a_restart() -> ProtoResult<()> {
        let tmp = tempfile::tempdir().map_err(storage_error)?;
        let path = tmp.path().join("chat.sqlite3");
        let store = SqliteChatStore::open_file(&path)?;
        let choices = vec!["Yes, please".to_owned(), "Skip 🧭".to_owned()];
        let thread = "questions;after=5";
        let prompt = store
            .await_user_reply(Some(thread), "Continue?", &choices, 0)
            .await?;
        assert_eq!(prompt.status, AwaitReplyStatus::InputRequired);
        let token = prompt
            .request_state
            .as_deref()
            .ok_or_else(|| storage_error("no state"))?;
        drop(store);
        let store = SqliteChatStore::open_file(&path)?;
        store.submit_user_reply("other", "Yes, please")?;
        assert!(store
            .resume_user_reply(Some("other"), token, 0)
            .await
            .is_err());
        assert!(store.resume_user_reply(None, "invalid", 0).await.is_err());
        assert_eq!(store.resume_user_reply(None, token, 0).await?, prompt);
        let messages = store.read_latest(thread, 10).await?;
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].quick_choices.as_ref(), Some(&choices));
        let answer = store.submit_user_reply(thread, &choices[1])?;
        store.submit_user_reply(thread, "Something else")?;
        let reply = store.resume_user_reply(None, token, 0).await?;
        assert_eq!(reply.status, AwaitReplyStatus::Replied);
        assert_eq!(reply.latest_seq, answer.seq);
        assert_eq!(reply.selected_choice.as_ref(), Some(&choices[1]));
        Ok(())
    }

    #[tokio::test]
    async fn idempotent_post_and_reply_wakeup() -> ProtoResult<()> {
        let store = std::sync::Arc::new(SqliteChatStore::in_memory()?);
        let req = McpChatPostMessageRequest {
            thread_id: Some("t1".to_owned()),
            agent_badge: "Neon · agy".to_owned(),
            role: Some(ChatRole::Assistant),
            markdown: "Chunk 0".to_owned(),
            correlation_id: "corr-42".to_owned(),
            stream: None,
        };
        let m1 = store.post_message(&req).await?;
        let m2 = store.post_message(&req).await?;
        assert_eq!(m1.seq, m2.seq);
        assert_eq!(store.read_thread(Some("t1"), 0, 10).await?.len(), 1);

        let store_clone = store.clone();
        let waiter = tokio::spawn(async move {
            store_clone
                .await_user_reply(Some("t1"), "Proceed?", &["Yes".to_owned()], 5)
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        store.submit_user_reply("other", "No")?;
        tokio::task::yield_now().await;
        store.submit_user_reply("t1", "Yes")?;
        store.submit_user_reply("t1", "Second reply")?;
        assert_eq!(store.read_thread(Some("t1"), 0, 10).await?.len(), 4);
        let res = waiter.await.map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })??;
        assert_eq!(res.status, AwaitReplyStatus::Replied);
        assert_eq!(res.reply_markdown.as_deref(), Some("Yes"));
        assert_eq!(res.selected_choice.as_deref(), Some("Yes"));
        Ok(())
    }
}
