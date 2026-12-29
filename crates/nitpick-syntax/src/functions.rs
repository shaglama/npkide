//! The functions a file declares, wherever they stand: at the top level, in
//! an inline module, or in the body of an `impl` or a `trait`.

use crate::syntax_kind::{SyntaxKind, SyntaxNode};

/// A function declaration.
#[derive(Debug, Clone)]
pub struct Function {
    /// `main`, `inner.twice`, `Box<int32>.get` or `Box<int32>:Show.text`, as
    /// the compiler names it after the file.
    pub name: String,
    pub node: SyntaxNode,
}

/// Every function of a file that is at the top level or has a body, in source
/// order. The signatures of a `trait` or an `extern` block are not functions.
pub fn functions(file: &SyntaxNode) -> Vec<Function> {
    let mut found = Vec::new();
    collect(file, "", &mut found);
    found
}

fn collect(parent: &SyntaxNode, prefix: &str, found: &mut Vec<Function>) {
    for node in parent.children() {
        let Some((keyword, name)) = declared(&node) else {
            continue;
        };
        let body = node.children().find(|c| c.kind() == SyntaxKind::Block);
        let name = format!("{prefix}{name}");
        if keyword != "func" {
            if let Some(body) = body {
                collect(&body, &format!("{name}."), found);
            }
        } else if body.is_some() || prefix.is_empty() {
            found.push(Function { name, node });
        }
    }
}

/// The keyword and the name of a declaration that is, or can hold, a function.
fn declared(node: &SyntaxNode) -> Option<(String, String)> {
    let end = node.text_range().end();
    let mut tokens = std::iter::successors(node.first_token(), |t| t.next_token())
        .take_while(|t| t.text_range().start() < end)
        .filter(|t| !t.kind().is_trivia());
    let keyword = loop {
        let token = tokens.next()?;
        match token.kind() {
            // `#[…]` stands in front of a declaration.
            SyntaxKind::Hash => {
                let mut depth = 0usize;
                for t in tokens.by_ref() {
                    match t.kind() {
                        SyntaxKind::LBracket => depth += 1,
                        SyntaxKind::RBracket => depth = depth.saturating_sub(1),
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                }
            }
            SyntaxKind::Keyword if matches!(token.text(), "func" | "mod" | "impl" | "trait") => {
                break token.text().to_owned();
            }
            SyntaxKind::Keyword => {}
            _ => return None,
        }
    };
    if tokens.next()?.kind() != SyntaxKind::Colon {
        return None;
    }
    if keyword != "impl" {
        let name = tokens.next()?;
        let is_name = matches!(name.kind(), SyntaxKind::Ident | SyntaxKind::Keyword);
        return is_name.then(|| (keyword, name.text().to_owned()));
    }
    // `impl:<T: Show>:Box<T>:Show = {`: the type and the trait, without the
    // parameters in front.
    let header: Vec<_> = tokens
        .take_while(|t| !matches!(t.kind(), SyntaxKind::Eq | SyntaxKind::LBrace))
        .collect();
    let mut depth = 0usize;
    let mut from = 0;
    if header.first()?.kind() == SyntaxKind::LAngle {
        for (i, t) in header.iter().enumerate() {
            match t.kind() {
                SyntaxKind::LAngle => depth += 1,
                SyntaxKind::RAngle => depth = depth.saturating_sub(1),
                SyntaxKind::Shr => depth = depth.saturating_sub(2),
                SyntaxKind::Colon if depth == 0 => {
                    from = i + 1;
                    break;
                }
                _ => {}
            }
        }
    }
    let name: String = header.get(from..)?.iter().map(|t| t.text()).collect();
    (!name.is_empty()).then_some((keyword, name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_syntax_tree;

    #[test]
    fn finds_functions_in_modules_impls_and_traits() {
        let source = r#"mod:shapes;
func:main = int32(cstring[]:argv) { exit 0i32; };
pub trait:Show = {
    func:text = string(Self->:self) never fails;
    func:line = string(Self->:self) never fails { pass self.text(); };
};
#[inline(always)]
pub func:area = int32(int32:w) never fails { pass w; };
impl:Box<int32> = {
    pub func:get = int32(Self->:self) never fails { pass self.value; };
};
impl:<T: Show>:Map<string, T>:Show = {
    func:text = string(Self->:self) never fails { pass "func:not_one = int32() {}"; };
};
pub mod:inner = {
    func:twice = int32(int32:a) never fails { pass a +% a; };
    mod:deep = { func:thrice = int32(int32:a) never fails { pass a; }; };
};
extern:"libc" = { func:getpid = int32(); };
struct:Holder = { int32:func_count; };
"#;
        let names: Vec<_> = functions(&parse_syntax_tree(source))
            .into_iter()
            .map(|f| f.name)
            .collect();
        assert_eq!(
            names,
            [
                "main",
                "Show.line",
                "area",
                "Box<int32>.get",
                "Map<string,T>:Show.text",
                "inner.twice",
                "inner.deep.thrice",
            ]
        );
    }

    #[test]
    fn reads_unfinished_files() {
        for source in [
            "",
            "func",
            "func:",
            "impl:",
            "impl:<T",
            "impl:Box = {",
            "#[",
            "mod:a = { func:",
        ] {
            assert!(functions(&parse_syntax_tree(source)).is_empty(), "{source}");
        }
        let open = functions(&parse_syntax_tree(
            "impl:Box = {\n    func:get = int32() { pass 1i32;",
        ));
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].name, "Box.get");
    }
}
