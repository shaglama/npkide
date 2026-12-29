//! Jobs own their input scripts, so a shadow workspace may disappear as soon
//! as compilation finishes. Results are isolated by job even for the same file.
use std::collections::VecDeque;
use std::sync::atomic::AtomicU64;
use tokio::sync::Semaphore;
use tokio::task::AbortHandle;

use super::*;
use crate::batch::Effort;
use nitpick_proto::domain::{ProofProgress, ProofScript, ProofScripts};

const MAX_JOBS: usize = 16;

/// A job goes on this long without a question about it. The page asks several
/// times a second, and once a minute from a tab that has long been hidden.
const PATIENCE: Duration = Duration::from_secs(180);

struct Job {
    id: String,
    result: Arc<Mutex<Result<Table, String>>>,
    /// When someone last asked about it.
    asked: Arc<Mutex<Instant>>,
    task: AbortHandle,
}

/// Returns once nobody has asked for that long.
async fn forgotten(asked: &Mutex<Instant>, patience: Duration) {
    loop {
        let since = asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .elapsed();
        if since >= patience {
            return;
        }
        tokio::time::sleep(patience - since).await;
    }
}

/// A job's rows, each with the revision of the table that last changed it.
struct Table {
    rows: Vec<ProofObligationRow>,
    changed_in: Vec<u64>,
    revision: u64,
}

impl Table {
    fn new(rows: Vec<ProofObligationRow>) -> Self {
        Self {
            changed_in: vec![0; rows.len()],
            rows,
            revision: 0,
        }
    }

    fn settled(&self) -> bool {
        let pending =
            |r: &ProofObligationRow| matches!(r.state, ProofState::Queued | ProofState::Verifying);
        !self.rows.iter().any(pending)
    }
}

pub(super) struct Jobs {
    next: AtomicU64,
    slots: Semaphore,
    entries: Mutex<VecDeque<Job>>,
    patience: Duration,
}

impl Default for Jobs {
    fn default() -> Self {
        Self {
            next: AtomicU64::new(1),
            slots: Semaphore::new(2),
            entries: Mutex::default(),
            patience: PATIENCE,
        }
    }
}

fn error(message: impl Into<String>) -> NitpickProtoError {
    NitpickProtoError::OracleExecFailed {
        detail: message.into(),
    }
}

impl Jobs {
    /// Looks at a job's table. A job that failed answers with its error.
    fn look<T>(&self, id: &str, read: impl FnOnce(&Table) -> T) -> ProtoResult<T> {
        let entries = self
            .entries
            .lock()
            .map_err(|_| error("proof queue unavailable"))?;
        let job = entries
            .iter()
            .find(|j| j.id == id)
            .ok_or_else(|| error("unknown or expired proof job"))?;
        *job.asked.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
        // Read before the table: a job that ends in between has settled it.
        let ended = job.task.is_finished();
        let result = job
            .result
            .lock()
            .map_err(|_| error("proof result unavailable"))?;
        let table = result.as_ref().map_err(|e| error(e.clone()))?;
        if ended && !table.settled() {
            return Err(error("proof worker stopped unexpectedly"));
        }
        Ok(read(table))
    }

    pub(super) fn status(&self, id: &str) -> ProtoResult<ProofStatusResponse> {
        self.look(id, |table| summarize(table.rows.clone()))
    }
}

impl Z3VerifierService {
    /// The rows of a job that changed after revision `since`. All rows are
    /// queued, or settled without a solver, in revision 0.
    pub fn progress(&self, id: &str, since: u64) -> ProtoResult<ProofProgress> {
        self.jobs.look(id, |table| ProofProgress {
            revision: table.revision,
            changed: table
                .rows
                .iter()
                .zip(&table.changed_in)
                .filter(|(_, revision)| **revision > since)
                .map(|(row, _)| row.clone())
                .collect(),
            elision_summary: totals(&table.rows),
        })
    }

    /// Start a verification with the scripts returned by the compiler. Poll
    /// the returned id via Z3VerifierPort::query_status until all rows settle.
    pub fn enqueue_batches(
        &self,
        rows: Vec<SmtRowRecord>,
        scripts: ProofScripts,
        tier: u8,
        rlimit: u64,
        timeout_ms: u64,
    ) -> ProtoResult<String> {
        if !matches!(tier, 1 | 2) {
            return Err(error("proof tier must be 1 or 2"));
        }
        let mut entries = self
            .jobs
            .entries
            .lock()
            .map_err(|_| error("proof queue unavailable"))?;
        if entries.len() >= MAX_JOBS {
            let oldest = entries
                .iter()
                .position(|j| j.task.is_finished())
                .ok_or_else(|| error("proof queue full"))?;
            entries.remove(oldest);
        }
        let seq = self.jobs.next.fetch_add(1, Ordering::Relaxed);
        let id = format!("z3-job-tier{tier}-{seq}");
        let result = Arc::new(Mutex::new(Ok(Table::new(
            rows.iter()
                .map(|r| proof_row(r, if r.encoded { tier } else { r.tier }))
                .collect(),
        ))));
        let output = Arc::clone(&result);
        let asked = Arc::new(Mutex::new(Instant::now()));
        let last_asked = Arc::clone(&asked);
        let worker = self.clone();
        let task = tokio::spawn(async move {
            let work = async {
                let _slot = worker
                    .jobs
                    .slots
                    .acquire()
                    .await
                    .map_err(|_| error("proof queue unavailable"))?;
                let effort = Effort {
                    tier,
                    rlimit,
                    timeout_ms,
                };
                worker
                    .run_batches(&rows, scripts, effort, |news| {
                        if let Ok(mut lock) = output.lock() {
                            if let Ok(table) = lock.as_mut() {
                                table.revision += 1;
                                for (index, update) in news {
                                    update.apply(&mut table.rows[index]);
                                    table.changed_in[index] = table.revision;
                                }
                            }
                        }
                    })
                    .await
            };
            // A page that was closed does not say so. Dropping the work ends
            // its solvers.
            let run = tokio::select! {
                run = work => run,
                () = forgotten(&last_asked, worker.jobs.patience) => {
                    Err(error("stopped, since nobody asked about this proof any more"))
                }
            };
            if let Err(e) = run {
                if let Ok(mut lock) = output.lock() {
                    *lock = Err(e.to_string());
                }
            }
        });
        entries.push_back(Job {
            id: id.clone(),
            result,
            asked,
            task: task.abort_handle(),
        });
        Ok(id)
    }

    /// Dropping the running solver future terminates its child via kill_on_drop.
    pub fn cancel_job(&self, id: &str) -> ProtoResult<()> {
        let mut entries = self
            .jobs
            .entries
            .lock()
            .map_err(|_| error("proof queue unavailable"))?;
        if let Some(index) = entries.iter().position(|j| j.id == id) {
            if let Some(job) = entries.remove(index) {
                job.task.abort();
            }
        }
        Ok(())
    }

    /// File-backed callers pass the actual script paths. The IDE uses
    /// enqueue_batches instead, since its scripts live only in memory.
    pub(super) async fn enqueue_files(
        &self,
        rows: Vec<SmtRowRecord>,
        tier: u8,
    ) -> ProtoResult<String> {
        let (rlimit, timeout) = match tier {
            1 => (2_000_000, 5000),
            2 => (20_000_000, 30_000),
            _ => return Err(error("proof tier must be 1 or 2")),
        };
        let mut paths = BTreeMap::new();
        for row in rows.iter().filter(|r| r.encoded && !r.unencoded) {
            if paths
                .insert(&row.file_index, &row.smt2_path)
                .is_some_and(|p| p != &row.smt2_path)
            {
                return Err(error(format!(
                    "conflicting SMT inputs for {}",
                    row.file_index
                )));
            }
        }
        let mut scripts = BTreeMap::new();
        for (file, path) in paths {
            let script = tokio::fs::read_to_string(path)
                .await
                .map_err(|e| error(format!("cannot read {path}: {e}")))?;
            let script = ProofScript {
                text: script,
                twin: None,
            };
            scripts.insert(file.clone(), script);
        }
        self.enqueue_batches(rows, scripts, tier, rlimit, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_proto::domain::SmtObligationKind;

    fn row(file: &str) -> SmtRowRecord {
        SmtRowRecord {
            file_index: "0001".into(),
            row_k: 1,
            kind: SmtObligationKind::DivZero,
            hash64: "0".repeat(64),
            encoded: true,
            unencoded: false,
            derived: None,
            symbol: "divide".into(),
            rel_path: "main.npk".into(),
            site_line: 14,
            tier: 1,
            smt2_path: file.into(),
        }
    }

    async fn settled(service: &Z3VerifierService, id: &str) -> ProtoResult<ProofStatusResponse> {
        for _ in 0..500 {
            let result = service.query_status(id).await?;
            if !result
                .obligations
                .iter()
                .any(|r| matches!(r.state, ProofState::Queued | ProofState::Verifying))
            {
                return Ok(result);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Err(error("timed out waiting for proof worker"))
    }

    #[tokio::test]
    async fn checker_and_unencoded_rows_need_no_solver_and_failures_are_visible() -> ProtoResult<()>
    {
        let svc = Z3VerifierService::in_memory()?;
        let mut checker = row("");
        checker.encoded = false;
        let unencoded = SmtRowRecord {
            unencoded: true,
            row_k: 2,
            ..checker.clone()
        };
        let id = svc.enqueue_obligations(vec![checker, unencoded], 1).await?;
        let report = settled(&svc, &id).await?;
        assert_eq!(report.obligations[0].state, ProofState::Checker);
        assert_eq!(report.obligations[1].state, ProofState::Unencoded);
        assert!(svc.enqueue_obligations(vec![row("")], 2).await.is_err());
        let other = svc.enqueue_batches(vec![row("")], BTreeMap::new(), 2, 1000, 1000)?;
        assert!(settled(&svc, &other).await.is_err());
        svc.cancel_job(&other)?;
        assert!(svc.query_status(&other).await.is_err());
        assert_eq!(svc.query_status(&id).await?, report);
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn progress_names_only_the_rows_that_changed() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let fake = dir.path().join("solver");
        // Answers the first script at once and the second when told to.
        nitpick_testkit::write_script(
            &fake,
            "#!/bin/sh\nif grep -q second; then while [ ! -e \"${0%/*}/go\" ]; do sleep 0.01; done; fi\necho unsat\n",
        )?;
        let mut svc = Z3VerifierService::in_memory()?;
        svc.z3_path = Some(fake);
        let mut checker = row("");
        (checker.encoded, checker.row_k) = (false, 2);
        let second = SmtRowRecord {
            file_index: "0002".into(),
            ..row("")
        };
        let script = |text: &str| ProofScript {
            text: format!("; {text}\n(check-sat)\n"),
            twin: None,
        };
        let id = svc.enqueue_batches(
            vec![row(""), checker, second],
            BTreeMap::from([
                ("0001".into(), script("first")),
                ("0002".into(), script("second")),
            ]),
            1,
            1_000,
            30_000,
        )?;
        let ids = |p: &ProofProgress| -> Vec<(String, ProofState)> {
            let pair = |r: &ProofObligationRow| (r.id.clone(), r.state);
            p.changed.iter().map(pair).collect()
        };
        let mut seen = svc.progress(&id, 0)?;
        for _ in 0..500 {
            if ids(&seen).contains(&("0001_1".into(), ProofState::Discharged)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            seen = svc.progress(&id, 0)?;
        }
        // The row the compiler settled never changes, so it is never sent.
        assert!(!ids(&seen).iter().any(|(id, _)| id == "0001_2"));
        assert_eq!(seen.elision_summary.total, 3);
        assert_eq!(seen.elision_summary.discharged, 1);
        std::fs::write(dir.path().join("go"), "")?;
        let after = seen.revision;
        settled(&svc, &id).await?;
        let seen = svc.progress(&id, after)?;
        assert_eq!(ids(&seen), [("0002_1".into(), ProofState::Discharged)]);
        assert_eq!(seen.elision_summary.discharged, 2);
        let nothing = svc.progress(&id, seen.revision)?;
        assert!(nothing.changed.is_empty() && nothing.revision == seen.revision);
        assert!(svc.progress("z3-job-tier1-99", 0).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn cancelling_a_running_job_terminates_the_solver(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let pid = dir.path().join("pid");
        let fake = dir.path().join("solver");
        nitpick_testkit::write_script(
            &fake,
            "#!/bin/sh\necho $$ > \"${0%/*}/pid\"\nexec sleep 30\n",
        )?;
        let mut svc = Z3VerifierService::in_memory()?;
        svc.z3_path = Some(fake);
        let id = svc.enqueue_batches(
            vec![row("")],
            BTreeMap::from([(
                "0001".into(),
                ProofScript {
                    text: "(check-sat)".into(),
                    twin: None,
                },
            )]),
            1,
            1000,
            30_000,
        )?;
        let proc_dir = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(id) = std::fs::read_to_string(&pid)
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                {
                    return PathBuf::from(format!("/proc/{id}"));
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        assert_eq!(
            svc.query_status(&id).await?.obligations[0].state,
            ProofState::Verifying
        );
        svc.cancel_job(&id)?;
        assert!(svc.query_status(&id).await.is_err());
        tokio::time::timeout(Duration::from_secs(3), async {
            while proc_dir.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        Ok(())
    }

    /// The page that wanted to know is gone, and never said so.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_job_that_nobody_asks_about_ends() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let fake = dir.path().join("solver");
        nitpick_testkit::write_script(&fake, "#!/bin/sh\ntouch \"${0%/*}/$$\"\nexec sleep 30\n")?;
        let running = || -> std::io::Result<usize> {
            Ok(std::fs::read_dir(dir.path())?
                .flatten()
                .filter(|e| Path::new("/proc").join(e.file_name()).exists())
                .count())
        };
        let mut svc = Z3VerifierService::in_memory()?;
        svc.z3_path = Some(fake);
        let patience = Duration::from_millis(400);
        svc.jobs = Arc::new(Jobs {
            patience,
            ..Jobs::default()
        });
        let script = ProofScript {
            text: "(check-sat)".into(),
            twin: None,
        };
        let id = svc.enqueue_batches(
            vec![row("")],
            BTreeMap::from([("0001".into(), script)]),
            1,
            1000,
            30_000,
        )?;
        // As long as someone does, it goes on.
        for _ in 0..12 {
            tokio::time::sleep(patience / 4).await;
            svc.progress(&id, 0)?;
        }
        assert_eq!(running()?, 1);
        tokio::time::timeout(Duration::from_secs(10), async {
            while running().is_ok_and(|n| n > 0) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let gone = svc.progress(&id, 0).map(|_| ()).map_err(|e| e.to_string());
        assert!(
            gone.as_ref().is_err_and(|e| e.contains("nobody asked")),
            "{gone:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn distinct_file_jobs_reach_opposite_verdicts() -> Result<(), Box<dyn std::error::Error>>
    {
        let svc = Z3VerifierService::in_memory()?;
        if svc.z3_path.is_none() {
            nitpick_testkit::skipped("z3");
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("0001.smt2");
        let record = row(&path.to_string_lossy());
        std::fs::write(&path, "(assert false)\n(check-sat)\n")?;
        let a = svc.enqueue_obligations(vec![record.clone()], 1).await?;
        std::fs::write(&path, "(check-sat)\n")?;
        let b = svc.enqueue_obligations(vec![record], 1).await?;
        assert_ne!(a, b);
        assert_eq!(settled(&svc, &a).await?.elision_summary.discharged, 1);
        assert_eq!(settled(&svc, &b).await?.elision_summary.open, 1);
        std::fs::write(&path, "(check-sat)\n(assert false)\n(check-sat)\n")?;
        let first = row(&path.to_string_lossy());
        let second = SmtRowRecord {
            row_k: 2,
            ..first.clone()
        };
        let id = svc.enqueue_obligations(vec![second, first], 1).await?;
        let report = settled(&svc, &id).await?;
        assert_eq!(report.obligations[0].state, ProofState::Discharged);
        assert_eq!(report.obligations[1].state, ProofState::Open);
        Ok(())
    }
}
