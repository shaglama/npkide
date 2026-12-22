//! nitpickd removes its endpoint and token files however it is asked to
//! stop: Ctrl+C, a terminate signal, or the terminal running it closing
//! (SIGHUP).

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Starts `nitpickd --mcp` on a new folder, sends `signal` once it is
/// serving, and checks that it exits cleanly and leaves no files behind.
fn stops_cleanly_on(signal: &str) -> Result<(), Box<dyn std::error::Error>> {
    let scratch = tempfile::tempdir()?;
    let folder = scratch.path().join("project");
    let runtime = scratch.path().join("runtime");
    std::fs::create_dir_all(&folder)?;
    std::fs::create_dir_all(&runtime)?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_nitpickd"))
        .args(["--mcp", "--port", "0", "--workspace"])
        .arg(&folder)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("XDG_CONFIG_HOME", scratch.path().join("config"))
        .env("XDG_STATE_HOME", scratch.path().join("state"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut first = String::new();
    BufReader::new(stdout).read_line(&mut first)?;
    assert!(first.contains("listening"), "{first}");
    let pointer = folder.join(".nitpick/mcp-endpoint.json");
    let session: serde_json::Value = serde_json::from_slice(&std::fs::read(&pointer)?)?;
    let token_file = session["bearerTokenFile"]
        .as_str()
        .ok_or("no bearerTokenFile")?
        .to_owned();
    assert!(Path::new(&token_file).exists());

    let sent = Command::new("kill")
        .args([format!("-{signal}"), child.id().to_string()])
        .status()?;
    assert!(sent.success());
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > Duration::from_secs(10) {
            child.kill()?;
            child.wait()?;
            return Err(format!("still running 10 s after SIG{signal}").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "SIG{signal}: {status}");
    assert!(!pointer.exists(), "SIG{signal} left {}", pointer.display());
    assert!(
        !Path::new(&token_file).exists(),
        "SIG{signal} left the token file"
    );
    Ok(())
}

#[test]
fn removes_its_files_on_a_terminate_signal() -> Result<(), Box<dyn std::error::Error>> {
    stops_cleanly_on("TERM")
}

#[test]
fn removes_its_files_when_its_terminal_closes() -> Result<(), Box<dyn std::error::Error>> {
    stops_cleanly_on("HUP")
}
