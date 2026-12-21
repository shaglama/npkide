#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::env;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use nitpick_mcp::{
    build_router, generate_ephemeral_token_hex, remove_session_and_token_files,
    validate_loopback_bind, write_session_and_token_files, AppState,
};
use serde::Serialize;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolProbe {
    name: &'static str,
    required: bool,
    found: bool,
    working: bool,
    path: Option<String>,
    version: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DoctorReport {
    nitpickd_version: &'static str,
    protocol_version: &'static str,
    all_required_ok: bool,
    tools: Vec<ToolProbe>,
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn find_on_path(binary: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Runs a version probe with a deadline: one hung tool must not hang the
/// whole doctor report.
fn probe_version(path: &Path, args: &[&str]) -> (bool, Option<String>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let owned_path = path.to_owned();
    let owned_args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    std::thread::spawn(move || {
        let _ = tx.send(Command::new(owned_path).args(owned_args).output());
    });
    let Ok(Ok(output)) = rx.recv_timeout(std::time::Duration::from_secs(5)) else {
        return (false, Some("probe timed out after 5s".to_owned()));
    };
    let ok = output.status.success();
    let combined = if !output.stdout.is_empty() {
        output.stdout
    } else {
        output.stderr
    };
    let text = String::from_utf8_lossy(&combined);
    // `llc --version` starts with a banner; the version is the line that names it.
    let line = text
        .lines()
        .find(|l| l.contains("version"))
        .or_else(|| text.lines().find(|l| !l.trim().is_empty()))
        .map(|s| s.trim().to_owned());
    let tool = path.file_name().map(|n| n.to_string_lossy().into_owned());
    if matches!(tool.as_deref(), Some("llc" | "opt")) {
        if let Some(why) = tool
            .as_deref()
            .and_then(|t| nitpick_diffopt::llvm_too_old(t, &text))
        {
            return (false, Some(why));
        }
    }
    (ok, line)
}

fn probe_tool(
    name: &'static str,
    required: bool,
    env_override: Option<&str>,
    fallback_paths: &[&str],
    path_names: &[&str],
    version_args: &[&str],
) -> ToolProbe {
    let mut found_path: Option<PathBuf> = None;
    if let Some(env_key) = env_override {
        if let Some(val) = env::var_os(env_key) {
            let p = PathBuf::from(val);
            if p.is_file() {
                found_path = Some(p);
            }
        }
    }
    if found_path.is_none() {
        for fb in fallback_paths {
            let p = Path::new(fb);
            if p.is_file() {
                found_path = Some(p.to_path_buf());
                break;
            }
        }
    }
    if found_path.is_none() {
        for bin in path_names {
            if let Some(p) = find_on_path(bin) {
                found_path = Some(p);
                break;
            }
        }
    }

    let (found, working, path_str, version) = match found_path {
        Some(p) => {
            if version_args.is_empty() {
                // No safe no-op invocation is known for this tool; the
                // executable bit is the least a "working" claim can mean.
                let runnable = is_executable(&p);
                (
                    true,
                    runnable,
                    Some(p.display().to_string()),
                    (!runnable).then(|| "found but not executable".to_owned()),
                )
            } else {
                let (ok, ver) = probe_version(&p, version_args);
                (true, ok, Some(p.display().to_string()), ver)
            }
        }
        None => (false, false, None, None),
    };

    ToolProbe {
        name,
        required,
        found,
        working,
        path: path_str,
        version,
    }
}

fn build_doctor_report() -> DoctorReport {
    let runtime = nitpick_diffopt::discover_runtime();
    let tools = vec![
        ToolProbe {
            name: "npkrt.o",
            required: true,
            found: runtime.is_some(),
            working: runtime.is_some(),
            path: runtime.map(|p| p.display().to_string()),
            version: None,
        },
        probe_tool("npkc", true, Some("NPKC"), &[], &["npkc"], &[]),
        probe_tool(
            "npkg/builder",
            false,
            Some("NPKG"),
            &[],
            &["npkg", "builder"],
            &[],
        ),
        probe_tool("llc", true, None, &[], &["llc"], &["--version"]),
        probe_tool("opt", true, None, &[], &["opt"], &["--version"]),
        probe_tool("ld.lld", true, None, &[], &["ld.lld"], &["--version"]),
        probe_tool(
            "lldb-dap",
            false,
            None,
            &["/usr/bin/lldb-dap-20"],
            &["lldb-dap-20", "lldb-dap"],
            &[],
        ),
        probe_tool("z3", false, Some("Z3"), &[], &["z3"], &["--version"]),
        probe_tool(
            "ikos-analyzer",
            false,
            None,
            &["/usr/local/bin/ikos-analyzer"],
            &["ikos-analyzer"],
            &["--version"],
        ),
        probe_tool("ollama", false, None, &[], &["ollama"], &["--version"]),
    ];
    let all_required_ok = tools.iter().filter(|t| t.required).all(|t| t.working);
    DoctorReport {
        nitpickd_version: VERSION,
        protocol_version: nitpick_proto::constants::MCP_VERSION_2026_07_28,
        all_required_ok,
        tools,
    }
}

fn print_help() {
    println!("nitpickd {VERSION} — Unified Nitpick LSP/MCP daemon & Workbench API host");
    println!();
    println!("USAGE:");
    println!("  nitpickd --version");
    println!("  nitpickd --doctor [--json]");
    println!("  nitpickd --lsp");
    println!("  nitpickd --mcp [--port N] [--workspace PATH]");
    println!("  nitpickd --serve-ui [--port N] [--workspace PATH] [--ui-dist PATH]");
    println!("  nitpickd --help");
}

fn http_options(args: &[String]) -> Result<(PathBuf, u16, Option<PathBuf>), String> {
    let mut workspace = None;
    let mut port = None;
    let mut dist = None;
    let mut serve_ui = None;
    let mut args = args.iter().map(String::as_str);
    while let Some(flag) = args.next() {
        if matches!(flag, "--mcp" | "--headless" | "--serve-ui") {
            if serve_ui.replace(flag == "--serve-ui").is_some() {
                return Err("choose one server mode".to_owned());
            }
            continue;
        }
        let slot = match flag {
            "--workspace" => &mut workspace,
            "--port" => &mut port,
            "--ui-dist" => &mut dist,
            _ => return Err(format!("unknown server option: {flag}")),
        };
        if slot.is_some() {
            return Err(format!("duplicate option: {flag}"));
        }
        let value = args
            .next()
            .filter(|s| !s.is_empty() && !s.starts_with("--"))
            .ok_or_else(|| format!("missing value for {flag}"))?;
        *slot = Some(value);
    }
    if dist.is_some() && serve_ui != Some(true) {
        return Err("--ui-dist requires --serve-ui".to_owned());
    }
    let port = port
        .unwrap_or("0")
        .parse::<u16>()
        .map_err(|_| "invalid --port value")?;
    let ui =
        (serve_ui == Some(true)).then(|| PathBuf::from(dist.unwrap_or("apps/nitpick-ide/dist")));
    Ok((PathBuf::from(workspace.unwrap_or(".")), port, ui))
}

async fn run_http_server(
    workspace: PathBuf,
    port: u16,
    ui_dist: Option<PathBuf>,
) -> Result<(), String> {
    let workspace = workspace
        .canonicalize()
        .map_err(|e| format!("cannot open workspace {}: {e}", workspace.display()))?;
    if !workspace.is_dir() {
        return Err("workspace must be a directory".to_owned());
    }
    if let Some(dist) = &ui_dist {
        if !dist.join("index.html").is_file() {
            return Err(format!("missing UI bundle at {}", dist.display()));
        }
    }
    let bind_ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
    validate_loopback_bind(bind_ip).map_err(|e| e.to_string())?;
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(bind_ip, port))
        .await
        .map_err(|e| format!("failed to bind 127.0.0.1:{port}: {e}"))?;
    let local_addr = listener.local_addr().map_err(|e| e.to_string())?;
    let endpoint = format!("http://{local_addr}/mcp");
    let token = generate_ephemeral_token_hex().map_err(|e| e.to_string())?;
    // Build the state before publishing the session: a failed build must not
    // leave a live token and an endpoint pointing at a dead listener.
    let state = AppState::build(workspace.clone(), token.clone(), ui_dist)?;
    let (session_path, token_path) =
        write_session_and_token_files(&workspace, &endpoint, &token).map_err(|e| e.to_string())?;
    let router = build_router(state);

    println!("nitpickd {VERSION} listening on http://{local_addr}");
    println!("  MCP endpoint : {endpoint}");
    println!("  Session file : {}", session_path.display());
    let served = axum::serve(listener, router)
        .with_graceful_shutdown(stop_requested())
        .await
        .map_err(|e| e.to_string());
    // A stopped server leaves no endpoint or token behind for a client to trip over.
    remove_session_and_token_files(&workspace, &endpoint, &session_path, &token_path);
    served
}

/// Resolves on Ctrl-C or a terminate signal.
async fn stop_requested() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("nitpickd {VERSION}");
        return ExitCode::SUCCESS;
    }
    // The user's own [toolchain] paths, applied before any thread starts.
    for note in nitpick_mcp::apply_user_toolchain() {
        eprintln!("nitpickd: {note}");
    }
    if args.iter().any(|a| a == "--doctor") {
        let report = build_doctor_report();
        if args.iter().any(|a| a == "--json") {
            match serde_json::to_string_pretty(&report) {
                Ok(json) => println!("{json}"),
                Err(err) => {
                    eprintln!("failed to serialize doctor report: {err}");
                    return ExitCode::FAILURE;
                }
            }
        } else {
            println!(
                "nitpickd {} (MCP {}) — toolchain doctor",
                report.nitpickd_version, report.protocol_version
            );
            for t in &report.tools {
                let status = if t.working {
                    "OK"
                } else if t.found {
                    "NOT USABLE"
                } else if t.required {
                    "MISSING (required)"
                } else {
                    "missing (optional)"
                };
                let loc = t.path.as_deref().unwrap_or("-");
                let ver = t.version.as_deref().unwrap_or("");
                if ver.is_empty() {
                    println!("  {:<14} {:<24} {}", t.name, status, loc);
                } else {
                    println!("  {:<14} {:<24} {} ({})", t.name, status, loc, ver);
                }
            }
            println!(
                "summary: {}",
                if report.all_required_ok {
                    "ready"
                } else {
                    "required tools are missing or not usable"
                }
            );
        }
        return if report.all_required_ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if args.iter().any(|a| a == "--lsp") {
        return match nitpick_lsp::run_stdio_lsp() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("nitpickd --lsp error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args
        .iter()
        .any(|a| a == "--mcp" || a == "--headless" || a == "--serve-ui")
    {
        let (ws, port, ui_dist) = match http_options(&args) {
            Ok(options) => options,
            Err(error) => {
                eprintln!("nitpickd: {error}");
                return ExitCode::from(2);
            }
        };
        let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        else {
            eprintln!("failed to create tokio runtime");
            return ExitCode::FAILURE;
        };
        return match rt.block_on(run_http_server(ws, port, ui_dist)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("nitpickd server error: {e}");
                ExitCode::FAILURE
            }
        };
    }

    eprintln!("unknown arguments: {}", args.join(" "));
    print_help();
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_report_checks_working_status() {
        let report = build_doctor_report();
        assert_eq!(report.nitpickd_version, VERSION);
        assert!(report.tools.iter().any(|t| t.name == "npkc" && t.required));
        if let Some(ikos) = report.tools.iter().find(|t| t.name == "ikos-analyzer") {
            if ikos
                .version
                .as_deref()
                .is_some_and(|v| v.contains("cannot open shared object"))
            {
                assert!(!ikos.working);
            }
        }
    }
}
