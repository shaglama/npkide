//! Prints this crate's tokens and lexical diagnostics for each file named on
//! the command line, in the form `scripts/check_lexer_parity.py` compares with
//! the compiler's own lexer:
//!
//! ```text
//! F <path>
//! T <KIND> <byte offset> <byte length>     one per token, trivia left out
//! D <code> <byte offset>                   one per diagnostic
//! ```
//!
//! With `--list FILE`, the paths are read from `FILE`, one per line.

use std::io::Write;

use nitpick_syntax::{lex, LineIndex};

/// Byte offset of a one-based line and one-based UTF-16 column.
fn offset_of(source: &str, index: &LineIndex<'_>, line: u32, col: u32) -> usize {
    // Walk forward from the first byte of the line; a diagnostic is rare, so
    // the scan does not need to be clever.
    let mut offset = source
        .split_inclusive('\n')
        .take(line.saturating_sub(1) as usize)
        .map(str::len)
        .sum::<usize>();
    while offset < source.len() && index.line_col(offset) != (line, col) {
        offset += source[offset..].chars().next().map_or(1, char::len_utf8);
    }
    offset
}

fn main() -> std::process::ExitCode {
    let mut paths: Vec<String> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--list" {
            let Some(list) = args.next() else {
                eprintln!("--list needs a file");
                return std::process::ExitCode::from(2);
            };
            match std::fs::read_to_string(&list) {
                Ok(text) => paths.extend(text.lines().filter(|l| !l.is_empty()).map(str::to_owned)),
                Err(err) => {
                    eprintln!("cannot read {list}: {err}");
                    return std::process::ExitCode::from(2);
                }
            }
        } else {
            paths.push(arg);
        }
    }
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    let mut failed = false;
    for path in &paths {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) => {
                eprintln!("cannot read {path}: {err}");
                failed = true;
                continue;
            }
        };
        // The compiler reads bytes; this lexer reads text. A file that is not
        // UTF-8 is reported and skipped rather than compared on a guess.
        let Ok(source) = String::from_utf8(bytes) else {
            let _ = writeln!(out, "F {path}\nX not-utf8");
            continue;
        };
        let (tokens, diagnostics) = lex(&source);
        let _ = writeln!(out, "F {path}");
        for tok in tokens.iter().filter(|t| !t.kind.is_trivia()) {
            let _ = writeln!(
                out,
                "T {} {} {}",
                tok.kind.as_str(),
                tok.start,
                tok.end - tok.start
            );
        }
        if !diagnostics.is_empty() {
            let index = LineIndex::new(&source);
            for diag in &diagnostics {
                let at = offset_of(&source, &index, diag.range.start_line, diag.range.start_col);
                let _ = writeln!(out, "D {} {at}", diag.code);
            }
        }
    }
    if out.flush().is_err() || failed {
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
