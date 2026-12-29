//! The Nitpick lexer, written to agree with the compiler's own.
//!
//! Every rule here follows `src/frontend/lexer.npk`, `operators.npk`,
//! `numeric.npk` and `escapes.npk` of the Nitpick compiler: which bytes form a
//! token, where a literal ends, and which of the nine lexical diagnostics
//! (`NITPICK-LEX-001` to `-009`) a piece of text earns. `tools/lexer-parity`
//! compares the two lexers token by token over a checkout of the compiler.
//!
//! Three things differ on purpose, none of which changes where a token of a
//! valid program begins or ends:
//!
//! - this lexer is lossless, so whitespace and comments are tokens;
//! - a template literal is one token from its opening backtick to its closing
//!   one, interpolations included, where the compiler emits a token per part;
//! - a broken literal keeps its literal kind (a string that never closes is
//!   still a `StringLit`), so an editor can go on colouring it.

use nitpick_proto::domain::{CompilerDiagnostic, LineColRange};

use crate::keywords::is_keyword;
use crate::line_index::LineIndex;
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

/// A diagnostic as the scan finds it: byte offsets, turned into a line and
/// column range once the whole file is lexed.
#[derive(Debug)]
struct RawDiag {
    code: &'static str,
    message: String,
    start: usize,
    end: usize,
}

/// Interpolations nest (a template inside `&{ … }` inside a template); past
/// this depth a nested backtick is read as text. The compiler tracks eight
/// levels, and no real program comes near either number. The bound keeps a
/// hostile file from recursing the scan off the stack.
const MAX_TEMPLATE_DEPTH: usize = 32;

/// Every operator and punctuation spelling, longest first within each length,
/// exactly the compiler's table (`operators.npk`). Longest match wins:
/// `<=>` beats `<=`, `..*` beats `..`, `=>!` beats `=>`, `!!!` beats `!`.
const OPERATORS_3: &[(&str, SyntaxKind)] = &[
    ("!!!", SyntaxKind::TrapPanic),
    ("$$i", SyntaxKind::BorrowImm),
    ("$$m", SyntaxKind::BorrowMut),
    ("*%=", SyntaxKind::StarWrapEq),
    ("+%=", SyntaxKind::PlusWrapEq),
    ("-%=", SyntaxKind::MinusWrapEq),
    ("..*", SyntaxKind::DotDotStar),
    ("...", SyntaxKind::DotDotDot),
    ("..^", SyntaxKind::DotDotCaret),
    ("<<=", SyntaxKind::ShlEq),
    ("<=>", SyntaxKind::Spaceship),
    ("=>!", SyntaxKind::CastUnchecked),
    (">>=", SyntaxKind::ShrEq),
    ("??!", SyntaxKind::QuestionQuestionBang),
];

const OPERATORS_2: &[(&str, SyntaxKind)] = &[
    ("!=", SyntaxKind::BangEq),
    ("%=", SyntaxKind::PercentEq),
    ("&&", SyntaxKind::AmpAmp),
    ("&=", SyntaxKind::AmpEq),
    ("*%", SyntaxKind::StarWrap),
    ("*=", SyntaxKind::StarEq),
    ("+%", SyntaxKind::PlusWrap),
    ("++", SyntaxKind::PlusPlus),
    ("+=", SyntaxKind::PlusEq),
    ("-%", SyntaxKind::MinusWrap),
    ("--", SyntaxKind::MinusMinus),
    ("-=", SyntaxKind::MinusEq),
    ("->", SyntaxKind::FatPtr),
    ("..", SyntaxKind::DotDot),
    ("/=", SyntaxKind::SlashEq),
    ("<-", SyntaxKind::DerefOp),
    ("<<", SyntaxKind::Shl),
    ("<=", SyntaxKind::LtEq),
    ("<|", SyntaxKind::PipeBack),
    ("==", SyntaxKind::EqEq),
    ("=>", SyntaxKind::CastWide),
    (">=", SyntaxKind::GtEq),
    (">>", SyntaxKind::Shr),
    ("?!", SyntaxKind::TrapUnwrap),
    ("?.", SyntaxKind::QuestionDot),
    ("??", SyntaxKind::QuestionQuestion),
    ("?|", SyntaxKind::DefaultUnwrap),
    ("^=", SyntaxKind::CaretEq),
    ("_!", SyntaxKind::RawOp),
    ("_?", SyntaxKind::DropOp),
    ("_^", SyntaxKind::RelayOp),
    ("_~", SyntaxKind::DiscardOp),
    ("|=", SyntaxKind::PipeEq),
    ("|>", SyntaxKind::PipeFwd),
    ("||", SyntaxKind::PipePipe),
];

fn single_char_kind(b: u8) -> Option<SyntaxKind> {
    Some(match b {
        b'!' => SyntaxKind::Bang,
        b'#' => SyntaxKind::Hash,
        b'$' => SyntaxKind::Dollar,
        b'%' => SyntaxKind::Percent,
        b'&' => SyntaxKind::Amp,
        b'(' => SyntaxKind::LParen,
        b')' => SyntaxKind::RParen,
        b'*' => SyntaxKind::Star,
        b'+' => SyntaxKind::Plus,
        b',' => SyntaxKind::Comma,
        b'-' => SyntaxKind::Minus,
        b'.' => SyntaxKind::Dot,
        b'/' => SyntaxKind::Slash,
        b':' => SyntaxKind::Colon,
        b';' => SyntaxKind::Semi,
        b'<' => SyntaxKind::LAngle,
        b'=' => SyntaxKind::Eq,
        b'>' => SyntaxKind::RAngle,
        b'?' => SyntaxKind::Question,
        b'@' => SyntaxKind::At,
        b'[' => SyntaxKind::LBracket,
        b']' => SyntaxKind::RBracket,
        b'^' => SyntaxKind::Caret,
        b'{' => SyntaxKind::LBrace,
        b'|' => SyntaxKind::Pipe,
        b'}' => SyntaxKind::RBrace,
        b'~' => SyntaxKind::Tilde,
        _ => return None,
    })
}

/// The operator or punctuation token at `at`, if one starts there. A backtick
/// is in the compiler's table too; here it opens a template before this runs.
fn operator_at(bytes: &[u8], at: usize) -> Option<(usize, SyntaxKind)> {
    let rest = bytes.get(at..)?;
    for (table, len) in [(OPERATORS_3, 3usize), (OPERATORS_2, 2usize)] {
        if let Some(head) = rest.get(..len) {
            if let Some((_, kind)) = table.iter().find(|(text, _)| text.as_bytes() == head) {
                return Some((len, *kind));
            }
        }
    }
    single_char_kind(*rest.first()?).map(|kind| (1, kind))
}

/// The four bytes the compiler skips between tokens. A form feed or a
/// vertical tab is not among them: it is an unexpected character.
fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_part(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// The byte at `at`, or 0 past the end. The compiler reads its source the
/// same way, which is why a NUL byte inside a literal ends it like the end of
/// the file does.
fn peek(bytes: &[u8], at: usize) -> u8 {
    bytes.get(at).copied().unwrap_or(0)
}

// --- escapes ------------------------------------------------------------------

fn hex_value(b: u8) -> Option<u32> {
    char::from(b).to_digit(16)
}

/// Length in bytes of the escape sequence whose backslash is at `at`, or
/// `None` when it is not one of `\n \r \t \\ \" \' \0 \xHH \u{H…}`. `text` is
/// what the escape must fit inside: a string's content, or the whole file for
/// a character literal.
fn escape_len(text: &[u8], at: usize) -> Option<usize> {
    let kind = *text.get(at + 1)?;
    match kind {
        b'n' | b'r' | b't' | b'\\' | b'"' | b'\'' | b'0' => Some(2),
        b'x' => {
            // Exactly two hex digits, with a byte left after them.
            if at + 3 >= text.len() {
                return None;
            }
            hex_value(text[at + 2])?;
            hex_value(text[at + 3])?;
            Some(4)
        }
        b'u' => {
            if text.get(at + 2) != Some(&b'{') {
                return None;
            }
            let mut value: u32 = 0;
            let mut seen_digit = false;
            let mut i = at + 3;
            while let Some(&b) = text.get(i) {
                if b == b'}' {
                    return (seen_digit && value <= 0x0010_FFFF).then_some(i - at + 1);
                }
                // Saturating keeps a long run of digits "too large" without
                // wrapping back into range.
                value = value.saturating_mul(16).saturating_add(hex_value(b)?);
                seen_digit = true;
                i += 1;
            }
            None
        }
        _ => None,
    }
}

/// What a string literal stands for, with its escapes decoded. `None` for
/// anything that is not one whole literal, and where it is no text.
pub fn string_value(literal: &str) -> Option<String> {
    let content = literal.strip_prefix('"')?.strip_suffix('"')?.as_bytes();
    let mut bytes = Vec::with_capacity(content.len());
    let mut at = 0;
    while let Some(&byte) = content.get(at) {
        if byte != b'\\' {
            bytes.push(byte);
            at += 1;
            continue;
        }
        let escape = content.get(at..at + escape_len(content, at)?)?;
        at += escape.len();
        // The digits of `\x41` and `\u{41}`.
        let digits = || std::str::from_utf8(escape.get(2..)?).ok();
        match escape[1] {
            b'n' => bytes.push(b'\n'),
            b'r' => bytes.push(b'\r'),
            b't' => bytes.push(b'\t'),
            b'0' => bytes.push(0),
            b'x' => bytes.push(u8::from_str_radix(digits()?, 16).ok()?),
            b'u' => {
                let code = digits()?.trim_matches(['{', '}']);
                let character = char::from_u32(u32::from_str_radix(code, 16).ok()?)?;
                bytes.extend(character.encode_utf8(&mut [0; 4]).as_bytes());
            }
            itself => bytes.push(itself),
        }
    }
    String::from_utf8(bytes).ok()
}

/// Whether every backslash in a string's content starts a real escape.
fn escapes_are_valid(content: &[u8]) -> bool {
    let mut i = 0;
    while i < content.len() {
        if content[i] == b'\\' {
            match escape_len(content, i) {
                Some(len) => i += len,
                None => return false,
            }
        } else {
            i += 1;
        }
    }
    true
}

// --- numbers ------------------------------------------------------------------

/// The type suffixes a literal may end in (`num_width.npk`).
const TYPE_SUFFIXES: &[&str] = &[
    "i8", "u8", "f32", "f64", "i16", "i32", "i64", "u16", "u32", "u64", "f128", "i128", "i256",
    "i512", "tbb8", "u128", "u256", "u512", "char8", "i1024", "i2048", "i4096", "tbb16", "tbb32",
    "tbb64", "tfp32", "tfp64", "u1024", "u2048", "u4096", "char16", "char32", "dim256", "tbb128",
    "tbb256", "tfp128", "tfp256",
];

fn is_type_suffix(text: &[u8]) -> bool {
    TYPE_SUFFIXES.iter().any(|s| s.as_bytes() == text)
}

/// Length of the longest type suffix `run` ends in that leaves something in
/// front of it, or 0.
fn type_suffix_len(run: &[u8]) -> usize {
    (2..=6)
        .rev()
        .find(|&n| run.len() > n && is_type_suffix(&run[run.len() - n..]))
        .unwrap_or(0)
}

/// The base an integer literal is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumBase {
    Decimal,
    Hex,
    Binary,
    Octal,
    /// Balanced ternary: `0`, `1` and `T` for minus one.
    Ternary,
    /// Balanced nonary: `0` to `4` and `A` to `D` for minus one to minus four.
    Nonary,
}

/// The base suffix `body` ends in and its length, longest first, so `tri`
/// beats `t` and `non` beats `n`.
fn base_suffix(body: &[u8]) -> (NumBase, usize) {
    const SUFFIXES: &[(&str, NumBase)] = &[
        ("hex", NumBase::Hex),
        ("bin", NumBase::Binary),
        ("oct", NumBase::Octal),
        ("ter", NumBase::Ternary),
        ("tri", NumBase::Ternary),
        ("non", NumBase::Nonary),
        ("t", NumBase::Ternary),
        ("n", NumBase::Nonary),
    ];
    SUFFIXES
        .iter()
        .find(|(text, _)| body.ends_with(text.as_bytes()))
        .map_or((NumBase::Decimal, 0), |(text, base)| (*base, text.len()))
}

/// A digit's value in `base`, or `None` when the base has no such digit.
fn digit_value(b: u8, base: NumBase) -> Option<i64> {
    match base {
        NumBase::Ternary => match b {
            b'0' => Some(0),
            b'1' => Some(1),
            b'T' | b't' => Some(-1),
            _ => None,
        },
        NumBase::Nonary => match b {
            b'0'..=b'4' => Some(i64::from(b - b'0')),
            b'a'..=b'd' => Some(-i64::from(b - b'a' + 1)),
            b'A'..=b'D' => Some(-i64::from(b - b'A' + 1)),
            _ => None,
        },
        NumBase::Decimal | NumBase::Hex | NumBase::Binary | NumBase::Octal => {
            let radix = match base {
                NumBase::Hex => 16,
                NumBase::Binary => 2,
                NumBase::Octal => 8,
                _ => 10,
            };
            hex_value(b).filter(|v| *v < radix).map(i64::from)
        }
    }
}

/// What is wrong with an integer literal, if anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntFault {
    /// A character the literal's base has no digit for (`8t`, `5i7`, `0x1F`).
    BadDigit,
    /// The digit run ends in a `_` (`10_`, `1_i32`).
    BadSeparator,
    /// Outside the 64-bit literal envelope.
    TooLarge,
}

/// An integer literal's value and the parts it is written with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntLiteral<'a> {
    pub value: i64,
    pub base: NumBase,
    /// The digits as written, separators included, without any suffix.
    pub digits: &'a str,
    /// The type suffix as written (`i32`, `tbb8`), or the empty string.
    pub type_suffix: &'a str,
}

/// Reads an integer literal the way the compiler does: `97i32`, `1_000`,
/// `0FFhexu8`, `1T0t`, `4Anon`. `None` for anything the compiler would not
/// accept as one integer literal token, including a value outside its
/// 64-bit envelope.
///
/// This is the one reader of literal values in the workspace, so that the
/// exit statuses, the limit rules and the editor all agree with `npkc` on
/// what `10t` or `0FFhex` is worth.
pub fn int_literal(text: &str) -> Option<IntLiteral<'_>> {
    let run = text.as_bytes();
    if !run.first().is_some_and(u8::is_ascii_digit) || !run.iter().copied().all(is_ident_part) {
        return None;
    }
    let (value, base, digits_len, suffix_len) = int_scan(run).ok()?;
    Some(IntLiteral {
        value,
        base,
        digits: &text[..digits_len],
        type_suffix: &text[text.len() - suffix_len..],
    })
}

/// Reads one maximal `[0-9a-zA-Z_]` run that begins with a digit, the way
/// `num_scan` does: a type suffix, then a base suffix, then the digits.
fn int_fault(run: &[u8]) -> Option<IntFault> {
    int_scan(run).err()
}

/// The value of such a run, its base, and the lengths of its digits and of
/// its type suffix.
fn int_scan(run: &[u8]) -> Result<(i64, NumBase, usize, usize), IntFault> {
    let suffix_len = type_suffix_len(run);
    let body = &run[..run.len() - suffix_len];
    let (base, base_len) = base_suffix(body);
    let digits = &body[..body.len() - base_len];
    // A run begins with a digit and a suffix never takes the whole of it, so
    // there is always at least one digit here.
    let radix: i64 = match base {
        NumBase::Hex => 16,
        NumBase::Binary => 2,
        NumBase::Octal => 8,
        NumBase::Ternary => 3,
        NumBase::Nonary => 9,
        NumBase::Decimal => 10,
    };
    let balanced = matches!(base, NumBase::Ternary | NumBase::Nonary);
    let mut acc: i64 = 0;
    let mut over = false;
    for &b in digits {
        if b == b'_' {
            continue;
        }
        let Some(d) = digit_value(b, base) else {
            return Err(IntFault::BadDigit);
        };
        // Overflow is detected before the multiplication, exactly as the
        // compiler does it; the balanced bases keep a margin of four at each
        // end because their digits can be negative.
        if balanced {
            if acc > 9_223_372_036_854_775_803 / radix || acc < -9_223_372_036_854_775_804 / radix {
                over = true;
            }
        } else if acc > (i64::MAX - d) / radix {
            over = true;
        }
        if !over {
            acc = acc * radix + d;
        }
    }
    if digits.last() == Some(&b'_') {
        return Err(IntFault::BadSeparator);
    }
    if over {
        return Err(IntFault::TooLarge);
    }
    Ok((acc, base, digits.len(), suffix_len))
}

/// A float literal found by `float_scan`: where its numeric body and its
/// suffix end, and whether a digit run of the body ends in a `_`.
#[derive(Debug, Clone, Copy)]
struct FloatScan {
    body_end: usize,
    tail_end: usize,
    bad_separator: bool,
}

fn skip_digit_run(bytes: &[u8], mut at: usize) -> usize {
    while bytes
        .get(at)
        .is_some_and(|b| b.is_ascii_digit() || *b == b'_')
    {
        at += 1;
    }
    at
}

fn run_ends_in_digit(bytes: &[u8], from: usize, to: usize) -> bool {
    to <= from || bytes[to - 1] != b'_'
}

/// `FloatLiteral ::= DecimalLiteral "." DecimalLiteral Exponent? TypeSuffix?`
/// as `num_float_scan` reads it. `start` is the literal's first byte and `dot`
/// the byte after its first `[0-9a-zA-Z_]` run, where a float's dot stands.
fn float_scan(bytes: &[u8], start: usize, dot: usize) -> Option<FloatScan> {
    // A float needs a digit after the dot (`0...4` is a range) and nothing but
    // decimal digits before it (`0FFhex.5` and `12i32.5` are an integer, a dot
    // and an integer).
    if dot + 1 >= bytes.len() || bytes[dot] != b'.' || !bytes[dot + 1].is_ascii_digit() {
        return None;
    }
    if !bytes[start..dot]
        .iter()
        .all(|b| b.is_ascii_digit() || *b == b'_')
    {
        return None;
    }
    let mut p = skip_digit_run(bytes, dot + 1);
    let mut seps = run_ends_in_digit(bytes, start, dot) && run_ends_in_digit(bytes, dot + 1, p);
    // The exponent is `e`, an optional sign and a digit, all three looked at
    // before any is taken: `3.5e-x` is the literal `3.5e`, a minus and a name.
    if matches!(peek(bytes, p), b'e' | b'E') {
        let mut q = p + 1;
        if matches!(peek(bytes, q), b'+' | b'-') {
            q += 1;
        }
        if peek(bytes, q).is_ascii_digit() {
            p = skip_digit_run(bytes, q);
            seps &= run_ends_in_digit(bytes, q, p);
        }
    }
    let body_end = p;
    while bytes.get(p).is_some_and(|b| is_ident_part(*b)) {
        p += 1;
    }
    // A dangling exponent sign before a terminator belongs to the tail:
    // `1.5e+;` is the literal `1.5e+` with a bad tail.
    if p == body_end + 1
        && p < bytes.len()
        && matches!(bytes[body_end], b'e' | b'E')
        && matches!(bytes[p], b'+' | b'-')
        && (p + 1 >= bytes.len() || matches!(bytes[p + 1], b';' | b')' | b']' | b'}' | b','))
    {
        p += 1;
    }
    Some(FloatScan {
        body_end,
        tail_end: p,
        bad_separator: !seps,
    })
}

/// Whether a digit-led run is a C-style prefixed literal (`0xFF`, `0b1010`,
/// `0o755`), which Nitpick spells with a suffix instead. Only asked of a run
/// the integer scan already refused, so `0binu8` and `0BADhexu16` never get
/// here.
fn is_c_style_prefix(run: &[u8]) -> bool {
    run.len() > 2 && run[0] == b'0' && matches!(run[1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
}

const BAD_SEPARATOR_MESSAGE: &str =
    "a numeral's digit run ends in a digit: a `_` separates digits and never ends a run";

// --- the scan -----------------------------------------------------------------

struct Scanner<'a> {
    source: &'a str,
    bytes: &'a [u8],
    diags: Vec<RawDiag>,
    /// The code inside each template interpolation met so far.
    template_code: Vec<TemplateCode>,
}

/// The code between one `&{` of a template literal and its `}`.
#[derive(Debug, Clone, Copy)]
struct TemplateCode {
    start: usize,
    end: usize,
    /// The nesting depth of the template literal it is written in.
    depth: usize,
}

impl<'a> Scanner<'a> {
    fn report(&mut self, code: &'static str, message: impl Into<String>, start: usize, end: usize) {
        self.diags.push(RawDiag {
            code,
            message: message.into(),
            start,
            end,
        });
    }

    /// The token that starts at `i`, as its end offset and kind. `depth` is
    /// how many templates the scan is already inside.
    fn scan_token(&mut self, i: usize, depth: usize) -> (usize, SyntaxKind) {
        let bytes = self.bytes;
        let b = bytes[i];

        if is_space(b) {
            let mut e = i + 1;
            while e < bytes.len() && is_space(bytes[e]) {
                e += 1;
            }
            return (e, SyntaxKind::Whitespace);
        }
        // A NUL byte ends a comment as the end of the file does: that is how
        // the compiler reads its source (see `peek`), odd as it is.
        if b == b'/' && peek(bytes, i + 1) == b'/' {
            let mut e = i + 2;
            while !matches!(peek(bytes, e), 0 | b'\n') {
                e += 1;
            }
            return (e, SyntaxKind::LineComment);
        }
        if b == b'/' && peek(bytes, i + 1) == b'*' {
            // Block comments do not nest.
            let mut e = i + 2;
            loop {
                match peek(bytes, e) {
                    0 => {
                        self.report("NITPICK-LEX-002", "unterminated block comment", i, i + 2);
                        return (e.min(bytes.len()), SyntaxKind::BlockComment);
                    }
                    b'*' if peek(bytes, e + 1) == b'/' => {
                        return (e + 2, SyntaxKind::BlockComment);
                    }
                    _ => e += 1,
                }
            }
        }
        // `_?`, `_!`, `_~` and `_^` are operators, resolved before identifiers
        // that begin with an underscore.
        if b == b'_' {
            let kind = match peek(bytes, i + 1) {
                b'?' => Some(SyntaxKind::DropOp),
                b'!' => Some(SyntaxKind::RawOp),
                b'~' => Some(SyntaxKind::DiscardOp),
                b'^' => Some(SyntaxKind::RelayOp),
                _ => None,
            };
            if let Some(kind) = kind {
                return (i + 2, kind);
            }
        }
        if b == b'`' {
            return (self.scan_template(i, depth), SyntaxKind::TemplateString);
        }
        // A raw string comes before identifiers: `r"…"` is not the name `r`
        // followed by a string.
        if b == b'r' && peek(bytes, i + 1) == b'"' {
            return (self.scan_raw_string(i), SyntaxKind::RawStringLit);
        }
        if b == b'"' {
            return self.scan_string(i);
        }
        if b == b'\'' {
            return self.scan_char(i);
        }
        if is_ident_start(b) || b.is_ascii_digit() {
            let mut e = i + 1;
            while e < bytes.len() && is_ident_part(bytes[e]) {
                e += 1;
            }
            if b.is_ascii_digit() {
                return self.scan_number(i, e);
            }
            let kind = if is_keyword(&self.source[i..e]) {
                SyntaxKind::Keyword
            } else {
                SyntaxKind::Ident
            };
            return (e, kind);
        }
        if let Some((len, kind)) = operator_at(bytes, i) {
            return (i + len, kind);
        }

        // Anything else is one mistake, however many bytes it takes: the run
        // goes on until something the lexer knows begins.
        let mut e = i + 1;
        while e < bytes.len() {
            let r = bytes[e];
            if r == 0
                || is_space(r)
                || is_ident_start(r)
                || r.is_ascii_digit()
                || matches!(r, b'"' | b'\'' | b'`')
                || operator_at(bytes, e).is_some()
            {
                break;
            }
            e += 1;
        }
        self.report("NITPICK-LEX-001", "unexpected character", i, e);
        (e, SyntaxKind::Error)
    }

    fn scan_number(&mut self, start: usize, run_end: usize) -> (usize, SyntaxKind) {
        let bytes = self.bytes;
        if let Some(float) = float_scan(bytes, start, run_end) {
            let tail = &bytes[float.body_end..float.tail_end];
            if float.bad_separator {
                self.report(
                    "NITPICK-LEX-009",
                    BAD_SEPARATOR_MESSAGE,
                    start,
                    float.tail_end,
                );
            } else if !tail.is_empty() && !is_type_suffix(tail) {
                let tail = &self.source[float.body_end..float.tail_end];
                self.report(
                    "NITPICK-LEX-009",
                    format!(
                        "`{tail}` is not a literal suffix: a float literal ends in `f32`, `f64`, a `tfp` width or `dim256`, or in nothing"
                    ),
                    start,
                    float.tail_end,
                );
            }
            return (float.tail_end, SyntaxKind::FloatLit);
        }
        let run = &bytes[start..run_end];
        match int_fault(run) {
            None => (run_end, SyntaxKind::IntLit),
            Some(IntFault::BadDigit) if is_c_style_prefix(run) => {
                let text = &self.source[start..run_end];
                self.report(
                    "NITPICK-LEX-003",
                    format!(
                        "C-style prefix literal `{text}` is forbidden; use Nitpick base suffixes (`hex`, `bin`, `oct`)"
                    ),
                    start,
                    run_end,
                );
                (run_end, SyntaxKind::InvalidPrefixNum)
            }
            Some(fault) => {
                let (code, message) = match fault {
                    IntFault::BadDigit => ("NITPICK-LEX-003", "digit is not valid for this base"),
                    IntFault::BadSeparator => ("NITPICK-LEX-003", BAD_SEPARATOR_MESSAGE),
                    IntFault::TooLarge => (
                        "NITPICK-LEX-004",
                        "this literal is outside the 64-bit literal envelope; a type's outermost values are constructed arithmetically, not spelled",
                    ),
                };
                self.report(code, message, start, run_end);
                (run_end, SyntaxKind::IntLit)
            }
        }
    }

    /// `r"…"`: no escapes at all, ended by the next `"`, on any line.
    fn scan_raw_string(&mut self, start: usize) -> usize {
        let bytes = self.bytes;
        let mut i = start + 2;
        loop {
            match peek(bytes, i) {
                0 => {
                    self.report(
                        "NITPICK-LEX-005",
                        "unterminated raw string literal",
                        start,
                        start + 2,
                    );
                    return i.min(bytes.len());
                }
                b'"' => return i + 1,
                _ => i += 1,
            }
        }
    }

    /// A plain `"…"` string or a block `"""…"""` string.
    fn scan_string(&mut self, start: usize) -> (usize, SyntaxKind) {
        let bytes = self.bytes;
        let block = peek(bytes, start + 1) == b'"' && peek(bytes, start + 2) == b'"';
        if !block && peek(bytes, start + 1) == b'"' {
            // The two quotes were the whole literal.
            return (start + 2, SyntaxKind::StringLit);
        }
        let kind = if block {
            SyntaxKind::BlockStringLit
        } else {
            SyntaxKind::StringLit
        };
        let content_start = start + if block { 3 } else { 1 };
        let mut i = content_start;
        loop {
            let q = peek(bytes, i);
            if q == 0 {
                // The end of the file. Only the opening quotes are marked, so
                // the squiggle does not run to the last line.
                self.report(
                    "NITPICK-LEX-005",
                    "unterminated string literal",
                    start,
                    content_start,
                );
                return (i.min(bytes.len()), kind);
            }
            if block {
                // A block string ends at the first `"""` and nowhere sooner.
                if q == b'"' && peek(bytes, i + 1) == b'"' && peek(bytes, i + 2) == b'"' {
                    break;
                }
            } else {
                if q == b'\n' {
                    // The closing quote is almost certainly missing. Stopping
                    // here keeps the rest of the file out of the literal.
                    self.report("NITPICK-LEX-005", "newline in a string literal", start, i);
                    return (i, kind);
                }
                if q == b'"' {
                    break;
                }
            }
            // A backslash takes the next byte with it, whatever it is.
            i += if q == b'\\' { 2 } else { 1 };
        }
        let content_end = i.min(bytes.len());
        let end = (content_end + if block { 3 } else { 1 }).min(bytes.len());
        if !escapes_are_valid(&bytes[content_start..content_end]) {
            self.report("NITPICK-LEX-007", "invalid escape sequence", start, end);
        }
        (end, kind)
    }

    /// `'c'`: one escape sequence or one character between the quotes.
    fn scan_char(&mut self, start: usize) -> (usize, SyntaxKind) {
        let bytes = self.bytes;
        let mut p = start + 1;
        if peek(bytes, p) == b'\\' {
            match escape_len(bytes, p) {
                Some(len) => p += len,
                None => {
                    // The compiler stops at the quote and reads on from the
                    // backslash, which is then an unexpected character.
                    self.report("NITPICK-LEX-007", "invalid escape sequence", start, p);
                    return (p, SyntaxKind::Error);
                }
            }
        } else {
            match self.source[p..].chars().next() {
                Some(ch) => p += ch.len_utf8(),
                None => {
                    self.report(
                        "NITPICK-LEX-008",
                        "unterminated character literal",
                        start,
                        p,
                    );
                    return (p, SyntaxKind::CharLit);
                }
            }
        }
        if peek(bytes, p) == b'\'' {
            return (p + 1, SyntaxKind::CharLit);
        }
        let next = peek(bytes, p);
        if next == 0 || next == b'\n' {
            self.report(
                "NITPICK-LEX-008",
                "unterminated character literal",
                start,
                p,
            );
            return (p.min(bytes.len()), SyntaxKind::CharLit);
        }
        // More than one character. Resync past the closing quote on this
        // line, so the rest of `'ab'` is not read as a second literal.
        let mut e = p;
        loop {
            let b = peek(bytes, e);
            if b == 0 || b == b'\n' {
                break;
            }
            e += 1;
            if b == b'\'' {
                break;
            }
        }
        // `e` stepped over whole bytes and stopped after an ASCII quote or
        // before an ASCII newline, or at the end: always a char boundary.
        let e = e.min(bytes.len());
        self.report(
            "NITPICK-LEX-008",
            "a character literal holds exactly one character; this one holds more",
            start,
            e,
        );
        (e, SyntaxKind::CharLit)
    }

    /// A template literal from its opening backtick. Its text has no escapes
    /// (a backslash is a backslash) and ends at the next backtick; `&{` opens
    /// an interpolation, which is ordinary code up to its matching `}`.
    fn scan_template(&mut self, start: usize, depth: usize) -> usize {
        let bytes = self.bytes;
        let mut i = start + 1;
        // Where the current stretch of template text began.
        let mut part_start = i;
        loop {
            match peek(bytes, i) {
                0 => {
                    // The compiler reports a template that stops mid-text. One
                    // whose text has not begun when the file ends (a lone
                    // backtick as the last byte, or the file ending right
                    // after an interpolation) it leaves to its parser.
                    if i < bytes.len() || i > part_start {
                        self.report(
                            "NITPICK-LEX-006",
                            "unterminated template literal",
                            start,
                            start + 1,
                        );
                    }
                    return i.min(bytes.len());
                }
                b'`' => return i + 1,
                b'&' if peek(bytes, i + 1) == b'{' => {
                    i += 2;
                    // The interpolation: tokens up to the brace that balances
                    // its `&{`. A string, a comment or a nested template in
                    // there is read as such, so a `}` inside one does not
                    // close it. At the end of the file the compiler says
                    // nothing here and leaves the complaint to its parser.
                    let code_start = i;
                    let mut braces: usize = 1;
                    while braces > 0 {
                        if i >= bytes.len() {
                            self.template_code.push(TemplateCode {
                                start: code_start,
                                end: bytes.len(),
                                depth,
                            });
                            return bytes.len();
                        }
                        let (end, kind) = if bytes[i] == b'`' && depth >= MAX_TEMPLATE_DEPTH {
                            (i + 1, SyntaxKind::Error)
                        } else {
                            self.scan_token(i, depth + 1)
                        };
                        match kind {
                            SyntaxKind::LBrace => braces += 1,
                            SyntaxKind::RBrace => braces -= 1,
                            _ => {}
                        }
                        i = end;
                    }
                    self.template_code.push(TemplateCode {
                        start: code_start,
                        end: i - 1,
                        depth,
                    });
                    part_start = i;
                }
                _ => i += 1,
            }
        }
    }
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
    let (tokens, scanner) = scan_all(source);
    let diagnostics = if scanner.diags.is_empty() {
        Vec::new()
    } else {
        let index = LineIndex::new(source);
        scanner
            .diags
            .into_iter()
            .map(|d| {
                let (start_line, start_col) = index.line_col(d.start);
                let (end_line, end_col) = index.line_col(d.end.max(d.start));
                CompilerDiagnostic {
                    code: d.code.to_owned(),
                    severity: "error".to_owned(),
                    message: d.message,
                    rel_path: String::new(),
                    range: LineColRange {
                        start_line,
                        start_col,
                        end_line,
                        end_col,
                    },
                }
            })
            .collect()
    };

    (tokens, diagnostics)
}

/// The tokens of `source`, and the scanner with what it noted on the way.
fn scan_all(source: &str) -> (Vec<LexToken<'_>>, Scanner<'_>) {
    let mut scanner = Scanner {
        source,
        bytes: source.as_bytes(),
        diags: Vec::new(),
        template_code: Vec::new(),
    };
    let mut tokens = Vec::new();
    let mut i: usize = 0;
    let mut line: u32 = 1;
    let mut col: u32 = 1;

    while i < source.len() {
        let (end, kind) = scanner.scan_token(i, 0);
        // Every scan moves forward and stops at an ASCII delimiter or the end
        // of the text. This guards the slice below should one ever not.
        let mut end = end.clamp(i + 1, source.len());
        while !source.is_char_boundary(end) {
            end += 1;
        }
        let text = &source[i..end];
        tokens.push(LexToken {
            kind,
            text,
            start: u32::try_from(i).unwrap_or(u32::MAX),
            end: u32::try_from(end).unwrap_or(u32::MAX),
            line,
            col,
        });
        advance_line_col(text, &mut line, &mut col);
        i = end;
    }
    (tokens, scanner)
}

/// A token found by its place in the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenAt<'a> {
    pub kind: SyntaxKind,
    pub text: &'a str,
    pub start: usize,
    pub end: usize,
}

/// The tokens beside one byte offset: the one whose bytes hold it, and the
/// one that ends right at it.
struct Neighbours<'a> {
    holding: Option<TokenAt<'a>>,
    ending: Option<TokenAt<'a>>,
}

/// Finds the tokens at `offset`, reading the code inside a template
/// literal's `&{ ... }` as code.
///
/// [`lex`] gives a template literal as one token, interpolations included,
/// because that is how the compiler's lexer counts it. A reader pointing at
/// a name inside `&{ ... }` means the name, though, so here the innermost
/// interpolation around the offset is scanned again, the way the first scan
/// read it, and the token comes from there. The text of the template
/// outside its interpolations still answers as the template.
fn neighbours(source: &str, offset: usize) -> Neighbours<'_> {
    let (tokens, scanner) = scan_all(source);
    // The innermost interpolation is the one that starts last.
    let innermost = |inside: &dyn Fn(&TemplateCode) -> bool| {
        scanner
            .template_code
            .iter()
            .filter(|code| inside(code))
            .max_by_key(|code| code.start)
            .copied()
    };
    let top_level = |wanted: &dyn Fn(usize, usize) -> bool| {
        tokens
            .iter()
            .find(|t| wanted(t.start as usize, t.end as usize))
            .map(|t| TokenAt {
                kind: t.kind,
                text: t.text,
                start: t.start as usize,
                end: t.end as usize,
            })
    };
    let holds = |start: usize, end: usize| start <= offset && offset < end;
    let ends = |_start: usize, end: usize| end == offset;
    let holding = match innermost(&|code| code.start <= offset && offset < code.end) {
        Some(code) => token_in(source, code, &mut |t| holds(t.start, t.end)),
        None => top_level(&holds),
    };
    let ending = match innermost(&|code| code.start < offset && offset <= code.end) {
        Some(code) => token_in(source, code, &mut |t| ends(t.start, t.end)),
        None => top_level(&ends),
    };
    Neighbours { holding, ending }
}

/// The code of `source`, token by token: without white space and comments,
/// and with the code inside a template literal's `&{ ... }` right after the
/// literal it is written in, each piece ended by an empty white space token.
/// That is where names are declared and used.
pub fn tokens_with_code(source: &str) -> Vec<TokenAt<'_>> {
    let (tokens, scanner) = scan_all(source);
    let mut inner = scanner.template_code;
    inner.sort_by_key(|code| code.start);
    let mut found = Vec::new();
    for t in tokens.iter().filter(|t| !t.kind.is_trivia()) {
        let token = TokenAt {
            kind: t.kind,
            text: t.text,
            start: t.start as usize,
            end: t.end as usize,
        };
        found.push(token);
        push_template_code(source, &token, 0, &inner, &mut found);
    }
    found
}

/// Adds the code written in a template literal of the given nesting depth.
fn push_template_code<'a>(
    source: &'a str,
    template: &TokenAt<'a>,
    depth: usize,
    inner: &[TemplateCode],
    found: &mut Vec<TokenAt<'a>>,
) {
    if template.kind != SyntaxKind::TemplateString {
        return;
    }
    let from = inner.partition_point(|code| code.start < template.start);
    for code in inner[from..]
        .iter()
        .take_while(|code| code.start < template.end)
        .filter(|code| code.depth == depth)
    {
        let _ = token_in(source, *code, &mut |token| {
            if !token.kind.is_trivia() {
                found.push(token);
                push_template_code(source, &token, depth + 1, inner, found);
            }
            false
        });
        found.push(TokenAt {
            kind: SyntaxKind::Whitespace,
            text: "",
            start: code.end,
            end: code.end,
        });
    }
}

/// Something in a text that is only half written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unfinished {
    pub what: Half,
    /// Everything the comment or the text has swallowed, or the bracket.
    pub span: std::ops::Range<usize>,
}

/// What [`Unfinished`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Half {
    /// A comment without its `*/`.
    Comment,
    /// A string, a template literal or a character without its quote.
    Text,
    /// A bracket that nothing closes.
    Open,
    /// A bracket that closes nothing.
    Close,
}

/// What is only half written in `source`: every comment and text without an
/// end, and then the first bracket without a partner. What such a comment or
/// text has swallowed was meant as code, and behind such a bracket the blocks
/// are not what they look like.
pub fn unfinished(source: &str) -> Vec<Unfinished> {
    let (tokens, scanner) = scan_all(source);
    let whole = |at: usize| {
        let i = tokens.partition_point(|t| t.end as usize <= at);
        tokens
            .get(i)
            .map_or(at..source.len(), |t| t.start as usize..t.end as usize)
    };
    let mut found: Vec<Unfinished> = Vec::new();
    for diag in &scanner.diags {
        let what = match diag.code {
            "NITPICK-LEX-002" => Half::Comment,
            "NITPICK-LEX-005" | "NITPICK-LEX-006" => Half::Text,
            "NITPICK-LEX-008" if diag.message.starts_with("unterminated") => Half::Text,
            _ => continue,
        };
        // Inside a template literal the whole literal is one token, so only
        // the part from the comment or the text on is meant.
        let span = diag.start..whole(diag.start).end.max(diag.end);
        found.push(Unfinished { what, span });
    }
    // The compiler's lexer has nothing to say about an `&{` without its `}`.
    let open = scanner
        .template_code
        .iter()
        .filter(|c| c.end == source.len());
    if let (true, Some(code)) = (found.is_empty(), open.min_by_key(|c| c.start)) {
        let span = whole(code.start.saturating_sub(1));
        found.push(Unfinished {
            what: Half::Text,
            span,
        });
    }
    found.extend(unpaired(&tokens_with_code(source)));
    found
}

/// The first bracket without a partner.
fn unpaired(tokens: &[TokenAt<'_>]) -> Option<Unfinished> {
    let half = |what: Half, t: &TokenAt<'_>| {
        Some(Unfinished {
            what,
            span: t.start..t.end,
        })
    };
    let mut open: Vec<&TokenAt<'_>> = Vec::new();
    for t in tokens {
        let partner = match t.kind {
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => {
                open.push(t);
                continue;
            }
            SyntaxKind::RParen => SyntaxKind::LParen,
            SyntaxKind::RBracket => SyntaxKind::LBracket,
            SyntaxKind::RBrace => SyntaxKind::LBrace,
            _ => continue,
        };
        match open.pop() {
            Some(last) if last.kind == partner => {}
            Some(last) => return half(Half::Open, last),
            None => return half(Half::Close, t),
        }
    }
    open.first().and_then(|first| half(Half::Open, first))
}

/// Whether what is typed at `offset` goes into a comment, a string or a
/// character. The code inside a template literal's `&{ ... }` is code.
pub fn in_prose(source: &str, offset: usize) -> bool {
    // What is open there is what the text before it leaves unfinished.
    let Some(before) = source.get(..offset) else {
        return false;
    };
    let (tokens, scanner) = scan_all(before);
    let open = scanner
        .template_code
        .iter()
        .filter(|code| code.end == before.len())
        .max_by_key(|code| code.start);
    let mut last = tokens.last().map(|t| (t.kind, t.text));
    if let Some(code) = open {
        last = None;
        let _ = token_in(before, *code, &mut |t| {
            last = Some((t.kind, t.text));
            false
        });
    }
    let Some((kind, text)) = last else {
        return false;
    };
    let ended_by = |quote: char| text.len() > 1 && text.ends_with(quote);
    match kind {
        SyntaxKind::LineComment => true,
        SyntaxKind::TemplateString => !ended_by('`'),
        SyntaxKind::CharLit if !ended_by('\'') => true,
        SyntaxKind::BlockComment
        | SyntaxKind::CharLit
        | SyntaxKind::StringLit
        | SyntaxKind::RawStringLit
        | SyntaxKind::BlockStringLit => {
            let (_, alone) = scan_all(text);
            let unfinished = |d: &RawDiag| d.message.starts_with("unterminated");
            alone.diags.iter().any(unfinished)
        }
        _ => false,
    }
}

/// The first token of one interpolation's code that `wanted` accepts.
fn token_in<'a>(
    source: &'a str,
    code: TemplateCode,
    wanted: &mut dyn FnMut(TokenAt<'a>) -> bool,
) -> Option<TokenAt<'a>> {
    let mut scanner = Scanner {
        source,
        bytes: source.as_bytes(),
        diags: Vec::new(),
        template_code: Vec::new(),
    };
    let bytes = scanner.bytes;
    let mut i = code.start;
    while i < code.end {
        // The same choice `scan_template` made for this stretch.
        let (end, kind) = if bytes[i] == b'`' && code.depth >= MAX_TEMPLATE_DEPTH {
            (i + 1, SyntaxKind::Error)
        } else {
            scanner.scan_token(i, code.depth + 1)
        };
        let mut end = end.clamp(i + 1, source.len());
        while !source.is_char_boundary(end) {
            end += 1;
        }
        let token = TokenAt {
            kind,
            text: &source[i..end],
            start: i,
            end,
        };
        if wanted(token) {
            return Some(token);
        }
        i = end;
    }
    None
}

/// The token a pointer at `offset` means. Between two tokens the one that
/// is not white space wins, so the place just after a name still means the
/// name, and the very end of the text means its last token.
pub fn token_under_pointer(source: &str, offset: usize) -> Option<TokenAt<'_>> {
    let Neighbours { holding, ending } = neighbours(source, offset);
    let blank = |t: &TokenAt<'_>| t.kind == SyntaxKind::Whitespace;
    match (holding, ending) {
        (Some(held), Some(before)) if blank(&held) && !blank(&before) => Some(before),
        (None, before) => before,
        (held, _) => held,
    }
}

#[cfg(test)]
mod tests {
    //! Every expectation here was read off the compiler's own lexer (commit
    //! `934cb5c2`) with `scripts/check_lexer_parity.py`; these tests keep the
    //! answers fixed on machines that have no compiler.

    use super::*;

    /// The non-trivia tokens of `src`, as text.
    fn texts(src: &str) -> Vec<&str> {
        lex(src)
            .0
            .into_iter()
            .filter(|t| !t.kind.is_trivia())
            .map(|t| t.text)
            .collect()
    }

    fn kinds(src: &str) -> Vec<SyntaxKind> {
        lex(src)
            .0
            .into_iter()
            .filter(|t| !t.kind.is_trivia())
            .map(|t| t.kind)
            .collect()
    }

    /// The diagnostics of `src` as (code, the text the range covers).
    fn diags(src: &str) -> Vec<(String, String)> {
        fn offset(src: &str, line: u32, col: u32) -> usize {
            let mut at = src
                .split_inclusive('\n')
                .take(line as usize - 1)
                .map(str::len)
                .sum::<usize>();
            let mut units = 1;
            for ch in src[at..].chars() {
                if units >= col {
                    break;
                }
                units += ch.len_utf16() as u32;
                at += ch.len_utf8();
            }
            at
        }
        lex(src)
            .1
            .into_iter()
            .map(|d| {
                let start = offset(src, d.range.start_line, d.range.start_col);
                let end = offset(src, d.range.end_line, d.range.end_col);
                (d.code, src[start..end].to_owned())
            })
            .collect()
    }

    fn codes(src: &str) -> Vec<String> {
        lex(src).1.into_iter().map(|d| d.code).collect()
    }

    #[test]
    fn every_operator_of_the_compilers_table_is_one_token() {
        for (text, kind) in OPERATORS_3.iter().chain(OPERATORS_2) {
            let (tokens, diagnostics) = lex(text);
            assert!(diagnostics.is_empty(), "{text}");
            assert_eq!(tokens.len(), 1, "{text} should be one token");
            assert_eq!(tokens[0].kind, *kind, "{text}");
        }
        for b in 0u8..128 {
            if let Some(kind) = single_char_kind(b) {
                let text = char::from(b).to_string();
                assert_eq!(kinds(&text), [kind], "{text}");
            }
        }
        // 14 three-character spellings, 35 of two and 27 of one, as in
        // `operators.npk` (whose 28th single character, the backtick, opens a
        // template here).
        assert_eq!((OPERATORS_3.len(), OPERATORS_2.len()), (14, 35));
        assert_eq!((0u8..128).filter_map(single_char_kind).count(), 27);
    }

    #[test]
    fn the_longest_operator_wins() {
        assert_eq!(texts("a+++b"), ["a", "++", "+", "b"]);
        assert_eq!(texts("a--b"), ["a", "--", "b"]);
        assert_eq!(texts("a+%=b+%c"), ["a", "+%=", "b", "+%", "c"]);
        assert_eq!(
            texts("x??!E ?? y?.z"),
            ["x", "??!", "E", "??", "y", "?.", "z"]
        );
        assert_eq!(
            texts("a<=>b<=c<|d|>e"),
            ["a", "<=>", "b", "<=", "c", "<|", "d", "|>", "e"]
        );
        assert_eq!(
            texts("f(..^xs, ..*T[]:r, 0...n, a..b)"),
            [
                "f", "(", "..^", "xs", ",", "..*", "T", "[", "]", ":", "r", ",", "0", "...", "n",
                ",", "a", "..", "b", ")"
            ]
        );
        assert_eq!(
            texts("a=>!b=>c!!!d!=e"),
            ["a", "=>!", "b", "=>", "c", "!!!", "d", "!=", "e"]
        );
        // `!!` is two negations, `$$x` two dollars and a name.
        assert_eq!(
            texts("!!x $$m y $$x"),
            ["!", "!", "x", "$$m", "y", "$", "$", "x"]
        );
        assert_eq!(texts("_?f() _helper"), ["_?", "f", "(", ")", "_helper"]);
    }

    #[test]
    fn raw_and_block_strings_are_single_tokens() {
        // No escapes in a raw string: it ends at the first quote.
        assert_eq!(
            texts(r#"p = r"C:\dir\"; q"#),
            ["p", "=", r#"r"C:\dir\""#, ";", "q"]
        );
        assert_eq!(kinds(r#"r"a\nb""#), [SyntaxKind::RawStringLit]);
        // Only at the start of a token: `bar"x"` is a name and a string.
        assert_eq!(
            kinds(r#"bar"x""#),
            [SyntaxKind::Ident, SyntaxKind::StringLit]
        );
        // A raw string and a block string may span lines.
        assert_eq!(kinds("r\"one\ntwo\""), [SyntaxKind::RawStringLit]);
        let block = "\"\"\"\n  hello   world\n  \"quoted\"\n\"\"\"";
        assert_eq!(texts(block), [block]);
        assert_eq!(kinds(block), [SyntaxKind::BlockStringLit]);
        // A block string ends at the first `"""`; `""` inside it is text.
        assert_eq!(
            texts(r#"s = """a""b"""; t"#),
            ["s", "=", r#""""a""b""""#, ";", "t"]
        );
        assert_eq!(texts(r#""""x"y""" z"#), [r#""""x"y""""#, "z"]);
        // An empty plain string is still a plain string.
        assert_eq!(kinds(r#""" x"#), [SyntaxKind::StringLit, SyntaxKind::Ident]);
        for clean in [
            r#"r"a\nb""#,
            block,
            r#""""a""b""""#,
            r#""""#,
            r#""a\n\t\\\"\'\0\x41\u{1F641}""#,
        ] {
            assert!(codes(clean).is_empty(), "{clean:?} should lex cleanly");
        }
    }

    #[test]
    fn string_faults_match_the_compiler() {
        assert_eq!(
            diags("s = \"oops;\nint32:y"),
            [("NITPICK-LEX-005".to_owned(), "\"oops;".to_owned())]
        );
        assert_eq!(
            texts("s = \"oops;\nint32:y"),
            ["s", "=", "\"oops;", "int32", ":", "y"]
        );
        // To the end of the file: only the opening is marked.
        assert_eq!(
            diags("s = \"\"\"abc\n"),
            [("NITPICK-LEX-005".to_owned(), "\"\"\"".to_owned())]
        );
        assert_eq!(
            diags("s = r\"abc\n"),
            [("NITPICK-LEX-005".to_owned(), "r\"".to_owned())]
        );
        // A backslash takes the newline with it, so the string runs on and the
        // escape is what is wrong.
        let src = "s = \"abc\\\ndef\"; y";
        assert_eq!(texts(src), ["s", "=", "\"abc\\\ndef\"", ";", "y"]);
        assert_eq!(codes(src), ["NITPICK-LEX-007"]);
        for (bad, why) in [
            (r#""\q""#, "unknown escape"),
            (r#""\x4""#, "one hex digit"),
            (r#""\xZZ""#, "not hex"),
            (r#""\u41""#, "no brace"),
            (r#""\u{}""#, "no digits"),
            (r#""\u{110000}""#, "past the last code point"),
            (r#""\u{FFFFFFFFFFFFFFFFFFFF}""#, "far past it"),
            (r#""\u{41""#, "never closed"),
        ] {
            assert_eq!(codes(bad), ["NITPICK-LEX-007"], "{bad}: {why}");
        }
        assert!(codes(r#""\u{10FFFF}""#).is_empty());
    }

    #[test]
    fn a_string_literal_stands_for_its_text() {
        let value = |literal| string_value(literal).unwrap_or_else(|| "-".to_owned());
        assert_eq!(value(r#""./\x75til.npk""#), "./util.npk");
        assert_eq!(value(r#""\u{e9} \xC3\xA9 é""#), "é é é");
        assert_eq!(value(r#""\n\r\t\0\\\"\'""#), "\n\r\t\0\\\"'");
        assert_eq!(value("\"\""), "");
        for none in [
            "\"",
            "a",
            "\"open",
            r#""\q""#,
            r#""\x4""#,
            r#""\u{d800}""#,
            r#""\xFF""#,
        ] {
            assert_eq!(value(none), "-", "{none}");
        }
    }

    #[test]
    fn character_literals_take_one_character_or_one_escape() {
        for good in [
            "'a'",
            "'é'",
            "'🙁'",
            r"'\n'",
            r"'\''",
            r"'\\'",
            r"'\0'",
            r"'\x41'",
            r"'\u{1F641}'",
            "'\"'",
            "'\n'",
        ] {
            assert_eq!(kinds(good), [SyntaxKind::CharLit], "{good:?}");
            assert!(codes(good).is_empty(), "{good:?} should lex cleanly");
        }
        // Two characters: one report, and the rest of the literal is skipped.
        assert_eq!(texts("c = 'ab'; d"), ["c", "=", "'ab'", ";", "d"]);
        assert_eq!(codes("c = 'ab'; d"), ["NITPICK-LEX-008"]);
        // Never closed.
        assert_eq!(texts("c = 'a\nd"), ["c", "=", "'a", "d"]);
        assert_eq!(codes("c = 'a\nd"), ["NITPICK-LEX-008"]);
        assert_eq!(codes("c = '"), ["NITPICK-LEX-008"]);
        // A bad escape: the compiler stops at the quote and reads on from the
        // backslash, so one mistake is three reports there, and here.
        assert_eq!(texts(r"c = '\q';"), ["c", "=", "'", "\\", "q", "';"]);
        assert_eq!(
            codes(r"c = '\q';"),
            ["NITPICK-LEX-007", "NITPICK-LEX-001", "NITPICK-LEX-008"]
        );
        assert_eq!(codes(r"c = '\u{110000}' ;")[0], "NITPICK-LEX-007");
    }

    #[test]
    fn floats_follow_the_compilers_production() {
        assert_eq!(texts("1.5e-3f64-x"), ["1.5e-3f64", "-", "x"]);
        assert_eq!(
            texts("1_000.5f64 2.0E+3 0.5tfp128"),
            ["1_000.5f64", "2.0E+3", "0.5tfp128"]
        );
        // No digit after the dot: a range or a member access, never a float.
        assert_eq!(texts("0...4"), ["0", "...", "4"]);
        assert_eq!(texts("0..4"), ["0", "..", "4"]);
        assert_eq!(texts("1.len"), ["1", ".", "len"]);
        // Anything but decimal digits before the dot is an integer and a dot.
        assert_eq!(texts("12i32.5"), ["12i32", ".", "5"]);
        assert_eq!(texts("0FFhex.5"), ["0FFhex", ".", "5"]);
        assert_eq!(texts("1.2.3f64"), ["1.2", ".", "3f64"]);
        // An exponent needs its digit; a dangling sign before a terminator
        // stays with the literal.
        assert_eq!(texts("3.5e-x"), ["3.5e", "-", "x"]);
        assert_eq!(texts("1.5e+;"), ["1.5e+", ";"]);
        assert_eq!(texts("1.5e+ 2"), ["1.5e", "+", "2"]);
        for (bad, why) in [
            ("1.5f512", "not a suffix"),
            ("3.14flt32", "a type name is not a suffix"),
            ("1.5e+;", "no exponent digits"),
            ("3.5e", "no exponent digits"),
            ("1_.5f64", "separator ends the whole part"),
            ("1.5_f64", "separator ends the fraction"),
        ] {
            assert_eq!(codes(bad), ["NITPICK-LEX-009"], "{bad}: {why}");
        }
        for good in [
            "1.5",
            "1.5f32",
            "1.5f64",
            "2.5i32",
            "1__0.0",
            "12.5dim256",
            "0.5tfp64",
        ] {
            assert!(codes(good).is_empty(), "{good} should lex cleanly");
            assert_eq!(kinds(good), [SyntaxKind::FloatLit], "{good}");
        }
    }

    #[test]
    fn integer_literal_values_match_the_compiler() {
        // Each value here was confirmed by a program built with npkc that
        // compares the literal with the plain decimal number.
        for (text, value, base, suffix) in [
            ("1T0t", 6, NumBase::Ternary, ""),
            ("0TTt", -4, NumBase::Ternary, ""),
            ("10t", 3, NumBase::Ternary, ""),
            ("1ter", 1, NumBase::Ternary, ""),
            ("10tri", 3, NumBase::Ternary, ""),
            ("11t", 4, NumBase::Ternary, ""),
            ("1t", 1, NumBase::Ternary, ""),
            ("4Anon", 35, NumBase::Nonary, ""),
            ("0Dn", -4, NumBase::Nonary, ""),
            ("0dn", -4, NumBase::Nonary, ""),
            ("1Bnon", 7, NumBase::Nonary, ""),
            ("12n", 11, NumBase::Nonary, ""),
            ("0n", 0, NumBase::Nonary, ""),
            ("0FFhex", 255, NumBase::Hex, ""),
            ("0FFhexu8", 255, NumBase::Hex, "u8"),
            ("101bin", 5, NumBase::Binary, ""),
            ("17oct", 15, NumBase::Octal, ""),
            ("1_000", 1000, NumBase::Decimal, ""),
            ("1__0", 10, NumBase::Decimal, ""),
            ("07FFFFFFFFFFFFFFFhex", i64::MAX, NumBase::Hex, ""),
            // `tbb8` is a type suffix, so this is decimal ten and not ternary.
            ("10tbb8", 10, NumBase::Decimal, "tbb8"),
            ("97i32", 97, NumBase::Decimal, "i32"),
        ] {
            let literal = int_literal(text);
            assert_eq!(
                literal.map(|l| (l.value, l.base, l.type_suffix)),
                Some((value, base, suffix)),
                "{text}"
            );
            // The parts are slices of the text, in order.
            assert!(
                literal.is_some_and(|l| text.starts_with(l.digits)),
                "{text}"
            );
        }
        for not_one in [
            "",
            "x1",
            "T0t",
            "0x1F",
            "8t",
            "5non",
            "10_",
            "1.5",
            "1 ",
            "-1",
            "08000000000000000hex",
        ] {
            assert_eq!(int_literal(not_one), None, "{not_one}");
        }
    }

    #[test]
    fn integer_faults_match_the_compiler() {
        for good in [
            "0",
            "42i32",
            "1_000_000u64",
            "1__0",
            "0FFhexu8",
            "0BADhexu16",
            "1010bin",
            "0binu8",
            "755octu16",
            "1T01tri",
            "10Tt",
            "0ter",
            "44Dnon",
            "4a0n",
            "1f32",
            "7char8",
            "9223372036854775807",
            "07FFFFFFFFFFFFFFFhex",
        ] {
            assert!(codes(good).is_empty(), "{good} should lex cleanly");
            assert_eq!(kinds(good), [SyntaxKind::IntLit], "{good}");
        }
        for (bad, code) in [
            ("8t", "NITPICK-LEX-003"),
            ("5non", "NITPICK-LEX-003"),
            ("2bin", "NITPICK-LEX-003"),
            ("8oct", "NITPICK-LEX-003"),
            ("5i7", "NITPICK-LEX-003"),
            ("1e5", "NITPICK-LEX-003"),
            ("2e", "NITPICK-LEX-003"),
            ("10_", "NITPICK-LEX-003"),
            ("1_i32", "NITPICK-LEX-003"),
            ("9223372036854775808", "NITPICK-LEX-004"),
            ("99999999999999999999", "NITPICK-LEX-004"),
            ("10000000000000000hex", "NITPICK-LEX-004"),
            // The envelope is the signed 64-bit one, whatever the base.
            ("0FFFFFFFFFFFFFFFFhex", "NITPICK-LEX-004"),
            ("08000000000000000hex", "NITPICK-LEX-004"),
        ] {
            assert_eq!(codes(bad), [code], "{bad}");
            assert_eq!(kinds(bad), [SyntaxKind::IntLit], "{bad}");
        }
        // The C spellings keep their own kind, which the quick fix looks for.
        for prefixed in ["0xFF", "0b1010", "0o755", "0X1f"] {
            assert_eq!(
                kinds(prefixed),
                [SyntaxKind::InvalidPrefixNum],
                "{prefixed}"
            );
            let (_, diagnostics) = lex(prefixed);
            assert_eq!(diagnostics[0].code, "NITPICK-LEX-003");
            assert!(diagnostics[0].message.contains(prefixed));
        }
    }

    #[test]
    fn templates_have_no_escapes_and_interpolations_are_code() {
        // A backslash does not escape a backtick.
        assert_eq!(texts(r"a = `x \` y"), ["a", "=", r"`x \`", "y"]);
        for whole in [
            "`plain`",
            "`v=&{ f(\"}\") } w`",
            "`n=&{ `in &{1}` }`",
            "`a &{ {1} } &{ '}' } z`",
            "`a &{ x // c }\n } b`",
            "`a &{ r\"}\" } b`",
            "`line one\nline two`",
        ] {
            assert_eq!(texts(whole), [whole], "{whole:?} is one template");
            assert!(codes(whole).is_empty(), "{whole:?} should lex cleanly");
        }
        assert_eq!(texts("`a`;x"), ["`a`", ";", "x"]);
        // Stopped mid-text: a report on the opening backtick.
        assert_eq!(
            diags("s = `oops;\n"),
            [("NITPICK-LEX-006".to_owned(), "`".to_owned())]
        );
        // Stopped before any text, or inside an interpolation: the compiler's
        // lexer leaves both to its parser.
        assert!(codes("s = `").is_empty());
        assert!(codes("s = `a &{ x").is_empty());
        assert!(codes("s = `a &{ x }").is_empty());
        // A fault inside an interpolation is still reported, at its place.
        assert_eq!(
            diags("`a &{ 0x1F } b`"),
            [("NITPICK-LEX-003".to_owned(), "0x1F".to_owned())]
        );
    }

    #[test]
    fn comments_and_unexpected_characters() {
        assert_eq!(
            diags("x /* never closed\n"),
            [("NITPICK-LEX-002".to_owned(), "/*".to_owned())]
        );
        assert!(
            codes("/* a /* b */ x").is_empty(),
            "block comments do not nest"
        );
        assert_eq!(texts("/* a /* b */ x */"), ["x", "*", "/"]);
        // One run of unknown characters is one mistake.
        assert_eq!(
            diags("a \\ b"),
            [("NITPICK-LEX-001".to_owned(), "\\".to_owned())]
        );
        assert_eq!(
            diags("a €§ b"),
            [("NITPICK-LEX-001".to_owned(), "€§".to_owned())]
        );
        assert_eq!(
            diags("a €§b"),
            [("NITPICK-LEX-001".to_owned(), "€§".to_owned())]
        );
        // A form feed is not whitespace to the compiler.
        assert_eq!(codes("a \u{c} b"), ["NITPICK-LEX-001"]);
        assert_eq!(texts("a @@ # b"), ["a", "@", "@", "#", "b"]);
        // A NUL byte ends a comment or a literal the way the end of the file
        // does, and is then an unexpected character itself.
        assert_eq!(codes("// note\0 more\n"), ["NITPICK-LEX-001"]);
        assert_eq!(texts("// note\0 more\n"), ["\0", "more"]);
        assert_eq!(
            codes("\"ab\0cd\""),
            ["NITPICK-LEX-005", "NITPICK-LEX-001", "NITPICK-LEX-005"]
        );
    }

    #[test]
    fn positions_are_one_based_utf16_columns() {
        let (tokens, diagnostics) = lex("s = \"é🙁\"; \\\nx = 0x1F;");
        let slash = tokens
            .iter()
            .find(|t| t.text == "\\")
            .map(|t| (t.line, t.col));
        // `é` is one UTF-16 unit and `🙁` two, so the backslash is in column 12.
        assert_eq!(slash, Some((1, 12)));
        assert_eq!(diagnostics[0].range.start_line, 1);
        assert_eq!(diagnostics[0].range.start_col, 12);
        assert_eq!(diagnostics[0].range.end_col, 13);
        assert_eq!(
            (
                diagnostics[1].range.start_line,
                diagnostics[1].range.start_col,
                diagnostics[1].range.end_col
            ),
            (2, 5, 9)
        );
    }

    /// A small deterministic generator, so the test needs no dependency.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self, bound: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) as usize) % bound
        }
    }

    #[test]
    fn any_input_lexes_losslessly_without_panicking() {
        const PIECES: &[&str] = &[
            "\"",
            "'",
            "`",
            "\\",
            "\"\"\"",
            "r\"",
            "&{",
            "{",
            "}",
            "/*",
            "*/",
            "//",
            "\n",
            " ",
            "\r\n",
            "\t",
            "0x1F",
            "1.",
            ".5",
            "1.5e+",
            "e-3",
            "_",
            "1_",
            "9t",
            "4non",
            "f512",
            "'\\u{",
            "'\\x4",
            "\\q",
            "é",
            "🙁",
            "\u{c}",
            "\0",
            "@",
            "#",
            "$$m",
            "$$",
            "?",
            "!",
            ".",
            "+%",
            "<=",
            ">",
            "|",
            "99999999999999999999",
            "'ab'",
            "''",
            "name",
            "func",
            ":",
            ";",
            "(",
            ")",
            "_?",
            "..",
            "=",
            "\u{feff}",
            "\u{2028}",
        ];
        let mut rng = Lcg(0x5eed);
        for _ in 0..4_000 {
            let mut src = String::new();
            for _ in 0..rng.next(24) {
                src.push_str(PIECES[rng.next(PIECES.len())]);
            }
            let (tokens, diagnostics) = lex(&src);
            let mut at = 0usize;
            let (mut line, mut col) = (1u32, 1u32);
            for tok in &tokens {
                assert_eq!(
                    tok.start as usize, at,
                    "tokens must be contiguous in {src:?}"
                );
                assert!(!tok.text.is_empty(), "empty token in {src:?}");
                assert_eq!(
                    (tok.line, tok.col),
                    (line, col),
                    "position drift in {src:?}"
                );
                advance_line_col(tok.text, &mut line, &mut col);
                at = tok.end as usize;
            }
            assert_eq!(at, src.len(), "tokens must cover {src:?}");
            let joined: String = tokens.iter().map(|t| t.text).collect();
            assert_eq!(joined, src);
            for d in &diagnostics {
                let r = d.range;
                assert!(
                    (r.start_line, r.start_col) <= (r.end_line, r.end_col),
                    "backwards range in {src:?}"
                );
                assert!(d.code.starts_with("NITPICK-LEX-00"));
            }
        }
    }

    #[test]
    fn deeply_nested_templates_do_not_overflow_the_stack() {
        let src = "`&{".repeat(50_000);
        let (tokens, _) = lex(&src);
        assert_eq!(
            tokens.iter().map(|t| t.text.len()).sum::<usize>(),
            src.len()
        );
    }

    /// The kind and text of the token a pointer at the first byte of
    /// `needle` means.
    fn pointed<'a>(source: &'a str, needle: &str) -> (SyntaxKind, &'a str) {
        let at = source.find(needle).unwrap_or(usize::MAX);
        token_under_pointer(source, at).map_or((SyntaxKind::Error, ""), |t| (t.kind, t.text))
    }

    #[test]
    fn code_inside_a_template_is_found_as_code() {
        let source = "string:s = `total &{count + 1i32} of &{ceiling}`;\n";
        // The scan itself still gives the template as one token.
        let (tokens, _) = lex(source);
        let whole: Vec<&str> = tokens
            .iter()
            .filter(|t| t.kind == SyntaxKind::TemplateString)
            .map(|t| t.text)
            .collect();
        assert_eq!(whole, vec!["`total &{count + 1i32} of &{ceiling}`"]);
        // A name, an operator and a number between `&{` and `}` are those.
        assert_eq!(pointed(source, "count"), (SyntaxKind::Ident, "count"));
        assert_eq!(pointed(source, "+ 1i32"), (SyntaxKind::Plus, "+"));
        assert_eq!(pointed(source, "1i32"), (SyntaxKind::IntLit, "1i32"));
        assert_eq!(pointed(source, "ceiling"), (SyntaxKind::Ident, "ceiling"));
        // Just after a name still means the name, also at the closing brace
        // seen from inside; the brace itself is the template's.
        let after_name = source.find("ceiling").map_or(0, |at| at + "ceiling".len());
        assert_eq!(
            token_under_pointer(source, after_name).map(|t| t.kind),
            Some(SyntaxKind::TemplateString)
        );
        assert_eq!(
            neighbours(source, after_name).ending.map(|t| t.text),
            Some("ceiling")
        );
        // The words of the template are the template.
        assert_eq!(pointed(source, "total").0, SyntaxKind::TemplateString);
        assert_eq!(pointed(source, " of ").0, SyntaxKind::TemplateString);
        // Offsets are places in the whole text.
        let count = source.find("count").unwrap_or(0);
        let found = neighbours(source, count + 2).holding;
        assert_eq!(
            found.map(|t| (t.start, t.end)),
            Some((count, count + "count".len()))
        );
    }

    #[test]
    fn prose_is_told_from_code_by_what_is_open_at_the_place() {
        // `|` marks the places in prose, `^` those in code.
        for marked in [
            "^x^ = ^1; // |a| \"b|\n^y /* |c * |/ \" |*/^ z^",
            "^f(\"|a\\\"|b\"^, r\"|\\\"^, \"\"\"|a \"| \"\"|\"\"\"^)",
            "^c = '|a|'^; '|\\'|'^; '|ab|'^",
            "`|a &{^x^.^y^} b|`^ + ``^",
            "`|&{^f(`|i &{^z^ \"|s\"^ /*|*/^}|`^)^}|`^;",
            "\"|a|\n^b",
            "`|a &{^b",
            "`|a &{^b}|",
        ] {
            let mut source = String::new();
            let mut places = Vec::new();
            for c in marked.chars() {
                match c {
                    '|' | '^' => places.push((source.len(), c == '|')),
                    _ => source.push(c),
                }
            }
            for (at, prose) in places {
                assert_eq!(in_prose(&source, at), prose, "at {at} of {source}");
            }
        }
        // Not on the edge of a character, or behind the end.
        assert!(!in_prose("\"é\"", 2));
        assert!(!in_prose("\"", 9));
    }

    #[test]
    fn half_written_text_is_told_from_what_ends() {
        let seen = |source: &str| -> Vec<(Half, String)> {
            let found = unfinished(source).into_iter();
            found.map(|u| (u.what, source[u.span].to_owned())).collect()
        };
        for whole in [
            "",
            "func:f = int32() { pass `a &{g(\"}\")} b`; };",
            "/* { */ // {\n\"{\" '{' r\"{\" \"\"\"\n{\"\"\" `{`",
            // A wrong escape is an error, and the string still ends.
            "\"\\q\"",
            // More than one character, but both quotes are there.
            "'ab'",
        ] {
            assert_eq!(seen(whole), [], "{whole}");
        }
        for (source, what, text) in [
            ("a /* b\nc", Half::Comment, "/* b\nc"),
            ("a `b\nc", Half::Text, "`b\nc"),
            ("a `b &{c d", Half::Text, "`b &{c d"),
            ("a `b &{\"c} d`; e", Half::Text, "\"c} d`; e"),
            ("a \"\"\"b\nc", Half::Text, "\"\"\"b\nc"),
            ("a r\"b\nc", Half::Text, "r\"b\nc"),
            // A plain string stops at the end of its line.
            ("a \"b c;\nd", Half::Text, "\"b c;"),
            ("a 'b\nc", Half::Text, "'b"),
            ("{ ( [ ] )", Half::Open, "{"),
            ("{ ( ; }", Half::Open, "("),
            ("{ } }", Half::Close, "}"),
            ("`&{ f(x }`", Half::Open, "("),
        ] {
            assert_eq!(seen(source), [(what, text.to_owned())], "{source}");
        }
        // Every text without an end, and the bracket it leaves open.
        assert_eq!(
            seen("{ \"a;\n \"b;\n /* }"),
            [
                (Half::Text, "\"a;".to_owned()),
                (Half::Text, "\"b;".to_owned()),
                (Half::Comment, "/* }".to_owned()),
                (Half::Open, "{".to_owned()),
            ]
        );
    }

    #[test]
    fn code_tokens_follow_the_template_they_are_written_in() {
        let source = "f(`a &{x.y /* no */} b &{ g(`&{z}`, \"&{no}\") }`, w); // no";
        let texts: Vec<&str> = tokens_with_code(source)
            .into_iter()
            .map(|t| {
                assert_eq!(&source[t.start..t.end], t.text);
                if t.kind == SyntaxKind::TemplateString {
                    "`"
                } else {
                    t.text
                }
            })
            .collect();
        assert_eq!(
            texts,
            [
                "f",
                "(",
                "`",
                "x",
                ".",
                "y",
                "",
                "g",
                "(",
                "`",
                "z",
                "",
                ",",
                "\"&{no}\"",
                ")",
                "",
                ",",
                "w",
                ")",
                ";"
            ]
        );
        // Unfinished and very deep literals are read as far as they go.
        assert_eq!(tokens_with_code("`&{a").len(), 3);
        assert!(tokens_with_code(&"`&{".repeat(500)).len() <= 1500);
        assert!(tokens_with_code("").is_empty());
    }

    #[test]
    fn nested_templates_and_prose_inside_interpolations_keep_their_kinds() {
        let source = "x = `a &{f(`inner &{deep} text`, \"str }\") /* note } */ + y} b`;\n";
        assert_eq!(pointed(source, "f("), (SyntaxKind::Ident, "f"));
        assert_eq!(pointed(source, "deep"), (SyntaxKind::Ident, "deep"));
        assert_eq!(pointed(source, "inner").0, SyntaxKind::TemplateString);
        assert_eq!(pointed(source, " text").0, SyntaxKind::TemplateString);
        // A string and a comment inside the interpolation are prose there
        // too, and their braces close nothing.
        assert_eq!(pointed(source, "str }").0, SyntaxKind::StringLit);
        assert_eq!(pointed(source, "note }").0, SyntaxKind::BlockComment);
        assert_eq!(pointed(source, "y}"), (SyntaxKind::Ident, "y"));
        assert_eq!(pointed(source, " b`").0, SyntaxKind::TemplateString);
    }

    #[test]
    fn the_pointer_rule_holds_outside_templates_and_at_the_ends() {
        let source = "a = b; // done\nc";
        assert_eq!(pointed(source, "a"), (SyntaxKind::Ident, "a"));
        // Just after `a`, on the blank before `=`.
        assert_eq!(token_under_pointer(source, 1).map(|t| t.text), Some("a"));
        assert_eq!(
            neighbours(source, 1).holding.map(|t| t.kind),
            Some(SyntaxKind::Whitespace)
        );
        // The end of a line comment is still the comment.
        let line_end = source.find('\n').unwrap_or(0);
        assert_eq!(
            token_under_pointer(source, line_end).map(|t| t.kind),
            Some(SyntaxKind::LineComment)
        );
        // The very end of the text means its last token; past it, nothing.
        assert_eq!(
            token_under_pointer(source, source.len()).map(|t| t.text),
            Some("c")
        );
        assert_eq!(neighbours(source, source.len()).holding, None);
        assert_eq!(token_under_pointer(source, source.len() + 5), None);
        assert_eq!(token_under_pointer("", 0), None);
        // A template that never closes, and one cut inside its code.
        let open = "s = `a &{b";
        assert_eq!(pointed(open, "b"), (SyntaxKind::Ident, "b"));
        assert_eq!(
            token_under_pointer(open, open.len()).map(|t| t.text),
            Some("b")
        );
        assert_eq!(
            pointed("s = `a &{} c`;", "c`").0,
            SyntaxKind::TemplateString
        );
    }
}
