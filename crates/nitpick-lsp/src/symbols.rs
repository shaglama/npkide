//! Names a Nitpick source declares, read from its tokens. This is what
//! go-to-definition, completion and hover on user symbols work from. It is a
//! lexical index, not name resolution: it knows where `total` is declared, not
//! which of two `total`s a use refers to beyond "the nearest one above".

use lsp_types::{Position, Range, SymbolKind};
use nitpick_syntax::{lex, LexToken, SyntaxKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclKind {
    Func,
    Struct,
    Enum,
    Trait,
    Error,
    Rules,
    Module,
    /// A parameter, local, constant or field: `Type:name`.
    Binding,
}

impl DeclKind {
    /// Items can be reached from anywhere in the file; bindings have scope.
    pub fn is_item(self) -> bool {
        self != Self::Binding
    }

    pub(super) fn symbol_kind(self) -> SymbolKind {
        match self {
            Self::Func => SymbolKind::FUNCTION,
            Self::Struct => SymbolKind::STRUCT,
            Self::Enum => SymbolKind::ENUM,
            Self::Trait => SymbolKind::INTERFACE,
            Self::Error | Self::Rules => SymbolKind::CONSTANT,
            Self::Module => SymbolKind::MODULE,
            Self::Binding => SymbolKind::VARIABLE,
        }
    }

    /// The LSP `CompletionItemKind` number for this kind of name.
    pub fn completion_kind(self) -> u32 {
        match self {
            Self::Func => 3,
            Self::Struct => 22,
            Self::Enum => 13,
            Self::Trait => 8,
            Self::Error => 20,
            Self::Rules => 21,
            Self::Module => 9,
            Self::Binding => 6,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    pub name: String,
    pub kind: DeclKind,
    /// Byte range of the name itself.
    pub start: usize,
    pub end: usize,
    /// The lexer already counts UTF-16 columns as required by LSP.
    pub range: Range,
}

fn is_name(tok: &LexToken<'_>) -> bool {
    matches!(tok.kind, SyntaxKind::Ident | SyntaxKind::Keyword)
}

fn offset(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

/// Every declaration in `source`, in source order.
pub fn declarations(source: &str) -> Vec<Declaration> {
    let (tokens, _) = lex(source);
    let code: Vec<usize> = (0..tokens.len())
        .filter(|&i| !tokens[i].kind.is_trivia())
        .collect();
    let mut found = Vec::new();
    let mut push = |tok: &LexToken<'_>, kind| {
        found.push(Declaration {
            name: tok.text.to_owned(),
            kind,
            start: offset(tok.start),
            end: offset(tok.end),
            range: Range::new(
                Position::new(tok.line - 1, tok.col - 1),
                Position::new(
                    tok.line - 1,
                    tok.col - 1 + tok.text.encode_utf16().count() as u32,
                ),
            ),
        });
    };

    for (pos, &i) in code.iter().enumerate() {
        let tok = &tokens[i];
        if tok.kind != SyntaxKind::Colon {
            continue;
        }
        let (Some(&before), Some(&after)) = (
            pos.checked_sub(1).and_then(|p| code.get(p)),
            code.get(pos + 1),
        ) else {
            continue;
        };
        let (head, name) = (&tokens[before], &tokens[after]);
        if !is_name(name) {
            continue;
        }
        // `func:main`, `struct:Point`, `error:EBoom`, `mod:app`, ...
        let item = match (head.kind, head.text) {
            (SyntaxKind::Keyword, "func") => Some(DeclKind::Func),
            (SyntaxKind::Keyword, "struct") => Some(DeclKind::Struct),
            (SyntaxKind::Keyword, "enum") => Some(DeclKind::Enum),
            (SyntaxKind::Keyword, "trait") => Some(DeclKind::Trait),
            (SyntaxKind::Keyword, "error") => Some(DeclKind::Error),
            (SyntaxKind::Keyword, "mod") => Some(DeclKind::Module),
            _ => None,
        };
        if let Some(kind) = item {
            push(name, kind);
            continue;
        }
        if matches!(head.text, "impl" | "use" | "extern") {
            continue;
        }
        // A declaration is written flush, `Type:name`; a literal's field has a
        // space, `name: value`. The token after the name settles the rest.
        let flush = tokens[i + 1..].first().is_some_and(|t| !t.kind.is_trivia())
            && i.checked_sub(1)
                .is_some_and(|p| !tokens[p].kind.is_trivia());
        let type_end = is_name(head)
            || matches!(
                head.kind,
                SyntaxKind::RAngle
                    | SyntaxKind::Shr
                    | SyntaxKind::RBracket
                    | SyntaxKind::FatPtr
                    | SyntaxKind::Question
                    | SyntaxKind::RParen
            );
        let follows = code.get(pos + 2).map(|&n| &tokens[n]);
        let ends_declaration = follows.is_none_or(|n| {
            matches!(
                n.kind,
                SyntaxKind::Eq
                    | SyntaxKind::Semi
                    | SyntaxKind::Comma
                    | SyntaxKind::RParen
                    | SyntaxKind::LBrace
            ) || (n.kind == SyntaxKind::Keyword && n.text == "in")
        });
        if !(type_end && ends_declaration && name.kind == SyntaxKind::Ident) {
            continue;
        }
        // `Rules<int32>:r_duty = { ... }` names a rule set, not a variable.
        let is_rules = head.kind == SyntaxKind::RAngle
            && code[..pos]
                .iter()
                .rev()
                .map(|&p| &tokens[p])
                .take_while(|t| !matches!(t.kind, SyntaxKind::Semi | SyntaxKind::RBrace))
                .any(|t| t.text == "Rules");
        if is_rules {
            push(name, DeclKind::Rules);
        } else if flush {
            push(name, DeclKind::Binding);
        }
    }
    found
}

/// The declaration a use of `name` at byte `at` most likely refers to: an item
/// of that name anywhere in the file, else the nearest binding above the use,
/// else the first binding below it.
pub fn resolve<'a>(decls: &'a [Declaration], name: &str, at: usize) -> Vec<&'a Declaration> {
    let named: Vec<&Declaration> = decls.iter().filter(|d| d.name == name).collect();
    // The cursor may be on a declaration already.
    if let Some(here) = named.iter().find(|d| d.start <= at && at <= d.end) {
        return vec![here];
    }
    let items: Vec<&Declaration> = named.iter().copied().filter(|d| d.kind.is_item()).collect();
    let binding = named
        .iter()
        .copied()
        .rfind(|d| !d.kind.is_item() && d.start <= at)
        .or_else(|| named.iter().copied().find(|d| !d.kind.is_item()));
    match binding {
        // A local shadows an item of the same name only when it is declared above.
        Some(b) if b.start <= at || items.is_empty() => vec![b],
        _ => items,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "mod:app;\nerror:EBoom;\nRules<int32>:r_pct = { $ >= 0i32, $ <= 100i32 };\nstruct:Point = { int32:x; int32:y; };\nfunc:scale = int32(int32:value, Point->:p) {\n    int32:total = value * 2i32;\n    Point:q = Point{ x: total, y: value };\n    for (int64:i in 0i64...4i64) { total = total + 1i32; }\n    pass total;\n};\n";

    #[test]
    fn finds_items_and_bindings_but_not_literal_fields() {
        let decls = declarations(SOURCE);
        let listed: Vec<(&str, DeclKind)> =
            decls.iter().map(|d| (d.name.as_str(), d.kind)).collect();
        assert_eq!(
            listed,
            [
                ("app", DeclKind::Module),
                ("EBoom", DeclKind::Error),
                ("r_pct", DeclKind::Rules),
                ("Point", DeclKind::Struct),
                ("x", DeclKind::Binding),
                ("y", DeclKind::Binding),
                ("scale", DeclKind::Func),
                ("value", DeclKind::Binding),
                ("p", DeclKind::Binding),
                ("total", DeclKind::Binding),
                ("q", DeclKind::Binding),
                ("i", DeclKind::Binding),
            ]
        );
        let total = decls
            .iter()
            .find(|d| d.name == "total")
            .map(|d| &SOURCE[d.start..d.end]);
        assert_eq!(total, Some("total"));
    }

    #[test]
    fn handles_spaced_rules_and_utf16_columns() {
        let decls = declarations("/* 🌎 */ Rules<int32> : bounded = { $ >= 0i32 };");
        assert_eq!(decls.len(), 1);
        assert_eq!(decls[0].kind, DeclKind::Rules);
        assert_eq!(decls[0].range.start, Position::new(0, 24));
        assert_eq!(decls[0].range.end, Position::new(0, 31));
    }

    #[test]
    fn resolves_to_the_item_or_the_nearest_binding_above() {
        let decls = declarations(SOURCE);
        let use_of_total = SOURCE.rfind("pass total").map_or(0, |p| p + 5);
        let hit = resolve(&decls, "total", use_of_total);
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].kind, DeclKind::Binding);
        assert!(hit[0].start < use_of_total);

        let use_of_point = SOURCE.find("Point->").unwrap_or(0);
        assert_eq!(
            resolve(&decls, "Point", use_of_point)[0].kind,
            DeclKind::Struct
        );
        assert!(resolve(&decls, "missing", 0).is_empty());
    }
}
