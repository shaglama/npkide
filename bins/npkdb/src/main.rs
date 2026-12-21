#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::Path;
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use nitpick_dap::trap::{discover_lldb, lldb_batch_args, parse_lldb_backtrace, TrapReport};
use nitpick_dap::{ir_map, launcher, repl};
use nitpick_diffopt::DiffOptRunnerService;
use nitpick_syntax::{declared_func_name, parse_syntax_tree, LineIndex, SyntaxKind};
use serde_json::json;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("npkdb {VERSION} — Nitpick DAP & IR trap debugger helper");
        println!("  npkdb --version");
        println!("  npkdb --check-lldb-dap");
        println!("  npkdb --map-ir <file.ll>");
        println!("  npkdb --format-value <hex> <type>");
        println!("  npkdb --trap <file.npk> [--json] [-- <program arguments>]");
        println!("      Build the program, run it under lldb and print the call chain at the");
        println!("      first trap. Runs the program: use it on code you trust.");
        return ExitCode::SUCCESS;
    }
    // The user's own [toolchain] paths, applied before any thread starts.
    for note in nitpick_hir::apply_user_toolchain() {
        eprintln!("npkdb: {note}");
    }
    match args[0].as_str() {
        "--version" => {
            println!("npkdb {VERSION}");
            ExitCode::SUCCESS
        }
        "--check-lldb-dap" => match launcher::discover_lldb_dap() {
            Some(p) => {
                println!("{}", p.display());
                ExitCode::SUCCESS
            }
            None => {
                eprintln!("lldb-dap not found");
                ExitCode::FAILURE
            }
        },
        "--map-ir" => {
            let Some(path) = args.get(1) else {
                eprintln!("missing <file.ll>");
                return ExitCode::from(2);
            };
            match fs::read_to_string(path) {
                Ok(text) => {
                    let map = ir_map::map_ll_functions(&text);
                    println!("{}", serde_json::to_string_pretty(&map).unwrap_or_default());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("failed to read {path}: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "--format-value" => {
            let (Some(hex_val), Some(ty)) = (args.get(1), args.get(2)) else {
                eprintln!("usage: npkdb --format-value <hex> <type>");
                return ExitCode::from(2);
            };
            let digits = hex_val.trim_start_matches("0x");
            if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_hexdigit() || c == '_') {
                eprintln!("`{hex_val}` is not a hexadecimal value");
                return ExitCode::from(2);
            }
            if digits.chars().filter(|c| *c != '_').count() > 16 {
                eprintln!("`{hex_val}` is wider than 64 bits");
                return ExitCode::from(2);
            }
            let v = repl::format_value(hex_val, ty);
            println!("{}", v.display_summary);
            ExitCode::SUCCESS
        }
        "--trap" => {
            let Some(path) = args.get(1).filter(|a| !a.starts_with("--")) else {
                eprintln!("usage: npkdb --trap <file.npk> [--json] [-- <program arguments>]");
                return ExitCode::from(2);
            };
            let split = args.iter().position(|a| a == "--").unwrap_or(args.len());
            let as_json = args[2.min(split)..split].iter().any(|a| a == "--json");
            let program_args = args.get(split + 1..).unwrap_or(&[]);
            match trap_backtrace(path, program_args) {
                Ok(report) => {
                    print_trap_report(path, &report, as_json);
                    ExitCode::SUCCESS
                }
                Err(detail) => {
                    eprintln!("{detail}");
                    ExitCode::FAILURE
                }
            }
        }
        other => {
            eprintln!("unknown argument: {other}");
            ExitCode::from(2)
        }
    }
}

/// How long the program may run under the debugger before it is stopped.
const TRAP_RUN_LIMIT: Duration = Duration::from_secs(60);

/// Builds `path` without optimisation, runs it under `lldb` until the first
/// trap and returns the functions on the stack there.
fn trap_backtrace(path: &str, program_args: &[String]) -> Result<TrapReport, String> {
    if !Path::new(path).is_file() {
        return Err(format!("{path} is not a file"));
    }
    let lldb = discover_lldb()
        .ok_or("lldb not found on PATH (install LLDB 20; `nitpickd --doctor` lists the tools)")?;
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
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
        let report = parse_lldb_backtrace(&text);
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
        Ok(report)
    })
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

fn print_trap_report(path: &str, report: &TrapReport, as_json: bool) {
    let source = fs::read_to_string(path).unwrap_or_default();
    let declared = function_lines(&source);
    let module = Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned());
    // A line is known only for functions of the file that was given.
    let line_of = |frame: &nitpick_dap::trap::TrapFrame| {
        (frame.module.is_none() || frame.module == module)
            .then(|| declared.get(&frame.function).copied())
            .flatten()
    };
    if as_json {
        let frames: Vec<_> = report
            .frames
            .iter()
            .map(|f| {
                json!({
                    "symbol": f.symbol, "module": f.module, "function": f.function,
                    "declaredAtLine": line_of(f),
                })
            })
            .collect();
        let doc = json!({
            "file": path, "trapped": report.trapped, "exitStatus": report.exit_status, "frames": frames,
        });
        println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
        return;
    }
    if !report.trapped {
        let status = report
            .exit_status
            .map_or_else(|| "an unknown status".to_owned(), |s| format!("status {s}"));
        println!("{path} ran to the end without a trap and exited with {status}.");
        return;
    }
    println!("{path} trapped. The call chain, innermost first:");
    let width = report
        .frames
        .iter()
        .map(|f| f.function.len())
        .max()
        .unwrap_or(0);
    for frame in &report.frames {
        let place = match (line_of(frame), &frame.module) {
            (Some(line), _) => format!("{path}:{line}"),
            (None, Some(module)) => format!("module {module}"),
            (None, None) => String::new(),
        };
        println!("  {:width$}  {place}", frame.function);
    }
    println!("Lines are where each function is declared: npkc emits no debug information yet,");
    println!("so the line inside the function is not known.");
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAPPING: &str = "mod:trapdemo;\n\nfunc:third = int32(int32:d) {\n    pass 100i32 / d;\n};\n\nfunc:second = int32(int32:d) {\n    int32:r = relay third(d);\n    pass r + 1i32;\n};\n\nfunc:main = int32(cstring[]:argv) {\n    int32:zero = (argv.len =>! int32) - 1i32;\n    int32:r = second(zero) ?| 0i32;\n    exit r;\n};\n\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (Unreachable)    { exit 95i32; },\n        (HeapOom)        { exit 92i32; },\n        (HeapBadRequest) { exit 91i32; },\n        (WildLeak)       { exit 96i32; },\n        (StackExhausted) { exit 97i32; },\n        (MachineFault)   { exit 98i32; },\n        (IntOverflow)    { exit 93i32; },\n        (DivByZero)      { exit 8i32; },\n        (DivOverflow)    { exit 9i32; },\n        (*)              { exit 99i32; }\n    }\n    exit 99i32;\n};\n";

    #[test]
    fn finds_where_each_function_is_declared() {
        let lines = function_lines(TRAPPING);
        assert_eq!(lines.get("third"), Some(&3));
        assert_eq!(lines.get("second"), Some(&7));
        assert_eq!(lines.get("main"), Some(&12));
        assert_eq!(lines.get("failsafe"), Some(&18));
    }

    /// Needs npkc, LLVM and lldb; skipped where any is missing.
    #[test]
    fn real_trap_reports_the_call_chain() -> Result<(), String> {
        let on_path = |tool: &str| {
            env::var_os("PATH")
                .is_some_and(|p| env::split_paths(&p).any(|d| d.join(tool).is_file()))
        };
        if !["npkc", "llc", "ld.lld"].iter().all(|t| on_path(t)) || discover_lldb().is_none() {
            return Ok(());
        }
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let file = dir.path().join("trapdemo.npk");
        fs::write(&file, TRAPPING).map_err(|e| e.to_string())?;
        let report = trap_backtrace(&file.display().to_string(), &[])?;
        assert!(report.trapped, "{report:?}");
        let chain: Vec<&str> = report.frames.iter().map(|f| f.function.as_str()).collect();
        assert_eq!(chain, ["third", "second", "main"]);
        Ok(())
    }
}
