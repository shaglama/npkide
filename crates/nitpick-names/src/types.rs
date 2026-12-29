//! Types as they are written, read just far enough to know which declaration
//! a member belongs to.

use nitpick_syntax::{tokens_with_code, SyntaxKind, TokenAt};

/// A type as written in front of a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    /// `int32`, `Point`, `shapes.Point`, `Box<int32>`: the last word of the
    /// path, the token it is written at, and the arguments.
    Named {
        name: String,
        token: usize,
        args: Vec<Type>,
    },
    /// `T->` or `T?`: a member is looked up in what it holds.
    Wrapped(Box<Type>),
    /// `T[]` or `T[4]`.
    Array(Box<Type>),
    /// `func int32(int64)`, with its result.
    Function(Box<Type>),
    /// Something a member cannot be looked up in, such as `2i32` in
    /// `Mutex<Config, 2i32>`.
    Other,
}

impl Type {
    /// The type a pointer or an optional leads to.
    pub fn head(&self) -> &Type {
        let mut at = self;
        while let Type::Wrapped(inner) = at {
            at = inner;
        }
        at
    }
}

/// The tokens of a file, with the `>>` that closes two lists of type arguments
/// as two `>`.
pub(crate) fn tokens(source: &str) -> Vec<TokenAt<'_>> {
    let mut out = Vec::new();
    for t in tokens_with_code(source) {
        if t.kind == SyntaxKind::Shr {
            for start in [t.start, t.start + 1] {
                out.push(TokenAt {
                    kind: SyntaxKind::RAngle,
                    text: ">",
                    start,
                    end: start + 1,
                });
            }
        } else {
            out.push(t);
        }
    }
    out
}

/// Words that can stand in front of a type and are not part of it.
const TYPE_MODIFIERS: &[&str] = &[
    "wild", "wildx", "stack", "fixed", "thread", "sealed", "hidden", "nodrop", "comptime", "pub",
    "prot", "move",
];

/// The index of the token that closes the bracket at `open`, or `None` when
/// nothing before `limit` does.
pub(crate) fn matching(tokens: &[TokenAt<'_>], open: usize, limit: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, t) in tokens.iter().enumerate().take(limit).skip(open) {
        match t.kind {
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => depth += 1,
            SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The token that closes the `<` at `open`.
pub(crate) fn matching_angle(tokens: &[TokenAt<'_>], open: usize, limit: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while i < limit {
        match tokens[i].kind {
            SyntaxKind::LAngle => depth += 1,
            SyntaxKind::RAngle => depth = depth.saturating_sub(1),
            SyntaxKind::LParen | SyntaxKind::LBracket => i = matching(tokens, i, limit)?,
            // No type argument holds one of these.
            SyntaxKind::Semi | SyntaxKind::LBrace | SyntaxKind::RBrace | SyntaxKind::Eq => {
                return None
            }
            _ => {}
        }
        if depth == 0 {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// How many types one type may have inside each other. The compiler refuses
/// more than 64 lists of type arguments in each other.
const MAX_DEPTH: usize = 100;

/// Reads the type at `from`. Returns it with the index of the first token
/// after it, or `None` when what stands there is not a type.
pub(crate) fn type_at(tokens: &[TokenAt<'_>], from: usize, limit: usize) -> Option<(Type, usize)> {
    type_within(tokens, from, limit, MAX_DEPTH)
}

/// [`type_at`] with at most `depth` types inside each other.
fn type_within(
    tokens: &[TokenAt<'_>],
    from: usize,
    limit: usize,
    depth: usize,
) -> Option<(Type, usize)> {
    let mut depth = depth.checked_sub(1)?;
    let mut at = from;
    let get = |i: usize| (i < limit).then(|| tokens.get(i)).flatten();
    loop {
        let t = get(at)?;
        if t.kind != SyntaxKind::Keyword {
            break;
        }
        if t.text == "limit" && get(at + 1).is_some_and(|n| n.kind == SyntaxKind::LAngle) {
            at = matching_angle(tokens, at + 1, limit)? + 1;
        } else if TYPE_MODIFIERS.contains(&t.text)
            // `prot:p` is a value of the type `prot`.
            && get(at + 1).is_some_and(|n| {
                matches!(n.kind, SyntaxKind::Ident | SyntaxKind::Keyword)
                    || (n.kind == SyntaxKind::LParen && t.text != "prot")
            })
        {
            at += 1;
        } else {
            break;
        }
    }
    let first = get(at)?;
    let mut ty = match (first.kind, first.text) {
        (SyntaxKind::Keyword, "func") => {
            let (result, after) = type_within(tokens, at + 1, limit, depth)?;
            if get(after)?.kind != SyntaxKind::LParen {
                return None;
            }
            at = matching(tokens, after, limit)? + 1;
            if get(at).is_some_and(|t| t.text == "never")
                && get(at + 1).is_some_and(|t| t.text == "fails")
            {
                at += 2;
            }
            Type::Function(Box::new(result))
        }
        // `(dyn Speaks)[2]`
        (SyntaxKind::LParen, _) => {
            let (inner, after) = type_within(tokens, at + 1, limit, depth)?;
            if get(after)?.kind != SyntaxKind::RParen {
                return None;
            }
            at = after + 1;
            inner
        }
        (SyntaxKind::Keyword, "dyn") => {
            let (trait_named, mut after) = type_within(tokens, at + 1, limit, depth)?;
            while get(after).is_some_and(|t| t.kind == SyntaxKind::Amp) {
                after = type_within(tokens, after + 1, limit, depth)?.1;
            }
            at = after;
            trait_named
        }
        (SyntaxKind::Ident, _) | (SyntaxKind::Keyword, "Self") => {
            let mut token = at;
            while get(token + 1).is_some_and(|t| t.kind == SyntaxKind::Dot)
                && get(token + 2).is_some_and(|t| t.kind == SyntaxKind::Ident)
            {
                token += 2;
            }
            at = token + 1;
            named(tokens, token, &mut at, limit, depth)?
        }
        (SyntaxKind::Keyword, word) if is_type_word(word) => {
            let token = at;
            at += 1;
            named(tokens, token, &mut at, limit, depth)?
        }
        _ => return None,
    };
    while let Some(t) = get(at) {
        (ty, at) = match t.kind {
            SyntaxKind::FatPtr | SyntaxKind::Question => (Type::Wrapped(Box::new(ty)), at + 1),
            SyntaxKind::LBracket => (Type::Array(Box::new(ty)), matching(tokens, at, limit)? + 1),
            _ => break,
        };
        depth = depth.checked_sub(1)?;
    }
    Some((ty, at))
}

/// The types in the `<…>` or `(…)` between `open` and `close`.
pub(crate) fn types_between(tokens: &[TokenAt<'_>], open: usize, close: usize) -> Vec<Type> {
    types_within(tokens, open, close, MAX_DEPTH)
}

fn types_within(tokens: &[TokenAt<'_>], open: usize, close: usize, depth: usize) -> Vec<Type> {
    let mut types = Vec::new();
    let mut from = open + 1;
    while from < close {
        let end = next_comma(tokens, from, close);
        types.push(type_within(tokens, from, end, depth).map_or(Type::Other, |(ty, _)| ty));
        from = end + 1;
    }
    types
}

fn named(
    tokens: &[TokenAt<'_>],
    token: usize,
    at: &mut usize,
    limit: usize,
    depth: usize,
) -> Option<Type> {
    let mut args = Vec::new();
    if *at < limit && tokens[*at].kind == SyntaxKind::LAngle {
        let close = matching_angle(tokens, *at, limit)?;
        args = types_within(tokens, *at, close, depth);
        *at = close + 1;
    }
    Some(Type::Named {
        name: tokens[token].text.to_owned(),
        token,
        args,
    })
}

/// The next `,` outside every bracket, or `limit`.
pub(crate) fn next_comma(tokens: &[TokenAt<'_>], from: usize, limit: usize) -> usize {
    let mut angles = 0usize;
    let mut i = from;
    while i < limit {
        match tokens[i].kind {
            SyntaxKind::Comma if angles == 0 => return i,
            SyntaxKind::LAngle => angles += 1,
            SyntaxKind::RAngle => angles = angles.saturating_sub(1),
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => {
                i = matching(tokens, i, limit).unwrap_or(limit);
            }
            _ => {}
        }
        i += 1;
    }
    limit
}

/// Keywords that name a type. The rest of the keywords start a statement, a
/// declaration or an operator, which no type does.
fn is_type_word(word: &str) -> bool {
    use nitpick_syntax::{keyword_category, KeywordCategory as Category};
    match word {
        "Self" | "any" | "arena" | "shared_arena" | "atomic" | "NIL" | "Mutex" | "RwLock"
        | "Guard" | "RGuard" | "Barrier" | "Channel" | "CondVar" | "Future" | "prot" => true,
        _ => keyword_category(word) == Some(Category::BuiltinType),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The type at the start of `source`, spelled out, and what follows it.
    fn read(source: &str) -> Option<(String, String)> {
        fn spell(ty: &Type) -> String {
            match ty {
                Type::Named { name, args, .. } if args.is_empty() => name.clone(),
                Type::Named { name, args, .. } => {
                    let args: Vec<_> = args.iter().map(spell).collect();
                    format!("{name}<{}>", args.join(","))
                }
                Type::Wrapped(inner) => format!("({})", spell(inner)),
                Type::Array(inner) => format!("[{}]", spell(inner)),
                Type::Function(result) => format!("fn {}", spell(result)),
                Type::Other => "_".to_owned(),
            }
        }
        let tokens = tokens(source);
        let (ty, after) = type_at(&tokens, 0, tokens.len())?;
        let rest = tokens.get(after).map_or("", |t| &source[t.start..]);
        Some((spell(&ty), rest.to_owned()))
    }

    #[test]
    fn reads_every_way_to_write_a_type() {
        for (source, ty, rest) in [
            ("int32:x", "int32", ":x"),
            ("Point->:p", "(Point)", ":p"),
            ("wild int8->:p", "(int8)", ":p"),
            ("limit<r_pct> int32:n", "int32", ":n"),
            ("move Point:p", "Point", ":p"),
            ("Box<int32>:b", "Box<int32>", ":b"),
            ("Handle<Node<int64>>->:h", "(Handle<Node<int64>>)", ":h"),
            (
                "Map<string, List<Point->>>?:m",
                "(Map<string,List<(Point)>>)",
                ":m",
            ),
            ("int32[COUNT + 1i32]:a", "[int32]", ":a"),
            ("Mutex<Point, (COUNT)>:m", "Mutex<Point,COUNT>", ":m"),
            ("Mutex<Point, 2i32>:m", "Mutex<Point,_>", ":m"),
            ("func int32(int32, int64):f", "fn int32", ":f"),
            ("func int32(int32) never fails:f", "fn int32", ":f"),
            ("func NIL()->:f", "(fn NIL)", ":f"),
            ("dyn Drawable & Printable:d", "Drawable", ":d"),
            ("shapes.Point:p", "Point", ":p"),
            ("Self.Item?(Self:self)", "(Item)", "(Self:self)"),
            ("Self:self", "Self", ":self"),
            ("prot:p", "prot", ":p"),
            ("prot(prot:self)", "prot", "(prot:self)"),
            ("(dyn Speaks)[2]:arr", "[Speaks]", ":arr"),
            ("(fixed uint8[]):v", "[uint8]", ":v"),
            ("stack int32[2]:a", "[int32]", ":a"),
            ("Point->[]:a", "[(Point)]", ":a"),
        ] {
            assert_eq!(
                read(source),
                Some((ty.to_owned(), rest.to_owned())),
                "{source}"
            );
        }
    }

    /// A type that no one writes by hand must not exhaust the stack, neither
    /// while it is read nor when it is thrown away.
    #[test]
    fn a_type_can_be_nested_as_deeply_as_it_likes() {
        const DEEP: usize = 50_000;
        for (before, inner, after) in [
            ("Box<", "int32", ">"),
            ("(", "int32", ")"),
            ("func ", "int32", "()"),
            ("dyn ", "Shape", ""),
            ("", "int32", "->"),
            ("", "int32", "[]"),
            ("Box<(func ", "int32", "())>"),
        ] {
            let source = [&before.repeat(DEEP), inner, &after.repeat(DEEP), ":x"].concat();
            let tokens = tokens(&source);
            drop(type_at(&tokens, 0, tokens.len()));
            drop(types_between(&tokens, 0, tokens.len()));
        }
        // What people write is far from the limit.
        let nested = |n: usize| ["Box<".repeat(n), "int32".to_owned(), ">".repeat(n)].concat();
        let (ty, _) = read(&format!("{}:x", nested(20))).unwrap_or_default();
        assert_eq!(ty, nested(20));
    }

    #[test]
    fn what_is_not_a_type_is_not_read_as_one() {
        for source in [
            "",
            "pass x",
            "(a + b)",
            "(a",
            "1i32",
            "func",
            "Box<int32",
            "func int32",
        ] {
            assert_eq!(read(source), None, "{source}");
        }
    }
}
