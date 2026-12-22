#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;

use nitpick_fmt::NitpickFormatter;
use nitpick_hir::WorkspaceManifestService;
use nitpick_proto::domain::FormatConfig;
use similar::TextDiff;

fn print_help() {
    println!("npkfmt {VERSION} — Nitpick lossless formatter");
    println!("USAGE: npkfmt [--check] [--diff] [--stdin] [--max-width N] <file.npk...>");
    println!(
        "SETTINGS: [formatter] in the nearest .nitpick/ide.toml at or above each file (above the"
    );
    println!("  current folder for --stdin), over your own settings; --max-width wins over both");
    println!("EXIT: 0 clean/formatted, 1 diff needed (--check), 2 error or token-drift refusal");
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The formatter settings the editor uses for a file in `folder`: those of the
/// nearest folder at or above it that has a `.nitpick/ide.toml`, over the
/// user's own. A width given on the command line wins over both.
fn settings_for(folder: &Path, max_width: Option<u32>) -> Result<FormatConfig, String> {
    let folder = fs::canonicalize(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let root = folder
        .ancestors()
        .find(|dir| dir.join(".nitpick").join("ide.toml").is_file())
        .unwrap_or(&folder);
    let mut config = WorkspaceManifestService::new()
        .config_for_workspace(root)
        .map_err(|e| format!("{}: {e}", root.display()))?
        .formatter;
    if let Some(width) = max_width {
        config.max_width = width;
    }
    Ok(config)
}

/// The folder a file is in, as its path names it.
fn folder_of(path: &str) -> &Path {
    match Path::new(path).parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

/// Replaces the content of the file at `path` without ever leaving it empty
/// or cut short: the new text goes to a temporary file beside it, which gets
/// the file's mode, is synced, and is then renamed over it. A link stays a
/// link; the file it points to is replaced.
fn write_in_place(path: &str, content: &str) -> io::Result<()> {
    use std::io::Write;
    let target = fs::canonicalize(path)?;
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(io::Error::other("not a file"));
    };
    let permissions = fs::metadata(&target)?.permissions();
    // A rename needs no permission on the file itself.
    if permissions.readonly() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    for attempt in 0..100u32 {
        let temp = dir.join(format!(
            ".{}.npkfmt-{}-{attempt}",
            name.to_string_lossy(),
            std::process::id()
        ));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        // Private until it has the file's own mode.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = match options.open(&temp) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        let written = file
            .write_all(content.as_bytes())
            .and_then(|()| file.set_permissions(permissions.clone()))
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temp, &target));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        return written;
    }
    Err(io::Error::other("could not create a temporary file"))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("npkfmt {VERSION}");
        return ExitCode::SUCCESS;
    }
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return ExitCode::SUCCESS;
    }

    let mut check = false;
    let mut show_diff = false;
    let mut use_stdin = false;
    let mut max_width: Option<u32> = None;
    let mut files: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--check" => check = true,
            "--diff" => show_diff = true,
            "--stdin" => use_stdin = true,
            "--max-width" => {
                if let Some(val) = args.get(i + 1) {
                    if let Ok(n) = val.parse::<u32>() {
                        if n == 0 {
                            eprintln!("invalid --max-width value: {val} (must be >= 1)");
                            return ExitCode::from(2);
                        }
                        max_width = Some(n);
                        i += 1;
                    } else {
                        eprintln!("invalid --max-width value: {val}");
                        return ExitCode::from(2);
                    }
                } else {
                    eprintln!("missing --max-width value");
                    return ExitCode::from(2);
                }
            }
            flag if flag.starts_with('-') => {
                eprintln!("unknown option: {flag}");
                return ExitCode::from(2);
            }
            path => files.push(path.to_owned()),
        }
        i += 1;
    }

    if use_stdin != files.is_empty() {
        eprintln!("expected one or more file paths or --stdin");
        return ExitCode::from(2);
    }
    let fmt = NitpickFormatter::new();

    if use_stdin {
        let cfg = match settings_for(Path::new("."), max_width) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("{err}");
                return ExitCode::from(2);
            }
        };
        let mut buf = String::new();
        if let Err(err) = io::stdin().read_to_string(&mut buf) {
            eprintln!("failed to read stdin: {err}");
            return ExitCode::from(2);
        }
        return match fmt.format_source(&buf, &cfg) {
            Ok(out) => {
                if show_diff && out.changed {
                    print!(
                        "{}",
                        TextDiff::from_lines(&buf, &out.formatted_text)
                            .unified_diff()
                            .header("<stdin>", "<stdin>")
                    );
                } else if !check && !show_diff {
                    print!("{}", out.formatted_text);
                }
                if check && out.changed {
                    ExitCode::from(1)
                } else {
                    ExitCode::SUCCESS
                }
            }
            Err(err) => {
                eprintln!("{err}");
                ExitCode::from(2)
            }
        };
    }

    let mut needs_fmt = false;
    for path in &files {
        let src = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("failed to read {path}: {err}");
                return ExitCode::from(2);
            }
        };
        let cfg = match settings_for(folder_of(path), max_width) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("{err}");
                return ExitCode::from(2);
            }
        };
        match fmt.format_source(&src, &cfg) {
            Ok(out) => {
                if out.changed {
                    needs_fmt = true;
                    if show_diff {
                        print!(
                            "{}",
                            TextDiff::from_lines(&src, &out.formatted_text)
                                .unified_diff()
                                .header(path, path)
                        );
                    }
                    if !check && !show_diff {
                        if let Err(err) = write_in_place(path, &out.formatted_text) {
                            eprintln!("failed to write {path}: {err}");
                            return ExitCode::from(2);
                        }
                    }
                }
            }
            Err(err) => {
                eprintln!("{path}: {err}");
                return ExitCode::from(2);
            }
        }
    }

    if check && needs_fmt {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
