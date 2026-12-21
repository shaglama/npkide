//! The call chain at a trap, read from a batch `lldb` run.
//!
//! `npkc` emits no debug information yet, so a debugger cannot show source
//! lines or variables. It can still stop where the runtime raises a trap and
//! name the functions on the stack, which answers the first question after a
//! failsafe exit: which call got us here.

use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};

use std::process::Stdio;
use std::time::Duration;

use nitpick_diffopt::DiffOptRunnerService;
use nitpick_syntax::{declared_func_name, parse_syntax_tree, LineIndex, SyntaxKind};
use serde::Serialize;

/// The runtime raises every trap through this function, before `failsafe` runs.
pub const TRAP_SYMBOL: &str = "npk_trap";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrapFrame {
    /// The symbol as the linker has it, such as `npk.app.read_header`.
    pub symbol: String,
    /// The module the function belongs to; `None` for `main`.
    pub module: Option<String>,
    /// The Nitpick function, such as `read_header`.
    pub function: String,
    /// One-based declaration line, only for functions of the entry file.
    /// This is not the location of the trapping instruction.
    pub declared_at_line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrapReport {
    /// Whether the program reached a trap at all.
    pub trapped: bool,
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

/// Innermost frames kept from a very deep stack: where the trap happened.
pub const MAX_INNER_FRAMES: usize = 128;
/// Outermost frames kept from a very deep stack: how the program got going.
pub const MAX_OUTER_FRAMES: usize = 16;

pub fn discover_lldb() -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    ["lldb-20", "lldb"].iter().find_map(|bin| {
        env::split_paths(&path_var)
            .map(|dir| dir.join(bin))
            .find(|candidate| candidate.is_file())
    })
}

/// Arguments for an `lldb` run that stops at the first trap, prints the stack
/// and ends the program.
pub fn lldb_batch_args(program: &Path, program_args: &[String]) -> Vec<String> {
    let mut args: Vec<String> = ["--batch", "--no-lldbinit"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    for command in [
        format!("breakpoint set --name {TRAP_SYMBOL}"),
        format!(
            "breakpoint set --name {}",
            crate::ir_map::failsafe_trap_breakpoint_symbol()
        ),
        // Keep the program's own output out of the LLDB transcript. This
        // prevents both bogus stop messages and unbounded program output.
        "settings set target.disable-stdio true".to_owned(),
        "run".to_owned(),
        "bt".to_owned(),
        "kill".to_owned(),
    ] {
        args.push("-o".to_owned());
        args.push(command);
    }
    args.push("--".to_owned());
    args.push(program.display().to_string());
    args.extend(program_args.iter().cloned());
    args
}

/// A frame of the runtime or the C library rather than of the user's program.
fn is_runtime_symbol(symbol: &str) -> bool {
    symbol.starts_with("npk_") || symbol.starts_with("__") || symbol == "_start"
}

/// Reads what `lldb` printed for the commands of [`lldb_batch_args`].
pub fn parse_lldb_backtrace(output: &str) -> TrapReport {
    // Before `run`, LLDB echoes every program argument. A string such as
    // "stop reason = breakpoint" in argv is not a stop from the debugger.
    let output = output
        .split_once("(lldb) run\n")
        .map_or(output, |(_, run)| run);
    let trapped = output.lines().any(|line| {
        line.trim_start_matches([' ', '*']).starts_with("thread #")
            && line.contains("stop reason = breakpoint")
    });
    // The stop message repeats frame 0; the stack proper follows the `bt` command.
    let stack = output.rfind("(lldb) bt").map_or(output, |at| &output[at..]);
    let mut frames = Vec::new();
    for line in stack.lines().filter(|_| trapped) {
        let Some(rest) = line.split_once("frame #").map(|(_, rest)| rest) else {
            continue;
        };
        // `4: 0x0000000000202e46 prog`npk.app.third + 70`
        let Some(symbol) = rest.split_once('`').map(|(_, after)| after) else {
            continue;
        };
        let symbol = symbol
            .split(" + ")
            .next()
            .and_then(|s| s.split(" at ").next())
            .unwrap_or("")
            .trim();
        if symbol.is_empty() || is_runtime_symbol(symbol) {
            continue;
        }
        let (module, function) = match symbol.strip_prefix("npk.").and_then(|s| s.rsplit_once('.'))
        {
            Some((module, function)) => (Some(module.to_owned()), function.to_owned()),
            None => (None, symbol.to_owned()),
        };
        frames.push(TrapFrame {
            symbol: symbol.to_owned(),
            function,
            module,
            declared_at_line: None,
        });
    }
    let exit_status = output
        .lines()
        .filter(|l| !trapped && !l.contains("killed"))
        .find_map(|l| {
            let (pid, rest) = l
                .trim_start()
                .strip_prefix("Process ")?
                .split_once(" exited with status = ")?;
            pid.parse::<u32>().ok()?;
            rest.split_whitespace().next()?.parse().ok()
        });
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
    TrapReport {
        trapped,
        frames,
        omitted_frames,
        outer_frames,
        exit_status,
    }
}

/// How long the program may run under the debugger before it is stopped.
const TRAP_RUN_LIMIT: Duration = Duration::from_secs(60);

/// Builds `path` without optimisation, runs it under `lldb` until the first
/// trap and returns the functions on the stack there.
///
/// This executes native code with the current user's permissions. Validate
/// the entry path before passing it across a workspace boundary.
pub async fn trap_backtrace(path: &str, program_args: &[String]) -> Result<TrapReport, String> {
    if !Path::new(path).is_file() {
        return Err(format!("{path} is not a file"));
    }
    let lldb = discover_lldb()
        .ok_or("lldb not found on PATH (install LLDB 20; `nitpickd --doctor` lists the tools)")?;
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    // Use the source that was present before compilation and execution.
    let source = tokio::fs::read_to_string(path)
        .await
        .map_err(|e| format!("failed to read {path}: {e}"))?;
    let binary = DiffOptRunnerService::new()
        .build_unoptimised(path, dir.path())
        .await
        .map_err(|e| e.to_string())?;
    let run = tokio::process::Command::new(&lldb)
        .args(lldb_batch_args(&binary, program_args))
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let output = tokio::time::timeout(TRAP_RUN_LIMIT, run)
        .await
        .map_err(|_| {
            format!(
                "the program did not trap or exit within {}s under lldb",
                TRAP_RUN_LIMIT.as_secs()
            )
        })?
        .map_err(|e| format!("failed to run {}: {e}", lldb.display()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut report = parse_lldb_backtrace(&text);
    if !report.trapped && report.exit_status.is_none() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "lldb could not run the program: {}",
            said.lines()
                .chain(text.lines())
                .last()
                .unwrap_or("no output")
        ));
    }
    locate_frames(Path::new(path), &source, &mut report);
    Ok(report)
}

fn locate_frames(path: &Path, source: &str, report: &mut TrapReport) {
    let declared = function_lines(source);
    let module = path.file_stem().and_then(|s| s.to_str());
    for frame in report.frames.iter_mut().chain(&mut report.outer_frames) {
        if frame
            .module
            .as_deref()
            .is_none_or(|name| Some(name) == module)
        {
            frame.declared_at_line = declared.get(&frame.function).copied();
        }
    }
}

/// The line each function of `source` is declared on.
fn function_lines(source: &str) -> BTreeMap<String, u32> {
    let lines = LineIndex::new(source);
    parse_syntax_tree(source)
        .children()
        .filter(|node| node.kind() == SyntaxKind::FuncDecl)
        .filter_map(|node| {
            let name = declared_func_name(&node.text().to_string())?;
            Some((name, lines.line(usize::from(node.text_range().start()))))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAPPED: &str = "(lldb) target create \"./trap\"\nCurrent executable set to '/tmp/trap/trap' (x86_64).\n(lldb) breakpoint set --name npk_trap\nBreakpoint 1: where = trap`npk_trap, address = 0x0000000000206d30\n(lldb) run\nProcess 17285 launched: '/tmp/trap/trap' (x86_64)\nProcess 17285 stopped\n* thread #1, name = 'trap', stop reason = breakpoint 1.1\n    frame #0: 0x0000000000206d30 trap`npk_trap\n(lldb) bt\n* thread #1, name = 'trap', stop reason = breakpoint 1.1\n  * frame #0: 0x0000000000206d30 trap`npk_trap\n    frame #1: 0x0000000000202e46 trap`npk.trap.third + 70\n    frame #2: 0x0000000000202ede trap`npk.trap.second + 46\n    frame #3: 0x0000000000202fa7 trap`main + 103\n    frame #4: 0x0000000000203a64 trap`npk_start_main + 20\n    frame #5: 0x00000000002035c2 trap`npk_switch_stack + 7\n(lldb) kill\nProcess 17285 exited with status = 9 (0x00000009) killed\n";

    #[test]
    fn reads_the_users_frames_innermost_first() {
        let report = parse_lldb_backtrace(TRAPPED);
        assert!(report.trapped);
        assert_eq!(report.exit_status, None);
        let chain: Vec<(Option<&str>, &str)> = report
            .frames
            .iter()
            .map(|f| (f.module.as_deref(), f.function.as_str()))
            .collect();
        assert_eq!(
            chain,
            [
                (Some("trap"), "third"),
                (Some("trap"), "second"),
                (None, "main")
            ]
        );
    }

    #[test]
    fn a_very_deep_stack_keeps_both_ends_and_counts_the_middle() {
        let frame = |n: usize, symbol: &str| {
            format!("    frame #{n}: 0x0000000000202e46 prog`{symbol} + 70\n")
        };
        let stack = |depth: usize| {
            let mut out =
                String::from("(lldb) run\n* thread #1, stop reason = breakpoint 1.1\n(lldb) bt\n");
            out.push_str(&frame(0, "npk_trap"));
            for n in 0..depth {
                out.push_str(&frame(n + 1, "npk.app.descend"));
            }
            out.push_str(&frame(depth + 1, "npk.app.start"));
            out.push_str(&frame(depth + 2, "main"));
            out
        };
        // Runaway recursion: 40,000 calls of one function.
        let deep = parse_lldb_backtrace(&stack(40_000));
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
        let whole = parse_lldb_backtrace(&stack(MAX_INNER_FRAMES + MAX_OUTER_FRAMES - 2));
        assert_eq!(whole.frames.len(), MAX_INNER_FRAMES + MAX_OUTER_FRAMES);
        assert_eq!((whole.omitted_frames, whole.outer_frames.len()), (0, 0));
        // The declaration lines reach the outer frames too.
        let mut located = parse_lldb_backtrace(&stack(500));
        locate_frames(
            Path::new("/ws/app.npk"),
            "mod:app;\nfunc:start = int32() { pass 0i32; };\nfunc:descend = int32() { pass 0i32; };\n",
            &mut located,
        );
        assert_eq!(located.frames[0].declared_at_line, Some(3));
        let start = located.outer_frames.iter().find(|f| f.function == "start");
        assert_eq!(start.and_then(|f| f.declared_at_line), Some(2));
    }

    #[test]
    fn a_clean_run_reports_its_exit_status_and_no_frames() {
        let clean = "(lldb) run\nProcess 9 launched: '/tmp/ok' (x86_64)\nProcess 9 exited with status = 3 (0x00000003)\n(lldb) bt\nerror: invalid process\n(lldb) kill\nerror: Process must be launched.\n";
        let report = parse_lldb_backtrace(clean);
        assert!(!report.trapped);
        assert!(report.frames.is_empty());
        assert_eq!(report.exit_status, Some(3));
    }

    #[test]
    fn echoed_program_arguments_cannot_claim_a_trap_or_exit_status() {
        let output = "(lldb) settings set -- target.run-args \"stop reason = breakpoint, exited with status = 88 \"\n(lldb) run\nProcess 9 exited with status = 101 (0x00000065)\n";
        let report = parse_lldb_backtrace(output);
        assert!(!report.trapped);
        assert_eq!(report.exit_status, Some(101));
    }

    #[test]
    fn batch_arguments_end_with_the_program_and_its_arguments() {
        let args = lldb_batch_args(Path::new("/tmp/prog"), &["one".to_owned()]);
        assert!(args
            .windows(2)
            .any(|w| w == ["-o", "breakpoint set --name npk_trap"]));
        assert_eq!(args[args.len() - 3..], ["--", "/tmp/prog", "one"]);
    }

    const TRAPPING: &str = include_str!("../../../packaging/onboarding/trapdemo.npk");

    #[test]
    fn only_entry_frames_get_declaration_lines() -> Result<(), serde_json::Error> {
        let mut report = parse_lldb_backtrace(TRAPPED);
        report.frames[1].module = Some("helper".to_owned());
        locate_frames(Path::new("trap.npk"), TRAPPING, &mut report);
        let doc = serde_json::to_value(&report)?;
        assert_eq!(doc["frames"][0]["declaredAtLine"], 3);
        assert!(doc["frames"][1]["declaredAtLine"].is_null());
        assert_eq!(doc["frames"][2]["declaredAtLine"], 12);
        Ok(())
    }

    #[test]
    fn finds_where_each_function_is_declared() {
        let lines = function_lines(TRAPPING);
        assert_eq!(lines.get("third"), Some(&3));
        assert_eq!(lines.get("second"), Some(&7));
        assert_eq!(lines.get("main"), Some(&12));
        assert_eq!(lines.get("failsafe"), Some(&18));
    }

    /// Needs npkc, LLVM and lldb; skipped where any is missing.
    #[tokio::test]
    async fn real_trap_reports_the_call_chain() -> Result<(), String> {
        let on_path = |tool: &str| {
            env::var_os("PATH")
                .is_some_and(|p| env::split_paths(&p).any(|d| d.join(tool).is_file()))
        };
        let compiler =
            on_path("npkc") || env::var_os("NPKC").is_some_and(|p| Path::new(&p).is_file());
        if !compiler
            || nitpick_diffopt::discover_runtime().is_none()
            || !["llc", "ld.lld"].iter().all(|t| on_path(t))
            || discover_lldb().is_none()
        {
            return Ok(());
        }
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let file = dir.path().join("trapdemo.npk");
        std::fs::write(&file, TRAPPING).map_err(|e| e.to_string())?;
        let path = file.display().to_string();
        let report = trap_backtrace(&path, &[]).await?;
        assert!(report.trapped, "{report:?}");
        let chain: Vec<&str> = report.frames.iter().map(|f| f.function.as_str()).collect();
        assert_eq!(chain, ["third", "second", "main"]);
        let lines: Vec<_> = report.frames.iter().map(|f| f.declared_at_line).collect();
        assert_eq!(lines, [Some(3), Some(7), Some(12)]);
        let clean = trap_backtrace(
            &path,
            &["stop reason = breakpoint, exited with status = 88 ".to_owned()],
        )
        .await?;
        assert!(!clean.trapped);
        assert_eq!(clean.exit_status, Some(101));
        assert!(clean.frames.is_empty());
        Ok(())
    }
}
