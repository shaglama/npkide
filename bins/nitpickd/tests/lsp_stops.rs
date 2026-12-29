//! A language server that ends takes the compiler it started with it, whether
//! the editor asks it to end, just closes the pipe, or sends a signal.

#![cfg(target_os = "linux")]

use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn send(to: &mut ChildStdin, message: &Value) -> std::io::Result<()> {
    let body = message.to_string();
    write!(to, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    to.flush()
}

/// The next message from the server.
fn receive(from: &mut impl BufRead) -> Result<Value, Box<dyn Error>> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if from.read_line(&mut line)? == 0 {
            return Err("the server closed its output".into());
        }
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.trim().parse()?;
        }
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

fn soon(what: &str, mut done: impl FnMut() -> bool) -> Result<(), Box<dyn Error>> {
    let started = Instant::now();
    while !done() {
        if started.elapsed() > Duration::from_secs(8) {
            return Err(format!("waited 8 s until {what}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// Opens a file, waits for its compile to be under way, ends the server with
/// `end`, and looks for what is left.
fn leaves_nothing(
    end: impl FnOnce(&mut Option<ChildStdin>, &Child) -> std::io::Result<()>,
) -> Result<(), Box<dyn Error>> {
    let scratch = tempfile::tempdir()?;
    let project = scratch.path().join("project");
    std::fs::create_dir_all(&project)?;
    let main = project.join("main.npk");
    std::fs::write(&main, "mod:main;\n")?;
    let note = scratch.path().join("started");
    let compiler = scratch.path().join("npkc");
    nitpick_testkit::write_script(
        &compiler,
        &format!(
            "#!/bin/sh\necho $$ \"$1\" > '{0}.part'\nmv '{0}.part' '{0}'\nexec sleep 60\n",
            note.display()
        ),
    )?;
    let mut server = Command::new(env!("CARGO_BIN_EXE_nitpickd"))
        .arg("--lsp")
        .env("NPKC", &compiler)
        .env("HOME", scratch.path().join("home"))
        .env("XDG_CONFIG_HOME", scratch.path().join("config"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = server.stdin.take();
    let mut output = BufReader::new(server.stdout.take().ok_or("no stdout")?);
    let to = input.as_mut().ok_or("no stdin")?;
    let uri = |path: &Path| format!("file://{}", path.display());
    send(
        to,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"capabilities": {}, "rootUri": uri(&project)}}),
    )?;
    receive(&mut output)?;
    send(
        to,
        &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    )?;
    send(
        to,
        &json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument":
            {"uri": uri(&main), "languageId": "nitpick", "version": 1, "text": "mod:main;\n"}}}),
    )?;
    soon("the compiler starts", || note.exists())?;
    let line = std::fs::read_to_string(&note)?;
    let (pid, copy) = line.trim().split_once(' ').ok_or("no pid")?;
    let traces = [PathBuf::from(format!("/proc/{pid}")), PathBuf::from(copy)];
    assert!(traces.iter().all(|t| t.exists()));
    // Anything else the server says must not fill the pipe.
    let reader = std::thread::spawn(move || output.read_to_end(&mut Vec::new()));
    end(&mut input, &server)?;
    let mut ended = false;
    let outcome = soon("the server ends", || {
        ended = ended || matches!(server.try_wait(), Ok(Some(_)));
        ended
    });
    if outcome.is_err() {
        server.kill()?;
        server.wait()?;
    }
    let left: Vec<_> = traces.iter().filter(|t| t.exists()).collect();
    let _ = Command::new("kill").arg(pid).stderr(Stdio::null()).status();
    outcome?;
    assert!(left.is_empty(), "the server left {left:?}");
    let _ = reader.join();
    Ok(())
}

#[test]
fn when_the_editor_asks_it_to_end() -> Result<(), Box<dyn Error>> {
    leaves_nothing(|input, _| {
        let to = input
            .as_mut()
            .ok_or_else(|| std::io::Error::other("no stdin"))?;
        send(
            to,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown"}),
        )?;
        send(to, &json!({"jsonrpc": "2.0", "method": "exit"}))
    })
}

#[test]
fn when_the_editor_goes_away() -> Result<(), Box<dyn Error>> {
    leaves_nothing(|input, _| {
        drop(input.take());
        Ok(())
    })
}

#[test]
fn when_it_gets_a_terminate_signal() -> Result<(), Box<dyn Error>> {
    leaves_nothing(|_, server| {
        Command::new("kill")
            .arg(server.id().to_string())
            .status()
            .map(drop)
    })
}
