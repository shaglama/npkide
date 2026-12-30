//! Settles every proof row of one compile.
//!
//! The compiler writes one script per function: a shared preamble, then a
//! push/check/pop block for each obligation. The scripts do not depend on
//! each other, so several run side by side.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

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

/// How hard to try: the setting's budget for each check, in Z3's own steps
/// and in time.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Effort {
    pub(crate) tier: u8,
    pub(crate) rlimit: u64,
    pub(crate) timeout_ms: u64,
}

/// How many checks of one script may run out of time before the rest are left
/// too. A solver that gets nowhere with a function would otherwise be started
/// again for each of its checks.
const MAX_OVERDUE: usize = 10;

/// How much work one solver takes on when several look for the models of a
/// script's open checks, in milliseconds.
const SHARE_MS: u64 = 1_000;

/// The answer to one check, and how long it took if it was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Verdict {
    state: ProofState,
    ms: Option<u64>,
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
        // The function with the most checks takes longest, so it goes first.
        let mut by_file: Vec<_> = by_file.into_iter().collect();
        by_file.sort_by_key(|(_, indices)| Reverse(indices.len()));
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
        // The compiler supplies the row mapping separately from both scripts.
        // It determines which checks a successful second pass can discharge.
        let mapping;
        if let Some(twin) = &script.twin {
            mapping = format!("{numbers:?}:{:?}", twin.rows);
            parts.extend([twin.text.as_str(), &mapping]);
        }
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
        let (mut verdicts, mut complete) = self.verdicts(&script.text, count, effort).await?;

        // A check that the budget did not settle may have a second form, over
        // the reals, that is easier. It can only show that a check holds.
        if let Some(twin) = &script.twin {
            let unsettled = |row: &u32| {
                let at = numbers.iter().position(|n| n == row)?;
                (verdicts[at].state == ProofState::Budget).then_some(at)
            };
            let places: Vec<_> = twin.rows.iter().map(unsettled).collect();
            if places.iter().any(Option::is_some) {
                let (second, finished) = self.verdicts(&twin.text, twin.rows.len(), effort).await?;
                complete &= finished;
                for (place, second) in places.into_iter().zip(second) {
                    if let (Some(at), ProofState::Discharged) = (place, second.state) {
                        verdicts[at].state = second.state;
                        verdicts[at].ms = verdicts[at].ms.max(second.ms);
                    }
                }
            }
        }

        let (mut models, finished) = self.models(&script.text, &verdicts, effort).await;
        complete &= finished;
        // The same script with the same budget gives the same answer again,
        // "unknown" included. Only the time makes a run unrepeatable.
        if complete {
            let text: String = verdicts.iter().map(|v| verdict_line(v.state)).collect();
            let models = serde_json::to_string(&models).unwrap_or_default();
            self.remember(&key, &text, &models);
        }
        let update = |(i, verdict): (usize, Verdict)| RowUpdate {
            state: verdict.state,
            // 0 stands for an answer from the cache.
            wall_ms: verdict.ms.map(|ms| ms.max(1)),
            counterexample: models.remove(&i),
        };
        Ok(verdicts.into_iter().enumerate().map(update).collect())
    }

    /// One verdict per check, and whether each is Z3's own. A check that takes
    /// longer than it may is `Budget`, and the ones behind it are asked again
    /// in a new run, so that each has the time to itself.
    async fn verdicts(
        &self,
        script: &str,
        count: usize,
        effort: Effort,
    ) -> ProtoResult<(Vec<Verdict>, bool)> {
        let mut verdicts: Vec<Verdict> = Vec::with_capacity(count);
        let mut late = 0;
        while verdicts.len() < count && late < MAX_OVERDUE {
            let done = verdicts.len();
            let rest = match done {
                0 => Cow::Borrowed(script),
                _ => Cow::Owned(only(script, |check| check >= done, "")),
            };
            let run = self.solve(&rest, effort).await?;
            if run.failed() {
                return Err(error(format!("Z3 failed: {}{}", run.stderr, run.stdout)));
            }
            let states = match run.status {
                Some(_) => parse_batch(&run.stdout, count - done)?,
                None => parse_partial_batch(&run.stdout, count - done),
            };
            let took = run.took.iter().copied().chain(std::iter::repeat(0));
            let answered = states.into_iter().zip(took);
            verdicts.extend(answered.map(|(state, ms)| Verdict {
                state,
                ms: Some(ms),
            }));
            if run.status.is_none() {
                late += 1;
                if verdicts.len() < count {
                    verdicts.push(Verdict {
                        state: ProofState::Budget,
                        ms: Some(run.waited),
                    });
                }
            }
        }
        let left = Verdict {
            state: ProofState::Budget,
            ms: None,
        };
        verdicts.resize(count, left);
        Ok((verdicts, late == 0))
    }

    /// A model for each open check, as far as there is one, and whether Z3
    /// got through all of them. The compiler's script asks for none, and
    /// printing them there would change how the later checks turn out. So
    /// each open check is solved once more, which can take as long as the
    /// first time: solvers that nobody else waits for take a share of it.
    async fn models(
        &self,
        script: &str,
        verdicts: &[Verdict],
        effort: Effort,
    ) -> (BTreeMap<usize, Model>, bool) {
        let mut shares = shares(verdicts);
        let (mut models, mut complete) = (BTreeMap::new(), true);
        let mut asking = JoinSet::new();
        // The caller's own turn in the pool is free to begin with.
        let mut own_turn = true;
        loop {
            while !shares.is_empty() {
                let borrowed = if own_turn {
                    None
                } else if let Ok(turn) = Arc::clone(&self.solvers).try_acquire_owned() {
                    Some(turn)
                } else {
                    break;
                };
                own_turn = false;
                let share = shares.pop_front().unwrap_or_default();
                let ask = only(script, |check| share.contains(&check), "(get-model)\n");
                let service = self.clone();
                asking.spawn(async move {
                    let run = service.solve(&ask, effort).await;
                    (share, run, borrowed)
                });
            }
            let Some(ended) = asking.join_next().await else {
                return (models, complete);
            };
            let Ok((share, run, borrowed)) = ended else {
                (own_turn, complete) = (true, false);
                continue;
            };
            own_turn |= borrowed.is_none();
            // The verdicts stand without a counterexample, so a solver that
            // fails here only leaves the examples out.
            match run {
                Ok(run) => {
                    models.extend(parse_models(&run.stdout, &share));
                    // It ends with 1 when it had no model for one of them. With
                    // anything else it did not get to the end of the script.
                    let code = run.status.and_then(|status| status.code());
                    complete &= matches!(code, Some(0 | 1));
                }
                Err(_) => complete = false,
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

/// The open checks in shares of about the same work, going by how long each
/// took to settle.
fn shares(verdicts: &[Verdict]) -> VecDeque<BTreeSet<usize>> {
    let mut shares = VecDeque::new();
    let mut room = 0;
    for (check, verdict) in verdicts.iter().enumerate() {
        if verdict.state != ProofState::Open {
            continue;
        }
        let ms = verdict.ms.unwrap_or(0);
        if shares.is_empty() || ms > room {
            shares.push_back(BTreeSet::new());
            room = SHARE_MS;
        }
        room = room.saturating_sub(ms);
        if let Some(share) = shares.back_mut() {
            share.insert(check);
        }
    }
    shares
}

/// The verdicts a run printed before a check ran out of time, one per line in
/// check order. Output that is not one verdict per line cannot be matched to
/// the checks, and then there are none.
fn parse_partial_batch(output: &str, count: usize) -> Vec<ProofState> {
    // A last line without its newline may still have been in progress.
    let whole = output.rfind('\n').map_or("", |end| &output[..=end]);
    let read: Option<Vec<_>> = whole.lines().map(verdict).collect();
    read.filter(|s| s.len() <= count).unwrap_or_default()
}

/// The script without the blocks of the checks that are not `wanted`, and
/// with `question` after each check that is.
fn only(script: &str, wanted: impl Fn(usize) -> bool, question: &str) -> String {
    let mut out = String::with_capacity(script.len() / 2);
    let mut depth = 0usize;
    let mut block = 0;
    let mut keep = false;
    let mut check = 0;
    for line in script.split_inclusive('\n') {
        let command = line.trim();
        if command.starts_with("(push") {
            if depth == 0 {
                (block, keep) = (out.len(), false);
            }
            depth += 1;
        }
        if command == "(check-sat)" {
            if wanted(check) {
                out.push_str("(check-sat)\n");
                out.push_str(question);
                keep = true;
            }
            check += 1;
            continue;
        }
        out.push_str(line);
        if command.starts_with("(pop") {
            depth = depth.saturating_sub(1);
            if depth == 0 && !keep {
                out.truncate(block);
            }
        }
    }
    out
}

/// Reads the answers for the open checks: for each a verdict and then its
/// model, or an error where there is none.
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
            only(script, |check| [2, 4].contains(&check), "(get-model)\n"),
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

    /// Answers every check at once with what `; say` told it last, but for one
    /// behind `; think N` it waits N seconds first, and one behind `; compute`
    /// keeps it busy for good. It notes in `runs` how many run at each start.
    #[cfg(unix)]
    const READS_THE_SCRIPT: &str = "d=\"${0%/*}\"; mkdir -p \"$d/busy\"; : > \"$d/busy/$$\"
ls \"$d/busy\" | wc -l >> \"$d/runs\"; v=unsat
while read -r a b c; do case \"$b\" in
say) v=$c;; think) sleep \"$c\";; compute) while :; do :; done;; *) case \"$a\" in
'(check-sat)') echo \"$v\";; '(get-model)') echo '((define-fun x () Int 7))';; esac;; esac; done
rm \"$d/busy/$$\"";

    #[cfg(unix)]
    fn runs(dir: &std::path::Path) -> std::io::Result<usize> {
        std::fs::read_to_string(dir.join("runs")).map(|ran| ran.lines().count())
    }

    /// The checks of a function used to share one time limit, so that a few
    /// long ones took it from all behind them.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_check_that_takes_too_long_costs_no_other_its_verdict() -> TestResult {
        use ProofState::{Budget, Discharged};
        let dir = tempfile::tempdir()?;
        let service = stand_in(dir.path(), READS_THE_SCRIPT)?;
        let quick = "(push)\n(check-sat)\n(pop)\n";
        let slow = "(push)\n; compute\n(check-sat)\n(pop)\n";
        let text = script(&[quick, quick, slow, quick, slow, quick].concat());
        let effort = Effort {
            timeout_ms: 100,
            ..QUICK
        };
        for asked in 1..=2 {
            let settled = service.settle(&text, &[1, 2, 3, 4, 5, 6], effort).await?;
            let states: Vec<_> = settled.iter().map(|u| u.state).collect();
            let expected = [
                Discharged, Discharged, Budget, Discharged, Budget, Discharged,
            ];
            assert_eq!(states, expected);
            assert!(settled[2].wall_ms >= Some(100), "{settled:?}");
            assert_eq!(runs(dir.path())?, 3 * asked, "nothing from the cache");
        }
        Ok(())
    }

    /// Looking for the counterexamples takes as long as finding that there
    /// are some, which one solver used to do alone.
    #[cfg(unix)]
    #[tokio::test]
    async fn free_solvers_help_to_find_the_counterexamples() -> TestResult {
        let dir = tempfile::tempdir()?;
        let mut service = stand_in(dir.path(), READS_THE_SCRIPT)?;
        let long = "(push)\n; say sat\n; think 0.51\n(check-sat)\n(pop)\n";
        let holds = "(push)\n; say unsat\n(check-sat)\n(pop)\n";
        let quick = "(push)\n; say sat\n(check-sat)\n(pop)\n";
        let text = script(&[long, holds, long, quick, long].concat());
        // One free beside the turn that the script itself has.
        service.solvers = Arc::new(tokio::sync::Semaphore::new(1));
        let settled = service.settle(&text, &[1, 2, 3, 4, 5], QUICK).await?;
        for (at, update) in settled.iter().enumerate() {
            let model = update.counterexample.as_ref();
            let x = model.and_then(|m| m.get("x")).map(String::as_str);
            assert_eq!(x, (at != 1).then_some("7"), "{at}");
        }
        // The verdicts, and three shares of which two were asked together.
        let runs = std::fs::read_to_string(dir.path().join("runs"))?;
        let mut beside: Vec<_> = runs.split_whitespace().collect();
        assert_eq!(beside.len(), 4, "{runs}");
        beside.sort_unstable();
        assert_eq!(beside.last(), Some(&"2"), "{runs}");
        assert_eq!(service.solvers.available_permits(), 1);
        Ok(())
    }

    /// A solver that runs out of memory, or is ended from outside, has not
    /// said that there is no counterexample. Its silence used to be kept.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_solver_that_dies_on_the_way_leaves_nothing_to_remember() -> TestResult {
        for death in ["kill -9 $$", "exit 101"] {
            let dir = tempfile::tempdir()?;
            let service = stand_in(
                dir.path(),
                &format!(
                    "s=$(cat); d=\"${{0%/*}}\"; case \"$s\" in *get-model*)
[ -e \"$d/died\" ] || {{ : > \"$d/died\"; {death}; }}
echo sat; echo '((define-fun x () Int 7))'; exit 1;; esac; echo sat"
                ),
            )?;
            let text = script("(push)\n(check-sat)\n(pop)\n");
            let mut found = Vec::new();
            for _ in 0..3 {
                let settled = service.settle(&text, &[1], QUICK).await?;
                assert_eq!(settled[0].state, ProofState::Open);
                found.push((settled[0].counterexample.is_some(), settled[0].wall_ms));
            }
            // Asked again, and then kept: only the third comes from the cache.
            assert_eq!([found[0].0, found[1].0, found[2].0], [false, true, true]);
            assert!(found[1].1 > Some(0) && found[2].1 == Some(0), "{found:?}");
        }
        Ok(())
    }

    #[test]
    fn open_checks_are_shared_out_by_how_long_they_took() {
        let verdict = |state, ms| Verdict { state, ms };
        let verdicts = [
            verdict(ProofState::Open, Some(0)),
            verdict(ProofState::Discharged, Some(9_000)),
            verdict(ProofState::Open, Some(600)),
            verdict(ProofState::Open, Some(400)),
            verdict(ProofState::Open, Some(1)),
            verdict(ProofState::Open, Some(2_500)),
            verdict(ProofState::Budget, None),
            verdict(ProofState::Open, Some(3)),
        ];
        let parts: Vec<Vec<usize>> = shares(&verdicts)
            .into_iter()
            .map(|share| share.into_iter().collect())
            .collect();
        assert_eq!(parts, [vec![0, 2, 3], vec![4], vec![5], vec![7]]);
        assert!(shares(&verdicts[1..2]).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_solver_that_gets_nowhere_is_not_started_for_every_check() -> TestResult {
        let dir = tempfile::tempdir()?;
        let service = stand_in(dir.path(), READS_THE_SCRIPT)?;
        let text = script(&"(push)\n; compute\n(check-sat)\n(pop)\n".repeat(40));
        let effort = Effort {
            timeout_ms: 30,
            ..QUICK
        };
        let numbers: Vec<u32> = (1..=40).collect();
        let settled = service.settle(&text, &numbers, effort).await?;
        assert_eq!(settled.len(), 40);
        assert!(settled.iter().all(|u| u.state == ProofState::Budget));
        assert_eq!(settled[39].wall_ms, None, "it was never asked");
        assert_eq!(runs(dir.path())?, MAX_OVERDUE);
        Ok(())
    }

    /// On a busy machine a solver waits for its turn for much of the time
    /// that passes.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn waiting_is_not_held_against_a_check_for_a_while() -> TestResult {
        let dir = tempfile::tempdir()?;
        let service = stand_in(dir.path(), READS_THE_SCRIPT)?;
        let effort = Effort {
            timeout_ms: 400,
            ..QUICK
        };
        let waits = script("; think 0.8\n(check-sat)\n");
        let settled = service.settle(&waits, &[1], effort).await?;
        assert_eq!(settled[0].state, ProofState::Discharged);
        assert!(settled[0].wall_ms >= Some(800), "{settled:?}");
        let hangs = script("; think 5\n(check-sat)\n");
        let settled = service.settle(&hangs, &[1], effort).await?;
        assert_eq!(settled[0].state, ProofState::Budget);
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
        // Same solver inputs, but the second form now covers checks 1 and 2.
        let settled = service.settle(&text, &[4, 9, 12], QUICK).await?;
        assert_eq!(settled[0].state, ProofState::Discharged);
        assert_eq!(settled[2].state, ProofState::Budget);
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
