#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use nitpick_failsafe::ExitMap;
use nitpick_oracle::discover_npkc;
use nitpick_proto::domain::{DualLegDiffReport, OptLegOutcome};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::DiffOptRunnerPort;
use similar::TextDiff;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const MAX_CAPTURED_STREAM_BYTES: usize = 256 * 1024;

struct ProcessGroupGuard {
    pgid: Option<u32>,
}

impl ProcessGroupGuard {
    fn new(pgid: Option<u32>) -> Self {
        Self { pgid }
    }

    fn disarm(&mut self) {
        self.pgid = None;
    }

    fn kill_now(&mut self) {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid.take() {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-KILL", "--", &format!("-{pgid}")])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        self.kill_now();
    }
}

async fn read_capped(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> String {
    let Some(mut pipe) = pipe else {
        return String::new();
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < MAX_CAPTURED_STREAM_BYTES {
                    let take = n.min(MAX_CAPTURED_STREAM_BYTES - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        text.push_str("\n...[output truncated at 256 KiB]");
    }
    text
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

pub fn compare_leg_outcomes(
    leg_o0: OptLegOutcome,
    leg_o2: OptLegOutcome,
    ir_o0: &str,
    ir_o2: &str,
) -> DualLegDiffReport {
    let identical_behavior = leg_o0.exit_code == leg_o2.exit_code
        && leg_o0.stdout == leg_o2.stdout
        && leg_o0.stderr == leg_o2.stderr
        && leg_o0.trapped_failsafe_error == leg_o2.trapped_failsafe_error;
    let ir_diff_unified = TextDiff::from_lines(ir_o0, ir_o2)
        .unified_diff()
        .context_radius(2)
        .header("out-O0.ll", "out-O2.ll")
        .to_string();
    DualLegDiffReport {
        identical_behavior,
        leg_o0,
        leg_o2,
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

/// More `.npk` files than this under the entry's folder, and the comparison
/// does not try to rule out other exits.
const MAX_PROGRAM_FILES: usize = 2_000;

/// The exits of the program rooted at `entry`: its own file and the library
/// files under its folder. `None` when the entry cannot be read or the folder
/// holds too many files to read.
pub fn program_exit_map(entry: &Path) -> Option<ExitMap> {
    let mut map = ExitMap::read(&std::fs::read_to_string(entry).ok()?);
    let mut pending = vec![entry.parent()?.to_path_buf()];
    let mut read = 0usize;
    while let Some(dir) = pending.pop() {
        let Ok(items) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in items.flatten() {
            let path = item.path();
            let name = item.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            let Ok(kind) = item.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() && name.ends_with(".npk") && path != entry {
                read += 1;
                if read > MAX_PROGRAM_FILES {
                    return None;
                }
                if let Ok(text) = std::fs::read_to_string(&path) {
                    map.include(ExitMap::read(&text));
                }
            }
        }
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
    /// `work_dir` and returns its path, for running under a debugger.
    pub async fn build_unoptimised(
        &self,
        entry_path: &str,
        work_dir: &Path,
    ) -> ProtoResult<PathBuf> {
        let ll_path = self.emit_ll(entry_path, work_dir).await?;
        self.build_leg("-O0", &ll_path, work_dir)
            .await
            .map(|(bin_path, _)| bin_path)
    }

    async fn build_and_run_leg(
        &self,
        label: &str,
        ll_path: &Path,
        work_dir: &Path,
        args: &[String],
        timeout_ms: u64,
    ) -> ProtoResult<(OptLegOutcome, String)> {
        let (bin_path, ir_text) = self.build_leg(label, ll_path, work_dir).await?;
        let mut cmd = Command::new(&bin_path);
        cmd.current_dir(work_dir)
            .kill_on_drop(true)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| NitpickProtoError::OracleExecFailed {
                detail: format!("failed to run binary: {e}"),
            })?;
        let mut pg_guard = ProcessGroupGuard::new(child.id());
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let run = async {
            let (status, stdout, stderr) = tokio::join!(
                child.wait(),
                read_capped(stdout_pipe),
                read_capped(stderr_pipe)
            );
            status.map(|s| (s, stdout, stderr))
        };
        let (status, stdout, stderr) =
            match tokio::time::timeout(Duration::from_millis(timeout_ms), run).await {
                Ok(res) => {
                    pg_guard.disarm();
                    res.map_err(|e| NitpickProtoError::OracleExecFailed {
                        detail: format!("failed to run binary: {e}"),
                    })?
                }
                Err(_) => {
                    pg_guard.kill_now();
                    let _ = child.kill().await;
                    return Err(NitpickProtoError::OracleExecFailed {
                        detail: format!("binary timed out after {timeout_ms}ms"),
                    });
                }
            };

        Ok((
            OptLegOutcome {
                opt_label: label.to_owned(),
                exit_code: exit_code_of(&status),
                stdout,
                stderr,
                trapped_failsafe_error: None,
            },
            ir_text,
        ))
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

        let (mut o0, ir0) = self
            .build_and_run_leg("-O0", &ll_path, dir.path(), args, timeout_ms)
            .await?;
        let (mut o2, ir2) = self
            .build_and_run_leg("-O2", &ll_path, dir.path(), args, timeout_ms)
            .await?;
        name_failsafe_arms(Path::new(entry_rel_path), [&mut o0, &mut o2]);
        Ok(compare_leg_outcomes(o0, o2, &ir0, &ir2))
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
                let leg = |code: i32| OptLegOutcome {
                    opt_label: "-O0".to_owned(),
                    exit_code: code,
                    stdout: String::new(),
                    stderr: String::new(),
                    trapped_failsafe_error: None,
                };
                let r = compare_leg_outcomes(
                    leg(exit_code_of(&segv)),
                    leg(exit_code_of(&abrt)),
                    "",
                    "",
                );
                assert!(!r.identical_behavior);
            }
        }
    }

    #[test]
    fn detects_planted_divergence() {
        let r = compare_leg_outcomes(
            OptLegOutcome {
                opt_label: "-O0".to_owned(),
                exit_code: 0,
                stdout: "ok\n".to_owned(),
                stderr: String::new(),
                trapped_failsafe_error: None,
            },
            OptLegOutcome {
                opt_label: "-O2".to_owned(),
                exit_code: 65,
                stdout: String::new(),
                stderr: String::new(),
                trapped_failsafe_error: Some("IntOverflow".to_owned()),
            },
            "ret i32 0\n",
            "ret i32 65\n",
        );
        assert!(!r.identical_behavior);
        assert!(r.ir_diff_unified.contains("-ret i32 0"));
        assert!(r.ir_diff_unified.contains("+ret i32 65"));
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
        let leg = |exit_code| OptLegOutcome {
            opt_label: "-O0".to_owned(),
            exit_code,
            stdout: String::new(),
            stderr: String::new(),
            trapped_failsafe_error: None,
        };
        let (mut trapped, mut clean) = (leg(66), leg(0));
        name_failsafe_arms(&entry, [&mut trapped, &mut clean]);
        assert_eq!(
            trapped.trapped_failsafe_error.as_deref(),
            Some("lesson_01.EBadInput")
        );
        assert_eq!(clean.trapped_failsafe_error, None);

        // A library module under the folder that can also exit 66 makes it uncertain.
        std::fs::create_dir(dir.path().join("lib")).map_err(io)?;
        std::fs::write(
            dir.path().join("lib/util.npk"),
            "mod:util;\nfunc:stop = int32() { exit 66i32; };\n",
        )
        .map_err(io)?;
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
        assert!(report.identical_behavior);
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
