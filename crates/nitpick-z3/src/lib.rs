#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use nitpick_proto::domain::{ElisionSummary, ProofObligationRow, ProofState, ProofStatusResponse, SmtRowRecord};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::Z3VerifierPort;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub fn discover_z3(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = configured {
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    if let Some(env_p) = env::var_os("Z3") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Some(p);
        }
    }
    let fb = Path::new("/home/randy/.local/bin/z3");
    if fb.is_file() {
        return Some(fb.to_path_buf());
    }
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("z3");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Z3CheckOutcome {
    pub state: ProofState,
    pub cache_hit: bool,
    pub wall_ms: u64,
    pub model: Option<BTreeMap<String, String>>,
}

fn cache_key(smt2: &str, tier: u8, rlimit: u64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(smt2.as_bytes());
    hasher.update([tier]);
    hasher.update(rlimit.to_le_bytes());
    hex::encode(hasher.finalize())
}

fn parse_simple_model(stdout: &str) -> BTreeMap<String, String> {
    let mut bindings = BTreeMap::new();
    let lines: Vec<&str> = stdout.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("(define-fun ") {
            let name = rest.split_whitespace().next().unwrap_or("").trim_matches('|');
            if let Some(val_line) = lines.get(i + 1) {
                let val = val_line.trim().trim_end_matches(')').trim();
                if !name.is_empty() && !val.is_empty() {
                    bindings.insert(name.to_owned(), val.to_owned());
                }
            }
        }
    }
    bindings
}

pub struct Z3VerifierService {
    z3_path: Option<PathBuf>,
    cache: Mutex<Connection>,
    rows: Mutex<Vec<ProofObligationRow>>,
}

impl std::fmt::Debug for Z3VerifierService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Z3VerifierService")
            .field("z3_found", &self.z3_path.is_some())
            .finish()
    }
}

impl Z3VerifierService {
    pub fn in_memory() -> ProtoResult<Self> {
        let conn = Connection::open_in_memory().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to open Z3 cache sqlite: {e}"),
        })?;
        Self::init_with_conn(conn)
    }

    pub fn with_cache_file(path: &Path) -> ProtoResult<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to open Z3 cache {}: {e}", path.display()),
        })?;
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL;");
        Self::init_with_conn(conn)
    }

    fn init_with_conn(conn: Connection) -> ProtoResult<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS smt_cache (
                cache_key TEXT PRIMARY KEY,
                state TEXT NOT NULL,
                model_text TEXT NOT NULL
            );",
        )
        .map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to init smt_cache table: {e}"),
        })?;
        Ok(Self {
            z3_path: discover_z3(None),
            cache: Mutex::new(conn),
            rows: Mutex::new(Vec::new()),
        })
    }

    pub async fn verify_smt2_script(
        &self,
        smt2: &str,
        tier: u8,
        rlimit: u64,
        timeout_ms: u64,
    ) -> ProtoResult<Z3CheckOutcome> {
        let key = cache_key(smt2, tier, rlimit);
        if let Ok(guard) = self.cache.lock() {
            if let Ok((state_s, model_txt)) = guard.query_row(
                "SELECT state, model_text FROM smt_cache WHERE cache_key = ?1",
                params![key],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            ) {
                let state = match state_s.as_str() {
                    "discharged" => ProofState::Discharged,
                    "open" => ProofState::Open,
                    "budget" => ProofState::Budget,
                    _ => ProofState::Unencoded,
                };
                let model = if model_txt.is_empty() {
                    None
                } else {
                    Some(parse_simple_model(&model_txt))
                };
                return Ok(Z3CheckOutcome {
                    state,
                    cache_hit: true,
                    wall_ms: 0,
                    model,
                });
            }
        }

        let z3 = self
            .z3_path
            .as_deref()
            .filter(|p| p.is_file())
            .ok_or_else(|| NitpickProtoError::OracleExecFailed {
                detail: "z3 binary not found".to_owned(),
            })?;

        let started = Instant::now();
        let mut child = Command::new(z3)
            .arg("-in")
            .arg("smt.random_seed=0")
            .arg("sat.random_seed=0")
            .arg("lp.dio=false")
            .arg(format!("rlimit={rlimit}"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| NitpickProtoError::OracleExecFailed {
                detail: format!("failed to spawn z3: {e}"),
            })?;

        let script = if smt2.contains("(get-model)") {
            smt2.to_owned()
        } else {
            format!("{smt2}\n(get-model)\n")
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(script.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }

        let output = tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait_with_output())
            .await
            .map_err(|_| NitpickProtoError::OracleExecFailed {
                detail: format!("z3 timed out after {timeout_ms}ms"),
            })?
            .map_err(|e| NitpickProtoError::OracleExecFailed {
                detail: format!("z3 wait failed: {e}"),
            })?;

        let wall_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let first_verdict = stdout.lines().next().unwrap_or("").trim();
        let (state, state_str, model) = match first_verdict {
            "unsat" => (ProofState::Discharged, "discharged", None),
            "sat" => (ProofState::Open, "open", Some(parse_simple_model(&stdout))),
            "unknown" => (ProofState::Budget, "budget", None),
            _ => (ProofState::Unencoded, "unencoded", None),
        };
        let model_txt = if state == ProofState::Open {
            stdout.to_string()
        } else {
            String::new()
        };
        if let Ok(guard) = self.cache.lock() {
            let _ = guard.execute(
                "INSERT OR REPLACE INTO smt_cache (cache_key, state, model_text) VALUES (?1, ?2, ?3)",
                params![key, state_str, model_txt],
            );
        }

        Ok(Z3CheckOutcome {
            state,
            cache_hit: false,
            wall_ms,
            model,
        })
    }
}

#[async_trait]
impl Z3VerifierPort for Z3VerifierService {
    async fn enqueue_obligations(
        &self,
        rows: Vec<SmtRowRecord>,
        tier: u8,
    ) -> ProtoResult<String> {
        let mut guard = self.rows.lock().map_err(|_| NitpickProtoError::StorageOrIo {
            detail: "z3 rows mutex poisoned".to_owned(),
        })?;
        guard.clear();
        for r in rows {
            guard.push(ProofObligationRow {
                id: format!("{}_{}", r.file_index, r.row_k),
                symbol: r.symbol,
                kind: r.kind,
                state: if r.encoded {
                    ProofState::Queued
                } else {
                    ProofState::Checker
                },
                tier,
                smt_sha256: r.hash64,
                line: r.site_line,
                rlimit_used: None,
                wall_ms: None,
                candidate_counterexample: None,
            });
        }
        Ok(format!("z3-job-tier{tier}-{}", guard.len()))
    }

    async fn query_status(&self, _uri: &str) -> ProtoResult<ProofStatusResponse> {
        let guard = self.rows.lock().map_err(|_| NitpickProtoError::StorageOrIo {
            detail: "z3 rows mutex poisoned".to_owned(),
        })?;
        let obligations = guard.clone();
        let total = u32::try_from(obligations.len()).unwrap_or(0);
        let discharged = u32::try_from(
            obligations
                .iter()
                .filter(|o| o.state == ProofState::Discharged)
                .count(),
        )
        .unwrap_or(0);
        let open = u32::try_from(
            obligations
                .iter()
                .filter(|o| o.state == ProofState::Open)
                .count(),
        )
        .unwrap_or(0);
        let budget = u32::try_from(
            obligations
                .iter()
                .filter(|o| o.state == ProofState::Budget)
                .count(),
        )
        .unwrap_or(0);
        Ok(ProofStatusResponse {
            obligations,
            elision_summary: ElisionSummary {
                total,
                discharged,
                open,
                budget,
            },
        })
    }

    async fn synthesize_repro_test(&self, obligation_id: &str) -> ProtoResult<String> {
        let safe_id: String = obligation_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        Ok(format!(
            "// Generated repro harness for obligation `{obligation_id}`\nmod:repro_{safe_id};\nfunc:main = int32(cstring[]:_~argv) {{\n    // Substitute candidate SMT counterexample inputs here and run `npkc`\n    exit 0i32;\n}};\n"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn real_z3_discharges_unsat_extracts_sat_model_and_hits_cache() -> ProtoResult<()> {
        if discover_z3(None).is_none() {
            return Ok(());
        }
        let svc = Z3VerifierService::in_memory()?;
        let unsat_q = "(declare-const divisor Int)\n(assert (and (>= divisor 1) (<= divisor 1000)))\n(assert (= divisor 0))\n(check-sat)\n";
        let r1 = svc.verify_smt2_script(unsat_q, 1, 2_000_000, 5_000).await?;
        assert_eq!(r1.state, ProofState::Discharged);
        assert!(!r1.cache_hit);

        let r1_cached = svc.verify_smt2_script(unsat_q, 1, 2_000_000, 5_000).await?;
        assert_eq!(r1_cached.state, ProofState::Discharged);
        assert!(r1_cached.cache_hit);

        let sat_q = "(declare-const steps Int)\n(assert (= steps 0))\n(check-sat)\n";
        let r2 = svc.verify_smt2_script(sat_q, 1, 2_000_000, 5_000).await?;
        assert_eq!(r2.state, ProofState::Open);
        assert_eq!(
            r2.model.and_then(|m| m.get("steps").cloned()).as_deref(),
            Some("0")
        );

        let repro = svc.synthesize_repro_test("0001_1").await?;
        assert!(repro.contains("repro_0001_1"));
        Ok(())
    }
}
