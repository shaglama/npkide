//! What a program was doing when it trapped, read from a batch `lldb` run.
//!
//! `npkc` emits no debug information yet, so a debugger cannot step through
//! source lines or show variables. It can still stop where the runtime raises
//! a trap, and that answers the first questions after a failsafe exit: which
//! error it was, which line raised it, and which calls got the program there.
//! The line is exact: the compiler puts a table of error sites in the program
//! (see [`crate::places`]). The calls are known by function only.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use nitpick_diffopt::DiffOptRunnerService;
use nitpick_oracle::ProcessTree;
use serde::Serialize;
use tokio::io::AsyncReadExt;

use crate::places::Program;

/// The runtime raises every trap through this function, before `failsafe` runs.
pub const TRAP_SYMBOL: &str = "npk_trap";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrapFrame {
    /// The symbol as the linker has it, such as `npk.app.read_header`.
    pub symbol: String,
    /// The module the function belongs to; `None` for `main`.
    pub module: Option<String>,
    /// The Nitpick function, such as `read_header` or `Box<int32>.get`.
    pub function: String,
    /// One-based declaration line, only for functions of the entry file.
    /// This is not the location of the trapping instruction.
    pub declared_at_line: Option<u32>,
    /// The file that declares a function of another module, written the way
    /// the entry's path was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared_in_file: Option<String>,
    /// One-based declaration line inside `declared_in_file`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module_line: Option<u32>,
}

/// A line that raised the error or passed it on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorStep {
    pub module: String,
    /// The file, written the way the entry's path was. `None` for the
    /// compiler's own prelude, which is in no file.
    pub file: Option<String>,
    pub line: u32,
    /// What the line says.
    pub source: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrapReport {
    /// Whether the program reached a trap at all.
    pub trapped: bool,
    /// The error `failsafe` was about to get, as an arm names it: `DivByZero`
    /// or `app.EBadInput`. `None` when nothing in the program has that number.
    pub error_name: Option<String>,
    /// Its number at run time.
    pub error_code: Option<i32>,
    /// The runtime's record of the error, oldest first: the line that raised
    /// it, then each `relay` and `?!` it went through. The last line is where
    /// the program stopped. Empty when the runtime itself raised the error.
    pub error_path: Vec<ErrorStep>,
    /// How many later lines the runtime did not keep.
    pub omitted_steps: usize,
    /// The signal behind a machine fault, as the debugger describes it.
    pub signal: Option<String>,
    /// The program's own functions on the stack, innermost first. A stack
    /// deeper than [`MAX_INNER_FRAMES`] plus [`MAX_OUTER_FRAMES`] (runaway
    /// recursion, as a rule) keeps only its innermost frames here.
    pub frames: Vec<TrapFrame>,
    /// How many frames were left out of such a stack, between `frames` and
    /// `outer_frames`.
    pub omitted_frames: usize,
    /// The outermost frames of such a stack, `main` last; empty otherwise.
    pub outer_frames: Vec<TrapFrame>,
    /// The exit status when the program ended without trapping.
    pub exit_status: Option<i32>,
}

impl TrapReport {
    /// Rewrites every file name in the report.
    pub fn rename_files(&mut self, name: impl Fn(&str) -> String) {
        let frames = self.frames.iter_mut().chain(&mut self.outer_frames);
        for file in frames
            .filter_map(|f| f.declared_in_file.as_mut())
            .chain(self.error_path.iter_mut().filter_map(|s| s.file.as_mut()))
        {
            *file = name(file);
        }
    }
}

/// Innermost frames kept from a very deep stack: where the trap happened.
pub const MAX_INNER_FRAMES: usize = 128;
/// Outermost frames kept from a very deep stack: how the program got going.
pub const MAX_OUTER_FRAMES: usize = 16;

/// How many lines the runtime keeps of an error's way.
const KEPT_STEPS: usize = 8;

pub fn discover_lldb() -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    ["lldb-20", "lldb"].iter().find_map(|bin| {
        env::split_paths(&path_var)
            .map(|dir| dir.join(bin))
            .find(|candidate| candidate.is_file())
    })
}

const LAUNCH: &str = "process launch --";
const BACKTRACE: &str = "bt";
/// The number of the error: the first argument of [`TRAP_SYMBOL`].
const ERROR_NUMBER: &str = "register read arg1";
const STEP_COUNT: &str = "expression --format d -- (int)npk_chain_depth()";

fn step_site(step: usize) -> String {
    format!("expression --format d -- (int)npk_chain_site({step})")
}

/// Arguments for an `lldb` run that stops at the first trap, prints the stack
/// and what the runtime knows of the error, and ends the program.
pub fn lldb_batch_args(program: &Path, program_args: &[String]) -> Vec<String> {
    let mut args: Vec<String> = ["--batch", "--no-lldbinit"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let mut commands = vec![
        format!("breakpoint set --name {TRAP_SYMBOL}"),
        format!(
            "breakpoint set --name {}",
            crate::ir_map::failsafe_trap_breakpoint_symbol()
        ),
        // Keep the program's own output out of the LLDB transcript. This
        // prevents both bogus stop messages and unbounded program output.
        "settings set target.disable-stdio true".to_owned(),
        // The runtime takes these in its stride, a closed pipe above all.
        "process handle --pass true --stop false --notify false SIGPIPE SIGUSR1 SIGUSR2 SIGHUP SIGINT SIGTERM"
            .to_owned(),
        // Not `run`: on Linux that is `process launch -c /bin/bash --`,
        // which starts the program through a shell.
        LAUNCH.to_owned(),
        BACKTRACE.to_owned(),
    ];
    let mut questions = vec![ERROR_NUMBER.to_owned(), STEP_COUNT.to_owned()];
    questions.extend((0..KEPT_STEPS).map(step_site));
    questions.push("kill".to_owned());
    commands.extend(questions.iter().cloned());
    // A machine fault stops the program where it happened, and LLDB drops the
    // commands above for these. The stack is there; the error comes after the
    // runtime's handler has turned the fault into a trap.
    let after_a_fault = [BACKTRACE.to_owned(), "process continue".to_owned()]
        .into_iter()
        .chain(questions);
    for (flag, command) in commands
        .into_iter()
        .map(|c| ("-o", c))
        .chain(after_a_fault.map(|c| ("-k", c)))
    {
        args.push(flag.to_owned());
        args.push(command);
    }
    args.push("--".to_owned());
    args.push(program.display().to_string());
    // LLDB stores these as settings, and a setting loses the blanks around it
    // and one pair of quotes. This is the pair it takes.
    args.extend(program_args.iter().map(|arg| format!("\"{arg}\"")));
    args
}

/// A frame of the runtime or the C library rather than of the user's program.
fn is_runtime_symbol(symbol: &str) -> bool {
    symbol.starts_with("npk_") || symbol.starts_with("__") || symbol == "_start"
}

/// What the debugger said, before the source is asked.
#[derive(Debug, Default)]
struct Stop {
    trapped: bool,
    signal: Option<String>,
    error_code: Option<i32>,
    /// The error sites, oldest first, as indices into the program's table.
    sites: Vec<usize>,
    omitted_steps: usize,
    symbols: Vec<String>,
    exit_status: Option<i32>,
}

/// What `lldb` printed for its last run of `command`.
fn answer<'a>(output: &'a str, command: &str) -> Option<&'a str> {
    let asked = format!("(lldb) {command}\n");
    let start = output.rfind(&asked)? + asked.len();
    let rest = &output[start..];
    Some(rest.split("(lldb) ").next().unwrap_or(rest))
}

/// Reads what `lldb` printed for the commands of [`lldb_batch_args`].
fn read_stop(output: &str) -> Stop {
    // Before the launch, LLDB echoes every program argument. A string such
    // as "stop reason = breakpoint" in argv is not a stop from the debugger.
    let output = output
        .split_once(&format!("(lldb) {LAUNCH}\n"))
        .map_or(output, |(_, run)| run);
    let reason = |wanted: &str| {
        output.lines().find_map(|line| {
            let line = line.trim_start_matches([' ', '*']);
            let (_, reason) = line
                .starts_with("thread #")
                .then(|| line.split_once("stop reason = "))??;
            reason.strip_prefix(wanted)
        })
    };
    let signal = reason("signal ").map(|text| text.trim().to_owned());
    if signal.is_none() && reason("breakpoint").is_none() {
        let exit_status = output.lines().find_map(|line| {
            let (pid, rest) = line
                .trim_start()
                .strip_prefix("Process ")?
                .split_once(" exited with status = ")?;
            pid.parse::<u32>().ok()?;
            rest.split_whitespace().next()?.parse().ok()
        });
        return Stop {
            exit_status,
            ..Stop::default()
        };
    }
    // `($0) (int) = 3`, or `rdi = 0x00000000ffffefff` for an `int32`.
    let number = |command: &str| {
        let (_, value) = answer(output, command)?.split_once("= ")?;
        let value = value.split_whitespace().next()?;
        match value.strip_prefix("0x") {
            Some(hex) => u64::from_str_radix(hex, 16)
                .ok()
                .map(|bits| i64::from(bits as u32 as i32)),
            None => value.parse::<i64>().ok(),
        }
    };
    let steps = number(STEP_COUNT)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    Stop {
        trapped: true,
        signal,
        error_code: number(ERROR_NUMBER).and_then(|n| i32::try_from(n).ok()),
        sites: (0..steps.min(KEPT_STEPS))
            .filter_map(|step| usize::try_from(number(&step_site(step))?).ok())
            .collect(),
        omitted_steps: steps.saturating_sub(KEPT_STEPS),
        symbols: answer(output, BACKTRACE)
            .into_iter()
            .flat_map(str::lines)
            .filter_map(frame_symbol)
            .filter(|symbol| !is_runtime_symbol(symbol))
            .map(str::to_owned)
            .collect(),
        exit_status: None,
    }
}

/// The symbol in `    frame #4: 0x0000000000202e46 prog`npk.app.third + 70`.
fn frame_symbol(line: &str) -> Option<&str> {
    let (_, frame) = line.split_once("frame #")?;
    let (_, symbol) = frame.split_once('`')?;
    let symbol = symbol.split(" + ").next()?.split(" at ").next()?.trim();
    (!symbol.is_empty()).then_some(symbol)
}

/// `npk.app.Box<int32>.get` is `Box<int32>.get` in module `app`.
fn frame(symbol: String) -> TrapFrame {
    let (module, function) = match symbol.strip_prefix("npk.").and_then(|s| s.split_once('.')) {
        Some((module, function)) => (Some(module.to_owned()), function.to_owned()),
        None => (None, symbol.clone()),
    };
    TrapFrame {
        symbol,
        module,
        function,
        declared_at_line: None,
        declared_in_file: None,
        module_line: None,
    }
}

/// Puts the debugger's findings in the terms of the source.
fn report(stop: Stop, program: &Program) -> TrapReport {
    let mut frames: Vec<TrapFrame> = stop.symbols.into_iter().map(frame).collect();
    // Runaway recursion puts the same function on the stack tens of
    // thousands of times. All of it used to be reported: megabytes of one
    // name for the terminal, the workbench and an agent's context to carry.
    let mut omitted_frames = 0;
    let mut outer_frames = Vec::new();
    if frames.len() > MAX_INNER_FRAMES + MAX_OUTER_FRAMES {
        outer_frames = frames.split_off(frames.len() - MAX_OUTER_FRAMES);
        omitted_frames = frames.len() - MAX_INNER_FRAMES;
        frames.truncate(MAX_INNER_FRAMES);
    }
    for frame in frames.iter_mut().chain(&mut outer_frames) {
        program.locate(frame);
    }
    TrapReport {
        trapped: stop.trapped,
        error_name: stop.error_code.and_then(|n| program.error_name(n)),
        error_code: stop.error_code,
        error_path: stop
            .sites
            .into_iter()
            .filter_map(|site| program.step(site))
            .collect(),
        omitted_steps: stop.omitted_steps,
        signal: stop.signal,
        frames,
        omitted_frames,
        outer_frames,
        exit_status: stop.exit_status,
    }
}

/// How long the program may run under the debugger before it is stopped.
const TRAP_RUN_LIMIT: Duration = Duration::from_secs(60);

/// How to build and run a program for [`trap_backtrace`].
#[derive(Debug, Clone, Default)]
pub struct TraceOptions {
    /// The user's `extra_picky_no_wildx` setting: the build refuses what
    /// Analyze would refuse before anything runs.
    pub no_wildx: bool,
    /// The folder the program runs in; the caller's own when `None`.
    pub folder: Option<PathBuf>,
}

/// Builds `path` without optimisation, runs it under `lldb` until the first
/// trap and returns the error, the line that raised it and the functions on
/// the stack.
///
/// This executes native code with the current user's permissions. Validate
/// the entry path before passing it across a workspace boundary.
pub async fn trap_backtrace(
    path: &str,
    program_args: &[String],
    options: &TraceOptions,
) -> Result<TrapReport, String> {
    if !Path::new(path).is_file() {
        return Err(format!("{path} is not a file"));
    }
    // LLDB reads the program's arguments as commands, and text between
    // backticks there is evaluated as an expression with no way to escape
    // it, so the program would get different arguments than it does under
    // Compare.
    if program_args.iter().any(|arg| arg.contains('`')) {
        return Err(
            "Trace cannot pass an argument containing a backtick (`) to the program: LLDB would evaluate it. Use Compare for that argument."
                .to_owned(),
        );
    }
    // LLDB also reads its settings line by line: what follows a line break in
    // an argument would run as a debugger command. No other control character
    // is known to reach the program as given either, so none is passed.
    if let Some(c) = program_args
        .iter()
        .flat_map(|arg| arg.chars())
        .find(|c| c.is_control())
    {
        return Err(format!(
            "Trace cannot pass an argument containing a control character ({c:?}) to the program: LLDB would run what follows a line break. Use Compare for that argument."
        ));
    }
    let lldb = discover_lldb()
        .ok_or("lldb not found on PATH (install LLDB 20; `nitpickd --doctor` lists the tools)")?;
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (binary, ir) = DiffOptRunnerService::new()
        .with_no_wildx(options.no_wildx)
        .build_unoptimised(path, dir.path())
        .await
        .map_err(|e| e.to_string())?;
    // Read before the program runs: it could change its own source.
    let program = Program::read(Path::new(path), &ir);
    let mut cmd = tokio::process::Command::new(&lldb);
    cmd.args(lldb_batch_args(&binary, program_args))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(folder) = &options.folder {
        cmd.current_dir(folder);
    }
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    let failed = |e: std::io::Error| format!("failed to run {}: {e}", lldb.display());
    let mut child = cmd.spawn().map_err(failed)?;
    // Dropped before the child is, so LLDB is still there to say what it
    // started. Not `kill_on_drop`, which would end LLDB alone.
    let mut tree = ProcessTree::new(child.id());
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let (mut transcript, mut complaints) = (Vec::new(), Vec::new());
    let run = async {
        let read_out = async {
            match &mut out {
                Some(pipe) => pipe.read_to_end(&mut transcript).await,
                None => Ok(0),
            }
        };
        let read_err = async {
            match &mut err {
                Some(pipe) => pipe.read_to_end(&mut complaints).await,
                None => Ok(0),
            }
        };
        let (status, out, err) = tokio::join!(child.wait(), read_out, read_err);
        status.and(out).and(err)
    };
    match tokio::time::timeout(TRAP_RUN_LIMIT, run).await {
        Ok(ended) => {
            tree.finished();
            ended.map_err(failed)?;
        }
        Err(_) => {
            tree.kill();
            let _ = child.wait().await;
            return Err(format!(
                "the program did not trap or exit within {}s under lldb",
                TRAP_RUN_LIMIT.as_secs()
            ));
        }
    }
    let text = String::from_utf8_lossy(&transcript);
    let stop = read_stop(&text);
    if !stop.trapped && stop.exit_status.is_none() {
        let said = String::from_utf8_lossy(&complaints);
        return Err(format!(
            "lldb could not run the program: {}",
            said.lines()
                .chain(text.lines())
                .last()
                .unwrap_or("no output")
        ));
    }
    Ok(report(stop, &program))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAPPED: &str = "(lldb) target create \"./trap\"\nCurrent executable set to '/tmp/trap/trap' (x86_64).\n(lldb) breakpoint set --name npk_trap\nBreakpoint 1: where = trap`npk_trap, address = 0x0000000000206d30\n(lldb) process launch --\nProcess 17285 launched: '/tmp/trap/trap' (x86_64)\nProcess 17285 stopped\n* thread #1, name = 'trap', stop reason = breakpoint 1.1\n    frame #0: 0x0000000000206d30 trap`npk_trap\n(lldb) bt\n* thread #1, name = 'trap', stop reason = breakpoint 1.1\n  * frame #0: 0x0000000000206d30 trap`npk_trap\n    frame #1: 0x0000000000202e46 trap`npk.trap.third + 70\n    frame #2: 0x0000000000202ede trap`npk.helper.Box<int32>:Div.by + 46\n    frame #3: 0x0000000000202fa7 trap`main + 103\n    frame #4: 0x0000000000203a64 trap`npk_start_main + 20\n    frame #5: 0x00000000002035c2 trap`npk_switch_stack + 7\n(lldb) register read arg1\n     rdi = 0x00000000ffffefff\n(lldb) expression --format d -- (int)npk_chain_depth()\n(int) $0 = 11\n(lldb) expression --format d -- (int)npk_chain_site(0)\n(int) $1 = 2\n(lldb) expression --format d -- (int)npk_chain_site(1)\n(int) $2 = 1\n(lldb) kill\nProcess 17285 exited with status = 9 (0x00000009) killed\n";

    /// A program that is in no file.
    fn unknown() -> Program {
        Program::read(Path::new("/nowhere/trap.npk"), "")
    }

    #[test]
    fn reads_the_users_frames_innermost_first() {
        let stop = read_stop(TRAPPED);
        assert!(stop.trapped);
        assert_eq!((stop.exit_status, stop.signal.as_deref()), (None, None));
        assert_eq!(stop.error_code, Some(-4097));
        assert_eq!(stop.sites, [2, 1]);
        assert_eq!(stop.omitted_steps, 3);
        let report = report(stop, &unknown());
        assert_eq!(report.error_name.as_deref(), Some("DivByZero"));
        assert!(report.error_path.is_empty(), "no table to look them up in");
        let chain: Vec<(Option<&str>, &str)> = report
            .frames
            .iter()
            .map(|f| (f.module.as_deref(), f.function.as_str()))
            .collect();
        assert_eq!(
            chain,
            [
                (Some("trap"), "third"),
                (Some("helper"), "Box<int32>:Div.by"),
                (None, "main")
            ]
        );
    }

    #[test]
    fn a_very_deep_stack_keeps_both_ends_and_counts_the_middle() -> Result<(), String> {
        let frame = |n: usize, symbol: &str| {
            format!("    frame #{n}: 0x0000000000202e46 prog`{symbol} + 70\n")
        };
        let stack = |depth: usize| {
            let mut out = String::from(
                "(lldb) process launch --\n* thread #1, stop reason = breakpoint 1.1\n(lldb) bt\n",
            );
            out.push_str(&frame(0, "npk_trap"));
            for n in 0..depth {
                out.push_str(&frame(n + 1, "npk.app.descend"));
            }
            out.push_str(&frame(depth + 1, "npk.app.start"));
            out.push_str(&frame(depth + 2, "main"));
            read_stop(&out)
        };
        // Runaway recursion: 40,000 calls of one function.
        let deep = report(stack(40_000), &unknown());
        assert!(deep.trapped);
        assert_eq!(deep.frames.len(), MAX_INNER_FRAMES);
        assert_eq!(deep.outer_frames.len(), MAX_OUTER_FRAMES);
        assert_eq!(
            deep.omitted_frames,
            40_002 - MAX_INNER_FRAMES - MAX_OUTER_FRAMES
        );
        assert_eq!(deep.frames[0].function, "descend");
        let outer: Vec<&str> = deep
            .outer_frames
            .iter()
            .rev()
            .take(2)
            .map(|f| f.function.as_str())
            .collect();
        assert_eq!(outer, ["main", "start"]);
        // The whole report stays small enough to print or send.
        let size = serde_json::to_string(&deep)
            .map(|s| s.len())
            .unwrap_or(usize::MAX);
        assert!(size < 32_000, "{size} bytes");
        // A stack at the limit is reported whole.
        let whole = report(stack(MAX_INNER_FRAMES + MAX_OUTER_FRAMES - 2), &unknown());
        assert_eq!(whole.frames.len(), MAX_INNER_FRAMES + MAX_OUTER_FRAMES);
        assert_eq!((whole.omitted_frames, whole.outer_frames.len()), (0, 0));
        // The declaration lines reach the outer frames too.
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let entry = dir.path().join("app.npk");
        std::fs::write(
            &entry,
            "mod:app;\nfunc:start = int32() { pass 0i32; };\nfunc:descend = int32() { pass 0i32; };\n",
        )
        .map_err(|e| e.to_string())?;
        let located = report(stack(500), &Program::read(&entry, ""));
        assert_eq!(located.frames[0].declared_at_line, Some(3));
        let start = located.outer_frames.iter().find(|f| f.function == "start");
        assert_eq!(start.and_then(|f| f.declared_at_line), Some(2));
        Ok(())
    }

    #[test]
    fn a_clean_run_reports_its_exit_status_and_no_frames() {
        let clean = "(lldb) process launch --\nProcess 9 launched: '/tmp/ok' (x86_64)\nProcess 9 exited with status = 3 (0x00000003)\n(lldb) bt\nerror: invalid process\n(lldb) register read arg1\nerror: Command requires a process which is currently stopped.\n(lldb) kill\nerror: Process must be launched.\n";
        let report = report(read_stop(clean), &unknown());
        assert_eq!(
            report,
            TrapReport {
                exit_status: Some(3),
                ..TrapReport::default()
            }
        );
    }

    #[test]
    fn echoed_program_arguments_cannot_claim_a_trap_or_exit_status() {
        let output = "(lldb) settings set -- target.run-args \"stop reason = breakpoint, exited with status = 88 \"\n(lldb) process launch --\nProcess 9 exited with status = 101 (0x00000065)\n";
        let stop = read_stop(output);
        assert!(!stop.trapped);
        assert_eq!(stop.exit_status, Some(101));
    }

    #[test]
    fn batch_arguments_end_with_the_program_and_its_arguments() {
        let args = lldb_batch_args(Path::new("/tmp/prog"), &["*".to_owned(), String::new()]);
        assert!(args
            .windows(2)
            .any(|w| w == ["-o", "breakpoint set --name npk_trap"]));
        assert_eq!(args[args.len() - 4..], ["--", "/tmp/prog", "\"*\"", "\"\""]);
        // `run` would go through a shell.
        assert!(args.iter().any(|a| a == "process launch --"), "{args:?}");
        assert!(!args.iter().any(|a| a == "run"), "{args:?}");
    }

    const TRAPPING: &str = include_str!("../../../packaging/onboarding/trapdemo.npk");

    /// Whether everything Trace runs is installed.
    fn tools() -> bool {
        let on_path = |tool: &str| {
            env::var_os("PATH")
                .is_some_and(|p| env::split_paths(&p).any(|d| d.join(tool).is_file()))
        };
        let compiler =
            on_path("npkc") || env::var_os("NPKC").is_some_and(|p| Path::new(&p).is_file());
        let found = compiler
            && nitpick_diffopt::discover_runtime().is_some()
            && ["llc", "ld.lld"].iter().all(|t| on_path(t))
            && discover_lldb().is_some();
        if !found {
            nitpick_testkit::skipped("npkc, npkrt.o, llc, ld.lld or lldb");
        }
        found
    }

    /// Writes the files of a program and returns the path of the first.
    fn program(dir: &Path, files: &[(&str, &str)]) -> Result<String, String> {
        for (name, text) in files {
            let path = dir.join(name);
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
            }
            std::fs::write(path, text).map_err(|e| e.to_string())?;
        }
        let entry = files.first().ok_or("no files")?.0;
        Ok(dir.join(entry).display().to_string())
    }

    /// The steps as `file:line` within `dir`.
    fn places(report: &TrapReport, dir: &Path) -> Vec<String> {
        let within = |file: &str| {
            Path::new(file)
                .strip_prefix(dir)
                .map_or_else(|_| file.to_owned(), |p| p.display().to_string())
        };
        report
            .error_path
            .iter()
            .map(|s| {
                let file = s.file.as_deref().map(within);
                format!("{}:{}", file.unwrap_or_else(|| s.module.clone()), s.line)
            })
            .collect()
    }

    #[tokio::test]
    async fn real_trap_names_the_error_its_line_and_the_call_chain() -> Result<(), String> {
        if !tools() {
            return Ok(());
        }
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let path = program(dir.path(), &[("trapdemo.npk", TRAPPING)])?;
        let options = TraceOptions::default();
        let report = trap_backtrace(&path, &[], &options).await?;
        assert!(report.trapped, "{report:?}");
        assert_eq!(report.error_name.as_deref(), Some("DivByZero"));
        assert_eq!(report.error_code, Some(-4097));
        assert_eq!(places(&report, dir.path()), ["trapdemo.npk:4"]);
        assert_eq!(
            report.error_path[0].source.as_deref(),
            Some("pass 100i32 / d;")
        );
        let chain: Vec<&str> = report.frames.iter().map(|f| f.function.as_str()).collect();
        assert_eq!(chain, ["third", "second", "main"]);
        let lines: Vec<_> = report.frames.iter().map(|f| f.declared_at_line).collect();
        assert_eq!(lines, [Some(3), Some(7), Some(12)]);
        // trapdemo exits 101 when it is given exactly one argument.
        let clean = trap_backtrace(
            &path,
            &["stop reason = breakpoint, exited with status = 88 ".to_owned()],
            &options,
        )
        .await?;
        assert_eq!(
            clean,
            TrapReport {
                exit_status: Some(101),
                ..TrapReport::default()
            }
        );
        Ok(())
    }

    const FAILSAFE: &str = "
func:failsafe = int32(Error:e) {
    pick (e) {
        (Unreachable, HeapOom, HeapBadRequest, WildLeak, StackExhausted, MachineFault) { exit 70i32; },
        (IntOverflow, DivByZero, DivOverflow) { exit 71i32; },
        (*) { exit 1i32; }
    }
    exit 1i32;
};
";

    /// By the time `?!` stops a program, the function that failed has long
    /// returned. The stack is `main` alone, and says nothing of the cause.
    #[tokio::test]
    async fn real_trap_follows_an_error_back_to_the_line_that_failed() -> Result<(), String> {
        if !tools() {
            return Ok(());
        }
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let main = format!(
            "mod:app;
use \"../lib/input.npk\".*;

error:EStart;

func:load = int32(int32:n) {{
    int32:v = relay read_input(n);
    pass v;
}};

func:main = int32(cstring[]:argv) {{
    int32:n = (argv.len =>! int32) - 1i32;
    int32:v = load(n) ?! EStart;
    exit v;
}};
{}",
            FAILSAFE.replace("(*)", "(input.EEmpty) { exit 72i32; },\n        (app.EStart) { exit 73i32; },\n        (*)")
        );
        let input = "mod:input;

pub error:EEmpty;

pub func:read_input = int32(int32:n) {
    if (n == 0i32) {
        fail EEmpty;
    }
    pass n;
};
";
        let path = program(
            dir.path(),
            &[
                ("src/app.npk", main.as_str()),
                ("lib/input.npk", input),
                ("nitpick.toml", ""),
            ],
        )?;
        let report = trap_backtrace(&path, &[], &TraceOptions::default()).await?;
        assert_eq!(
            report.error_name.as_deref(),
            Some("app.EStart"),
            "{report:?}"
        );
        assert_eq!(
            places(&report, dir.path()),
            ["lib/input.npk:7", "src/app.npk:7", "src/app.npk:13"]
        );
        assert_eq!(report.error_path[0].source.as_deref(), Some("fail EEmpty;"));
        let chain: Vec<&str> = report.frames.iter().map(|f| f.function.as_str()).collect();
        assert_eq!(chain, ["main"]);
        let mut renamed = report;
        renamed.rename_files(|f| f.replace(&dir.path().display().to_string(), ""));
        assert_eq!(
            renamed.error_path[0].file.as_deref(),
            Some("/lib/input.npk")
        );
        Ok(())
    }

    #[tokio::test]
    async fn real_trap_places_methods_generics_and_other_modules() -> Result<(), String> {
        if !tools() {
            return Ok(());
        }
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let main = format!(
            "mod:shapes;
use \"./lib/mathy.npk\".*;

pub struct:Box = {{ int32:v; }};

trait:Div = {{
    func:by = int32(Self:self, int32:d) never fails;
}};

impl:Box:Div = {{
    // Not the declaration: func:by = int32()
    func:by = int32(Box:self, int32:d) never fails {{
        pass raw quotient(self.v, d);
    }};
}};

func:apply<T: Div> = int32(T:x, int32:d) never fails {{
    pass raw x.by(d);
}};

func:main = int32(cstring[]:argv) {{
    Box:b = Box{{ v: 10i32 }};
    exit (raw apply::<Box>(b, (argv.len =>! int32) - 1i32));
}};
{FAILSAFE}"
        );
        let mathy = "mod:mathy;\n\npub func:quotient = int32(int32:a, int32:b) never fails {\n    pass a / b;\n};\n";
        let path = program(
            dir.path(),
            &[("shapes.npk", main.as_str()), ("lib/mathy.npk", mathy)],
        )?;
        let report = trap_backtrace(&path, &[], &TraceOptions::default()).await?;
        let frames: Vec<_> = report
            .frames
            .iter()
            .map(|f| (f.function.as_str(), f.declared_at_line, f.module_line))
            .collect();
        assert_eq!(
            frames,
            [
                ("quotient", None, Some(3)),
                ("Box:Div.by", Some(12), None),
                ("apply<Box>", Some(17), None),
                ("main", Some(21), None),
            ]
        );
        assert_eq!(
            report.frames[0].declared_in_file,
            Some(dir.path().join("lib/mathy.npk").display().to_string())
        );
        Ok(())
    }

    /// A machine fault used to be reported as "lldb could not run the
    /// program". This program writes to address 0 from code it made itself.
    #[tokio::test]
    async fn real_trap_reports_a_machine_fault() -> Result<(), String> {
        if !tools() {
            return Ok(());
        }
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let bytes: String = [198u8, 4, 37, 0, 0, 0, 0, 0, 195]
            .iter()
            .enumerate()
            .map(|(i, b)| format!("    page[{i}i64] = {b}u8;\n"))
            .collect();
        let main = format!(
            "mod:fault;

func:run_it = int64() never fails {{
    wildx uint8->:page = wildx_alloc(16i64) =>! wildx uint8->;
{bytes}    wildx_seal(page);
    int64:r = wildx_call(page, 0i64);
    wildx_free(page);
    pass r;
}};

func:main = int32(cstring[]:_~argv) {{
    int64:r = raw run_it();
    exit (r =>! int32) + 1i32;
}};
{}",
            FAILSAFE.replace(
                "(IntOverflow",
                "(DeadlineExceeded, OutOfBounds, IntOverflow"
            )
        );
        let path = program(dir.path(), &[("fault.npk", main.as_str())])?;
        let report = trap_backtrace(&path, &[], &TraceOptions::default()).await?;
        assert!(report.trapped, "{report:?}");
        assert_eq!(
            report.error_name.as_deref(),
            Some("MachineFault"),
            "{report:?}"
        );
        let signal = report.signal.unwrap_or_default();
        assert!(signal.starts_with("SIGSEGV"), "{signal}");
        assert!(report.error_path.is_empty());
        // The setting that keeps such code out holds here as in Analyze.
        let strict = TraceOptions {
            no_wildx: true,
            ..TraceOptions::default()
        };
        let refused = trap_backtrace(&path, &[], &strict).await;
        assert!(
            matches!(&refused, Err(e) if e.contains("npkc")),
            "{refused:?}"
        );
        Ok(())
    }

    /// The program must get its arguments as given, as it does under Compare:
    /// not through a shell, and not without the blanks and quotes at their
    /// ends, which LLDB takes off a setting. Needs only LLDB: the shell here
    /// is the program, and it writes down what it was given.
    #[tokio::test]
    async fn arguments_reach_the_program_as_given() -> Result<(), String> {
        let Some(lldb) = discover_lldb() else {
            nitpick_testkit::skipped("lldb");
            return Ok(());
        };
        let given = [
            "one",
            "a b",
            "",
            "a\"b",
            "a\\",
            "a\\\\b",
            "\\\"",
            "'",
            "a'b c'd",
            "$HOME",
            "*",
            "~",
            "--",
            "-o",
            "quit",
            "#c",
            "!!",
            "é ü",
            "a;b|c&d",
            ">out",
            "{a,b}",
            " lead",
            "trail ",
            "\\ ",
            "\"\"",
            "''",
            "\"quoted\"",
            "'tis",
            "\"a",
            "  a  b  ",
            "\\n",
            "${frame.pc}",
        ];
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let out = dir.path().join("out");
        let script = format!("printf '[%s]\\n' \"$@\" > {}", out.display());
        let args: Vec<String> = ["-c", &script, "sh"]
            .iter()
            .chain(&given)
            .map(|a| (*a).to_owned())
            .collect();
        let run = tokio::process::Command::new(lldb)
            .args(lldb_batch_args(Path::new("/bin/sh"), &args))
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|e| e.to_string())?;
        let said = String::from_utf8_lossy(&run.stdout);
        let got = std::fs::read_to_string(&out).map_err(|e| format!("{e}: {said}"))?;
        let expected: String = given.iter().map(|a| format!("[{a}]\n")).collect();
        assert_eq!(got, expected);
        assert_eq!(read_stop(&said).exit_status, Some(0));
        Ok(())
    }

    /// Whether some process was started with `mark` among its arguments.
    #[cfg(target_os = "linux")]
    fn runs_with(mark: &str) -> bool {
        std::fs::read_dir("/proc").is_ok_and(|processes| {
            processes.flatten().any(|p| {
                std::fs::read(p.path().join("cmdline"))
                    .is_ok_and(|line| String::from_utf8_lossy(&line).contains(mark))
            })
        })
    }

    /// LLDB puts its server and the program in process groups of their own.
    /// Ending LLDB's group left an endless program running for good.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_trace_that_is_given_up_ends_the_program() -> Result<(), String> {
        if !tools() {
            return Ok(());
        }
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let main = format!(
            "mod:spin;

func:main = int32(cstring[]:_~argv) {{
    int32:n = 1i32;
    while (n > 0i32) unbounded {{
        n = 1i32;
    }}
    exit 0i32;
}};
{}",
            FAILSAFE.replace(
                "        (IntOverflow, DivByZero, DivOverflow) { exit 71i32; },\n",
                ""
            )
        );
        let path = program(dir.path(), &[("spin.npk", main.as_str())])?;
        let mark = format!("traced-{}", dir.path().display());
        let args = [mark.clone()];
        let options = TraceOptions::default();
        let program = format!("\0{mark}\0");
        {
            let trace = trap_backtrace(&path, &args, &options);
            tokio::pin!(trace);
            loop {
                tokio::select! {
                    ended = &mut trace => return Err(format!("{ended:?}")),
                    () = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
                // The program itself: LLDB has the argument in quotes.
                if runs_with(&program) {
                    break;
                }
            }
        }
        for _ in 0..500 {
            if !runs_with(&mark) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Err("something of the trace still runs".to_owned())
    }

    /// LLDB evaluates text between backticks in a program argument as an
    /// expression (`a`1+1`b` reaches the program as `a2b`), and there is no
    /// escape for it. Such an argument is refused before anything is built.
    #[tokio::test]
    async fn trap_refuses_backtick_arguments() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let path = program(dir.path(), &[("trapdemo.npk", TRAPPING)])?;
        let refused =
            trap_backtrace(&path, &["a`1+1`b".to_owned()], &TraceOptions::default()).await;
        assert!(
            matches!(&refused, Err(e) if e.contains("backtick")),
            "{refused:?}"
        );
        Ok(())
    }

    /// LLDB reads its settings line by line, so what follows a line break in
    /// a program argument would run as a debugger command, `platform shell`
    /// included. Such an argument is refused before anything is built.
    #[tokio::test]
    async fn trap_refuses_control_characters_in_arguments() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let path = program(dir.path(), &[("trapdemo.npk", TRAPPING)])?;
        let options = TraceOptions::default();
        for arg in [
            "a\"\nplatform shell true\nversion",
            "a\rversion",
            "a\r\nversion",
            "a\n",
            "\0",
            "a\tb",
            "\u{1b}[0m",
            "\u{7f}",
            "\u{85}",
        ] {
            let refused = trap_backtrace(&path, &["ok".to_owned(), arg.to_owned()], &options).await;
            assert!(
                matches!(&refused, Err(e) if e.contains("control character")),
                "argument {arg:?}: {refused:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn repl_formats_balanced_nonary_and_signed_ints() {
        assert_eq!(crate::repl::to_balanced_nonary(0), "0non");
        assert_eq!(crate::repl::to_balanced_nonary(5), "1Dnon");
        assert_eq!(crate::repl::to_balanced_nonary(-2), "0Bnon");
        assert_eq!(crate::repl::to_balanced_nonary(-10), "0AAnon");
        let s8 = crate::repl::format_value("0xFF", "int8");
        assert!(s8.display_summary.starts_with("-1 "), "{s8:?}");
    }
}
