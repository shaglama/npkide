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
            cache: Arc::new(Mutex::new(conn)),
            jobs: Arc::new(queue::Jobs::default()),
            omit_lp_dio: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Runs one script through Z3. `None` means the wall-clock budget ran out.
    /// A Z3 too old to know `lp.dio` is run again without it, once, and that is
    /// remembered for the rest of the session.
    async fn run_z3(
        &self,
        z3: &Path,
        script: &str,
        rlimit: u64,
        timeout_ms: u64,
    ) -> ProtoResult<Option<std::process::Output>> {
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
            // Drain the pipes while writing so large inputs cannot deadlock. A
            // Z3 that exits early closes its stdin; that is not the error to report.
            let solve = async {
                let send = async {
                    let _ = stdin.write_all(script.as_bytes()).await;
                    drop(stdin);
                };
                let (_, output) = tokio::join!(send, child.wait_with_output());
                output
            };
            let Ok(result) = tokio::time::timeout(Duration::from_millis(timeout_ms), solve).await
            else {
                return Ok(None);
            };
            let output = result.map_err(|e| error(format!("Z3 I/O error: {e}")))?;
            if !omit_lp_dio && refused_a_parameter(&output) {
                self.omit_lp_dio.store(true, Ordering::Relaxed);
                continue;
            }
            return Ok(Some(output));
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
        self.run_batches(rows, scripts, rlimit, timeout_ms, |idx, state| {
            obligations[idx].state = state;
        })
        .await?;
        Ok(summarize(obligations))
    }

    async fn run_batches(
        &self,
        rows: &[SmtRowRecord],
        scripts: &BTreeMap<String, String>,
        rlimit: u64,
        timeout_ms: u64,
        mut update: impl FnMut(usize, ProofState),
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
                update(index, ProofState::Verifying);
            }
            let states = self
                .check_batch(script, indices.len(), rlimit, timeout_ms)
                .await?;
            for (idx, state) in indices.into_iter().zip(states) {
                update(idx, state);
            }
        }
        Ok(())
    }

    async fn check_batch(
        &self,
        script: &str,
        count: usize,
        rlimit: u64,
        timeout_ms: u64,
    ) -> ProtoResult<Vec<ProofState>> {
        let error = |detail: String| NitpickProtoError::OracleExecFailed { detail };
        let key = format!("batch:{}", cache_key(script, 1, rlimit));
        if let Ok(db) = self.cache.lock() {
            if let Ok(text) = db.query_row(
                "SELECT state FROM smt_cache WHERE cache_key = ?1",
                params![key],
                |r| r.get::<_, String>(0),
            ) {
                return parse_batch(&text, count);
            }
        }
        let z3 = self
            .z3_path
            .as_ref()
            .ok_or_else(|| error("Z3 not found. Set Z3 or add z3 to PATH.".into()))?;
        let Some(output) = self.run_z3(z3, script, rlimit, timeout_ms).await? else {
            return Ok(vec![ProofState::Budget; count]);
        };
        if !output.status.success() {
            return Err(error(format!(
                "Z3 failed: {}{}",
                String::from_utf8_lossy(&output.stderr),
                String::from_utf8_lossy(&output.stdout)
            )));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let states = parse_batch(&text, count)?;
        if !states.contains(&ProofState::Budget) {
            if let Ok(db) = self.cache.lock() {
                let _ = db.execute(
                    "INSERT OR REPLACE INTO smt_cache VALUES (?1, ?2, '')",
                    params![key, text],
                );
            }
        }
        Ok(states)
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

#[async_trait]
impl Z3VerifierPort for Z3VerifierService {
    async fn enqueue_obligations(&self, rows: Vec<SmtRowRecord>, tier: u8) -> ProtoResult<String> {
        self.enqueue_files(rows, tier).await
    }

    async fn query_status(&self, job_id: &str) -> ProtoResult<ProofStatusResponse> {
        self.jobs.status(job_id)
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
