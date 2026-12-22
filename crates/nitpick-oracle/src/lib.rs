#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use nitpick_proto::domain::{
    CompilerDiagnostic, LineColRange, NpkcAnalysisBundle, ShadowWorkspaceSnapshot,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::CompilerOraclePort;

mod sidecars;
pub use sidecars::{parse_obligations_dir, parse_reach_file};

/// How long one compiler run may take: `NITPICK_NPKC_TIMEOUT_SECS`, else two minutes.
fn compiler_deadline() -> Duration {
    let secs = env::var("NITPICK_NPKC_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&s| s > 0)
        .unwrap_or(120);
    Duration::from_secs(secs)
}

/// Kills the child's whole process group. The child leads its own group
/// (see below), so its pid is the group id. Goes through `/bin/kill` because
/// the workspace forbids `unsafe`, which a direct `killpg` would need.
#[cfg(unix)]
fn kill_process_group(child: &mut std::process::Child) {
    let pgid = child.id();
    let _ = Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{pgid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Runs a command to completion or kills it at the deadline. `None` means it
/// was killed. This replaces stdin with null and drains both output streams
/// on threads. On Unix the child gets its own process group so the deadline
/// also stops subprocesses that the command starts.
pub fn run_with_deadline(
    command: &mut Command,
    deadline: Duration,
) -> std::io::Result<Option<Output>> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group, so the deadline can kill grandchildren too:
        // with only the direct child dead, a grandchild inheriting the
        // output pipe kept the drain threads blocked past the deadline.
        command.process_group(0);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                pipe.read_to_end(&mut bytes)?;
            }
            std::io::Result::Ok(bytes)
        })
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let started = Instant::now();
    let status = loop {
        // A wrapper can exit while a subprocess still holds its pipes. Keep
        // the leader's pid reserved and apply the same deadline to the whole
        // group until the streams have closed as well.
        if stdout.is_finished() && stderr.is_finished() {
            if let Some(status) = child.try_wait()? {
                break status;
            }
        }
        let remaining = deadline.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            #[cfg(unix)]
            kill_process_group(&mut child);
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(10).min(remaining));
    };
    let failed = |_| std::io::Error::other("tool output reader panicked");
    Ok(Some(Output {
        status,
        stdout: stdout.join().map_err(failed)??,
        stderr: stderr.join().map_err(failed)??,
    }))
}

/// The workspace-relative path of a file the compiler named. `npkc` names
/// files relative to the entry file's folder (`main.npk`, `lib/util.npk`), so a
/// diagnostic for `src/main.npk` has to be put back under `src/` before the
/// editor can match it to an open file.
fn workspace_rel_path(shadow_root: &Path, entry_rel_path: &str, reported: &str) -> String {
    let reported_path = Path::new(reported);
    let from_root = match reported_path.strip_prefix(shadow_root) {
        Ok(rel) => rel.to_path_buf(),
        Err(_) if reported_path.is_absolute() => return reported.to_owned(),
        Err(_) => Path::new(entry_rel_path)
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join(reported_path),
    };
    let mut parts: Vec<String> = Vec::new();
    for comp in from_root.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                // An import that climbs out of the workspace keeps the compiler's name.
                if parts.pop().is_none() {
                    return reported.to_owned();
                }
            }
            other => parts.push(other.as_os_str().to_string_lossy().into_owned()),
        }
    }
    parts.join("/")
}

/// npkc reports one-based byte columns. Monaco, the language server and the
/// syntax pass all use UTF-16. Use the exact compiled text, including drafts,
/// and read each affected file at most once.
fn map_diagnostics(
    shadow_root: &Path,
    entry_rel_path: &str,
    diagnostics: &mut [CompilerDiagnostic],
) {
    let mut by_file: BTreeMap<&str, Vec<&mut LineColRange>> = BTreeMap::new();
    for diag in diagnostics {
        if diag.rel_path.is_empty() {
            // No place in any file: shown at the top of the entry file.
            entry_rel_path.clone_into(&mut diag.rel_path);
            continue;
        }
        diag.rel_path = workspace_rel_path(shadow_root, entry_rel_path, &diag.rel_path);
        if validate_safe_rel_path(&diag.rel_path).is_ok() {
            by_file
                .entry(&diag.rel_path)
                .or_default()
                .push(&mut diag.range);
        }
    }
    for (path, ranges) in by_file {
        let Ok(source) = fs::read_to_string(shadow_root.join(path)) else {
            continue;
        };
        if source.is_ascii() {
            continue;
        }
        let lines: Vec<_> = source.lines().collect();
        for range in ranges {
            let Some(line) = lines.get(range.start_line.saturating_sub(1) as usize) else {
                continue;
            };
            let byte = range.start_col.saturating_sub(1) as usize;
            let Some(prefix) = line.get(..byte) else {
                continue;
            };
            let width = line[byte..].chars().next().map_or(1, char::len_utf16);
            range.start_col = prefix.encode_utf16().count() as u32 + 1;
            range.end_col = range.start_col.saturating_add(width as u32);
        }
    }
}

pub fn validate_safe_rel_path(rel_path: &str) -> ProtoResult<()> {
    let p = Path::new(rel_path);
    if rel_path.is_empty() || p.is_absolute() {
        return Err(NitpickProtoError::UnsafePath {
            path: rel_path.to_owned(),
        });
    }
    for comp in p.components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(NitpickProtoError::UnsafePath {
                    path: rel_path.to_owned(),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn discover_npkc(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = configured {
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    if let Some(env_p) = env::var_os("NPKC") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("npkc");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// The line to show when the compiler refused a program and called nothing
/// an error.
///
/// npkc can stop with a failing status after printing only warnings and
/// notes. Shown as they are, those read as a program that built with a
/// remark or two, and nothing says that there is no build. This adds the
/// missing statement at the top of the entry file.
fn unexplained_stop(
    status: &std::process::ExitStatus,
    diagnostics: &[CompilerDiagnostic],
    entry_rel_path: &str,
) -> Option<CompilerDiagnostic> {
    if status.success() || diagnostics.iter().any(|d| d.severity == "error") {
        return None;
    }
    let how = status.code().map_or_else(
        || "was stopped by a signal".to_owned(),
        |code| format!("stopped with exit status {code}"),
    );
    Some(CompilerDiagnostic {
        code: NO_ERROR_LINE_CODE.to_owned(),
        severity: "error".to_owned(),
        message: format!(
            "npkc {how} and reported no error, so nothing was built; the warnings and notes it gave are all it said"
        ),
        rel_path: entry_rel_path.to_owned(),
        range: LineColRange {
            start_line: 1,
            start_col: 1,
            end_line: 1,
            end_col: 1,
        },
    })
}

/// The code on the line this crate adds when npkc fails without an error.
pub const NO_ERROR_LINE_CODE: &str = "NPKC-NO-ERROR-LINE";

/// Parses the one line format `npkc` writes for every diagnostic
/// (`diag_line` in the compiler's `diagnostics.npk`):
///
/// ```text
/// NITPICK-TYPE-001 main.npk:3:9: message          an error
/// warning NITPICK-RESOLVE-014 main.npk:7:5: ...   a warning
/// note NITPICK-RESOLVE-009 lib/a.npk:2:1: ...     a note ("declared here")
/// NITPICK-DRIVER-002 <no span>: message           no place in any file
/// ```
///
/// A diagnostic without a place gets an empty `rel_path` and line 1; the
/// caller puts it at the top of the entry file so that it is still shown.
pub fn parse_stderr_diagnostics(stderr: &str) -> Vec<CompilerDiagnostic> {
    let mut diags = Vec::new();
    for line in stderr.lines() {
        let trimmed = line.trim();
        let (severity, body) = if let Some(rest) = trimmed.strip_prefix("warning ") {
            ("warning", rest)
        } else if let Some(rest) = trimmed.strip_prefix("note ") {
            ("info", rest)
        } else {
            ("error", trimmed)
        };
        if !body.starts_with("NITPICK-") {
            continue;
        }
        let Some((code, rest)) = body.split_once(' ') else {
            continue;
        };
        let Some((loc, message)) = rest.split_once(": ") else {
            continue;
        };
        let parts: Vec<&str> = loc.rsplitn(3, ':').collect();
        let placed = match parts.as_slice() {
            [col, line_no, path] if *path != "<unknown file>" => {
                match (line_no.parse::<u32>(), col.parse::<u32>()) {
                    (Ok(line_no), Ok(col)) => Some(((*path).to_owned(), line_no, col)),
                    _ => None,
                }
            }
            _ => None,
        };
        let (rel_path, line_no, col) = match placed {
            Some(place) => place,
            // `<no span>`, `<unknown file>:l:c`, or a place this parser does
            // not understand: keep the message rather than lose it.
            None if loc.starts_with('<') => (String::new(), 1, 1),
            None => continue,
        };
        diags.push(CompilerDiagnostic {
            code: code.to_owned(),
            severity: severity.to_owned(),
            message: message.to_owned(),
            rel_path,
            range: LineColRange {
                start_line: line_no.max(1),
                start_col: col.max(1),
                end_line: line_no.max(1),
                end_col: col.max(1).saturating_add(1),
            },
        });
    }
    diags
}

const MAX_COPY_DEPTH: usize = 24;
const MAX_COPY_FILES: usize = 4_000;

fn copy_npk_tree(
    src: &Path,
    dst: &Path,
    shadow: &Path,
    overlays: &BTreeMap<String, String>,
    depth: usize,
    copied: &mut usize,
) -> ProtoResult<()> {
    if depth > MAX_COPY_DEPTH || *copied >= MAX_COPY_FILES || !src.is_dir() || src == shadow {
        return Ok(());
    }
    fs::create_dir_all(dst).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to create shadow dir {}: {e}", dst.display()),
    })?;
    let entries = fs::read_dir(src).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to read {}: {e}", src.display()),
    })?;
    for entry in entries {
        if *copied >= MAX_COPY_FILES {
            break;
        }
        let entry = entry.map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let path = entry.path();
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(
            name,
            ".git" | "target" | "build" | "node_modules" | ".nitpick"
        ) {
            continue;
        }
        let target = dst.join(name);
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            copy_npk_tree(&path, &target, shadow, overlays, depth + 1, copied)?;
        } else if kind.is_file() && path.extension().and_then(|s| s.to_str()) == Some("npk") {
            if target
                .strip_prefix(shadow)
                .ok()
                .and_then(Path::to_str)
                .is_some_and(|rel| overlays.contains_key(rel))
            {
                continue;
            }
            fs::copy(&path, &target).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("failed to stage {}: {e}", path.display()),
            })?;
            *copied += 1;
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct NpkcOracle {
    npkc_path: Option<PathBuf>,
    entry_rel_path: String,
    include_obligations: bool,
}

impl NpkcOracle {
    pub fn new(entry_rel_path: impl Into<String>) -> Self {
        Self {
            npkc_path: discover_npkc(None),
            entry_rel_path: entry_rel_path.into(),
            include_obligations: false,
        }
    }

    pub fn with_npkc_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.npkc_path = Some(path.into());
        self
    }

    pub fn with_obligations(mut self, enabled: bool) -> Self {
        self.include_obligations = enabled;
        self
    }

    /// Runs `npkc` inside a private temporary shadow directory (never mutating user files).
    pub fn run_sync(
        &self,
        snapshot: &ShadowWorkspaceSnapshot,
        with_obligations: bool,
    ) -> ProtoResult<NpkcAnalysisBundle> {
        self.run_with_scripts(snapshot, with_obligations)
            .map(|(bundle, _)| bundle)
    }

    // Keep compiler input and output in the shadow directory. Only return SMT text
    // when requested, since the temporary directory goes away before Z3 starts.
    pub fn run_with_scripts(
        &self,
        snapshot: &ShadowWorkspaceSnapshot,
        with_obligations: bool,
    ) -> ProtoResult<(NpkcAnalysisBundle, BTreeMap<String, String>)> {
        let npkc = self
            .npkc_path
            .as_deref()
            .filter(|p| p.is_file())
            .ok_or_else(|| NitpickProtoError::OracleExecFailed {
                detail: "npkc binary not found (set NPKC or build nitpick)".to_owned(),
            })?;

        validate_safe_rel_path(&self.entry_rel_path)?;
        for rel in snapshot.unsaved_buffers.keys() {
            validate_safe_rel_path(rel)?;
        }

        let tmp = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to create shadow dir: {e}"),
        })?;
        let ws_root = Path::new(&snapshot.workspace_root);
        let mut copied = 0usize;
        copy_npk_tree(
            ws_root,
            tmp.path(),
            tmp.path(),
            &snapshot.unsaved_buffers,
            0,
            &mut copied,
        )?;

        for (rel, content) in &snapshot.unsaved_buffers {
            let dst = tmp.path().join(rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| NitpickProtoError::StorageOrIo {
                    detail: e.to_string(),
                })?;
            }
            fs::write(&dst, content).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("failed to overlay buffer {rel}: {e}"),
            })?;
        }

        let entry_path = tmp.path().join(&self.entry_rel_path);
        let ll_path = tmp.path().join("out.ll");
        let reach_path = tmp.path().join("reach.txt");
        let refs_path = tmp.path().join("refs.txt");
        let smt_dir = tmp.path().join("smt");

        let mut cmd = Command::new(npkc);
        cmd.arg(&entry_path)
            .arg("-o")
            .arg(&ll_path)
            .arg("--reach")
            .arg(&reach_path)
            .arg("--dump-refs")
            .arg(&refs_path);
        if with_obligations {
            fs::create_dir_all(&smt_dir).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?;
            cmd.arg("--obligations").arg(&smt_dir);
        }
        if snapshot.extra_picky_no_wildx {
            cmd.arg("--extra-picky=no-wildx");
        }

        let deadline = compiler_deadline();
        let output = run_with_deadline(&mut cmd, deadline)
            .map_err(|e| NitpickProtoError::OracleExecFailed {
                detail: format!("failed to spawn {}: {e}", npkc.display()),
            })?
            .ok_or_else(|| NitpickProtoError::OracleExecFailed {
                detail: format!(
                    "npkc did not finish within {}s and was stopped (set NITPICK_NPKC_TIMEOUT_SECS to allow longer)",
                    deadline.as_secs()
                ),
            })?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut diagnostics = parse_stderr_diagnostics(&stderr);
        map_diagnostics(tmp.path(), &self.entry_rel_path, &mut diagnostics);
        if !output.status.success() && diagnostics.is_empty() {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: format!("npkc exited with {}: {}", output.status, stderr.trim()),
            });
        }
        let clean_exit = output.status.success();
        if let Some(stopped) = unexplained_stop(&output.status, &diagnostics, &self.entry_rel_path)
        {
            diagnostics.insert(0, stopped);
        }
        let (reach_arms, raw_escape_refs) = sidecars::read_analysis(tmp.path(), clean_exit)?;
        // A failed compile may have produced only part of a proof batch.
        let (smt_rows, scripts) = if with_obligations && clean_exit {
            sidecars::read_obligations(&smt_dir)?
        } else {
            Default::default()
        };
        Ok((
            NpkcAnalysisBundle {
                clean_exit,
                diagnostics,
                reach_arms,
                raw_escape_refs,
                smt_rows,
                emitted_ll_path: None,
            },
            scripts,
        ))
    }
}

#[async_trait]
impl CompilerOraclePort for NpkcOracle {
    async fn run_npkc_analysis(
        &self,
        snapshot: &ShadowWorkspaceSnapshot,
    ) -> ProtoResult<NpkcAnalysisBundle> {
        let this = self.clone();
        let snap = snapshot.clone();
        tokio::task::spawn_blocking(move || this.run_sync(&snap, this.include_obligations))
            .await
            .map_err(|e| NitpickProtoError::OracleExecFailed {
                detail: format!("oracle task panicked: {e}"),
            })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_hung_command_is_stopped_at_the_deadline() -> std::io::Result<()> {
        let mut quick = Command::new("sh");
        quick.args(["-c", "echo out; echo err >&2; exit 3"]);
        let done = run_with_deadline(&mut quick, Duration::from_secs(20))?;
        let done = done.ok_or_else(|| std::io::Error::other("stopped early"))?;
        assert_eq!(done.status.code(), Some(3));
        assert_eq!(String::from_utf8_lossy(&done.stdout), "out\n");
        assert_eq!(String::from_utf8_lossy(&done.stderr), "err\n");

        let mut hung = Command::new("sh");
        hung.args(["-c", "exec sleep 30"]);
        let started = Instant::now();
        assert!(run_with_deadline(&mut hung, Duration::from_millis(150))?.is_none());
        assert!(started.elapsed() < Duration::from_secs(10));

        // A grandchild that keeps the output pipe after its parent dies must
        // not keep the caller waiting either.
        let mut forking = Command::new("sh");
        forking.args(["-c", "sleep 30 & wait"]);
        let started = Instant::now();
        assert!(run_with_deadline(&mut forking, Duration::from_millis(150))?.is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn deadline_also_stops_a_subprocess_that_outlives_its_wrapper() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut wrapper = Command::new("sh");
        wrapper
            .current_dir(root.path())
            .args(["-c", "(sleep 0.5; echo still-running > survivor) & exit 0"]);
        assert!(run_with_deadline(&mut wrapper, Duration::from_millis(150))?.is_none());
        std::thread::sleep(Duration::from_millis(600));
        assert!(!root.path().join("survivor").exists());
        Ok(())
    }

    #[test]
    fn puts_compiler_file_names_back_under_the_entry_folder() {
        let shadow = Path::new("/tmp/shadow");
        let at = |entry, reported| workspace_rel_path(shadow, entry, reported);
        assert_eq!(at("main.npk", "main.npk"), "main.npk");
        assert_eq!(at("src/main.npk", "main.npk"), "src/main.npk");
        assert_eq!(at("src/main.npk", "lib/util.npk"), "src/lib/util.npk");
        assert_eq!(
            at("src/app/main.npk", "../lib/util.npk"),
            "src/lib/util.npk"
        );
        assert_eq!(at("src/main.npk", "./main.npk"), "src/main.npk");
        assert_eq!(
            at("src/main.npk", "/tmp/shadow/src/main.npk"),
            "src/main.npk"
        );
        // Outside the workspace: left as the compiler wrote it.
        assert_eq!(at("main.npk", "../shared/x.npk"), "../shared/x.npk");
        assert_eq!(at("main.npk", "/opt/npk/std.npk"), "/opt/npk/std.npk");
    }

    #[test]
    fn compiler_diagnostics_use_utf16_columns_in_imported_files() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("src"))?;
        fs::write(
            root.path().join("src/helper.npk"),
            "mod:helper;\r\nÉ🌎ñ x\r\n",
        )?;
        let mut diags = parse_stderr_diagnostics(
            "NITPICK-LEX-001 helper.npk:2:3: invalid token\nNITPICK-LEX-001 helper.npk:2:10: another token\n",
        );
        map_diagnostics(root.path(), "src/main.npk", &mut diags);
        assert_eq!(diags[0].rel_path, "src/helper.npk");
        let columns = |d: &CompilerDiagnostic| (d.range.start_col, d.range.end_col);
        assert_eq!(columns(&diags[0]), (2, 4));
        assert_eq!(columns(&diags[1]), (6, 7));
        Ok(())
    }

    #[test]
    fn real_npkc_diagnostic_after_a_unicode_comment_in_a_draft(
    ) -> Result<(), Box<dyn std::error::Error>> {
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let draft = "mod:main;\n\nfunc:main = int32(cstring[]:_~argv) {\n    /* É🌎ñ */ exit missing_name;\n};\n";
        let bundle = NpkcOracle::new("main.npk").run_sync(
            &ShadowWorkspaceSnapshot {
                workspace_root: root.path().display().to_string(),
                unsaved_buffers: BTreeMap::from([("main.npk".to_owned(), draft.to_owned())]),
                extra_picky_no_wildx: false,
            },
            false,
        )?;
        let range = &bundle.diagnostics[0].range;
        assert_eq!(
            (range.start_line, range.start_col, range.end_col),
            (4, 21, 22)
        );
        Ok(())
    }

    #[tokio::test]
    async fn real_npkc_diagnostics_in_a_subfolder_name_the_workspace_path() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let io = |e: std::io::Error| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        };
        let dir = tempfile::tempdir().map_err(io)?;
        fs::create_dir_all(dir.path().join("src/lib")).map_err(io)?;
        fs::write(
            dir.path().join("src/main.npk"),
            "mod:main;\nuse \"./lib/helper.npk\".*;\n\nfunc:main = int32(cstring[]:_~argv) {\n    exit missing_here;\n};\n",
        )
        .map_err(io)?;
        fs::write(
            dir.path().join("src/lib/helper.npk"),
            "mod:helper;\npub func:twice = int32(int32:n) never fails { pass n + missing_there; };\n",
        )
        .map_err(io)?;
        let bundle = NpkcOracle::new("src/main.npk")
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: dir.path().display().to_string(),
                unsaved_buffers: BTreeMap::new(),
                extra_picky_no_wildx: false,
            })
            .await?;
        let files: std::collections::BTreeSet<&str> = bundle
            .diagnostics
            .iter()
            .map(|d| d.rel_path.as_str())
            .collect();
        assert!(!files.is_empty());
        for file in files {
            assert!(
                matches!(file, "src/main.npk" | "src/lib/helper.npk"),
                "unexpected diagnostic path {file}"
            );
        }
        Ok(())
    }

    #[test]
    fn parses_real_stderr_and_reach_samples() -> ProtoResult<()> {
        let stderr =
            "NITPICK-REACH-002 reach_err2.npk:10:5: `failsafe` does not name `reach_err2.EBoom`\n";
        let diags = parse_stderr_diagnostics(stderr);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code, "NITPICK-REACH-002");
        assert_eq!(diags[0].range.start_line, 10);
        assert_eq!(diags[0].range.start_col, 5);

        let reach =
            "the identities `failsafe` must name (D-179):\nhello: E9\nbare: Unreachable HeapOom\n";
        let arms = parse_reach_file(reach)?;
        assert_eq!(arms, vec!["hello.E9", "Unreachable", "HeapOom"]);
        Ok(())
    }

    #[test]
    fn warnings_notes_and_placeless_diagnostics_are_kept() {
        // The first two lines are what npkc prints, word for word, when an
        // import exports a name the file also declares.
        let stderr = "\
warning NITPICK-RESOLVE-008 main.npk:2:1: `helper` is declared in this file and also exported by `./util.npk`; the local declaration wins
note NITPICK-RESOLVE-008 main.npk:4:1: `helper` is declared here
NITPICK-TYPE-001 lib/a.npk:7:12: an error: with a colon in it
note NITPICK-DIAG-001 <no span>: further diagnostics suppressed
NITPICK-DRIVER-002 <unknown file>:3:4: a file the compiler lost
NITPICK-TYPE-001 broken-place: not a diagnostic line
some other line the linker printed
";
        let mut diags = parse_stderr_diagnostics(stderr);
        let seen: Vec<_> = diags
            .iter()
            .map(|d| {
                (
                    d.severity.as_str(),
                    d.code.as_str(),
                    d.rel_path.as_str(),
                    d.range.start_line,
                    d.range.start_col,
                )
            })
            .collect();
        assert_eq!(
            seen,
            vec![
                ("warning", "NITPICK-RESOLVE-008", "main.npk", 2, 1),
                ("info", "NITPICK-RESOLVE-008", "main.npk", 4, 1),
                ("error", "NITPICK-TYPE-001", "lib/a.npk", 7, 12),
                ("info", "NITPICK-DIAG-001", "", 1, 1),
                ("error", "NITPICK-DRIVER-002", "", 1, 1),
            ]
        );
        assert_eq!(diags[2].message, "an error: with a colon in it");
        assert_eq!(diags[3].message, "further diagnostics suppressed");
        // A diagnostic with no place is shown at the top of the entry file.
        map_diagnostics(Path::new("/tmp/shadow"), "src/main.npk", &mut diags);
        assert_eq!(diags[0].rel_path, "src/main.npk");
        assert_eq!(diags[2].rel_path, "src/lib/a.npk");
        assert_eq!(diags[3].rel_path, "src/main.npk");
        assert_eq!(diags[4].rel_path, "src/main.npk");
    }

    #[test]
    fn real_npkc_warning_only_refusal_is_reported_not_called_a_crash(
    ) -> Result<(), Box<dyn std::error::Error>> {
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        fs::write(
            root.path().join("util.npk"),
            "mod:util;\n\npub func:helper = int32() never fails {\n    pass 1i32;\n};\n",
        )?;
        let main = "mod:main;\nuse \"./util.npk\".*;\n\nfunc:helper = int32() never fails {\n    pass 2i32;\n};\n\nfunc:main = int32(cstring[]:_~argv) {\n    exit raw helper();\n};\n\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (*) {exit 99i32;\n        }\n    }\n    exit 99i32;\n};\n";
        fs::write(root.path().join("main.npk"), main)?;
        // npkc refuses this program and prints only a warning and a note.
        // Dropping those two lines used to turn the refusal into "npkc
        // exited with 1", with nothing in the editor to say why.
        let bundle = NpkcOracle::new("main.npk").run_sync(
            &ShadowWorkspaceSnapshot {
                workspace_root: root.path().display().to_string(),
                unsaved_buffers: BTreeMap::new(),
                extra_picky_no_wildx: false,
            },
            false,
        )?;
        let shadowed: Vec<_> = bundle
            .diagnostics
            .iter()
            .filter(|d| d.code == "NITPICK-RESOLVE-008")
            .map(|d| (d.severity.as_str(), d.range.start_line))
            .collect();
        assert_eq!(shadowed, vec![("warning", 2), ("info", 4)]);
        // Two remarks alone would read as a program that built. The first
        // line says that it did not.
        assert!(!bundle.clean_exit);
        let first = &bundle.diagnostics[0];
        assert_eq!(
            (first.code.as_str(), first.severity.as_str()),
            (NO_ERROR_LINE_CODE, "error")
        );
        assert_eq!(
            (first.rel_path.as_str(), first.range.start_line),
            ("main.npk", 1)
        );
        assert!(first.message.contains("exit status 1"), "{}", first.message);
        Ok(())
    }

    #[test]
    fn a_failed_run_with_no_error_line_gets_one() {
        use std::os::unix::process::ExitStatusExt;
        let failed = std::process::ExitStatus::from_raw(1 << 8);
        let passed = std::process::ExitStatus::from_raw(0);
        let diag = |severity: &str| CompilerDiagnostic {
            code: "NITPICK-RESOLVE-008".to_owned(),
            severity: severity.to_owned(),
            message: "m".to_owned(),
            rel_path: "a.npk".to_owned(),
            range: LineColRange {
                start_line: 2,
                start_col: 1,
                end_line: 2,
                end_col: 1,
            },
        };
        let only_remarks = [diag("warning"), diag("info")];
        let stopped = unexplained_stop(&failed, &only_remarks, "src/main.npk");
        assert_eq!(
            stopped
                .as_ref()
                .map(|d| (d.rel_path.as_str(), d.severity.as_str())),
            Some(("src/main.npk", "error"))
        );
        // A run that names its error, and a run that passed, get nothing.
        assert!(unexplained_stop(&failed, &[diag("warning"), diag("error")], "a.npk").is_none());
        assert!(unexplained_stop(&passed, &only_remarks, "a.npk").is_none());
        let killed = std::process::ExitStatus::from_raw(9);
        let by_signal = unexplained_stop(&killed, &only_remarks, "a.npk");
        assert!(by_signal.is_some_and(|d| d.message.contains("signal")));
    }

    #[test]
    fn rejects_parent_traversal_paths() {
        assert!(matches!(
            validate_safe_rel_path("../secret.npk"),
            Err(NitpickProtoError::UnsafePath { .. })
        ));
    }

    #[tokio::test]
    async fn real_npkc_runs_cleanly_in_shadow_dir_with_unsaved_overlays() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("npk");

        let hello_src = fs::read_to_string(fixtures.join("01_hello.npk")).map_err(|e| {
            NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            }
        })?;
        fs::write(dir.path().join("hello.npk"), &hello_src).map_err(|e| {
            NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            }
        })?;

        let oracle = NpkcOracle::new("hello.npk");
        let ok_bundle = oracle
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: dir.path().display().to_string(),
                unsaved_buffers: BTreeMap::new(),
                extra_picky_no_wildx: false,
            })
            .await?;
        assert!(ok_bundle.clean_exit);
        assert!(ok_bundle.reach_arms.contains(&"Unreachable".to_owned()));
        assert!(ok_bundle.reach_arms.contains(&"hello.E9".to_owned()));

        // Overlay unsaved broken buffer; disk file must remain untouched (AT-04)
        let bad_src =
            fs::read_to_string(fixtures.join("16_err_lex_003_hex_prefix.npk")).map_err(|e| {
                NitpickProtoError::StorageOrIo {
                    detail: e.to_string(),
                }
            })?;
        let mut unsaved = BTreeMap::new();
        unsaved.insert("hello.npk".to_owned(), bad_src);
        let bad_bundle = oracle
            .with_obligations(true)
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: dir.path().display().to_string(),
                unsaved_buffers: unsaved,
                extra_picky_no_wildx: false,
            })
            .await?;
        assert!(!bad_bundle.clean_exit);
        assert!(bad_bundle.smt_rows.is_empty());
        assert!(bad_bundle
            .diagnostics
            .iter()
            .any(|d| d.code == "NITPICK-LEX-003"));
        let disk_after = fs::read_to_string(dir.path().join("hello.npk")).map_err(|e| {
            NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            }
        })?;
        assert_eq!(disk_after, hello_src);

        // Verify NITPICK-REACH-002 detection (filename matches `mod:err_reach_002;` per D-248)
        let reach_src = fs::read_to_string(fixtures.join("17_err_reach_002_missing_arm.npk"))
            .map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?;
        let reach_oracle = NpkcOracle::new("err_reach_002.npk");
        let mut unsaved2 = BTreeMap::new();
        unsaved2.insert("err_reach_002.npk".to_owned(), reach_src);
        let reach_bundle = reach_oracle
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: dir.path().display().to_string(),
                unsaved_buffers: unsaved2,
                extra_picky_no_wildx: false,
            })
            .await?;
        assert!(reach_bundle
            .reach_arms
            .contains(&"err_reach_002.EBoom".to_owned()));
        assert!(
            reach_bundle
                .diagnostics
                .iter()
                .any(|d| d.code == "NITPICK-REACH-002"),
            "got diagnostics: {:?}",
            reach_bundle.diagnostics
        );
        Ok(())
    }

    #[tokio::test]
    async fn real_npkc_parses_obligations_rows_and_smt2_lines() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let src_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("npk")
            .join("12_divz_literal.npk");
        fs::copy(src_path, dir.path().join("divz_literal.npk")).map_err(|e| {
            NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            }
        })?;
        let oracle = NpkcOracle::new("divz_literal.npk").with_obligations(true);
        let bundle = oracle
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: dir.path().display().to_string(),
                unsaved_buffers: BTreeMap::new(),
                extra_picky_no_wildx: false,
            })
            .await?;
        assert!(
            bundle.clean_exit,
            "got diagnostics: {:?}",
            bundle.diagnostics
        );
        assert!(!bundle.smt_rows.is_empty());
        assert!(bundle.smt_rows.iter().any(|r| r.site_line > 1));
        Ok(())
    }
}
