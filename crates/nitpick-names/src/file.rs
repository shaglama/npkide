//! One file's names: what it declares, where each declaration can be used,
//! what it imports, and every other place a name is written.
//!
//! This follows the compiler's own resolver: a block, a loop, a `pick` arm and
//! a function are scopes; a local can be used from the statement after its
//! declaration on; an inline module sees nothing of the file around it.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use nitpick_syntax::{string_value, SyntaxKind, TokenAt};

use crate::types::{matching, matching_angle, next_comma, tokens, type_at, types_between, Type};

/// Bytes of a file.
pub type Span = Range<usize>;

/// How deep blocks are followed. A real file is nowhere near it, and a
/// hostile one must not run the reader off the stack.
const MAX_DEPTH: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeclKind {
    /// `mod:name = { … }`, `mod:name;` or the `name` of `use "…" as name;`.
    Module,
    Function,
    Struct,
    Enum,
    Variant,
    Trait,
    Impl,
    Error,
    Rules,
    Unit,
    Macro,
    Extern,
    AssocType,
    Field,
    /// A binding at the top of a file or an inline module.
    Global,
    Parameter,
    TypeParameter,
    Local,
    /// `outer:` in front of a loop, `one:` in front of a `pick` arm.
    Label,
}

impl DeclKind {
    /// Whether the name lives inside one function.
    pub fn is_local(self) -> bool {
        matches!(
            self,
            Self::Parameter | Self::TypeParameter | Self::Local | Self::Label
        )
    }

    /// Whether the name is reached through a value or a type, after a dot.
    pub fn is_member(self) -> bool {
        matches!(self, Self::Variant | Self::Field | Self::AssocType)
    }
}

#[derive(Debug, Clone)]
pub struct Decl {
    pub name: String,
    pub kind: DeclKind,
    pub is_pub: bool,
    /// Where the name is written.
    pub name_span: Span,
    /// The whole declaration, attributes and modifiers included.
    pub span: Span,
    /// The declaration without its body: what to show as its signature.
    pub header: Span,
    /// The type in front of the name, or a function's result.
    pub ty: Option<Type>,
    pub scope: usize,
    /// The first byte at which a use can mean this declaration.
    pub visible_from: usize,
    /// The struct of a field, the enum of a variant, the `impl`, `trait` or
    /// module of a function.
    pub parent: Option<usize>,
    /// A function's parameter list, with its parentheses.
    pub params: Option<Span>,
    /// The trait of an `impl:Type:Trait`, or what a type parameter is bound to
    /// and the traits a trait extends.
    pub traits: Vec<Type>,
    /// What a variant carries, in order.
    pub payload: Vec<Type>,
    /// What a name in a pattern stands for.
    pub binding: Option<Binding>,
}

/// A name declared by a `pick` pattern has no type of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    /// `x` in `(Point { x, y })`, with the token of `Point`. It is also the
    /// field's name.
    Field(usize),
    /// `why` in `(Net.Disconnect(code, why))`.
    Payload {
        /// The token of `Disconnect`.
        variant: usize,
        /// The place of `why` in the list.
        place: usize,
        /// The last token of what is picked from.
        picked: usize,
    },
}

impl Decl {
    pub fn binds_field(&self) -> bool {
        matches!(self.binding, Some(Binding::Field(_)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    /// A file or an inline module.
    Module,
    /// The braces of a struct, enum, trait or `impl`.
    Members,
    Function,
    Block,
}

#[derive(Debug, Clone)]
pub struct Scope {
    pub kind: ScopeKind,
    pub span: Span,
    pub parent: Option<usize>,
    /// The declaration this is the body of.
    pub owner: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    /// A name on its own.
    Plain,
    /// A name on its own in a type, the size of an array included. It never
    /// means a local or a parameter.
    Type,
    /// The struct in front of the braces of `Point{ x: 1i32 }` or of the
    /// pattern `(Point { x })`. It is one of the module's, whatever the
    /// function around it calls by the same name.
    Struct,
    /// After a dot: a field, a method, a variant or a module's name.
    Member,
    /// `x` in `Point{ x: 1i32 }` or in the pattern `(Point { x })`; the token
    /// of the struct's name.
    FieldOf(usize),
    /// `name` in `#name(…)`.
    Macro,
    /// The name a `pick` pattern starts with, which may be a variant of what
    /// is picked from; the last token of that.
    Pattern(usize),
    /// `p` in the `#caller(p)` of a macro, which is a name where the macro is
    /// used, or a name nested too deep to follow.
    Unclear,
    /// After `break`, `continue` or `fall`.
    Label,
    /// A name in the braces of a `use`; the import it belongs to.
    Imported(usize),
}

#[derive(Debug, Clone)]
pub struct Use {
    pub span: Span,
    pub token: usize,
    pub scope: usize,
    pub role: Role,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// `use "./shapes.npk"…`: the path as written.
    File(String),
    /// `use core.math…`: the module's path.
    Module(Vec<String>),
    /// A later `mod:shapes;`, which loads `shapes.npk` or `shapes/mod.npk`.
    Sibling(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    /// `.*`
    All,
    /// `.name` or `.{a, b}`
    Names(Vec<String>),
    /// `as name`, or the name of a `mod:name;`: the declaration it makes.
    Whole(usize),
}

#[derive(Debug, Clone)]
pub struct Import {
    pub source: Source,
    pub taken: Taken,
    pub is_pub: bool,
    pub scope: usize,
    pub span: Span,
    /// Where the path or the module's name is written.
    pub source_span: Span,
}

/// What one file declares, imports and mentions.
#[derive(Debug, Clone, Default)]
pub struct FileNames {
    pub source: String,
    /// The name in the file's `mod:name;` header, and where it is written.
    pub header: Option<(String, Span)>,
    /// In the order they are written. The first scope is the file's.
    pub decls: Vec<Decl>,
    pub scopes: Vec<Scope>,
    pub uses: Vec<Use>,
    pub imports: Vec<Import>,
    /// There are many of these, so each is kept small.
    tokens: Vec<(SyntaxKind, Range<u32>)>,
    /// The type behind each `=>` and `=>!`, by the operator's token.
    casts: BTreeMap<usize, Type>,
    /// The types in `list_init::<Point>(…)`, by the function's token.
    type_arguments: BTreeMap<usize, Vec<Type>>,
    /// The first and the last token of each statement that starts with a name
    /// and ends with a call.
    bare_calls: Vec<(usize, usize)>,
    by_name: HashMap<String, Vec<usize>>,
}

impl FileNames {
    pub fn read(source: impl Into<String>) -> Self {
        let source = source.into();
        let tokens = tokens(&source);
        let mut reader = Reader {
            tokens: &tokens,
            at: 0,
            depth: 0,
            scope: 0,
            parent: None,
            after_attributes: 0,
            derived: Vec::new(),
            out: FileNames::default(),
        };
        reader.file(source.len());
        let mut out = reader.out;
        let short = |at: usize| u32::try_from(at).unwrap_or(u32::MAX);
        out.tokens = tokens
            .iter()
            .map(|t| (t.kind, short(t.start)..short(t.end)))
            .collect();
        out.uses.sort_by_key(|u| u.span.start);
        out.source = source;
        for (i, decl) in out.decls.iter().enumerate() {
            out.by_name.entry(decl.name.clone()).or_default().push(i);
        }
        out
    }

    /// The declarations of one name, in the order they are written.
    pub fn named(&self, name: &str) -> &[usize] {
        self.by_name.get(name).map_or(&[], Vec::as_slice)
    }

    /// The type a cast gives, by the token of its operator.
    pub(crate) fn cast(&self, operator: usize) -> Option<&Type> {
        self.casts.get(&operator)
    }

    pub(crate) fn bare_calls(&self) -> &[(usize, usize)] {
        &self.bare_calls
    }

    pub(crate) fn type_arguments(&self, function: usize) -> Option<&[Type]> {
        self.type_arguments.get(&function).map(Vec::as_slice)
    }

    pub fn text(&self, span: &Span) -> &str {
        self.source.get(span.clone()).unwrap_or_default()
    }

    pub(crate) fn token(&self, i: usize) -> Option<(SyntaxKind, &str)> {
        let (kind, span) = self.tokens.get(i)?;
        Some((*kind, self.text(&(span.start as usize..span.end as usize))))
    }

    pub(crate) fn token_start(&self, i: usize) -> usize {
        self.tokens
            .get(i)
            .map_or(self.source.len(), |t| t.1.start as usize)
    }

    pub(crate) fn token_end(&self, i: usize) -> usize {
        self.tokens
            .get(i)
            .map_or(self.source.len(), |t| t.1.end as usize)
    }

    pub(crate) fn tokens_before(&self, offset: usize) -> usize {
        self.tokens
            .partition_point(|t| (t.1.start as usize) < offset)
    }

    /// The name written at `offset`, whether it is used or declared there.
    pub fn name_at(&self, offset: usize) -> Option<Span> {
        match self.use_at(offset) {
            Some(used) => Some(self.uses[used].span.clone()),
            None => Some(self.decls[self.decl_at(offset)?].name_span.clone()),
        }
    }

    /// Whether what stands at `span` is given a value there: by its
    /// declaration or an assignment.
    pub(crate) fn is_written(&self, span: &Span) -> bool {
        let behind = self.tokens_before(span.end);
        matches!(
            self.token(behind),
            Some((
                SyntaxKind::Eq
                    | SyntaxKind::PlusEq
                    | SyntaxKind::MinusEq
                    | SyntaxKind::StarEq
                    | SyntaxKind::SlashEq
                    | SyntaxKind::PercentEq
                    | SyntaxKind::AmpEq
                    | SyntaxKind::PipeEq
                    | SyntaxKind::CaretEq
                    | SyntaxKind::ShlEq
                    | SyntaxKind::ShrEq
                    | SyntaxKind::PlusWrapEq
                    | SyntaxKind::MinusWrapEq
                    | SyntaxKind::StarWrapEq,
                _
            ))
        ) || self.decls.iter().any(|d| d.name_span == *span)
    }

    /// The labels that a `break`, `continue` or `fall` at `offset` can name.
    pub(crate) fn labels_at(&self, offset: usize) -> Vec<usize> {
        let mut found = Vec::new();
        let mut next = Some(self.scope_at(offset));
        while let Some(index) = next {
            let labels = (0..self.decls.len())
                .filter(|&i| self.decls[i].kind == DeclKind::Label && self.decls[i].scope == index);
            found.extend(labels);
            next = self.scopes[index].parent;
        }
        found
    }

    /// The scope of the inline module around `offset`, or 0 for the file's.
    pub(crate) fn module_at(&self, offset: usize) -> usize {
        self.module_of(self.scope_at(offset))
    }

    /// Whether this is the type that a trait gives when an `impl` does not.
    pub(crate) fn is_default(&self, decl: usize) -> bool {
        let of = |i: usize| self.decls.get(i).map(|d| (d.kind, d.parent));
        matches!(of(decl), Some((DeclKind::AssocType, Some(parent)))
            if of(parent).is_some_and(|(kind, _)| kind == DeclKind::Trait))
    }

    /// The scope of the module that `scope` is in.
    pub(crate) fn module_of(&self, mut scope: usize) -> usize {
        while let Some(at) = self.scopes.get(scope) {
            match at.parent {
                Some(parent) if at.kind != ScopeKind::Module => scope = parent,
                _ => break,
            }
        }
        scope
    }

    /// The parts between the commas of a list in brackets.
    pub(crate) fn arguments(&self, list: &Span) -> Vec<Span> {
        let mut found = Vec::new();
        let mut depth = 0usize;
        let mut from = None;
        let first = self.tokens_before(list.start);
        for i in first..self.tokens_before(list.end) {
            let Some((kind, _)) = self.token(i) else {
                break;
            };
            match kind {
                SyntaxKind::LParen
                | SyntaxKind::LBracket
                | SyntaxKind::LBrace
                | SyntaxKind::LAngle => depth += 1,
                SyntaxKind::RParen
                | SyntaxKind::RBracket
                | SyntaxKind::RBrace
                | SyntaxKind::RAngle => depth = depth.saturating_sub(1),
                _ => {}
            }
            let ends = depth == 0 || (depth == 1 && kind == SyntaxKind::Comma);
            if ends {
                found.extend(from.take().map(|from| from..self.token_start(i)));
            } else if from.is_none() && i > first {
                from = Some(self.token_start(i));
            }
        }
        found
    }

    /// Where one more name goes into the braces of the import at `span`, and
    /// how it is written there: behind the last name, in the way of the list.
    pub(crate) fn one_more_in(&self, span: &Span, name: &str) -> Option<(usize, String)> {
        let inside = self.tokens_before(span.start)..self.tokens_before(span.end);
        let close = inside.rev().find(|&i| self.is(i, SyntaxKind::RBrace))?;
        let last = close.checked_sub(1)?;
        let end = self.token_end(last);
        if self.is(last, SyntaxKind::LBrace) {
            return Some((end, name.to_owned()));
        }
        let comma = self.is(last, SyntaxKind::Comma);
        let start = self.token_start(last - usize::from(comma));
        let line = self.source[..start].rfind('\n').map_or(0, |at| at + 1);
        let before = &self.source[line..start];
        let space = match before.trim().is_empty() && line > span.start {
            true if self.source[..line].ends_with("\r\n") => format!("\r\n{before}"),
            true => format!("\n{before}"),
            false => " ".to_owned(),
        };
        let text = match comma {
            true => format!("{space}{name},"),
            false => format!(",{space}{name}"),
        };
        Some((end, text))
    }

    fn is(&self, i: usize, kind: SyntaxKind) -> bool {
        self.token(i).is_some_and(|(k, _)| k == kind)
    }

    /// The name used at `offset`, which may also be right behind it.
    pub fn use_at(&self, offset: usize) -> Option<usize> {
        let i = self.uses.partition_point(|u| u.span.end < offset);
        self.uses[i..]
            .iter()
            .take(2)
            .position(|u| u.span.start <= offset && offset <= u.span.end)
            .map(|found| i + found)
    }

    /// The scope in which a name on its own is looked for first.
    pub(crate) fn looked_up_from(&self, used: &Use) -> usize {
        match used.role {
            Role::Struct => self.module_of(used.scope),
            _ => used.scope,
        }
    }

    /// The use whose name is the token `token`.
    pub(crate) fn use_of_token(&self, token: usize) -> Option<&Use> {
        let start = self.token_start(token);
        let i = self.uses.partition_point(|u| u.span.start < start);
        self.uses.get(i).filter(|u| u.token == token)
    }

    /// Whether a declaration stands directly in the body of a macro, and so
    /// becomes one of the module, struct or `impl` that uses the macro.
    pub(crate) fn is_emitted(&self, decl: usize) -> bool {
        self.decls
            .get(decl)
            .and_then(|d| self.scopes.get(d.scope)?.parent)
            .and_then(|body| self.scopes.get(body)?.owner)
            .is_some_and(|owner| self.decls[owner].kind == DeclKind::Macro)
    }

    /// The macro that a use of one means. It is known in its own module only.
    pub(crate) fn macro_of(&self, used: &Use) -> Option<usize> {
        if used.role != Role::Macro {
            return None;
        }
        let module = self.module_of(used.scope);
        self.named(self.text(&used.span))
            .iter()
            .copied()
            .find(|&i| {
                let decl = &self.decls[i];
                decl.kind == DeclKind::Macro && self.module_of(decl.scope) == module
            })
    }

    /// The parameter `name` of the macro that writes the module `scope`. What
    /// the macro is given takes its place in there too.
    pub(crate) fn given(&self, scope: usize, name: &str) -> Option<usize> {
        let around = |&i: &usize| self.scopes[i].parent;
        let of_macro = std::iter::successors(around(&scope), around).find(|&i| {
            let owner = self.scopes[i].owner;
            owner.is_some_and(|o| self.decls[o].kind == DeclKind::Macro)
        })?;
        let mut named = self.named(name).iter().copied();
        named.find(|&i| self.decls[i].scope == of_macro)
    }

    /// The scope of what a macro writes.
    pub(crate) fn body_of_macro(&self, decl: usize) -> Option<usize> {
        let inner = self.scopes.iter().position(|s| s.owner == Some(decl))?;
        self.scopes.iter().position(|s| s.parent == Some(inner))
    }

    /// The declaration whose name is written at `offset`.
    pub fn decl_at(&self, offset: usize) -> Option<usize> {
        self.decls
            .iter()
            .position(|d| d.name_span.start <= offset && offset <= d.name_span.end)
    }

    /// The innermost scope around `offset`.
    pub fn scope_at(&self, offset: usize) -> usize {
        self.scopes
            .iter()
            .enumerate()
            .filter(|(_, s)| s.span.start <= offset && offset <= s.span.end)
            .min_by_key(|(_, s)| s.span.len())
            .map_or(0, |(i, _)| i)
    }

    /// The declarations written directly inside another, in order.
    pub fn members(&self, parent: usize) -> impl Iterator<Item = usize> + '_ {
        self.decls
            .iter()
            .enumerate()
            .filter(move |(_, d)| d.parent == Some(parent))
            .map(|(i, _)| i)
    }

    /// The declaration's header on one line, at most 200 characters.
    pub fn signature(&self, decl: usize) -> String {
        let Some(decl) = self.decls.get(decl) else {
            return String::new();
        };
        let words: Vec<&str> = self.text(&decl.header).split_whitespace().collect();
        let line = words.join(" ");
        let line = line.trim_end_matches(';').trim_end();
        let mut short: String = line.chars().take(200).collect();
        if short.len() < line.len() {
            short.push('…');
        }
        short
    }

    /// The comment written right above a declaration, without its slashes.
    pub fn comment_above(&self, decl: usize) -> Option<String> {
        let start = self.decls.get(decl)?.span.start;
        let above = &self.source[..start];
        // Only a comment on the lines directly above belongs to it.
        let line_start = above.rfind('\n').map_or(0, |i| i + 1);
        if !above[line_start..].trim().is_empty() {
            return None;
        }
        let mut lines: Vec<&str> = above[..line_start]
            .lines()
            .rev()
            .map(str::trim)
            .take_while(|line| line.starts_with("//"))
            .map(|line| line.trim_start_matches('/').trim_end())
            .map(|line| line.strip_prefix(' ').unwrap_or(line))
            .collect();
        lines.reverse();
        while lines.first().is_some_and(|l| l.trim().is_empty()) {
            lines.remove(0);
        }
        let text = lines.join("\n");
        (!text.trim().is_empty()).then_some(text)
    }
}

struct Reader<'a> {
    tokens: &'a [TokenAt<'a>],
    at: usize,
    depth: usize,
    scope: usize,
    /// The declaration whose braces are being read.
    parent: Option<usize>,
    /// The token behind the last `#[…]`.
    after_attributes: usize,
    /// The traits in the last `#[derive(…)]`, for the next declaration.
    derived: Vec<Type>,
    out: FileNames,
}

/// Words that can stand in front of a declaration.
const MODIFIERS: &[&str] = &[
    "pub", "prot", "hidden", "sealed", "async", "inline", "noinline", "pure", "comptime", "thread",
    "opaque", "nodrop", "fixed",
];

/// Words that start a declaration, and so make a macro's body one of them.
const DECLARING: &[&str] = &[
    "pub", "func", "struct", "enum", "trait", "impl", "macro", "Rules", "assoc", "extern",
    "opaque", "error", "unit", "use",
];

/// Words after a function's parameters or a loop's head, up to its body.
const LOOP_WORDS: &[&str] = &["while", "when", "for", "loop", "till"];

impl<'a> Reader<'a> {
    fn get(&self, i: usize) -> Option<&'a TokenAt<'a>> {
        self.tokens.get(i)
    }

    fn is(&self, i: usize, kind: SyntaxKind) -> bool {
        self.get(i).is_some_and(|t| t.kind == kind)
    }

    fn word(&self, i: usize) -> &'a str {
        self.get(i)
            .filter(|t| t.kind == SyntaxKind::Keyword)
            .map_or("", |t| t.text)
    }

    fn is_name(&self, i: usize) -> bool {
        self.is(i, SyntaxKind::Ident)
    }

    fn start(&self, i: usize) -> usize {
        self.get(i).map_or_else(|| self.end(i), |t| t.start)
    }

    /// The end of the token before `i`.
    fn end(&self, i: usize) -> usize {
        i.checked_sub(1)
            .and_then(|i| self.tokens.get(i.min(self.tokens.len().saturating_sub(1))))
            .map_or(0, |t| t.end)
    }

    fn open_scope(&mut self, kind: ScopeKind, start: usize, owner: Option<usize>) -> usize {
        self.out.scopes.push(Scope {
            kind,
            span: start..start,
            parent: Some(self.scope),
            owner,
        });
        self.scope = self.out.scopes.len() - 1;
        self.scope
    }

    /// The `)` that closes the bracket at `open`, or the place where the list
    /// must have ended when it is not closed yet.
    fn list_end(&self, open: usize) -> usize {
        let mut depth = 0usize;
        for (i, token) in self.tokens.iter().enumerate().skip(open) {
            match token.kind {
                SyntaxKind::LParen | SyntaxKind::LBracket => depth += 1,
                SyntaxKind::RParen | SyntaxKind::RBracket => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return i;
                    }
                }
                SyntaxKind::Semi | SyntaxKind::LBrace | SyntaxKind::RBrace => return i,
                _ => {}
            }
        }
        self.tokens.len()
    }

    /// Goes on behind a list that ends at `close`.
    fn after_list(&mut self, close: usize) {
        self.at = close + usize::from(self.is(close, SyntaxKind::RParen));
    }

    /// Ends the current scope behind the last token read.
    fn close_scope(&mut self) {
        let end = self.end(self.at);
        let scope = &mut self.out.scopes[self.scope];
        scope.span.end = end.max(scope.span.start);
        self.scope = scope.parent.unwrap_or(0);
    }

    fn declare(&mut self, name: usize, kind: DeclKind, from: usize, is_pub: bool) -> usize {
        let (text, name_span) = self
            .get(name)
            .map_or(("", 0..0), |t| (t.text, t.start..t.end));
        let header = self.start(from.max(self.after_attributes).min(name));
        self.out.decls.push(Decl {
            name: text.to_owned(),
            kind,
            is_pub,
            span: self.start(from)..name_span.end,
            header: header..name_span.end,
            visible_from: 0,
            name_span,
            ty: None,
            scope: self.scope,
            parent: self.parent,
            params: None,
            traits: Vec::new(),
            payload: Vec::new(),
            binding: None,
        });
        self.out.decls.len() - 1
    }

    /// Ends a declaration, and its header when it has no body, behind the
    /// last token read.
    fn finish(&mut self, decl: usize, header_end: Option<usize>) {
        let end = self.end(self.at);
        let decl = &mut self.out.decls[decl];
        decl.span.end = end.max(decl.name_span.end);
        decl.header.end = header_end.unwrap_or(decl.span.end).max(decl.name_span.end);
    }

    fn used(&mut self, token: usize, role: Role) {
        if let Some(t) = self.get(token) {
            self.out.uses.push(Use {
                span: t.start..t.end,
                token,
                scope: self.scope,
                role,
            });
        }
    }

    /// Records the names in a type. The rule in a `limit<…>` in front of one is
    /// looked up like a value.
    fn types(&mut self, range: Range<usize>) {
        let mut rule = range.start;
        for i in range.clone() {
            if self.word(i) == "limit" && self.is(i + 1, SyntaxKind::LAngle) {
                rule = matching_angle(self.tokens, i + 1, range.end).unwrap_or(i);
            }
            let role = if i < rule { Role::Plain } else { Role::Type };
            self.name_as(i, role);
        }
    }

    /// Records the names in a type that is read where the declaration around it
    /// stands: the declaration's own type parameters are not known there.
    fn types_outside(&mut self, range: Range<usize>) {
        let inside = self.scope;
        self.scope = self.out.module_of(inside);
        self.types(range);
        self.scope = inside;
    }

    fn name(&mut self, i: usize) {
        self.name_as(i, Role::Plain);
    }

    fn name_as(&mut self, i: usize, alone: Role) {
        if !self.is_name(i) || self.get(i).is_some_and(|t| t.text == "_") {
            return;
        }
        let before = i.checked_sub(1).and_then(|p| self.get(p)).map(|t| t.kind);
        self.used(
            i,
            match before {
                Some(SyntaxKind::Dot | SyntaxKind::QuestionDot) => Role::Member,
                Some(SyntaxKind::Hash) => Role::Macro,
                _ => alone,
            },
        );
    }

    /// Goes on at `end` over what is nested too deep to follow.
    fn too_deep(&mut self, end: usize) {
        while self.at < end {
            if self.is_name(self.at) {
                self.used(self.at, Role::Unclear);
            }
            self.at += 1;
        }
    }

    fn file(&mut self, len: usize) {
        self.out.scopes.push(Scope {
            kind: ScopeKind::Module,
            span: 0..len,
            parent: None,
            owner: None,
        });
        // The first `mod:name;` says which file this is.
        if self.word(0) == "mod" && self.is(1, SyntaxKind::Colon) && self.is(3, SyntaxKind::Semi) {
            if let Some(name) = self.get(2) {
                self.out.header = Some((name.text.to_owned(), name.start..name.end));
            }
            self.at = 4;
        }
        self.items();
        // An unbalanced `}` ends the list early; read on behind it.
        while self.at < self.tokens.len() {
            self.at += 1;
            self.items();
        }
    }

    /// Declarations up to a `}` or the end of the file.
    fn items(&mut self) {
        while self.at < self.tokens.len() && !self.is(self.at, SyntaxKind::RBrace) {
            let before = self.at;
            self.item();
            if self.at == before {
                self.at += 1;
            }
        }
    }

    /// Skips `#[…]`, noting the names in it.
    fn attributes(&mut self) {
        while self.is(self.at, SyntaxKind::Hash) && self.is(self.at + 1, SyntaxKind::LBracket) {
            let end = matching(self.tokens, self.at + 1, self.tokens.len())
                .unwrap_or(self.tokens.len().saturating_sub(1));
            self.types(self.at + 2..end);
            if self.get(self.at + 2).is_some_and(|t| t.text == "derive") {
                self.derived = types_between(self.tokens, self.at + 3, end.saturating_sub(1));
            }
            self.at = end + 1;
            self.after_attributes = self.at;
        }
    }

    fn item(&mut self) {
        let from = self.at;
        self.derived.clear();
        self.attributes();
        let mut is_pub = false;
        while MODIFIERS.contains(&self.word(self.at))
            // `prot:p` is a binding of the type `prot`.
            && !self.is(self.at + 1, SyntaxKind::Colon)
        {
            is_pub |= self.word(self.at) == "pub";
            self.at += 1;
        }
        let colon = self.is(self.at + 1, SyntaxKind::Colon);
        let named = colon && self.get(self.at + 2).is_some_and(|t| is_word(t.kind));
        match self.word(self.at) {
            "use" => self.import(from, is_pub),
            "mod" if named => self.module(from, is_pub),
            "func" if named => self.function(from, is_pub),
            "struct" if named => self.type_with_members(from, is_pub, DeclKind::Struct),
            "enum" if named => self.type_with_members(from, is_pub, DeclKind::Enum),
            "trait" if named => self.type_with_members(from, is_pub, DeclKind::Trait),
            "impl" if colon => self.implementation(from),
            "extern" if colon => self.external(from, is_pub),
            "macro" if named => self.macro_decl(from, is_pub),
            // An error can be named wherever its file is imported.
            "error" if named => self.simple(from, true, DeclKind::Error, self.at + 2),
            "unit" if named => self.simple(from, is_pub, DeclKind::Unit, self.at + 2),
            "assoc" if named => self.simple(from, is_pub, DeclKind::AssocType, self.at + 2),
            "Rules" => self.rules(from, is_pub),
            _ => {
                let kind = match self.out.scopes[self.scope].kind {
                    ScopeKind::Members => DeclKind::Field,
                    _ => DeclKind::Global,
                };
                if self.binding(from, is_pub, kind).is_none() {
                    self.expression();
                    self.skip(SyntaxKind::Semi);
                }
            }
        }
    }

    fn skip(&mut self, kind: SyntaxKind) -> bool {
        let there = self.is(self.at, kind);
        self.at += usize::from(there);
        there
    }

    /// `error:Name;`, `unit:Name = …;`, `assoc:Name = …;`
    fn simple(&mut self, from: usize, is_pub: bool, kind: DeclKind, name: usize) {
        let decl = self.declare(name, kind, from, is_pub);
        self.at = name + 1;
        if kind == DeclKind::AssocType && self.is(self.at, SyntaxKind::Eq) {
            if let Some((ty, after)) = type_at(self.tokens, self.at + 1, self.tokens.len()) {
                self.out.decls[decl].ty = Some(ty);
                // What a trait gives when an `impl` does not.
                if self.out.is_default(decl) {
                    self.types_outside(self.at + 1..after);
                    self.at = after;
                }
            }
        }
        self.expression();
        self.skip(SyntaxKind::Semi);
        self.finish(decl, None);
    }

    /// `Rules<int32>:name = { … };`
    fn rules(&mut self, from: usize, is_pub: bool) {
        let mut at = self.at + 1;
        let subject = type_at(self.tokens, at + 1, self.tokens.len()).map(|(ty, _)| ty);
        if self.is(at, SyntaxKind::LAngle) {
            let Some(close) = matching_angle(self.tokens, at, self.tokens.len()) else {
                self.at = at;
                return;
            };
            self.types(at..close);
            at = close + 1;
        }
        if !self.is(at, SyntaxKind::Colon) || !self.is_name(at + 1) {
            self.at = at;
            return;
        }
        let decl = self.declare(at + 1, DeclKind::Rules, from, is_pub);
        self.out.decls[decl].ty = subject;
        self.at = at + 2;
        self.expression();
        self.skip(SyntaxKind::Semi);
        self.finish(decl, None);
    }

    fn module(&mut self, from: usize, is_pub: bool) {
        let name = self.at + 2;
        let decl = self.declare(name, DeclKind::Module, from, is_pub);
        self.at = name + 1;
        if !self.skip(SyntaxKind::Eq) {
            self.skip(SyntaxKind::Semi);
            self.finish(decl, None);
            let span = self.out.decls[decl].span.clone();
            let name = &self.out.decls[decl];
            let (text, source_span) = (name.name.clone(), name.name_span.clone());
            self.out.imports.push(Import {
                source: Source::Sibling(text),
                taken: Taken::Whole(decl),
                is_pub,
                scope: self.scope,
                span,
                source_span,
            });
            return;
        }
        let header = self.end(self.at - 1);
        self.body(ScopeKind::Module, decl, Self::items);
        self.finish(decl, Some(header));
    }

    /// Reads `{ … }` and a `;` behind it, in a scope of its own.
    fn body(&mut self, kind: ScopeKind, owner: usize, read: fn(&mut Self)) {
        if !self.is(self.at, SyntaxKind::LBrace) {
            return;
        }
        if self.depth >= MAX_DEPTH {
            let close = matching(self.tokens, self.at, self.tokens.len());
            self.too_deep(close.map_or(self.tokens.len(), |close| close + 1));
            return;
        }
        self.depth += 1;
        let start = self.start(self.at);
        self.at += 1;
        let outer = (self.scope, self.parent.replace(owner));
        self.open_scope(kind, start, Some(owner));
        read(self);
        self.skip(SyntaxKind::RBrace);
        self.close_scope();
        (self.scope, self.parent) = outer;
        self.depth -= 1;
        self.skip(SyntaxKind::Semi);
    }

    /// The `<T: Bound, comptime int32:N>` at the current place, declared in
    /// the current scope.
    fn type_parameters(&mut self) {
        if !self.is(self.at, SyntaxKind::LAngle) {
            return;
        }
        let Some(close) = matching_angle(self.tokens, self.at, self.tokens.len()) else {
            return;
        };
        let mut from = self.at + 1;
        while from < close {
            let end = next_comma(self.tokens, from, close);
            if self.is_name(from) {
                let decl = self.declare(from, DeclKind::TypeParameter, from, false);
                let mut at = from + 1;
                while at < end {
                    match type_at(self.tokens, at + 1, end) {
                        Some((bound, after)) => {
                            self.out.decls[decl].traits.push(bound);
                            at = after;
                        }
                        None => break,
                    }
                }
                self.types_outside(from + 1..end);
                self.out.decls[decl].header.end = self.end(end);
            } else if let Some((ty, after)) = type_at(self.tokens, from, end) {
                self.types(from..after);
                if self.is(after, SyntaxKind::Colon) && self.is_name(after + 1) {
                    let decl = self.declare(after + 1, DeclKind::Parameter, from, false);
                    self.out.decls[decl].ty = Some(ty);
                }
            }
            from = end + 1;
        }
        self.at = close + 1;
    }

    fn type_with_members(&mut self, from: usize, is_pub: bool, kind: DeclKind) {
        let name = self.at + 2;
        let decl = self.declare(name, kind, from, is_pub);
        self.out.decls[decl].traits = std::mem::take(&mut self.derived);
        self.at = name + 1;
        let outer = self.scope;
        self.open_scope(ScopeKind::Block, self.start(self.at), Some(decl));
        self.type_parameters();
        if self.skip(SyntaxKind::Eq) {
            // `trait:Ordered = Equatable & Comparable & { … }`
            while let Some((base, after)) = (kind == DeclKind::Trait)
                .then(|| type_at(self.tokens, self.at, self.tokens.len()))
                .flatten()
            {
                self.types_outside(self.at..after);
                self.out.decls[decl].traits.push(base);
                self.at = after;
                if !self.skip(SyntaxKind::Amp) {
                    break;
                }
            }
        }
        let header = self.end(self.at.saturating_sub(1).max(name + 1));
        let read = if kind == DeclKind::Enum {
            Self::variants
        } else {
            Self::items
        };
        self.body(ScopeKind::Members, decl, read);
        self.skip(SyntaxKind::Semi);
        self.close_scope();
        self.scope = outer;
        self.finish(decl, Some(header));
    }

    /// `Red; Retry = 3i32; Disconnect(int32, string);`
    fn variants(&mut self) {
        while self.at < self.tokens.len() && !self.is(self.at, SyntaxKind::RBrace) {
            self.attributes();
            let from = self.at;
            if self.is_name(self.at) {
                let decl = self.declare(self.at, DeclKind::Variant, from, true);
                self.at += 1;
                if self.is(self.at, SyntaxKind::LParen) {
                    let close = self.list_end(self.at);
                    self.types(self.at..close);
                    self.out.decls[decl].payload = types_between(self.tokens, self.at, close);
                    self.out.decls[decl].params = Some(self.start(self.at)..self.end(close + 1));
                    self.after_list(close);
                }
                while self.at < self.tokens.len()
                    && !matches!(
                        self.tokens[self.at].kind,
                        SyntaxKind::Semi | SyntaxKind::Comma | SyntaxKind::RBrace
                    )
                {
                    self.name(self.at);
                    self.at += 1;
                }
                self.finish(decl, None);
            }
            if !self.is(self.at, SyntaxKind::RBrace) {
                self.at += 1;
            }
        }
    }

    /// `impl:Point = {`, `impl:Point:Show = {`, `impl:<T: Show>:Box<T>:Show = {`
    fn implementation(&mut self, from: usize) {
        let decl = self.declare(self.at, DeclKind::Impl, from, false);
        self.at += 2;
        let outer = self.scope;
        self.open_scope(ScopeKind::Block, self.start(self.at), Some(decl));
        self.type_parameters();
        self.skip(SyntaxKind::Colon);
        let first = self.at;
        let mut last = self.at;
        for part in 0..2 {
            let Some((ty, after)) = type_at(self.tokens, self.at, self.tokens.len()) else {
                break;
            };
            self.types(self.at..after);
            if part == 0 {
                self.out.decls[decl].ty = Some(ty);
            } else {
                self.out.decls[decl].traits.push(ty);
            }
            self.at = after;
            last = after;
            if !self.skip(SyntaxKind::Colon) {
                break;
            }
        }
        if last > first {
            let written = self.start(first)..self.end(last);
            // As written, on one line and without comments: `Pair<A, B>:Ord`.
            let tokens = (first..last).filter_map(|i| self.get(i));
            let name = tokens.fold(String::new(), |mut name, t| {
                name.push_str(t.text);
                if t.kind == SyntaxKind::Comma {
                    name.push(' ');
                }
                name
            });
            let decl = &mut self.out.decls[decl];
            decl.name = name;
            decl.name_span = written;
        }
        self.skip(SyntaxKind::Eq);
        let header = self.end(last);
        self.body(ScopeKind::Members, decl, Self::items);
        self.close_scope();
        self.scope = outer;
        self.finish(decl, Some(header));
    }

    /// `extern:"libc" = { … };`: what it holds is named like the file's own.
    fn external(&mut self, from: usize, is_pub: bool) {
        let decl = self.declare(self.at + 2, DeclKind::Extern, from, is_pub);
        self.out.decls[decl].name = self.out.decls[decl].name.trim_matches('"').to_owned();
        self.at += 3;
        self.skip(SyntaxKind::Eq);
        let header = self.end(self.at - 1);
        if self.skip(SyntaxKind::LBrace) {
            let outer = self.parent.replace(decl);
            self.items();
            self.parent = outer;
            self.skip(SyntaxKind::RBrace);
        }
        self.skip(SyntaxKind::Semi);
        self.finish(decl, Some(header));
    }

    fn macro_decl(&mut self, from: usize, is_pub: bool) {
        let name = self.at + 2;
        let decl = self.declare(name, DeclKind::Macro, from, is_pub);
        self.at = name + 1;
        self.skip(SyntaxKind::Eq);
        let outer = self.scope;
        self.open_scope(ScopeKind::Function, self.start(self.at), Some(decl));
        let mut header = self.end(self.at);
        if self.is(self.at, SyntaxKind::LParen) {
            let close = self.list_end(self.at);
            self.out.decls[decl].params = Some(self.start(self.at)..self.end(close + 1));
            for i in self.at + 1..close {
                if self.is_name(i) {
                    self.declare(i, DeclKind::Parameter, i, false);
                }
            }
            self.after_list(close);
            header = self.end(self.at);
        }
        let holds = self.declares(self.at);
        self.braced(if holds { Self::item } else { Self::statement });
        self.skip(SyntaxKind::Semi);
        self.close_scope();
        self.scope = outer;
        self.finish(decl, Some(header));
    }

    /// Whether a macro's body, which starts at `open`, is made of declarations:
    /// it is when a word that starts one stands between its own braces.
    fn declares(&self, open: usize) -> bool {
        let mut depth = 0usize;
        for t in self.tokens.get(open..).unwrap_or_default() {
            match t.kind {
                SyntaxKind::LBrace => depth += 1,
                SyntaxKind::RBrace if depth <= 1 => return false,
                SyntaxKind::RBrace => depth -= 1,
                SyntaxKind::Keyword if depth == 1 && DECLARING.contains(&t.text) => return true,
                _ => {}
            }
        }
        false
    }

    fn function(&mut self, from: usize, is_pub: bool) {
        let name = self.at + 2;
        let decl = self.declare(name, DeclKind::Function, from, is_pub);
        self.at = name + 1;
        let outer = (self.scope, self.parent.take());
        self.open_scope(ScopeKind::Function, self.start(self.at), Some(decl));
        self.type_parameters();
        self.skip(SyntaxKind::Eq);
        if let Some((result, after)) = type_at(self.tokens, self.at, self.tokens.len()) {
            self.types(self.at..after);
            self.out.decls[decl].ty = Some(result);
            self.at = after;
        }
        if self.is(self.at, SyntaxKind::LParen) {
            let close = self.list_end(self.at);
            self.out.decls[decl].params = Some(self.start(self.at)..self.end(close + 1));
            self.parameters(self.at + 1, close);
            self.after_list(close);
        }
        self.clauses();
        let header = self.end(self.at);
        self.block();
        self.skip(SyntaxKind::Semi);
        self.close_scope();
        (self.scope, self.parent) = outer;
        self.finish(decl, Some(header));
    }

    fn parameters(&mut self, from: usize, close: usize) {
        let mut at = from;
        while at < close {
            let end = next_comma(self.tokens, at, close);
            let first = at;
            if self.is(at, SyntaxKind::DotDotStar) {
                at += 1;
            }
            if let Some((ty, after)) = type_at(self.tokens, at, end) {
                self.types(at..after);
                if self.is(after, SyntaxKind::Colon) {
                    // `int32:_~unused`
                    let name = after + 1 + usize::from(self.is(after + 1, SyntaxKind::DiscardOp));
                    if name < end && self.get(name).is_some_and(|t| is_word(t.kind)) {
                        let decl = self.declare(name, DeclKind::Parameter, first, false);
                        // The rule of an earlier parameter does not know it.
                        self.out.decls[decl].visible_from = self.start(first);
                        self.out.decls[decl].ty = Some(ty);
                        self.out.decls[decl].header.end = self.end(end);
                    }
                    for i in name + 1..end {
                        self.name(i);
                    }
                }
            }
            at = end + 1;
        }
    }

    /// `use "…".*;` and its other forms.
    fn import(&mut self, from: usize, is_pub: bool) {
        self.at += 1;
        let first = self.at;
        let mut source = None;
        if let Some(t) = self
            .get(self.at)
            .filter(|t| t.kind == SyntaxKind::StringLit)
        {
            let written = || t.text.trim_matches('"').to_owned();
            source = Some(Source::File(string_value(t.text).unwrap_or_else(written)));
            self.at += 1;
        }
        // The module's path, and the names taken from it.
        let mut path: Vec<usize> = Vec::new();
        let mut names: Vec<usize> = Vec::new();
        let mut alias = None;
        let mut all = false;
        if source.is_none() && self.is_name(self.at) {
            path.push(self.at);
            self.at += 1;
        }
        let mut source_end = self.end(self.at);
        while self.at < self.tokens.len()
            && !matches!(
                self.tokens[self.at].kind,
                SyntaxKind::Semi | SyntaxKind::RBrace
            )
        {
            if self.skip(SyntaxKind::Dot) {
                if self.skip(SyntaxKind::Star) {
                    all = true;
                } else if self.is(self.at, SyntaxKind::LBrace) {
                    let close = matching(self.tokens, self.at, self.tokens.len())
                        .unwrap_or(self.tokens.len());
                    names.extend((self.at + 1..close).filter(|i| self.is_name(*i)));
                    self.at = (close + 1).min(self.tokens.len());
                } else if self.is_name(self.at) {
                    if source.is_some() {
                        names.push(self.at);
                    } else {
                        path.push(self.at);
                    }
                    self.at += 1;
                }
            } else if self.word(self.at) == "as" && self.is_name(self.at + 1) {
                alias = Some(self.at + 1);
                self.at += 2;
            } else {
                self.at += 1;
            }
            if names.is_empty() && !all && alias.is_none() {
                source_end = self.end(self.at);
            }
        }
        self.skip(SyntaxKind::Semi);
        // `use network.connect;` takes one name from `network`.
        if source.is_none() && !all && alias.is_none() && names.is_empty() && path.len() > 1 {
            names.extend(path.pop());
        }
        let text = |i: &usize| self.get(*i).map_or("", |t| t.text).to_owned();
        let source = source.unwrap_or_else(|| Source::Module(path.iter().map(text).collect()));
        let taken_names: Vec<String> = names.iter().map(text).collect();
        for i in path {
            self.name(i);
        }
        let import = self.out.imports.len();
        for i in names {
            self.used(i, Role::Imported(import));
        }
        let taken = match alias {
            Some(name) => {
                let decl = self.declare(name, DeclKind::Module, from, is_pub);
                self.finish(decl, None);
                Taken::Whole(decl)
            }
            None if all => Taken::All,
            None => Taken::Names(taken_names),
        };
        self.out.imports.push(Import {
            source,
            taken,
            is_pub,
            scope: self.scope,
            span: self.start(from)..self.end(self.at),
            source_span: self.start(first)..source_end,
        });
    }

    /// `Type:name = value;`, when that is what stands here.
    fn binding(&mut self, from: usize, is_pub: bool, kind: DeclKind) -> Option<usize> {
        let (ty, after) = type_at(self.tokens, self.at, self.tokens.len())?;
        if !self.is(after, SyntaxKind::Colon) {
            return None;
        }
        let name = after + 1 + usize::from(self.is(after + 1, SyntaxKind::DiscardOp));
        let ends = |i: usize| {
            self.get(i)
                .is_none_or(|t| matches!(t.kind, SyntaxKind::Eq | SyntaxKind::Semi))
        };
        if !self.is_name(name) || !ends(name + 1) {
            return None;
        }
        self.types(self.at..after);
        let decl = self.declare(name, kind, from, is_pub);
        self.out.decls[decl].ty = Some(ty);
        self.at = name + 1;
        self.expression();
        self.skip(SyntaxKind::Semi);
        self.finish(decl, None);
        if kind == DeclKind::Local {
            self.out.decls[decl].visible_from = self.end(self.at);
        }
        Some(decl)
    }

    /// Reads `{ … }` as statements in a scope of their own.
    fn block(&mut self) {
        self.braced(Self::statement);
    }

    /// Reads what stands in `{ … }` with `each`, in a scope of its own.
    fn braced(&mut self, each: fn(&mut Self)) {
        if !self.is(self.at, SyntaxKind::LBrace) {
            return;
        }
        if self.depth >= MAX_DEPTH {
            let close = matching(self.tokens, self.at, self.tokens.len());
            self.too_deep(close.map_or(self.tokens.len(), |close| close + 1));
            return;
        }
        self.depth += 1;
        self.open_scope(ScopeKind::Block, self.start(self.at), None);
        self.at += 1;
        while self.at < self.tokens.len() && !self.is(self.at, SyntaxKind::RBrace) {
            let before = self.at;
            each(self);
            if self.at == before {
                self.at += 1;
            }
        }
        self.skip(SyntaxKind::RBrace);
        self.close_scope();
        self.depth -= 1;
    }

    fn statement(&mut self) {
        let from = self.at;
        self.attributes();
        // `outer: while (…) { … }`
        if self.is_name(self.at)
            && self.is(self.at + 1, SyntaxKind::Colon)
            && LOOP_WORDS.contains(&self.word(self.at + 2))
        {
            self.declare(self.at, DeclKind::Label, self.at, false);
            self.at += 2;
        }
        match self.word(self.at) {
            "if" => {
                self.at += 1;
                self.parenthesised();
                self.block();
                if self.word(self.at) == "else" {
                    self.at += 1;
                    if self.word(self.at) != "if" {
                        self.block();
                    }
                }
            }
            "while" | "when" | "loop" | "till" => {
                self.at += 1;
                self.parenthesised();
                self.clauses();
                self.block();
                while matches!(self.word(self.at), "then" | "end") {
                    self.at += 1;
                    self.block();
                }
            }
            "for" => self.for_loop(),
            "pick" => self.pick(),
            "defer" => {
                self.at += 1;
                if self.is(self.at, SyntaxKind::LBrace) {
                    self.block();
                }
            }
            "break" | "continue" | "fall" => {
                if self.is_name(self.at + 1) {
                    self.used(self.at + 1, Role::Label);
                    self.at += 1;
                }
                self.at += 1;
                self.skip(SyntaxKind::Semi);
            }
            // What a macro's body can also hold.
            "func" | "struct" | "enum" | "trait" | "impl" | "error" | "mod" | "use" | "macro"
                if self.is(self.at + 1, SyntaxKind::Colon) =>
            {
                self.at = from;
                self.item();
            }
            _ if self.is(self.at, SyntaxKind::LBrace) => self.block(),
            _ => {
                let first = self.at;
                if self.binding(from, false, DeclKind::Local).is_none() {
                    self.expression();
                    let last = self.at.saturating_sub(1);
                    let opens = self.is(first, SyntaxKind::Ident)
                        || self.is(first, SyntaxKind::LParen)
                        || self.word(first) == "Self";
                    if self.skip(SyntaxKind::Semi)
                        && first < last
                        && opens
                        && self.is(last, SyntaxKind::RParen)
                    {
                        self.out.bare_calls.push((first, last));
                    }
                }
            }
        }
    }

    fn parenthesised(&mut self) {
        if self.skip(SyntaxKind::LParen) {
            self.expression();
            self.skip(SyntaxKind::RParen);
        }
    }

    /// `requires …`, `ensures …`, `decreases …` and the like, up to the body.
    fn clauses(&mut self) {
        while let Some(t) = self.get(self.at) {
            match t.kind {
                SyntaxKind::Semi | SyntaxKind::RBrace => break,
                SyntaxKind::LBrace if !self.is_literal(self.at) => break,
                SyntaxKind::LBrace => self.braces(),
                SyntaxKind::LParen | SyntaxKind::LBracket => {
                    self.at += 1;
                    self.expression();
                }
                _ => {
                    self.name(self.at);
                    self.at += 1;
                }
            }
        }
    }

    /// Whether the brace at `open` is that of a value among the clauses, as in
    /// `joins Duration{ ns: 1i64 } { … }`, and not that of the body, which can
    /// start with `Point:p = …;`.
    fn is_literal(&self, open: usize) -> bool {
        let after_name = open.checked_sub(1).is_some_and(|i| self.is_name(i));
        if !(after_name && self.is_name(open + 1) && self.is(open + 2, SyntaxKind::Colon)) {
            return false;
        }
        let mut depth = 0usize;
        for t in &self.tokens[open..] {
            match t.kind {
                SyntaxKind::LBrace | SyntaxKind::LParen | SyntaxKind::LBracket => depth += 1,
                SyntaxKind::RBrace | SyntaxKind::RParen | SyntaxKind::RBracket => {
                    depth -= 1;
                    if depth == 0 {
                        return true;
                    }
                }
                SyntaxKind::Semi if depth == 1 => return false,
                _ => {}
            }
        }
        false
    }

    /// `for (int64:i in 0i64...n) { … }`: `i` is known in the clauses and the
    /// body, not in what is walked.
    fn for_loop(&mut self) {
        self.at += 1;
        self.open_scope(ScopeKind::Block, self.start(self.at), None);
        let mut decl = None;
        if self.skip(SyntaxKind::LParen) {
            let from = self.at;
            if let Some((ty, after)) = type_at(self.tokens, self.at, self.tokens.len()) {
                if self.is(after, SyntaxKind::Colon) && self.is_name(after + 1) {
                    self.types(self.at..after);
                    let it = self.declare(after + 1, DeclKind::Local, from, false);
                    self.out.decls[it].ty = Some(ty);
                    self.at = after + 2;
                    decl = Some(it);
                }
            }
            self.expression();
            self.skip(SyntaxKind::RParen);
        }
        if let Some(decl) = decl {
            let end = self.end(self.at);
            self.out.decls[decl].visible_from = end;
        }
        self.clauses();
        self.block();
        self.close_scope();
    }

    fn pick(&mut self) {
        self.at += 1;
        self.parenthesised();
        // `(move(e))` ends with a `)` of its own.
        let picked = self.at.saturating_sub(2);
        if !self.skip(SyntaxKind::LBrace) {
            return;
        }
        while self.at < self.tokens.len() && !self.is(self.at, SyntaxKind::RBrace) {
            let before = self.at;
            // `one: (1i32) { … }`; `ERR: { … }`
            if self.is(self.at + 1, SyntaxKind::Colon) {
                if self.is_name(self.at) {
                    self.declare(self.at, DeclKind::Label, self.at, false);
                }
                self.at += 2;
            }
            self.open_scope(ScopeKind::Block, self.start(self.at), None);
            if self.is(self.at, SyntaxKind::LParen) {
                self.pattern(picked);
            }
            if self.word(self.at) == "where" {
                self.at += 1;
                self.parenthesised();
            }
            self.block();
            self.close_scope();
            self.skip(SyntaxKind::Comma);
            if self.at == before {
                self.at += 1;
            }
        }
        self.skip(SyntaxKind::RBrace);
    }

    /// `(3i32, 4i32)`, `(Net.Disconnect(code, why))`, `(Som(x))`,
    /// `(Point { x, y })`: the names in the inner brackets are declared here,
    /// the rest are used.
    fn pattern(&mut self, picked: usize) {
        let close = matching(self.tokens, self.at, self.tokens.len()).unwrap_or(self.at);
        let mut i = self.at + 1;
        let mut starts = true;
        while i < close {
            let first = std::mem::replace(&mut starts, self.is(i, SyntaxKind::Comma));
            if !(first && self.is_name(i)) {
                self.name(i);
                i += 1;
                continue;
            }
            self.used(i, Role::Pattern(picked));
            while self.is(i + 1, SyntaxKind::Dot) && self.is_name(i + 2) {
                i += 2;
                self.name(i);
            }
            i += 1;
            let fields = self.is(i, SyntaxKind::LBrace);
            if fields {
                self.names_struct(i - 1);
            }
            if fields || self.is(i, SyntaxKind::LParen) {
                let end = matching(self.tokens, i, close).unwrap_or(close);
                let mut place = 0;
                for j in i + 1..end {
                    place += usize::from(self.is(j, SyntaxKind::Comma));
                    if self.is_name(j) && self.get(j).is_some_and(|t| t.text != "_") {
                        let decl = self.declare(j, DeclKind::Local, j, false);
                        self.out.decls[decl].visible_from = self.end(close);
                        self.out.decls[decl].binding = Some(if fields {
                            Binding::Field(i - 1)
                        } else {
                            Binding::Payload {
                                variant: i - 1,
                                place,
                                picked,
                            }
                        });
                        if fields {
                            self.used(j, Role::FieldOf(i - 1));
                        }
                    }
                }
                i = end + 1;
            }
        }
        self.at = close + 1;
    }

    /// Reads one expression or a list of them, noting the names, up to a `;`
    /// or a bracket that was opened outside. A `;` ends it inside brackets
    /// too: the closing one is still to be typed.
    fn expression(&mut self) {
        while self.expression_up_to_comma() {
            self.at += 1;
        }
    }

    /// Whether a comma ended it.
    fn expression_up_to_comma(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            let end = (self.at..self.tokens.len()).find(|&i| self.is(i, SyntaxKind::Semi));
            self.too_deep(end.unwrap_or(self.tokens.len()));
            return false;
        }
        self.depth += 1;
        while let Some(t) = self.get(self.at) {
            match t.kind {
                SyntaxKind::Semi
                | SyntaxKind::Comma
                | SyntaxKind::RParen
                | SyntaxKind::RBracket
                | SyntaxKind::RBrace => break,
                SyntaxKind::LParen | SyntaxKind::LBracket => {
                    self.at += 1;
                    self.expression();
                    if matches!(
                        self.get(self.at).map(|t| t.kind),
                        Some(SyntaxKind::RParen | SyntaxKind::RBracket)
                    ) {
                        self.at += 1;
                    }
                }
                SyntaxKind::Hash
                    if self.get(self.at + 1).is_some_and(|t| t.text == "caller")
                        && self.is(self.at + 2, SyntaxKind::LParen) =>
                {
                    let close = self.list_end(self.at + 2);
                    for i in self.at + 3..close {
                        if self.is_name(i) {
                            self.used(i, Role::Unclear);
                        }
                    }
                    self.after_list(close);
                }
                // `#size_of<int32[COUNT]>()`
                SyntaxKind::Hash
                    if self.is_name(self.at + 1) && self.is(self.at + 2, SyntaxKind::LAngle) =>
                {
                    self.name(self.at + 1);
                    self.at += 2;
                    if let Some(close) = matching_angle(self.tokens, self.at, self.tokens.len()) {
                        self.types(self.at..close);
                        self.at = close + 1;
                    }
                }
                SyntaxKind::LBrace => self.braces(),
                SyntaxKind::Keyword if t.text == "pick" => self.pick(),
                // `5.0dim256<Meters>`
                SyntaxKind::IntLit | SyntaxKind::FloatLit
                    if t.text.ends_with("dim256")
                        && self.is(self.at + 1, SyntaxKind::LAngle)
                        && self.is_name(self.at + 2) =>
                {
                    self.name_as(self.at + 2, Role::Type);
                    self.at += 3;
                }
                SyntaxKind::CastWide | SyntaxKind::CastUnchecked => {
                    if let Some((ty, after)) = type_at(self.tokens, self.at + 1, self.tokens.len())
                    {
                        self.out.casts.insert(self.at, ty);
                        self.types(self.at + 1..after);
                        self.at = after;
                    } else {
                        self.at += 1;
                    }
                }
                _ => {
                    self.name(self.at);
                    self.at += 1;
                    if t.kind == SyntaxKind::Ident {
                        self.type_argument_list();
                    }
                }
            }
        }
        self.depth -= 1;
        self.is(self.at, SyntaxKind::Comma)
    }

    /// The `::<Point>` behind the function's name in `list_init::<Point>(…)`.
    fn type_argument_list(&mut self) {
        let open = self.at + 2;
        if !(self.is(self.at, SyntaxKind::Colon)
            && self.is(self.at + 1, SyntaxKind::Colon)
            && self.is(open, SyntaxKind::LAngle))
        {
            return;
        }
        if let Some(close) = matching_angle(self.tokens, open, self.tokens.len()) {
            let types = types_between(self.tokens, open, close);
            self.out.type_arguments.insert(self.at - 1, types);
            self.types(open..close);
            self.at = close + 1;
        }
    }

    /// The name just noted at `token` has the braces of a struct behind it.
    /// `shapes.Point{ … }` is found through its dot.
    fn names_struct(&mut self, token: usize) {
        let noted = self.out.uses.last_mut().filter(|u| u.token == token);
        if let Some(used) = noted {
            if matches!(used.role, Role::Plain | Role::Pattern(_)) {
                used.role = Role::Struct;
            }
        }
    }

    /// `Point{ x: 1i32, y: 2i32 }`, or braces that hold something else.
    fn braces(&mut self) {
        let before = self.at.checked_sub(1).and_then(|i| self.get(i));
        let literal = before.is_some_and(|t| {
            t.kind == SyntaxKind::Ident || (t.kind == SyntaxKind::Keyword && t.text == "Result")
        });
        let owner = self.at.saturating_sub(1);
        if self.is_name(self.at + 1) && self.is(self.at + 2, SyntaxKind::Colon) {
            self.names_struct(owner);
        }
        self.at += 1;
        while let Some(t) = self.get(self.at) {
            if t.kind == SyntaxKind::RBrace {
                break;
            }
            let label = literal
                && t.kind == SyntaxKind::Ident
                && self.is(self.at + 1, SyntaxKind::Colon)
                && matches!(
                    self.get(self.at - 1).map(|t| t.kind),
                    Some(SyntaxKind::LBrace | SyntaxKind::Comma)
                );
            if label {
                self.used(self.at, Role::FieldOf(owner));
                self.at += 2;
                continue;
            }
            let from = self.at;
            let comma = self.expression_up_to_comma();
            if comma || self.at == from {
                self.at += 1;
            }
        }
        self.skip(SyntaxKind::RBrace);
    }
}

fn is_word(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::Ident | SyntaxKind::Keyword)
}

/// Whether a function belongs to a type, not to a module.
pub(crate) fn is_method(file: &FileNames, decl: &Decl) -> bool {
    decl.kind == DeclKind::Function
        && decl
            .parent
            .is_some_and(|p| matches!(file.decls[p].kind, DeclKind::Trait | DeclKind::Impl))
}
