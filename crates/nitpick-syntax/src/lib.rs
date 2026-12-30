#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

pub mod functions;
pub mod highlight;
pub mod keywords;
pub mod lexer;
pub mod line_index;
pub mod parser;
pub mod syntax_kind;

use std::path::{Path, PathBuf};

use nitpick_proto::domain::{
    ByteSpan, CodeFix, LineColRange, LosslessCstHandle, SemanticTokenRow, SyntaxToken, TextEditHunk,
};
use nitpick_proto::ports::SyntaxEnginePort;
use sha2::{Digest, Sha256};

pub use crate::functions::{functions, Function};
pub use crate::highlight::{highlights, Highlight};
pub use crate::keywords::{is_keyword, keyword_category, KeywordCategory, KEYWORDS};
pub use crate::lexer::{
    in_prose, int_literal, lex, string_value, token_under_pointer, tokens_with_code, unfinished,
    Half, IntLiteral, LexToken, NumBase, TokenAt, Unfinished,
};
pub use crate::line_index::LineIndex;
pub use crate::parser::parse_to_green_node;
pub use crate::syntax_kind::{NitpickLanguage, SyntaxKind, SyntaxNode, SyntaxTokenNode};

/// File paths a source file can load, relative to its own directory unless
/// written absolutely. A sibling module has two possible locations. Keep
/// compiler staging, rename and imported-file diagnostics in agreement.
pub fn file_imports(source: &str) -> Vec<PathBuf> {
    let (tokens, _) = lex(source);
    let code: Vec<_> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    let mut found = Vec::new();
    // A file's first item is its own name (`mod:main;`), which loads nothing.
    let mut in_first_item = true;
    for (i, token) in code.iter().enumerate() {
        let is = |at: usize, kind: SyntaxKind| code.get(at).is_some_and(|t| t.kind == kind);
        if token.kind == SyntaxKind::Keyword && token.text == "use" {
            // `use std.math.*;` names no file.
            if let Some(path) = code
                .get(i + 1)
                .filter(|t| t.kind == SyntaxKind::StringLit)
                .and_then(|t| string_value(t.text))
            {
                let absolute = Path::new(&path).is_absolute();
                if absolute || path.starts_with("./") || path.starts_with("../") {
                    found.push(PathBuf::from(path));
                }
            }
        }
        if token.kind == SyntaxKind::Keyword && token.text == "mod" && is(i + 1, SyntaxKind::Colon)
        {
            // A module without members is the file of that name.
            let empty = is(i + 3, SyntaxKind::Semi)
                || (is(i + 3, SyntaxKind::Eq)
                    && is(i + 4, SyntaxKind::LBrace)
                    && is(i + 5, SyntaxKind::RBrace));
            if let Some(name) = code.get(i + 2).filter(|_| empty && !in_first_item) {
                found.push(PathBuf::from(format!("{}.npk", name.text)));
                found.push(Path::new(name.text).join("mod.npk"));
            }
        }
        if matches!(token.kind, SyntaxKind::Semi | SyntaxKind::LBrace) {
            in_first_item = false;
        }
    }
    found
}

/// The name a function declaration binds: `main` for `pub func:main = int32() {`.
/// Reads tokens, so `func:main2` and a `func:main` inside a comment do not match.
pub fn declared_func_name(decl_text: &str) -> Option<String> {
    let (tokens, _) = lex(decl_text);
    let mut code = tokens.iter().filter(|t| !t.kind.is_trivia());
    while let Some(tok) = code.next() {
        if tok.kind == SyntaxKind::Keyword && tok.text == "func" {
            let colon = code.next()?;
            let name = code.next()?;
            let named = colon.kind == SyntaxKind::Colon
                && matches!(name.kind, SyntaxKind::Ident | SyntaxKind::Keyword);
            return named.then(|| name.text.to_owned());
        }
        if matches!(tok.kind, SyntaxKind::LBrace | SyntaxKind::LParen) {
            return None;
        }
    }
    None
}

pub fn parse_syntax_tree(source: &str) -> SyntaxNode {
    let (tokens, _) = lex(source);
    let green = parse_to_green_node(&tokens);
    SyntaxNode::new_root(green)
}

fn sha256_hex(source: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source.as_bytes());
    hex::encode(hasher.finalize())
}

/// `0FFhex` for `0xFF`. A type that was written stays; where none was, what
/// stands around the literal decides, and a guess here would often be refused.
fn convert_prefixed_literal(text: &str) -> Option<String> {
    let (base, suffix) = match text.as_bytes().get(1)? {
        b'x' | b'X' => (16, "hex"),
        b'b' | b'B' => (2, "bin"),
        b'o' | b'O' => (8, "oct"),
        _ => return None,
    };
    let rest = text.get(2..)?;
    let (digits, width) = [
        "i4096", "i2048", "i1024", "i512", "i256", "i128", "i64", "i32", "i16", "i8", "u4096",
        "u2048", "u1024", "u512", "u256", "u128", "u64", "u32", "u16", "u8",
    ]
    .iter()
    .find_map(|ty| Some((rest.strip_suffix(ty).filter(|d| !d.is_empty())?, *ty)))
    .unwrap_or((rest, ""));
    let digits = digits.replace('_', "").to_ascii_uppercase();
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(base)) {
        return None;
    }
    let prefix = if digits.starts_with(|c: char| c.is_ascii_digit()) {
        ""
    } else {
        "0"
    };
    let converted = format!("{prefix}{digits}{suffix}{width}");
    // A value past the compiler's 64-bit envelope has no literal to offer.
    int_literal(&converted).is_some().then_some(converted)
}

/// Non-trivia tokens in source order; quickfixes reason about these only, so
/// strings, chars, templates and comments are never rewritten by accident.
fn code_tokens<'a>(tokens: &'a [LexToken<'a>]) -> Vec<&'a LexToken<'a>> {
    tokens.iter().filter(|t| !t.kind.is_trivia()).collect()
}

/// Index of the bracket matching `code[open_idx]`, counting only the given pair.
fn matching_bracket(
    code: &[&LexToken<'_>],
    open_idx: usize,
    open: SyntaxKind,
    close: SyntaxKind,
) -> Option<usize> {
    let mut depth = 0usize;
    for (i, tok) in code.iter().enumerate().skip(open_idx) {
        if tok.kind == open {
            depth += 1;
        } else if tok.kind == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Index of the opening bracket matching `code[close_idx]`.
fn matching_open(
    code: &[&LexToken<'_>],
    close_idx: usize,
    open: SyntaxKind,
    close: SyntaxKind,
) -> Option<usize> {
    let mut depth = 0usize;
    for i in (0..=close_idx).rev() {
        let tok = code.get(i)?;
        if tok.kind == close {
            depth += 1;
        } else if tok.kind == open {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn range_of(lines: &LineIndex<'_>, start_byte: usize, end_byte: usize) -> LineColRange {
    let (start_line, start_col) = lines.line_col(start_byte);
    let (end_line, end_col) = lines.line_col(end_byte);
    LineColRange {
        start_line,
        start_col,
        end_line,
        end_col,
    }
}

/// Receiver identifier for `!<ident>.is_error` within `code[lo..hi]`.
fn negated_is_error_receiver<'a>(code: &[&LexToken<'a>], lo: usize, hi: usize) -> Option<&'a str> {
    for i in lo..hi.saturating_sub(3) {
        if code[i].kind == SyntaxKind::Bang
            && code[i + 1].kind == SyntaxKind::Ident
            && code[i + 2].kind == SyntaxKind::Dot
            && code[i + 3].text == "is_error"
        {
            return Some(code[i + 1].text);
        }
    }
    None
}

/// Whether `code[lo..hi]` accesses `<receiver>.value`.
fn has_receiver_field(
    code: &[&LexToken<'_>],
    lo: usize,
    hi: usize,
    receiver: &str,
    field: &str,
) -> bool {
    (lo..hi.saturating_sub(2)).any(|i| {
        code[i].kind == SyntaxKind::Ident
            && code[i].text == receiver
            && code[i + 1].kind == SyntaxKind::Dot
            && code[i + 2].text == field
    })
}

fn detect_taint_quickfixes(
    source: &str,
    lines: &LineIndex<'_>,
    code: &[&LexToken<'_>],
) -> Vec<CodeFix> {
    let mut fixes = Vec::new();
    for i in 0..code.len() {
        let if_tok = code[i];
        if if_tok.kind != SyntaxKind::Keyword || if_tok.text != "if" {
            continue;
        }
        // Refuse unless `if` opens its line: the replacement rebuilds that line.
        if i > 0 && code[i - 1].line == if_tok.line {
            continue;
        }
        if !code
            .get(i + 1)
            .is_some_and(|t| t.kind == SyntaxKind::LParen)
        {
            continue;
        }
        let Some(rparen_idx) =
            matching_bracket(code, i + 1, SyntaxKind::LParen, SyntaxKind::RParen)
        else {
            continue;
        };
        // Refuse `||`: `!r.is_error && r.value > 0 || force` also runs the
        // body after an error, and the nested form would not.
        let condition = &code[i + 2..rparen_idx];
        if condition.iter().any(|t| t.kind == SyntaxKind::PipePipe) {
            continue;
        }
        // First `&&` at the condition's own nesting level.
        let mut amp_idx = None;
        let mut depth = 0usize;
        for (j, tok) in code.iter().enumerate().take(rparen_idx).skip(i + 2) {
            match tok.kind {
                SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => depth += 1,
                SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => {
                    depth = depth.saturating_sub(1)
                }
                SyntaxKind::AmpAmp if depth == 0 && amp_idx.is_none() => amp_idx = Some(j),
                _ => {}
            }
        }
        let Some(amp_idx) = amp_idx else { continue };
        let Some(receiver) = negated_is_error_receiver(code, i + 2, amp_idx) else {
            continue;
        };
        if !has_receiver_field(code, amp_idx + 1, rparen_idx, receiver, "value") {
            continue;
        }
        let Some(lbrace_idx) = (rparen_idx + 1 < code.len()
            && code[rparen_idx + 1].kind == SyntaxKind::LBrace)
            .then_some(rparen_idx + 1)
        else {
            continue;
        };
        let lbrace = code[lbrace_idx];
        // Refuse a same-line body: anything after `{` on its line would be lost
        // or orphaned by nesting the header.
        if code
            .get(lbrace_idx + 1)
            .is_some_and(|t| t.line == lbrace.line)
        {
            continue;
        }
        let Some(rbrace_idx) =
            matching_bracket(code, lbrace_idx, SyntaxKind::LBrace, SyntaxKind::RBrace)
        else {
            continue;
        };
        // Refuse `else`: nesting would rebind it to the guard alone.
        if code
            .get(rbrace_idx + 1)
            .is_some_and(|t| t.kind == SyntaxKind::Keyword && t.text == "else")
        {
            continue;
        }
        let guard = source
            .get(code[i + 1].end as usize..code[amp_idx].start as usize)
            .unwrap_or("")
            .trim();
        let cond = source
            .get(code[amp_idx].end as usize..code[rparen_idx].start as usize)
            .unwrap_or("")
            .trim();
        // Multi-line conditions are left to a human; joining lines could
        // move comments or change what a line comment covers.
        if guard.contains('\n') || cond.contains('\n') || guard.is_empty() || cond.is_empty() {
            continue;
        }
        let line_start = source[..if_tok.start as usize]
            .rfind('\n')
            .map_or(0, |p| p + 1);
        let indent = &source[line_start..if_tok.start as usize];
        if !indent.trim().is_empty() {
            continue;
        }
        let rbrace = code[rbrace_idx];
        let body_start = lbrace.end as usize;
        let body_end = rbrace.start as usize;
        let raw_body = source.get(body_start..body_end).unwrap_or("");
        let mut indented_body = String::with_capacity(raw_body.len() + 32);
        let mut first_line = true;
        for segment in raw_body.split_inclusive('\n') {
            if first_line {
                indented_body.push_str(segment);
                first_line = false;
            } else if segment.trim().is_empty() {
                indented_body.push_str(segment);
            } else {
                indented_body.push_str("    ");
                indented_body.push_str(segment);
            }
        }
        fixes.push(CodeFix {
            code: "NITPICK-TAINT-001".to_owned(),
            title: "Split compound Result guard into taint-safe nested `if`".to_owned(),
            edits: vec![TextEditHunk {
                range: range_of(lines, line_start, rbrace.end as usize),
                new_text: format!(
                    "{indent}if ({guard}) {{\n{indent}    if ({cond}) {{{indented_body}{indent}    }}\n{indent}}}"
                ),
            }],
        });
    }
    fixes
}

/// Start index of the postfix operand ending at `code[end - 1]`: a primary
/// (name, literal, parenthesized or indexed expression) plus any `.field`,
/// `->field`, call and index suffixes. `None` when no such operand ends there.
fn postfix_operand_start(code: &[&LexToken<'_>], end: usize) -> Option<usize> {
    fn primary_end(code: &[&LexToken<'_>], end: usize) -> Option<usize> {
        let tok = code.get(end.checked_sub(1)?)?;
        match tok.kind {
            SyntaxKind::Ident
            | SyntaxKind::IntLit
            | SyntaxKind::FloatLit
            | SyntaxKind::StringLit
            | SyntaxKind::RawStringLit
            | SyntaxKind::BlockStringLit
            | SyntaxKind::CharLit
            | SyntaxKind::TemplateString => Some(end - 1),
            SyntaxKind::Keyword if matches!(tok.text, "Self" | "move") => Some(end - 1),
            SyntaxKind::RParen => {
                matching_open(code, end - 1, SyntaxKind::LParen, SyntaxKind::RParen)
            }
            SyntaxKind::RBracket => {
                matching_open(code, end - 1, SyntaxKind::LBracket, SyntaxKind::RBracket)
            }
            SyntaxKind::RAngle => {
                let open = matching_open(code, end - 1, SyntaxKind::LAngle, SyntaxKind::RAngle)?;
                if open >= 2
                    && code[open - 1].kind == SyntaxKind::Colon
                    && code[open - 2].kind == SyntaxKind::Colon
                {
                    primary_end(code, open - 2)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
    let mut start = primary_end(code, end)?;
    loop {
        // A leading `(` or `[` is a call/index suffix when a callee or base
        // precedes it (`read_val(…)`, `move(br)`, `f::<T>(a)`, `a[i]`); include
        // that base. Statement keywords (`pass (x)`) are not callees.
        if matches!(code[start].kind, SyntaxKind::LParen | SyntaxKind::LBracket) {
            match primary_end(code, start) {
                Some(prev) => {
                    start = prev;
                    continue;
                }
                None => break,
            }
        }
        // `.field` / `->field` chains extend to their base expression.
        if start >= 1 && matches!(code[start - 1].kind, SyntaxKind::Dot | SyntaxKind::FatPtr) {
            match primary_end(code, start - 1) {
                Some(prev) => {
                    start = prev;
                    continue;
                }
                None => break,
            }
        }
        break;
    }
    Some(start)
}

fn detect_precedence_quickfixes(lines: &LineIndex<'_>, code: &[&LexToken<'_>]) -> Vec<CodeFix> {
    let mut fixes = Vec::new();
    for i in 0..code.len() {
        if code[i].kind != SyntaxKind::TrapUnwrap {
            continue;
        }
        // Error name after `?!`: an identifier path (`E9`, `mod.E9`).
        let Some(mut err_end) = code
            .get(i + 1)
            .filter(|t| t.kind == SyntaxKind::Ident)
            .map(|_| i + 1)
        else {
            continue;
        };
        while code
            .get(err_end + 1)
            .is_some_and(|t| t.kind == SyntaxKind::Dot)
            && code
                .get(err_end + 2)
                .is_some_and(|t| t.kind == SyntaxKind::Ident)
        {
            err_end += 2;
        }
        // Arithmetic straight after the error name is the trap form. An
        // already-parenthesized `(expr ?! E9) + …` has `)` here instead.
        if !code.get(err_end + 1).is_some_and(|t| {
            matches!(
                t.kind,
                SyntaxKind::Plus
                    | SyntaxKind::Minus
                    | SyntaxKind::Star
                    | SyntaxKind::Slash
                    | SyntaxKind::Percent
            )
        }) {
            continue;
        }
        let Some(mut operand_start) = postfix_operand_start(code, i) else {
            continue;
        };
        // `await` binds tighter than `?!`, and takes a call and nothing else.
        if operand_start > 0 && code[operand_start - 1].text == "await" {
            operand_start -= 1;
        }
        let open_at = code[operand_start].start as usize;
        let close_at = code[err_end].end as usize;
        fixes.push(CodeFix {
            code: "NITPICK-PREC-001".to_owned(),
            title: "Parenthesize `?!` before arithmetic operator".to_owned(),
            edits: vec![
                TextEditHunk {
                    range: range_of(lines, open_at, open_at),
                    new_text: "(".to_owned(),
                },
                TextEditHunk {
                    range: range_of(lines, close_at, close_at),
                    new_text: ")".to_owned(),
                },
            ],
        });
    }
    fixes
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SyntaxEngine;

impl SyntaxEngine {
    pub fn new() -> Self {
        Self
    }
}

impl SyntaxEnginePort for SyntaxEngine {
    fn parse_cst(&self, source_text: &str) -> LosslessCstHandle {
        let (tokens, parse_errors) = lex(source_text);
        let green = parse_to_green_node(&tokens);
        let root = SyntaxNode::new_root(green);
        let non_trivia_token_count = tokens.iter().filter(|t| !t.kind.is_trivia()).count();
        LosslessCstHandle {
            source_sha256: sha256_hex(source_text),
            lossless_text: root.text().to_string(),
            non_trivia_token_count,
            parse_errors,
        }
    }

    fn lex_tokens(&self, source_text: &str) -> Vec<SyntaxToken> {
        let (tokens, _) = lex(source_text);
        tokens
            .into_iter()
            .map(|t| SyntaxToken {
                kind: t.kind.as_str().to_owned(),
                text: t.text.to_owned(),
                span: ByteSpan {
                    start_byte: t.start,
                    end_byte: t.end,
                },
                is_trivia: t.kind.is_trivia(),
            })
            .collect()
    }

    fn semantic_tokens(&self, cst: &LosslessCstHandle) -> Vec<SemanticTokenRow> {
        let text = &cst.lossless_text;
        let lines = LineIndex::new(text);
        // Columns are UTF-16 code units, so lengths are too.
        let units = |t: &str| t.chars().map(char::len_utf16).sum::<usize>();
        highlights(text)
            .into_iter()
            .map(|h| {
                let (line, start_col) = lines.position_utf16(h.span.start);
                SemanticTokenRow {
                    line,
                    start_col,
                    length: u32::try_from(units(&text[h.span])).unwrap_or(0),
                    token_type: h.token_type.to_owned(),
                    modifiers: h.modifiers.into_iter().map(str::to_owned).collect(),
                }
            })
            .collect()
    }

    fn syntax_quickfixes(&self, cst: &LosslessCstHandle) -> Vec<CodeFix> {
        let source = &cst.lossless_text;
        let (tokens, _) = lex(source);
        let mut fixes = Vec::new();

        for tok in &tokens {
            if tok.kind == SyntaxKind::InvalidPrefixNum {
                if let Some(converted) = convert_prefixed_literal(tok.text) {
                    let end_col = tok
                        .col
                        .saturating_add(u32::try_from(tok.text.len()).unwrap_or(0));
                    fixes.push(CodeFix {
                        code: "NITPICK-LEX-003".to_owned(),
                        title: format!("Convert `{}` to `{converted}`", tok.text),
                        edits: vec![TextEditHunk {
                            range: LineColRange {
                                start_line: tok.line,
                                start_col: tok.col,
                                end_line: tok.line,
                                end_col,
                            },
                            new_text: converted,
                        }],
                    });
                }
            }
        }

        let lines = LineIndex::new(source);
        let code = code_tokens(&tokens);
        fixes.extend(detect_taint_quickfixes(source, &lines, &code));
        fixes.extend(detect_precedence_quickfixes(&lines, &code));
        fixes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_proto::error::ProtoResult;
    use nitpick_testkit::load_golden_fixtures;

    #[test]
    fn exact_170_keywords_unique_and_lookup() {
        let mut seen = std::collections::BTreeSet::new();
        for kw in KEYWORDS {
            assert!(seen.insert(kw), "duplicate keyword {kw}");
            assert!(is_keyword(kw));
            assert!(keyword_category(kw).is_some());
        }
        assert_eq!(seen.len(), 170);
        assert!(!is_keyword("iffy"));
    }

    #[test]
    fn lossless_roundtrip_on_all_25_golden_fixtures() -> ProtoResult<()> {
        let engine = SyntaxEngine::new();
        let fixtures = load_golden_fixtures()?;
        assert_eq!(fixtures.len(), 25);
        for f in &fixtures {
            let cst = engine.parse_cst(&f.content);
            assert_eq!(
                cst.lossless_text, f.content,
                "lossless round-trip failed for {}",
                f.name
            );
        }
        Ok(())
    }

    #[test]
    fn underscore_result_ops_lex_before_idents() {
        let (tokens, diags) = lex("_?foo(); _!bar(); _~x; _^baz(); _helper();");
        assert!(diags.is_empty());
        let kinds: Vec<SyntaxKind> = tokens
            .iter()
            .filter(|t| !t.kind.is_trivia())
            .map(|t| t.kind)
            .collect();
        assert_eq!(kinds[0], SyntaxKind::DropOp);
        assert_eq!(kinds[1], SyntaxKind::Ident);
        assert_eq!(kinds[5], SyntaxKind::RawOp);
        assert_eq!(kinds[10], SyntaxKind::DiscardOp);
        assert_eq!(kinds[13], SyntaxKind::RelayOp);
        assert_eq!(kinds[18], SyntaxKind::Ident);
    }

    #[test]
    fn signed_exponent_is_part_of_the_float_literal() {
        let literals = |src: &str| -> Vec<String> {
            lex(src)
                .0
                .iter()
                .filter(|t| !t.kind.is_trivia())
                .map(|t| t.text.to_owned())
                .collect()
        };
        assert_eq!(literals("4.9e-201f64"), ["4.9e-201f64"]);
        assert_eq!(literals("1.5e-3f64 - x"), ["1.5e-3f64", "-", "x"]);
        // Not an exponent: a hex digit E, a bare subtraction, a missing digit,
        // and a literal with no decimal point (a float needs one).
        assert_eq!(literals("0BADEhexu32-1u32"), ["0BADEhexu32", "-", "1u32"]);
        assert_eq!(literals("3.5f64-x"), ["3.5f64", "-", "x"]);
        assert_eq!(literals("7e-x"), ["7e", "-", "x"]);
        assert_eq!(literals("2e+10"), ["2e", "+", "10"]);
    }

    #[test]
    fn valid_suffixes_are_not_c_prefixes() {
        let (_, diagnostics) = lex("0BADhexu16 0binu8 0octu32 0xFF");
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].message.contains("0xFF"));
    }

    #[test]
    fn a_prefixed_literal_fix_is_offered_only_when_the_lexer_accepts_it() {
        let engine = SyntaxEngine::new();
        for (literal, want) in [
            // What stands around it says how wide it is, as with `0xFF`.
            ("0x7FFFFFFFFFFFFFFF", Some("7FFFFFFFFFFFFFFFhex")),
            ("0xFFFF_FFFF", Some("0FFFFFFFFhex")),
            ("0x1fu8", Some("1Fhexu8")),
            // Past the 64-bit envelope, whatever the type.
            ("0x8000000000000000", None),
            ("0xFFFFFFFFFFFFFFFF", None),
            ("0xFFFFFFFFFFFFFFFFu128", None),
            ("0x10000000000000000", None),
        ] {
            let source = format!("uint64:v = {literal};");
            let fixes = engine.syntax_quickfixes(&engine.parse_cst(&source));
            let offered: Vec<&str> = fixes
                .iter()
                .filter(|f| f.code == "NITPICK-LEX-003")
                .map(|f| f.edits[0].new_text.as_str())
                .collect();
            assert_eq!(offered, want.into_iter().collect::<Vec<_>>(), "{literal}");
            for text in offered {
                assert!(lex(text).1.is_empty(), "{text} is refused by the lexer");
            }
        }
    }

    #[test]
    fn every_quickfix_fires() {
        let engine = SyntaxEngine::new();

        let lex_src = "int32:bad = 0xFF;\nint32:b = 0b1010;\nint32:o = 0o755;";
        let lex_fixes = engine.syntax_quickfixes(&engine.parse_cst(lex_src));
        assert!(lex_fixes
            .iter()
            .any(|f| f.code == "NITPICK-LEX-003" && f.edits[0].new_text == "0FFhex"));
        assert!(lex_fixes.iter().any(|f| f.edits[0].new_text == "1010bin"));
        assert!(lex_fixes.iter().any(|f| f.edits[0].new_text == "755oct"));

        let taint_src = "if (!r.is_error && r.value > 0i32) {\n    exit 0i32;\n}";
        let taint_fixes = engine.syntax_quickfixes(&engine.parse_cst(taint_src));
        assert!(taint_fixes.iter().any(|f| f.code == "NITPICK-TAINT-001"));

        let prec_src = "int32:v = read_val(5i32) ?! E9 + 1i32;";
        let prec_fixes = engine.syntax_quickfixes(&engine.parse_cst(prec_src));
        assert!(prec_fixes.iter().any(|f| f.code == "NITPICK-PREC-001"));
    }

    /// Applies a fix's edits the way an editor would (last edit first), so a
    /// test can assert on the code a user would actually end up with.
    fn apply_fix(source: &str, fix: &CodeFix) -> String {
        fn offset(source: &str, line: u32, col: u32) -> usize {
            let mut cur_line = 1u32;
            let mut cur_col = 1u32;
            for (byte, ch) in source.char_indices() {
                if cur_line == line && cur_col == col {
                    return byte;
                }
                if ch == '\n' {
                    if cur_line == line {
                        return byte;
                    }
                    cur_line += 1;
                    cur_col = 1;
                } else {
                    cur_col += ch.len_utf16() as u32;
                }
            }
            source.len()
        }
        let mut edits: Vec<(usize, usize, &str)> = fix
            .edits
            .iter()
            .map(|e| {
                (
                    offset(source, e.range.start_line, e.range.start_col),
                    offset(source, e.range.end_line, e.range.end_col),
                    e.new_text.as_str(),
                )
            })
            .collect();
        edits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        let mut out = source.to_owned();
        for (start, end, text) in edits {
            out.replace_range(start..end, text);
        }
        out
    }

    fn only_fix(engine: &SyntaxEngine, src: &str, code: &str) -> CodeFix {
        let fixes = engine.syntax_quickfixes(&engine.parse_cst(src));
        let found: Vec<&CodeFix> = fixes.iter().filter(|f| f.code == code).collect();
        assert_eq!(found.len(), 1, "expected one {code} fix in {src:?}");
        (*found[0]).clone()
    }

    #[test]
    fn taint_fix_applied_keeps_body_and_balances_braces() {
        let engine = SyntaxEngine::new();
        let src = "if (!r.is_error && r.value > 0i32) {\n    exit 0i32;\n}";
        let fix = only_fix(&engine, src, "NITPICK-TAINT-001");
        assert_eq!(
            apply_fix(src, &fix),
            "if (!r.is_error) {\n    if (r.value > 0i32) {\n        exit 0i32;\n    }\n}"
        );
        // Same-line bodies and `else` are refused, never mangled. So is `||`:
        // what stands behind it also counts after an error.
        for refused in [
            "if (!r.is_error && r.value > 0i32) { exit 0i32; }",
            "if (!r.is_error && r.value > 0i32) {\n    exit 0i32;\n} else {\n    exit 1i32;\n}",
            "if (!r.is_error && r.value > 0i32 || force) {\n    exit 0i32;\n}",
            "if ((!r.is_error || force) && r.value > 0i32) {\n    exit 0i32;\n}",
        ] {
            let fixes = engine.syntax_quickfixes(&engine.parse_cst(refused));
            assert!(
                fixes.iter().all(|f| f.code != "NITPICK-TAINT-001"),
                "taint fix must refuse {refused:?}"
            );
        }
    }

    #[test]
    fn precedence_fix_applied_parenthesizes_only_the_trap() {
        let engine = SyntaxEngine::new();
        let src = "int32:v = read_val(5i32) ?! E9 + 1i32;";
        let fix = only_fix(&engine, src, "NITPICK-PREC-001");
        assert_eq!(
            apply_fix(src, &fix),
            "int32:v = (read_val(5i32) ?! E9) + 1i32;"
        );
        // `pass` stays outside the parentheses.
        let src = "pass read_val(5i32) ?! E9 + 1i32;";
        let fix = only_fix(&engine, src, "NITPICK-PREC-001");
        assert_eq!(apply_fix(src, &fix), "pass (read_val(5i32) ?! E9) + 1i32;");
        // `await` takes the call alone, so it goes inside.
        let src = "int64:v = 1i64 + await f(1i64) ?! E9 + 1i64;";
        let fix = only_fix(&engine, src, "NITPICK-PREC-001");
        assert_eq!(
            apply_fix(src, &fix),
            "int64:v = 1i64 + (await f(1i64) ?! E9) + 1i64;"
        );
        // Already parenthesized, and `?!` inside a string: no fix at all.
        for quiet in [
            "int32:v = (read_val(5i32) ?! E9) + 1i32;",
            "string:s = \"warn ?! E9 + now\";",
            "// read_val(5i32) ?! E9 + 1i32 in a comment\nint32:v = 1i32;",
        ] {
            let fixes = engine.syntax_quickfixes(&engine.parse_cst(quiet));
            assert!(
                fixes.iter().all(|f| f.code != "NITPICK-PREC-001"),
                "precedence fix must stay quiet for {quiet:?}"
            );
        }
    }

    /// An editor asks for the fixes after every change of the text.
    #[test]
    fn many_fixes_in_a_long_file_take_no_longer_than_reading_it() {
        let engine = SyntaxEngine::new();
        let line = "    int32:v = read_val(5i32) ?! E9 + 0xFF;\n";
        let cst = engine.parse_cst(&line.repeat(2_000));
        let start = std::time::Instant::now();
        let read = lex(&cst.lossless_text).0.len();
        let reading = start.elapsed();
        let start = std::time::Instant::now();
        let fixes = engine.syntax_quickfixes(&cst);
        assert!(read > 0 && fixes.len() == 4_000);
        let took = start.elapsed();
        assert!(
            took < reading * 20,
            "{took:?} for the fixes, {reading:?} for the text"
        );
    }

    #[test]
    fn unterminated_literals_stop_at_the_newline_with_a_diagnostic() {
        let (tokens, diags) = lex("string:s = \"oops;\nint32:y = 1i32;");
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code, "NITPICK-LEX-005");
        // The declaration after the broken string still lexes.
        assert!(tokens.iter().any(|t| t.text == "y"));
        assert!(tokens.iter().any(|t| t.text == "1i32"));

        let (_, diags) = lex("string:s = \"oops");
        assert_eq!(diags[0].code, "NITPICK-LEX-005");
        let (_, diags) = lex("char:c = 'a");
        assert_eq!(diags[0].code, "NITPICK-LEX-008");
        let (_, diags) = lex("char:c = 'ab';");
        assert_eq!(diags[0].code, "NITPICK-LEX-008");
        let (_, diags) = lex("string:s = `oops;");
        assert_eq!(diags[0].code, "NITPICK-LEX-006");
        // Well-formed literals stay quiet.
        let (_, diags) = lex("string:s = \"ok\"; char:c = 'a'; string:t = `x`;");
        assert!(diags.is_empty());
    }

    #[test]
    fn second_decimal_point_starts_a_new_token() {
        let (tokens, _) = lex("1.2.3f64");
        let texts: Vec<&str> = tokens
            .iter()
            .filter(|t| !t.kind.is_trivia())
            .map(|t| t.text)
            .collect();
        assert_eq!(texts, ["1.2", ".", "3f64"]);
    }

    #[test]
    fn deeply_nested_input_parses_without_overflowing() {
        let engine = SyntaxEngine::new();
        let mut src = String::from("func:main = int32() {\n");
        for _ in 0..5_000 {
            src.push_str("if (true) {\n");
        }
        src.push_str("exit 0i32;\n");
        for _ in 0..5_000 {
            src.push_str("}\n");
        }
        src.push_str("};\n");
        let cst = engine.parse_cst(&src);
        assert_eq!(cst.lossless_text, src, "deep parse must stay lossless");

        // A bottomless `else if` chain takes the other recursion path.
        let mut src = String::from("func:main = int32() {\nif (true) {\n}\n");
        for _ in 0..5_000 {
            src.push_str("else if (true) {\n}\n");
        }
        src.push_str("};\n");
        let cst = engine.parse_cst(&src);
        assert_eq!(cst.lossless_text, src);
    }

    #[test]
    fn templates_and_base_suffix_literals_lex_cleanly() {
        let src = "uint8:h = 0FFhexu8; trit:t = 1T01tri; string:s = `val=&{map({a: 1})}`;";
        let (tokens, diags) = lex(src);
        assert!(diags.is_empty());
        assert!(tokens.iter().any(|t| t.kind == SyntaxKind::TemplateString));
        assert!(tokens
            .iter()
            .any(|t| t.text == "0FFhexu8" && t.kind == SyntaxKind::IntLit));
        assert!(tokens
            .iter()
            .any(|t| t.text == "1T01tri" && t.kind == SyntaxKind::IntLit));
    }

    #[test]
    fn extended_operators_raw_block_strings_and_d147_literals_lex_cleanly() {
        let src = r####"
            trit:a = 0Tt;
            nyte:b = 0Bnon;
            string:r1 = r"raw\npath";
            string:blk = """multi
line""";
            int32:x = obj?.val ?? 1i32;
            int32:y = may_fail() ??! E9;
            int32:w = (x +% 1i32) -% (x *% 2i32);
            w +%= 1i32;
            w -%= 1i32;
            w *%= 2i32;
            int32:cmp = x <=> y;
            range:rg1 = 0i32..*10i32;
            range:rg2 = 0i32..^10i32;
            int32:p = x |> f <| y;
            w++;
            w--;
        "####;
        let (tokens, diags) = lex(src);
        assert!(diags.is_empty(), "unexpected lex diagnostics: {diags:?}");
        for (expected_text, expected_kind) in [
            ("0Tt", SyntaxKind::IntLit),
            ("0Bnon", SyntaxKind::IntLit),
            ("?.", SyntaxKind::QuestionDot),
            ("??", SyntaxKind::QuestionQuestion),
            ("??!", SyntaxKind::QuestionQuestionBang),
            ("+%", SyntaxKind::PlusWrap),
            ("-%", SyntaxKind::MinusWrap),
            ("*%", SyntaxKind::StarWrap),
            ("+%=", SyntaxKind::PlusWrapEq),
            ("-%=", SyntaxKind::MinusWrapEq),
            ("*%=", SyntaxKind::StarWrapEq),
            ("<=>", SyntaxKind::Spaceship),
            ("..*", SyntaxKind::DotDotStar),
            ("..^", SyntaxKind::DotDotCaret),
            ("|>", SyntaxKind::PipeFwd),
            ("<|", SyntaxKind::PipeBack),
            ("++", SyntaxKind::PlusPlus),
            ("--", SyntaxKind::MinusMinus),
        ] {
            assert!(
                tokens
                    .iter()
                    .any(|t| t.text == expected_text && t.kind == expected_kind),
                "missing token {expected_text:?} ({expected_kind:?}) in {tokens:?}"
            );
        }
        assert!(tokens.iter().filter(|t| t.kind.is_string_literal()).count() >= 2);
    }

    #[test]
    fn taint_fix_handles_block_comment_before_brace() {
        let engine = SyntaxEngine::new();
        let src = "if (!r.is_error && r.value > 0i32) /* guard */ {\n    exit 0i32;\n}";
        let fix = only_fix(&engine, src, "NITPICK-TAINT-001");
        let applied = apply_fix(src, &fix);
        assert!(applied.contains("if (!r.is_error)"));
        assert!(applied.contains("if (r.value > 0i32)"));
        assert_eq!(applied.matches('{').count(), applied.matches('}').count());
    }
}
