#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

pub mod budget;

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use nitpick_proto::domain::OutboundProviderRequest;
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::OutboundHarnessPort;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub use crate::budget::{redact_secrets, SpendCircuitBreaker};

#[derive(Debug)]
pub struct OutboundHarnessService {
    ollama_addr: String,
    breaker: Mutex<SpendCircuitBreaker>,
}

impl Default for OutboundHarnessService {
    fn default() -> Self {
        Self::new("127.0.0.1:11434", 5.0, 3)
    }
}

impl OutboundHarnessService {
    pub fn new(ollama_addr: impl Into<String>, max_usd: f64, max_retries: u32) -> Self {
        Self {
            ollama_addr: ollama_addr.into(),
            breaker: Mutex::new(SpendCircuitBreaker::new(max_usd, max_retries)),
        }
    }

    async fn http_get_local(&self, path: &str) -> ProtoResult<String> {
        const MAX_BODY_BYTES: u64 = 2 * 1024 * 1024;
        let run = async {
            let mut stream = TcpStream::connect(&self.ollama_addr).await.map_err(|e| {
                NitpickProtoError::OracleExecFailed {
                    detail: format!("ollama unreachable: {e}"),
                }
            })?;
            // HTTP/1.0 avoids chunked transfer encoding on simple local endpoints.
            let req = format!(
                "GET {path} HTTP/1.0\r\nHost: {}\r\nConnection: close\r\n\r\n",
                self.ollama_addr
            );
            stream.write_all(req.as_bytes()).await.map_err(|e| {
                NitpickProtoError::OracleExecFailed {
                    detail: e.to_string(),
                }
            })?;
            let mut buf = Vec::new();
            stream
                .take(MAX_BODY_BYTES)
                .read_to_end(&mut buf)
                .await
                .map_err(|e| NitpickProtoError::OracleExecFailed {
                    detail: e.to_string(),
                })?;
            let raw = String::from_utf8_lossy(&buf);
            let status = raw
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(0);
            if status != 200 {
                return Err(NitpickProtoError::OracleExecFailed {
                    detail: format!("ollama HTTP status {status}"),
                });
            }
            let body = raw.split_once("\r\n\r\n").map_or("", |(_, b)| b);
            Ok(body.to_owned())
        };
        tokio::time::timeout(Duration::from_secs(2), run)
            .await
            .map_err(|_| NitpickProtoError::OracleExecFailed {
                detail: "ollama request timeout".to_owned(),
            })?
    }
}

#[async_trait]
impl OutboundHarnessPort for OutboundHarnessService {
    async fn complete_turn(&self, req: &OutboundProviderRequest) -> ProtoResult<String> {
        let estimated_usd = if req.profile_id == "ollama" || req.profile_id == "local" {
            0.0
        } else {
            f64::from(req.max_tokens) * 0.00001
        };
        {
            let mut guard = self
                .breaker
                .lock()
                .map_err(|_| NitpickProtoError::StorageOrIo {
                    detail: "breaker mutex poisoned".to_owned(),
                })?;
            guard.record_spend(estimated_usd)?;
        }
        let redacted_chars: usize = req
            .prompt_messages
            .iter()
            .map(|(_, m)| redact_secrets(m).len())
            .sum();
        Ok(format!(
            "[{} / {}] ready for turn ({} chars redacted-checked)",
            req.profile_id, req.model_id, redacted_chars
        ))
    }

    async fn list_local_ollama_models(&self) -> ProtoResult<Vec<String>> {
        // An unreachable Ollama is an error, not an empty model list: the UI
        // badge must not claim "0 local" in green when nothing answered.
        let body = self.http_get_local("/api/tags").await?;
        let Ok(json) = serde_json::from_str::<Value>(&body) else {
            return Ok(Vec::new());
        };
        let models = json
            .get("models")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("name").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Ok(models)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circuit_breaker_and_redactor_enforce_limits() {
        let mut b = SpendCircuitBreaker::new(1.0, 2);
        assert!(b.record_spend(0.6).is_ok());
        assert!(matches!(
            b.record_spend(0.6),
            Err(NitpickProtoError::SpendCircuitBreakerTripped { .. })
        ));
        let cleaned = redact_secrets("key=sk-1234567890abcdef and xai-abcdef123456");
        assert!(!cleaned.contains("sk-1234"));
        assert!(!cleaned.contains("xai-abc"));
        assert!(cleaned.contains("[REDACTED]"));
    }

    #[test]
    fn redactor_respects_word_boundaries_and_breaker_rejects_invalid_spend() {
        // Word-boundary safety: `task-1234567890` is NOT an `sk-` key, while
        // quoted/delimited secrets are all redacted cleanly without cursor drift.
        let input =
            r#"task-1234567890 "sk-abcdef123456", (AIzaSySecretToken999), ghp_1234567890abcdef;"#;
        let out = redact_secrets(input);
        assert!(out.contains("task-1234567890"), "{out}");
        assert!(!out.contains("sk-abcdef"), "{out}");
        assert!(!out.contains("AIzaSy"), "{out}");
        assert!(!out.contains("ghp_1234"), "{out}");
        assert_eq!(out.matches("[REDACTED]").count(), 3, "{out}");

        let mut b = SpendCircuitBreaker::new(5.0, 2);
        assert!(b.record_spend(-0.1).is_err());
        assert!(b.record_spend(f64::NAN).is_err());
        assert!(b.record_spend(f64::INFINITY).is_err());
        assert_eq!(b.spent_usd(), 0.0);
    }
}
