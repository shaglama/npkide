//! One set of toolchain checks for `nitpickd --doctor` and the workbench.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use nitpick_oracle::{discover_npkc, run_with_deadline};
use serde::Serialize;

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Serialize)]
pub struct ToolProbe {
    pub name: &'static str,
    pub required: bool,
    pub found: bool,
    pub working: bool,
    pub path: Option<String>,
    pub version: Option<String>,
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn on_path(binary: &str) -> Option<PathBuf> {
    let mut found = None;
    for dir in env::split_paths(&env::var_os("PATH")?) {
        let path = dir.join(binary);
        if executable(&path) {
            return Some(path);
        }
        // Surface an unusable file when no executable matches on PATH.
        if found.is_none() && path.is_file() {
            found = Some(path);
        }
    }
    found
}

fn probe(name: &str, path: &Path, timeout: Duration) -> (bool, Option<String>) {
    if name == "npkrt.o" {
        return (true, None);
    }
    if !executable(path) {
        return (false, Some("found but not executable".to_owned()));
    }
    if matches!(name, "npkg/builder" | "lldb-dap") {
        return (true, None);
    }

    // npkc has no --version flag. Its no-argument invocation prints the
    // usage synopsis on stderr and exits with status 2.
    let mut command = Command::new(path);
    if name != "npkc" {
        command.arg("--version");
    }
    let output = match run_with_deadline(&mut command, timeout) {
        Ok(Some(output)) => output,
        Ok(None) => return (false, Some(format!("probe timed out after {timeout:?}"))),
        Err(e) => return (false, Some(e.to_string())),
    };
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if name == "npkc"
        && matches!(output.status.code(), Some(0 | 2))
        && text
            .lines()
            .any(|line| line.trim_start().starts_with("usage: npkc "))
    {
        return (true, None);
    }

    // llc prints a multi-line banner. Find the actual version line.
    let detail = text
        .lines()
        .find(|line| line.contains("version"))
        .or_else(|| text.lines().find(|line| !line.trim().is_empty()))
        .map(|line| line.trim().to_owned());
    if !output.status.success() {
        return (
            false,
            Some(detail.unwrap_or_else(|| output.status.to_string())),
        );
    }
    if name == "npkc" {
        return (false, Some("expected the npkc usage synopsis".to_owned()));
    }
    if name == "z3"
        && !text.lines().any(|line| {
            line.trim_start()
                .to_ascii_lowercase()
                .starts_with("z3 version ")
        })
    {
        return (false, Some("expected a Z3 version string".to_owned()));
    }
    if matches!(name, "llc" | "opt") {
        if let Some(why) = nitpick_diffopt::llvm_too_old(name, &text) {
            return (false, Some(why));
        }
    }
    if detail.is_none() {
        return (false, Some("no version output".to_owned()));
    }
    (true, detail)
}

/// Discover the same tools that the compiler, verifier and debugger use.
/// Run independent commands concurrently so multiple stalled probes still
/// cost one timeout in the report.
pub fn probe_tools() -> Vec<ToolProbe> {
    let builder = env::var_os("NPKG")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| on_path("npkg"))
        .or_else(|| on_path("builder"));
    let ikos = on_path("ikos-analyzer").or_else(|| {
        let fallback = PathBuf::from("/usr/local/bin/ikos-analyzer");
        fallback.is_file().then_some(fallback)
    });
    let paths = [
        ("npkrt.o", true, nitpick_diffopt::discover_runtime()),
        ("npkc", true, discover_npkc(None)),
        ("npkg/builder", false, builder),
        ("llc", true, on_path("llc")),
        ("opt", true, on_path("opt")),
        ("ld.lld", true, on_path("ld.lld")),
        (
            "lldb-dap",
            false,
            nitpick_dap::launcher::discover_lldb_dap(),
        ),
        ("lldb", false, nitpick_dap::trap::discover_lldb()),
        ("z3", false, nitpick_z3::discover_z3(None)),
        ("ikos-analyzer", false, ikos),
        ("ollama", false, on_path("ollama")),
    ];
    let mut tools = paths.each_ref().map(|(name, required, path)| ToolProbe {
        name,
        required: *required,
        found: path.is_some(),
        working: false,
        path: path.as_ref().map(|p| p.display().to_string()),
        version: None,
    });
    std::thread::scope(|scope| {
        for (tool, (_, _, path)) in tools.iter_mut().zip(&paths) {
            if let Some(path) = path {
                scope.spawn(move || (tool.working, tool.version) = probe(tool.name, path, TIMEOUT));
            }
        }
    });
    tools.into()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    /// Writes an executable script that this process never holds open for
    /// writing. Tests run on threads of one process: a child that another
    /// test forks while a script is being written inherits that open file
    /// until it execs, and running the script in that moment fails with
    /// "text file busy". So the text goes to a draft, and `cp` makes the
    /// script from it as a file of its own.
    fn script(path: &Path, body: &str) -> std::io::Result<()> {
        let draft = path.with_extension("draft");
        fs::write(&draft, format!("#!/bin/sh\n{body}\n"))?;
        let _ = fs::remove_file(path);
        let copied = Command::new("cp").arg(&draft).arg(path).status()?;
        if !copied.success() {
            return Err(std::io::Error::other("cp could not write the script"));
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }

    #[test]
    fn checks_compiler_and_solver_invocations_not_just_file_presence() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test tool");
        fs::write(&path, "")?;
        for tool in ["npkc", "z3"] {
            let (ok, why) = probe(tool, &path, TIMEOUT);
            assert!(!ok);
            assert!(why.is_some_and(|msg| msg.contains("not executable")));
        }
        script(
            &path,
            "test $# -eq 0 || exit 1; echo 'usage: npkc <root.npk>' >&2; exit 2",
        )?;
        assert!(probe("npkc", &path, TIMEOUT).0);
        assert!(!probe("z3", &path, TIMEOUT).0);
        script(
            &path,
            "test \"$1\" = --version || exit 1; echo 'Z3 version 4.16.0'",
        )?;
        assert!(probe("z3", &path, TIMEOUT).0);
        assert!(!probe("npkc", &path, TIMEOUT).0);
        script(&path, "echo 'Z3 version 4.16.0'; exit 3")?;
        assert!(!probe("z3", &path, TIMEOUT).0);
        script(&path, "echo 'unrelated program'")?;
        assert!(!probe("z3", &path, TIMEOUT).0);
        assert!(!probe("npkc", &path, TIMEOUT).0);
        Ok(())
    }

    #[test]
    fn version_checks_enforce_the_llvm_cutoff_for_ir_readers() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("tool");
        script(
            &path,
            "echo 'banner'; echo 'Ubuntu LLVM version 18.1.3' >&2",
        )?;
        for name in ["llc", "opt"] {
            let (ok, why) = probe(name, &path, TIMEOUT);
            assert!(!ok);
            assert!(why.is_some_and(|msg| msg.contains("LLVM 18")));
        }
        assert!(probe("ld.lld", &path, TIMEOUT).0);
        script(&path, "echo 'LLVM version 20.1.8'")?;
        assert!(probe("opt", &path, TIMEOUT).0);
        Ok(())
    }

    #[test]
    fn a_hanging_probe_is_not_reported_as_working() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("tool");
        script(&path, "echo 'Z3 version 4.16.0'; sleep 30 & exit 0")?;
        let (ok, why) = probe("z3", &path, Duration::from_millis(150));
        assert!(!ok);
        assert!(why.is_some_and(|msg| msg.contains("timed out")));
        Ok(())
    }
}
