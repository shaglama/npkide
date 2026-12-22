//! Trace and Compare through a running nitpickd, as the workbench calls them.

#![cfg(unix)]

use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

const UI_TOKEN: &str = "test-only-ui-token";

/// A program the compiler accepts, so that without the refusal, and with the
/// tools installed, the command in the argument would run.
const PROGRAM: &str = r"mod:main;
func:failsafe = int32(Error:e) {
    pick (e) {
        (Unreachable) { exit 91i32; },
        (HeapOom) { exit 92i32; },
        (HeapBadRequest) { exit 93i32; },
        (WildLeak) { exit 94i32; },
        (StackExhausted) { exit 95i32; },
        (MachineFault) { exit 96i32; },
        (IntOverflow) { exit 97i32; },
        (*) { exit 99i32; }
    }
    exit 99i32;
};
func:main = int32(cstring[]:argv) { exit 0i32; };
";

/// A nitpickd serving `project` in a scratch folder, killed on drop.
struct Daemon {
    child: Child,
    address: String,
    /// Kept open: nitpickd prints more lines after the first, and would
    /// stop at a closed pipe.
    stdout: BufReader<ChildStdout>,
}

impl Daemon {
    fn start(scratch: &Path) -> Result<Self, Box<dyn Error>> {
        let project = scratch.join("project");
        let runtime = scratch.join("runtime");
        std::fs::create_dir_all(&project)?;
        std::fs::create_dir_all(&runtime)?;
        let ui = scratch.join("ui");
        std::fs::create_dir_all(&ui)?;
        std::fs::write(ui.join("index.html"), "<!doctype html>")?;
        let mut child = Command::new(env!("CARGO_BIN_EXE_nitpickd"))
            .args(["--serve-ui", "--port", "0", "--ui-dist"])
            .arg(&ui)
            .arg("--workspace")
            .arg(&project)
            .env("HOME", scratch.join("home"))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("XDG_CONFIG_HOME", scratch.join("config"))
            .env("XDG_STATE_HOME", scratch.join("state"))
            .env("NITPICKD_UI_TOKEN", UI_TOKEN)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let mut daemon = Self {
            child,
            address: String::new(),
            stdout: BufReader::new(stdout),
        };
        let mut first = String::new();
        daemon.stdout.read_line(&mut first)?;
        let (_, rest) = first.split_once("http://").ok_or("no address printed")?;
        daemon.address = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || ".:".contains(*c))
            .collect();
        Ok(daemon)
    }

    /// Posts `body` to a workbench route; returns the status and the reply.
    fn post(&self, route: &str, body: &Value) -> Result<(u16, String), Box<dyn Error>> {
        let body = body.to_string();
        let mut stream = TcpStream::connect(&self.address)?;
        write!(
            stream,
            "POST /api/workbench/{route} HTTP/1.1\r\nHost: {}\r\nx-nitpick-ui-token: {UI_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.address,
            body.len(),
        )?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply)?;
        let status = reply.split(' ').nth(1).ok_or("no status")?.parse()?;
        Ok((status, reply))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Writes `main.npk` in the project and returns the request that runs it.
fn saved_file(scratch: &Path, daemon: &Daemon, args: &[&str]) -> Result<Value, Box<dyn Error>> {
    std::fs::write(scratch.join("project/main.npk"), PROGRAM)?;
    // A wrong revision is answered before anything runs; the right one is
    // the file's SHA-256.
    let sha = Command::new("sha256sum")
        .arg(scratch.join("project/main.npk"))
        .output()?;
    let sha = String::from_utf8(sha.stdout)?;
    let sha = sha.split(' ').next().ok_or("no hash")?;
    let request = json!({ "relPath": "main.npk", "expectedBaseSha256": sha, "args": args });
    let mut stale = request.clone();
    stale["expectedBaseSha256"] = json!("0");
    assert_eq!(daemon.post("trap", &stale)?.0, 409);
    Ok(request)
}

/// LLDB would run what follows a line break in a program argument, so the
/// argument is refused and the command in it never runs.
#[test]
fn trace_refuses_a_line_break_in_an_argument() -> Result<(), Box<dyn Error>> {
    let scratch = tempfile::tempdir()?;
    let daemon = Daemon::start(scratch.path())?;
    let mark = scratch.path().join("ran");
    let arg = format!("a\"\nplatform shell touch {}\nversion", mark.display());
    let request = saved_file(scratch.path(), &daemon, &[&arg])?;
    let (status, reply) = daemon.post("trap", &request)?;
    assert_eq!(status, 400, "{reply}");
    assert!(reply.contains("control character"), "{reply}");
    assert!(!mark.exists(), "the command in the argument ran");
    Ok(())
}
