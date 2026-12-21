use rowan::{GreenNode, GreenNodeBuilder};

use crate::lexer::LexToken;
use crate::syntax_kind::SyntaxKind;

/// Deepest block/`else if` nesting the parser will recurse into. Beyond it,
/// braces are still consumed losslessly but as flat tokens, so opening a
/// pathological file degrades the tree instead of overflowing the stack and
/// taking the language server down with it.
const MAX_NESTING_DEPTH: usize = 128;

/// Infallible lossless parser: every token is emitted in exact input order into a Rowan GreenNode.
pub fn parse_to_green_node(tokens: &[LexToken<'_>]) -> GreenNode {
    let mut p = Parser {
        tokens,
        pos: 0,
        builder: GreenNodeBuilder::new(),
        depth: 0,
    };
    p.parse_source_file();
    p.builder.finish()
}

struct Parser<'a> {
    tokens: &'a [LexToken<'a>],
    pos: usize,
    builder: GreenNodeBuilder<'static>,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn at_end(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn current(&self) -> Option<LexToken<'a>> {
        self.tokens.get(self.pos).copied()
    }

    fn bump(&mut self) {
        if let Some(tok) = self.tokens.get(self.pos) {
            self.builder.token(tok.kind.into(), tok.text);
            self.pos += 1;
        }
    }

    fn bump_trivia(&mut self) {
        while let Some(tok) = self.current() {
            if tok.kind.is_trivia() {
                self.bump();
            } else {
                break;
            }
        }
    }

    fn peek_non_trivia(&self, offset: usize) -> Option<LexToken<'a>> {
        let mut seen = 0;
        let mut idx = self.pos;
        while let Some(tok) = self.tokens.get(idx).copied() {
            if !tok.kind.is_trivia() {
                if seen == offset {
                    return Some(tok);
                }
                seen += 1;
            }
            idx += 1;
        }
        None
    }

    fn parse_source_file(&mut self) {
        self.builder.start_node(SyntaxKind::SourceFile.into());
        while !self.at_end() {
            self.bump_trivia();
            if self.at_end() {
                break;
            }
            let node_kind = self.classify_top_level();
            match node_kind {
                Some(kind) => self.parse_decl(kind),
                None => self.bump(),
            }
        }
        self.builder.finish_node();
    }

    fn classify_top_level(&self) -> Option<SyntaxKind> {
        let mut offset = 0;
        while let Some(tok) = self.peek_non_trivia(offset) {
            // Skip leading `#[...]` attribute groups.
            if tok.kind == SyntaxKind::Hash
                && self
                    .peek_non_trivia(offset + 1)
                    .is_some_and(|t| t.kind == SyntaxKind::LBracket)
            {
                offset += 2;
                let mut depth = 1usize;
                while let Some(inner) = self.peek_non_trivia(offset) {
                    offset += 1;
                    match inner.kind {
                        SyntaxKind::LBracket => depth += 1,
                        SyntaxKind::RBracket => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                continue;
            }
            if tok.kind == SyntaxKind::Keyword {
                match tok.text {
                    "pub" | "prot" | "hidden" | "async" | "inline" | "noinline" | "pure"
                    | "fixed" | "comptime" | "thread" | "sealed" | "opaque" | "nodrop" => {
                        offset += 1;
                        continue;
                    }
                    "mod" => return Some(SyntaxKind::ModDecl),
                    "use" => return Some(SyntaxKind::UseDecl),
                    "error" => return Some(SyntaxKind::ErrorDecl),
                    "Rules" => return Some(SyntaxKind::RulesDecl),
                    "func" => return Some(SyntaxKind::FuncDecl),
                    "struct" => return Some(SyntaxKind::StructDecl),
                    "enum" => return Some(SyntaxKind::EnumDecl),
                    "trait" => return Some(SyntaxKind::TraitDecl),
                    "impl" => return Some(SyntaxKind::ImplDecl),
                    "extern" => return Some(SyntaxKind::ExternDecl),
                    "unit" => return Some(SyntaxKind::UnitDecl),
                    "macro" => return Some(SyntaxKind::MacroDecl),
                    _ => return Some(SyntaxKind::Stmt),
                }
            }
            return Some(SyntaxKind::Stmt);
        }
        None
    }

    fn parse_decl(&mut self, kind: SyntaxKind) {
        self.builder.start_node(kind.into());
        let mut paren_depth: usize = 0;
        while !self.at_end() {
            let Some(tok) = self.current() else {
                break;
            };
            if kind == SyntaxKind::FuncDecl && tok.kind == SyntaxKind::LParen && paren_depth == 0 {
                self.parse_balanced(
                    SyntaxKind::ParamList,
                    SyntaxKind::LParen,
                    SyntaxKind::RParen,
                );
                continue;
            }
            if tok.kind == SyntaxKind::Keyword
                && paren_depth == 0
                && matches!(
                    tok.text,
                    "requires"
                        | "ensures"
                        | "invariant"
                        | "decreases"
                        | "acquires"
                        | "joins"
                        | "never"
                        | "pure"
                        | "unbounded"
                )
            {
                self.parse_contract_clause();
                continue;
            }
            if tok.kind == SyntaxKind::LBrace && paren_depth == 0 {
                self.parse_block();
                // Consume trailing `;` if present after declaration block
                if self
                    .peek_non_trivia(0)
                    .is_some_and(|t| t.kind == SyntaxKind::Semi)
                {
                    self.bump_trivia();
                    self.bump();
                }
                break;
            }
            if tok.kind == SyntaxKind::LParen {
                paren_depth += 1;
            } else if tok.kind == SyntaxKind::RParen {
                paren_depth = paren_depth.saturating_sub(1);
            }
            if tok.kind == SyntaxKind::Semi && paren_depth == 0 {
                self.bump();
                break;
            }
            self.bump();
        }
        self.builder.finish_node();
    }

    fn parse_contract_clause(&mut self) {
        self.builder.start_node(SyntaxKind::ContractClause.into());
        let mut paren_depth: usize = 0;
        // Consume leading contract keyword
        self.bump();
        while !self.at_end() {
            let Some(tok) = self.current() else {
                break;
            };
            if paren_depth == 0 {
                if tok.kind == SyntaxKind::LBrace || tok.kind == SyntaxKind::Semi {
                    break;
                }
                if tok.kind == SyntaxKind::Keyword
                    && matches!(
                        tok.text,
                        "requires"
                            | "ensures"
                            | "invariant"
                            | "decreases"
                            | "acquires"
                            | "joins"
                            | "never"
                            | "pure"
                            | "unbounded"
                    )
                {
                    break;
                }
            }
            if tok.kind == SyntaxKind::LParen {
                paren_depth += 1;
            } else if tok.kind == SyntaxKind::RParen {
                paren_depth = paren_depth.saturating_sub(1);
            }
            self.bump();
        }
        self.builder.finish_node();
    }

    fn parse_balanced(&mut self, node_kind: SyntaxKind, open: SyntaxKind, close: SyntaxKind) {
        self.builder.start_node(node_kind.into());
        let mut depth: usize = 0;
        while !self.at_end() {
            let Some(tok) = self.current() else {
                break;
            };
            if tok.kind == open {
                depth += 1;
            } else if tok.kind == close {
                depth = depth.saturating_sub(1);
                self.bump();
                if depth == 0 {
                    break;
                }
                continue;
            }
            self.bump();
        }
        self.builder.finish_node();
    }

    /// Consumes a `{ … }` span as flat tokens with an explicit counter.
    /// Used past `MAX_NESTING_DEPTH`, where recursing would overflow.
    fn bump_balanced_braces(&mut self) {
        let mut depth: usize = 0;
        while !self.at_end() {
            let Some(tok) = self.current() else { break };
            if tok.kind == SyntaxKind::LBrace {
                depth += 1;
                self.bump();
            } else if tok.kind == SyntaxKind::RBrace {
                self.bump();
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            } else {
                self.bump();
            }
        }
    }

    fn parse_block(&mut self) {
        self.builder.start_node(SyntaxKind::Block.into());
        if self.depth >= MAX_NESTING_DEPTH {
            self.bump_balanced_braces();
            self.builder.finish_node();
            return;
        }
        self.depth += 1;
        if self.current().is_some_and(|t| t.kind == SyntaxKind::LBrace) {
            self.bump();
        }
        while !self.at_end() {
            self.bump_trivia();
            let Some(tok) = self.current() else {
                break;
            };
            if tok.kind == SyntaxKind::RBrace {
                self.bump();
                break;
            }
            if tok.kind == SyntaxKind::Keyword {
                match tok.text {
                    "pick" => self.parse_pick_stmt(),
                    "while" | "when" | "for" | "loop" | "till" => self.parse_loop_stmt(),
                    "if" => self.parse_if_stmt(),
                    "defer" => self.parse_defer_stmt(),
                    _ => self.parse_stmt(),
                }
            } else if tok.kind == SyntaxKind::Ident
                && self
                    .peek_non_trivia(1)
                    .is_some_and(|t| t.kind == SyntaxKind::Colon)
                && self.peek_non_trivia(2).is_some_and(|t| {
                    t.kind == SyntaxKind::Keyword
                        && matches!(t.text, "while" | "when" | "for" | "loop" | "till")
                })
            {
                self.parse_loop_stmt();
            } else if tok.kind == SyntaxKind::LBrace {
                self.parse_block();
            } else {
                self.parse_stmt();
            }
        }
        self.depth -= 1;
        self.builder.finish_node();
    }

    fn parse_pick_stmt(&mut self) {
        self.builder.start_node(SyntaxKind::PickStmt.into());
        self.bump(); // `pick`
        while !self.at_end() {
            let Some(tok) = self.current() else {
                break;
            };
            if tok.kind == SyntaxKind::LBrace {
                self.bump();
                while !self.at_end() {
                    self.bump_trivia();
                    let Some(inner) = self.current() else {
                        break;
                    };
                    if inner.kind == SyntaxKind::RBrace {
                        self.bump();
                        break;
                    }
                    self.parse_pick_arm();
                }
                break;
            }
            self.bump();
        }
        self.builder.finish_node();
    }

    fn parse_pick_arm(&mut self) {
        self.builder.start_node(SyntaxKind::PickArm.into());
        let mut paren_depth: usize = 0;
        while !self.at_end() {
            let Some(tok) = self.current() else {
                break;
            };
            if tok.kind == SyntaxKind::LParen {
                paren_depth += 1;
                self.bump();
            } else if tok.kind == SyntaxKind::RParen {
                paren_depth = paren_depth.saturating_sub(1);
                self.bump();
            } else if tok.kind == SyntaxKind::LBrace && paren_depth == 0 {
                self.parse_block();
                if self
                    .peek_non_trivia(0)
                    .is_some_and(|t| t.kind == SyntaxKind::Comma)
                {
                    self.bump_trivia();
                    self.bump();
                }
                break;
            } else if tok.kind == SyntaxKind::RBrace && paren_depth == 0 {
                break;
            } else {
                self.bump();
            }
        }
        self.builder.finish_node();
    }

    fn parse_loop_stmt(&mut self) {
        self.builder.start_node(SyntaxKind::LoopStmt.into());
        let mut paren_depth: usize = 0;
        while !self.at_end() {
            let Some(tok) = self.current() else {
                break;
            };
            if tok.kind == SyntaxKind::LParen {
                paren_depth += 1;
                self.bump();
            } else if tok.kind == SyntaxKind::RParen {
                paren_depth = paren_depth.saturating_sub(1);
                self.bump();
            } else if tok.kind == SyntaxKind::LBrace && paren_depth == 0 {
                self.parse_block();
                // Handle optional `then { ... }` and `end { ... }` clauses on `when` loops.
                while self.peek_non_trivia(0).is_some_and(|t| {
                    t.kind == SyntaxKind::Keyword && matches!(t.text, "then" | "end")
                }) {
                    self.bump_trivia();
                    self.bump();
                    self.bump_trivia();
                    if self.current().is_some_and(|t| t.kind == SyntaxKind::LBrace) {
                        self.parse_block();
                    }
                }
                break;
            } else if tok.kind == SyntaxKind::Semi && paren_depth == 0 {
                self.bump();
                break;
            } else {
                self.bump();
            }
        }
        self.builder.finish_node();
    }

    fn parse_if_stmt(&mut self) {
        self.builder.start_node(SyntaxKind::IfStmt.into());
        if self.depth >= MAX_NESTING_DEPTH {
            // A bottomless `else if` chain: bump through this `if` header and
            // its block flatly, then stop. Any trailing `else` is re-read by
            // the enclosing block as ordinary tokens; lossless either way.
            let mut paren_depth: usize = 0;
            while !self.at_end() {
                let Some(tok) = self.current() else { break };
                if tok.kind == SyntaxKind::LBrace && paren_depth == 0 {
                    self.bump_balanced_braces();
                    break;
                }
                if tok.kind == SyntaxKind::LParen {
                    paren_depth += 1;
                } else if tok.kind == SyntaxKind::RParen {
                    paren_depth = paren_depth.saturating_sub(1);
                } else if tok.kind == SyntaxKind::Semi && paren_depth == 0 {
                    self.bump();
                    break;
                }
                self.bump();
            }
            self.builder.finish_node();
            return;
        }
        self.depth += 1;
        let mut paren_depth: usize = 0;
        while !self.at_end() {
            let Some(tok) = self.current() else {
                break;
            };
            if tok.kind == SyntaxKind::LParen {
                paren_depth += 1;
                self.bump();
            } else if tok.kind == SyntaxKind::RParen {
                paren_depth = paren_depth.saturating_sub(1);
                self.bump();
            } else if tok.kind == SyntaxKind::LBrace && paren_depth == 0 {
                self.parse_block();
                if self
                    .peek_non_trivia(0)
                    .is_some_and(|t| t.kind == SyntaxKind::Keyword && t.text == "else")
                {
                    self.bump_trivia();
                    self.bump(); // `else`
                    self.bump_trivia();
                    if self
                        .current()
                        .is_some_and(|t| t.kind == SyntaxKind::Keyword && t.text == "if")
                    {
                        self.parse_if_stmt();
                    } else if self.current().is_some_and(|t| t.kind == SyntaxKind::LBrace) {
                        self.parse_block();
                    }
                }
                break;
            } else if tok.kind == SyntaxKind::Semi && paren_depth == 0 {
                self.bump();
                break;
            } else {
                self.bump();
            }
        }
        self.depth -= 1;
        self.builder.finish_node();
    }

    fn parse_defer_stmt(&mut self) {
        self.builder.start_node(SyntaxKind::DeferStmt.into());
        self.bump(); // `defer`
        self.bump_trivia();
        if self.current().is_some_and(|t| t.kind == SyntaxKind::LBrace) {
            self.parse_block();
        } else {
            self.parse_stmt();
        }
        self.builder.finish_node();
    }

    fn parse_stmt(&mut self) {
        self.builder.start_node(SyntaxKind::Stmt.into());
        let mut paren_depth: usize = 0;
        while !self.at_end() {
            let Some(tok) = self.current() else {
                break;
            };
            if tok.kind == SyntaxKind::RBrace && paren_depth == 0 {
                break;
            }
            if tok.kind == SyntaxKind::LBrace && paren_depth == 0 {
                self.parse_block();
                break;
            }
            if tok.kind == SyntaxKind::LParen {
                paren_depth += 1;
            } else if tok.kind == SyntaxKind::RParen {
                paren_depth = paren_depth.saturating_sub(1);
            }
            if tok.kind == SyntaxKind::Semi && paren_depth == 0 {
                self.bump();
                break;
            }
            self.bump();
        }
        self.builder.finish_node();
    }
}
