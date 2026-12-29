#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use nitpick_proto::domain::{
    FormatConfig, FormattedOutput, LineColRange, LosslessCstHandle, TextEditHunk,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::FormatterPort;
use nitpick_syntax::{lex, LexToken, SyntaxKind};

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

fn non_trivia_signature(source: &str) -> Vec<(SyntaxKind, &str)> {
    let (tokens, _) = lex(source);
    tokens
        .into_iter()
        .filter(|t| !t.kind.is_trivia())
        .map(|t| (t.kind, t.text))
        .collect()
}

pub fn verify_token_stream_equivalence(input: &str, output: &str) -> ProtoResult<usize> {
    let before = non_trivia_signature(input);
    let after = non_trivia_signature(output);
    let min_len = before.len().min(after.len());
    for i in 0..min_len {
        if before[i] != after[i] {
            return Err(NitpickProtoError::FormatTokenDrift {
                token_index: i,
                detail: format!(
                    "expected {:?} {:?}, found {:?} {:?}",
                    before[i].0, before[i].1, after[i].0, after[i].1
                ),
            });
        }
    }
    if before.len() != after.len() {
        return Err(NitpickProtoError::FormatTokenDrift {
            token_index: min_len,
            detail: format!(
                "token count changed from {} to {}",
                before.len(),
                after.len()
            ),
        });
    }
    Ok(before.len())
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
            | "prot"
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
    /// `}` that ends a multi-line literal on its last line, as in
    /// `Config{ name: "a",` ... `ok: true };`. It stays where the author put it.
    hanging_close: bool,
    /// An opening bracket that shares both its opening line and its closing
    /// line with the bracket around it, as in `push(@v, Item{` ... `});`. The
    /// pair of them indents its contents once.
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
                Some((start, true, _)) => {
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
                    roles[i].hanging_close = opens_hanging && closes_hanging;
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

/// An open bracket and whether lines inside it take one more indent step. A
/// bracket fused with the one around it adds none, so `call(arg, {` ... `})`
/// indents its body once.
#[derive(Debug, Clone, Copy)]
struct OpenBracket {
    kind: SyntaxKind,
    indents: bool,
    /// A `{` whose `}` is on the same source line.
    inline: bool,
    /// Source and output indentation of the line the bracket opens on.
    line_indent: Option<(usize, usize)>,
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
    let indent_unit = " ".repeat(cfg.indent_spaces as usize);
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

    for (i, tok) in tokens.iter().enumerate() {
        // Respect `// npkfmt: off` .. `// npkfmt: on` verbatim regions. A
        // directive that changes nothing, such as `on` with no region open, is
        // an ordinary comment.
        if tok.kind == SyntaxKind::LineComment {
            let directive = tok.text.trim();
            let switches = if verbatim_off {
                directive == "// npkfmt: on"
            } else {
                directive == "// npkfmt: off"
            };
            if switches {
                if directive.ends_with("off") && !out.is_empty() && !line_start {
                    out.push('\n');
                }
                out.push_str(tok.text);
                current_col = tok.text.len();
                line_start = false;
                pending_newlines = 0;
                after_line_comment = true;
                after_block_comment = false;
                verbatim_off = directive.ends_with("off");
                continue;
            }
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
                open.push(OpenBracket {
                    kind: tok.kind,
                    indents: true,
                    inline: false,
                    line_indent: None,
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
                out.push('\n');
            }
            line_start = true;
        }
        pending_newlines = 0;
        let was_after_line_comment = std::mem::take(&mut after_line_comment);

        if line_start {
            // Leading closers leave their own brackets before the line is indented.
            // A block's `}` starts its own line, so it ends the run.
            let mut closers = (i..tokens.len())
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
            // A fused bracket closes on the line its partner closes on, even
            // with a `;` between them as in `}; };`.
            while closers > 0 && closers < open.len() && !open[open.len() - closers].indents {
                closers += 1;
            }
            let enclosing = &open[..open.len().saturating_sub(closers)];
            let mut level = enclosing.iter().filter(|o| o.indents).count();
            let in_block = enclosing
                .last()
                .is_none_or(|o| o.kind == SyntaxKind::LBrace);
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
            });
            if in_block && !statement_done && closers == 0 && tok.kind != SyntaxKind::LBrace {
                level += 1;
            }
            let aligned = enclosing
                .last()
                .filter(|_| closers == 0)
                .and_then(|o| o.anchor)
                .filter(|&(anchor_src, _)| anchor_src == src_col[i])
                .map(|(_, anchor_out)| anchor_out)
                .or_else(|| {
                    contract_anchor
                        .filter(|&(anchor_src, _)| {
                            is_contract_kw(tok) && in_fn_sig && anchor_src == src_col[i]
                        })
                        .map(|(_, anchor_out)| anchor_out)
                });
            // A line the author indented deeper than the line it continues
            // keeps that extra depth, whatever the surrounding code moved by.
            let authored = !forced_break;
            let deeper = |base: Option<(usize, usize)>| {
                base.filter(|&(base_src, _)| authored && src_col[i] > base_src)
                    .map(|(base_src, base_out)| base_out + (src_col[i] - base_src))
            };
            let continued = if closers > 0 {
                None
            } else if !in_block {
                deeper(enclosing.last().and_then(|o| o.line_indent))
            } else if !statement_done && tok.kind != SyntaxKind::LBrace {
                deeper(statement_indent)
            } else {
                None
            };
            current_col = aligned.or(continued).unwrap_or(level * indent_unit.len());
            for _ in 0..current_col {
                out.push(' ');
            }
            line_indent = authored.then_some((src_col[i], current_col));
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
        } else if tok.kind == SyntaxKind::BlockComment {
            if gap {
                out.push(' ');
                current_col += 1;
            }
        } else if let Some(p) = prev_tok {
            let space = if after_block_comment {
                gap && !matches!(
                    tok.kind,
                    SyntaxKind::RParen
                        | SyntaxKind::RBracket
                        | SyntaxKind::Comma
                        | SyntaxKind::Semi
                )
            } else {
                let had_space = gap && !was_after_line_comment;
                needs_space_between(p, roles[prev.unwrap_or(i)], tok, roles[i], had_space)
                    || !stay_distinct_when_joined(p, tok)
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

        let text = if tok.kind == SyntaxKind::LineComment {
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
            open.push(OpenBracket {
                kind: tok.kind,
                indents: !roles[i].fused,
                inline: roles[i].inline_brace,
                line_indent,
                anchor: None,
                awaiting_anchor: true,
            });
        } else if is_closer(tok.kind) {
            open.pop();
        }
        let in_parens = open.last().is_some_and(|o| o.kind != SyntaxKind::LBrace);
        if tok.kind == SyntaxKind::Keyword && tok.text == "func" {
            in_fn_sig = true;
            contract_anchor = None;
        } else if tok.kind == SyntaxKind::LBrace || (tok.kind == SyntaxKind::Semi && !in_parens) {
            in_fn_sig = false;
        }
        prev = Some(i);
    }

    // Ensure single trailing newline
    let trimmed = out.trim_end_matches('\n');
    let mut final_out = trimmed.to_owned();
    final_out.push('\n');
    final_out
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
        let full = self.format_source(&cst.lossless_text, cfg)?;
        if !full.changed {
            return Ok(Vec::new());
        }
        // Edits come from a line diff in *original* coordinates. Indexing the
        // formatted text by original line numbers misaligns as soon as
        // formatting splits or joins a line above the range (`}}` becoming
        // two lines), which used to drop text at the range's end.
        let orig_lines: Vec<&str> = cst.lossless_text.lines().collect();
        let new_lines: Vec<&str> = full.formatted_text.lines().collect();
        let start = range.start_line.saturating_sub(1) as usize;
        let end = (range.end_line as usize).min(orig_lines.len());
        if start >= end {
            return Ok(Vec::new());
        }
        let diff = similar::TextDiff::from_lines(&cst.lossless_text, &full.formatted_text);
        let mut edits = Vec::new();
        for op in diff.ops() {
            if op.tag() == similar::DiffTag::Equal {
                continue;
            }
            let old = op.old_range();
            let new = op.new_range();
            // Keep hunks that overlap the requested original lines; a pure
            // insertion counts when its anchor line is inside the range.
            let touches = old.start < end && (old.end > start || old.start == old.end);
            if !touches {
                continue;
            }
            let replacement = new_lines.get(new.start..new.end).unwrap_or(&[]).join("\n");
            let (end_line, end_col) = if old.end > old.start {
                (
                    u32::try_from(old.end).unwrap_or(1),
                    orig_lines
                        .get(old.end.saturating_sub(1))
                        .map_or(1, |l| u32::try_from(l.len() + 1).unwrap_or(1)),
                )
            } else {
                // Insertion before original line `old.start + 1`.
                (u32::try_from(old.start + 1).unwrap_or(1), 1)
            };
            let new_text = if old.end == old.start && !replacement.is_empty() {
                format!("{replacement}\n")
            } else {
                replacement
            };
            edits.push(TextEditHunk {
                range: LineColRange {
                    start_line: u32::try_from(old.start + 1).unwrap_or(1),
                    start_col: 1,
                    end_line,
                    end_col,
                },
                new_text,
            });
        }
        // A line diff can pair alike lines wrongly, and keeping only the
        // hunks in the range can then split a deletion from its insertion.
        // The chosen edits must keep every token and every comment, as
        // whole-file formatting does; when they do not, the whole file is
        // formatted instead.
        let patched = apply_line_col_edits(&cst.lossless_text, &edits);
        if verify_token_stream_equivalence(&cst.lossless_text, &patched).is_err()
            || comments(&cst.lossless_text) != comments(&patched)
        {
            return Ok(vec![whole_document_edit(
                &cst.lossless_text,
                full.formatted_text,
            )]);
        }
        Ok(edits)
    }
}

/// The comments of `source` in order, without the space around each line.
fn comments(source: &str) -> Vec<String> {
    let (tokens, _) = nitpick_syntax::lex(source);
    tokens
        .iter()
        .filter(|t| t.text.starts_with("//") || t.text.starts_with("/*"))
        .map(|t| t.text.lines().map(str::trim).collect::<Vec<_>>().join("\n"))
        .collect()
}

/// Applies `edits` (1-based lines, 1-based byte columns, in the coordinates
/// of `source`) to `source`, as an editor would.
fn apply_line_col_edits(source: &str, edits: &[TextEditHunk]) -> String {
    let offset = |line: u32, col: u32| {
        let mut start = 0usize;
        for (n, text) in source.split('\n').enumerate() {
            if n + 1 == line as usize {
                return start + (col.max(1) as usize - 1).min(text.len());
            }
            start += text.len() + 1;
        }
        source.len()
    };
    let mut spans: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            (
                offset(e.range.start_line, e.range.start_col),
                offset(e.range.end_line, e.range.end_col),
                e.new_text.as_str(),
            )
        })
        .collect();
    spans.sort_by_key(|span| std::cmp::Reverse(span.0));
    let mut out = source.to_owned();
    for (start, end, text) in spans {
        if start <= end && end <= out.len() {
            out.replace_range(start..end, text);
        }
    }
    out
}

/// One edit that replaces all of `source` with `formatted`.
fn whole_document_edit(source: &str, formatted: String) -> TextEditHunk {
    let last = source.split('\n').count();
    let last_len = source.rsplit('\n').next().map_or(0, str::len);
    TextEditHunk {
        range: LineColRange {
            start_line: 1,
            start_col: 1,
            end_line: u32::try_from(last).unwrap_or(u32::MAX),
            end_col: u32::try_from(last_len + 1).unwrap_or(u32::MAX),
        },
        new_text: formatted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_testkit::load_golden_fixtures;
    use std::time::Instant;

    fn default_cfg() -> FormatConfig {
        FormatConfig {
            format_on_save: true,
            max_width: 100,
            indent_spaces: 4,
        }
    }

    fn apply_edits(source: &str, edits: &[TextEditHunk]) -> String {
        apply_line_col_edits(source, edits)
    }

    #[test]
    fn format_range_survives_line_splits_above_the_range() -> ProtoResult<()> {
        use nitpick_proto::ports::{FormatterPort, SyntaxEnginePort};
        let fmt = NitpickFormatter::new();
        let cfg = default_cfg();
        // Line 4 formats into three lines; indexing formatted lines by the
        // original numbering used to truncate the closing braces away.
        let src = "mod:t;\nfunc:main = int32() {\n    if (true) {\n        exit 0i32; }};\n";
        let engine = nitpick_syntax::SyntaxEngine::new();
        let cst = engine.parse_cst(src);
        let edits = fmt.format_range(
            &cst,
            LineColRange {
                start_line: 4,
                start_col: 1,
                end_line: 4,
                end_col: 30,
            },
            &cfg,
        )?;
        assert_eq!(
            apply_edits(src, &edits),
            fmt.format_source(src, &cfg)?.formatted_text,
            "range edits must reproduce the full format on the touched lines"
        );
        // A range the formatter leaves alone gets no edits, even though
        // lines below it change count.
        let edits = fmt.format_range(
            &cst,
            LineColRange {
                start_line: 1,
                start_col: 1,
                end_line: 2,
                end_col: 30,
            },
            &cfg,
        )?;
        assert!(
            edits.is_empty(),
            "untouched range must stay empty: {edits:?}"
        );
        Ok(())
    }

    /// Two lines that are alike after formatting can pair up wrongly in a
    /// line diff, and a range then keeps a deletion without the insertion it
    /// belongs with. Whatever the range, the edits must keep every token.
    #[test]
    fn format_range_never_drops_or_repeats_a_statement() -> ProtoResult<()> {
        use nitpick_proto::ports::{FormatterPort, SyntaxEnginePort};
        let fmt = NitpickFormatter::new();
        let cfg = default_cfg();
        let src = "func:f = NIL() {\nint32:a=1i32;\n    x += 1i32;\n    x+=1i32;\n};\n";
        let cst = nitpick_syntax::SyntaxEngine::new().parse_cst(src);
        for line in 1..=5u32 {
            let edits = fmt.format_range(
                &cst,
                LineColRange {
                    start_line: line,
                    start_col: 1,
                    end_line: line,
                    end_col: 40,
                },
                &cfg,
            )?;
            let patched = apply_edits(src, &edits);
            assert!(
                verify_token_stream_equivalence(src, &patched).is_ok(),
                "range on line {line} changed the program:\n{patched}"
            );
        }
        Ok(())
    }

    /// Comments are not tokens of the program, so they need a check of their
    /// own: two alike comments can pair up wrongly as two statements can.
    #[test]
    fn format_range_never_drops_or_repeats_a_comment() -> ProtoResult<()> {
        use nitpick_proto::ports::{FormatterPort, SyntaxEnginePort};
        let fmt = NitpickFormatter::new();
        let cfg = default_cfg();
        for (src, comment) in [
            (
                "func:f = NIL() {\n    int32:a = 1i32;\n  //step\n    //step\n};\n",
                "//step",
            ),
            (
                "func:f = NIL() {\n    int32:a = 1i32;\n  /* step */\n    /* step */\n};\n",
                "/* step */",
            ),
        ] {
            let cst = nitpick_syntax::SyntaxEngine::new().parse_cst(src);
            for line in 1..=5u32 {
                let edits = fmt.format_range(
                    &cst,
                    LineColRange {
                        start_line: line,
                        start_col: 1,
                        end_line: line,
                        end_col: 40,
                    },
                    &cfg,
                )?;
                let patched = apply_edits(src, &edits);
                assert_eq!(
                    patched.matches(comment).count(),
                    2,
                    "range on line {line} changed the comments:\n{patched}"
                );
            }
        }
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
                let start = Instant::now();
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
        let source = "func:f = NIL() {\n    if (a) {\n    } else {\n    if (b) {\n        pass NIL;\n    }}\n};\n";
        let expected = "func:f = NIL() {\n    if (a) {\n    } else {\n        if (b) {\n            pass NIL;\n        }\n    }\n};\n";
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
}
