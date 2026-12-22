//! nitpickd removes its endpoint and token files however it is asked to
//! stop: Ctrl+C, a terminate signal, or the terminal running it closing
//! (SIGHUP).

#![cfg(unix)]

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

type Outcome = Result<(), Box<dyn std::error::Error>>;

/// Starts `nitpickd --mcp` on `scratch/project`, writing to `stdout`.
/// Returns it with the path of the endpoint file it will write.
fn start(scratch: &Path, stdout: Stdio) -> std::io::Result<(Child, PathBuf)> {
    let folder = scratch.join("project");
    let runtime = scratch.join("runtime");
    std::fs::create_dir_all(&folder)?;
    std::fs::create_dir_all(&runtime)?;
    let child = Command::new(env!("CARGO_BIN_EXE_nitpickd"))
        .args(["--mcp", "--port", "0", "--workspace"])
        .arg(&folder)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("XDG_CONFIG_HOME", scratch.join("config"))
        .env("XDG_STATE_HOME", scratch.join("state"))
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::null())
        .spawn()?;
    Ok((child, folder.join(".nitpick/mcp-endpoint.json")))
}

/// The token file that the endpoint file names.
fn token_file(pointer: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let session: serde_json::Value = serde_json::from_slice(&std::fs::read(pointer)?)?;
    let token = session["bearerTokenFile"]
        .as_str()
        .ok_or("no bearerTokenFile")?;
    Ok(PathBuf::from(token))
}

fn send(signal: &str, child: &Child) -> std::io::Result<()> {
    let sent = Command::new("kill")
        .args([format!("-{signal}"), child.id().to_string()])
        .status()?;
    assert!(sent.success());
    Ok(())
}

/// Checks that `child` exits with success and leaves neither file behind.
fn exits_cleanly(mut child: Child, pointer: &Path, token: &Path, after: &str) -> Outcome {
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > Duration::from_secs(10) {
            child.kill()?;
            child.wait()?;
            return Err(format!("still running 10 s after {after}").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{after}: {status}");
    assert!(!pointer.exists(), "{after} left {}", pointer.display());
    assert!(!token.exists(), "{after} left the token file");
    Ok(())
}

/// Sends `signal` once nitpickd is serving.
fn stops_cleanly_on(signal: &str) -> Outcome {
    let scratch = tempfile::tempdir()?;
    let (mut child, pointer) = start(scratch.path(), Stdio::piped())?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut first = String::new();
    BufReader::new(stdout).read_line(&mut first)?;
    assert!(first.contains("listening"), "{first}");
    let token = token_file(&pointer)?;
    assert!(token.exists());
    send(signal, &child)?;
    exits_cleanly(child, &pointer, &token, &format!("SIG{signal}"))
}

/// Sends `signal` while nitpickd is still announcing itself. Its stdout is
/// already full, so its first line waits until the test reads: the files
/// are written by then, and nothing is served yet.
fn stops_cleanly_while_starting_on(signal: &str) -> Outcome {
    let scratch = tempfile::tempdir()?;
    let (mut ours, mut theirs) = UnixStream::pair()?;
    theirs.set_nonblocking(true)?;
    loop {
        match theirs.write(b"\n") {
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(e) => return Err(e.into()),
        }
    }
    theirs.set_nonblocking(false)?;
    let (mut child, pointer) = start(scratch.path(), Stdio::from(OwnedFd::from(theirs)))?;
    let started = Instant::now();
    let token = loop {
        if let Ok(token) = token_file(&pointer) {
            break token;
        }
        if started.elapsed() > Duration::from_secs(10) {
            child.kill()?;
            child.wait()?;
            return Err("no endpoint file after 10 s".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    send(signal, &child)?;
    // Only now can the first line go out.
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        ours.read_to_string(&mut text).map(|_| text)
    });
    exits_cleanly(
        child,
        &pointer,
        &token,
        &format!("SIG{signal} at the start"),
    )?;
    let text = reader.join().map_err(|_| "the reader panicked")??;
    assert!(text.contains("listening"), "{text}");
    Ok(())
}

#[test]
fn removes_its_files_on_a_terminate_signal() -> Outcome {
    stops_cleanly_on("TERM")
}

#[test]
fn removes_its_files_when_its_terminal_closes() -> Outcome {
    stops_cleanly_on("HUP")
}

#[test]
fn removes_its_files_on_a_signal_before_it_serves() -> Outcome {
    for signal in ["TERM", "HUP", "INT"] {
        stops_cleanly_while_starting_on(signal)?;
    }
    Ok(())
}
