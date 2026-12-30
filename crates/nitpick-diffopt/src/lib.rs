#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use nitpick_failsafe::ExitMap;
use nitpick_oracle::{discover_npkc, program_files, ProcessTree};
use nitpick_proto::domain::{BehaviorDifference, DualLegDiffReport, OptLegOutcome};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::DiffOptRunnerPort;
use sha2::{Digest, Sha256};
use similar::TextDiff;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const MAX_CAPTURED_STREAM_BYTES: usize = 256 * 1024;

/// What a program wrote to one stream.
#[derive(Debug, Default)]
struct Captured {
    /// The start of it, up to [`MAX_CAPTURED_STREAM_BYTES`].
    text: String,
    bytes: u64,
    /// SHA-256 of all of it: `text` leaves out the end of a long output, and
    /// shows every byte that is not UTF-8 as the same mark.
    digest: [u8; 32],
}

async fn capture(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> Captured {
    let Some(mut pipe) = pipe else {
        return Captured::default();
    };
    let mut kept = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut bytes = 0u64;
    let mut hasher = Sha256::new();
    while let Ok(n @ 1..) = pipe.read(&mut chunk).await {
        let part = &chunk[..n];
        bytes += u64::try_from(n).unwrap_or(0);
        hasher.update(part);
        let room = MAX_CAPTURED_STREAM_BYTES - kept.len();
        kept.extend_from_slice(&part[..n.min(room)]);
    }
    let whole = u64::try_from(kept.len()).is_ok_and(|kept| kept == bytes);
    if !whole {
        // Not in the middle of a character.
        if let Err(e) = std::str::from_utf8(&kept) {
            if e.error_len().is_none() {
                kept.truncate(e.valid_up_to());
            }
        }
    }
    let mut text = String::from_utf8_lossy(&kept).into_owned();
    if !whole {
        text.push_str("\n...[only the first 256 KiB are shown]");
    }
    Captured {
        text,
        bytes,
        digest: hasher.finalize().into(),
    }
}

pub fn discover_runtime() -> Option<PathBuf> {
    std::env::var_os("NPKRT_O")
        .map(PathBuf::from)
        .or_else(|| {
            discover_npkc(None)?
                .canonicalize()
                .ok()
                .map(|p| p.with_file_name("npkrt.o"))
        })
        .filter(|p| p.is_file())
}

/// The `exit_code` one leg reports. A normal exit keeps its status; death by
/// signal `S` becomes `-S`, so an -O0 segfault and an -O2 abort do not both
/// collapse to the same value and compare as identical — that difference is
/// exactly what the dual-leg comparison exists to catch.
fn exit_code_of(status: &std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return -signal;
        }
    }
    -1
}

/// One finished run of a program.
#[derive(Debug)]
struct Run {
    exit_code: i32,
    stdout: Captured,
    stderr: Captured,
}

impl Run {
    fn into_leg(self, label: &str) -> OptLegOutcome {
        OptLegOutcome {
            opt_label: label.to_owned(),
            exit_code: self.exit_code,
            stdout: self.stdout.text,
            stdout_bytes: self.stdout.bytes,
            stderr: self.stderr.text,
            stderr_bytes: self.stderr.bytes,
            trapped_failsafe_error: None,
        }
    }
}

/// What the two runs of a program do not have in common.
fn differences(o0: &Run, o2: &Run) -> Vec<BehaviorDifference> {
    let streams = |a: &Captured, b: &Captured| a.digest != b.digest;
    [
        (o0.exit_code != o2.exit_code).then_some(BehaviorDifference::ExitCode),
        streams(&o0.stdout, &o2.stdout).then_some(BehaviorDifference::Stdout),
        streams(&o0.stderr, &o2.stderr).then_some(BehaviorDifference::Stderr),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Runs `program` in `folder` with nothing on its standard input.
async fn run_program(
    program: &Path,
    args: &[String],
    folder: &Path,
    timeout_ms: u64,
) -> ProtoResult<Run> {
    let failed = |e: std::io::Error| NitpickProtoError::OracleExecFailed {
        detail: format!("failed to run binary: {e}"),
    };
    let mut cmd = Command::new(program);
    cmd.current_dir(folder)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(failed)?;
    // Dropped before the child is, so that what the program started is still
    // below it.
    let mut tree = ProcessTree::new(child.id());
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let ended = tokio::time::timeout(Duration::from_millis(timeout_ms), async {
        let (stdout, stderr) = tokio::join!(capture(stdout), capture(stderr));
        let status = child.wait().await;
        (status, stdout, stderr)
    })
    .await;
    let Ok((status, stdout, stderr)) = ended else {
        tree.end(&mut child).await;
        return Err(NitpickProtoError::OracleExecFailed {
            detail: format!("binary timed out after {timeout_ms}ms"),
        });
    };
    tree.finished();
    Ok(Run {
        exit_code: exit_code_of(&status.map_err(failed)?),
        stdout,
        stderr,
    })
}

/// Runs one of the two builds, both of which lie in `dir`. Each runs from the
/// same path and in the same folder, because a program may print either, and
/// the second finds nothing that the first one wrote.
async fn run_leg(program: &Path, args: &[String], dir: &Path, timeout_ms: u64) -> ProtoResult<Run> {
    let failed = |e: std::io::Error| NitpickProtoError::StorageOrIo {
        detail: e.to_string(),
    };
    let place = dir.join("run");
    let folder = place.join("folder");
    std::fs::create_dir_all(&folder).map_err(failed)?;
    let at = place.join("program");
    std::fs::rename(program, &at).map_err(failed)?;
    let run = run_program(&at, args, &folder, timeout_ms).await?;
    // Out of the way, which works even where the program left something that
    // cannot be removed.
    std::fs::rename(&place, program).map_err(failed)?;
    Ok(run)
}

fn dual_leg_report(o0: Run, o2: Run, ir_o0: &str, ir_o2: &str) -> DualLegDiffReport {
    let differs_in = differences(&o0, &o2);
    let ir_diff_unified = TextDiff::from_lines(ir_o0, ir_o2)
        .unified_diff()
        .context_radius(2)
        .header("out-O0.ll", "out-O2.ll")
        .to_string();
    DualLegDiffReport {
        identical_behavior: differs_in.is_empty(),
        differs_in,
        leg_o0: o0.into_leg("-O0"),
        leg_o2: o2.into_leg("-O2"),
        ir_diff_unified,
    }
}

/// The oldest LLVM whose `llc` and `opt` read the IR `npkc` emits; the
/// compiler is built and tested against LLVM 20.
pub const MIN_LLVM_MAJOR: u32 = 20;

/// The major version in what an LLVM tool prints for `--version`, such as
/// `Ubuntu LLVM version 18.1.3` or `LLVM version 20.1.2`.
pub fn llvm_major(version_text: &str) -> Option<u32> {
    version_text.lines().find_map(|line| {
        let (_, after) = line.split_once("LLVM version ")?;
        after.split('.').next()?.trim().parse().ok()
    })
}

/// Why an LLVM tool that runs still cannot be used, if it is too old.
pub fn llvm_too_old(tool: &str, version_text: &str) -> Option<String> {
    let major = llvm_major(version_text)?;
    (major < MIN_LLVM_MAJOR).then(|| {
        format!("{tool} is LLVM {major}; the IR npkc emits needs LLVM {MIN_LLVM_MAJOR} or newer")
    })
}

/// The exits of the program rooted at `entry`: its own file and the files it
/// imports. `None` when the entry cannot be read.
pub fn program_exit_map(entry: &Path) -> Option<ExitMap> {
    let mut files = program_files(entry).into_iter();
    let mut map = ExitMap::read(&files.next()?.text);
    for file in files {
        map.include(ExitMap::read(&file.text));
    }
    Some(map)
}

/// Names the `failsafe` arm each leg's exit status belongs to, where the
/// program's source makes that certain.
pub fn name_failsafe_arms(entry: &Path, legs: [&mut OptLegOutcome; 2]) {
    let Some(map) = program_exit_map(entry) else {
        return;
    };
    for leg in legs {
        leg.trapped_failsafe_error = map.arm_for_status(leg.exit_code);
    }
}

/// How long one LLVM tool may run before the comparison gives up on it.
const TOOL_TIMEOUT: Duration = Duration::from_secs(120);

/// Runs one build tool and turns a failure into an error that says which tool
/// failed and what it printed, so the Diff pane can show the cause.
async fn run_tool(tool: &str, command: &mut Command) -> ProtoResult<()> {
    let failed = |detail: String| NitpickProtoError::OracleExecFailed { detail };
    let run = command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let output = tokio::time::timeout(TOOL_TIMEOUT, run)
        .await
        .map_err(|_| failed(format!("{tool} timed out after {}s", TOOL_TIMEOUT.as_secs())))?
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                failed(format!(
                    "{tool} not found on PATH (install LLVM 20; `nitpickd --doctor` lists what is missing)"
                ))
            } else {
                failed(format!("failed to run {tool}: {e}"))
            }
        })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let said: Vec<&str> = stderr
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(6)
        .collect();
    Err(failed(if said.is_empty() {
        format!("{tool} failed ({})", output.status)
    } else {
        format!("{tool} failed ({}): {}", output.status, said.join(" | "))
    }))
}

#[derive(Debug, Clone)]
pub struct DiffOptRunnerService {
    npkc_path: Option<PathBuf>,
    npkrt_obj: PathBuf,
    /// The user's `extra_picky_no_wildx` refusal, passed on to `npkc`.
    no_wildx: bool,
}

impl Default for DiffOptRunnerService {
    fn default() -> Self {
        Self {
            npkc_path: discover_npkc(None),
            npkrt_obj: discover_runtime().unwrap_or_default(),
            no_wildx: false,
        }
    }
}

impl DiffOptRunnerService {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds with `--extra-picky=no-wildx` when `on` is true. Compare and
    /// Trace run what they build, so they must refuse what Analyze refuses.
    #[must_use]
    pub fn with_no_wildx(mut self, on: bool) -> Self {
        self.no_wildx = on;
        self
    }

    /// Compiles `entry_path` to LLVM IR in `work_dir`.
    async fn emit_ll(&self, entry_path: &str, work_dir: &Path) -> ProtoResult<PathBuf> {
        let npkc = self
            .npkc_path
            .as_deref()
            .filter(|p| p.is_file())
            .ok_or_else(|| NitpickProtoError::OracleExecFailed {
                detail: "npkc binary not found".to_owned(),
            })?;
        if !self.npkrt_obj.is_file() {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: "npkrt.o missing (set NPKRT_O or place it beside npkc)".to_owned(),
            });
        }
        let ll_path = work_dir.join("out.ll");
        let mut cmd = Command::new(npkc);
        cmd.arg(entry_path).arg("-o").arg(&ll_path);
        if self.no_wildx {
            cmd.arg("--extra-picky=no-wildx");
        }
        // Through `run_tool` like every other tool here, so a hung compiler
        // times out instead of hanging the comparison forever.
        run_tool("npkc", &mut cmd).await?;
        Ok(ll_path)
    }

    /// Builds `entry_path` without optimisation into a static binary in
    /// `work_dir`, for running under a debugger. Returns its path and the IR
    /// it was made from.
    pub async fn build_unoptimised(
        &self,
        entry_path: &str,
        work_dir: &Path,
    ) -> ProtoResult<(PathBuf, String)> {
        let ll_path = self.emit_ll(entry_path, work_dir).await?;
        self.build_leg("-O0", &ll_path, work_dir).await
    }

    /// Optimises (for `-O2`), compiles and links one leg; returns the binary and its IR.
    async fn build_leg(
        &self,
        label: &str,
        ll_path: &Path,
        work_dir: &Path,
    ) -> ProtoResult<(PathBuf, String)> {
        let ir_out = if label == "-O2" {
            let opt_ll = work_dir.join("opt.ll");
            run_tool(
                "opt -O2",
                Command::new("opt")
                    .args(["-O2", "-S"])
                    .arg(ll_path)
                    .arg("-o")
                    .arg(&opt_ll),
            )
            .await?;
            opt_ll
        } else {
            ll_path.to_path_buf()
        };

        let ir_text = std::fs::read_to_string(&ir_out).unwrap_or_default();
        let obj_path = work_dir.join(format!("prog_{label}.o"));
        let bin_path = work_dir.join(format!("prog_{label}"));
        let llc_opt = if label == "-O2" { "-O2" } else { "-O0" };

        run_tool(
            &format!("llc {llc_opt}"),
            Command::new("llc")
                .args([llc_opt, "-filetype=obj", "-relocation-model=static"])
                .arg(&ir_out)
                .arg("-o")
                .arg(&obj_path),
        )
        .await?;
        run_tool(
            &format!("ld.lld ({label} leg)"),
            Command::new("ld.lld")
                .arg("-static")
                .arg(&obj_path)
                .arg(&self.npkrt_obj)
                .arg("-o")
                .arg(&bin_path),
        )
        .await?;

        Ok((bin_path, ir_text))
    }
}

#[async_trait]
impl DiffOptRunnerPort for DiffOptRunnerService {
    async fn run_dual_leg(
        &self,
        entry_rel_path: &str,
        args: &[String],
        timeout_ms: u64,
    ) -> ProtoResult<DualLegDiffReport> {
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let ll_path = self.emit_ll(entry_rel_path, dir.path()).await?;

        let (o0, ir0) = self.build_leg("-O0", &ll_path, dir.path()).await?;
        let (o2, ir2) = self.build_leg("-O2", &ll_path, dir.path()).await?;
        let o0 = run_leg(&o0, args, dir.path(), timeout_ms).await?;
        let o2 = run_leg(&o2, args, dir.path(), timeout_ms).await?;
        let mut report = dual_leg_report(o0, o2, &ir0, &ir2);
        name_failsafe_arms(
            Path::new(entry_rel_path),
            [&mut report.leg_o0, &mut report.leg_o2],
        );
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tool_failures_name_the_tool_and_its_message() {
        let said =
            |outcome: ProtoResult<()>| outcome.err().map(|e| e.to_string()).unwrap_or_default();
        let missing = said(
            run_tool(
                "no-such-llvm-tool",
                &mut Command::new("no-such-llvm-tool-xyz"),
            )
            .await,
        );
        assert!(
            missing.contains("no-such-llvm-tool not found on PATH"),
            "{missing}"
        );
        if cfg!(unix) {
            let mut sh = Command::new("sh");
            sh.args(["-c", "echo 'bad input: line 3' >&2; exit 4"]);
            let failed = said(run_tool("llc -O0", &mut sh).await);
            assert!(failed.contains("llc -O0 failed"), "{failed}");
            assert!(failed.contains("bad input: line 3"), "{failed}");
        }
    }

    /// Runs a shell script the way a leg is run.
    #[cfg(unix)]
    async fn script(text: &str, folder: &Path, timeout_ms: u64) -> ProtoResult<Run> {
        let args = ["-c".to_owned(), text.to_owned()];
        run_program(Path::new("/bin/sh"), &args, folder, timeout_ms).await
    }

    fn finished(exit_code: i32) -> Run {
        Run {
            exit_code,
            stdout: Captured::default(),
            stderr: Captured::default(),
        }
    }

    #[test]
    fn different_crash_signals_do_not_compare_identical() {
        if cfg!(unix) {
            let segv = std::process::Command::new("sh")
                .args(["-c", "kill -SEGV $$"])
                .status();
            let abrt = std::process::Command::new("sh")
                .args(["-c", "kill -ABRT $$"])
                .status();
            if let (Ok(segv), Ok(abrt)) = (segv, abrt) {
                assert_eq!(exit_code_of(&segv), -11);
                assert_eq!(exit_code_of(&abrt), -6);
                let o0 = finished(exit_code_of(&segv));
                let o2 = finished(exit_code_of(&abrt));
                assert_eq!(differences(&o0, &o2), [BehaviorDifference::ExitCode]);
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn detects_planted_divergence() -> ProtoResult<()> {
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let o0 = script("echo ok", dir.path(), 5_000).await?;
        let o2 = script("echo oops >&2; exit 65", dir.path(), 5_000).await?;
        let r = dual_leg_report(o0, o2, "ret i32 0\n", "ret i32 65\n");
        assert!(!r.identical_behavior);
        assert_eq!(
            r.differs_in,
            [
                BehaviorDifference::ExitCode,
                BehaviorDifference::Stdout,
                BehaviorDifference::Stderr
            ]
        );
        assert_eq!(
            (r.leg_o0.stdout.as_str(), r.leg_o0.stdout_bytes),
            ("ok\n", 3)
        );
        assert_eq!(
            (r.leg_o2.opt_label.as_str(), r.leg_o2.exit_code),
            ("-O2", 65)
        );
        assert!(r.ir_diff_unified.contains("-ret i32 0"));
        assert!(r.ir_diff_unified.contains("+ret i32 65"));
        Ok(())
    }

    /// The pane gets the first 256 KiB of a stream. Two builds that part ways
    /// after that were reported as behaving alike, and so were two that wrote
    /// different bytes that are not UTF-8.
    #[cfg(unix)]
    #[tokio::test]
    async fn output_is_compared_past_the_part_that_is_shown() -> ProtoResult<()> {
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let long = |end: &str| format!("head -c 300000 /dev/zero | tr '\\0' x; printf '{end}'");
        let o0 = script(&long("one"), dir.path(), 20_000).await?;
        let o2 = script(&long("two"), dir.path(), 20_000).await?;
        assert_eq!(o0.stdout.text, o2.stdout.text, "the parts that are shown");
        assert!(o0.stdout.text.ends_with("256 KiB are shown]"));
        let r = dual_leg_report(o0, o2, "", "");
        assert_eq!(r.differs_in, [BehaviorDifference::Stdout]);
        assert_eq!(r.leg_o0.stdout_bytes, 300_003);
        assert!(!r.identical_behavior);

        let o0 = script("printf '\\377'", dir.path(), 5_000).await?;
        let o2 = script("printf '\\376'", dir.path(), 5_000).await?;
        assert_eq!(differences(&o0, &o2), [BehaviorDifference::Stdout]);
        Ok(())
    }

    /// The two builds used to run in folders and under names of their own,
    /// and a program that prints either was said to behave differently.
    #[cfg(unix)]
    #[tokio::test]
    async fn both_builds_run_at_the_same_place_and_from_the_start() -> ProtoResult<()> {
        let io = |e: std::io::Error| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        };
        let dir = tempfile::tempdir().map_err(io)?;
        let says = "#!/bin/sh\npwd; echo \"$0 $*\"; ls; echo left > file; chmod 500 .\n";
        let mut runs = Vec::new();
        for name in ["prog_-O0", "prog_-O2x"] {
            let program = dir.path().join(name);
            nitpick_testkit::write_script(&program, says).map_err(io)?;
            runs.push(run_leg(&program, &["one".to_owned()], dir.path(), 5_000).await?);
        }
        assert_eq!(
            runs[0].stdout.text.lines().count(),
            2,
            "nothing in the folder"
        );
        assert_eq!(runs[0].stdout.text, runs[1].stdout.text);
        assert!(differences(&runs[0], &runs[1]).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn shown_output_does_not_end_inside_a_character() {
        let text = "x".to_owned() + &"é".repeat(MAX_CAPTURED_STREAM_BYTES / 2);
        let shown = capture(Some(text.as_bytes())).await;
        assert!(!shown.text.contains('\u{fffd}'));
        assert_eq!(shown.bytes, text.len() as u64);
        let whole = capture(Some("é\n".as_bytes())).await;
        assert_eq!((whole.text.as_str(), whole.bytes), ("é\n", 3));
    }

    /// The time limit ends what the program started as well, wherever that
    /// put itself.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_run_that_takes_too_long_leaves_nothing_behind() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let pid_file = dir.path().join("pid");
        let late = script(
            "setsid sh -c 'echo $$ > pid; sleep 60' & sleep 60",
            dir.path(),
            1_500,
        )
        .await;
        assert!(
            matches!(&late, Err(e) if e.to_string().contains("timed out")),
            "{late:?}"
        );
        let pid = std::fs::read_to_string(pid_file).map_err(|e| e.to_string())?;
        let stat = format!("/proc/{}/stat", pid.trim());
        for _ in 0..500 {
            match std::fs::read_to_string(&stat) {
                Ok(s) if !s.contains(") Z ") => {}
                _ => return Ok(()),
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Err(format!("process {pid} still runs"))
    }

    #[test]
    fn reads_llvm_versions() {
        assert_eq!(
            llvm_major("LLVM (http://llvm.org/):\n  LLVM version 20.1.2\n"),
            Some(20)
        );
        assert_eq!(llvm_major("Ubuntu LLVM version 18.1.3"), Some(18));
        assert_eq!(llvm_major("Z3 version 4.16.0"), None);
        assert!(llvm_too_old("llc", "Ubuntu LLVM version 18.1.3").is_some());
        assert!(llvm_too_old("llc", "LLVM version 21.1.0").is_none());
        assert!(llvm_too_old("llc", "something else").is_none());
    }

    #[test]
    fn names_the_failsafe_arm_of_each_leg() -> ProtoResult<()> {
        let io = |e: std::io::Error| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        };
        let dir = tempfile::tempdir().map_err(io)?;
        let lessons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/onboarding");
        let entry = dir.path().join("lesson_01.npk");
        std::fs::copy(lessons.join("lesson_01.npk"), &entry).map_err(io)?;
        // Another program's root in the same folder does not count against it.
        std::fs::copy(
            lessons.join("lesson_02.npk"),
            dir.path().join("lesson_02.npk"),
        )
        .map_err(io)?;
        let leg = |exit_code| finished(exit_code).into_leg("-O0");
        let (mut trapped, mut clean) = (leg(66), leg(0));
        name_failsafe_arms(&entry, [&mut trapped, &mut clean]);
        assert_eq!(
            trapped.trapped_failsafe_error.as_deref(),
            Some("lesson_01.EBadInput")
        );
        assert_eq!(clean.trapped_failsafe_error, None);

        // A library that can also exit 66 makes it uncertain, once the program
        // imports it. It may lie outside the entry's folder.
        let app = dir.path().join("app");
        std::fs::create_dir(&app).map_err(io)?;
        std::fs::create_dir(dir.path().join("lib")).map_err(io)?;
        std::fs::write(
            dir.path().join("lib/util.npk"),
            "mod:util;\npub func:stop = int32() { exit 66i32; };\n",
        )
        .map_err(io)?;
        let entry = app.join("lesson_01.npk");
        let lesson = std::fs::read_to_string(lessons.join("lesson_01.npk")).map_err(io)?;
        std::fs::write(&entry, &lesson).map_err(io)?;
        let mut alone = leg(66);
        name_failsafe_arms(&entry, [&mut alone, &mut leg(0)]);
        assert!(alone.trapped_failsafe_error.is_some());
        let importing = lesson.replace(
            "mod:lesson_01;\n",
            "mod:lesson_01;\nuse \"../lib/util.npk\".*;\n",
        );
        std::fs::write(&entry, importing).map_err(io)?;
        let mut again = leg(66);
        let mut other = leg(65);
        name_failsafe_arms(&entry, [&mut again, &mut other]);
        assert_eq!(again.trapped_failsafe_error, None);
        assert_eq!(other.trapped_failsafe_error.as_deref(), Some("IntOverflow"));
        Ok(())
    }

    /// A stand-in `npkc` that records its arguments and writes an empty `.ll`.
    #[cfg(unix)]
    fn argv_recording_npkc(dir: &Path) -> std::io::Result<(PathBuf, PathBuf)> {
        use std::os::unix::fs::PermissionsExt;
        let log = dir.join("argv.txt");
        let script = dir.join("npkc");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = -o ]; then : > \"$2\"; fi\n  shift\ndone\n",
                log.display()
            ),
        )?;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
        Ok((script, log))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn emit_ll_passes_the_no_wildx_refusal_to_npkc() -> ProtoResult<()> {
        let io = |e: std::io::Error| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        };
        let dir = tempfile::tempdir().map_err(io)?;
        let (npkc, log) = argv_recording_npkc(dir.path()).map_err(io)?;
        let runtime = dir.path().join("npkrt.o");
        std::fs::write(&runtime, b"").map_err(io)?;
        for on in [false, true] {
            let svc = DiffOptRunnerService {
                npkc_path: Some(npkc.clone()),
                npkrt_obj: runtime.clone(),
                no_wildx: false,
            }
            .with_no_wildx(on);
            svc.emit_ll("entry.npk", dir.path()).await?;
            let argv = std::fs::read_to_string(&log).map_err(io)?;
            assert_eq!(
                argv.lines().any(|a| a == "--extra-picky=no-wildx"),
                on,
                "no_wildx={on}, npkc argv: {argv:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn real_o0_vs_o2_matches_on_hello() -> ProtoResult<()> {
        let svc = DiffOptRunnerService::new();
        if svc.npkc_path.is_none() || !svc.npkrt_obj.is_file() {
            nitpick_testkit::skipped("npkc or npkrt.o");
            return Ok(());
        }
        let hello = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("npk")
            .join("01_hello.npk");
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let target = dir.path().join("hello.npk");
        std::fs::copy(hello, &target).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let report = svc
            .run_dual_leg(&target.display().to_string(), &[], 5_000)
            .await?;
        assert!(report.identical_behavior && report.differs_in.is_empty());
        assert_eq!(report.leg_o0.exit_code, 0);
        assert_eq!(report.leg_o2.stdout, "hello from Nitpick\n");
        assert_eq!(report.leg_o0.trapped_failsafe_error, None);

        // A program that fails into its own handler: both legs end in the arm for EBadInput.
        let lesson =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/onboarding/lesson_01.npk");
        let source = std::fs::read_to_string(lesson)
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?
            .replace("double_positive(21i32)", "double_positive(0i32)");
        let failing = dir.path().join("lesson_01.npk");
        std::fs::write(&failing, source).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let report = svc
            .run_dual_leg(&failing.display().to_string(), &[], 5_000)
            .await?;
        assert_eq!(report.leg_o0.exit_code, 66, "{}", report.leg_o0.stderr);
        assert_eq!(
            report.leg_o2.trapped_failsafe_error.as_deref(),
            Some("lesson_01.EBadInput")
        );
        Ok(())
    }
}
