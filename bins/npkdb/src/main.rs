#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::env;
use std::fs;
use std::process::ExitCode;

use nitpick_dap::trap::{trap_backtrace, TraceOptions, TrapFrame, TrapReport};
use nitpick_dap::{ir_map, launcher, repl};
use tokio::signal::unix::{signal, SignalKind};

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
        println!("      Build the program, run it under lldb and print the error, the line that");
        println!("      raised it and the call chain at the first trap. Runs the program: use it");
        println!("      on code you trust.");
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
            let hex_digits = digits.chars().filter(|c| *c != '_').count();
            if hex_digits == 0 || !digits.chars().all(|c| c.is_ascii_hexdigit() || c == '_') {
                eprintln!("`{hex_val}` is not a hexadecimal value");
                return ExitCode::from(2);
            }
            if hex_digits > 16 {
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
            let options = TraceOptions {
                no_wildx,
                folder: None,
            };
            let outcome = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())
                .and_then(|runtime| {
                    runtime.block_on(trace_unless_stopped(path, program_args, &options))
                });
            match outcome {
                Ok(Outcome::Done(report)) => {
                    print_trap_report(path, &report, as_json);
                    ExitCode::SUCCESS
                }
                Ok(Outcome::Stopped(signal)) => ExitCode::from(128 + signal),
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

enum Outcome {
    Done(TrapReport),
    Stopped(u8),
}

/// The debugger and the program under it are in process groups of their own,
/// so Ctrl-C reaches neither. Leaving the trace ends them both.
async fn trace_unless_stopped(
    path: &str,
    program_args: &[String],
    options: &TraceOptions,
) -> Result<Outcome, String> {
    let caught = |kind| signal(kind).map_err(|e| format!("cannot catch stop signals: {e}"));
    let mut interrupt = caught(SignalKind::interrupt())?;
    let mut terminate = caught(SignalKind::terminate())?;
    let mut hangup = caught(SignalKind::hangup())?;
    tokio::select! {
        report = trap_backtrace(path, program_args, options) => report.map(Outcome::Done),
        _ = interrupt.recv() => Ok(Outcome::Stopped(2)),
        _ = terminate.recv() => Ok(Outcome::Stopped(15)),
        _ = hangup.recv() => Ok(Outcome::Stopped(1)),
    }
}

fn print_trap_report(path: &str, report: &TrapReport, as_json: bool) {
    if as_json {
        let mut doc = serde_json::to_value(report).unwrap_or_default();
        doc["file"] = path.into();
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
    let error = match (&report.error_name, report.error_code) {
        (Some(name), _) => format!(" with {name}"),
        (None, Some(number)) => format!(" with error number {number}"),
        (None, None) => String::new(),
    };
    let signal = report
        .signal
        .as_ref()
        .map(|signal| format!(" ({signal})"))
        .unwrap_or_default();
    println!("{path} trapped{error}{signal}.");
    let steps: Vec<(String, &str)> = report
        .error_path
        .iter()
        .map(|step| {
            let file = step.file.as_ref().unwrap_or(&step.module);
            let source = step.source.as_deref().unwrap_or_default();
            (format!("{file}:{}", step.line), source)
        })
        .collect();
    if let [(at, source)] = steps.as_slice() {
        println!("Raised at {at}: {source}");
    } else if !steps.is_empty() {
        println!("The lines the failure went through, first to last:");
        let width = steps.iter().map(|(at, _)| at.len()).max().unwrap_or(0);
        for (at, source) in &steps {
            println!("{}", format!("  {at:width$}  {source}").trim_end());
        }
    }
    if report.omitted_steps > 0 {
        println!("  ... {} more lines ...", report.omitted_steps);
    }
    let frames = || report.frames.iter().chain(&report.outer_frames);
    let Some(width) = frames().map(|f| f.function.len()).max() else {
        println!("The debugger found no function of the program on the stack.");
        return;
    };
    println!("The call chain, innermost first, with the line each function is declared on:");
    let print = |frame: &TrapFrame| {
        let place = match (
            frame.declared_at_line,
            &frame.declared_in_file,
            frame.module_line,
        ) {
            (Some(line), _, _) => format!("{path}:{line}"),
            (None, Some(file), Some(line)) => format!("{file}:{line}"),
            _ => frame
                .module
                .as_ref()
                .map(|module| format!("module {module}"))
                .unwrap_or_default(),
        };
        println!(
            "{}",
            format!("  {:width$}  {place}", frame.function).trim_end()
        );
    };
    report.frames.iter().for_each(print);
    if report.omitted_frames > 0 {
        println!("  ... {} more frames ...", report.omitted_frames);
        report.outer_frames.iter().for_each(print);
    }
}
