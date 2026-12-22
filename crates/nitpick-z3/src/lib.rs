#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

mod queue;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use nitpick_proto::domain::{
    ElisionSummary, ProofObligationRow, ProofState, ProofStatusResponse, SmtRowRecord,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::Z3VerifierPort;
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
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

/// One s-expression: an atom or a parenthesized list.
#[derive(Debug)]
enum SExpr {
    Atom(String),
    List(Vec<SExpr>),
}

impl SExpr {
    fn render(&self) -> String {
        match self {
            SExpr::Atom(a) => a.clone(),
            SExpr::List(items) => {
                let inner: Vec<String> = items.iter().map(SExpr::render).collect();
                format!("({})", inner.join(" "))
            }
        }
    }
}

/// Parses the first balanced s-expression at `start`, returning it and the
/// offset just past it. Atoms run to whitespace or a paren; `|quoted|`
/// symbols keep their bars for the caller to strip.
fn parse_sexpr(bytes: &[u8], start: usize) -> Option<(SExpr, usize)> {
    let mut i = start;
    while i < bytes.len() && (bytes[i] as char).is_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'(' {
        i += 1;
        let mut items = Vec::new();
        loop {
            while i < bytes.len() && (bytes[i] as char).is_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            if bytes[i] == b')' {
                return Some((SExpr::List(items), i + 1));
            }
            let (item, next) = parse_sexpr(bytes, i)?;
            items.push(item);
            i = next;
        }
    } else if bytes[i] == b')' {
        None
    } else {
        let s = i;
        if bytes[i] == b'|' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'|' {
                i += 1;
            }
            i = (i + 1).min(bytes.len());
        } else {
            while i < bytes.len()
                && !(bytes[i] as char).is_whitespace()
                && bytes[i] != b'('
                && bytes[i] != b')'
            {
                i += 1;
            }
        }
        Some((
            SExpr::Atom(String::from_utf8_lossy(&bytes[s..i]).into_owned()),
            i,
        ))
    }
}

/// Constant bindings from a Z3 model: `(define-fun name () Sort value)`.
/// Parsed as balanced s-expressions, so `(- 5)` stays whole and definitions
/// sharing a line are all found — a line-based reader truncated both.
fn parse_simple_model(stdout: &str) -> BTreeMap<String, String> {
    fn collect(expr: &SExpr, bindings: &mut BTreeMap<String, String>) {
        let SExpr::List(items) = expr else { return };
        if let [SExpr::Atom(head), SExpr::Atom(name), SExpr::List(args), _sort, value, ..] =
            items.as_slice()
        {
            if head == "define-fun" && args.is_empty() {
                let name = name.trim_matches('|');
                if !name.is_empty() {
                    bindings.insert(name.to_owned(), value.render());
                }
                return;
            }
        }
        for item in items {
            collect(item, bindings);
        }
    }
    let mut bindings = BTreeMap::new();
    let bytes = stdout.as_bytes();
    let mut pos = 0;
    while let Some((expr, next)) = parse_sexpr(bytes, pos) {
        collect(&expr, &mut bindings);
        if next <= pos {
            break;
        }
        pos = next;
    }
    bindings
}

#[derive(Clone)]
pub struct Z3VerifierService {
    z3_path: Option<PathBuf>,
    cache: Arc<Mutex<Connection>>,
    jobs: Arc<queue::Jobs>,
    /// Set once this Z3 has refused `lp.dio=false`; later runs leave it out.
    omit_lp_dio: Arc<AtomicBool>,
}

/// Older Z3 builds (Ubuntu 24.04 ships 4.8.12) have no `lp` parameter module
/// and exit before reading the script when given `lp.dio=false`.
fn refused_a_parameter(output: &std::process::Output) -> bool {
    if output.status.success() {
        return false;
    }
    let said = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        text.contains("invalid parameter")
            || text.contains("unknown module")
            || text.contains("unknown parameter")
    };
    said(&output.stderr) || said(&output.stdout)
}

/// How one Z3 run ended.
enum Z3Run {
    Finished(std::process::Output),
    /// The wall-clock budget ran out. `stdout` holds what Z3 had printed
    /// by then: in a batch, the verdicts of the checks it finished.
    TimedOut {
        stdout: Vec<u8>,
    },
}

impl Z3Run {
    fn finished(self) -> Option<std::process::Output> {
        match self {
            Self::Finished(output) => Some(output),
            Self::TimedOut { .. } => None,
        }
    }
}

/// Reads a pipe to its end into `buf` a piece at a time, so that whatever
/// has arrived is in `buf` even if this is cut short.
async fn read_pipe(pipe: &mut (impl AsyncRead + Unpin), buf: &mut Vec<u8>) -> std::io::Result<()> {
    let mut chunk = [0u8; 8192];
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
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
        let _ = conn.busy_timeout(Duration::from_millis(2_000));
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
            cache: Arc::new(Mutex::new(conn)),
            jobs: Arc::new(queue::Jobs::default()),
            omit_lp_dio: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Runs one script through Z3, until it exits or the wall-clock budget
    /// runs out. A Z3 too old to know `lp.dio` is run again without it, once,
    /// and that is remembered for the rest of the session.
    async fn run_z3(
        &self,
        z3: &Path,
        script: &str,
        rlimit: u64,
        timeout_ms: u64,
    ) -> ProtoResult<Z3Run> {
        let error = |detail: String| NitpickProtoError::OracleExecFailed { detail };
        loop {
            let omit_lp_dio = self.omit_lp_dio.load(Ordering::Relaxed);
            let mut command = Command::new(z3);
            command
                .kill_on_drop(true)
                .args(["-in", "smt.random_seed=0", "sat.random_seed=0"]);
            if !omit_lp_dio {
                command.arg("lp.dio=false");
            }
            let mut child = command
                .arg(format!("rlimit={rlimit}"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| error(format!("failed to start Z3: {e}")))?;
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| error("no Z3 stdin".into()))?;
            let mut stdout_pipe = child
                .stdout
                .take()
                .ok_or_else(|| error("no Z3 stdout".into()))?;
            let mut stderr_pipe = child
                .stderr
                .take()
                .ok_or_else(|| error("no Z3 stderr".into()))?;
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            // Drain the pipes while writing so large inputs cannot deadlock. A
            // Z3 that exits early closes its stdin; that is not the error to report.
            // The output is kept outside this future, so what Z3 printed
            // before the budget ran out survives it.
            let solve = async {
                let send = async {
                    let _ = stdin.write_all(script.as_bytes()).await;
                    drop(stdin);
                };
                let (_, out, err, status) = tokio::join!(
                    send,
                    read_pipe(&mut stdout_pipe, &mut stdout),
                    read_pipe(&mut stderr_pipe, &mut stderr),
                    child.wait()
                );
                out?;
                err?;
                status
            };
            let Ok(result) = tokio::time::timeout(Duration::from_millis(timeout_ms), solve).await
            else {
                return Ok(Z3Run::TimedOut { stdout });
            };
            let status = result.map_err(|e| error(format!("Z3 I/O error: {e}")))?;
            let output = std::process::Output {
                status,
                stdout,
                stderr,
            };
            if !omit_lp_dio && refused_a_parameter(&output) {
                self.omit_lp_dio.store(true, Ordering::Relaxed);
                continue;
            }
            return Ok(Z3Run::Finished(output));
        }
    }

    /// Each compiler file has one shared preamble and a series of push/check/pop
    /// blocks. Run the whole file once and keep checker-only rows out of the zip.
    pub async fn verify_batches(
        &self,
        rows: &[SmtRowRecord],
        scripts: &BTreeMap<String, String>,
        rlimit: u64,
        timeout_ms: u64,
    ) -> ProtoResult<ProofStatusResponse> {
        let mut obligations: Vec<_> = rows.iter().map(|r| proof_row(r, r.tier)).collect();
        self.run_batches(rows, scripts, 1, rlimit, timeout_ms, |idx, upd| {
            obligations[idx].state = upd.state;
            if upd.wall_ms.is_some() {
                obligations[idx].wall_ms = upd.wall_ms;
            }
            if upd.counterexample.is_some() {
                obligations[idx].candidate_counterexample = upd.counterexample;
            }
        })
        .await?;
        Ok(summarize(obligations))
    }

    pub(crate) async fn run_batches(
        &self,
        rows: &[SmtRowRecord],
        scripts: &BTreeMap<String, String>,
        tier: u8,
        rlimit: u64,
        timeout_ms: u64,
        mut update: impl FnMut(usize, BatchRowUpdate),
    ) -> ProtoResult<()> {
        let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, row) in rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.encoded && !row.unencoded)
        {
            groups.entry(&row.file_index).or_default().push(i);
        }
        for (file, mut indices) in groups {
            // Scripts check obligations in ordinal order. A queue caller may
            // supply rows in display order, which can be different.
            indices.sort_unstable_by_key(|&index| rows[index].row_k);
            if indices
                .windows(2)
                .any(|pair| rows[pair[0]].row_k == rows[pair[1]].row_k)
            {
                return Err(NitpickProtoError::OracleExecFailed {
                    detail: format!("duplicate SMT obligation number in {file}"),
                });
            }
            let script = scripts
                .get(file)
                .ok_or_else(|| NitpickProtoError::OracleExecFailed {
                    detail: format!("missing SMT input for {file}"),
                })?;
            for &index in &indices {
                update(
                    index,
                    BatchRowUpdate {
                        state: ProofState::Verifying,
                        wall_ms: None,
                        counterexample: None,
                    },
                );
            }
            let updates = self
                .check_batch_detailed(script, indices.len(), tier, rlimit, timeout_ms)
                .await?;
            for (idx, upd) in indices.into_iter().zip(updates) {
                update(idx, upd);
            }
        }
        Ok(())
    }

    async fn extract_model_for_check_sat(
        &self,
        z3: &Path,
        script: &str,
        ordinal: usize,
        rlimit: u64,
        timeout_ms: u64,
    ) -> Option<BTreeMap<String, String>> {
        let needle = "(check-sat)";
        let mut search_from = 0usize;
        let mut target_end = None;
        for step in 0..=ordinal {
            let rel = script[search_from..].find(needle)?;
            let end = search_from + rel + needle.len();
            if step == ordinal {
                target_end = Some(end);
                break;
            }
            search_from = end;
        }
        let end = target_end?;
        let targeted = format!("{}\n(get-model)\n", &script[..end]);
        let output = self
            .run_z3(z3, &targeted, rlimit, timeout_ms.min(2_500))
            .await
            .ok()?
            .finished()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let model = parse_simple_model(&stdout);
        (!model.is_empty()).then_some(model)
    }

    async fn check_batch_detailed(
        &self,
        script: &str,
        count: usize,
        tier: u8,
        rlimit: u64,
        timeout_ms: u64,
    ) -> ProtoResult<Vec<BatchRowUpdate>> {
        let error = |detail: String| NitpickProtoError::OracleExecFailed { detail };
        let key = format!("batch:t{tier}:{}", cache_key(script, tier, rlimit));
        if let Ok(db) = self.cache.lock() {
            if let Ok((text, model_json)) = db.query_row(
                "SELECT state, model_text FROM smt_cache WHERE cache_key = ?1",
                params![key],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            ) {
                let states = parse_batch(&text, count)?;
                let cached_models: BTreeMap<usize, BTreeMap<String, String>> =
                    serde_json::from_str(&model_json).unwrap_or_default();
                return Ok(states
                    .into_iter()
                    .enumerate()
                    .map(|(i, state)| BatchRowUpdate {
                        state,
                        wall_ms: Some(0),
                        counterexample: cached_models.get(&i).cloned(),
                    })
                    .collect());
            }
        }
        let z3 = self
            .z3_path
            .as_ref()
            .ok_or_else(|| error("Z3 not found. Set Z3 or add z3 to PATH.".into()))?;
        let started = Instant::now();
        let run = self.run_z3(z3, script, rlimit, timeout_ms).await?;
        let wall_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(timeout_ms);
        // When the budget runs out, the checks Z3 had already answered keep
        // their verdicts and only the rest are Budget.
        let (text, timed_out) = match run {
            Z3Run::Finished(output) => {
                if !output.status.success() {
                    return Err(error(format!(
                        "Z3 failed: {}{}",
                        String::from_utf8_lossy(&output.stderr),
                        String::from_utf8_lossy(&output.stdout)
                    )));
                }
                (String::from_utf8_lossy(&output.stdout).into_owned(), false)
            }
            Z3Run::TimedOut { stdout } => (String::from_utf8_lossy(&stdout).into_owned(), true),
        };
        let states = if timed_out {
            parse_partial_batch(&text, count)
        } else {
            parse_batch(&text, count)?
        };

        // For any Open (`sat`) obligation, extract a concrete counterexample
        // model (capped at 8 targeted queries per batch to bound latency).
        let mut models: BTreeMap<usize, BTreeMap<String, String>> = BTreeMap::new();
        let mut extracted = 0usize;
        for (i, state) in states.iter().enumerate() {
            if *state == ProofState::Open && extracted < 8 {
                if let Some(m) = self
                    .extract_model_for_check_sat(z3, script, i, rlimit, timeout_ms)
                    .await
                {
                    models.insert(i, m);
                }
                extracted += 1;
            }
        }

        if !timed_out && !states.contains(&ProofState::Budget) {
            let model_json = serde_json::to_string(&models).unwrap_or_default();
            if let Ok(db) = self.cache.lock() {
                let _ = db.execute(
                    "INSERT OR REPLACE INTO smt_cache (cache_key, state, model_text) VALUES (?1, ?2, ?3)",
                    params![key, text, model_json],
                );
            }
        }
        let per_row_ms = if count > 0 {
            Some((wall_ms / count as u64).max(u64::from(wall_ms > 0)))
        } else {
            Some(wall_ms)
        };
        Ok(states
            .into_iter()
            .enumerate()
            .map(|(i, state)| BatchRowUpdate {
                state,
                // A check the budget cut off took the whole run's time.
                wall_ms: if timed_out && state == ProofState::Budget {
                    Some(wall_ms)
                } else {
                    per_row_ms
                },
                counterexample: models.remove(&i),
            })
            .collect())
    }

    #[cfg(test)]
    async fn check_batch(
        &self,
        script: &str,
        count: usize,
        rlimit: u64,
        timeout_ms: u64,
    ) -> ProtoResult<Vec<ProofState>> {
        Ok(self
            .check_batch_detailed(script, count, 1, rlimit, timeout_ms)
            .await?
            .into_iter()
            .map(|u| u.state)
            .collect())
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
        let script = if smt2.contains("(get-model)") {
            smt2.to_owned()
        } else {
            format!("{smt2}\n(get-model)\n")
        };
        let output = self
            .run_z3(z3, &script, rlimit, timeout_ms)
            .await?
            .finished()
            .ok_or_else(|| NitpickProtoError::OracleExecFailed {
                detail: format!("z3 timed out after {timeout_ms}ms"),
            })?;

        let wall_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let first_verdict = stdout.lines().next().unwrap_or("").trim();
        // A failed solver run with no verdict is an error, not an
        // `Unencoded` result. (A run that *did* print a verdict can still
        // exit nonzero: the appended `(get-model)` errors after `unsat`.)
        if !output.status.success() && !matches!(first_verdict, "sat" | "unsat" | "unknown") {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: format!(
                    "Z3 failed: {}{}",
                    String::from_utf8_lossy(&output.stderr),
                    stdout
                ),
            });
        }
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
        // Only settled verdicts are cached. `Budget` (the solver gave up)
        // and `Unencoded` (no verdict read) are transient: caching them
        // would serve the same non-answer forever, even with a bigger budget.
        if matches!(state, ProofState::Discharged | ProofState::Open) {
            if let Ok(guard) = self.cache.lock() {
                let _ = guard.execute(
                    "INSERT OR REPLACE INTO smt_cache (cache_key, state, model_text) VALUES (?1, ?2, ?3)",
                    params![key, state_str, model_txt],
                );
            }
        }

        Ok(Z3CheckOutcome {
            state,
            cache_hit: false,
            wall_ms,
            model,
        })
    }
}

fn parse_batch(output: &str, count: usize) -> ProtoResult<Vec<ProofState>> {
    let states: Vec<_> = output
        .lines()
        .filter_map(|line| match line.trim() {
            "unsat" => Some(ProofState::Discharged),
            "sat" => Some(ProofState::Open),
            "unknown" => Some(ProofState::Budget),
            _ => None,
        })
        .collect();
    if states.len() != count || output.lines().count() != count {
        return Err(NitpickProtoError::OracleExecFailed {
            detail: format!("Z3 verdicts do not match {count} compiler checks"),
        });
    }
    Ok(states)
}

/// The verdicts a batch printed before its budget ran out, one per line in
/// check order, with every check it did not reach marked Budget. Output
/// that is not one verdict per line cannot be matched to the checks, and
/// then every check is Budget.
fn parse_partial_batch(output: &str, count: usize) -> Vec<ProofState> {
    let all_budget = vec![ProofState::Budget; count];
    // A last line without its newline may still have been in progress.
    let complete = output.rfind('\n').map_or("", |end| &output[..=end]);
    let mut states = Vec::with_capacity(count);
    for line in complete.lines() {
        states.push(match line.trim() {
            "unsat" => ProofState::Discharged,
            "sat" => ProofState::Open,
            "unknown" => ProofState::Budget,
            _ => return all_budget,
        });
    }
    if states.len() > count {
        return all_budget;
    }
    states.resize(count, ProofState::Budget);
    states
}

fn proof_row(r: &SmtRowRecord, tier: u8) -> ProofObligationRow {
    ProofObligationRow {
        id: format!("{}_{}", r.file_index, r.row_k),
        symbol: r.symbol.clone(),
        kind: r.kind,
        state: if r.unencoded {
            ProofState::Unencoded
        } else if r.encoded {
            ProofState::Queued
        } else {
            ProofState::Checker
        },
        tier,
        smt_sha256: r.hash64.clone(),
        line: r.site_line,
        rlimit_used: None,
        wall_ms: None,
        candidate_counterexample: None,
    }
}

fn summarize(obligations: Vec<ProofObligationRow>) -> ProofStatusResponse {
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
    ProofStatusResponse {
        obligations,
        elision_summary: ElisionSummary {
            total,
            discharged,
            open,
            budget,
        },
    }
}

#[derive(Debug, Clone)]
pub(crate) struct BatchRowUpdate {
    pub state: ProofState,
    pub wall_ms: Option<u64>,
    pub counterexample: Option<BTreeMap<String, String>>,
}

fn parse_smt_int_value(raw: &str) -> Option<i64> {
    let t = raw.trim();
    if let Ok(v) = t.parse::<i64>() {
        return Some(v);
    }
    let inner = t.strip_prefix("(- ")?.strip_suffix(')')?.trim();
    inner.parse::<i64>().ok()?.checked_neg()
}

fn sanitize_ident(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        out.insert_str(0, "v_");
    }
    out
}

impl Z3VerifierService {
    /// Synthesizes an `npkc`-compilable Nitpick repro harness for an open proof
    /// obligation, embedding optional symbol/line/counterexample context and an
    /// exhaustive `func:failsafe`.
    pub fn synthesize_repro_with_context(
        &self,
        obligation_id: &str,
        symbol: Option<&str>,
        kind: Option<&str>,
        line: Option<u32>,
        rel_path: Option<&str>,
        counterexample: Option<&BTreeMap<String, String>>,
    ) -> String {
        let safe_id: String = obligation_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let mut out = String::new();
        out.push_str(&format!(
            "// Generated repro harness for obligation `{obligation_id}`\n"
        ));
        if let Some(sym) = symbol {
            let loc = match (rel_path, line) {
                (Some(p), Some(l)) => format!(" at {p}:{l}"),
                (None, Some(l)) => format!(" at line {l}"),
                _ => String::new(),
            };
            let k = kind.map_or(String::new(), |k| format!(" [{k}]"));
            out.push_str(&format!("// Target: `{sym}`{k}{loc}\n"));
        }
        out.push_str(&format!("mod:repro_{safe_id};\n\n"));
        out.push_str("func:main = int32(cstring[]:_~argv) {\n");
        if let Some(cex) = counterexample {
            if !cex.is_empty() {
                out.push_str("    // Candidate SMT counterexample bindings:\n");
                let mut seen = std::collections::BTreeSet::new();
                for (name, val) in cex {
                    if let Some(n) = parse_smt_int_value(val) {
                        let ident = format!("cex_{}", sanitize_ident(name));
                        if seen.insert(ident.clone()) {
                            out.push_str(&format!("    int64:{ident} = {n}i64;\n"));
                            out.push_str(&format!("    discard({ident});\n"));
                        }
                    } else {
                        out.push_str(&format!("    // {name} = {val}\n"));
                    }
                }
            }
        } else {
            out.push_str(
                "    // Substitute candidate SMT counterexample inputs here and run `npkc`\n",
            );
        }
        out.push_str("    exit 0i32;\n};\n\n");
        out.push_str("func:failsafe = int32(Error:e) {\n");
        out.push_str("    pick (e) {\n");
        out.push_str("        (Unreachable)    { exit 95i32; },\n");
        out.push_str("        (HeapOom)        { exit 92i32; },\n");
        out.push_str("        (HeapBadRequest) { exit 91i32; },\n");
        out.push_str("        (WildLeak)       { exit 96i32; },\n");
        out.push_str("        (StackExhausted) { exit 97i32; },\n");
        out.push_str("        (MachineFault)   { exit 98i32; },\n");
        out.push_str("        (*)              { exit 99i32; }\n");
        out.push_str("    }\n");
        out.push_str("};\n");
        out
    }
}

#[async_trait]
impl Z3VerifierPort for Z3VerifierService {
    async fn enqueue_obligations(&self, rows: Vec<SmtRowRecord>, tier: u8) -> ProtoResult<String> {
        self.enqueue_files(rows, tier).await
    }

    async fn query_status(&self, job_id: &str) -> ProtoResult<ProofStatusResponse> {
        self.jobs.status(job_id)
    }

    async fn synthesize_repro_test(&self, obligation_id: &str) -> ProtoResult<String> {
        Ok(self.synthesize_repro_with_context(obligation_id, None, None, None, None, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_parser_keeps_values_whole() {
        // Negative numbers are s-expressions, and two definitions share a
        // line here; the old line reader returned `(- 5` and dropped `y`.
        let stdout = "sat\n(\n  (define-fun x () Int\n    (- 5))\n  (define-fun y () Int 7) (define-fun z () Bool true)\n)\n";
        let model = parse_simple_model(stdout);
        assert_eq!(model.get("x").map(String::as_str), Some("(- 5)"));
        assert_eq!(model.get("y").map(String::as_str), Some("7"));
        assert_eq!(model.get("z").map(String::as_str), Some("true"));
        // Function definitions (with arguments) are not constants.
        let stdout = "sat\n((define-fun f ((a Int)) Int (+ a 1)))\n";
        assert!(parse_simple_model(stdout).is_empty());
    }

    #[test]
    fn refuses_ambiguous_verdicts() -> ProtoResult<()> {
        assert_eq!(
            parse_batch("sat\nunsat\nunknown\n", 3)?,
            [ProofState::Open, ProofState::Discharged, ProofState::Budget]
        );
        assert!(parse_batch("sat\n", 2).is_err());
        assert!(parse_batch("error\nunsat\n", 1).is_err());
        Ok(())
    }

    /// Writes an executable script that this process never holds open for
    /// writing. Tests run on threads of one process: a child that another
    /// test forks while a script is being written inherits that open file
    /// until it execs, and running the script in that moment fails with
    /// "text file busy". So the text goes to a draft, and `cp` makes the
    /// script from it as a file of its own.
    #[cfg(unix)]
    pub(crate) fn write_script(path: &std::path::Path, text: &str) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let draft = path.with_extension("draft");
        std::fs::write(&draft, text)?;
        let _ = std::fs::remove_file(path);
        let copied = std::process::Command::new("cp")
            .arg(&draft)
            .arg(path)
            .status()?;
        if !copied.success() {
            return Err(std::io::Error::other("cp could not write the script"));
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
    }

    /// A stand-in for an old Z3: refuses `lp.dio=false`, answers otherwise.
    #[cfg(unix)]
    #[tokio::test]
    async fn retries_without_the_flag_an_old_z3_refuses() -> ProtoResult<()> {
        let io = |e: std::io::Error| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        };
        let dir = std::env::temp_dir().join(format!("nitpick-z3-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(io)?;
        let fake = dir.join("z3");
        write_script(
            &fake,
            "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"lp.dio=false\" ]; then\n    echo \"ERROR: invalid parameter, unknown module 'lp'\"\n    exit 110\n  fi\ndone\ncat >/dev/null\necho unsat\n",
        )
        .map_err(io)?;

        let mut svc = Z3VerifierService::in_memory()?;
        svc.z3_path = Some(fake);
        let first = svc
            .verify_smt2_script("(check-sat)\n", 1, 1_000, 5_000)
            .await?;
        assert_eq!(first.state, ProofState::Discharged);
        assert!(svc.omit_lp_dio.load(Ordering::Relaxed));
        let batch = svc
            .check_batch("(check-sat)\n; batch\n", 1, 1_000, 5_000)
            .await?;
        assert_eq!(batch, vec![ProofState::Discharged]);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    /// A stand-in for a Z3 that answers two checks and then runs out of
    /// time on the third.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_batch_that_runs_out_of_time_keeps_the_verdicts_it_printed() -> ProtoResult<()> {
        let io = |e: std::io::Error| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        };
        let dir = std::env::temp_dir().join(format!("nitpick-z3-slow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(io)?;
        let fake = dir.join("z3");
        write_script(
            &fake,
            "#!/bin/sh\ncat >/dev/null\necho unsat\necho sat\nexec sleep 30\n",
        )
        .map_err(io)?;

        let mut svc = Z3VerifierService::in_memory()?;
        svc.z3_path = Some(fake);
        let script = "(check-sat)\n(check-sat)\n(check-sat)\n";
        let started = Instant::now();
        let batch = svc.check_batch(script, 3, 1_000, 1_500).await?;
        assert_eq!(
            batch,
            vec![ProofState::Discharged, ProofState::Open, ProofState::Budget]
        );
        assert!(started.elapsed() < Duration::from_secs(20));
        // A batch cut short is never cached: the next run asks Z3 again.
        let cached: i64 = svc
            .cache
            .lock()
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?
            .query_row("SELECT COUNT(*) FROM smt_cache", [], |r| r.get(0))
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?;
        assert_eq!(cached, 0);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[tokio::test]
    async fn real_z3_discharges_unsat_extracts_sat_model_and_hits_cache() -> ProtoResult<()> {
        if discover_z3(None).is_none() {
            nitpick_testkit::skipped("z3");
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

    #[tokio::test]
    async fn persistent_sqlite_cache_hits_across_instances_and_batch_model() -> ProtoResult<()> {
        if discover_z3(None).is_none() {
            nitpick_testkit::skipped("z3");
            return Ok(());
        }
        let io = |e: std::io::Error| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        };
        let dir = std::env::temp_dir().join(format!("nitpick-z3-persist-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(io)?;
        let db_path = dir.join("z3_cache.sqlite3");

        let unsat_q = "(declare-const x Int)\n(assert (> x 10))\n(assert (< x 5))\n(check-sat)\n";
        {
            let svc1 = Z3VerifierService::with_cache_file(&db_path)?;
            let r1 = svc1
                .verify_smt2_script(unsat_q, 1, 2_000_000, 5_000)
                .await?;
            assert_eq!(r1.state, ProofState::Discharged);
            assert!(!r1.cache_hit);
        }
        {
            let svc2 = Z3VerifierService::with_cache_file(&db_path)?;
            let r2 = svc2
                .verify_smt2_script(unsat_q, 1, 2_000_000, 5_000)
                .await?;
            assert_eq!(r2.state, ProofState::Discharged);
            assert!(
                r2.cache_hit,
                "second instance must hit persisted SQLite cache"
            );

            // Batch mode extracts a concrete counterexample for an Open row.
            let rows = vec![SmtRowRecord {
                file_index: "0001".to_owned(),
                row_k: 1,
                kind: nitpick_proto::domain::SmtObligationKind::DivZero,
                hash64: "abcd".to_owned(),
                tier: 1,
                symbol: "@main".to_owned(),
                site_line: 4,
                smt2_path: "0001.smt2".to_owned(),
                encoded: true,
                unencoded: false,
            }];
            let mut scripts = BTreeMap::new();
            scripts.insert(
                "0001".to_owned(),
                "(set-logic QF_LIA)\n(declare-const divisor Int)\n(push)\n(assert (= divisor 0))\n(check-sat)\n(pop)\n"
                    .to_owned(),
            );
            let batch = svc2
                .verify_batches(&rows, &scripts, 2_000_000, 5_000)
                .await?;
            assert_eq!(batch.obligations.len(), 1);
            assert_eq!(batch.obligations[0].state, ProofState::Open);
            assert_eq!(
                batch.obligations[0]
                    .candidate_counterexample
                    .as_ref()
                    .and_then(|m| m.get("divisor"))
                    .map(String::as_str),
                Some("0")
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn synthesized_repro_compiles_cleanly_with_real_npkc() -> ProtoResult<()> {
        let on_path = |tool: &str| {
            std::env::var_os("PATH")
                .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()))
        };
        let npkc = std::env::var_os("NPKC")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_file())
            .or_else(|| on_path("npkc").then(|| std::path::PathBuf::from("npkc")));
        let Some(npkc_bin) = npkc else {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        };
        let svc = Z3VerifierService::in_memory()?;
        let mut cex = BTreeMap::new();
        cex.insert("divisor".to_owned(), "0".to_owned());
        cex.insert("delta".to_owned(), "(- 7)".to_owned());
        let src = svc.synthesize_repro_with_context(
            "0001_2",
            Some("@safe_div"),
            Some("div-zero"),
            Some(9),
            Some("src/main.npk"),
            Some(&cex),
        );
        let dir = std::env::temp_dir().join(format!("nitpick-repro-check-{}", std::process::id()));
        let io = |e: std::io::Error| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        };
        std::fs::create_dir_all(&dir).map_err(io)?;
        let npk_path = dir.join("repro_0001_2.npk");
        let ll_path = dir.join("repro_0001_2.ll");
        std::fs::write(&npk_path, &src).map_err(io)?;
        let out = std::process::Command::new(npkc_bin)
            .arg(&npk_path)
            .arg("-o")
            .arg(&ll_path)
            .output()
            .map_err(io)?;
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "synthesized repro failed npkc:\n{src}\nstderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    }
}
