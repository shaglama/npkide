//! Jobs own their input scripts, so a shadow workspace may disappear as soon
//! as compilation finishes. Results are isolated by job even for the same file.
use std::collections::VecDeque;
use std::sync::atomic::AtomicU64;
use tokio::sync::Semaphore;
use tokio::task::AbortHandle;

use super::*;

const MAX_JOBS: usize = 16;

struct Job {
    id: String,
    result: Arc<Mutex<Result<Vec<ProofObligationRow>, String>>>,
    task: AbortHandle,
}

pub(super) struct Jobs {
    next: AtomicU64,
    slots: Semaphore,
    entries: Mutex<VecDeque<Job>>,
}

impl Default for Jobs {
    fn default() -> Self {
        Self {
            next: AtomicU64::new(1),
            slots: Semaphore::new(2),
            entries: Mutex::default(),
        }
    }
}

fn error(message: impl Into<String>) -> NitpickProtoError {
    NitpickProtoError::OracleExecFailed {
        detail: message.into(),
    }
}

impl Jobs {
    pub(super) fn status(&self, id: &str) -> ProtoResult<ProofStatusResponse> {
        let entries = self
            .entries
            .lock()
            .map_err(|_| error("proof queue unavailable"))?;
        let job = entries
            .iter()
            .find(|j| j.id == id)
            .ok_or_else(|| error("unknown or expired proof job"))?;
        let result = job
            .result
            .lock()
            .map_err(|_| error("proof result unavailable"))?;
        let rows = result.as_ref().map_err(|e| error(e.clone()))?;
        if job.task.is_finished()
            && rows
                .iter()
                .any(|r| matches!(r.state, ProofState::Queued | ProofState::Verifying))
        {
            return Err(error("proof worker stopped unexpectedly"));
        }
        Ok(summarize(rows.clone()))
    }
}

impl Z3VerifierService {
    /// Start a verification with the scripts returned by the compiler. Poll
    /// the returned id via Z3VerifierPort::query_status until all rows settle.
    pub fn enqueue_batches(
        &self,
        rows: Vec<SmtRowRecord>,
        scripts: BTreeMap<String, String>,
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
        let result = Arc::new(Mutex::new(Ok(rows
            .iter()
            .map(|r| proof_row(r, if r.encoded { tier } else { r.tier }))
            .collect::<Vec<_>>())));
        let output = Arc::clone(&result);
        let worker = self.clone();
        let task = tokio::spawn(async move {
            let Ok(_slot) = worker.jobs.slots.acquire().await else {
                return;
            };
            let run = worker
                .run_batches(&rows, &scripts, tier, rlimit, timeout_ms, |i, upd| {
                    if let Ok(mut lock) = output.lock() {
                        if let Ok(ref mut obligations) = *lock {
                            obligations[i].state = upd.state;
                            if upd.wall_ms.is_some() {
                                obligations[i].wall_ms = upd.wall_ms;
                            }
                            if upd.counterexample.is_some() {
                                obligations[i].candidate_counterexample = upd.counterexample;
                            }
                        }
                    }
                })
                .await;
            if let Err(e) = run {
                if let Ok(mut lock) = output.lock() {
                    *lock = Err(e.to_string());
                }
            }
        });
        entries.push_back(Job {
            id: id.clone(),
            result,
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
            symbol: "divide".into(),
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

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn cancelling_a_running_job_terminates_the_solver(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let pid = dir.path().join("pid");
        let fake = dir.path().join("solver");
        std::fs::write(
            &fake,
            "#!/bin/sh\necho $$ > \"${0%/*}/pid\"\nexec sleep 30\n",
        )?;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))?;
        let mut svc = Z3VerifierService::in_memory()?;
        svc.z3_path = Some(fake);
        let id = svc.enqueue_batches(
            vec![row("")],
            BTreeMap::from([("0001".into(), "(check-sat)".into())]),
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

    #[tokio::test]
    async fn distinct_file_jobs_reach_opposite_verdicts() -> Result<(), Box<dyn std::error::Error>>
    {
        let svc = Z3VerifierService::in_memory()?;
        if svc.z3_path.is_none() {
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
