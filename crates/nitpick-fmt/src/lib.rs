#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use nitpick_proto::domain::{
    FormatConfig, FormattedOutput, LineColRange, LosslessCstHandle, TextEditHunk,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::FormatterPort;
use nitpick_syntax::{lex, LexToken, LineIndex, SyntaxKind};
use std::ops::{Range, RangeInclusive};

/// Wadler-Lindig document IR primitives (`O(n)` strictly-pretty layout).
#[derive(Debug, Clone)]
pub enum Doc {
    Text(String),
    HardLine,
    SoftLineOrSpace,
    Indent(usize, Vec<Doc>),
    Group(Vec<Doc>),
    Verbatim(String),
}

/// The tokens and comments of `source`: all but the space between them. The
/// blanks a comment ends in count as space.
fn solid_tokens(source: &str) -> Vec<LexToken<'_>> {
    let (mut tokens, _) = lex(source);
    tokens.retain(|t| t.kind != SyntaxKind::Whitespace);
    for t in tokens.iter_mut().filter(|t| t.kind.is_trivia()) {
        t.text = t.text.trim_end();
    }
    tokens
}

/// Checks that `output` holds the tokens and the comments of `input`, each as
/// it was and in the same order, and returns the number of tokens.
pub fn verify_token_stream_equivalence(input: &str, output: &str) -> ProtoResult<usize> {
    let before = solid_tokens(input);
    let after = solid_tokens(output);
    for (token_index, (a, b)) in before.iter().zip(&after).enumerate() {
        if (a.kind, a.text) != (b.kind, b.text) {
            return Err(NitpickProtoError::FormatTokenDrift {
                token_index,
                detail: format!(
                    "expected {:?} {:?}, found {:?} {:?}",
                    a.kind, a.text, b.kind, b.text
                ),
            });
        }
    }
    if before.len() != after.len() {
        return Err(NitpickProtoError::FormatTokenDrift {
            token_index: before.len().min(after.len()),
            detail: format!(
                "token count changed from {} to {}",
                before.len(),
                after.len()
            ),
        });
    }
    Ok(before.iter().filter(|t| !t.kind.is_trivia()).count())
}

/// The line end of a file: that of its first line.
fn line_end(source: &str) -> &'static str {
    match source.find('\n') {
        Some(at) if source[..at].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

fn count_newlines(text: &str) -> usize {
    text.bytes().filter(|&b| b == b'\n').count()
}

fn is_binary_op_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Eq
            | SyntaxKind::EqEq
            | SyntaxKind::BangEq
            | SyntaxKind::LtEq
            | SyntaxKind::GtEq
            | SyntaxKind::AmpAmp
            | SyntaxKind::PipePipe
            | SyntaxKind::Shl
            | SyntaxKind::Shr
            | SyntaxKind::ShlEq
            | SyntaxKind::ShrEq
            | SyntaxKind::PlusEq
            | SyntaxKind::MinusEq
            | SyntaxKind::StarEq
            | SyntaxKind::SlashEq
            | SyntaxKind::PercentEq
            | SyntaxKind::AmpEq
            | SyntaxKind::PipeEq
            | SyntaxKind::CaretEq
            | SyntaxKind::TrapUnwrap
            | SyntaxKind::DefaultUnwrap
            | SyntaxKind::CastWide
            | SyntaxKind::CastUnchecked
            | SyntaxKind::Plus
            | SyntaxKind::Star
            | SyntaxKind::Slash
            | SyntaxKind::Percent
            | SyntaxKind::Pipe
            | SyntaxKind::Caret
            | SyntaxKind::PlusWrap
            | SyntaxKind::MinusWrap
            | SyntaxKind::StarWrap
            | SyntaxKind::PlusWrapEq
            | SyntaxKind::MinusWrapEq
            | SyntaxKind::StarWrapEq
            | SyntaxKind::Spaceship
            | SyntaxKind::QuestionQuestion
            | SyntaxKind::QuestionQuestionBang
            | SyntaxKind::PipeFwd
            | SyntaxKind::PipeBack
    )
}

fn is_contract_kw(tok: &LexToken<'_>) -> bool {
    tok.kind == SyntaxKind::Keyword
        && matches!(
            tok.text,
            "requires" | "ensures" | "invariant" | "decreases" | "acquires"
        )
}

/// Keywords that always take a space before whatever follows, `(` included.
fn is_space_after_kw(text: &str) -> bool {
    matches!(
        text,
        "if" | "else"
            | "while"
            | "when"
            | "for"
            | "pick"
            | "defer"
            | "pub"
            | "hidden"
            | "async"
            | "fixed"
            | "wild"
            | "wildx"
            | "stack"
            | "arena"
            | "shared_arena"
            | "sealed"
            | "opaque"
            | "nodrop"
            | "pure"
            | "never"
            | "inline"
            | "noinline"
            | "use"
            | "requires"
            | "ensures"
            | "invariant"
            | "decreases"
            | "acquires"
            | "unbounded"
            | "where"
            | "with"
            | "as"
            | "in"
            | "is"
            | "on"
            | "assoc"
            | "macro"
            | "const"
            | "gives"
            | "then"
            | "fall"
            | "atomic"
            | "joins"
    )
}

/// Keywords written both as `exit 0i32;` and as `exit(65i32);`. Before `(` the
/// author's choice stands; before anything else they take a space.
fn is_value_kw(text: &str) -> bool {
    matches!(
        text,
        "pass"
            | "fail"
            | "relay"
            | "return"
            | "exit"
            | "drop"
            | "raw"
            | "give"
            | "comptime"
            | "loop"
            | "derive"
            | "till"
    )
}

/// Names that take type arguments even when the author left a space before `<`.
fn is_generic_head(text: &str) -> bool {
    matches!(
        text,
        "Rules"
            | "Result"
            | "Optional"
            | "Handle"
            | "Mutex"
            | "RwLock"
            | "Guard"
            | "RGuard"
            | "Channel"
            | "Future"
            | "limit"
            | "arena"
            | "shared_arena"
            | "array"
            | "simd"
            | "atomic"
    )
}

fn is_unary_context(prev: Option<&LexToken<'_>>) -> bool {
    match prev {
        None => true,
        Some(p) => {
            matches!(
                p.kind,
                SyntaxKind::LParen
                    | SyntaxKind::LBracket
                    | SyntaxKind::LBrace
                    | SyntaxKind::Comma
                    | SyntaxKind::Semi
                    | SyntaxKind::Colon
                    | SyntaxKind::Eq
                    | SyntaxKind::EqEq
                    | SyntaxKind::BangEq
                    | SyntaxKind::LAngle
                    | SyntaxKind::RAngle
                    | SyntaxKind::LtEq
                    | SyntaxKind::GtEq
                    | SyntaxKind::AmpAmp
                    | SyntaxKind::PipePipe
                    | SyntaxKind::Plus
                    | SyntaxKind::Minus
                    | SyntaxKind::Star
                    | SyntaxKind::Slash
                    | SyntaxKind::Percent
                    | SyntaxKind::PlusEq
                    | SyntaxKind::MinusEq
                    | SyntaxKind::StarEq
                    | SyntaxKind::SlashEq
                    | SyntaxKind::PercentEq
                    | SyntaxKind::Shl
                    | SyntaxKind::Shr
                    | SyntaxKind::Pipe
                    | SyntaxKind::Caret
                    | SyntaxKind::Amp
                    | SyntaxKind::TrapUnwrap
                    | SyntaxKind::DefaultUnwrap
                    | SyntaxKind::CastWide
                    | SyntaxKind::CastUnchecked
                    | SyntaxKind::Question
                    | SyntaxKind::DotDot
                    | SyntaxKind::DotDotDot
                    | SyntaxKind::DotDotStar
                    | SyntaxKind::DotDotCaret
                    | SyntaxKind::PlusWrap
                    | SyntaxKind::MinusWrap
                    | SyntaxKind::StarWrap
                    | SyntaxKind::PlusWrapEq
                    | SyntaxKind::MinusWrapEq
                    | SyntaxKind::StarWrapEq
                    | SyntaxKind::ShlEq
                    | SyntaxKind::ShrEq
                    | SyntaxKind::AmpEq
                    | SyntaxKind::PipeEq
                    | SyntaxKind::CaretEq
                    | SyntaxKind::Spaceship
                    | SyntaxKind::QuestionQuestion
                    | SyntaxKind::QuestionQuestionBang
                    | SyntaxKind::PipeFwd
                    | SyntaxKind::PipeBack
            ) || (p.kind == SyntaxKind::Keyword
                && (is_space_after_kw(p.text) || is_value_kw(p.text)))
        }
    }
}

/// Keywords that stand for a value, so a `-` after them subtracts.
fn is_value_like_kw(text: &str) -> bool {
    matches!(
        text,
        "true" | "false" | "NIL" | "NULL" | "ERR" | "Self" | "result" | "old"
    )
}

/// What a token means once its neighbours are known.
#[derive(Debug, Clone, Copy, Default)]
struct Role {
    /// `<`, `>` or `>>` that brackets type arguments, not a comparison or shift.
    generic: bool,
    /// `{` or `}` whose partner sits on the same source line.
    inline_brace: bool,
    /// `-` with no left operand.
    unary_minus: bool,
    /// An operator sign with no left operand (`*p`, `&x`); the author's
    /// spacing after it stands.
    no_left_operand: bool,
    /// `{` or `}` of a one-line literal written flush, as in `Point{x: 1}`.
    tight_brace: bool,
    /// `{` of an `else` that holds nothing but another `if`, written flat. The
    /// language has no `else if`, so a chain of them would go ever further in.
    chain: bool,
    /// `{` of a multi-line literal with its first field on the same line, as in
    /// `Config{ name: "a",`. Its other lines are laid out like those of a call.
    hanging_open: bool,
    /// `}` that ends a multi-line literal on its last line, as in `ok: true };`,
    /// or a block that has text beside both of its braces. It stays where the
    /// author put it.
    hanging_close: bool,
    /// An opening bracket that shares both its opening line and its closing
    /// line with the bracket around it, as in `impl:X = { func:f = NIL() {` ...
    /// `}; };`. The pair of them indents its contents once.
    fused: bool,
    /// The closing bracket of a pair that has a fused bracket inside it.
    fused_close: bool,
}

/// Decides which angle brackets enclose type arguments. A `<` opens them when it
/// follows a name directly (or a known generic name) and a matching `>` is
/// reached through nothing but type-like tokens.
fn mark_generic_angles(tokens: &[LexToken<'_>], code: &[usize], roles: &mut [Role]) {
    for (pos, &i) in code.iter().enumerate() {
        if tokens[i].kind != SyntaxKind::LAngle || roles[i].generic {
            continue;
        }
        let Some(prev) = pos
            .checked_sub(1)
            .and_then(|q| code.get(q))
            .map(|&p| &tokens[p])
        else {
            continue;
        };
        // `12.5dim256<Knots>` carries its unit on the literal's suffix.
        let literal_suffix = matches!(prev.kind, SyntaxKind::IntLit | SyntaxKind::FloatLit)
            && prev.end == tokens[i].start;
        let named = matches!(prev.kind, SyntaxKind::Ident | SyntaxKind::Keyword)
            && (prev.end == tokens[i].start || is_generic_head(prev.text));
        // `list_init::<int64>(4i64)` names its type arguments after `::`.
        // and `impl:<T: Printable>:T:Loggable` binds them after `impl:`.
        let after_colon = prev.kind == SyntaxKind::Colon && prev.end == tokens[i].start;
        if !literal_suffix && !named && !after_colon {
            continue;
        }
        let mut depth: usize = 1;
        let mut parens: usize = 0;
        let mut members = vec![i];
        for &j in code.iter().skip(pos + 1).take(512) {
            match tokens[j].kind {
                SyntaxKind::LParen => parens += 1,
                SyntaxKind::RParen if parens > 0 => parens -= 1,
                // A parenthesised value argument holds any expression:
                // `Channel<int32, (0i32 - 1i32), 2i64>`.
                SyntaxKind::LBrace | SyntaxKind::RBrace | SyntaxKind::Semi => break,
                _ if parens > 0 => {}
                SyntaxKind::LAngle => {
                    depth += 1;
                    members.push(j);
                }
                SyntaxKind::RAngle => {
                    depth -= 1;
                    members.push(j);
                }
                SyntaxKind::Shr if depth >= 2 => {
                    depth -= 2;
                    members.push(j);
                }
                SyntaxKind::Ident
                | SyntaxKind::Keyword
                | SyntaxKind::IntLit
                | SyntaxKind::Comma
                | SyntaxKind::FatPtr
                | SyntaxKind::LBracket
                | SyntaxKind::RBracket
                | SyntaxKind::Question
                | SyntaxKind::Dot
                | SyntaxKind::Colon
                | SyntaxKind::Amp
                | SyntaxKind::Hash
                | SyntaxKind::Plus => {}
                _ => break,
            }
            if depth == 0 {
                for m in members {
                    roles[m].generic = true;
                }
                break;
            }
        }
    }
}

/// Marks `{ ... }` pairs written on one line, so they stay on one line.
fn mark_inline_braces(tokens: &[LexToken<'_>], roles: &mut [Role]) {
    // (index of `{`, spans more than one line, holds a statement)
    let mut open: Vec<(usize, bool, bool)> = Vec::new();
    let breaks_line = |t: &LexToken<'_>| {
        t.kind == SyntaxKind::LineComment
            || (t.kind == SyntaxKind::Whitespace && t.text.contains('\n'))
    };
    for (i, tok) in tokens.iter().enumerate() {
        match tok.kind {
            SyntaxKind::LBrace => open.push((i, false, false)),
            SyntaxKind::RBrace => match open.pop() {
                Some((start, false, has_statement)) => {
                    roles[start].inline_brace = true;
                    roles[i].inline_brace = true;
                    let flush = tokens[start + 1].kind != SyntaxKind::Whitespace
                        && tokens[i - 1].kind != SyntaxKind::Whitespace;
                    if flush && !has_statement {
                        roles[start].tight_brace = true;
                        roles[i].tight_brace = true;
                    }
                }
                Some((start, true, has_statement)) => {
                    // Text follows the `{` on its line and precedes the `}` on its line.
                    let opens_hanging = tokens[start + 1..]
                        .iter()
                        .find(|t| t.kind != SyntaxKind::Whitespace || t.text.contains('\n'))
                        .is_some_and(|t| !breaks_line(t));
                    let closes_hanging = tokens[..i]
                        .iter()
                        .rev()
                        .find(|t| t.kind != SyntaxKind::Whitespace || t.text.contains('\n'))
                        .is_some_and(|t| !breaks_line(t));
                    roles[start].hanging_open = opens_hanging && !has_statement;
                    roles[i].hanging_close = closes_hanging && (opens_hanging || !has_statement);
                }
                None => {}
            },
            SyntaxKind::Semi => open.iter_mut().for_each(|o| o.2 = true),
            SyntaxKind::LineComment => open.iter_mut().for_each(|o| o.1 = true),
            _ if tok.text.contains('\n') => open.iter_mut().for_each(|o| o.1 = true),
            _ => {}
        }
    }
}

/// Finds each `else {` that holds nothing but an `if`, where the author did not
/// indent that `if`: it is on the same line, or no deeper than that line.
fn mark_else_chains(tokens: &[LexToken<'_>], code: &[usize], roles: &mut [Role]) {
    // For each opening bracket, by position in `code`, the one that closes it.
    let mut closed_by: Vec<Option<usize>> = vec![None; code.len()];
    let mut open: Vec<usize> = Vec::new();
    for (pos, &i) in code.iter().enumerate() {
        if is_opener(tokens[i].kind) {
            open.push(pos);
        } else if is_closer(tokens[i].kind) {
            if let Some(start) = open.pop() {
                closed_by[start] = Some(pos);
            }
        }
    }
    let word = |pos: usize, text: &str| {
        code.get(pos)
            .is_some_and(|&i| tokens[i].kind == SyntaxKind::Keyword && tokens[i].text == text)
    };
    // The position after the block or the parentheses that open at `pos`.
    let past = |pos: usize, kind: SyntaxKind| {
        let opens = code.get(pos).is_some_and(|&i| tokens[i].kind == kind);
        closed_by.get(pos).copied().flatten().filter(|_| opens)
    };
    let mut line_indent = 0;
    let mut line = 0;
    for (pos, &i) in code.iter().enumerate() {
        if tokens[i].line != line {
            (line, line_indent) = (tokens[i].line, tokens[i].col);
        }
        if !word(pos, "else") || !word(pos + 2, "if") {
            continue;
        }
        let Some(end) = past(pos + 1, SyntaxKind::LBrace) else {
            continue;
        };
        let mut next = past(pos + 3, SyntaxKind::LParen)
            .and_then(|p| past(p + 1, SyntaxKind::LBrace))
            .map(|p| p + 1);
        if next.is_some_and(|p| word(p, "else")) {
            next = next
                .and_then(|p| past(p + 1, SyntaxKind::LBrace))
                .map(|p| p + 1);
        }
        let inner = &tokens[code[pos + 2]];
        if next == Some(end) && (inner.line == line || inner.col <= line_indent) {
            roles[code[pos + 1]].chain = true;
            roles[code[end]].hanging_close = true;
        }
    }
}

/// Finds brackets that open on one line and close on one line together.
fn mark_fused_brackets(tokens: &[LexToken<'_>], roles: &mut [Role]) {
    // (index of the opener, its source line, same-line openers directly inside it)
    let mut open: Vec<(usize, usize, Vec<usize>)> = Vec::new();
    let mut close_line: Vec<usize> = vec![0; tokens.len()];
    let mut line = 0usize;
    for (i, tok) in tokens.iter().enumerate() {
        if is_opener(tok.kind) {
            if let Some(parent) = open.last_mut().filter(|p| p.1 == line) {
                parent.2.push(i);
            }
            open.push((i, line, Vec::new()));
        } else if is_closer(tok.kind) {
            if let Some((start, _, children)) = open.pop() {
                close_line[start] = line;
                for child in children {
                    if close_line[child] == line {
                        roles[child].fused = true;
                        roles[i].fused_close = true;
                    }
                }
            }
        }
        line += count_newlines(tok.text);
    }
}

fn token_roles(tokens: &[LexToken<'_>]) -> Vec<Role> {
    let mut roles = vec![Role::default(); tokens.len()];
    let code: Vec<usize> = (0..tokens.len())
        .filter(|&i| !tokens[i].kind.is_trivia())
        .collect();
    mark_generic_angles(tokens, &code, &mut roles);
    mark_inline_braces(tokens, &mut roles);
    mark_else_chains(tokens, &code, &mut roles);
    mark_fused_brackets(tokens, &mut roles);
    for (pos, &i) in code.iter().enumerate() {
        if matches!(
            tokens[i].kind,
            SyntaxKind::Star
                | SyntaxKind::Plus
                | SyntaxKind::Amp
                | SyntaxKind::Pipe
                | SyntaxKind::Caret
                | SyntaxKind::Percent
                | SyntaxKind::Slash
        ) {
            let prev = pos.checked_sub(1).map(|q| code[q]);
            roles[i].no_left_operand = match prev {
                Some(p) if tokens[p].kind == SyntaxKind::RAngle && roles[p].generic => false,
                Some(p) => is_unary_context(Some(&tokens[p])),
                None => true,
            };
        }
        if tokens[i].kind == SyntaxKind::Minus {
            let prev = pos.checked_sub(1).map(|q| code[q]);
            roles[i].unary_minus = match prev {
                // A closing `>` of type arguments ends an operand; a comparison does not.
                Some(p) if tokens[p].kind == SyntaxKind::RAngle && roles[p].generic => false,
                // After any other keyword (`await -x`, `int32 - 1i32`) the
                // author's spacing tells a sign from a subtraction.
                Some(p)
                    if tokens[p].kind == SyntaxKind::Keyword
                        && !is_unary_context(Some(&tokens[p]))
                        && !is_value_like_kw(tokens[p].text) =>
                {
                    let space_before = i > 0 && tokens[i - 1].kind == SyntaxKind::Whitespace;
                    let space_after = tokens
                        .get(i + 1)
                        .is_some_and(|t| t.kind == SyntaxKind::Whitespace);
                    space_before && !space_after
                }
                Some(p) => is_unary_context(Some(&tokens[p])),
                None => true,
            };
        }
    }
    roles
}

fn is_binary(tok: &LexToken<'_>, role: Role) -> bool {
    match tok.kind {
        SyntaxKind::Minus => !role.unary_minus,
        SyntaxKind::LAngle | SyntaxKind::RAngle | SyntaxKind::Shr => !role.generic,
        kind => is_binary_op_kind(kind),
    }
}

/// Whether one space separates two tokens on the same line. Rules that are
/// certain come first; where the grammar is ambiguous without a full parse (a
/// declaration `Type:name` against a field `name: value`, say) the author's own
/// spacing is kept.
fn needs_space_between(
    prev: &LexToken<'_>,
    prev_role: Role,
    curr: &LexToken<'_>,
    curr_role: Role,
    had_space: bool,
) -> bool {
    use SyntaxKind as K;
    // `_?call()` and `_~ value` are both in use.
    if matches!(prev.kind, K::DropOp | K::RawOp | K::DiscardOp | K::RelayOp) {
        return had_space;
    }
    if matches!(prev.kind, K::BorrowMut | K::BorrowImm) {
        return true;
    }
    if matches!(curr.kind, K::RParen | K::RBracket | K::Comma | K::Semi) {
        return false;
    }
    if matches!(prev.kind, K::LParen | K::LBracket) {
        return false;
    }
    if matches!(prev.kind, K::Comma | K::Semi) {
        return true;
    }
    // Member access is flush, optional chaining (`p?.field`) included. A
    // range, a variadic parameter or a spread (`0i64...n`, `..*int32[]:xs`,
    // `..^rest`) keeps the author's spacing.
    if matches!(prev.kind, K::Dot | K::QuestionDot) {
        return false;
    }
    if curr.kind == K::QuestionDot {
        return false;
    }
    if curr.kind == K::Dot {
        let after_operand = matches!(
            prev.kind,
            K::Ident | K::Keyword | K::IntLit | K::FloatLit | K::CharLit | K::RBrace | K::Question
        ) || prev.kind.is_string_literal()
            || (prev.kind == K::RAngle && prev_role.generic);
        return !after_operand && had_space;
    }
    let range_like = |kind| {
        matches!(
            kind,
            K::DotDot | K::DotDotDot | K::DotDotStar | K::DotDotCaret
        )
    };
    if range_like(prev.kind) || range_like(curr.kind) {
        return had_space;
    }
    // `a++` and `a--` no longer parse, but they are still one token each and
    // the author's spacing around them is left alone.
    if matches!(prev.kind, K::PlusPlus | K::MinusMinus)
        || matches!(curr.kind, K::PlusPlus | K::MinusMinus)
    {
        return had_space;
    }
    // Prefix operators bind to what follows: `!x`, `~x`, `@x`, `<-p`, `#size_of`, `-x`.
    if matches!(prev.kind, K::Bang | K::Tilde | K::At | K::DerefOp | K::Hash)
        || (prev.kind == K::Minus && prev_role.unary_minus)
    {
        return false;
    }
    if prev.kind == K::Colon || curr.kind == K::Colon {
        return had_space;
    }
    if prev_role.no_left_operand {
        return had_space;
    }
    // Two signs the author wrote flush stay flush (`<>` of an empty argument
    // list, say), unless the second is a prefix on the next operand.
    if !had_space && is_operator_sign(prev.kind) && is_operator_sign(curr.kind) {
        let prefix = matches!(
            curr.kind,
            K::Bang | K::Tilde | K::At | K::DerefOp | K::Hash | K::Dollar
        ) || (curr.kind == K::Minus && curr_role.unary_minus)
            || (matches!(curr.kind, K::Star | K::Amp) && curr_role.no_left_operand);
        let doubled = prev.kind == curr.kind;
        if !(prefix && !doubled && is_binary(prev, prev_role)) {
            return false;
        }
    }
    if curr.kind == K::LBrace {
        // `Point{ x: 1 }` and `Point { x: 1 }` are both in use for literals.
        return match prev.kind {
            K::Ident => had_space,
            K::Keyword => had_space || is_space_after_kw(prev.text),
            _ => true,
        };
    }
    if prev.kind == K::LBrace {
        if prev_role.tight_brace {
            return false;
        }
        return curr.kind != K::RBrace || had_space;
    }
    if curr.kind == K::RBrace {
        if curr_role.hanging_close {
            return had_space;
        }
        return !curr_role.tight_brace;
    }
    if prev.kind == K::RBrace {
        return true;
    }
    if curr.kind == K::FatPtr {
        return had_space;
    }
    if prev.kind == K::FatPtr {
        return had_space && !(curr_role.generic && curr.kind != K::LAngle);
    }
    if curr_role.generic {
        return false;
    }
    if prev_role.generic {
        if prev.kind == K::LAngle || matches!(curr.kind, K::LParen | K::LBracket) {
            return false;
        }
        if matches!(
            curr.kind,
            K::Ident | K::Keyword | K::IntLit | K::FloatLit | K::CharLit
        ) || curr.kind.is_string_literal()
        {
            return true;
        }
        return is_binary(curr, curr_role) || had_space;
    }
    if matches!(prev.kind, K::Comma | K::Semi) {
        return true;
    }
    if curr.kind == K::TrapPanic || prev.kind == K::TrapPanic {
        return true;
    }
    if is_binary(prev, prev_role) {
        return true;
    }
    if curr.kind == K::LParen {
        return match prev.kind {
            K::Keyword if is_space_after_kw(prev.text) => true,
            K::Keyword => had_space,
            K::Ident => false,
            _ => had_space,
        };
    }
    if curr.kind == K::LBracket {
        return match prev.kind {
            K::Keyword if is_space_after_kw(prev.text) || is_value_kw(prev.text) => true,
            K::Ident | K::Keyword | K::RBracket | K::RParen => false,
            _ => had_space,
        };
    }
    if curr.kind == K::Minus && curr_role.unary_minus {
        return prev.kind == K::Keyword || had_space;
    }
    if is_binary(curr, curr_role) {
        return true;
    }
    if prev.kind == K::Keyword && (is_space_after_kw(prev.text) || is_value_kw(prev.text)) {
        return true;
    }
    let word = |kind: K| {
        matches!(
            kind,
            K::Ident | K::Keyword | K::IntLit | K::FloatLit | K::CharLit
        ) || kind.is_string_literal()
    };
    if word(curr.kind) && matches!(prev.kind, K::RBracket | K::RParen) {
        return true;
    }
    if word(curr.kind) && word(prev.kind) {
        // A name written flush against a literal stays flush. (`r"raw text"`
        // is one token and never reaches here.)
        let prefixed_literal =
            prev.kind == K::Ident && (curr.kind.is_string_literal() || curr.kind == K::CharLit);
        return !prefixed_literal || had_space;
    }
    had_space
}

/// Punctuation that can be part of an operator spelling.
fn is_operator_sign(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    is_binary_op_kind(kind)
        || matches!(
            kind,
            K::Minus
                | K::LAngle
                | K::RAngle
                | K::Amp
                | K::Bang
                | K::Question
                | K::Tilde
                | K::At
                | K::Hash
                | K::Dollar
                | K::FatPtr
                | K::DerefOp
                | K::PlusPlus
                | K::MinusMinus
                | K::QuestionDot
                | K::DotDotStar
                | K::DotDotCaret
        )
}

/// Two tokens may sit flush only if the lexer still reads them as the same two
/// tokens. `> >` must not become `>>`, nor `< -` become `<-`, nor `/ *` open a
/// comment. The spacing rules above know nothing about the neighbours' text.
fn stay_distinct_when_joined(prev: &LexToken<'_>, curr: &LexToken<'_>) -> bool {
    let (Some(&last), Some(&first)) = (prev.text.as_bytes().last(), curr.text.as_bytes().first())
    else {
        return true;
    };
    // Brackets and separators never start or extend another token.
    let inert = |b: u8| matches!(b, b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b';');
    if inert(last) || inert(first) {
        return true;
    }
    let joined = format!("{}{}", prev.text, curr.text);
    let (tokens, _) = lex(&joined);
    let mut parts = tokens.iter().filter(|t| !t.kind.is_trivia());
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(a), Some(b), None)
            if a.kind == prev.kind && a.text == prev.text && b.kind == curr.kind && b.text == curr.text
    )
}

/// An open bracket and where the lines in it go when nothing else places them.
#[derive(Debug, Clone, Copy)]
struct OpenBracket {
    /// Holds statements, arms or fields that each start a line at `inner`. In
    /// any other bracket, the author's own indentation stands.
    block: bool,
    /// Output column of a line that starts with the closing bracket.
    outer: usize,
    /// Output column of the lines inside: one step further in. Brackets that
    /// open on one line take that step together, so `call(arg, {` indents what
    /// follows once.
    inner: usize,
    /// A `{` whose `}` is on the same source line.
    inline: bool,
    /// Source and output indentation of the line the bracket opens on.
    line_indent: Option<(usize, usize)>,
    /// That line hangs from a bracket itself.
    line_hangs: bool,
    /// Source and output column of the first token after the bracket, when it
    /// shares the bracket's line. Lines the author aligned under it stay aligned.
    anchor: Option<(usize, usize)>,
    awaiting_anchor: bool,
}

fn is_opener(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::LBrace | SyntaxKind::LParen | SyntaxKind::LBracket
    )
}

fn is_closer(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::RBrace | SyntaxKind::RParen | SyntaxKind::RBracket
    )
}

/// The formatter keeps the author's line breaks and normalises everything
/// else: indentation follows bracket depth, a statement continued on the next
/// line is indented one step, and spacing inside a line follows
/// `needs_space_between`.
fn format_internal(source: &str, cfg: &FormatConfig) -> String {
    if source.is_empty() {
        return String::new();
    }
    let indent = cfg.indent_spaces as usize;
    let line_end = line_end(source);
    let max_width = cfg.max_width as usize;
    let (tokens, _) = lex(source);
    let roles = token_roles(&tokens);
    // Column at which each token starts in the source.
    let src_col: Vec<usize> = {
        let mut col = 0usize;
        tokens
            .iter()
            .map(|t| {
                let start = col;
                col = match t.text.rfind('\n') {
                    Some(nl) => t.text.len() - nl - 1,
                    None => col + t.text.len(),
                };
                start
            })
            .collect()
    };

    let mut out = String::with_capacity(source.len() + 64);
    let mut open: Vec<OpenBracket> = Vec::new();
    let mut line_start = true;
    let mut pending_newlines: usize = 0;
    let mut current_col: usize = 0;
    let mut verbatim_off = false;

    // The previous code token, its index, and whether trivia separated it from now.
    let mut prev: Option<usize> = None;
    let mut gap = false;
    let mut gap_text = "";
    let mut after_line_comment = false;
    let mut after_block_comment = false;
    // A signature runs from `func` to its body or `;`. An attribute line is `#[...]`.
    let mut in_fn_sig = false;
    let mut attribute_line = false;
    // The first contract clause of the signature; later ones may sit under it.
    let mut contract_anchor: Option<(usize, usize)> = None;
    // Source and output indentation of the current line, and of the line the
    // current statement starts on. `None` when the formatter made the break.
    let mut line_indent: Option<(usize, usize)> = None;
    let mut statement_indent: Option<(usize, usize)> = None;
    // Its output indentation again, when that and not the depth places what the
    // line opens. It holds until the line closes a bracket it started in.
    let mut line_places: Option<usize> = None;
    let mut line_hangs = false;
    // How many of the open brackets are not from the current line.
    let mut line_floor = 0usize;
    // Source and output column of the comment above that is beside code, or
    // goes on under one that is.
    let mut comment_col: Option<(usize, usize)> = None;

    for (i, tok) in tokens.iter().enumerate() {
        // Respect `// npkfmt: off` .. `// npkfmt: on` verbatim regions. A
        // directive that changes nothing, such as `on` with no region open, is
        // an ordinary comment.
        let directive = match tok.kind {
            SyntaxKind::LineComment => tok.text.trim(),
            _ => "",
        };
        if verbatim_off && directive == "// npkfmt: on" {
            verbatim_off = false;
            let text = tok.text.trim_end();
            out.push_str(text);
            current_col += text.len();
            line_start = false;
            pending_newlines = 0;
            after_line_comment = true;
            after_block_comment = false;
            comment_col = None;
            continue;
        }
        if verbatim_off {
            out.push_str(tok.text);
            if let Some(last_nl) = tok.text.rfind('\n') {
                current_col = tok.text.len() - last_nl - 1;
                line_start = current_col == 0;
            } else {
                current_col += tok.text.len();
                line_start = false;
            }
            if is_opener(tok.kind) {
                let outer = open.last().map_or(0, |o| o.inner);
                open.push(OpenBracket {
                    block: tok.kind == SyntaxKind::LBrace,
                    outer,
                    inner: outer + indent,
                    inline: false,
                    line_indent: None,
                    line_hangs: false,
                    anchor: None,
                    awaiting_anchor: false,
                });
            } else if is_closer(tok.kind) {
                open.pop();
            }
            if !tok.kind.is_trivia() {
                prev = Some(i);
                gap = false;
            }
            continue;
        }

        if tok.kind == SyntaxKind::Whitespace {
            pending_newlines = pending_newlines.max(count_newlines(tok.text).min(2));
            gap = true;
            gap_text = tok.text;
            continue;
        }

        let prev_tok = prev.map(|p| &tokens[p]);
        let closes_block = tok.kind == SyntaxKind::RBrace
            && !roles[i].inline_brace
            && !roles[i].hanging_close
            && !roles[i].fused_close;
        if closes_block {
            // No blank line before a closing brace.
            pending_newlines = pending_newlines.min(1);
        }
        // Never inside a one-line block: breaking it would turn it into a
        // multi-line block on the next pass.
        let break_for_contract = is_contract_kw(tok)
            && in_fn_sig
            && !line_start
            && !open.iter().any(|o| o.inline)
            && current_col + tok.text.len() > max_width.saturating_sub(10);
        let wants_break = pending_newlines > 0
            || after_line_comment
            || break_for_contract
            || (closes_block && !line_start);
        // The author broke the line here; the formatter only adds breaks of its own.
        let forced_break = !line_start && pending_newlines == 0 && !after_line_comment;
        if wants_break && !line_start && !out.is_empty() {
            let count = pending_newlines.clamp(1, 2);
            for _ in 0..count {
                out.push_str(line_end);
            }
            line_start = true;
        }
        let comment_above = comment_col.take().filter(|_| pending_newlines < 2);
        pending_newlines = 0;
        let was_after_line_comment = std::mem::take(&mut after_line_comment);

        if line_start {
            // Leading closers leave their own brackets before the line is indented.
            // A block's `}` starts its own line, so it ends the run.
            let closers = (i..tokens.len())
                .filter(|&j| {
                    tokens[j].kind != SyntaxKind::Whitespace || tokens[j].text.contains('\n')
                })
                .take_while(|&j| {
                    is_closer(tokens[j].kind)
                        && (j == i
                            || tokens[j].kind != SyntaxKind::RBrace
                            || roles[j].inline_brace
                            || roles[j].hanging_close
                            || roles[j].fused_close)
                })
                .count();
            let (enclosing, closed) = open.split_at(open.len().saturating_sub(closers));
            let authored = !forced_break;
            let in_block = enclosing.last().is_none_or(|o| o.block);
            let statement_done = prev_tok.is_none_or(|p| {
                matches!(
                    p.kind,
                    SyntaxKind::Semi
                        | SyntaxKind::LBrace
                        | SyntaxKind::RBrace
                        | SyntaxKind::Comma
                        | SyntaxKind::LParen
                        | SyntaxKind::LBracket
                ) || (attribute_line && p.kind == SyntaxKind::RBracket)
                    || (p.kind == SyntaxKind::Keyword && p.text == "pub")
            });
            // Brackets that close together go with the line that opened the
            // outermost, or with that of another which they stand right under.
            let under = closed
                .iter()
                .rev()
                .find(|o| authored && o.line_indent == Some((src_col[i], o.outer)));
            let depth_col = match (under.or(closed.first()), enclosing.last()) {
                (Some(o), _) => o.outer,
                (None, Some(o)) => o.inner,
                (None, None) => 0,
            };
            let continues = in_block && !statement_done && tok.kind != SyntaxKind::LBrace;
            let in_line_with = |anchor: Option<(usize, usize)>| {
                anchor
                    .filter(|&(anchor_src, _)| closers == 0 && anchor_src == src_col[i])
                    .map(|(_, anchor_out)| anchor_out)
            };
            let hangs = in_line_with(enclosing.last().and_then(|o| o.anchor));
            let goes_on =
                in_line_with(comment_above.filter(|_| tok.kind == SyntaxKind::LineComment));
            let aligned = goes_on.or(hangs).or_else(|| {
                in_line_with(contract_anchor.filter(|_| is_contract_kw(tok) && in_fn_sig))
            });
            // A line the author indented deeper than the line it continues
            // keeps that extra depth, whatever the surrounding code moved by.
            // One that stands right under a line inside a call, which it goes
            // on from, stays there.
            let deeper = |base: Option<(usize, usize)>, or_level: bool| {
                base.filter(|&(base_src, _)| {
                    authored && (src_col[i] > base_src || (or_level && src_col[i] == base_src))
                })
                .map(|(base_src, base_out)| base_out + (src_col[i] - base_src))
            };
            let continued = if closers > 0 {
                None
            } else if !in_block {
                enclosing
                    .last()
                    .and_then(|o| deeper(o.line_indent, o.line_hangs))
            } else if continues || (!statement_done && roles[i].inline_brace) {
                deeper(statement_indent, false)
            } else {
                None
            };
            current_col = aligned
                .or(continued)
                .unwrap_or(if continues && closers == 0 {
                    depth_col + indent
                } else {
                    depth_col
                });
            for _ in 0..current_col {
                out.push(' ');
            }
            line_indent = authored.then_some((src_col[i], current_col));
            // What a line in parentheses or under a literal's first field opens
            // goes with that line, wherever the author put it. A continued
            // statement may open its body instead, which goes with the statement.
            line_hangs = closers == 0 && !in_block;
            line_places = (line_hangs || closers > 0).then_some(current_col);
            line_floor = enclosing.len();
            comment_col = comment_above.filter(|_| goes_on.is_some());
            if statement_done && !tok.kind.is_trivia() {
                statement_indent = line_indent;
            }
            if !tok.kind.is_trivia() && (statement_done || tok.kind == SyntaxKind::Hash) {
                attribute_line = tok.kind == SyntaxKind::Hash;
            }
        } else if tok.kind == SyntaxKind::LineComment {
            // Keep the author's alignment of trailing comments.
            let pad = if gap && gap_text.bytes().all(|b| b == b' ') {
                gap_text.len().max(1)
            } else {
                1
            };
            for _ in 0..pad {
                out.push(' ');
            }
            current_col += pad;
            comment_col = Some((src_col[i], current_col));
        } else if tok.kind == SyntaxKind::BlockComment {
            if gap {
                out.push(' ');
                current_col += 1;
            }
        } else {
            let space = match prev_tok {
                _ if after_block_comment => {
                    gap && !matches!(
                        tok.kind,
                        SyntaxKind::RParen
                            | SyntaxKind::RBracket
                            | SyntaxKind::Comma
                            | SyntaxKind::Semi
                    )
                }
                Some(p) => {
                    let had_space = gap && !was_after_line_comment;
                    needs_space_between(p, roles[prev.unwrap_or(i)], tok, roles[i], had_space)
                        || !stay_distinct_when_joined(p, tok)
                }
                None => false,
            };
            if space {
                // Two or more spaces are the author's column alignment; keep them.
                let pad = if gap
                    && !was_after_line_comment
                    && !after_block_comment
                    && gap_text.len() > 1
                    && gap_text.bytes().all(|b| b == b' ')
                {
                    gap_text.len()
                } else {
                    1
                };
                for _ in 0..pad {
                    out.push(' ');
                }
                current_col += pad;
            }
        }

        verbatim_off = directive == "// npkfmt: off";
        let text = if tok.kind == SyntaxKind::LineComment && !verbatim_off {
            tok.text.trim_end()
        } else {
            tok.text
        };
        if !tok.kind.is_trivia() {
            if let Some(o) = open.last_mut().filter(|o| o.awaiting_anchor) {
                o.awaiting_anchor = false;
                if !line_start {
                    o.anchor = Some((src_col[i], current_col));
                }
            }
            if is_contract_kw(tok) && in_fn_sig && contract_anchor.is_none() {
                contract_anchor = Some((src_col[i], current_col));
            }
        }
        out.push_str(text);
        current_col = match text.rfind('\n') {
            Some(nl) => text.len() - nl - 1,
            None => current_col + text.len(),
        };
        line_start = false;
        gap = false;

        match tok.kind {
            SyntaxKind::LineComment => {
                after_line_comment = true;
                after_block_comment = false;
                continue;
            }
            SyntaxKind::BlockComment => {
                after_block_comment = true;
                continue;
            }
            _ => after_block_comment = false,
        }

        if is_opener(tok.kind) {
            let on_this_line = open.len() > line_floor;
            let outer = match (open.last(), line_places) {
                (Some(o), _) if on_this_line && (!o.block || roles[i].fused) => o.outer,
                (_, Some(col)) if !on_this_line => col,
                (around, _) => around.map_or(0, |o| o.inner),
            };
            let block = tok.kind == SyntaxKind::LBrace && !roles[i].hanging_open;
            open.push(OpenBracket {
                block,
                outer,
                inner: if roles[i].chain {
                    outer
                } else {
                    outer + indent
                },
                inline: roles[i].inline_brace,
                line_indent,
                line_hangs,
                anchor: None,
                awaiting_anchor: !block,
            });
        } else if is_closer(tok.kind) {
            open.pop();
            if open.len() < line_floor {
                line_floor = open.len();
                line_places = None;
            }
        }
        let in_parens = open.last().is_some_and(|o| !o.block);
        if tok.kind == SyntaxKind::Keyword && tok.text == "func" {
            in_fn_sig = true;
            contract_anchor = None;
        } else if tok.kind == SyntaxKind::LBrace || (tok.kind == SyntaxKind::Semi && !in_parens) {
            in_fn_sig = false;
        }
        prev = Some(i);
    }

    // Ensure single trailing newline
    out.truncate(out.trim_end_matches(['\r', '\n']).len());
    out.push_str(line_end);
    out
}

/// One formatting pass with neither safety gate. For tools that study the
/// formatter; editors and `npkfmt` go through [`NitpickFormatter`].
#[doc(hidden)]
pub fn format_once(source: &str, cfg: &FormatConfig) -> String {
    format_internal(source, cfg)
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NitpickFormatter {
    inject_drift: bool,
}

impl NitpickFormatter {
    pub fn new() -> Self {
        Self {
            inject_drift: false,
        }
    }

    /// Test/audit hook proving AT-08: token drift aborts formatting before buffer mutation.
    pub fn with_injected_drift() -> Self {
        Self { inject_drift: true }
    }

    pub fn format_source(&self, source: &str, cfg: &FormatConfig) -> ProtoResult<FormattedOutput> {
        let mut candidate = format_internal(source, cfg);
        if self.inject_drift {
            candidate = candidate.replacen('(', "", 1).replacen(')', "", 1);
        }
        let token_count = verify_token_stream_equivalence(source, &candidate)?;
        // Safety gate 2: idempotence check
        let second = format_internal(&candidate, cfg);
        if second != candidate {
            return Err(NitpickProtoError::FormatNonIdempotent);
        }
        Ok(FormattedOutput {
            changed: candidate != source,
            formatted_text: candidate,
            verified_token_count: token_count,
        })
    }
}

impl FormatterPort for NitpickFormatter {
    fn format_file(
        &self,
        cst: &LosslessCstHandle,
        cfg: &FormatConfig,
    ) -> ProtoResult<FormattedOutput> {
        self.format_source(&cst.lossless_text, cfg)
    }

    fn format_range(
        &self,
        cst: &LosslessCstHandle,
        range: LineColRange,
        cfg: &FormatConfig,
    ) -> ProtoResult<Vec<TextEditHunk>> {
        let source = cst.lossless_text.as_str();
        let full = self.format_source(source, cfg)?;
        if !full.changed {
            return Ok(Vec::new());
        }
        // A selection that ends in front of a line's first column leaves that
        // line out.
        let past_line = range.end_col <= 1 && range.end_line > range.start_line;
        let last = range.end_line - u32::from(past_line);
        let lines = LineIndex::new(source);
        let edits = space_edits(source, &full.formatted_text, range.start_line..=last);
        Ok(edits
            .into_iter()
            .map(|(at, new_text)| {
                let (start_line, start_col) = lines.line_col(at.start);
                let (end_line, end_col) = lines.line_col(at.end);
                TextEditHunk {
                    range: LineColRange {
                        start_line,
                        start_col,
                        end_line,
                        end_col,
                    },
                    new_text,
                }
            })
            .collect())
    }
}

/// The edits that give the lines `selected` of `source` the space they have in
/// `formatted`, first to last. Both texts hold the same tokens and comments,
/// so the k-th space of one is the k-th of the other, whatever lines were
/// split. Space is all that is ever replaced.
fn space_edits(
    source: &str,
    formatted: &str,
    selected: RangeInclusive<u32>,
) -> Vec<(Range<usize>, String)> {
    let span = |t: &LexToken<'_>| t.start as usize..t.start as usize + t.text.len();
    let last_line = |t: &LexToken<'_>| {
        t.line
            .saturating_add(u32::try_from(count_newlines(t.text)).unwrap_or(u32::MAX))
    };
    let (old, new) = (solid_tokens(source), solid_tokens(formatted));
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut replace = |at: Range<usize>, text: &str| {
        if source[at.clone()] == *text {
            return;
        }
        match edits.last_mut() {
            Some((done, new_text)) if done.end == at.start => {
                done.end = at.end;
                new_text.push_str(text);
            }
            _ => edits.push((at, text.to_owned())),
        }
    };
    for k in 0..=old.len() {
        let before = k.checked_sub(1).and_then(|p| old.get(p).zip(new.get(p)));
        let after = old.get(k).zip(new.get(k));
        let (from, new_from) = before.map_or((0, 0), |(a, b)| (span(a).end, span(b).end));
        let (to, new_to) = after.map_or((source.len(), formatted.len()), |(a, b)| {
            (span(a).start, span(b).start)
        });
        let (space, wanted) = (&source[from..to], &formatted[new_from..new_to]);
        if space == wanted {
            continue;
        }
        let ends_on = before.map_or(0, |(a, _)| last_line(a));
        if !space.contains('\n') {
            if selected.contains(&ends_on.max(1)) {
                replace(from..to, wanted);
            }
            continue;
        }
        // The end of a line, blank lines, and the indentation of the line the
        // next token is on. Only the lines selected change.
        let parts = |space: &str| {
            let end = match (before, space.find('\n')) {
                (Some(_), Some(at)) => at + 1,
                _ => 0,
            };
            let indent = match (after, space.rfind('\n')) {
                (Some(_), Some(at)) => at + 1,
                (Some(_), None) => end,
                (None, _) => space.len(),
            };
            (end, indent)
        };
        let ((end, indent), (new_end, new_indent)) = (parts(space), parts(wanted));
        let blank = &space[end..indent];
        let blank_lines = u32::try_from(blank.lines().count()).unwrap_or(u32::MAX);
        let last_blank = ends_on.saturating_add(blank_lines);
        if selected.contains(&ends_on) {
            replace(from..from + end, &wanted[..new_end]);
        }
        if blank_lines > 0 && selected.contains(&(ends_on + 1)) && selected.contains(&last_blank) {
            replace(from + end..from + indent, &wanted[new_end..new_indent]);
        }
        if after.is_some_and(|(a, _)| selected.contains(&a.line)) {
            replace(from + indent..to, &wanted[new_indent..]);
        }
    }
    edits
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_testkit::{load_golden_fixtures, WorkClock};

    fn default_cfg() -> FormatConfig {
        FormatConfig {
            format_on_save: true,
            max_width: 100,
            indent_spaces: 4,
        }
    }

    /// Formats the lines from `first` to `last` as an editor would: the edits
    /// and the text they make.
    fn on_lines(src: &str, first: u32, last: u32) -> ProtoResult<(Vec<TextEditHunk>, String)> {
        use nitpick_proto::ports::SyntaxEnginePort;
        let cst = nitpick_syntax::SyntaxEngine::new().parse_cst(src);
        let selected = LineColRange {
            start_line: first,
            start_col: 1,
            end_line: last,
            end_col: 200,
        };
        let edits = NitpickFormatter::new().format_range(&cst, selected, &default_cfg())?;
        let lines = nitpick_syntax::LineIndex::new(src);
        let mut out = src.to_owned();
        for edit in edits.iter().rev() {
            let at = |line: u32, col: u32| lines.offset_utf16(line - 1, col - 1);
            let r = edit.range;
            out.replace_range(
                at(r.start_line, r.start_col)..at(r.end_line, r.end_col),
                &edit.new_text,
            );
        }
        Ok((edits, out))
    }

    #[test]
    fn a_selection_changes_its_own_lines_and_no_others() -> ProtoResult<()> {
        // Indented by two, so that every line of it would change.
        let src = "mod:t;\nfunc:f = NIL() {\n  int32:a=1i32;\n\n\n\n  int32:b=2i32;\n  if (a>b) {\n    a+=b;\n  }\n  pass;\n};\n";
        let (_, out) = on_lines(src, 7, 7)?;
        assert_eq!(out, src.replace("  int32:b=2i32;", "    int32:b = 2i32;"));
        let (_, out) = on_lines(src, 8, 10)?;
        assert_eq!(
            out,
            src.replace(
                "  if (a>b) {\n    a+=b;\n  }\n",
                "    if (a > b) {\n        a += b;\n    }\n"
            )
        );
        // The blank lines between two selected ones belong to the selection.
        let (_, out) = on_lines(src, 3, 7)?;
        assert_eq!(
            out,
            src.replace(
                "  int32:a=1i32;\n\n\n\n  int32:b=2i32;",
                "    int32:a = 1i32;\n\n    int32:b = 2i32;"
            )
        );
        // One that ends before the first column of a line leaves it out.
        use nitpick_proto::ports::SyntaxEnginePort;
        let cst = nitpick_syntax::SyntaxEngine::new().parse_cst(src);
        let to_next_line = LineColRange {
            start_line: 2,
            start_col: 1,
            end_line: 3,
            end_col: 1,
        };
        let edits = NitpickFormatter::new().format_range(&cst, to_next_line, &default_cfg())?;
        assert_eq!(edits, []);
        assert_eq!(on_lines(src, 4, 5)?.0, [], "blank lines");
        assert_eq!(on_lines(src, 12, 12)?.0, [], "a line that is right");
        assert_eq!(on_lines(src, 40, 50)?.0, [], "past the end");
        Ok(())
    }

    #[test]
    fn a_selected_line_may_become_several() -> ProtoResult<()> {
        let src =
            "mod:t;\nfunc:main = int32() {\n    if (true) {\n        exit 0i32; }};\n\nint32:x=1i32;\n";
        let (_, out) = on_lines(src, 4, 4)?;
        assert_eq!(
            out,
            "mod:t;\nfunc:main = int32() {\n    if (true) {\n        exit 0i32;\n    }\n};\n\nint32:x=1i32;\n"
        );
        assert_eq!(on_lines(src, 1, 3)?.0, []);
        Ok(())
    }

    /// A comment or a block string that ends on a selected line began above
    /// it, and what stands on that line in front of the first token is its.
    #[test]
    fn a_selection_may_start_or_end_inside_a_long_token() -> ProtoResult<()> {
        let src =
            "/* one\n   two */ int32:x=1i32;\nint32:y=2i32; /* three\n  four */ int32:z=3i32;\n";
        let (_, out) = on_lines(src, 2, 2)?;
        assert_eq!(out, src.replace("int32:x=1i32;", "int32:x = 1i32;"));
        let (_, out) = on_lines(src, 3, 3)?;
        assert_eq!(out, src.replace("int32:y=2i32;", "int32:y = 2i32;"));
        let (_, out) = on_lines(src, 4, 4)?;
        assert_eq!(out, src.replace("int32:z=3i32;", "int32:z = 3i32;"));
        // Columns are UTF-16 code units, as an editor counts them.
        let src = "string:s=\"\u{1F30D}\";string:t=\"\u{1F30D}\";   \nint32:x=1i32;\n";
        let (_, out) = on_lines(src, 1, 1)?;
        assert_eq!(
            out,
            "string:s = \"\u{1F30D}\"; string:t = \"\u{1F30D}\";\nint32:x=1i32;\n"
        );
        Ok(())
    }

    /// Selecting each line on its own, and every pair of lines, keeps every
    /// token and every comment, and doing it line by line formats the file.
    #[test]
    fn selections_never_drop_or_repeat_anything() -> ProtoResult<()> {
        for src in [
            "func:f = NIL() {\nint32:a=1i32;\n    x += 1i32;\n    x+=1i32;\n};\n",
            "func:f = NIL() {\n    int32:a = 1i32;\n  //step\n    //step\n};\n",
            "func:f = NIL() {\n    int32:a = 1i32;\n  /* step */\n    /* step */\n};\n",
            "func:f = NIL() { x=1i32; }; func:g = NIL() {\n\n\n\nif (a) { b(); }};\n// end",
        ] {
            let count = u32::try_from(src.lines().count()).unwrap_or(0);
            for first in 1..=count {
                for last in first..=count {
                    let (_, out) = on_lines(src, first, last)?;
                    assert_eq!(solid(&out), solid(src), "lines {first} to {last}:\n{out}");
                }
            }
            let mut text = src.to_owned();
            for line in (1..=count).rev() {
                text = on_lines(&text, line, line)?.1;
            }
            let whole = NitpickFormatter::new().format_source(src, &default_cfg())?;
            let lines = |s: &str| -> Vec<String> {
                let full = s.lines().filter(|l| !l.trim().is_empty());
                full.map(str::to_owned).collect()
            };
            assert_eq!(lines(&text), lines(&whole.formatted_text));
        }
        Ok(())
    }

    /// Every token and comment of a text.
    fn solid(source: &str) -> Vec<String> {
        let (tokens, _) = lex(source);
        let solid = tokens.iter().filter(|t| t.kind != SyntaxKind::Whitespace);
        solid.map(|t| t.text.trim_end().to_owned()).collect()
    }

    #[test]
    fn a_file_keeps_its_line_ends() -> ProtoResult<()> {
        let messy = "mod:t;\r\nfunc:f=NIL() {   \r\n  /* a\r\n     b */\r\n\r\n\r\n\r\n  x=1i32; // c  \r\n  y=2i32; }\r\n";
        let tidy = "mod:t;\r\nfunc:f = NIL() {\r\n    /* a\r\n     b */\r\n\r\n    x = 1i32; // c\r\n    y = 2i32;\r\n}\r\n";
        assert_eq!(fmt(messy)?, tidy);
        let again = NitpickFormatter::new().format_source(tidy, &default_cfg())?;
        assert!(!again.changed, "a tidy file with CR LF is left alone");
        // As with the other line ends, but for the ends themselves.
        let plain = |s: &str| s.replace("\r\n", "\n");
        assert_eq!(fmt(&plain(messy))?, plain(tidy));
        // The first line end counts in a file that has both.
        assert_eq!(fmt("a;\r\nb;\nc;\n")?, "a;\r\nb;\r\nc;\r\n");
        assert_eq!(fmt("a;\nb;\r\nc;")?, "a;\nb;\nc;\n");
        // What is left alone is left alone.
        let off = "// npkfmt: off\r\n  a;\r\n// npkfmt: on\r\nb;\r\n";
        assert_eq!(fmt(off)?, off);
        // A selection has the ends of its file too.
        let (_, out) = on_lines(messy, 8, 9)?;
        assert_eq!(
            out,
            messy.replace(
                "  x=1i32; // c  \r\n  y=2i32; }",
                "    x = 1i32; // c\r\n    y = 2i32;\r\n}"
            )
        );
        Ok(())
    }

    #[test]
    fn formats_all_25_golden_fixtures_idempotently_and_fast() -> ProtoResult<()> {
        let fmt = NitpickFormatter::new();
        let cfg = default_cfg();
        let fixtures = load_golden_fixtures()?;
        assert_eq!(fixtures.len(), 25);
        for f in &fixtures {
            let out = fmt.format_source(&f.content, &cfg)?;
            // Other work on the machine only ever slows a run down, so one
            // quick run of a few shows the formatter is quick.
            let quick = (0..20).any(|_| {
                let start = WorkClock::start();
                fmt.format_source(&f.content, &cfg).is_ok() && start.elapsed().as_millis() < 30
            });
            assert!(quick, "formatting {} took too long", f.name);
            let out2 = fmt.format_source(&out.formatted_text, &cfg)?;
            assert_eq!(out2.formatted_text, out.formatted_text);
            assert!(!out2.changed);
        }
        Ok(())
    }

    #[test]
    fn injected_token_drift_triggers_refusal() {
        let fmt = NitpickFormatter::with_injected_drift();
        let src = "func:main = int32() {\n    pass (read_byte(buf, pos) ?! EBadHdr) + 1i64;\n};\n";
        let res = fmt.format_source(src, &default_cfg());
        assert!(matches!(
            res,
            Err(NitpickProtoError::FormatTokenDrift { .. })
        ));
    }

    #[test]
    fn preserves_comments_and_npkfmt_off_region() -> ProtoResult<()> {
        let fmt = NitpickFormatter::new();
        let src = "mod:a;\n// keep me\n// npkfmt: off\nint32:x=1i32+2i32;\n// npkfmt: on\nint32:y=3i32+4i32;\n";
        let out = fmt.format_source(src, &default_cfg())?;
        assert!(out.formatted_text.contains("// keep me"));
        assert!(out.formatted_text.contains("int32:x=1i32+2i32;"));
        assert!(out.formatted_text.contains("int32:y = 3i32 + 4i32;"));
        Ok(())
    }

    #[test]
    fn a_directive_that_changes_nothing_is_an_ordinary_comment() -> ProtoResult<()> {
        let fmt = NitpickFormatter::new();
        for (src, want) in [
            // `on` with no region open keeps its own line, indentation and blank line.
            (
                "mod:a;\n// npkfmt: on\nint32:y=3i32;\n",
                "mod:a;\n// npkfmt: on\nint32:y = 3i32;\n",
            ),
            (
                "func:f = int32() {\n    int32:y = 3i32;\n\n    // npkfmt: on\n    pass y;\n};\n",
                "func:f = int32() {\n    int32:y = 3i32;\n\n    // npkfmt: on\n    pass y;\n};\n",
            ),
            // `off` inside a region is part of the region.
            (
                "mod:a;\n// npkfmt: off\nint32:x=1i32;\n    // npkfmt: off\nint32:z=2i32;\n// npkfmt: on\nint32:y=3i32;\n",
                "mod:a;\n// npkfmt: off\nint32:x=1i32;\n    // npkfmt: off\nint32:z=2i32;\n// npkfmt: on\nint32:y = 3i32;\n",
            ),
        ] {
            let out = fmt.format_source(src, &default_cfg())?;
            assert_eq!(out.formatted_text, want);
            let again = fmt.format_source(&out.formatted_text, &default_cfg())?;
            assert_eq!(again.formatted_text, want);
        }
        Ok(())
    }

    #[test]
    fn never_joins_tokens_into_a_different_operator() -> ProtoResult<()> {
        let fmt = NitpickFormatter::new();
        for (src, want) in [
            (
                "if (n != #size_of<Result<int64> >()) { exit 26i32; }\n",
                "#size_of<Result<int64> >()",
            ),
            (
                "if ((d > 1000i32) || (d < -1000i32)) { exit 7i32; }\n",
                "d < -1000i32",
            ),
            ("int32:q = a / *p;\n", "a / *p"),
            ("int32:s = a - -b;\n", "a - -b"),
            ("bool:t = a < -b;\n", "a < -b"),
            ("int32:u = x_ ? 1i32;\n", "x_ ?"),
        ] {
            let out = fmt.format_source(src, &default_cfg())?;
            assert!(
                out.formatted_text.contains(want),
                "{src:?} became {:?}",
                out.formatted_text
            );
        }
        Ok(())
    }

    #[test]
    fn preserves_precedence_parens_from_worked_example() -> ProtoResult<()> {
        let fmt = NitpickFormatter::new();
        let src = "pass (read_byte(buf,pos)?!EBadHdr)+1i64;\n";
        let out = fmt.format_source(src, &default_cfg())?;
        assert_eq!(
            out.formatted_text,
            "pass (read_byte(buf, pos) ?! EBadHdr) + 1i64;\n"
        );
        Ok(())
    }

    fn fmt(source: &str) -> ProtoResult<String> {
        Ok(NitpickFormatter::new()
            .format_source(source, &default_cfg())?
            .formatted_text)
    }

    #[test]
    fn normalises_cramped_code() -> ProtoResult<()> {
        let source = "mod:a;int32:x=1i32+2i32;\nfunc:f=int32(int32:a,int32:b){\nif(a>b){pass a-b;}else{pass -a;}\n};\n";
        let expected = "mod:a; int32:x = 1i32 + 2i32;\nfunc:f = int32(int32:a, int32:b) {\n    if (a > b) { pass a - b; } else { pass -a; }\n};\n";
        assert_eq!(fmt(source)?, expected);
        Ok(())
    }

    #[test]
    fn leaves_well_formed_code_alone() -> ProtoResult<()> {
        // One-line blocks, aligned arms, compound operators, type arguments,
        // a hanging literal, arguments aligned under the first one, a deeper
        // continuation line and brackets that open and close together.
        let source = r#"func:failsafe = int32(Error:e) {
    pick (e) {
        (IntOverflow)    { exit 93i32; },
        (OutOfBounds)    { exit 94i32; },
        (*)              { exit 99i32; }
    }
};
func:g = int64(int64:a, int64:b) never fails {
    flt64:tiny = 4.9e-201f64;
    int64:w = a +% b;
    int64:z = a ?? b;
    List<int64>:l = raw list_init::<int64>(4i64);
    Config:c = Config{ name: "a", triple: "",
                       ok: true, problem: "" };
    int64:t = long_call(a, b,
                        a + b);
    int64:u = (raw one()) + (raw two())
            + (raw three());
    drop list_push(@l, Item{
        a: 1i64,
        b: 2i64,
    });
    Channel<int32, (0i32 - 2i32), 2i64>:ch = raw open();
    string:r = r"no \n escapes";
    _~ side_effect();
    pass -a;
};
impl:<T: Printable>:T:Loggable = {
    func:log = NIL(T->:self) { pass NIL; };
};
"#;
        assert_eq!(fmt(source)?, source);
        Ok(())
    }

    /// What stands in a bracket on a line that hangs from another bracket goes
    /// where that line goes.
    #[test]
    fn literals_inside_aligned_literals_stay_with_their_line() -> ProtoResult<()> {
        let aligned = "func:f = Parser() {
    pass Parser{ state: 1i32,
                 items: [
                     1i32, 2i32,
                 ],
                 titles: Titles{ first: 1i32,
                     next: [0u8, 0u8],
                     last: Point{
                         x: 1i32,
                         y: raw other(1i32,
                                      2i32)
                             + 3i32,
                     },
                 }, more: [
                     3i32,
                 ],
                 done: true };
};
";
        assert_eq!(fmt(aligned)?, aligned);
        // The same with everything two columns further left.
        let moved: String = aligned
            .lines()
            .map(|l| format!("{}\n", l.strip_prefix("  ").unwrap_or(l)))
            .collect();
        assert_eq!(fmt(&moved)?, aligned);
        // Lines that stand left of the bracket they are in are taken along.
        let left = "func:f = NIL() {
    call(first,
         Point{
  x: 1i32,
  y: 2i32 +
  3i32,
  }, [
4i32,
]);
};
";
        let right = "func:f = NIL() {
    call(first,
         Point{
             x: 1i32,
             y: 2i32 +
                 3i32,
         }, [
             4i32,
    ]);
};
";
        assert_eq!(fmt(left)?, right);
        assert_eq!(fmt(right)?, right);
        // Several brackets may close under the line that opened any of them.
        let under = right.replace("\n    ]);", "\n         ]);");
        assert_eq!(fmt(&under)?, under);
        // The body of a function is no part of the line its `{` stands on.
        let body = "func:f = NIL(int32:a,
             int32:b) {
    a = b;
};
";
        assert_eq!(fmt(body)?, body);
        Ok(())
    }

    /// Layouts found in real programs that formatting used to pull apart.
    #[test]
    fn layouts_made_by_hand_stay() -> ProtoResult<()> {
        for source in [
            // A comment that goes on under the one beside the code.
            "struct:Tok = {
    CtxRef;         // a name in the current context
    CtxParentRef;   // a name in the context below; `num` says how
                    // many contexts below
    Paste;          // joins its two neighbours
};
",
            // Fields that start on the line of the `{`, and go on nearly
            // under the first.
            "func:f = NIL() {
    Cplx:r = Cplx{ re: (a + (b * ratio)) / den,
                    im: (b - (a * ratio)) / den };
    drop list_push(@boot, Member{ id: i + 1i32, voting: true,
                  active: true });
    Driver:d = Driver{ report: Report{ ok: true, code: 0i32,
        ticks: 0i64 }, nodes: raw list_init::<Status>(n),
        tickets: raw list_init::<Ticket>(0i64) };
};
",
            // Fields on their own lines, and a `}` behind the last of them.
            "func:f = Out() {
    pass Out{ value: r, flags: Flags{
        z: r == 0u8, n: true,
        c: take } };
};
",
            // A one-line body set apart from its condition.
            "func:f = NIL() {
    if (!(raw string_eq(raw code_at(@d3, 0i64), raw BAD_DIGIT())))
                                                   { exit 20i32; }
};
",
            // Calls in calls, one under the other.
            "func:f = NIL() {
    string:msg = string_concat(\"hi=\", string_concat(raw text(hi),
        string_concat(\", lo=\", string_concat(raw text(lo),
        string_concat(\", hi=\", string_concat(raw text(acc),
        \".\"))))));
};
",
            "pub // What the function does.
func:f = prot(prot:x) never fails { pass x; };
",
            // A call indents what is in it once, however many brackets open on
            // its line.
            "func:f = NIL() {
    relay await inbox.send(SmIn{ from: 1i32, msg: SmMsg.Restore(Snap{
        last_idx: 2i64, last_term: 7i64 }) },
        raw duration_ms(2000i64));
    call(first, [
        1i32,
    ], pick (x) {
        (1i32) { give 1i32; },
    });
};
",
            // The language has no `else if`, so a chain of them is written flat.
            "func:f = NIL() {
    if (x == 1i32) {
        a();
    } else { if (x == 2i32) {
        if (y) { b(); } else { c(); }
    } else { if (x == 3i32) {
        if (y) {
            b();
        } else {
            if (z) { c(); }
        }
    } else {
        d();
    }}}
    if (x == 1i32) {
        a();
    } else {
    if (x == 2i32) {
        b();
    } else {
    // The last one.
    if (x == 3i32) {
        c();
    }
    }
    }
};
",
        ] {
            assert_eq!(fmt(source)?, source);
        }
        // A comment keeps its place under the other when that moves, but not
        // across a blank line.
        let source = "struct:Tok = {
  int32:a;// one
          // two
          // three

          // four
};
";
        let expected = "struct:Tok = {
    int32:a; // one
             // two
             // three

    // four
};
";
        assert_eq!(fmt(source)?, expected);
        assert_eq!(fmt(expected)?, expected);
        Ok(())
    }

    /// A region that is left alone changes nothing around it either.
    #[test]
    fn the_off_comment_is_laid_out_like_any_other() -> ProtoResult<()> {
        let source = "func:f = NIL() {
    int32:a = 1i32;

  // npkfmt: off
    x  =  1i32;
      // npkfmt: on

    y=2i32;
};
";
        let expected = "func:f = NIL() {
    int32:a = 1i32;

    // npkfmt: off
    x  =  1i32;
      // npkfmt: on

    y = 2i32;
};
";
        assert_eq!(fmt(source)?, expected);
        assert_eq!(fmt(expected)?, expected);
        Ok(())
    }

    #[test]
    fn tidies_blank_lines_and_trailing_spaces() -> ProtoResult<()> {
        let source = "func:f = NIL() {   \n\n\n    pass NIL;   // done   \n\n};\n\n\n";
        let expected = "func:f = NIL() {\n\n    pass NIL;   // done\n};\n";
        assert_eq!(fmt(source)?, expected);
        Ok(())
    }

    #[test]
    fn closing_braces_sharing_a_line_stay_stable() -> ProtoResult<()> {
        // Blocks opened on different lines but closed on one: each `}` gets a
        // line, and a second pass agrees with the first.
        let source = "func:f = NIL() {\n    if (a) {\n    } else {\n    c();\n    if (b) {\n        pass NIL;\n    }}\n};\n";
        let expected = "func:f = NIL() {\n    if (a) {\n    } else {\n        c();\n        if (b) {\n            pass NIL;\n        }\n    }\n};\n";
        assert_eq!(fmt(source)?, expected);
        assert_eq!(fmt(expected)?, expected);
        Ok(())
    }

    #[test]
    fn contract_clause_never_splits_a_one_line_block() -> ProtoResult<()> {
        let source = "trait:LongTraitNameForTheWidthLimit = { async func:take = SomeRatherLongReturnTypeName(Self->:self) acquires <= 2i32; };\n";
        assert_eq!(fmt(source)?, source);
        Ok(())
    }

    #[test]
    fn statement_on_block_open_line_stays_idempotent() -> ProtoResult<()> {
        let source = "func:f = NIL() {\n    defer { x = 1i32;\n        int32:y = 1i32\n        + Point{\n            v: 1i32,\n        };\n    };\n};\n";
        let once = fmt(source)?;
        assert_eq!(fmt(&once)?, once);
        Ok(())
    }
}
