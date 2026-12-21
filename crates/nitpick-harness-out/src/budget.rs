use nitpick_proto::error::{NitpickProtoError, ProtoResult};

#[derive(Debug, Clone)]
pub struct SpendCircuitBreaker {
    max_session_usd: f64,
    spent_usd: f64,
    max_consecutive_retries: u32,
    consecutive_retries: u32,
}

impl SpendCircuitBreaker {
    pub fn new(max_session_usd: f64, max_consecutive_retries: u32) -> Self {
        Self {
            max_session_usd,
            spent_usd: 0.0,
            max_consecutive_retries,
            consecutive_retries: 0,
        }
    }

    pub fn record_spend(&mut self, usd: f64) -> ProtoResult<()> {
        if !usd.is_finite() || usd < 0.0 {
            return Err(NitpickProtoError::SpendCircuitBreakerTripped {
                detail: format!("invalid spend amount: {usd}"),
            });
        }
        if self.spent_usd + usd > self.max_session_usd {
            return Err(NitpickProtoError::SpendCircuitBreakerTripped {
                detail: format!(
                    "attempted ${:.4} (total would be ${:.4} > cap ${:.4})",
                    usd,
                    self.spent_usd + usd,
                    self.max_session_usd
                ),
            });
        }
        self.spent_usd += usd;
        Ok(())
    }

    pub fn record_retry(&mut self) -> ProtoResult<()> {
        self.consecutive_retries += 1;
        if self.consecutive_retries > self.max_consecutive_retries {
            return Err(NitpickProtoError::SpendCircuitBreakerTripped {
                detail: format!(
                    "exceeded {} consecutive retries",
                    self.max_consecutive_retries
                ),
            });
        }
        Ok(())
    }

    pub fn reset_retries(&mut self) {
        self.consecutive_retries = 0;
    }

    pub fn spent_usd(&self) -> f64 {
        self.spent_usd
    }
}

pub fn redact_secrets(text: &str) -> String {
    let mut out = text.to_owned();
    for prefix in ["sk-", "xai-", "AIza", "ghp_"] {
        let mut cursor = 0usize;
        while cursor < out.len() {
            let Some(rel) = out[cursor..].find(prefix) else {
                break;
            };
            let start = cursor + rel;
            let on_boundary = start == 0
                || out[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_');
            let end = out[start..]
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | ']' | '}' | '>')
                })
                .map_or(out.len(), |r| start + r);
            if on_boundary && end - start >= prefix.len() + 6 {
                out.replace_range(start..end, "[REDACTED]");
                cursor = start + "[REDACTED]".len();
            } else {
                cursor = start + prefix.len();
            }
        }
    }
    out
}
