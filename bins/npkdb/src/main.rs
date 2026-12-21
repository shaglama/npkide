#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::env;
use std::fs;
use std::process::ExitCode;

use nitpick_dap::trap::{trap_backtrace, TrapReport};
use nitpick_dap::{ir_map, launcher, repl};
use serde_json::json;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty()
        || args
            .iter()
            .take_while(|a| a.as_str() != "--")
            .any(|a| a == "--help" || a == "-h")
    {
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
        "--version" | "-V" => {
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
            let digits = hex_val
                .strip_prefix("0x")
                .or_else(|| hex_val.strip_prefix("0X"))
                .unwrap_or(hex_val);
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
            let mut as_json = false;
            for flag in &args[2.min(split)..split] {
                if flag == "--json" {
                    as_json = true;
                } else {
                    eprintln!("unknown --trap option: {flag}");
                    return ExitCode::from(2);
                }
            }
            let program_args = args.get(split + 1..).unwrap_or(&[]);
            // The user's `no-wildx` refusal holds here as it does in Analyze.
            let no_wildx = match nitpick_hir::user_toolchain_config() {
                Ok(toolchain) => toolchain.is_some_and(|t| t.extra_picky_no_wildx),
                Err(error) => {
                    eprintln!("{error}");
                    return ExitCode::from(2);
                }
            };
            let report = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())
                .and_then(|runtime| runtime.block_on(trap_backtrace(path, program_args, no_wildx)));
            match report {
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

fn print_trap_report(path: &str, report: &TrapReport, as_json: bool) {
    if as_json {
        let doc = json!({
            "file": path, "trapped": report.trapped, "exitStatus": report.exit_status, "frames": report.frames,
            "omittedFrames": report.omitted_frames, "outerFrames": report.outer_frames,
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
        .chain(&report.outer_frames)
        .map(|f| f.function.len())
        .max()
        .unwrap_or(0);
    let print = |frame: &nitpick_dap::trap::TrapFrame| {
        let place = match (frame.declared_at_line, &frame.module) {
            (Some(line), _) => format!("{path}:{line}"),
            (None, Some(module)) => format!("module {module}"),
            (None, None) => String::new(),
        };
        println!("  {:width$}  {place}", frame.function);
    };
    report.frames.iter().for_each(print);
    if report.omitted_frames > 0 {
        println!("  ... {} more frames ...", report.omitted_frames);
        report.outer_frames.iter().for_each(print);
    }
    println!("Lines are where each function is declared: npkc emits no debug information yet,");
    println!("so the line inside the function is not known.");
}
