#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::env;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;

use nitpick_mcp::doctor::{probe_tools, ToolProbe};
use nitpick_mcp::{
    build_router, generate_ephemeral_token_hex, remove_session_and_token_files,
    validate_loopback_bind, workbench_link, write_session_and_token_files, AppState,
};
use serde::Serialize;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DoctorReport {
    nitpickd_version: &'static str,
    protocol_version: &'static str,
    all_required_ok: bool,
    tools: Vec<ToolProbe>,
}

fn build_doctor_report() -> DoctorReport {
    let tools = probe_tools();
    let all_required_ok = tools.iter().filter(|t| t.required).all(|t| t.working);
    DoctorReport {
        nitpickd_version: VERSION,
        protocol_version: nitpick_proto::constants::MCP_VERSION_2026_07_28,
        all_required_ok,
        tools,
    }
}

fn doctor_text(report: &DoctorReport) -> String {
    let mut lines = vec![format!(
        "nitpickd {} (MCP {}) — toolchain doctor",
        report.nitpickd_version, report.protocol_version
    )];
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
        let version = if ver.is_empty() {
            String::new()
        } else {
            format!(" ({ver})")
        };
        lines.push(format!(
            "  {:<14} {:<24} {}{}",
            t.name, status, loc, version
        ));
    }
    lines.push(format!(
        "summary: {}",
        if report.all_required_ok {
            "ready"
        } else {
            "required tools are missing or not usable"
        }
    ));
    lines.join("\n")
}

/// Writes `text` and a line break to stdout in one piece. Returns false if
/// its reader is gone, which `println!` would turn into a panic.
fn say(text: &str) -> std::io::Result<bool> {
    let mut stdout = std::io::stdout().lock();
    let written = stdout
        .write_all(format!("{text}\n").as_bytes())
        .and_then(|()| stdout.flush());
    match written {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(e),
    }
}

/// Prints a report and ends with `code`, also when its reader stopped early.
fn report(text: &str, code: ExitCode) -> ExitCode {
    match say(text) {
        Ok(_) => code,
        Err(e) => {
            eprintln!("nitpickd: cannot write to stdout: {e}");
            ExitCode::FAILURE
        }
    }
}

fn help() -> String {
    [
        &format!("nitpickd {VERSION} — Unified Nitpick LSP/MCP daemon & Workbench API host"),
        "",
        "USAGE:",
        "  nitpickd --version",
        "  nitpickd --doctor [--json]",
        "  nitpickd --print-config [--workspace PATH]",
        "  nitpickd --lsp",
        "  nitpickd --mcp [--port N] [--workspace PATH]",
        "  nitpickd --serve-ui [--port N] [--workspace PATH] [--ui-dist PATH]",
        "  nitpickd --help",
    ]
    .join("\n")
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
    let ui = match (serve_ui, dist) {
        (Some(true), Some(dist)) => Some(PathBuf::from(dist)),
        (Some(true), None) => {
            let exe =
                env::current_exe().map_err(|e| format!("cannot find nitpickd itself: {e}"))?;
            Some(bundled_ui_dist(&exe).ok_or(
                "no UI bundle found beside nitpickd; pass --ui-dist PATH (a source checkout builds one with `npm run build`)",
            )?)
        }
        _ => None,
    };
    Ok((PathBuf::from(workspace.unwrap_or(".")), port, ui))
}

/// The folder `--print-config` is asked about.
fn print_config_folder(args: &[String]) -> Result<PathBuf, String> {
    let args: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--print-config")
        .collect();
    match args.as_slice() {
        [] => Ok(PathBuf::from(".")),
        ["--workspace", folder] if !folder.is_empty() && !folder.starts_with("--") => {
            Ok(PathBuf::from(folder))
        }
        _ => Err("--print-config takes only --workspace PATH".to_owned()),
    }
}

/// The settings that apply to `folder` as JSON: the profile's defaults, the
/// user's file and the folder's own `.nitpick/ide.toml`, merged.
fn merged_config_json(folder: &std::path::Path) -> Result<String, String> {
    let folder = folder
        .canonicalize()
        .map_err(|e| format!("cannot open workspace {}: {e}", folder.display()))?;
    let config = nitpick_hir::WorkspaceManifestService::new()
        .config_for_workspace(&folder)
        .map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&config).map_err(|e| e.to_string())
}

/// The UI bundle that belongs to this program, for `--serve-ui` without
/// `--ui-dist`: `share/nitpick-ide/ui-dist` beside an installed `bin/`, or
/// `apps/nitpick-ide/dist` in the source checkout whose `target/` holds the
/// program.
///
/// It is never looked for under the current directory. The page it holds is
/// served with the token that saves files and approves diffs, so a folder
/// someone cloned and started the IDE in must not be able to supply it.
fn bundled_ui_dist(exe: &std::path::Path) -> Option<PathBuf> {
    let exe = exe.canonicalize().ok()?;
    let bin_dir = exe.parent()?;
    let installed = bin_dir.parent()?.join("share/nitpick-ide/ui-dist");
    let profile_dir = bin_dir
        .file_name()
        .is_some_and(|name| name == "debug" || name == "release");
    let target_dir = bin_dir.parent()?;
    let checkout = (profile_dir && target_dir.file_name().is_some_and(|name| name == "target"))
        .then(|| {
            target_dir
                .parent()
                .map(|root| root.join("apps/nitpick-ide/dist"))
        })
        .flatten();
    [Some(installed), checkout]
        .into_iter()
        .flatten()
        .find(|dir| dir.join("index.html").is_file())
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
    use nitpick_proto::domain::McpTransportMode;
    let serve_ui = ui_dist.is_some();
    let token = generate_ephemeral_token_hex().map_err(|e| e.to_string())?;
    let state = AppState::build(workspace.clone(), token.clone(), ui_dist)?;
    let enabled = state.mcp.enabled;
    if !serve_ui && !enabled {
        return Err("MCP is disabled in [mcp_server]. Use --serve-ui for the editor.".to_owned());
    }
    let http_mcp = enabled && state.mcp.transport == McpTransportMode::UdsAndLoopbackHttp;
    let mut endpoint = None;
    let tcp = if serve_ui || http_mcp {
        let bind_ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        validate_loopback_bind(bind_ip).map_err(|e| e.to_string())?;
        let listener = tokio::net::TcpListener::bind(SocketAddr::new(bind_ip, port))
            .await
            .map_err(|e| format!("failed to bind 127.0.0.1:{port}: {e}"))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        endpoint = Some(format!("http://{addr}"));
        Some(listener)
    } else {
        None
    };
    let mcp_url = endpoint
        .as_ref()
        .filter(|_| http_mcp)
        .map(|url| format!("{url}/mcp"));
    // Caught from here on, before there is a file to leave behind.
    let stop = stop_requested().map_err(|e| format!("cannot catch stop signals: {e}"))?;
    // Bind all requested transports before publishing the session. A private
    // per-start directory also makes cleanup safe across overlapping starts.
    let socket = if enabled {
        Some(bind_socket().map_err(|e| format!("cannot bind MCP Unix socket: {e}"))?)
    } else {
        None
    };
    let session = if let Some((dir, _)) = socket.as_ref() {
        let path = dir.path().join("mcp.sock");
        let (session, secret) =
            write_session_and_token_files(&workspace, mcp_url.as_deref(), &path, &token)
                .map_err(|e| e.to_string())?;
        Some((path, session, secret))
    } else {
        None
    };
    let mut hello = Vec::new();
    if let Some(url) = endpoint {
        hello.push(format!("nitpickd {VERSION} listening on {url}"));
        if serve_ui {
            // The one address that opens the workbench: it carries the
            // token, which the page served at `/` does not.
            hello.push(format!(
                "  Open Anvil   : {}",
                workbench_link(&url, &state.ui_token)
            ));
        }
    }
    if let Some((path, session, _)) = &session {
        hello.push(format!(
            "nitpickd {VERSION} listening on {}",
            path.display()
        ));
        if let Some(url) = mcp_url {
            hello.push(format!("  MCP endpoint : {url}"));
        }
        hello.push(format!("  Session file : {}", session.display()));
    }
    let terminal_shutdown = state.terminal.clone();
    let router = build_router(state.clone());
    let http = async {
        let Some(listener) = tcp else {
            return std::future::pending().await;
        };
        axum::serve(listener, router).await
    };
    let unix = async {
        let Some((_, listener)) = socket.as_ref() else {
            return std::future::pending().await;
        };
        serve_socket(listener, nitpick_mcp::transport::socket_router(state)).await
    };
    let served = match say(&hello.join("\n")) {
        Ok(true) => tokio::select! {
            () = stop => Ok(()),
            result = http => result,
            result = unix => result,
        },
        Ok(false) => Err(std::io::Error::other("stdout is closed; not serving")),
        Err(e) => Err(e),
    };
    terminal_shutdown.shutdown_all();
    if let Some((path, session, secret)) = &session {
        remove_session_and_token_files(&workspace, path, session, secret);
    }
    served.map_err(|e| e.to_string())
}

fn bind_socket() -> std::io::Result<(tempfile::TempDir, tokio::net::UnixListener)> {
    use std::os::unix::fs::PermissionsExt;
    let runtime = nitpick_mcp::auth::private_runtime_dir()
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let dir = tempfile::Builder::new()
        .prefix("s-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(runtime)?;
    let listener = tokio::net::UnixListener::bind(dir.path().join("mcp.sock"))?;
    Ok((dir, listener))
}

async fn serve_socket(
    listener: &tokio::net::UnixListener,
    app: axum::Router,
) -> std::io::Result<()> {
    use hyper_util::{rt::TokioIo, service::TowerToHyperService};
    loop {
        let (stream, _) = listener.accept().await?;
        let service = TowerToHyperService::new(app.clone());
        tokio::spawn(async move {
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

/// Catches Ctrl-C, a terminate signal, and a hangup (the terminal running
/// nitpickd was closed) from the moment it returns. The future it gives
/// resolves on the first of them, one that has already come included, so
/// each of them removes the endpoint, session and token files.
fn stop_requested() -> std::io::Result<impl std::future::Future<Output = ()>> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
            _ = hangup.recv() => {}
        }
    })
}

/// An editor that closes may end the language server with a signal instead of
/// asking it. A compiler it started would then run on, and leave its files.
fn stop_compilers_on_a_signal(
    workspace: nitpick_lsp::workspace::SharedWorkspace,
) -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let stop = {
        let _inside = runtime.enter();
        stop_requested()?
    };
    std::thread::Builder::new()
        .name("stop-signals".to_owned())
        .spawn(move || {
            runtime.block_on(stop);
            workspace.close();
            std::process::exit(1);
        })?;
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        return report(&help(), ExitCode::SUCCESS);
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        return report(&format!("nitpickd {VERSION}"), ExitCode::SUCCESS);
    }
    if args.iter().any(|a| a == "--print-config") {
        let folder = match print_config_folder(&args) {
            Ok(folder) => folder,
            Err(error) => {
                eprintln!("nitpickd: {error}");
                return ExitCode::from(2);
            }
        };
        return match merged_config_json(&folder) {
            Ok(json) => report(&json, ExitCode::SUCCESS),
            Err(error) => {
                eprintln!("nitpickd: {error}");
                ExitCode::FAILURE
            }
        };
    }
    // The user's own [toolchain] paths, applied before any thread starts.
    for note in nitpick_mcp::apply_user_toolchain() {
        eprintln!("nitpickd: {note}");
    }
    if args.iter().any(|a| a == "--doctor") {
        let doctor = build_doctor_report();
        let text = if args.iter().any(|a| a == "--json") {
            match serde_json::to_string_pretty(&doctor) {
                Ok(json) => json,
                Err(err) => {
                    eprintln!("failed to serialize doctor report: {err}");
                    return ExitCode::FAILURE;
                }
            }
        } else {
            doctor_text(&doctor)
        };
        let code = if doctor.all_required_ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
        return report(&text, code);
    }
    if args.iter().any(|a| a == "--lsp") {
        let workspace = nitpick_lsp::workspace::SharedWorkspace::default();
        if let Err(e) = stop_compilers_on_a_signal(workspace.clone()) {
            eprintln!("nitpickd: cannot catch stop signals: {e}");
        }
        return match nitpick_lsp::run_stdio_lsp(workspace) {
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
    report(&help(), ExitCode::from(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_ui_bundle_is_found_beside_the_program_not_in_the_current_folder(
    ) -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let root_path = root.path().canonicalize()?;
        let page = |dir: &std::path::Path| {
            std::fs::create_dir_all(dir)?;
            std::fs::write(dir.join("index.html"), "<html></html>")
        };
        let program = |path: &std::path::Path| {
            std::fs::create_dir_all(path.parent().unwrap_or(path))?;
            std::fs::write(path, "")
        };
        // An installed tree: bin/nitpickd and share/nitpick-ide/ui-dist.
        let installed = root_path.join("opt/bin/nitpickd");
        program(&installed)?;
        assert_eq!(bundled_ui_dist(&installed), None);
        page(&root_path.join("opt/share/nitpick-ide/ui-dist"))?;
        assert_eq!(
            bundled_ui_dist(&installed),
            Some(root_path.join("opt/share/nitpick-ide/ui-dist"))
        );
        // A source checkout: target/debug/nitpickd and apps/nitpick-ide/dist.
        let built = root_path.join("src/target/debug/nitpickd");
        program(&built)?;
        page(&root_path.join("src/apps/nitpick-ide/dist"))?;
        assert_eq!(
            bundled_ui_dist(&built),
            Some(root_path.join("src/apps/nitpick-ide/dist"))
        );
        // A program that merely sits two folders below an `apps/` tree is
        // not a checkout's build, so that tree is not trusted.
        let stray = root_path.join("src/tools/bin/nitpickd");
        program(&stray)?;
        assert_eq!(bundled_ui_dist(&stray), None);
        // `--ui-dist` still names any folder, and `--mcp` serves no page.
        let serve =
            |args: &[&str]| http_options(&args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
        let explicit = serve(&["--serve-ui", "--ui-dist", "some/where"]);
        assert_eq!(explicit.map(|o| o.2), Ok(Some(PathBuf::from("some/where"))));
        assert_eq!(serve(&["--mcp"]).map(|o| o.2), Ok(None));
        Ok(())
    }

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
