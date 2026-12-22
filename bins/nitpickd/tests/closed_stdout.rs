//! A reader that closes nitpickd's stdout early, as `head` does, ends
//! nitpickd without a panic. A server removes its files and fails.

#![cfg(unix)]

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Runs nitpickd on `scratch/project` with a stdout nobody reads.
fn run(args: &[&str], scratch: &Path) -> std::io::Result<Output> {
    let folder = scratch.join("project");
    let runtime = scratch.join("runtime");
    std::fs::create_dir_all(&folder)?;
    std::fs::create_dir_all(&runtime)?;
    // The read end is closed before nitpickd starts.
    let (reader, stdout) = UnixStream::pair()?;
    drop(reader);
    let mut child: Child = Command::new(env!("CARGO_BIN_EXE_nitpickd"))
        .args(args)
        .current_dir(&folder)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("XDG_CONFIG_HOME", scratch.join("config"))
        .env("XDG_STATE_HOME", scratch.join("state"))
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(stdout)))
        .stderr(Stdio::piped())
        .spawn()?;
    let started = Instant::now();
    while child.try_wait()?.is_none() {
        if started.elapsed() > Duration::from_secs(20) {
            child.kill()?;
            child.wait()?;
            return Err(std::io::Error::other(format!("{args:?} did not exit")));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output()
}

/// The plain files under `dir`, at any depth.
fn files(dir: &Path) -> std::io::Result<Vec<std::path::PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            found.extend(files(&entry.path())?);
        } else {
            found.push(entry.path());
        }
    }
    Ok(found)
}

#[test]
fn a_server_says_so_fails_and_removes_its_files() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let output = run(&["--mcp", "--port", "0"], scratch.path())?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert_eq!(
        stderr,
        "nitpickd server error: stdout is closed; not serving\n"
    );
    let mut left = files(&scratch.path().join("project"))?;
    left.extend(files(&scratch.path().join("runtime"))?);
    assert!(left.is_empty(), "{left:?}");
    Ok(())
}

#[test]
fn a_report_keeps_its_exit_code() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    for args in [&["--help"][..], &["--version"], &["--print-config"]] {
        let output = run(args, scratch.path())?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {stderr}");
        assert_eq!(stderr, "", "{args:?}");
    }
    // The doctor's code tells whether the tools are there: 0 or 1.
    for args in [&["--doctor"][..], &["--doctor", "--json"]] {
        let output = run(args, scratch.path())?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            matches!(output.status.code(), Some(0 | 1)),
            "{args:?}: {stderr}"
        );
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
    }
    Ok(())
}
