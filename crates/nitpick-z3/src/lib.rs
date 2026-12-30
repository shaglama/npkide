#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

mod batch;
mod queue;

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

/// How many settled scripts the cache keeps. The oldest go first.
const CACHED_SCRIPTS: u32 = 50_000;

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
/// symbols keep their bars for the caller to strip, and strings their quotes.
fn parse_sexpr(bytes: &[u8], start: usize) -> Option<(SExpr, usize)> {
    let mut i = start;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'(' {
        i += 1;
        let mut items = Vec::new();
        loop {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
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
        if bytes[i] == b'"' {
            i += 1;
            // In SMT-LIB 2 strings, `""` is an escaped quote inside one string.
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    if bytes.get(i + 1) == Some(&b'"') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else if bytes[i] == b'|' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'|' {
                i += 1;
            }
            i = (i + 1).min(bytes.len());
        } else {
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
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

/// The constants a Z3 model binds: `(define-fun name () Sort value)`.
fn bindings(model: &SExpr) -> BTreeMap<String, String> {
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
    let mut found = BTreeMap::new();
    collect(model, &mut found);
    found
}

/// The bindings of every model in a solver's output. Parsed as balanced
/// s-expressions, so `(- 5)` stays whole and definitions sharing a line are
/// all found — a line-based reader truncated both.
fn parse_simple_model(stdout: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let bytes = stdout.as_bytes();
    let mut pos = 0;
    while let Some((expr, next)) = parse_sexpr(bytes, pos) {
        found.extend(bindings(&expr));
        if next <= pos {
            break;
        }
        pos = next;
    }
    found
}

#[derive(Clone)]
pub struct Z3VerifierService {
    z3_path: Option<PathBuf>,
    cache: Arc<Mutex<Connection>>,
    jobs: Arc<queue::Jobs>,
    /// Shared by every job, so that two of them do not double the load.
    solvers: Arc<tokio::sync::Semaphore>,
    /// Set once this Z3 has refused `lp.dio=false`; later runs leave it out.
    omit_lp_dio: Arc<AtomicBool>,
}

/// One Z3 run.
struct Z3Run {
    /// What Z3 printed: a verdict for each check it finished.
    stdout: String,
    /// How long each line of `stdout` took, in milliseconds.
    took: Vec<u64>,
    /// How long the run went on after the last line.
    waited: u64,
    stderr: String,
    /// `None` when a check took longer than it may, which ended the run.
    status: Option<std::process::ExitStatus>,
}

impl Z3Run {
    fn failed(&self) -> bool {
        self.status.is_some_and(|status| !status.success())
    }

    /// Older Z3 builds (Ubuntu 24.04 ships 4.8.12) have no `lp` parameter
    /// module and exit before reading the script when given `lp.dio=false`.
    fn refused_a_parameter(&self) -> bool {
        let said = |text: &str| {
            text.contains("invalid parameter")
                || text.contains("unknown module")
                || text.contains("unknown parameter")
        };
        self.failed() && (said(&self.stderr) || said(&self.stdout))
    }
}

/// What a solver has printed so far, and when it last printed a line.
struct Heard {
    stdout: Vec<u8>,
    took: Vec<u64>,
    at: Instant,
    /// How long the solver had been working by then.
    worked: Option<Duration>,
}

impl Heard {
    fn add(&mut self, bytes: &[u8], worked: Option<Duration>) {
        self.stdout.extend_from_slice(bytes);
        let lines = bytes.iter().filter(|byte| **byte == b'\n').count();
        if lines > 0 {
            // Lines that come together took the time of the first of them.
            self.took.push(elapsed_ms(self.at));
            self.took.resize(self.took.len() + lines - 1, 0);
            (self.at, self.worked) = (Instant::now(), worked);
        }
    }
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// How long a process has been running on a processor, where the system tells.
fn time_worked(pid: Option<u32>) -> Option<Duration> {
    let counted = std::fs::read_to_string(format!("/proc/{}/schedstat", pid?)).ok()?;
    let nanos = counted.split(' ').next()?.parse().ok()?;
    Some(Duration::from_nanos(nanos))
}

/// Returns once the solver has worked on one check for `limit`.
///
/// On a busy machine, and beside other solvers, a process waits for a
/// processor for much of the time that passes. That time is not held against
/// the check, up to four times the limit: the same script then gets the same
/// verdicts whatever else the machine is doing.
async fn overdue(pid: Option<u32>, limit: Duration, heard: &Mutex<Heard>) {
    let patience = limit * 4;
    loop {
        let (at, before) = {
            let heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
            (heard.at, heard.worked)
        };
        let passed = at.elapsed();
        let worked = match (before, time_worked(pid)) {
            (Some(before), Some(now)) => now.saturating_sub(before),
            _ => passed,
        };
        if worked >= limit || passed >= patience {
            return;
        }
        let wait = (limit - worked).min(patience - passed);
        tokio::time::sleep(wait.max(Duration::from_millis(1))).await;
    }
}

/// Reads a pipe to its end, handing on each piece as it arrives.
async fn read_pipe(
    pipe: &mut (impl AsyncRead + Unpin),
    mut take: impl FnMut(&[u8]),
) -> std::io::Result<()> {
    let mut chunk = [0u8; 8192];
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        take(&chunk[..n]);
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
        conn.execute(
            "DELETE FROM smt_cache WHERE rowid <= (SELECT MAX(rowid) FROM smt_cache) - ?1",
            params![CACHED_SCRIPTS],
        )
        .map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to trim smt_cache table: {e}"),
        })?;
        Ok(Self {
            z3_path: discover_z3(None),
            cache: Arc::new(Mutex::new(conn)),
            jobs: Arc::new(queue::Jobs::default()),
            solvers: batch::solver_slots(),
            omit_lp_dio: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Runs one script through Z3, until it exits or has worked on one check
    /// for `timeout_ms`. A Z3 too old to know `lp.dio` is run again without
    /// it, once, and that is remembered for the rest of the session.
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
            let pid = child.id();
            let heard = Mutex::new(Heard {
                stdout: Vec::new(),
                took: Vec::new(),
                at: Instant::now(),
                worked: Some(Duration::ZERO),
            });
            let mut stderr = Vec::new();
            // Drain the pipes while writing so large inputs cannot deadlock. A
            // Z3 that exits early closes its stdin; that is not the error to report.
            // The output is kept outside this future, so what Z3 printed
            // before a check ran out of time survives it.
            let solve = async {
                let send = async {
                    let _ = stdin.write_all(script.as_bytes()).await;
                    drop(stdin);
                };
                let hear = |bytes: &[u8]| {
                    let mut heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
                    heard.add(bytes, time_worked(pid));
                };
                let (_, out, err, status) = tokio::join!(
                    send,
                    read_pipe(&mut stdout_pipe, hear),
                    read_pipe(&mut stderr_pipe, |bytes| stderr.extend_from_slice(bytes)),
                    child.wait()
                );
                out?;
                err?;
                status
            };
            let ended = tokio::select! {
                ended = solve => Some(ended.map_err(|e| error(format!("Z3 I/O error: {e}")))?),
                () = overdue(pid, Duration::from_millis(timeout_ms), &heard) => None,
            };
            let heard = heard.into_inner().unwrap_or_else(PoisonError::into_inner);
            let run = Z3Run {
                stdout: String::from_utf8_lossy(&heard.stdout).into_owned(),
                took: heard.took,
                waited: elapsed_ms(heard.at),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
                status: ended,
            };
            if !omit_lp_dio && run.refused_a_parameter() {
                self.omit_lp_dio.store(true, Ordering::Relaxed);
                continue;
            }
            return Ok(run);
        }
    }

    /// Names an answer by all that decides it: the scripts, the budget, and
    /// the solver, which may be replaced between two sessions.
    fn cache_key(&self, scripts: &[&str], tier: u8, rlimit: u64) -> String {
        let mut hasher = Sha256::new();
        for script in scripts {
            hasher.update((script.len() as u64).to_le_bytes());
            hasher.update(script.as_bytes());
        }
        hasher.update([tier]);
        hasher.update(rlimit.to_le_bytes());
        if let Some(z3) = &self.z3_path {
            hasher.update(z3.as_os_str().as_encoded_bytes());
            if let Ok(meta) = std::fs::metadata(z3) {
                hasher.update(meta.len().to_le_bytes());
                let changed = meta.modified().ok();
                let changed = changed.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
                hasher.update(changed.unwrap_or_default().as_nanos().to_le_bytes());
            }
        }
        hex::encode(hasher.finalize())
    }

    /// The stored answer: its state text and its model text.
    fn cached(&self, key: &str) -> Option<(String, String)> {
        let db = self.cache.lock().ok()?;
        db.query_row(
            "SELECT state, model_text FROM smt_cache WHERE cache_key = ?1",
            params![key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()
    }

    fn remember(&self, key: &str, state: &str, model: &str) {
        if let Ok(db) = self.cache.lock() {
            let _ = db.execute(
                "INSERT OR REPLACE INTO smt_cache (cache_key, state, model_text) VALUES (?1, ?2, ?3)",
                params![key, state, model],
            );
        }
    }

    pub async fn verify_smt2_script(
        &self,
        smt2: &str,
        tier: u8,
        rlimit: u64,
        timeout_ms: u64,
    ) -> ProtoResult<Z3CheckOutcome> {
        let key = self.cache_key(&[smt2], tier, rlimit);
        if let Some((state, model)) = self.cached(&key) {
            let state = match state.as_str() {
                "discharged" => ProofState::Discharged,
                "open" => ProofState::Open,
                "budget" => ProofState::Budget,
                _ => ProofState::Unencoded,
            };
            return Ok(Z3CheckOutcome {
                state,
                cache_hit: true,
                wall_ms: 0,
                model: (!model.is_empty()).then(|| parse_simple_model(&model)),
            });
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
        let run = self.run_z3(z3, &script, rlimit, timeout_ms).await?;
        if run.status.is_none() {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: format!("z3 timed out after {timeout_ms}ms"),
            });
        }

        let wall_ms = elapsed_ms(started);
        let stdout = &run.stdout;
        let first_verdict = stdout.lines().next().unwrap_or("").trim();
        // A failed solver run with no verdict is an error, not an
        // `Unencoded` result. (A run that *did* print a verdict can still
        // exit nonzero: the appended `(get-model)` errors after `unsat`.)
        if run.failed() && !matches!(first_verdict, "sat" | "unsat" | "unknown") {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: format!("Z3 failed: {}{stdout}", run.stderr),
            });
        }
        let (state, state_str, model) = match first_verdict {
            "unsat" => (ProofState::Discharged, "discharged", None),
            "sat" => (ProofState::Open, "open", Some(parse_simple_model(stdout))),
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
            self.remember(&key, state_str, &model_txt);
        }

        Ok(Z3CheckOutcome {
            state,
            cache_hit: false,
            wall_ms,
            model,
        })
    }
}

fn proof_row(r: &SmtRowRecord, tier: u8) -> ProofObligationRow {
    ProofObligationRow {
        id: format!("{}_{}", r.file_index, r.row_k),
        symbol: r.symbol.clone(),
        kind: r.kind,
        state: if r.unencoded {
            ProofState::Unencoded
        } else if r.encoded || r.derived.is_some() {
            ProofState::Queued
        } else {
            ProofState::Checker
        },
        tier,
        smt_sha256: r.hash64.clone(),
        rel_path: (!r.rel_path.is_empty()).then(|| r.rel_path.clone()),
        line: r.site_line,
        rlimit_used: None,
        wall_ms: None,
        candidate_counterexample: None,
    }
}

fn totals(rows: &[ProofObligationRow]) -> ElisionSummary {
    let count = |state| {
        let rows = rows.iter().filter(|o| o.state == state).count();
        u32::try_from(rows).unwrap_or(u32::MAX)
    };
    ElisionSummary {
        total: u32::try_from(rows.len()).unwrap_or(u32::MAX),
        discharged: count(ProofState::Discharged),
        open: count(ProofState::Open),
        budget: count(ProofState::Budget),
    }
}

fn summarize(obligations: Vec<ProofObligationRow>) -> ProofStatusResponse {
    ProofStatusResponse {
        elision_summary: totals(&obligations),
        obligations,
    }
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
    use nitpick_proto::domain::ProofScript;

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
        nitpick_testkit::write_script(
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
        let script = ProofScript {
            text: "(check-sat)\n; batch\n".to_owned(),
            twin: None,
        };
        let effort = batch::Effort {
            tier: 1,
            rlimit: 1_000,
            timeout_ms: 5_000,
        };
        let batch = svc.settle(&script, &[1], effort).await?;
        assert_eq!(batch[0].state, ProofState::Discharged);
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
                rel_path: "main.npk".to_owned(),
                derived: None,
                site_line: 4,
                smt2_path: "0001.smt2".to_owned(),
                encoded: true,
                unencoded: false,
            }];
            let script = ProofScript {
                text: "(set-logic QF_LIA)\n(declare-const divisor Int)\n(push)\n(assert (= divisor 0))\n(check-sat)\n(pop)\n"
                    .to_owned(),
                twin: None,
            };
            let scripts = BTreeMap::from([("0001".to_owned(), script)]);
            let batch = svc2.verify_batches(rows, scripts, 2_000_000, 5_000).await?;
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

    #[test]
    fn parse_simple_model_handles_escaped_quotes_and_utf8_symbols() {
        let model = "sat\n(\n\
            (define-fun s1 () String \"a\"\"b\")\n\
            (define-fun s2 () String \"\"\"hello\")\n\
            (define-fun x\u{00e0}b () Int 1)\n\
            (define-fun x\u{00c5}b () Int 2)\n\
        )\n";
        let got = parse_simple_model(model);
        assert_eq!(got.get("s1").map(String::as_str), Some("\"a\"\"b\""));
        assert_eq!(got.get("s2").map(String::as_str), Some("\"\"\"hello\""));
        assert_eq!(got.get("x\u{00e0}b").map(String::as_str), Some("1"));
        assert_eq!(got.get("x\u{00c5}b").map(String::as_str), Some("2"));
    }
}
