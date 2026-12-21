#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use nitpick_proto::domain::{
    AwaitReplyStatus, ChatMessageRecord, ChatRole, McpChatAwaitReplyResponse,
    McpChatPostMessageRequest,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::ChatStorePort;
use rusqlite::{params, Connection};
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
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL;");
        Self::init(conn)
    }

    fn init(conn: Connection) -> ProtoResult<Self> {
        conn.execute_batch(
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
                UNIQUE(correlation_id, chunk_index)
            );
            CREATE INDEX IF NOT EXISTS thread_seq ON chat_messages(thread_id, seq);",
        )
        .map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to init chat schema: {e}"),
        })?;
        Ok(Self {
            conn: Mutex::new(conn),
            reply_notify: Notify::new(),
        })
    }

    pub fn list_threads(&self) -> ProtoResult<Vec<String>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "chat mutex poisoned".to_owned(),
            })?;
        let mut stmt = guard
            .prepare("SELECT DISTINCT thread_id FROM chat_messages ORDER BY thread_id")
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(|e| {
            NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            }
        })?;
        let mut threads = Vec::new();
        for r in rows {
            threads.push(r.map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?);
        }
        if threads.is_empty() {
            threads.push("default".to_owned());
        }
        Ok(threads)
    }

    pub fn submit_user_reply(
        &self,
        thread_id: &str,
        markdown: &str,
    ) -> ProtoResult<ChatMessageRecord> {
        let record =
            self.insert_message(thread_id, ChatRole::User, "User", markdown, "", 0, None)?;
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
        chunk_index: u32,
        diff_proposal_id: Option<&str>,
    ) -> ProtoResult<ChatMessageRecord> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "chat mutex poisoned".to_owned(),
            })?;
        // Use a distinct key for every non-streaming message without a caller ID.
        let generated;
        let correlation_id = if correlation_id.is_empty() {
            generated = guard
                .query_row("SELECT lower(hex(randomblob(16)))", [], |r| {
                    r.get::<_, String>(0)
                })
                .map_err(|e| NitpickProtoError::StorageOrIo {
                    detail: e.to_string(),
                })?;
            generated.as_str()
        } else {
            correlation_id
        };
        // Idempotent check on (correlation_id, chunk_index)
        if let Ok(existing) = guard.query_row(
            "SELECT seq, msg_id, thread_id, role, agent_badge, markdown, diff_proposal_id, timestamp_utc
             FROM chat_messages WHERE correlation_id = ?1 AND chunk_index = ?2",
            params![correlation_id, chunk_index],
            |r| {
                Ok(ChatMessageRecord {
                    seq: r.get::<_, i64>(0)? as u64,
                    msg_id: r.get(1)?,
                    thread_id: r.get(2)?,
                    role: role_from_str(&r.get::<_, String>(3)?),
                    agent_badge: r.get(4)?,
                    markdown: r.get(5)?,
                    diff_proposal_id: r.get(6)?,
                    timestamp_utc: r.get(7)?,
                })
            },
        ) {
            return Ok(existing);
        }

        let ts = now_utc_iso();
        let msg_id = format!("{correlation_id}_{chunk_index}");
        guard
            .execute(
                "INSERT INTO chat_messages (msg_id, thread_id, role, agent_badge, markdown, correlation_id, chunk_index, diff_proposal_id, timestamp_utc)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    msg_id,
                    thread_id,
                    role_to_str(role),
                    agent_badge,
                    markdown,
                    correlation_id,
                    chunk_index,
                    diff_proposal_id,
                    ts
                ],
            )
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("failed to insert chat msg: {e}"),
            })?;
        let seq = guard.last_insert_rowid() as u64;
        Ok(ChatMessageRecord {
            seq,
            msg_id,
            thread_id: thread_id.to_owned(),
            role,
            agent_badge: agent_badge.to_owned(),
            markdown: markdown.to_owned(),
            diff_proposal_id: diff_proposal_id.map(str::to_owned),
            timestamp_utc: ts,
        })
    }

    pub async fn read_latest(
        &self,
        thread_id: &str,
        limit: usize,
    ) -> ProtoResult<Vec<ChatMessageRecord>> {
        let after = {
            let db = self
                .conn
                .lock()
                .map_err(|e| NitpickProtoError::StorageOrIo {
                    detail: e.to_string(),
                })?;
            db.query_row("SELECT COALESCE((SELECT seq FROM chat_messages WHERE thread_id = ?1 ORDER BY seq DESC LIMIT 1 OFFSET ?2), 0)",
                params![thread_id, limit as i64], |r| r.get::<_,u64>(0))
                .map_err(|e| NitpickProtoError::StorageOrIo { detail: e.to_string() })?
        };
        self.read_thread(Some(thread_id), after, limit).await
    }

    fn latest_seq_in_thread(&self, thread_id: &str) -> u64 {
        self.conn
            .lock()
            .ok()
            .and_then(|g| {
                g.query_row(
                    "SELECT COALESCE(MAX(seq), 0) FROM chat_messages WHERE thread_id = ?1",
                    params![thread_id],
                    |r| r.get::<_, i64>(0),
                )
                .ok()
            })
            .map_or(0, |v| v.max(0) as u64)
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
        let tid = thread_id.unwrap_or("default");
        let guard = self
            .conn
            .lock()
            .map_err(|_| NitpickProtoError::StorageOrIo {
                detail: "chat mutex poisoned".to_owned(),
            })?;
        let mut stmt = guard
            .prepare(
                "SELECT seq, msg_id, thread_id, role, agent_badge, markdown, diff_proposal_id, timestamp_utc
                 FROM chat_messages
                 WHERE thread_id = ?1 AND seq > ?2
                 ORDER BY seq ASC
                 LIMIT ?3",
            )
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?;
        let rows = stmt
            .query_map(params![tid, after_seq as i64, limit as i64], |r| {
                Ok(ChatMessageRecord {
                    seq: r.get::<_, i64>(0)? as u64,
                    msg_id: r.get(1)?,
                    thread_id: r.get(2)?,
                    role: role_from_str(&r.get::<_, String>(3)?),
                    agent_badge: r.get(4)?,
                    markdown: r.get(5)?,
                    diff_proposal_id: r.get(6)?,
                    timestamp_utc: r.get(7)?,
                })
            })
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?);
        }
        Ok(out)
    }

    async fn post_message(
        &self,
        req: &McpChatPostMessageRequest,
    ) -> ProtoResult<ChatMessageRecord> {
        let tid = req.thread_id.as_deref().unwrap_or("default");
        let chunk_idx = req.stream.as_ref().map_or(0, |s| s.chunk_index);
        self.insert_message(
            tid,
            req.role.unwrap_or(ChatRole::Assistant),
            &req.agent_badge,
            &req.markdown,
            &req.correlation_id,
            chunk_idx,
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
        let tid = thread_id.unwrap_or("default");
        let question = self.insert_message(
            tid,
            ChatRole::Auditor,
            "Question",
            prompt_markdown,
            "",
            0,
            None,
        )?;
        let baseline = question.seq;
        let capped_secs = timeout_sec.min(50) as u64;
        if capped_secs == 0 {
            return Ok(McpChatAwaitReplyResponse {
                status: AwaitReplyStatus::InputRequired,
                latest_seq: self.latest_seq_in_thread(tid),
                reply_markdown: None,
                selected_choice: None,
                request_state: Some(format!("thread={tid};after={baseline}")),
            });
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(capped_secs);
        let mut after = baseline;
        loop {
            // Subscribe before reading so a reply cannot slip between query and wait.
            let notified = self.reply_notify.notified();
            let msgs = self.read_thread(Some(tid), after, 100).await?;
            let count = msgs.len();
            for msg in msgs {
                after = msg.seq;
                if msg.role == ChatRole::User {
                    return Ok(McpChatAwaitReplyResponse {
                        status: AwaitReplyStatus::Replied,
                        latest_seq: msg.seq,
                        selected_choice: quick_choices
                            .iter()
                            .find(|c| **c == msg.markdown)
                            .cloned(),
                        reply_markdown: Some(msg.markdown),
                        request_state: None,
                    });
                }
            }
            if count < 100 && tokio::time::timeout_at(deadline, notified).await.is_err() {
                break;
            }
        }
        let latest = self.latest_seq_in_thread(tid);
        Ok(McpChatAwaitReplyResponse {
            status: AwaitReplyStatus::Timeout,
            latest_seq: latest,
            reply_markdown: None,
            selected_choice: None,
            request_state: Some(format!("thread={tid};after={baseline}")),
        })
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
        Ok(())
    }
}
