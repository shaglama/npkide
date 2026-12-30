#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::hash_map::{Entry, HashMap};
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use nitpick_fmt::NitpickFormatter;
use nitpick_hir::{is_filled_by_tools, WorkspaceManifestService};
use nitpick_proto::domain::FormatConfig;
use similar::TextDiff;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const USAGE: &str = "\
USAGE: npkfmt [--check] [--diff] [--max-width N] <file or folder>...
       npkfmt --stdin [--check] [--diff] [--max-width N]
  A folder stands for every .npk file under it, but for links, hidden folders,
  node_modules, and target, build and dist at the top of a project.
  --check          writes nothing; lists the files that need formatting
  --diff           writes nothing; shows what formatting would change
  --stdin          formats standard input to standard output
  --max-width N    the width past which a contract clause gets its own line
SETTINGS: [formatter] in the nearest .nitpick/ide.toml at or above each file (above the
  current folder for --stdin), over your own settings; --max-width wins over both
EXIT: 0 clean or formatted, 1 formatting needed (--check), 2 something could not be read,
  written or formatted; the other files are still done";

/// Writes `text` to standard output. Returns false if its reader is gone, as
/// under `| head`, which `print!` would turn into a panic.
fn say(text: &str) -> io::Result<bool> {
    let mut stdout = io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(e),
    }
}

/// The command line, once it is known to make sense.
#[derive(Debug, Default)]
struct Options {
    check: bool,
    diff: bool,
    stdin: bool,
    max_width: Option<u32>,
    paths: Vec<PathBuf>,
}

impl Options {
    fn parse(args: Vec<OsString>) -> Result<Self, String> {
        let mut options = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--check") => options.check = true,
                Some("--diff") => options.diff = true,
                Some("--stdin") => options.stdin = true,
                Some("--max-width") => {
                    let value = args.next().ok_or("missing --max-width value")?;
                    let value = value.to_string_lossy();
                    options.max_width = match value.parse() {
                        Ok(0) => {
                            return Err(format!(
                                "invalid --max-width value: {value} (must be >= 1)"
                            ))
                        }
                        Ok(width) => Some(width),
                        Err(_) => return Err(format!("invalid --max-width value: {value}")),
                    };
                }
                Some(flag) if flag.starts_with('-') => {
                    return Err(format!("unknown option: {flag}"));
                }
                _ => options.paths.push(arg.into()),
            }
        }
        if options.stdin != options.paths.is_empty() {
            return Err("expected files or folders, or --stdin".to_owned());
        }
        Ok(options)
    }
}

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
fn folder_of(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

/// Replaces the content of the file at `path` without ever leaving it empty
/// or cut short: the new text goes to a temporary file beside it, which gets
/// the file's mode, is synced, and is then renamed over it. A link stays a
/// link; the file it points to is replaced.
fn write_in_place(path: &Path, content: &str) -> io::Result<()> {
    let target = fs::canonicalize(path)?;
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(io::Error::other("not a file"));
    };
    let permissions = fs::metadata(&target)?.permissions();
    // A rename needs no permission on the file itself; verify actual write
    // access as well as the readonly bits.
    if permissions.readonly() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let _ = fs::OpenOptions::new().write(true).open(&target)?;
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

/// Adds the `.npk` files under `folder` to `files`, and to `problems` what
/// could not be read. Links and the folders that version control, builds and
/// package managers keep hold no source of the project.
fn files_under(folder: &Path, files: &mut Vec<PathBuf>, problems: &mut Vec<String>) {
    let read = fs::read_dir(folder).and_then(Iterator::collect::<io::Result<Vec<_>>>);
    let mut entries = match read {
        Ok(entries) => entries,
        Err(e) => {
            problems.push(format!("failed to read {}: {e}", folder.display()));
            return;
        }
    };
    entries.sort_by_key(fs::DirEntry::file_name);
    let beside = |other: &str| entries.iter().any(|e| e.file_name() == other);
    let mut below = Vec::new();
    for entry in &entries {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() && name.ends_with(".npk") {
            files.push(entry.path());
        } else if kind.is_dir() && !name.starts_with('.') && !is_filled_by_tools(&name, beside) {
            below.push(entry.path());
        }
    }
    for folder in below {
        files_under(&folder, files, problems);
    }
}

/// The change as a unified diff. A file that changes on every line would keep
/// the search for the smallest one busy for minutes, so it gets half a second
/// and then takes what it has.
fn unified_diff(name: &str, before: &str, after: &str) -> String {
    TextDiff::configure()
        .timeout(Duration::from_millis(500))
        .diff_lines(before, after)
        .unified_diff()
        .header(name, name)
        .to_string()
}

fn format_stdin(options: &Options) -> Result<(String, bool), String> {
    let config = settings_for(Path::new("."), options.max_width)?;
    let mut source = String::new();
    io::stdin()
        .read_to_string(&mut source)
        .map_err(|e| format!("failed to read stdin: {e}"))?;
    let out = NitpickFormatter::new()
        .format_source(&source, &config)
        .map_err(|e| e.to_string())?;
    let text = if options.diff && out.changed {
        unified_diff("<stdin>", &source, &out.formatted_text)
    } else if options.diff || options.check {
        String::new()
    } else {
        out.formatted_text
    };
    Ok((text, out.changed))
}

/// Formats one file, or says what formatting would do to it. Returns what to
/// print and whether the file was not formatted yet.
fn format_file(
    path: &Path,
    config: &FormatConfig,
    options: &Options,
) -> Result<(String, bool), String> {
    let name = path.display();
    let source = fs::read_to_string(path).map_err(|e| format!("failed to read {name}: {e}"))?;
    let out = NitpickFormatter::new()
        .format_source(&source, config)
        .map_err(|e| format!("{name}: {e}"))?;
    let mut text = String::new();
    if out.changed {
        if options.diff {
            text = unified_diff(&name.to_string(), &source, &out.formatted_text);
        } else if options.check {
            text = format!("{name}\n");
        } else {
            write_in_place(path, &out.formatted_text)
                .map_err(|e| format!("failed to write {name}: {e}"))?;
        }
    }
    Ok((text, out.changed))
}

/// Does all that was asked for and returns the exit status.
fn run(options: &Options) -> io::Result<u8> {
    let needed = |changed: bool| u8::from(options.check && changed);
    if options.stdin {
        return match format_stdin(options) {
            Ok((text, changed)) => say(&text).map(|_| needed(changed)),
            Err(e) => {
                eprintln!("{e}");
                Ok(2)
            }
        };
    }
    let mut files = Vec::new();
    let mut problems = Vec::new();
    for path in &options.paths {
        if path.is_dir() {
            let before = files.len() + problems.len();
            files_under(path, &mut files, &mut problems);
            if files.len() + problems.len() == before {
                problems.push(format!("no .npk files under {}", path.display()));
            }
        } else {
            files.push(path.clone());
        }
    }
    let mut status = 0;
    for problem in problems {
        eprintln!("{problem}");
        status = 2;
    }
    // The files of a folder share their settings, and what is wrong with them
    // needs saying once.
    let mut settings: HashMap<&Path, Option<FormatConfig>> = HashMap::new();
    let mut refused = Vec::new();
    let mut work = Vec::new();
    for path in &files {
        let folder = folder_of(path);
        let config = match settings.entry(folder) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => new.insert(match settings_for(folder, options.max_width) {
                Ok(config) => Some(config),
                Err(e) => {
                    if !refused.contains(&e) {
                        eprintln!("{e}");
                        refused.push(e);
                    }
                    None
                }
            }),
        };
        match config {
            Some(config) => work.push((path.as_path(), config.clone())),
            None => status = 2,
        }
    }
    // Several files at a time. What there is to say about them comes in the
    // order they were given in.
    let workers = thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let next = AtomicUsize::new(0);
    let (sender, results) = mpsc::sync_channel(64);
    thread::scope(|scope| {
        for _ in 0..workers.min(work.len()) {
            let sender = sender.clone();
            scope.spawn(|| {
                let sender = sender;
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some((path, config)) = work.get(at) else {
                        break;
                    };
                    if sender
                        .send((at, format_file(path, config, options)))
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        drop(sender);
        // Dropped on return, which ends the threads if the reader is gone.
        let results = results;
        let mut said = 0;
        let mut early = BTreeMap::new();
        for (at, result) in &results {
            early.insert(at, result);
            while let Some(first) = early.first_entry().filter(|e| *e.key() == said) {
                said += 1;
                match first.remove() {
                    Ok((text, changed)) => {
                        status = status.max(needed(changed));
                        if !text.is_empty() && !say(&text)? {
                            return Ok(status);
                        }
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        status = 2;
                    }
                }
            }
        }
        Ok(status)
    })
}

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let asks = |names: [&str; 2]| args.iter().any(|a| names.iter().any(|n| a == n));
    let done = if asks(["--version", "-V"]) {
        say(&format!("npkfmt {VERSION}\n")).map(|_| 0)
    } else if args.is_empty() || asks(["--help", "-h"]) {
        say(&format!(
            "npkfmt {VERSION} — Nitpick lossless formatter\n{USAGE}\n"
        ))
        .map(|_| 0)
    } else {
        match Options::parse(args) {
            Ok(options) => run(&options),
            Err(e) => {
                eprintln!("{e}");
                Ok(2)
            }
        }
    };
    match done {
        Ok(status) => ExitCode::from(status),
        Err(e) => {
            eprintln!("npkfmt: cannot write to stdout: {e}");
            ExitCode::from(2)
        }
    }
}
