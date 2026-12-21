#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

pub mod keywords;
pub mod lexer;
pub mod line_index;
pub mod parser;
pub mod syntax_kind;

use nitpick_proto::domain::{
    ByteSpan, CodeFix, LineColRange, LosslessCstHandle, SemanticTokenRow, SyntaxToken, TextEditHunk,
};
use nitpick_proto::ports::SyntaxEnginePort;
use sha2::{Digest, Sha256};

pub use crate::keywords::{is_keyword, keyword_category, KeywordCategory, KEYWORDS};
pub use crate::lexer::{lex, LexToken};
pub use crate::line_index::LineIndex;
pub use crate::parser::parse_to_green_node;
pub use crate::syntax_kind::{NitpickLanguage, SyntaxKind, SyntaxNode, SyntaxTokenNode};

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

fn byte_to_line_col(source: &str, byte_offset: usize) -> (u32, u32) {
    let mut line: u32 = 1;
    let mut col: u32 = 1;
    let capped = byte_offset.min(source.len());
    for ch in source[..capped].chars() {
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += ch.len_utf16() as u32;
        }
    }
    (line, col)
}

fn convert_prefixed_literal(text: &str) -> Option<String> {
    let (base, suffix, min_width) = match text.as_bytes().get(1)? {
        b'x' | b'X' => (16, "hex", 8),
        b'b' | b'B' => (2, "bin", 8),
        b'o' | b'O' => (8, "oct", 16),
        _ => return None,
    };
    let digits = text.get(2..)?.replace('_', "");
    let value = u128::from_str_radix(&digits, base).ok()?;
    let bits = (128 - value.leading_zeros()).max(min_width);
    let prefix = if digits.starts_with(|c: char| c.is_ascii_digit()) {
        ""
    } else {
        "0"
    };
    Some(format!(
        "{prefix}{}{suffix}u{}",
        digits.to_ascii_uppercase(),
        bits.next_power_of_two()
    ))
}

fn detect_taint_quickfixes(source: &str) -> Vec<CodeFix> {
    let mut fixes = Vec::new();
    for (idx, line_text) in source.lines().enumerate() {
        let trimmed = line_text.trim();
        if let Some(inner) = trimmed
            .strip_prefix("if (")
            .and_then(|s| s.split(')').next())
        {
            if inner.contains(".is_error") && inner.contains("&&") && inner.contains(".value") {
                let parts: Vec<&str> = inner.splitn(2, "&&").collect();
                if let (Some(guard), Some(cond)) = (parts.first(), parts.get(1)) {
                    let line_no = u32::try_from(idx + 1).unwrap_or(1);
                    let end_col = u32::try_from(line_text.len() + 1).unwrap_or(1);
                    let indent_len = line_text.len().saturating_sub(line_text.trim_start().len());
                    let indent = &line_text[..indent_len];
                    let replacement = format!(
                        "{indent}if ({}) {{\n{indent}    if ({}) {{",
                        guard.trim(),
                        cond.trim()
                    );
                    fixes.push(CodeFix {
                        code: "NITPICK-TAINT-001".to_owned(),
                        title: "Split compound Result guard into taint-safe nested `if`".to_owned(),
                        edits: vec![TextEditHunk {
                            range: LineColRange {
                                start_line: line_no,
                                start_col: 1,
                                end_line: line_no,
                                end_col,
                            },
                            new_text: replacement,
                        }],
                    });
                }
            }
        }
    }
    fixes
}

fn detect_precedence_quickfixes(source: &str) -> Vec<CodeFix> {
    let mut fixes = Vec::new();
    for (idx, line_text) in source.lines().enumerate() {
        let Some(trap_pos) = line_text.find("?!") else {
            continue;
        };
        let after_trap = &line_text[trap_pos + 2..];
        let rhs_end = after_trap.find(';').unwrap_or(after_trap.len());
        let rhs = &after_trap[..rhs_end];
        let has_arith_after_err =
            rhs.contains('+') || rhs.contains('-') || rhs.contains('*') || rhs.contains('/');
        if !has_arith_after_err {
            continue;
        }
        // Skip already parenthesized `(expr ?! Err) + rhs`
        let before_trap = &line_text[..trap_pos];
        if before_trap.contains('(') && rhs.contains(')') {
            continue;
        }
        let op_start = if let Some(eq_pos) = before_trap.rfind('=') {
            eq_pos + 1
        } else {
            0
        };
        let expr_lhs = before_trap[op_start..].trim();
        let after_parts: Vec<&str> = rhs.splitn(2, ['+', '-', '*', '/']).collect();
        if let (Some(err_name), Some(rest)) = (after_parts.first(), after_parts.get(1)) {
            let op_char = rhs
                .chars()
                .find(|c| matches!(c, '+' | '-' | '*' | '/'))
                .unwrap_or('+');
            let line_no = u32::try_from(idx + 1).unwrap_or(1);
            let start_col = u32::try_from(op_start + 1).unwrap_or(1);
            let end_col = u32::try_from(trap_pos + 2 + rhs_end + 1).unwrap_or(1);
            fixes.push(CodeFix {
                code: "NITPICK-PREC-001".to_owned(),
                title: "Parenthesize `?!` before arithmetic operator".to_owned(),
                edits: vec![TextEditHunk {
                    range: LineColRange {
                        start_line: line_no,
                        start_col,
                        end_line: line_no,
                        end_col,
                    },
                    new_text: format!(
                        " ({expr_lhs} ?! {}) {op_char} {}",
                        err_name.trim(),
                        rest.trim()
                    ),
                }],
            });
        }
    }
    fixes
}

fn detect_bare_call_quickfixes(source: &str, root: &SyntaxNode) -> Vec<CodeFix> {
    let mut fixes = Vec::new();
    for node in root.descendants() {
        if node.kind() != SyntaxKind::Stmt {
            continue;
        }
        let text = node.text().to_string();
        let trimmed = text.trim();
        let Some(body) = trimmed.strip_suffix(';') else {
            continue;
        };
        let Some(paren_idx) = body.find('(') else {
            continue;
        };
        if !body.ends_with(')') {
            continue;
        }
        let callee = body[..paren_idx].trim();
        if callee.is_empty()
            || callee.starts_with("drop ")
            || callee.starts_with("discard")
            || callee.starts_with("exit")
            || callee.starts_with("pass")
            || callee.starts_with("fail")
            || callee.starts_with("relay")
            || callee.starts_with("_?")
            || callee.starts_with("_!")
            || callee.starts_with("_~")
            || callee.starts_with("_^")
            || callee.contains('=')
            || callee.contains(' ')
        {
            continue;
        }
        let leading_ws = text.len().saturating_sub(text.trim_start().len());
        let start_byte = usize::from(node.text_range().start()).saturating_add(leading_ws);
        let end_byte = usize::from(node.text_range().end());
        let (start_line, start_col) = byte_to_line_col(source, start_byte);
        let (end_line, end_col) = byte_to_line_col(source, end_byte);
        fixes.push(CodeFix {
            code: "NITPICK-TYPE-039".to_owned(),
            title: format!("Discard unused call result: `discard({body});`"),
            edits: vec![TextEditHunk {
                range: LineColRange {
                    start_line,
                    start_col,
                    end_line,
                    end_col,
                },
                new_text: format!("discard({body});"),
            }],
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
        let (tokens, _) = lex(&cst.lossless_text);
        let mut out = Vec::new();
        let mut prev_non_trivia: Option<&str> = None;

        for tok in &tokens {
            if tok.kind.is_trivia() {
                continue;
            }
            let len = u32::try_from(tok.text.chars().count()).unwrap_or(0);
            let line_zero = tok.line.saturating_sub(1);
            let col_zero = tok.col.saturating_sub(1);
            let mut modifiers: Vec<String> = Vec::new();
            let token_type = match tok.kind {
                SyntaxKind::Keyword => {
                    match tok.text {
                        "wild" | "wildx" => modifiers.push("nitpick.wildMemory".to_owned()),
                        "fixed" => modifiers.push("nitpick.fixedBinding".to_owned()),
                        "limit" => modifiers.push("nitpick.limitGuarded".to_owned()),
                        "never" | "raw" => modifiers.push("nitpick.neverFails".to_owned()),
                        _ => {}
                    }
                    "keyword"
                }
                SyntaxKind::TrapUnwrap | SyntaxKind::TrapPanic => {
                    modifiers.push("nitpick.trappingSite".to_owned());
                    "operator"
                }
                SyntaxKind::RawOp => {
                    modifiers.push("nitpick.neverFails".to_owned());
                    "operator"
                }
                SyntaxKind::BorrowMut | SyntaxKind::BorrowImm => "operator",
                SyntaxKind::IntLit | SyntaxKind::FloatLit => "number",
                SyntaxKind::InvalidPrefixNum => "invalid",
                SyntaxKind::StringLit | SyntaxKind::TemplateString | SyntaxKind::CharLit => {
                    "string"
                }
                SyntaxKind::Ident => {
                    if prev_non_trivia == Some("fixed") {
                        modifiers.push("nitpick.fixedBinding".to_owned());
                    }
                    if prev_non_trivia == Some("limit") {
                        modifiers.push("nitpick.limitGuarded".to_owned());
                    }
                    "variable"
                }
                _ => {
                    prev_non_trivia = Some(tok.text);
                    continue;
                }
            };
            prev_non_trivia = Some(tok.text);
            out.push(SemanticTokenRow {
                line: line_zero,
                start_col: col_zero,
                length: len,
                token_type: token_type.to_owned(),
                modifiers,
            });
        }
        out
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

        fixes.extend(detect_taint_quickfixes(source));
        fixes.extend(detect_precedence_quickfixes(source));

        let root = SyntaxNode::new_root(parse_to_green_node(&tokens));
        fixes.extend(detect_bare_call_quickfixes(source, &root));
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
        assert_eq!(literals("2e+10"), ["2e+10"]);
        assert_eq!(literals("1.5e-3f64 - x"), ["1.5e-3f64", "-", "x"]);
        // Not an exponent: a hex digit E, a bare subtraction, a missing digit.
        assert_eq!(literals("0BADEhexu32-1u32"), ["0BADEhexu32", "-", "1u32"]);
        assert_eq!(literals("3.5f64-x"), ["3.5f64", "-", "x"]);
        assert_eq!(literals("7e-x"), ["7e", "-", "x"]);
    }

    #[test]
    fn valid_suffixes_are_not_c_prefixes() {
        let (_, diagnostics) = lex("0BADhexu16 0binu8 0octu32 0xFF");
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].message.contains("0xFF"));
    }

    #[test]
    fn all_four_quickfixes_fire_on_fixtures() {
        let engine = SyntaxEngine::new();

        let lex_src = "int32:bad = 0xFF;\nint32:b = 0b1010;\nint32:o = 0o755;";
        let lex_fixes = engine.syntax_quickfixes(&engine.parse_cst(lex_src));
        assert!(lex_fixes
            .iter()
            .any(|f| f.code == "NITPICK-LEX-003" && f.edits[0].new_text == "0FFhexu8"));
        assert!(lex_fixes.iter().any(|f| f.edits[0].new_text == "1010binu8"));
        assert!(lex_fixes.iter().any(|f| f.edits[0].new_text == "755octu16"));

        let taint_src = "if (!r.is_error && r.value > 0i32) {\n    exit 0i32;\n}";
        let taint_fixes = engine.syntax_quickfixes(&engine.parse_cst(taint_src));
        assert!(taint_fixes.iter().any(|f| f.code == "NITPICK-TAINT-001"));

        let prec_src = "int32:v = read_val(5i32) ?! E9 + 1i32;";
        let prec_fixes = engine.syntax_quickfixes(&engine.parse_cst(prec_src));
        assert!(prec_fixes.iter().any(|f| f.code == "NITPICK-PREC-001"));

        let bare_src = "func:main = int32() {\n    helper();\n};";
        let bare_fixes = engine.syntax_quickfixes(&engine.parse_cst(bare_src));
        assert!(bare_fixes.iter().any(|f| f.code == "NITPICK-TYPE-039"));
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
}
