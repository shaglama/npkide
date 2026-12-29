//! What each token is, for editors that colour code by asking the server.

use std::ops::Range;

use crate::lexer::{tokens_with_code, TokenAt};
use crate::syntax_kind::SyntaxKind;

/// A stretch of one line with what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlight {
    pub span: Range<usize>,
    /// `keyword`, `operator`, `number`, `string`, `invalid`, or `variable`
    /// for any name.
    pub token_type: &'static str,
    pub modifiers: Vec<&'static str>,
}

/// The keywords, operators, literals and names of `source`, in order.
///
/// The code inside a template literal is code: the literal comes in the
/// pieces of text around it. A literal over several lines comes line by line,
/// which is the only way every editor takes it.
pub fn highlights(source: &str) -> Vec<Highlight> {
    let mut out = Painter {
        source,
        found: Vec::new(),
    };
    // The template literals around the place reached, with where the piece of
    // text at hand starts, or `None` inside an interpolation.
    let mut templates: Vec<(usize, Option<usize>)> = Vec::new();
    let mut fixed = false;
    let mut limit = false;
    let mut before: Option<SyntaxKind> = None;
    for token in tokens_with_code(source) {
        while let Some(&(end, text)) = templates.last().filter(|(end, _)| *end <= token.start) {
            out.paint(text.unwrap_or(end)..end, "string", Vec::new());
            templates.pop();
        }
        if let Some((_, text)) = templates.last_mut() {
            if token.kind == SyntaxKind::Whitespace {
                // The end of an interpolation. Its `}` is text again.
                *text = text.or(Some(token.start));
                continue;
            }
            if let Some(from) = text.take() {
                let gap = &source[from..token.start];
                let end = gap.rfind("&{").map_or(token.start, |at| from + at + 2);
                out.paint(from..end, "string", Vec::new());
            }
        }
        if token.kind == SyntaxKind::TemplateString {
            templates.push((token.end, Some(token.start)));
            before = Some(token.kind);
            continue;
        }
        if token.kind == SyntaxKind::Keyword {
            fixed |= token.text == "fixed";
            limit |= token.text == "limit";
        }
        let named = token.kind == SyntaxKind::Ident && before == Some(SyntaxKind::Colon);
        if let Some((token_type, mut modifiers)) = kind_of(&token) {
            if named {
                // `fixed limit<Percent> int32:share` is about `share`.
                modifiers.extend(std::mem::take(&mut fixed).then_some("fixedBinding"));
                modifiers.extend(std::mem::take(&mut limit).then_some("limitGuarded"));
            }
            out.paint(token.start..token.end, token_type, modifiers);
        }
        if matches!(
            token.kind,
            SyntaxKind::Semi
                | SyntaxKind::Eq
                | SyntaxKind::LBrace
                | SyntaxKind::RBrace
                | SyntaxKind::Comma
                | SyntaxKind::RParen
        ) {
            fixed = false;
            limit = false;
        }
        before = Some(token.kind);
    }
    while let Some((end, text)) = templates.pop() {
        out.paint(text.unwrap_or(end)..end, "string", Vec::new());
    }
    out.found
}

fn kind_of(token: &TokenAt<'_>) -> Option<(&'static str, Vec<&'static str>)> {
    let plain = |token_type| Some((token_type, Vec::new()));
    match token.kind {
        SyntaxKind::Keyword => Some((
            "keyword",
            match token.text {
                "wild" | "wildx" => vec!["wildMemory"],
                "fixed" => vec!["fixedBinding"],
                "limit" => vec!["limitGuarded"],
                "never" | "raw" => vec!["neverFails"],
                _ => Vec::new(),
            },
        )),
        SyntaxKind::TrapUnwrap | SyntaxKind::TrapPanic | SyntaxKind::QuestionQuestionBang => {
            Some(("operator", vec!["trappingSite"]))
        }
        SyntaxKind::RawOp => Some(("operator", vec!["neverFails"])),
        SyntaxKind::BorrowMut | SyntaxKind::BorrowImm => plain("operator"),
        SyntaxKind::IntLit | SyntaxKind::FloatLit => plain("number"),
        SyntaxKind::InvalidPrefixNum => plain("invalid"),
        SyntaxKind::CharLit => plain("string"),
        kind if kind.is_string_literal() => plain("string"),
        SyntaxKind::Ident => plain("variable"),
        _ => None,
    }
}

struct Painter<'a> {
    source: &'a str,
    found: Vec<Highlight>,
}

impl Painter<'_> {
    /// Adds what is on each line of `span`.
    fn paint(
        &mut self,
        span: Range<usize>,
        token_type: &'static str,
        modifiers: Vec<&'static str>,
    ) {
        let mut start = span.start;
        for line in self.source[span].split_inclusive('\n') {
            let end = start + line.trim_end_matches(['\r', '\n']).len();
            if end > start {
                self.found.push(Highlight {
                    span: start..end,
                    token_type,
                    modifiers: modifiers.clone(),
                });
            }
            start += line.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::highlights;

    fn shown(source: &str) -> Vec<String> {
        let found = highlights(source);
        // In order, and never over one another.
        assert!(found.windows(2).all(|w| w[0].span.end <= w[1].span.start));
        let show = |h: &super::Highlight| {
            let text = &source[h.span.clone()];
            assert!(!text.contains(['\n', '\r']) && !text.is_empty());
            let mut shown = format!("{} {text}", &h.token_type[..3]);
            for modifier in &h.modifiers {
                shown.push_str(&format!(" +{modifier}"));
            }
            shown
        };
        found.iter().map(show).collect()
    }

    #[test]
    fn tokens_are_told_apart() {
        assert_eq!(
            shown("fixed limit<Pct> int32:x = f() ?! E; raw 0xFF + 1.5; // no\n'é' _! $$m x"),
            [
                "key fixed +fixedBinding",
                "key limit +limitGuarded",
                "var Pct",
                "key int32",
                "var x +fixedBinding +limitGuarded",
                "var f",
                "ope ?! +trappingSite",
                "var E",
                "key raw +neverFails",
                "inv 0xFF",
                "num 1.5",
                "str 'é'",
                "ope _! +neverFails",
                "ope $$m",
                "var x",
            ]
        );
        // The modifiers are of the name that is declared, not of a later one.
        assert_eq!(shown("fixed int32; int32:x")[3], "var x");
    }

    #[test]
    fn a_template_is_text_around_code_and_every_piece_is_on_one_line() {
        assert_eq!(
            shown("`a &{ x + `in &{y}` } b\r\n c &{}`; \"\"\"one\n\ntwo\"\"\""),
            [
                "str `a &{",
                "var x",
                "str `in &{",
                "var y",
                "str }`",
                "str } b",
                "str  c &{}`",
                "str \"\"\"one",
                "str two\"\"\"",
            ]
        );
        assert_eq!(shown("`&{x}&{y}`").len(), 5);
        // Unfinished.
        assert_eq!(shown("`a &{x"), ["str `a &{", "var x"]);
        assert_eq!(shown("`a &{x} b"), ["str `a &{", "var x", "str } b"]);
        assert_eq!(shown("`a &{`b"), ["str `a &{", "str `b"]);
    }
}
