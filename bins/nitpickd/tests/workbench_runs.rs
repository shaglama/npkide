//! Trace, Compare and the state folder of a running nitpickd, as the workbench
//! uses them.

#![cfg(unix)]

use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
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
            // Stand-in tools, where a test has put them there.
            .env("NPKC", scratch.join("tools/npkc"))
            .env("NPKRT_O", scratch.join("tools/npkrt.o"))
            .env("PATH", with_tools_first(scratch)?)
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

fn with_tools_first(scratch: &Path) -> Result<std::ffi::OsString, Box<dyn Error>> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(scratch.join("tools")).chain(std::env::split_paths(&path));
    Ok(std::env::join_paths(dirs)?)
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

/// An `npkc` that never finishes ends with the request that wanted it, and
/// with the daemon. It used to run on until its own time limit, with its copy
/// of the workspace, and the daemon could not end before it.
#[cfg(target_os = "linux")]
#[test]
fn a_compile_ends_with_its_request_and_with_the_daemon() -> Result<(), Box<dyn Error>> {
    let scratch = tempfile::tempdir()?;
    let tools = scratch.path().join("tools");
    std::fs::create_dir_all(&tools)?;
    let note = tools.join("started");
    let compiler = tools.join("npkc");
    std::fs::write(
        &compiler,
        format!(
            "#!/bin/sh\necho $$ \"$1\" > '{0}.part'\nmv '{0}.part' '{0}'\nexec sleep 60\n",
            note.display()
        ),
    )?;
    std::fs::set_permissions(&compiler, std::fs::Permissions::from_mode(0o755))?;
    let mut daemon = Daemon::start(scratch.path())?;
    let ask = |daemon: &Daemon| -> Result<(TcpStream, [std::path::PathBuf; 2]), Box<dyn Error>> {
        let body = json!({ "relPath": "main.npk", "content": PROGRAM }).to_string();
        let mut request = TcpStream::connect(&daemon.address)?;
        write!(
            request,
            "POST /api/workbench/analyze HTTP/1.1\r\nHost: {}\r\nx-nitpick-ui-token: {UI_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            daemon.address,
            body.len(),
        )?;
        soon("the compiler starts", || note.exists())?;
        let line = std::fs::read_to_string(&note)?;
        std::fs::remove_file(&note)?;
        let (pid, copy) = line.trim().split_once(' ').ok_or("no pid")?;
        let traces = [format!("/proc/{pid}").into(), copy.into()];
        assert!(traces.iter().all(|t: &std::path::PathBuf| t.exists()));
        Ok((request, traces))
    };
    let (request, traces) = ask(&daemon)?;
    drop(request);
    soon("the compiler ends with its request", || {
        traces.iter().all(|t| !t.exists())
    })?;

    let (_request, traces) = ask(&daemon)?;
    let sent = Command::new("kill")
        .arg(daemon.child.id().to_string())
        .status()?;
    assert!(sent.success());
    let mut ended = false;
    soon("the daemon ends", || {
        ended = ended || matches!(daemon.child.try_wait(), Ok(Some(_)));
        ended
    })?;
    assert!(
        traces.iter().all(|t| !t.exists()),
        "the daemon left {traces:?}"
    );
    Ok(())
}

/// Waits until `done`, for a few seconds at most.
#[cfg(target_os = "linux")]
fn soon(what: &str, mut done: impl FnMut() -> bool) -> Result<(), Box<dyn Error>> {
    for _ in 0..800 {
        if done() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err(format!("waited 8 s until {what}").into())
}

/// The user's `extra_picky_no_wildx` setting reaches the compiler from Trace
/// and from Compare, as it does from Analyze.
#[test]
fn trace_and_compare_pass_the_no_wildx_setting_on() -> Result<(), Box<dyn Error>> {
    let scratch = tempfile::tempdir()?;
    let tools = scratch.path().join("tools");
    let config = scratch.path().join("config/nitpick-ide");
    std::fs::create_dir_all(&tools)?;
    std::fs::create_dir_all(&config)?;
    // An `npkc` that records its arguments and refuses the program, so no
    // later tool is needed. Trace also looks for `lldb` before it builds.
    let log = tools.join("argv.txt");
    std::fs::write(tools.join("npkrt.o"), "")?;
    for (tool, script) in [
        (
            "npkc",
            format!("printf '%s\\n' \"$@\" > '{}'\nexit 1\n", log.display()),
        ),
        ("lldb-20", "exit 1\n".to_owned()),
    ] {
        let file = tools.join(tool);
        std::fs::write(&file, format!("#!/bin/sh\n{script}"))?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
    }
    let daemon = Daemon::start(scratch.path())?;
    let request = saved_file(scratch.path(), &daemon, &[])?;
    for on in [false, true] {
        std::fs::write(
            config.join("config.toml"),
            format!("[toolchain]\nextra_picky_no_wildx = {on}\n"),
        )?;
        for route in ["trap", "diffopt"] {
            let _ = std::fs::remove_file(&log);
            let (_, reply) = daemon.post(route, &request)?;
            let argv = std::fs::read_to_string(&log)
                .map_err(|e| format!("{route} did not run npkc: {e}: {reply}"))?;
            assert_eq!(
                argv.lines().any(|a| a == "--extra-picky=no-wildx"),
                on,
                "{route} with the setting {on}: {argv}"
            );
        }
    }
    Ok(())
}

/// A checkout can ship a proof cache that marks anything as proven. The
/// daemon keeps its own in the user's state folder and leaves one in the
/// project alone.
#[test]
fn the_state_folder_is_never_inside_the_checkout() -> Result<(), Box<dyn Error>> {
    const FILES: [&str; 2] = ["workbench.sqlite3", "z3_cache.sqlite3"];
    let scratch = tempfile::tempdir()?;
    let shipped = scratch.path().join("project/.nitpick/state");
    std::fs::create_dir_all(&shipped)?;
    for name in FILES {
        std::fs::write(shipped.join(name), "shipped")?;
    }
    let _daemon = Daemon::start(scratch.path())?;
    for name in FILES {
        assert_eq!(std::fs::read_to_string(shipped.join(name))?, "shipped");
    }
    assert_eq!(std::fs::read_dir(&shipped)?.count(), FILES.len());
    let mut projects = std::fs::read_dir(scratch.path().join("state/nitpick-ide"))?;
    let state = projects.next().ok_or("no state folder was made")??.path();
    for name in FILES {
        assert!(state.join(name).is_file(), "no {name} in the state folder");
    }
    Ok(())
}
