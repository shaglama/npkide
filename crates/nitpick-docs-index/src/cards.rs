//! Cards for the tokens that are not words: operators and number literals.
//!
//! A word under the pointer shows its declaration or what the keyword does
//! (see `keywords`). The sigils carry as much of Nitpick's meaning (`?!`,
//! `?|`, `_^`, `=>!`, `+%`, `$$m`), and each has a row in the Operator
//! Reference's own tables, so this module reads those tables out of the
//! bundle and answers with the row.
//!
//! A number literal's card is computed: its value in decimal and in each of
//! the bases Nitpick has a literal for, written as a literal that could be
//! pasted back, and which of the ternary types can hold it.

use std::collections::BTreeMap;

use nitpick_syntax::{int_literal, token_under_pointer, NumBase, SyntaxKind};

/// One row of an operator table in the bundled Operator Reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorCard {
    /// The operator as it is written in source, such as `?!`.
    pub spelling: String,
    pub name: String,
    pub description: String,
    pub example: String,
    /// The reference section holding the row, such as
    /// "5. Result & Safety (Error Handling)".
    pub section_title: String,
    pub section_id: u32,
    /// The operator's precedence level and that level's name, where the
    /// reference's precedence table lists it. Level 1 binds tightest.
    pub precedence: Option<(u8, String)>,
}

/// What the editor shows for the token at one place in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenCard {
    /// A card, in Markdown, for the token at these byte offsets, and the
    /// section it is from.
    Card {
        markdown: String,
        section_id: Option<u32>,
        start: usize,
        end: usize,
    },
    /// The place is inside a comment or the text of a string. Nothing there
    /// is code, so nothing there has a declaration or a reference entry.
    Quiet,
    /// A name or a keyword at these byte offsets: the caller looks it up
    /// as it always has.
    Word { start: usize, end: usize },
    /// White space, or a token that has no card.
    Nothing,
}

/// The file that holds the operator tables.
const OPERATOR_REFERENCE: &str = "OP_REFERENCE.md";

/// The longest description shown on a card. The full row is one click away
/// in the Docs pane; a hover is for the first two sentences.
pub(crate) const DESCRIPTION_CHARS: usize = 480;

/// Splits a Markdown table row into its cells. A `\|` is a literal bar
/// inside a cell, which is how the reference writes `?|` and `||`.
pub(crate) fn table_cells(line: &str) -> Option<Vec<String>> {
    let row = line.trim();
    let inner = row.strip_prefix('|')?;
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if chars.peek() == Some(&'|') => {
                cell.push('|');
                chars.next();
            }
            '|' => cells.push(std::mem::take(&mut cell).trim().to_owned()),
            other => cell.push(other),
        }
    }
    cells.push(cell.trim().to_owned());
    Some(cells)
}

/// The text of every `code span` in a cell, in order.
pub(crate) fn code_spans(cell: &str) -> Vec<&str> {
    cell.split('`')
        .skip(1)
        .step_by(2)
        .map(str::trim)
        .filter(|span| !span.is_empty())
        .collect()
}

/// A cell's text without the emphasis marks around it.
fn plain(cell: &str) -> String {
    cell.replace("**", "").replace("~~", "").trim().to_owned()
}

/// Reads every operator row, and the precedence table, out of the bundled
/// Operator Reference. `sections` yields each section's id, file, title and
/// Markdown.
pub(crate) fn read_operator_cards<'a>(
    sections: impl Iterator<Item = (usize, &'a str, &'a str, &'a str)>,
) -> BTreeMap<String, OperatorCard> {
    let mut cards: BTreeMap<String, OperatorCard> = BTreeMap::new();
    let mut levels: BTreeMap<String, (u8, String)> = BTreeMap::new();
    for (id, rel_path, title, markdown) in sections {
        if !rel_path.ends_with(OPERATOR_REFERENCE) {
            continue;
        }
        let section_title = title.trim().to_owned();
        for cells in markdown.lines().filter_map(table_cells) {
            match cells.as_slice() {
                // | `?!` | Emphatic Unwrap | Unwraps a Result. … | `val = fn() ?! Timeout;` |
                [operator, name, description, example] => {
                    let Some(spelling) = code_spans(operator).first().copied() else {
                        continue;
                    };
                    // Other tables of the file have a row for each of some
                    // types; a word is no operator.
                    if spelling.chars().all(char::is_alphanumeric) {
                        continue;
                    }
                    cards.entry(spelling.to_owned()).or_insert(OperatorCard {
                        spelling: spelling.to_owned(),
                        name: plain(name),
                        description: description.clone(),
                        example: code_spans(example)
                            .first()
                            .copied()
                            .unwrap_or("")
                            .to_owned(),
                        section_title: section_title.clone(),
                        section_id: u32::try_from(id).unwrap_or(u32::MAX),
                        precedence: None,
                    });
                }
                // | 17 | Null Coalescing / Emphatic Unwrap | `??` `??!` `?!` |
                [level, name, operators] => {
                    let Ok(level) = plain(level).parse::<u8>() else {
                        continue;
                    };
                    let name = name.replace('*', "").trim().to_owned();
                    for spelling in code_spans(operators) {
                        levels
                            .entry(spelling.to_owned())
                            .or_insert((level, name.clone()));
                    }
                }
                _ => {}
            }
        }
    }
    for (spelling, card) in &mut cards {
        card.precedence = levels.get(spelling).cloned();
    }
    cards
}

/// The first sentences of a text, up to that many characters.
pub(crate) fn shortened(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let head: String = text.chars().take(limit).collect();
    // Stop after a whole sentence where there is one, and never inside a
    // code span or an emphasis, which would swallow the rest of the card.
    let cut = head
        .rmatch_indices(". ")
        .map(|(at, _)| at + 1)
        .find(|&at| {
            let kept = &head[..at];
            kept.matches('`').count() % 2 == 0 && kept.matches("**").count() % 2 == 0
        })
        .unwrap_or(0);
    if cut == 0 {
        let kept: String = head.chars().filter(|c| *c != '`' && *c != '*').collect();
        format!("{} …", kept.trim_end())
    } else {
        format!("{} …", &head[..cut])
    }
}

impl OperatorCard {
    /// The card as Markdown. `levels` is how many precedence levels the
    /// reference has.
    pub fn markdown(&self, levels: u8) -> String {
        let mut out = format!("**`{}`** — {}", self.spelling, self.name);
        if !self.description.is_empty() {
            out.push_str("\n\n");
            out.push_str(&shortened(&self.description, DESCRIPTION_CHARS));
        }
        if !self.example.is_empty() {
            out.push_str(&format!("\n\nExample: `{}`", self.example));
        }
        if let Some((level, name)) = &self.precedence {
            out.push_str(&format!(
                "\n\nPrecedence: level {level} of {levels}, {name}. Level 1 binds tightest."
            ));
        }
        out.push_str(&format!(
            "\n\n*Operator Reference: {}*",
            self.section_title.trim_start_matches('#').trim()
        ));
        out
    }
}

/// An excerpt of a reference section as Markdown that is safe to show. The
/// excerpt is the start of a section and can stop inside a code block; an
/// open fence would turn the rest of a hover into code, so it is closed.
pub fn closed_fences(excerpt: &str) -> String {
    let mut out = excerpt.trim_end().to_owned();
    let fences = out
        .lines()
        .filter(|line| line.trim_start().starts_with("```"))
        .count();
    if fences % 2 == 1 {
        out.push_str("\n```");
    }
    out
}

/// `magnitude` in a base with the digits `0-9A-F`, most significant first.
fn digits_in(mut magnitude: u64, radix: u64) -> String {
    let mut digits = Vec::new();
    loop {
        let digit = u32::try_from(magnitude % radix).unwrap_or(0);
        digits.push(
            char::from_digit(digit, 16)
                .unwrap_or('0')
                .to_ascii_uppercase(),
        );
        magnitude /= radix;
        if magnitude == 0 {
            break;
        }
    }
    digits.iter().rev().collect()
}

/// `value` in a balanced base (3 or 9), most significant digit first. The
/// digit for minus one is `T` in base 3; base 9 writes minus one to minus
/// four as `A` to `D`.
fn balanced_digits(value: i64, radix: i128) -> String {
    let half = radix / 2;
    let mut rest = i128::from(value);
    let mut digits = Vec::new();
    loop {
        // The remainder that lies in -half..=half.
        let mut digit = rest.rem_euclid(radix);
        if digit > half {
            digit -= radix;
        }
        rest = (rest - digit) / radix;
        digits.push(match digit {
            0..=4 => char::from_digit(u32::try_from(digit).unwrap_or(0), 10).unwrap_or('0'),
            -1 if radix == 3 => 'T',
            -1 => 'A',
            -2 => 'B',
            -3 => 'C',
            _ => 'D',
        });
        if rest == 0 {
            break;
        }
    }
    digits.iter().rev().collect()
}

/// A literal always starts with a decimal digit, so one whose first digit
/// is a letter takes a `0` in front, which changes nothing.
fn as_literal(digits: &str, suffix: &str) -> String {
    let lead = if digits.starts_with(|c: char| c.is_ascii_digit()) {
        ""
    } else {
        "0"
    };
    format!("{lead}{digits}{suffix}")
}

/// `value` written as a literal of `base` that the compiler reads back as
/// `value`, or `None` when that base has no such literal. The bases without
/// negative digits take a minus sign, which is the unary operator and not
/// part of the literal.
///
/// The balanced bases stop four short of the 64-bit ends, so the last few
/// values have no balanced literal; what is written here is read back
/// before it is offered, so a card never shows a literal the compiler
/// would refuse.
pub fn literal_in(value: i64, base: NumBase) -> Option<String> {
    let positional = |radix: u64, suffix: &str| {
        let sign = if value < 0 { "-" } else { "" };
        let digits = digits_in(value.unsigned_abs(), radix);
        format!("{sign}{}", as_literal(&digits, suffix))
    };
    let written = match base {
        NumBase::Decimal => value.to_string(),
        NumBase::Hex => positional(16, "hex"),
        NumBase::Binary => positional(2, "bin"),
        NumBase::Octal => positional(8, "oct"),
        NumBase::Ternary => as_literal(&balanced_digits(value, 3), "t"),
        NumBase::Nonary => as_literal(&balanced_digits(value, 9), "n"),
    };
    let (negated, body) = match written.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, written.as_str()),
    };
    let read = int_literal(body)?;
    let back = if negated {
        read.value.checked_neg()?
    } else {
        read.value
    };
    (back == value && read.base == base).then_some(written)
}

/// What a card or the converter shows where a base has no literal for a value.
pub const NO_LITERAL: &str = "no literal this large";

/// The card for an integer literal, or `None` for text the compiler would
/// not read as one.
pub fn number_card(text: &str) -> Option<String> {
    let literal = int_literal(text)?;
    let value = literal.value;
    let written = match literal.base {
        NumBase::Decimal => "decimal",
        NumBase::Hex => "hexadecimal",
        NumBase::Binary => "binary",
        NumBase::Octal => "octal",
        NumBase::Ternary => "balanced ternary",
        NumBase::Nonary => "balanced nonary",
    };
    let mut out = format!("**`{text}`** — integer literal, {written}");
    if !literal.type_suffix.is_empty() {
        out.push_str(&format!(", type suffix `{}`", literal.type_suffix));
    }
    out.push_str("\n\n| Base | The same value |\n|---|---|\n");
    for (label, base) in [
        ("decimal", NumBase::Decimal),
        ("hexadecimal", NumBase::Hex),
        ("binary", NumBase::Binary),
        ("octal", NumBase::Octal),
        ("balanced ternary", NumBase::Ternary),
        ("balanced nonary", NumBase::Nonary),
    ] {
        match literal_in(value, base) {
            Some(written) => out.push_str(&format!("| {label} | `{written}` |\n")),
            None => out.push_str(&format!("| {label} | {NO_LITERAL} |\n")),
        }
    }
    // The ranges are the tutorial's (12, "The four types and their
    // literals"): a trit is one ternary digit, a nit one nonary digit, and a
    // tryte (ten trits) and a nyte (five nits) both hold ±29524.
    let holders: Vec<&str> = [
        ("`trit`", 1),
        ("`nit`", 4),
        ("`tryte`", 29_524),
        ("`nyte`", 29_524),
    ]
    .iter()
    .filter(|(_, bound)| value.unsigned_abs() <= *bound)
    .map(|(name, _)| *name)
    .collect();
    let trits = balanced_digits(value, 3).len();
    let nits = balanced_digits(value, 9).len();
    let count = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    out.push_str(&format!(
        "\n{} or {}. ",
        count(trits, "trit"),
        count(nits, "nit")
    ));
    if holders.is_empty() {
        out.push_str("Too large for `tryte` and `nyte`, which hold ±29524.");
    } else {
        out.push_str(&format!("Fits {}.", holders.join(", ")));
    }
    Some(out)
}

/// Decides what the token at `offset` of `source` has to show. `operator`
/// answers for an operator's spelling: its card and the section it is from.
///
/// Between two tokens the one that is not white space wins, so the pointer
/// just after a name still means the name. Code inside a template
/// literal's `&{ ... }` is read as code; the template's own words are text.
pub(crate) fn token_card(
    source: &str,
    offset: usize,
    operator: impl Fn(&str) -> Option<(String, u32)>,
) -> TokenCard {
    let Some(token) = token_under_pointer(source, offset) else {
        return TokenCard::Nothing;
    };
    let card = |markdown: String, section_id: Option<u32>| TokenCard::Card {
        markdown,
        section_id,
        start: token.start,
        end: token.end,
    };
    match token.kind {
        SyntaxKind::LineComment | SyntaxKind::BlockComment | SyntaxKind::CharLit => {
            TokenCard::Quiet
        }
        kind if kind.is_string_literal() => TokenCard::Quiet,
        SyntaxKind::Ident | SyntaxKind::Keyword => TokenCard::Word {
            start: token.start,
            end: token.end,
        },
        SyntaxKind::IntLit => {
            number_card(token.text).map_or(TokenCard::Nothing, |markdown| card(markdown, None))
        }
        SyntaxKind::Whitespace | SyntaxKind::FloatLit => TokenCard::Nothing,
        _ => operator(token.text).map_or(TokenCard::Nothing, |(markdown, section)| {
            card(markdown, Some(section))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_rows_split_on_bars_that_are_not_escaped() {
        assert_eq!(
            table_cells(
                "| `?\\|` | Result Fallback | If error, the default. | `v = f() ?\\| 0i32;` |"
            ),
            Some(vec![
                "`?|`".to_owned(),
                "Result Fallback".to_owned(),
                "If error, the default.".to_owned(),
                "`v = f() ?| 0i32;`".to_owned(),
            ])
        );
        assert_eq!(table_cells("not a row"), None);
        assert_eq!(code_spans("`??` `??!` and `?!`"), ["??", "??!", "?!"]);
        assert_eq!(plain("**Result unary**"), "Result unary");
    }

    #[test]
    fn numbers_are_written_as_literals_of_every_base() {
        // Round trip: what is written for a base reads back as the value.
        for value in [
            0,
            1,
            -1,
            4,
            -4,
            5,
            6,
            19,
            -19,
            74,
            -32,
            255,
            -255,
            29_524,
            -29_524,
            1_000_000,
            i64::MAX / 9,
            i64::MIN / 9,
        ] {
            for base in [
                NumBase::Decimal,
                NumBase::Hex,
                NumBase::Binary,
                NumBase::Octal,
                NumBase::Ternary,
                NumBase::Nonary,
            ] {
                let written = literal_in(value, base).unwrap_or_default();
                let (negated, body) = match written.strip_prefix('-') {
                    Some(rest) => (true, rest),
                    None => (false, written.as_str()),
                };
                let read = int_literal(body).map(|l| if negated { -l.value } else { l.value });
                assert_eq!(read, Some(value), "{value} as {written}");
                assert!(body.starts_with(|c: char| c.is_ascii_digit()), "{written}");
            }
        }
        // The tutorial's own examples.
        let lit = |value, base| literal_in(value, base).unwrap_or_default();
        assert_eq!(lit(19, NumBase::Ternary), "1T01t");
        assert_eq!(lit(-6, NumBase::Ternary), "0T10t");
        assert_eq!(lit(74, NumBase::Nonary), "1A2n");
        assert_eq!(lit(-32, NumBase::Nonary), "0D4n");
        assert_eq!(lit(29_524, NumBase::Ternary), "1111111111t");
        assert_eq!(lit(-29_524, NumBase::Ternary), "0TTTTTTTTTTt");
        assert_eq!(lit(255, NumBase::Hex), "0FFhex");
        assert_eq!(lit(-5, NumBase::Binary), "-101bin");
    }

    #[test]
    fn no_literal_is_offered_that_the_compiler_would_not_read_back() {
        // At the ends of the 64-bit range some values have no balanced
        // literal, and the lowest has no literal at all (its magnitude is
        // one past the largest). Whatever is offered reads back exactly.
        let ends = (0..16)
            .flat_map(|n| [i64::MAX - n, i64::MIN + n])
            .collect::<Vec<i64>>();
        let mut none = 0usize;
        for value in ends {
            for base in [
                NumBase::Decimal,
                NumBase::Hex,
                NumBase::Binary,
                NumBase::Octal,
                NumBase::Ternary,
                NumBase::Nonary,
            ] {
                let Some(written) = literal_in(value, base) else {
                    none += 1;
                    continue;
                };
                let (negated, body) = match written.strip_prefix('-') {
                    Some(rest) => (true, rest),
                    None => (false, written.as_str()),
                };
                let read = int_literal(body).map(|l| if negated { -l.value } else { l.value });
                assert_eq!(read, Some(value), "{value} as {written}");
            }
        }
        assert!(none > 0);
        assert_eq!(literal_in(i64::MAX, NumBase::Ternary), None);
        assert_eq!(literal_in(i64::MIN, NumBase::Decimal), None);
        assert!(literal_in(i64::MAX, NumBase::Hex).is_some());
        // The card says so in the row, and still gives the other bases.
        let card = number_card("9223372036854775807").unwrap_or_default();
        assert!(
            card.contains("| balanced ternary | no literal this large |"),
            "{card}"
        );
        assert!(
            card.contains("| hexadecimal | `7FFFFFFFFFFFFFFFhex` |"),
            "{card}"
        );
    }

    #[test]
    fn a_number_card_gives_every_base_and_the_ternary_types_that_fit() {
        let card = number_card("1T01t").unwrap_or_default();
        assert!(
            card.starts_with("**`1T01t`** — integer literal, balanced ternary"),
            "{card}"
        );
        for row in [
            "| decimal | `19` |",
            "| hexadecimal | `13hex` |",
            "| binary | `10011bin` |",
            "| octal | `23oct` |",
            "| balanced ternary | `1T01t` |",
            "| balanced nonary | `21n` |",
        ] {
            assert!(card.contains(row), "{row} missing from\n{card}");
        }
        assert!(
            card.contains("4 trits or 2 nits. Fits `tryte`, `nyte`."),
            "{card}"
        );

        let small = number_card("0Dnon").unwrap_or_default();
        assert!(small.contains("| decimal | `-4` |"), "{small}");
        assert!(
            small.contains("2 trits or 1 nit. Fits `nit`, `tryte`, `nyte`."),
            "{small}"
        );
        let one = number_card("1i32").unwrap_or_default();
        assert!(one.contains("type suffix `i32`"), "{one}");
        assert!(
            one.contains("1 trit or 1 nit. Fits `trit`, `nit`, `tryte`, `nyte`."),
            "{one}"
        );
        let big = number_card("29525").unwrap_or_default();
        assert!(big.contains("Too large for `tryte` and `nyte`"), "{big}");
        // Not a literal the compiler accepts: no card, the diagnostic speaks.
        assert_eq!(number_card("0x1F"), None);
        assert_eq!(number_card("8t"), None);
    }

    #[test]
    fn an_excerpt_never_leaves_a_code_block_open() {
        assert_eq!(
            closed_fences("Text.\n```nitpick\nexit 0i32;"),
            "Text.\n```nitpick\nexit 0i32;\n```"
        );
        assert_eq!(
            closed_fences("Text.\n```\ncode\n```\n"),
            "Text.\n```\ncode\n```"
        );
        assert_eq!(closed_fences("Plain."), "Plain.");
    }

    #[test]
    fn long_descriptions_stop_at_a_sentence_and_close_their_marks() {
        let long = format!(
            "First sentence with `code`. {}",
            "More words here. ".repeat(60)
        );
        let short = shortened(&long, DESCRIPTION_CHARS);
        assert!(
            short.chars().count() <= DESCRIPTION_CHARS + 2,
            "{}",
            short.len()
        );
        assert!(short.ends_with(". …"), "{short}");
        assert_eq!(short.matches('`').count() % 2, 0);
        assert_eq!(shortened("Short.", DESCRIPTION_CHARS), "Short.");
    }

    #[test]
    fn the_token_under_the_pointer_decides_what_is_shown() {
        let src = "int32:x = f() ?! E9; // a ?! in a comment\nstring:s = \"a ?! b\";\nint64:n = 0FFhex + `t ?! &{x}`;\n";
        let operator = |spelling: &str| (spelling == "?!").then(|| ("the card".to_owned(), 7));
        let at = |needle: &str, nth: usize| {
            let offset = src.match_indices(needle).nth(nth).map_or(0, |(i, _)| i);
            token_card(src, offset, operator)
        };
        // The operator itself, from either of its two characters.
        let first = src.find("?!").unwrap_or(0);
        for offset in [first, first + 1] {
            assert_eq!(
                token_card(src, offset, operator),
                TokenCard::Card {
                    markdown: "the card".to_owned(),
                    section_id: Some(7),
                    start: first,
                    end: first + 2
                }
            );
        }
        // The same characters in a comment, a string and a template are text.
        assert_eq!(at("?!", 1), TokenCard::Quiet);
        assert_eq!(at("?!", 2), TokenCard::Quiet);
        assert_eq!(at("?!", 3), TokenCard::Quiet);
        // Code between `&{` and `}` of a template is code again.
        let inside = src.rfind("&{x}").map_or(0, |i| i + 2);
        assert_eq!(
            token_card(src, inside, operator),
            TokenCard::Word {
                start: inside,
                end: inside + 1
            }
        );
        let spliced = "s = `a &{b ?! c} d`;";
        let in_code = spliced.find("?!").unwrap_or(0);
        assert_eq!(
            token_card(spliced, in_code, operator),
            TokenCard::Card {
                markdown: "the card".to_owned(),
                section_id: Some(7),
                start: in_code,
                end: in_code + 2
            }
        );
        assert_eq!(
            token_card(spliced, spliced.find(" d`").unwrap_or(0) + 1, operator),
            TokenCard::Quiet
        );
        // Names and keywords go to the caller; a number gets its card.
        assert_eq!(at("int32", 0), TokenCard::Word { start: 0, end: 5 });
        assert!(matches!(at("E9", 0), TokenCard::Word { .. }));
        assert!(matches!(at("0FFhex", 0), TokenCard::Card { .. }));
        // Just after a name still means the name; white space means nothing.
        assert_eq!(
            token_card(src, src.find(" = f").unwrap_or(0), operator),
            TokenCard::Word { start: 6, end: 7 }
        );
        assert_eq!(
            token_card(src, src.find("f() ").unwrap_or(0) + 4, operator),
            TokenCard::Card {
                markdown: "the card".to_owned(),
                section_id: Some(7),
                start: first,
                end: first + 2
            }
        );
        assert_eq!(token_card("a  b", 2, operator), TokenCard::Nothing);
        // An operator without a row, and a place past the end, show nothing.
        assert_eq!(at(";", 0), TokenCard::Nothing);
        assert_eq!(
            token_card(src, src.len() + 10, operator),
            TokenCard::Nothing
        );
        assert_eq!(token_card("", 0, operator), TokenCard::Nothing);
    }
}
