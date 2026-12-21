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

fn strip_optional_num_suffix(raw: &str) -> &str {
    for suffix in [
        "i4096", "i2048", "i1024", "i512", "i256", "i128", "i64", "i32", "i16", "i8", "u4096",
        "u2048", "u1024", "u512", "u256", "u128", "u64", "u32", "u16", "u8", "tbb256", "tbb128",
        "tbb64", "tbb32", "tbb16", "tbb8", "tfp256", "tfp128", "tfp64", "tfp32", "dim256",
        "char32", "char16", "char8", "f128", "f64", "f32",
    ] {
        if let Some(stem) = raw.strip_suffix(suffix) {
            return stem;
        }
    }
    raw
}

fn is_balanced_nonary_literal(raw: &[u8]) -> bool {
    let Ok(s) = std::str::from_utf8(raw) else {
        return false;
    };
    let stem = strip_optional_num_suffix(s);
    let digits = stem.strip_suffix("non").or_else(|| stem.strip_suffix('n'));
    let Some(digits) = digits else {
        return false;
    };
    !digits.is_empty()
        && digits.starts_with(|c: char| ('0'..='4').contains(&c))
        && digits
            .bytes()
            .all(|b| matches!(b, b'0'..=b'4' | b'a'..=b'd' | b'A'..=b'D' | b'_'))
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
                // `0x`/`0X` can never start a valid Nitpick literal.
                // `0b`/`0B`/`0o`/`0O` can start a valid suffixed hex/bin/oct
                // literal (`0BADhexu16`, `0binu8`, `0octu32`) or balanced nonary
                // (`0Bnon`, `0Bn`, D-147 leading 0 before digit `B`).
                let is_0x = matches!(prefix, b'x' | b'X');
                let suffixed = !is_0x
                    && (raw
                        .windows(3)
                        .any(|w| matches!(w, b"hex" | b"oct" | b"bin"))
                        || is_balanced_nonary_literal(raw));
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
            // One decimal point at most, and only on a decimal integer prefix:
            // `1.2.3f64` lexes as `1.2` + `.3f64`, and `0FFhex.5` is not a float.
            let next = bytes.get(end + 1).copied();
            let decimal_prefix = bytes[start..end]
                .iter()
                .all(|c| c.is_ascii_digit() || *c == b'_');
            if !seen_dot && decimal_prefix && next.is_some_and(|nb| nb.is_ascii_digit()) {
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

fn scan_raw_string(bytes: &[u8], start: usize) -> (usize, QuotedEnd) {
    // `start` points at `r`, `start + 1` points at `"`.
    let mut i = start + 2;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return (i + 1, QuotedEnd::Closed),
            b'\n' => return (i, QuotedEnd::Newline),
            _ => i += 1,
        }
    }
    (bytes.len(), QuotedEnd::Eof)
}

fn scan_multiline_string(bytes: &[u8], start: usize) -> (usize, bool) {
    // `start` points at the opening `"""`.
    let mut i = start + 3;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes.get(i..i + 3) == Some(b"\"\"\"") {
            return (i + 3, true);
        }
        i += 1;
    }
    (bytes.len(), false)
}

fn scan_template_string(bytes: &[u8], start: usize) -> (usize, bool) {
    let mut i = start + 1; // skip opening backtick
    let mut brace_stack: Vec<usize> = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if brace_stack.is_empty() {
            if b == b'\\' {
                i = (i + 2).min(bytes.len());
                continue;
            }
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
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < bytes.len() {
                i + 2
            } else {
                bytes.len()
            };
        } else if b == b'r' && bytes.get(i + 1) == Some(&b'"') {
            let (e, _) = scan_raw_string(bytes, i);
            i = e;
        } else if bytes.get(i..i + 3) == Some(b"\"\"\"") {
            let (e, _) = scan_multiline_string(bytes, i);
            i = e;
        } else if b == b'"' {
            let (e, _) = scan_quoted(bytes, i, b'"');
            i = e;
        } else if b == b'\'' {
            let (e, _) = scan_quoted(bytes, i, b'\'');
            i = e;
        } else if b == b'`' {
            let (e, _) = scan_template_string(bytes, i);
            i = e;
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

/// How many characters a closed char literal holds, counting `\xHH`, `\u{...}`
/// and standard single-char escapes as one character each.
fn char_literal_len(text: &str) -> Option<usize> {
    let inner = text.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut count = 0usize;
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        count += 1;
        if ch == '\\' {
            match chars.next() {
                Some('x') => {
                    for _ in 0..2 {
                        if chars.peek().is_some_and(char::is_ascii_hexdigit) {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                }
                Some('u') if chars.peek() == Some(&'{') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if c == '}' {
                            break;
                        }
                    }
                }
                _ => {}
            }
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
                literal_diag = Some(("NITPICK-LEX-002", "unterminated block comment"));
            }
            (e, SyntaxKind::BlockComment, false)
        } else if b == b'`' {
            let (e, closed) = scan_template_string(bytes, i);
            if !closed {
                literal_diag = Some(("NITPICK-LEX-006", "unterminated template literal"));
            }
            (e, SyntaxKind::TemplateString, false)
        } else if b == b'r' && bytes.get(i + 1) == Some(&b'"') {
            let (e, end_kind) = scan_raw_string(bytes, i);
            literal_diag = match end_kind {
                QuotedEnd::Closed => None,
                QuotedEnd::Newline => Some(("NITPICK-LEX-005", "newline in a raw string literal")),
                QuotedEnd::Eof => Some(("NITPICK-LEX-005", "unterminated raw string literal")),
            };
            (e, SyntaxKind::StringLit, false)
        } else if bytes.get(i..i + 3) == Some(b"\"\"\"") {
            let (e, closed) = scan_multiline_string(bytes, i);
            if !closed {
                literal_diag = Some(("NITPICK-LEX-005", "unterminated multi-line string literal"));
            }
            (e, SyntaxKind::StringLit, false)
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
                QuotedEnd::Closed => match char_literal_len(&source[i..e]) {
                    Some(1) => None,
                    Some(0) => Some(("NITPICK-LEX-008", "empty character literal")),
                    _ => Some((
                        "NITPICK-LEX-008",
                        "a character literal holds exactly one character; this one holds more",
                    )),
                },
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
        } else if source[i..].starts_with("..*") {
            (i + 3, SyntaxKind::DotDotStar, false)
        } else if source[i..].starts_with("..^") {
            (i + 3, SyntaxKind::DotDotCaret, false)
        } else if source[i..].starts_with("<=>") {
            (i + 3, SyntaxKind::Spaceship, false)
        } else if source[i..].starts_with("??!") {
            (i + 3, SyntaxKind::CoalesceTrap, false)
        } else if source[i..].starts_with("+%=") {
            (i + 3, SyntaxKind::PlusPercentEq, false)
        } else if source[i..].starts_with("-%=") {
            (i + 3, SyntaxKind::MinusPercentEq, false)
        } else if source[i..].starts_with("*%=") {
            (i + 3, SyntaxKind::StarPercentEq, false)
        } else if source[i..].starts_with("<<=") {
            (i + 3, SyntaxKind::ShlEq, false)
        } else if source[i..].starts_with(">>=") {
            (i + 3, SyntaxKind::ShrEq, false)
        } else if source[i..].starts_with("?!") {
            (i + 2, SyntaxKind::TrapUnwrap, false)
        } else if source[i..].starts_with("?|") {
            (i + 2, SyntaxKind::DefaultUnwrap, false)
        } else if source[i..].starts_with("??") {
            (i + 2, SyntaxKind::Coalesce, false)
        } else if source[i..].starts_with("?.") {
            (i + 2, SyntaxKind::QuestionDot, false)
        } else if source[i..].starts_with("+%") {
            (i + 2, SyntaxKind::PlusPercent, false)
        } else if source[i..].starts_with("-%") {
            (i + 2, SyntaxKind::MinusPercent, false)
        } else if source[i..].starts_with("*%") {
            (i + 2, SyntaxKind::StarPercent, false)
        } else if source[i..].starts_with("|>") {
            (i + 2, SyntaxKind::PipeRight, false)
        } else if source[i..].starts_with("<|") {
            (i + 2, SyntaxKind::PipeLeft, false)
        } else if source[i..].starts_with("++") {
            (i + 2, SyntaxKind::PlusPlus, false)
        } else if source[i..].starts_with("--") {
            (i + 2, SyntaxKind::MinusMinus, false)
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
