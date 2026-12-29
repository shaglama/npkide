//! Settles every proof row of one compile.
//!
//! The compiler writes one script per function: a shared preamble, then a
//! push/check/pop block for each obligation. The scripts do not depend on
//! each other, so several run side by side.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use nitpick_proto::domain::{
    ProofScript, ProofScripts, ProofState, ProofStatusResponse, SmtRowRecord,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::task::JoinSet;

use crate::{parse_sexpr, proof_row, summarize, SExpr, Z3Run, Z3VerifierService};

type Model = BTreeMap<String, String>;

/// What a run has learned about one row.
#[derive(Debug, Clone)]
pub(crate) struct RowUpdate {
    pub(crate) state: ProofState,
    pub(crate) wall_ms: Option<u64>,
    pub(crate) counterexample: Option<Model>,
}

impl RowUpdate {
    fn state(state: ProofState) -> Self {
        Self {
            state,
            wall_ms: None,
            counterexample: None,
        }
    }
}

/// How hard to try: the setting's budget per check and per script.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Effort {
    pub(crate) tier: u8,
    pub(crate) rlimit: u64,
    pub(crate) timeout_ms: u64,
}

type News = (usize, RowUpdate);

fn error(detail: impl Into<String>) -> NitpickProtoError {
    NitpickProtoError::OracleExecFailed {
        detail: detail.into(),
    }
}

impl Z3VerifierService {
    /// Verifies every row and returns when all are settled.
    pub async fn verify_batches(
        &self,
        rows: Vec<SmtRowRecord>,
        scripts: ProofScripts,
        rlimit: u64,
        timeout_ms: u64,
    ) -> ProtoResult<ProofStatusResponse> {
        let mut table: Vec<_> = rows.iter().map(|r| proof_row(r, r.tier)).collect();
        let effort = Effort {
            tier: 1,
            rlimit,
            timeout_ms,
        };
        self.run_batches(&rows, scripts, effort, |news| {
            for (index, update) in news {
                update.apply(&mut table[index]);
            }
        })
        .await?;
        Ok(summarize(table))
    }

    /// Runs the scripts of `rows`, telling `tell` about rows as they start
    /// and settle. Dropping the future ends every solver.
    pub(crate) async fn run_batches(
        &self,
        rows: &[SmtRowRecord],
        mut scripts: ProofScripts,
        effort: Effort,
        mut tell: impl FnMut(Vec<News>),
    ) -> ProtoResult<()> {
        let mut by_file: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, row) in rows.iter().enumerate() {
            if row.encoded && !row.unencoded {
                by_file.entry(&row.file_index).or_default().push(i);
            }
        }
        let mut running = JoinSet::new();
        let (sender, mut inbox) = unbounded_channel();
        for (file, mut indices) in by_file {
            // Scripts check obligations in ordinal order. A caller may supply
            // rows in display order, which can be different.
            indices.sort_unstable_by_key(|&index| rows[index].row_k);
            let numbers: Vec<u32> = indices.iter().map(|&i| rows[i].row_k).collect();
            if numbers.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err(error(format!("duplicate SMT obligation number in {file}")));
            }
            let script = scripts
                .remove(file)
                .ok_or_else(|| error(format!("missing SMT input for {file}")))?;
            let (service, sender) = (self.clone(), sender.clone());
            running.spawn(async move {
                service
                    .run_script(&script, &indices, &numbers, effort, &sender)
                    .await
            });
        }
        drop(sender);
        let mut verdicts = BTreeMap::new();
        while let Some(news) = inbox.recv().await {
            for (index, update) in &news {
                verdicts.insert(rows[*index].id(), update.state);
            }
            tell(news);
        }
        while let Some(ended) = running.join_next().await {
            ended.map_err(|e| error(format!("a proof task stopped: {e}")))??;
        }
        // Rows with no script of their own follow from the others.
        tell(
            rows.iter()
                .enumerate()
                .filter_map(|(i, row)| {
                    let rule = row.derived.as_ref()?;
                    let holds = rule.measured
                        && rule
                            .rests_on
                            .iter()
                            .all(|id| verdicts.get(id) == Some(&ProofState::Discharged));
                    let state = if holds {
                        ProofState::Discharged
                    } else {
                        ProofState::Open
                    };
                    Some((i, RowUpdate::state(state)))
                })
                .collect(),
        );
        Ok(())
    }

    async fn run_script(
        &self,
        script: &ProofScript,
        indices: &[usize],
        numbers: &[u32],
        effort: Effort,
        sender: &UnboundedSender<Vec<News>>,
    ) -> ProtoResult<()> {
        let _slot = self
            .solvers
            .acquire()
            .await
            .map_err(|_| error("the solver pool is closed"))?;
        // Nobody left to tell is nobody left to work for.
        let verifying = |&i| (i, RowUpdate::state(ProofState::Verifying));
        if sender
            .send(indices.iter().map(verifying).collect())
            .is_err()
        {
            return Ok(());
        }
        let settled = self.settle(script, numbers, effort).await?;
        let _ = sender.send(indices.iter().copied().zip(settled).collect());
        Ok(())
    }

    /// The verdict on each check of one script, in order. `numbers` are the
    /// checks' row numbers.
    pub(crate) async fn settle(
        &self,
        script: &ProofScript,
        numbers: &[u32],
        effort: Effort,
    ) -> ProtoResult<Vec<RowUpdate>> {
        let count = numbers.len();
        let mut parts = vec![script.text.as_str()];
        parts.extend(script.twin.iter().map(|twin| twin.text.as_str()));
        let key = format!(
            "batch:{}",
            self.cache_key(&parts, effort.tier, effort.rlimit)
        );
        if let Some((text, models)) = self.cached(&key) {
            let mut models: BTreeMap<usize, Model> =
                serde_json::from_str(&models).unwrap_or_default();
            let states = parse_batch(&text, count)?;
            let update = |(i, state)| RowUpdate {
                state,
                wall_ms: Some(0),
                counterexample: models.remove(&i),
            };
            return Ok(states.into_iter().enumerate().map(update).collect());
        }
        let started = Instant::now();
        let (mut states, mut complete) = self.verdicts(&script.text, count, effort).await?;
        let wall_ms = elapsed_ms(started);
        let cut_off = !complete;

        // A check that the budget did not settle may have a second form, over
        // the reals, that is easier. It can only show that a check holds.
        if let Some(twin) = &script.twin {
            let unsettled = |row: &u32| {
                let at = numbers.iter().position(|n| n == row)?;
                (states[at] == ProofState::Budget).then_some(at)
            };
            let places: Vec<_> = twin.rows.iter().map(unsettled).collect();
            if places.iter().any(Option::is_some) {
                let (second, finished) = self.verdicts(&twin.text, twin.rows.len(), effort).await?;
                complete &= finished;
                for (place, state) in places.into_iter().zip(second) {
                    if let (Some(at), ProofState::Discharged) = (place, state) {
                        states[at] = state;
                    }
                }
            }
        }

        let open: BTreeSet<usize> = (0..count)
            .filter(|&i| states[i] == ProofState::Open)
            .collect();
        let mut models = BTreeMap::new();
        if !open.is_empty() {
            let ask = model_script(&script.text, &open);
            // The verdicts stand without a counterexample, so a solver that
            // fails here only leaves the examples out.
            match self.solve(&ask, effort).await {
                Ok(Z3Run::Finished(output)) => {
                    models = parse_models(&String::from_utf8_lossy(&output.stdout), &open);
                }
                Ok(Z3Run::TimedOut { stdout }) => {
                    models = parse_models(&String::from_utf8_lossy(&stdout), &open);
                    complete = false;
                }
                Err(_) => complete = false,
            }
        }
        // The same script with the same budget gives the same answer again,
        // "unknown" included. Only the clock makes a run unrepeatable.
        if complete {
            let text: String = states.iter().map(|s| verdict_line(*s)).collect();
            let models = serde_json::to_string(&models).unwrap_or_default();
            self.remember(&key, &text, &models);
        }
        let per_check = (wall_ms / count.max(1) as u64).max(u64::from(wall_ms > 0));
        let update = |(i, state)| RowUpdate {
            state,
            // A check the clock cut off took the whole run's time.
            wall_ms: Some(if cut_off && state == ProofState::Budget {
                wall_ms
            } else {
                per_check
            }),
            counterexample: models.remove(&i),
        };
        Ok(states.into_iter().enumerate().map(update).collect())
    }

    /// One verdict per check, and whether Z3 got through all of them. When
    /// the time runs out, the checks it had answered keep their verdicts and
    /// the rest are `Budget`.
    async fn verdicts(
        &self,
        script: &str,
        count: usize,
        effort: Effort,
    ) -> ProtoResult<(Vec<ProofState>, bool)> {
        match self.solve(script, effort).await? {
            Z3Run::Finished(output) => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if !output.status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    return Err(error(format!("Z3 failed: {stderr}{stdout}")));
                }
                Ok((parse_batch(&stdout, count)?, true))
            }
            Z3Run::TimedOut { stdout } => {
                let stdout = String::from_utf8_lossy(&stdout);
                Ok((parse_partial_batch(&stdout, count), false))
            }
        }
    }

    async fn solve(&self, script: &str, effort: Effort) -> ProtoResult<Z3Run> {
        let z3 = self
            .z3_path
            .as_ref()
            .ok_or_else(|| error("Z3 not found. Set Z3 or add z3 to PATH."))?;
        self.run_z3(z3, script, effort.rlimit, effort.timeout_ms)
            .await
    }
}

impl RowUpdate {
    pub(crate) fn apply(self, row: &mut nitpick_proto::domain::ProofObligationRow) {
        row.state = self.state;
        if self.wall_ms.is_some() {
            row.wall_ms = self.wall_ms;
        }
        if self.counterexample.is_some() {
            row.candidate_counterexample = self.counterexample;
        }
    }
}

/// How many solvers may run at once: `NITPICK_Z3_JOBS`, else half of what the
/// machine can run, which leaves room for the editor and the compiler.
pub(crate) fn solver_slots() -> Arc<tokio::sync::Semaphore> {
    let asked = std::env::var("NITPICK_Z3_JOBS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0);
    let half = std::thread::available_parallelism().map_or(1, |n| n.get() / 2);
    let slots = asked.unwrap_or(half.clamp(1, 8)).min(256);
    Arc::new(tokio::sync::Semaphore::new(slots))
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn verdict_line(state: ProofState) -> &'static str {
    match state {
        ProofState::Discharged => "unsat\n",
        ProofState::Open => "sat\n",
        _ => "unknown\n",
    }
}

fn verdict(line: &str) -> Option<ProofState> {
    match line.trim() {
        "unsat" => Some(ProofState::Discharged),
        "sat" => Some(ProofState::Open),
        "unknown" => Some(ProofState::Budget),
        _ => None,
    }
}

fn parse_batch(output: &str, count: usize) -> ProtoResult<Vec<ProofState>> {
    let states: Option<Vec<_>> = output.lines().map(verdict).collect();
    states
        .filter(|s| s.len() == count)
        .ok_or_else(|| error(format!("Z3 verdicts do not match {count} compiler checks")))
}

/// The verdicts a batch printed before its time ran out, one per line in
/// check order, with every check it did not reach marked Budget. Output that
/// is not one verdict per line cannot be matched to the checks, and then
/// every check is Budget.
fn parse_partial_batch(output: &str, count: usize) -> Vec<ProofState> {
    // A last line without its newline may still have been in progress.
    let whole = output.rfind('\n').map_or("", |end| &output[..=end]);
    let read: Option<Vec<_>> = whole.lines().map(verdict).collect();
    let mut states = read.filter(|s| s.len() <= count).unwrap_or_default();
    states.resize(count, ProofState::Budget);
    states
}

/// The script with a question for the model after each check in `open`, and
/// without the blocks of the other checks.
fn model_script(script: &str, open: &BTreeSet<usize>) -> String {
    let mut out = String::with_capacity(script.len() / 2);
    let mut depth = 0usize;
    let mut block = 0;
    let mut wanted = false;
    let mut check = 0;
    for line in script.split_inclusive('\n') {
        let command = line.trim();
        if command.starts_with("(push") {
            if depth == 0 {
                (block, wanted) = (out.len(), false);
            }
            depth += 1;
        }
        if command == "(check-sat)" {
            if open.contains(&check) {
                out.push_str("(check-sat)\n(get-model)\n");
                wanted = true;
            }
            check += 1;
            continue;
        }
        out.push_str(line);
        if command.starts_with("(pop") {
            depth = depth.saturating_sub(1);
            if depth == 0 && !wanted {
                out.truncate(block);
            }
        }
    }
    out
}

/// Reads the answers to `model_script`: for each open check a verdict and
/// then its model, or an error where there is none.
fn parse_models(output: &str, open: &BTreeSet<usize>) -> BTreeMap<usize, Model> {
    let bytes = output.as_bytes();
    let mut models = BTreeMap::new();
    let mut at = 0;
    let mut next = || {
        let (expr, end) = parse_sexpr(bytes, at)?;
        at = end;
        Some(expr)
    };
    for &check in open {
        let (Some(SExpr::Atom(verdict)), Some(answer)) = (next(), next()) else {
            break;
        };
        if verdict == "sat" {
            let model = crate::bindings(&answer);
            if !model.is_empty() {
                models.insert(check, model);
            }
        }
    }
    models
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_proto::domain::{DerivedProof, ProofTwin, SmtObligationKind};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    pub(crate) fn script(text: &str) -> ProofScript {
        ProofScript {
            text: text.to_owned(),
            twin: None,
        }
    }

    const QUICK: Effort = Effort {
        tier: 1,
        rlimit: 1_000,
        timeout_ms: 5_000,
    };

    fn row(file: &str, k: u32) -> SmtRowRecord {
        SmtRowRecord {
            file_index: file.to_owned(),
            row_k: k,
            kind: SmtObligationKind::Terminate,
            hash64: "0".repeat(64),
            encoded: true,
            unencoded: false,
            derived: None,
            symbol: "f".to_owned(),
            rel_path: "main.npk".to_owned(),
            site_line: 1,
            tier: 1,
            smt2_path: format!("{file}.smt2"),
        }
    }

    #[test]
    fn refuses_ambiguous_verdicts() -> ProtoResult<()> {
        assert_eq!(
            parse_batch("sat\nunsat\nunknown\n", 3)?,
            [ProofState::Open, ProofState::Discharged, ProofState::Budget]
        );
        assert!(parse_batch("sat\n", 2).is_err());
        assert!(parse_batch("error\nunsat\n", 1).is_err());
        assert!(parse_batch("error\nunsat\n", 2).is_err());
        Ok(())
    }

    #[test]
    fn a_model_is_asked_for_only_where_a_check_is_open() {
        let script = "(declare-const x Int)\n(push)\n(assert (= x 1))\n(check-sat)\n(pop)\n(push)\n(push)\n(assert (= x 2))\n(check-sat)\n(pop)\n(check-sat)\n(pop)\n(assert (> x 0))\n(check-sat)\n(push)\n(check-sat)\n(pop)\n";
        assert_eq!(
            model_script(script, &BTreeSet::from([2, 4])),
            "(declare-const x Int)\n(push)\n(push)\n(assert (= x 2))\n(pop)\n(check-sat)\n(get-model)\n(pop)\n(assert (> x 0))\n(push)\n(check-sat)\n(get-model)\n(pop)\n"
        );
        // An answer may be missing, refused, or cut short.
        let output = "sat\n(\n  (define-fun x () Int\n    (- 5))\n)\nunknown\n(error \"line 9 column 11: model is (not) available\")\nsat\n(\n  (define-fun |y z| () String \"a)b\")\n)\nsat\n((define-fun";
        let models = parse_models(output, &BTreeSet::from([0, 3, 7, 8, 9]));
        assert_eq!(models.len(), 2);
        assert_eq!(models[&0]["x"], "(- 5)");
        assert_eq!(models[&7]["y z"], "\"a)b\"");
    }

    /// A stand-in solver: `$1` is what it does with the script on its input.
    #[cfg(unix)]
    fn stand_in(dir: &std::path::Path, body: &str) -> ProtoResult<Z3VerifierService> {
        let fake = dir.join("z3");
        nitpick_testkit::write_script(&fake, &format!("#!/bin/sh\n{body}\n"))
            .map_err(|e| error(e.to_string()))?;
        let mut service = Z3VerifierService::in_memory()?;
        service.z3_path = Some(fake);
        Ok(service)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_script_cut_off_by_the_clock_keeps_its_verdicts_and_is_asked_again() -> TestResult {
        let dir = tempfile::tempdir()?;
        let service = stand_in(
            dir.path(),
            "cat >/dev/null; echo run >> \"${0%/*}/runs\"; echo unsat; echo unsat; exec sleep 30",
        )?;
        let text = script("(check-sat)\n(check-sat)\n(check-sat)\n");
        let effort = Effort {
            timeout_ms: 300,
            ..QUICK
        };
        for runs in 1..=2 {
            let settled = service.settle(&text, &[1, 2, 3], effort).await?;
            let states: Vec<_> = settled.iter().map(|u| u.state).collect();
            assert_eq!(
                states,
                [
                    ProofState::Discharged,
                    ProofState::Discharged,
                    ProofState::Budget
                ]
            );
            assert!(settled[2].wall_ms >= Some(300));
            let ran = std::fs::read_to_string(dir.path().join("runs"))?;
            assert_eq!(ran.lines().count(), runs, "never answered from the cache");
        }
        Ok(())
    }

    /// Z3 giving up inside its budget is an answer: it would give up again.
    /// It used to be asked again on every run, for the whole budget.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_check_the_budget_cannot_settle_is_remembered() -> TestResult {
        let dir = tempfile::tempdir()?;
        let service = stand_in(
            dir.path(),
            "cat >/dev/null; echo run >> \"${0%/*}/runs\"; echo unsat; echo unknown",
        )?;
        let text = script("(check-sat)\n(check-sat)\n");
        for _ in 0..3 {
            let settled = service.settle(&text, &[1, 2], QUICK).await?;
            assert_eq!(settled[1].state, ProofState::Budget);
        }
        let runs = || std::fs::read_to_string(dir.path().join("runs"));
        assert_eq!(runs()?.lines().count(), 1);
        // With a bigger budget the answer may be another.
        let more = Effort {
            rlimit: 2_000,
            ..QUICK
        };
        service.settle(&text, &[1, 2], more).await?;
        assert_eq!(runs()?.lines().count(), 2);
        // So may a solver that has been replaced.
        let mut updated = service.clone();
        updated.z3_path = Some(dir.path().join("z3-new"));
        nitpick_testkit::write_script(
            &dir.path().join("z3-new"),
            "#!/bin/sh\ncat >/dev/null\necho unsat\necho unsat\n",
        )?;
        let settled = updated.settle(&text, &[1, 2], QUICK).await?;
        assert_eq!(settled[1].state, ProofState::Discharged);
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_second_form_settles_only_what_the_first_left_open_ended() -> TestResult {
        let dir = tempfile::tempdir()?;
        // The twin says "holds" for both of its rows.
        let service = stand_in(
            dir.path(),
            "if grep -q twin; then printf 'unsat\\nunsat\\n'; else printf 'unknown\\nunsat\\nunknown\\n'; fi",
        )?;
        let text = ProofScript {
            text: "(check-sat)\n(check-sat)\n(check-sat)\n".to_owned(),
            twin: Some(ProofTwin {
                text: "; twin\n(check-sat)\n(check-sat)\n".to_owned(),
                rows: vec![4, 9],
            }),
        };
        let settled = service.settle(&text, &[2, 4, 9], QUICK).await?;
        let states: Vec<_> = settled.iter().map(|u| u.state).collect();
        assert_eq!(
            states,
            [
                ProofState::Budget,
                ProofState::Discharged,
                ProofState::Discharged
            ]
        );
        Ok(())
    }

    /// Scripts that each take a while finish together, and never more at
    /// once than the pool allows.
    #[cfg(unix)]
    #[tokio::test]
    async fn scripts_run_side_by_side_within_the_pool() -> TestResult {
        let dir = tempfile::tempdir()?;
        let mut service = stand_in(
            dir.path(),
            "cat >/dev/null; d=\"${0%/*}/busy\"; mkdir -p \"$d\"; : > \"$d/$$\"; sleep 0.2; ls \"$d\" | wc -l >> \"${0%/*}/seen\"; sleep 0.1; rm \"$d/$$\"; echo unsat",
        )?;
        service.solvers = Arc::new(tokio::sync::Semaphore::new(3));
        let names: Vec<String> = (1..=6).map(|n| format!("{n:04}")).collect();
        let rows: Vec<_> = names.iter().map(|n| row(n, 1)).collect();
        let scripts = |salt: &str| -> ProofScripts {
            names
                .iter()
                .map(|n| (n.clone(), script(&format!("; {n}{salt}\n(check-sat)\n"))))
                .collect()
        };
        let report = service
            .verify_batches(rows.clone(), scripts(""), 1_000, 20_000)
            .await?;
        assert_eq!(report.elision_summary.discharged, 6);
        let seen = std::fs::read_to_string(dir.path().join("seen"))?;
        let most = seen.lines().filter_map(|l| l.trim().parse::<u32>().ok());
        assert_eq!(most.max(), Some(3), "{seen}");
        // One missing script fails the whole report rather than leaving rows out.
        let mut short = scripts("again");
        short.remove("0004");
        assert!(service
            .verify_batches(rows, short, 1_000, 20_000)
            .await
            .is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn recursion_depth_holds_when_every_call_it_rests_on_does() -> TestResult {
        let dir = tempfile::tempdir()?;
        // Answers with whatever the script's comment lines say.
        let service = stand_in(dir.path(), "sed -n 's/^; say //p'")?;
        let depth = |file: &str, measured: bool, rests_on: &[&str]| SmtRowRecord {
            encoded: false,
            kind: SmtObligationKind::StackDepth,
            derived: Some(DerivedProof {
                measured,
                rests_on: rests_on.iter().map(|&id| id.to_owned()).collect(),
            }),
            ..row(file, 9)
        };
        let mut unencoded = row("0003", 1);
        (unencoded.encoded, unencoded.unencoded) = (false, true);
        let rows = vec![
            depth("0001", true, &["0001_1", "0002_1"]),
            depth("0002", true, &["0001_1", "0002_2"]),
            depth("0003", true, &["0001_1", "0003_1"]),
            depth("0004", false, &["0001_1"]),
            row("0001", 1),
            row("0002", 1),
            row("0002", 2),
            unencoded,
        ];
        let scripts = BTreeMap::from([
            ("0001".to_owned(), script("; say unsat\n(check-sat)\n")),
            (
                "0002".to_owned(),
                script("; say unsat\n; say unknown\n(check-sat)\n(check-sat)\n"),
            ),
        ]);
        let report = service.verify_batches(rows, scripts, 1_000, 5_000).await?;
        let states: Vec<_> = report.obligations.iter().take(4).map(|r| r.state).collect();
        assert_eq!(
            states,
            [
                ProofState::Discharged,
                // One call is over budget, one could not be put to the solver,
                // and one group states no measure.
                ProofState::Open,
                ProofState::Open,
                ProofState::Open,
            ]
        );
        Ok(())
    }
}
