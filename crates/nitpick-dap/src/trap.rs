//! The call chain at a trap, read from a batch `lldb` run.
//!
//! `npkc` emits no debug information yet, so a debugger cannot show source
//! lines or variables. It can still stop where the runtime raises a trap and
//! name the functions on the stack, which answers the first question after a
//! failsafe exit: which call got us here.

use std::env;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// The runtime raises every trap through this function, before `failsafe` runs.
pub const TRAP_SYMBOL: &str = "npk_trap";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrapFrame {
    /// The symbol as the linker has it, such as `npk.app.read_header`.
    pub symbol: String,
    /// The Nitpick function, such as `read_header`.
    pub function: String,
    /// The module the function belongs to; `None` for `main`.
    pub module: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrapReport {
    /// Whether the program reached a trap at all.
    pub trapped: bool,
    /// The program's own functions on the stack, innermost first.
    pub frames: Vec<TrapFrame>,
    /// The exit status when the program ended without trapping.
    pub exit_status: Option<i32>,
}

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
    let trapped = output.contains("stop reason = breakpoint");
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
        });
    }
    let exit_status = output
        .lines()
        .filter(|l| l.contains("exited with status = ") && !l.contains("killed"))
        .find_map(|l| {
            l.split("exited with status = ")
                .nth(1)?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        });
    TrapReport {
        trapped,
        frames,
        exit_status,
    }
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
    fn a_clean_run_reports_its_exit_status_and_no_frames() {
        let clean = "(lldb) run\nProcess 9 launched: '/tmp/ok' (x86_64)\nProcess 9 exited with status = 3 (0x00000003)\n(lldb) bt\nerror: invalid process\n(lldb) kill\nerror: Process must be launched.\n";
        let report = parse_lldb_backtrace(clean);
        assert!(!report.trapped);
        assert!(report.frames.is_empty());
        assert_eq!(report.exit_status, Some(3));
    }

    #[test]
    fn batch_arguments_end_with_the_program_and_its_arguments() {
        let args = lldb_batch_args(Path::new("/tmp/prog"), &["one".to_owned()]);
        assert!(args
            .windows(2)
            .any(|w| w == ["-o", "breakpoint set --name npk_trap"]));
        assert_eq!(args[args.len() - 3..], ["--", "/tmp/prog", "one"]);
    }
}
