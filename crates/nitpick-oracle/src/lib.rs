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
    SmtObligationKind, SmtRowRecord,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::CompilerOraclePort;

/// How long one compiler run may take: `NITPICK_NPKC_TIMEOUT_SECS`, else two minutes.
fn compiler_deadline() -> Duration {
    let secs = env::var("NITPICK_NPKC_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&s| s > 0)
        .unwrap_or(120);
    Duration::from_secs(secs)
}

/// Collects a drain thread's bytes, giving up after `grace` so a pipe held
/// open by a surviving grandchild cannot stall the caller forever. The
/// thread itself is leaked in that case; it ends when the pipe finally does.
fn join_bounded(handle: std::thread::JoinHandle<Vec<u8>>, grace: Duration) -> Vec<u8> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(handle.join().unwrap_or_default());
    });
    rx.recv_timeout(grace).unwrap_or_default()
}

/// Kills the child's whole process group. The child leads its own group
/// (see below), so its pid is the group id. Goes through `/bin/kill` because
/// the workspace forbids `unsafe`, which a direct `killpg` would need.
#[cfg(unix)]
fn kill_process_group(child: &mut std::process::Child) {
    let pgid = child.id();
    let _ = Command::new("kill")
        .args(["-KILL", &format!("-{pgid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Runs a command to completion or kills it at the deadline. `None` means it
/// was killed. Output is drained on threads so a full pipe cannot stall the child.
fn run_with_deadline(command: &mut Command, deadline: Duration) -> std::io::Result<Option<Output>> {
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
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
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
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if started.elapsed() >= deadline {
            #[cfg(unix)]
            kill_process_group(&mut child);
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = join_bounded(stdout, Duration::from_secs(2));
    let stderr = join_bounded(stderr, Duration::from_secs(2));
    Ok(status.map(|status| Output {
        status,
        stdout,
        stderr,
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

/// Parses real `npkc` stderr format captured in Q2-npkc-shadow.md:
/// `<CODE> <path>:<line>:<col>: <message>`
pub fn parse_stderr_diagnostics(stderr: &str) -> Vec<CompilerDiagnostic> {
    let mut diags = Vec::new();
    for line in stderr.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("NITPICK-") {
            continue;
        }
        let Some((code, rest)) = trimmed.split_once(' ') else {
            continue;
        };
        let Some((loc, message)) = rest.split_once(": ") else {
            continue;
        };
        let parts: Vec<&str> = loc.rsplitn(3, ':').collect();
        if parts.len() != 3 {
            continue;
        }
        let col = parts[0].parse::<u32>().unwrap_or(1);
        let line_no = parts[1].parse::<u32>().unwrap_or(1);
        let rel_path = parts[2].to_owned();
        diags.push(CompilerDiagnostic {
            code: code.to_owned(),
            severity: "error".to_owned(),
            message: message.to_owned(),
            rel_path,
            range: LineColRange {
                start_line: line_no,
                start_col: col,
                end_line: line_no,
                end_col: col.saturating_add(1),
            },
        });
    }
    diags
}

/// Parses real `npkc --reach <file>` format captured in Q2-npkc-shadow.md:
/// skips the header line and parses `<scope>: <Err1> <Err2> ...`
pub fn parse_reach_file(content: &str) -> Vec<String> {
    let mut arms = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("the identities ") {
            continue;
        }
        let Some((scope, list)) = trimmed.split_once(':') else {
            continue;
        };
        let scope = scope.trim();
        for err in list.split_whitespace() {
            if scope == "bare" {
                arms.push(err.to_owned());
            } else {
                arms.push(format!("{scope}.{err}"));
            }
        }
    }
    arms
}

fn parse_smt_kind(raw: &str) -> Option<SmtObligationKind> {
    let quoted = format!("\"{raw}\"");
    serde_json::from_str(&quoted).ok()
}

fn parse_smt2_line_numbers(smt_dir: &Path) -> BTreeMap<(String, u32), u32> {
    let mut map = BTreeMap::new();
    let Ok(entries) = fs::read_dir(smt_dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("smt2") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned();
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            // `; o2 failsafe-post <sha256> 13:28`
            if let Some(rest) = line.strip_prefix("; o") {
                let cols: Vec<&str> = rest.split_whitespace().collect();
                if cols.len() >= 4 {
                    if let Ok(row_k) = cols[0].parse::<u32>() {
                        if let Some((ln_str, _)) = cols[3].split_once(':') {
                            if let Ok(ln) = ln_str.parse::<u32>() {
                                map.insert((stem.clone(), row_k), ln);
                            }
                        }
                    }
                }
            }
        }
    }
    map
}

/// Parses real `npkc --obligations DIR` (`rows.txt` 12 TSV columns + `.smt2` comment lines).
pub fn parse_obligations_dir(smt_dir: &Path) -> Vec<SmtRowRecord> {
    let rows_path = smt_dir.join("rows.txt");
    let Ok(content) = fs::read_to_string(rows_path) else {
        return Vec::new();
    };
    let line_map = parse_smt2_line_numbers(smt_dir);
    let mut out = Vec::new();

    for line in content.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 12 {
            continue;
        }
        let file_index = cols[0].to_owned();
        let row_k = cols[1].parse::<u32>().unwrap_or(0);
        let Some(kind) = parse_smt_kind(cols[2]) else {
            continue;
        };
        let hash64 = cols[3].to_owned();
        let encoded = cols[4] != "c";
        let tier = cols[4].parse::<u8>().unwrap_or(0);
        let symbol = cols[5].to_owned();
        let site_line = line_map
            .get(&(file_index.clone(), row_k))
            .copied()
            .unwrap_or(1);
        let smt2_path = format!("{file_index}.smt2");
        out.push(SmtRowRecord {
            file_index,
            row_k,
            kind,
            hash64,
            encoded,
            symbol,
            site_line,
            tier,
            smt2_path,
        });
    }
    out
}

fn copy_npk_tree(
    src: &Path,
    dst: &Path,
    shadow: &Path,
    overlays: &BTreeMap<String, String>,
) -> ProtoResult<()> {
    if !src.is_dir() || src == shadow {
        return Ok(());
    }
    fs::create_dir_all(dst).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to create shadow dir {}: {e}", dst.display()),
    })?;
    let entries = fs::read_dir(src).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to read {}: {e}", src.display()),
    })?;
    for entry in entries {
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
        if kind.is_dir() {
            copy_npk_tree(&path, &target, shadow, overlays)?;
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
        copy_npk_tree(ws_root, tmp.path(), tmp.path(), &snapshot.unsaved_buffers)?;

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
        for diag in &mut diagnostics {
            diag.rel_path = workspace_rel_path(tmp.path(), &self.entry_rel_path, &diag.rel_path);
        }
        if !output.status.success() && diagnostics.is_empty() {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: format!("npkc exited with {}: {}", output.status, stderr.trim()),
            });
        }
        let reach_arms = fs::read_to_string(&reach_path)
            .map(|c| parse_reach_file(&c))
            .unwrap_or_default();
        let raw_escape_refs = fs::read_to_string(&refs_path).unwrap_or_default();
        let smt_rows = if with_obligations {
            parse_obligations_dir(&smt_dir)
        } else {
            Vec::new()
        };

        let mut scripts = BTreeMap::new();
        for row in &smt_rows {
            if row.encoded
                && row.file_index.bytes().all(|b| b.is_ascii_digit())
                && !scripts.contains_key(&row.file_index)
            {
                let script = fs::read_to_string(smt_dir.join(&row.smt2_path)).map_err(|e| {
                    NitpickProtoError::StorageOrIo {
                        detail: format!("cannot load {}: {e}", row.smt2_path),
                    }
                })?;
                scripts.insert(row.file_index.clone(), script);
            }
        }
        Ok((
            NpkcAnalysisBundle {
                clean_exit: output.status.success(),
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

    #[tokio::test]
    async fn real_npkc_diagnostics_in_a_subfolder_name_the_workspace_path() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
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
    fn parses_real_stderr_and_reach_samples() {
        let stderr =
            "NITPICK-REACH-002 reach_err2.npk:10:5: `failsafe` does not name `reach_err2.EBoom`\n";
        let diags = parse_stderr_diagnostics(stderr);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code, "NITPICK-REACH-002");
        assert_eq!(diags[0].range.start_line, 10);
        assert_eq!(diags[0].range.start_col, 5);

        let reach =
            "the identities `failsafe` must name (D-179):\nhello: E9\nbare: Unreachable HeapOom\n";
        let arms = parse_reach_file(reach);
        assert_eq!(arms, vec!["hello.E9", "Unreachable", "HeapOom"]);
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
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: dir.path().display().to_string(),
                unsaved_buffers: unsaved,
                extra_picky_no_wildx: false,
            })
            .await?;
        assert!(!bad_bundle.clean_exit);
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
