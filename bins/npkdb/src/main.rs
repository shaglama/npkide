#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::env;
use std::fs;
use std::process::ExitCode;

use nitpick_dap::{ir_map, launcher, repl};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("npkdb {VERSION} — Nitpick DAP & IR trap debugger helper");
        println!("  npkdb --version");
        println!("  npkdb --check-lldb-dap");
        println!("  npkdb --map-ir <file.ll>");
        println!("  npkdb --format-value <hex> <type>");
        return ExitCode::SUCCESS;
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
            let v = repl::format_value(hex_val, ty);
            println!("{}", v.display_summary);
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("unknown argument: {other}");
            ExitCode::from(2)
        }
    }
}
