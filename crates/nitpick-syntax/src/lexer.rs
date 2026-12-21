use nitpick_proto::domain::{CompilerDiagnostic, LineColRange};

use crate::keywords::is_keyword;
use crate::syntax_kind::SyntaxKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LexToken<'a> {
    pub kind: SyntaxKind,
    pub text: &'a str,
    pub start: u32,
    pub end: u32,
    pub line: u32,
    pub col: u32,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn try_scan_numeric(bytes: &[u8], start: usize) -> Option<(usize, SyntaxKind, bool)> {
    let first = *bytes.get(start)?;
    if !first.is_ascii_digit() {
        return None;
    }

    // Detect illegal C-style prefixes: 0x / 0b / 0o (NITPICK-LEX-003)
    if first == b'0' {
        if let Some(&prefix) = bytes.get(start + 1) {
            if matches!(prefix, b'x' | b'X' | b'b' | b'B' | b'o' | b'O') {
                let mut end = start + 2;
                while let Some(&b) = bytes.get(end) {
                    if b.is_ascii_alphanumeric() || b == b'_' {
                        end += 1;
                    } else {
                        break;
                    }
                }
                let raw = &bytes[start..end];
                // A valid suffixed literal can start with 0b or 0o, e.g.
                // 0BADhexu16, 0binu8, or 0octu32.
                let suffixed = raw
                    .windows(3)
                    .any(|w| matches!(w, b"hex" | b"oct" | b"bin"));
                if end > start + 2 && !suffixed {
                    return Some((end, SyntaxKind::InvalidPrefixNum, true));
                }
            }
        }
    }

    // Scan contiguous numeric/suffix chars (allowing ternary 'T' and nonary 'A'..'D' and hex 'A'..'F')
    let mut end = start;
    let mut is_float = false;
    let mut seen_dot = false;
    while let Some(&b) = bytes.get(end) {
        if b.is_ascii_alphanumeric() || b == b'_' {
            end += 1;
        } else if b == b'.' {
            // One decimal point at most: `1.2.3f64` lexes as `1.2` followed by
            // a member access, exactly as the compiler reads it.
            // Do not consume range operators `..` or `...` or method calls `.foo`
            let next = bytes.get(end + 1).copied();
            if !seen_dot && next.is_some_and(|nb| nb.is_ascii_digit()) {
                is_float = true;
                seen_dot = true;
                end += 1;
            } else {
                break;
            }
        } else if matches!(b, b'+' | b'-')
            && end > start
            && matches!(bytes[end - 1], b'e' | b'E')
            && bytes[start..end - 1]
                .iter()
                .all(|c| c.is_ascii_digit() || matches!(c, b'_' | b'.'))
            && bytes.get(end + 1).is_some_and(u8::is_ascii_digit)
        {
            // A signed exponent belongs to the literal: `1.5e-3f64`, `2e+10`.
            // Only a decimal mantissa takes one, so `0BADEhexu32 - 1` still subtracts.
            is_float = true;
            end += 1;
        } else {
            break;
        }
    }

    let kind = if is_float {
        SyntaxKind::FloatLit
    } else {
        SyntaxKind::IntLit
    };
    Some((end, kind, false))
}

fn scan_template_string(bytes: &[u8], start: usize) -> (usize, bool) {
    let mut i = start + 1; // skip opening backtick
    let mut brace_stack: Vec<usize> = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if brace_stack.is_empty() {
            if b == b'`' {
                return (i + 1, true);
            }
            if b == b'&' && bytes.get(i + 1) == Some(&b'{') {
                brace_stack.push(1);
                i += 2;
                continue;
            }
            i += 1;
        } else if b == b'{' {
            if let Some(top) = brace_stack.last_mut() {
                *top += 1;
            }
            i += 1;
        } else if b == b'}' {
            if let Some(top) = brace_stack.last_mut() {
                *top -= 1;
                if *top == 0 {
                    brace_stack.pop();
                }
            }
            i += 1;
        } else if b == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    (bytes.len(), false)
}

/// Why a quoted literal scan stopped, mirroring the compiler's wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuotedEnd {
    Closed,
    Newline,
    Eof,
}

fn scan_quoted(bytes: &[u8], start: usize, quote: u8) -> (usize, QuotedEnd) {
    let mut i = start + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            // An escaped newline still ends the line for the compiler, but a
            // trailing backslash at end of file must not run past the input.
            if bytes.get(i + 1) == Some(&b'\n') {
                return (i, QuotedEnd::Newline);
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'\n' {
            // A string or char literal never crosses a newline; stopping here
            // keeps the rest of the file lexable instead of swallowing it.
            return (i, QuotedEnd::Newline);
        }
        if b == quote {
            return (i + 1, QuotedEnd::Closed);
        }
        i += 1;
    }
    (bytes.len(), QuotedEnd::Eof)
}

/// How many characters a closed char literal holds, counting one escape
/// sequence as one character. `None` for non-char-shaped text.
fn char_literal_len(text: &str) -> Option<usize> {
    let inner = text.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut count = 0usize;
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        count += 1;
        if ch == '\\' {
            let _ = chars.next();
        }
    }
    Some(count)
}

fn advance_line_col(text: &str, line: &mut u32, col: &mut u32) {
    for ch in text.chars() {
        if ch == '\n' {
            *line += 1;
            *col = 1;
        } else {
            *col += ch.len_utf16() as u32;
        }
    }
}

pub fn lex(source: &str) -> (Vec<LexToken<'_>>, Vec<CompilerDiagnostic>) {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut diagnostics = Vec::new();
    let mut i: usize = 0;
    let mut line: u32 = 1;
    let mut col: u32 = 1;

    while i < bytes.len() {
        let tok_start = i;
        let tok_line = line;
        let tok_col = col;
        let b = bytes[i];

        let mut literal_diag: Option<(&str, &str)> = None;
        let (end, kind, is_lex_003) = if b.is_ascii_whitespace() {
            let mut e = i + 1;
            while e < bytes.len() && bytes[e].is_ascii_whitespace() {
                e += 1;
            }
            (e, SyntaxKind::Whitespace, false)
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let mut e = i + 2;
            while e < bytes.len() && bytes[e] != b'\n' {
                e += 1;
            }
            (e, SyntaxKind::LineComment, false)
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let mut e = i + 2;
            while e + 1 < bytes.len() && !(bytes[e] == b'*' && bytes[e + 1] == b'/') {
                e += 1;
            }
            if e + 1 < bytes.len() {
                e += 2;
            } else {
                e = bytes.len();
            }
            (e, SyntaxKind::BlockComment, false)
        } else if b == b'`' {
            let (e, closed) = scan_template_string(bytes, i);
            if !closed {
                literal_diag = Some(("NITPICK-LEX-006", "unterminated template literal"));
            }
            (e, SyntaxKind::TemplateString, false)
        } else if b == b'"' {
            let (e, end_kind) = scan_quoted(bytes, i, b'"');
            literal_diag = match end_kind {
                QuotedEnd::Closed => None,
                QuotedEnd::Newline => Some(("NITPICK-LEX-005", "newline in a string literal")),
                QuotedEnd::Eof => Some(("NITPICK-LEX-005", "unterminated string literal")),
            };
            (e, SyntaxKind::StringLit, false)
        } else if b == b'\'' {
            let (e, end_kind) = scan_quoted(bytes, i, b'\'');
            literal_diag = match end_kind {
                QuotedEnd::Closed => (char_literal_len(&source[i..e]) != Some(1)).then_some((
                    "NITPICK-LEX-008",
                    "a character literal holds exactly one character; this one holds more",
                )),
                QuotedEnd::Newline | QuotedEnd::Eof => {
                    Some(("NITPICK-LEX-008", "unterminated character literal"))
                }
            };
            (e, SyntaxKind::CharLit, false)
        } else if b == b'_' && matches!(bytes.get(i + 1), Some(b'?' | b'!' | b'~' | b'^')) {
            // CRITICAL: _?, _!, _~, _^ MUST match BEFORE identifiers!
            let k = match bytes.get(i + 1).copied() {
                Some(b'?') => SyntaxKind::DropOp,
                Some(b'!') => SyntaxKind::RawOp,
                Some(b'~') => SyntaxKind::DiscardOp,
                Some(b'^') => SyntaxKind::RelayOp,
                _ => SyntaxKind::Error,
            };
            (i + 2, k, false)
        } else if source[i..].starts_with("$$m") {
            (i + 3, SyntaxKind::BorrowMut, false)
        } else if source[i..].starts_with("$$i") {
            (i + 3, SyntaxKind::BorrowImm, false)
        } else if source[i..].starts_with("!!!") {
            (i + 3, SyntaxKind::TrapPanic, false)
        } else if source[i..].starts_with("=>!") {
            (i + 3, SyntaxKind::CastUnchecked, false)
        } else if source[i..].starts_with("...") {
            (i + 3, SyntaxKind::DotDotDot, false)
        } else if source[i..].starts_with("<<=") {
            (i + 3, SyntaxKind::ShlEq, false)
        } else if source[i..].starts_with(">>=") {
            (i + 3, SyntaxKind::ShrEq, false)
        } else if source[i..].starts_with("?!") {
            (i + 2, SyntaxKind::TrapUnwrap, false)
        } else if source[i..].starts_with("?|") {
            (i + 2, SyntaxKind::DefaultUnwrap, false)
        } else if source[i..].starts_with("=>") {
            (i + 2, SyntaxKind::CastWide, false)
        } else if source[i..].starts_with("<-") {
            (i + 2, SyntaxKind::DerefOp, false)
        } else if source[i..].starts_with("->") {
            (i + 2, SyntaxKind::FatPtr, false)
        } else if source[i..].starts_with("..") {
            (i + 2, SyntaxKind::DotDot, false)
        } else if source[i..].starts_with("==") {
            (i + 2, SyntaxKind::EqEq, false)
        } else if source[i..].starts_with("!=") {
            (i + 2, SyntaxKind::BangEq, false)
        } else if source[i..].starts_with("<=") {
            (i + 2, SyntaxKind::LtEq, false)
        } else if source[i..].starts_with(">=") {
            (i + 2, SyntaxKind::GtEq, false)
        } else if source[i..].starts_with("&&") {
            (i + 2, SyntaxKind::AmpAmp, false)
        } else if source[i..].starts_with("||") {
            (i + 2, SyntaxKind::PipePipe, false)
        } else if source[i..].starts_with("<<") {
            (i + 2, SyntaxKind::Shl, false)
        } else if source[i..].starts_with(">>") {
            (i + 2, SyntaxKind::Shr, false)
        } else if source[i..].starts_with("+=") {
            (i + 2, SyntaxKind::PlusEq, false)
        } else if source[i..].starts_with("-=") {
            (i + 2, SyntaxKind::MinusEq, false)
        } else if source[i..].starts_with("*=") {
            (i + 2, SyntaxKind::StarEq, false)
        } else if source[i..].starts_with("/=") {
            (i + 2, SyntaxKind::SlashEq, false)
        } else if source[i..].starts_with("%=") {
            (i + 2, SyntaxKind::PercentEq, false)
        } else if source[i..].starts_with("&=") {
            (i + 2, SyntaxKind::AmpEq, false)
        } else if source[i..].starts_with("|=") {
            (i + 2, SyntaxKind::PipeEq, false)
        } else if source[i..].starts_with("^=") {
            (i + 2, SyntaxKind::CaretEq, false)
        } else if let Some((e, k, bad_prefix)) = try_scan_numeric(bytes, i) {
            (e, k, bad_prefix)
        } else if is_ident_start(b) {
            let mut e = i + 1;
            while e < bytes.len() && is_ident_continue(bytes[e]) {
                e += 1;
            }
            let slice = &source[i..e];
            let k = if is_keyword(slice) {
                SyntaxKind::Keyword
            } else {
                SyntaxKind::Ident
            };
            (e, k, false)
        } else if b.is_ascii() {
            let k = match b {
                b'(' => SyntaxKind::LParen,
                b')' => SyntaxKind::RParen,
                b'{' => SyntaxKind::LBrace,
                b'}' => SyntaxKind::RBrace,
                b'[' => SyntaxKind::LBracket,
                b']' => SyntaxKind::RBracket,
                b'<' => SyntaxKind::LAngle,
                b'>' => SyntaxKind::RAngle,
                b';' => SyntaxKind::Semi,
                b':' => SyntaxKind::Colon,
                b',' => SyntaxKind::Comma,
                b'.' => SyntaxKind::Dot,
                b'=' => SyntaxKind::Eq,
                b'+' => SyntaxKind::Plus,
                b'-' => SyntaxKind::Minus,
                b'*' => SyntaxKind::Star,
                b'/' => SyntaxKind::Slash,
                b'%' => SyntaxKind::Percent,
                b'!' => SyntaxKind::Bang,
                b'?' => SyntaxKind::Question,
                b'&' => SyntaxKind::Amp,
                b'|' => SyntaxKind::Pipe,
                b'^' => SyntaxKind::Caret,
                b'~' => SyntaxKind::Tilde,
                b'@' => SyntaxKind::At,
                b'$' => SyntaxKind::Dollar,
                b'#' => SyntaxKind::Hash,
                b'\\' => SyntaxKind::Backslash,
                _ => SyntaxKind::Error,
            };
            (i + 1, k, false)
        } else {
            // Advance by full UTF-8 character width so slicing stays valid
            let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
            (i + ch_len, SyntaxKind::Error, false)
        };

        let text = &source[tok_start..end];
        let start_u32 = u32::try_from(tok_start).unwrap_or(u32::MAX);
        let end_u32 = u32::try_from(end).unwrap_or(u32::MAX);
        advance_line_col(text, &mut line, &mut col);

        if is_lex_003 {
            diagnostics.push(CompilerDiagnostic {
                code: "NITPICK-LEX-003".to_owned(),
                severity: "error".to_owned(),
                message: format!(
                    "C-style prefix literal `{text}` is forbidden; use Nitpick base suffixes (`hex`, `bin`, `oct`)"
                ),
                rel_path: String::new(),
                range: LineColRange {
                    start_line: tok_line,
                    start_col: tok_col,
                    end_line: line,
                    end_col: col,
                },
            });
        }
        if let Some((code, message)) = literal_diag {
            diagnostics.push(CompilerDiagnostic {
                code: code.to_owned(),
                severity: "error".to_owned(),
                message: message.to_owned(),
                rel_path: String::new(),
                range: LineColRange {
                    start_line: tok_line,
                    start_col: tok_col,
                    end_line: line,
                    end_col: col,
                },
            });
        }

        tokens.push(LexToken {
            kind,
            text,
            start: start_u32,
            end: end_u32,
            line: tok_line,
            col: tok_col,
        });
        i = end;
    }

    (tokens, diagnostics)
}
