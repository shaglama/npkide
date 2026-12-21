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
        let mut stream = tokio::time::timeout(
            Duration::from_millis(800),
            TcpStream::connect(&self.ollama_addr),
        )
        .await
        .map_err(|_| NitpickProtoError::OracleExecFailed {
            detail: "ollama connect timeout".to_owned(),
        })?
        .map_err(|e| NitpickProtoError::OracleExecFailed {
            detail: format!("ollama unreachable: {e}"),
        })?;
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            self.ollama_addr
        );
        stream.write_all(req.as_bytes()).await.map_err(|e| {
            NitpickProtoError::OracleExecFailed {
                detail: e.to_string(),
            }
        })?;
        let mut buf = Vec::new();
        stream
            .read_to_end(&mut buf)
            .await
            .map_err(|e| NitpickProtoError::OracleExecFailed {
                detail: e.to_string(),
            })?;
        let raw = String::from_utf8_lossy(&buf);
        let body = raw.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        Ok(body.to_owned())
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
        let redacted_last = req
            .prompt_messages
            .last()
            .map(|(_, m)| redact_secrets(m))
            .unwrap_or_default();
        Ok(format!(
            "[{} / {}] ready for turn ({} chars redacted-checked)",
            req.profile_id,
            req.model_id,
            redacted_last.len()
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
}
