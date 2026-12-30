#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::{BTreeMap, BTreeSet};

use nitpick_proto::domain::{
    BindingLifecycle, BorrowClaim, BorrowSwimlaneModel, CompilerDiagnostic, LineColRange,
    NpkcAnalysisBundle,
};
use nitpick_proto::error::ProtoResult;
use nitpick_proto::ports::BorrowModelPort;
use nitpick_syntax::{
    functions, int_literal, lex, parse_syntax_tree, LexToken, LineIndex, SyntaxKind, SyntaxNode,
};

fn is_owning_type(ty: &str) -> bool {
    matches!(ty, "string" | "OwnedFd" | "Buffer" | "buffer")
        || ty.starts_with("List<")
        || ty.starts_with("Bridge")
}

/// Indices of names called as plain functions: `name(` not reached through `.`.
fn plain_calls(tokens: &[LexToken<'_>]) -> Vec<usize> {
    (0..tokens.len())
        .filter(|&i| {
            matches!(tokens[i].kind, SyntaxKind::Ident | SyntaxKind::Keyword)
                && tokens
                    .get(i + 1)
                    .is_some_and(|t| t.kind == SyntaxKind::LParen)
                && !i
                    .checked_sub(1)
                    .is_some_and(|p| tokens[p].kind == SyntaxKind::Dot)
        })
        .collect()
}

/// The binding a statement assigns to: `p` in `wild int8->:p = alloc(64)`.
fn assigned_name<'a>(before_call: &[LexToken<'a>]) -> Option<&'a str> {
    let eq = before_call.iter().position(|t| t.kind == SyntaxKind::Eq)?;
    before_call[..eq]
        .iter()
        .rev()
        .find(|t| t.kind == SyntaxKind::Ident)
        .map(|t| t.text)
}

struct ParsedBinding<'a> {
    name: &'a str,
    type_name: String,
    is_fixed: bool,
    is_nodrop: bool,
    name_offset: u32,
}

/// The local or parameter a token slice declares:
/// `wild int8->:p = …`, `List<int32>:xs;`, `fixed int32:n = …`,
/// `nodrop wild int8->:buf = …`, `limit<r> int32:x = …`, or `cstring[]:_~argv`.
fn declared_binding<'a>(nt: &[LexToken<'a>], allow_param_delim: bool) -> Option<ParsedBinding<'a>> {
    const NOT_A_DECL: &[&str] = &[
        "if", "while", "when", "for", "loop", "till", "pick", "pass", "fail", "return", "exit",
        "defer", "func", "mod", "struct", "enum", "error", "trait", "impl", "extern", "use",
        "else",
    ];
    let mut start = 0;
    let mut is_fixed = false;
    let mut is_nodrop = false;
    while let Some(tok) = nt.get(start) {
        match tok.text {
            "fixed" => {
                is_fixed = true;
                start += 1;
            }
            "nodrop" => {
                is_nodrop = true;
                start += 1;
            }
            "wild" | "wildx" | "stack" | "const" => {
                start += 1;
            }
            "limit"
                if nt
                    .get(start + 1)
                    .is_some_and(|t| t.kind == SyntaxKind::LAngle) =>
            {
                let mut depth = 0usize;
                let mut j = start + 1;
                while let Some(t) = nt.get(j) {
                    match t.kind {
                        SyntaxKind::LAngle => depth += 1,
                        SyntaxKind::RAngle => depth = depth.saturating_sub(1),
                        SyntaxKind::Shr => depth = depth.saturating_sub(2),
                        _ => {}
                    }
                    j += 1;
                    if depth == 0 {
                        break;
                    }
                }
                start = j;
            }
            _ => break,
        }
    }
    let first = nt.get(start)?;
    if NOT_A_DECL.contains(&first.text)
        || !matches!(first.kind, SyntaxKind::Ident | SyntaxKind::Keyword)
    {
        return None;
    }
    let mut depth: i32 = 0;
    let mut colon = None;
    for (i, tok) in nt.iter().enumerate().skip(start) {
        match tok.kind {
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => depth += 1,
            SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => depth -= 1,
            SyntaxKind::Eq if depth == 0 => return None,
            SyntaxKind::Colon if depth == 0 => {
                colon = Some(i);
                break;
            }
            SyntaxKind::Semi if depth == 0 => return None,
            _ => {}
        }
    }
    let colon = colon?;
    if colon == start {
        return None;
    }
    let (name, after) = match (nt.get(colon + 1), nt.get(colon + 2)) {
        (Some(n), after) if n.kind == SyntaxKind::Ident => (n, after),
        (Some(d), Some(n)) if d.kind == SyntaxKind::DiscardOp && n.kind == SyntaxKind::Ident => {
            (n, nt.get(colon + 3))
        }
        _ => return None,
    };
    match after {
        None => {}
        Some(t) if matches!(t.kind, SyntaxKind::Eq | SyntaxKind::Semi) => {}
        Some(t)
            if allow_param_delim && matches!(t.kind, SyntaxKind::Comma | SyntaxKind::RParen) => {}
        _ => return None,
    }
    let type_name: String = nt[start..colon].iter().map(|t| t.text).collect();
    Some(ParsedBinding {
        name: name.text,
        type_name,
        is_fixed,
        is_nodrop,
        name_offset: name.start,
    })
}

/// The first name in a call's arguments: `p` in `dalloc(p =>! wild int8->)`.
fn first_name_after<'a>(arguments: &[LexToken<'a>]) -> Option<&'a str> {
    arguments
        .iter()
        .take_while(|t| !matches!(t.kind, SyntaxKind::RParen | SyntaxKind::Comma))
        .find(|t| t.kind == SyntaxKind::Ident)
        .map(|t| t.text)
}

fn token_span(lines: &LineIndex<'_>, base: usize, start: u32, end: u32) -> LineColRange {
    let (start_line, start_col) = lines.line_col(base + start as usize);
    let (end_line, end_col) = lines.line_col(base + end as usize);
    LineColRange {
        start_line,
        start_col,
        end_line,
        end_col,
    }
}

fn is_assign_op(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Eq
            | SyntaxKind::PlusEq
            | SyntaxKind::MinusEq
            | SyntaxKind::StarEq
            | SyntaxKind::SlashEq
            | SyntaxKind::PercentEq
            | SyntaxKind::PlusWrapEq
            | SyntaxKind::MinusWrapEq
            | SyntaxKind::StarWrapEq
    )
}

/// Whether token `idx` inside `stmt` sits inside a function call argument list
/// (`callee(...)` or `raw callee(...)`), as opposed to bare grouping parens.
fn inside_call_args(stmt: &[LexToken<'_>], idx: usize) -> bool {
    let mut stack: Vec<bool> = Vec::new();
    for (i, tok) in stmt.iter().enumerate() {
        if i == idx {
            return stack.iter().any(|&is_call| is_call);
        }
        match tok.kind {
            SyntaxKind::LParen => {
                let is_call = i > 0
                    && matches!(
                        stmt[i - 1].kind,
                        SyntaxKind::Ident | SyntaxKind::Keyword | SyntaxKind::RAngle
                    )
                    && !matches!(
                        stmt[i - 1].text,
                        "pass" | "return" | "if" | "while" | "when" | "for" | "pick" | "raw"
                    );
                stack.push(is_call);
            }
            SyntaxKind::RParen => {
                stack.pop();
            }
            _ => {}
        }
    }
    false
}

/// What a statement does with a place in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Read,
    /// Assigns to it, or takes its address with `@`.
    Write,
    /// `$$i`
    Shared,
    /// `$$m`
    Exclusive,
}

/// A place a statement names: `pr.a` is `["pr", "a"]`, `t[1]` is `["t", "[1]"]`.
#[derive(Debug)]
struct Access {
    path: Vec<String>,
    how: Use,
    /// Index of the first token, the `@`, `$$i` or `$$m` if there is one.
    first: usize,
    /// Index of the last token.
    last: usize,
}

impl Access {
    fn shown(&self) -> String {
        shown_path(&self.path)
    }
}

fn shown_path(path: &[String]) -> String {
    let mut out = String::new();
    for (i, part) in path.iter().enumerate() {
        if i > 0 && !part.starts_with('[') {
            out.push('.');
        }
        out.push_str(if part.starts_with("[?") {
            "[…]"
        } else {
            part
        });
    }
    out
}

/// Whether two places share memory: the same place, or one inside the other.
fn overlap(a: &[String], b: &[String]) -> bool {
    a.iter().zip(b).all(|(x, y)| x == y)
}

/// The place named from token `at` on, and the index of the token after it.
/// Elements with constant indices are places of their own. An index the text
/// does not give is like no other, which is how the compiler reads it.
fn read_place(stmt: &[LexToken<'_>], at: usize) -> (Vec<String>, usize) {
    let mut path = vec![stmt[at].text.to_owned()];
    let mut next = at + 1;
    loop {
        match stmt.get(next).map(|t| t.kind) {
            Some(SyntaxKind::Dot) => match stmt.get(next + 1) {
                Some(name) if matches!(name.kind, SyntaxKind::Ident | SyntaxKind::Keyword) => {
                    // `x.name(…)` calls a method on `x`.
                    if stmt.get(next + 2).map(|t| t.kind) == Some(SyntaxKind::LParen) {
                        break;
                    }
                    path.push(name.text.to_owned());
                    next += 2;
                }
                _ => break,
            },
            Some(SyntaxKind::LBracket) => {
                let mut depth = 0usize;
                let Some(len) = stmt[next..].iter().position(|t| {
                    match t.kind {
                        SyntaxKind::LBracket => depth += 1,
                        SyntaxKind::RBracket => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                }) else {
                    break;
                };
                let constant = match &stmt[next + 1..next + len] {
                    [index] => int_literal(index.text).map(|lit| lit.value),
                    _ => None,
                };
                path.push(match constant {
                    Some(value) => format!("[{value}]"),
                    None => format!("[?{}]", stmt[next].start),
                });
                next += len + 1;
            }
            _ => break,
        }
    }
    (path, next)
}

/// The places a statement uses, except the name it declares.
fn accesses(stmt: &[LexToken<'_>], declared: Option<u32>) -> Vec<Access> {
    let kind = |i: usize| stmt.get(i).map(|t| t.kind);
    let mut out = Vec::new();
    for (at, token) in stmt.iter().enumerate() {
        if token.kind != SyntaxKind::Ident
            || declared == Some(token.start)
            // A field of what comes before it, a label or type, a call.
            || at.checked_sub(1).and_then(kind) == Some(SyntaxKind::Dot)
            || matches!(kind(at + 1), Some(SyntaxKind::Colon | SyntaxKind::LParen))
        {
            continue;
        }
        let (path, next) = read_place(stmt, at);
        let mut first = at;
        while first > 0 && kind(first - 1) == Some(SyntaxKind::LParen) {
            first -= 1;
        }
        let sigil = first.checked_sub(1).and_then(|i| match kind(i)? {
            SyntaxKind::BorrowMut => Some((i, Use::Exclusive)),
            SyntaxKind::BorrowImm => Some((i, Use::Shared)),
            SyntaxKind::At => Some((i, Use::Write)),
            _ => None,
        });
        let (first, how) = match sigil {
            Some(found) => found,
            None if at == 0 && kind(next).is_some_and(is_assign_op) => (at, Use::Write),
            None => (at, Use::Read),
        };
        out.push(Access {
            path,
            how,
            first,
            last: next - 1,
        });
    }
    out
}

/// A `$$i`, `$$m` or `@` a local holds. An `@` claims nothing.
struct Held {
    path: Vec<String>,
    how: Use,
    line: u32,
    /// Its place in the list of claims shown.
    claim: usize,
    /// Depth of the block that declares the holder. The claim ends with it.
    depth: usize,
}

/// Extracts parameter bindings from a `ParamList` CST child.
fn extract_params(
    param_node: &SyntaxNode,
    file_lines: &LineIndex<'_>,
    bindings_map: &mut BTreeMap<String, BindingLifecycle>,
    nodrop_bindings: &mut BTreeSet<String>,
) {
    let base = usize::from(param_node.text_range().start());
    let text = param_node.text().to_string();
    let (tokens, _) = lex(&text);
    let nt: Vec<_> = tokens.into_iter().filter(|t| !t.kind.is_trivia()).collect();
    // Strip outer `(` and `)`.
    let inner = if nt.first().is_some_and(|t| t.kind == SyntaxKind::LParen)
        && nt.last().is_some_and(|t| t.kind == SyntaxKind::RParen)
        && nt.len() >= 2
    {
        &nt[1..nt.len() - 1]
    } else {
        &nt[..]
    };
    extract_params_from_tokens(inner, base, file_lines, bindings_map, nodrop_bindings);
}

fn extract_params_from_tokens(
    inner: &[LexToken<'_>],
    base: usize,
    file_lines: &LineIndex<'_>,
    bindings_map: &mut BTreeMap<String, BindingLifecycle>,
    nodrop_bindings: &mut BTreeSet<String>,
) {
    let mut seg_start = 0usize;
    let mut depth = 0usize;
    for i in 0..=inner.len() {
        let split = if i == inner.len() {
            true
        } else {
            match inner[i].kind {
                SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LAngle => {
                    depth += 1;
                    false
                }
                SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RAngle => {
                    depth = depth.saturating_sub(1);
                    false
                }
                SyntaxKind::Shr => {
                    depth = depth.saturating_sub(2);
                    false
                }
                SyntaxKind::Comma if depth == 0 => true,
                _ => false,
            }
        };
        if split {
            let seg = &inner[seg_start..i];
            if let Some(parsed) = declared_binding(seg, true) {
                let param_line = file_lines.line(base + parsed.name_offset as usize);
                if parsed.is_nodrop {
                    nodrop_bindings.insert(parsed.name.to_owned());
                }
                bindings_map
                    .entry(parsed.name.to_owned())
                    .or_insert_with(|| BindingLifecycle {
                        name: parsed.name.to_owned(),
                        is_owning: is_owning_type(&parsed.type_name),
                        type_name: parsed.type_name,
                        is_fixed: parsed.is_fixed,
                        init_line: Some(param_line),
                        moved_at_line: None,
                    });
            }
            seg_start = i + 1;
        }
    }
}

/// Whether a `{` after `before` opens a struct value (`Pair { a: 1i32 }`) and
/// not a block.
fn opens_a_value(before: &[LexToken<'_>]) -> bool {
    const BLOCK: &[&str] = &[
        "if", "else", "while", "when", "for", "loop", "till", "pick", "defer", "func",
    ];
    before
        .last()
        .is_some_and(|t| matches!(t.kind, SyntaxKind::Ident | SyntaxKind::RAngle))
        && !before.iter().any(|t| BLOCK.contains(&t.text))
}

/// Splits the function body tokens (starting from its opening `{`) into logical
/// statement chunks ending on top-level `;`, `{`, or `}`.
fn split_body_statements<'a>(body_tokens: &[LexToken<'a>]) -> Vec<Vec<LexToken<'a>>> {
    let mut out = Vec::new();
    let mut cur: Vec<LexToken<'a>> = Vec::new();
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut value_depth = 0usize;
    for &tok in body_tokens {
        match tok.kind {
            SyntaxKind::LBrace if value_depth > 0 || opens_a_value(&cur) => {
                value_depth += 1;
                cur.push(tok);
            }
            SyntaxKind::RBrace if value_depth > 0 => {
                value_depth -= 1;
                cur.push(tok);
            }
            SyntaxKind::LParen => {
                paren_depth += 1;
                cur.push(tok);
            }
            SyntaxKind::RParen => {
                paren_depth = paren_depth.saturating_sub(1);
                cur.push(tok);
            }
            SyntaxKind::LBracket => {
                bracket_depth += 1;
                cur.push(tok);
            }
            SyntaxKind::RBracket => {
                bracket_depth = bracket_depth.saturating_sub(1);
                cur.push(tok);
            }
            SyntaxKind::Semi | SyntaxKind::LBrace | SyntaxKind::RBrace
                if paren_depth == 0 && bracket_depth == 0 =>
            {
                if tok.kind == SyntaxKind::RBrace && !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                cur.push(tok);
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(tok),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A function and the lines it is declared on.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionLines {
    pub name: String,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Debug, Default)]
pub struct BorrowAnalyzer {
    source_text: String,
}

impl BorrowAnalyzer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_source(source_text: impl Into<String>) -> Self {
        Self {
            source_text: source_text.into(),
        }
    }

    /// Declared functions in source order, with `failsafe` moved to the end
    /// when other functions exist.
    pub fn functions(&self) -> Vec<FunctionLines> {
        let lines = LineIndex::new(&self.source_text);
        let mut found: Vec<FunctionLines> = Vec::new();
        for function in functions(&parse_syntax_tree(&self.source_text)) {
            if found.iter().all(|f| f.name != function.name) {
                let range = function.node.text_range();
                found.push(FunctionLines {
                    name: function.name,
                    start_line: lines.line(usize::from(range.start())),
                    end_line: lines.line(usize::from(range.end())),
                });
            }
        }
        found.sort_by_key(|f| f.name == "failsafe");
        found
    }

    /// The function to show: the one asked for, else the one around `line`,
    /// else `main`, else the first.
    pub fn choose_function(&self, asked: Option<&str>, line: Option<u32>) -> String {
        let all = self.functions();
        let around = |line| {
            all.iter()
                .filter(|f| (f.start_line..=f.end_line).contains(&line))
                .max_by_key(|f| f.start_line)
        };
        match asked.filter(|name| !name.trim().is_empty()) {
            Some(name) => name.to_owned(),
            None => line
                .and_then(around)
                .or_else(|| all.iter().find(|f| f.name == "main"))
                .or_else(|| all.first())
                .map_or_else(|| "main".to_owned(), |f| f.name.clone()),
        }
    }

    fn find_function_node(&self, fn_name: &str) -> Option<SyntaxNode> {
        functions(&parse_syntax_tree(&self.source_text))
            .into_iter()
            .find(|function| function.name == fn_name)
            .map(|function| function.node)
    }
}

/// Puts the compiler's reports on this function in place of the estimate read
/// from its text. The compiler checks borrows only in a program whose names
/// and types are right, so an earlier error leaves the estimate.
fn take_compiler_reports(
    model: &mut BorrowSwimlaneModel,
    bundle: &NpkcAnalysisBundle,
    rel_path: &str,
    function: std::ops::RangeInclusive<u32>,
) {
    const SAME_STAGE: [&str; 4] = [
        "NITPICK-BORROW-",
        "NITPICK-WILDX-",
        "NITPICK-FLOW-",
        "NITPICK-REACH-",
    ];
    let checked = bundle.clean_exit
        || bundle
            .diagnostics
            .iter()
            .any(|d| SAME_STAGE.iter().any(|stage| d.code.starts_with(stage)));
    if !checked {
        return;
    }
    let reports = |stage: &str| -> Vec<CompilerDiagnostic> {
        let here = bundle.diagnostics.iter().filter(|d| {
            d.code.starts_with(stage)
                && d.rel_path == rel_path
                && function.contains(&d.range.start_line)
        });
        here.cloned().collect()
    };
    model.escape_violations = reports("NITPICK-BORROW-");
    model.wildx_violations = reports("NITPICK-WILDX-");
    for claim in &mut model.claims {
        claim.conflicts_with.clear();
        for report in &model.escape_violations {
            // "… conflicts with the exclusive claim `$$m x` at 4:17, live …"
            let held_at = report
                .message
                .split_once("` at ")
                .and_then(|(_, place)| place.split(':').next()?.parse::<u32>().ok());
            if held_at == Some(claim.decl_line) && claim.sigil != "@" {
                claim
                    .conflicts_with
                    .push(format!("line:{}", report.range.start_line));
            }
        }
    }
}

impl BorrowModelPort for BorrowAnalyzer {
    fn compute_borrow_swimlanes(
        &self,
        bundle: &NpkcAnalysisBundle,
        rel_path: &str,
        fn_name: &str,
    ) -> ProtoResult<BorrowSwimlaneModel> {
        let mut claims: Vec<BorrowClaim> = Vec::new();
        let mut bindings_map: BTreeMap<String, BindingLifecycle> = BTreeMap::new();
        let mut nodrop_bindings: BTreeSet<String> = BTreeSet::new();
        // Locals that hold the address of something in this function's frame.
        let mut frame_pointers: BTreeSet<String> = BTreeSet::new();
        let mut declared_depth: BTreeMap<String, usize> = BTreeMap::new();
        let mut escape_violations: Vec<CompilerDiagnostic> = Vec::new();
        let mut wild_outstanding: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        let mut wildx_states: BTreeMap<String, &'static str> = BTreeMap::new();
        let mut wildx_violations: Vec<CompilerDiagnostic> = Vec::new();

        let mut function_lines = 0..=0;
        let file_lines = LineIndex::new(&self.source_text);

        if let Some(fn_node) = self.find_function_node(fn_name) {
            let mut had_param_list = false;
            for child in fn_node.children() {
                if child.kind() == SyntaxKind::ParamList {
                    extract_params(&child, &file_lines, &mut bindings_map, &mut nodrop_bindings);
                    had_param_list = true;
                    break;
                }
            }

            let fn_base = usize::from(fn_node.text_range().start());
            let fn_end = usize::from(fn_node.text_range().end());
            let mut block_end_line = file_lines.line(fn_end.saturating_sub(1));
            function_lines = file_lines.line(fn_base)..=block_end_line;
            let fn_text = fn_node.text().to_string();
            let (all_tokens, _) = lex(&fn_text);
            let nt_all: Vec<_> = all_tokens
                .into_iter()
                .filter(|t| !t.kind.is_trivia())
                .collect();

            // Start scanning at the function body's opening `{`.
            let body_start_idx = nt_all.iter().position(|t| t.kind == SyntaxKind::LBrace);
            // Functions inside `impl`, `trait`, or inline `mod` blocks are
            // parsed as flat `Stmt` nodes without a `ParamList` child.
            if !had_param_list {
                let sig = &nt_all[..body_start_idx.unwrap_or(nt_all.len())];
                let after_eq = sig
                    .iter()
                    .position(|t| t.kind == SyntaxKind::Eq)
                    .map_or(0, |eq| eq + 1);
                if let Some(lp_rel) = sig[after_eq..]
                    .iter()
                    .position(|t| t.kind == SyntaxKind::LParen)
                {
                    let lp = after_eq + lp_rel;
                    let mut depth = 0usize;
                    if let Some(rp_rel) = sig[lp..].iter().position(|t| {
                        match t.kind {
                            SyntaxKind::LParen => depth += 1,
                            SyntaxKind::RParen => depth = depth.saturating_sub(1),
                            _ => {}
                        }
                        depth == 0
                    }) {
                        let rp = lp + rp_rel;
                        extract_params_from_tokens(
                            &sig[lp + 1..rp],
                            fn_base,
                            &file_lines,
                            &mut bindings_map,
                            &mut nodrop_bindings,
                        );
                    }
                }
            }
            let body_tokens = body_start_idx.map_or(&[][..], |idx| &nt_all[idx..]);
            let stmts = split_body_statements(body_tokens);

            let mut brace_depth: usize = 0;
            let mut held: Vec<Held> = Vec::new();

            for stmt in &stmts {
                if stmt.is_empty() {
                    continue;
                }
                let first_tok = stmt[0];
                let last_tok = stmt[stmt.len() - 1];
                let stmt_line = file_lines.line(fn_base + first_tok.start as usize);
                let stmt_end_line = file_lines.line(fn_base + last_tok.start as usize);
                let stmt_range = token_span(&file_lines, fn_base, first_tok.start, last_tok.end);

                // Leading `}` closes the current block before anything else.
                if first_tok.kind == SyntaxKind::RBrace {
                    brace_depth = brace_depth.saturating_sub(1);
                    if brace_depth == 0 {
                        block_end_line = stmt_line;
                    }
                    held.retain(|h| {
                        let ends = h.depth > brace_depth;
                        if ends {
                            claims[h.claim].lexical_end_line = stmt_line;
                        }
                        !ends
                    });
                    continue;
                }

                // Track local declarations & fixed/owning/nodrop metadata.
                let mut declared_name: Option<&str> = None;
                let mut declared_at: Option<u32> = None;
                if let Some(parsed) = declared_binding(stmt, false) {
                    declared_name = Some(parsed.name);
                    declared_at = Some(parsed.name_offset);
                    declared_depth.insert(parsed.name.to_owned(), brace_depth);
                    if parsed.is_nodrop {
                        nodrop_bindings.insert(parsed.name.to_owned());
                    }
                    bindings_map
                        .entry(parsed.name.to_owned())
                        .or_insert_with(|| BindingLifecycle {
                            name: parsed.name.to_owned(),
                            is_owning: is_owning_type(&parsed.type_name),
                            type_name: parsed.type_name,
                            is_fixed: parsed.is_fixed,
                            init_line: Some(stmt_line),
                            moved_at_line: None,
                        });
                }

                // Track `move(ident)` sites (transfers ownership of `wild` pointers too).
                for w in stmt.windows(3) {
                    if w[0].text == "move"
                        && w[1].kind == SyntaxKind::LParen
                        && w[2].kind == SyntaxKind::Ident
                    {
                        let moved_line = file_lines.line(fn_base + w[0].start as usize);
                        if let Some(b) = bindings_map.get_mut(w[2].text) {
                            b.moved_at_line = Some(moved_line);
                        }
                        wild_outstanding.remove(w[2].text);
                    }
                }

                let is_return_stmt = stmt
                    .first()
                    .is_some_and(|t| matches!(t.text, "pass" | "return"));

                let used = accesses(stmt, declared_at);
                let span = |access: &Access| {
                    let (from, to) = (stmt[access.first].start, stmt[access.last].end);
                    token_span(&file_lines, fn_base, from, to)
                };
                let mut report = |code: &str, message: String, range: LineColRange| {
                    escape_violations.push(CompilerDiagnostic {
                        code: code.to_owned(),
                        severity: "error".to_owned(),
                        message,
                        rel_path: rel_path.to_owned(),
                        range,
                    });
                };

                // BORROW-013: while a local holds `$$m x`, nothing else may use
                // `x`; while one holds `$$i x`, nothing may write it.
                let mut conflicts: BTreeMap<usize, u32> = BTreeMap::new();
                for access in &used {
                    let writes = matches!(access.how, Use::Write | Use::Exclusive);
                    let Some(h) = held.iter().find(|h| {
                        (h.how == Use::Exclusive || h.how == Use::Shared && writes)
                            && overlap(&h.path, &access.path)
                    }) else {
                        continue;
                    };
                    let range = span(access);
                    let tag = format!("line:{}", range.start_line);
                    if !claims[h.claim].conflicts_with.contains(&tag) {
                        claims[h.claim].conflicts_with.push(tag);
                    }
                    conflicts.insert(access.first, h.line);
                    let what = match access.how {
                        Use::Read => "this read",
                        Use::Write => "this write-capable access",
                        Use::Shared => "this shared claim (`$$i`)",
                        Use::Exclusive => "this exclusive claim (`$$m`)",
                    };
                    let claim = if h.how == Use::Exclusive {
                        "exclusive claim `$$m"
                    } else {
                        "shared claim `$$i"
                    };
                    report(
                        "NITPICK-BORROW-013",
                        format!(
                            "{what} of `{}` conflicts with the {claim} {}` from line {}, which lasts until its holder's block ends",
                            access.shown(),
                            shown_path(&h.path),
                            h.line
                        ),
                        range,
                    );
                }

                // The address of a parameter or local lives in this call's
                // frame. What a pointer leads to does not.
                let in_frame = |path: &[String]| {
                    bindings_map
                        .get(&path[0])
                        .is_some_and(|b| path.len() == 1 || !b.type_name.ends_with("->"))
                };
                let holder = declared_name.or_else(|| assigned_name(stmt));
                for access in &used {
                    let sigil = match access.how {
                        Use::Read => continue,
                        Use::Write if stmt[access.first].kind != SyntaxKind::At => continue,
                        Use::Write => "@",
                        Use::Shared => "$$i",
                        Use::Exclusive => "$$m",
                    };
                    let in_call = inside_call_args(stmt, access.first);
                    let line = file_lines.line(fn_base + stmt[access.first].start as usize);
                    if !in_call {
                        if is_return_stmt && in_frame(&access.path) {
                            report(
                                "NITPICK-BORROW-001",
                                format!(
                                    "`{sigil}{}{}` is valid only while `{fn_name}` runs, and this returns it",
                                    if sigil == "@" { "" } else { " " },
                                    access.shown()
                                ),
                                span(access),
                            );
                        }
                        if let Some(holder) = holder.filter(|_| in_frame(&access.path)) {
                            frame_pointers.insert(holder.to_owned());
                        }
                        held.push(Held {
                            path: access.path.clone(),
                            how: access.how,
                            line,
                            claim: claims.len(),
                            depth: holder
                                .and_then(|h| declared_depth.get(h).copied())
                                .unwrap_or(brace_depth),
                        });
                    }
                    claims.push(BorrowClaim {
                        claim_id: format!("c{}", claims.len() + 1),
                        binding: access.shown(),
                        sigil: sigil.to_owned(),
                        decl_line: line,
                        lexical_end_line: if in_call {
                            stmt_end_line
                        } else {
                            block_end_line
                        },
                        conflicts_with: conflicts
                            .get(&access.first)
                            .map(|line| format!("line:{line}"))
                            .into_iter()
                            .collect(),
                    });
                }

                // `pass w;` where `w` holds such an address. `pass (<-w);` and
                // `pass sum(w);` return something else.
                if is_return_stmt {
                    let value: Vec<_> = stmt[1..]
                        .iter()
                        .filter(|t| {
                            !matches!(
                                t.kind,
                                SyntaxKind::LParen | SyntaxKind::RParen | SyntaxKind::Semi
                            )
                        })
                        .collect();
                    if let [name] = value[..] {
                        if frame_pointers.contains(name.text) {
                            report(
                                "NITPICK-BORROW-001",
                                format!(
                                    "`{}` holds an address that is valid only while `{fn_name}` runs, and this returns it",
                                    name.text
                                ),
                                token_span(&file_lines, fn_base, name.start, name.end),
                            );
                        }
                    }
                }

                // A `wild` pointer that is returned, or stored somewhere else,
                // is freed by whoever has it then.
                let stored_from = if is_return_stmt {
                    Some(0)
                } else {
                    stmt.iter().position(|t| t.kind == SyntaxKind::Eq)
                };
                for access in used
                    .iter()
                    .filter(|a| a.how == Use::Read && a.path.len() == 1)
                {
                    let after = stmt.get(access.last + 1).map(|t| t.kind);
                    let before = access.first.checked_sub(1).map(|i| stmt[i].kind);
                    let whole_value = before != Some(SyntaxKind::DerefOp)
                        && !matches!(after, Some(SyntaxKind::EqEq | SyntaxKind::BangEq));
                    if stored_from.is_some_and(|from| access.first > from)
                        && whole_value
                        && (is_return_stmt || !inside_call_args(stmt, access.first))
                    {
                        if let Some(lines) = wild_outstanding.get_mut(&access.path[0]) {
                            lines.pop();
                        }
                    }
                }

                // Track `wild` allocations vs frees and the `wildx` W^X state machine.
                for call in plain_calls(stmt) {
                    let call_line = file_lines.line(fn_base + stmt[call].start as usize);
                    match stmt[call].text {
                        "alloc" | "aalloc" | "calloc" => {
                            if let Some(var) = assigned_name(&stmt[..call]) {
                                if !nodrop_bindings.contains(var) {
                                    wild_outstanding
                                        .entry(var.to_owned())
                                        .or_default()
                                        .push(call_line);
                                }
                            }
                        }
                        "ralloc" => {
                            if let Some(old_var) = first_name_after(&stmt[call + 2..]) {
                                if let Some(stack) = wild_outstanding.get_mut(old_var) {
                                    stack.pop();
                                }
                            }
                            if let Some(var) = assigned_name(&stmt[..call]) {
                                if !nodrop_bindings.contains(var) {
                                    wild_outstanding
                                        .entry(var.to_owned())
                                        .or_default()
                                        .push(call_line);
                                }
                            }
                        }
                        "dalloc" => {
                            if let Some(var) = first_name_after(&stmt[call + 2..]) {
                                if let Some(stack) = wild_outstanding.get_mut(var) {
                                    stack.pop();
                                }
                            }
                        }
                        "wildx_alloc" => {
                            if let Some(var) = assigned_name(&stmt[..call]) {
                                wildx_states.insert(var.to_owned(), "ALLOCATED_RW");
                            }
                        }
                        "wildx_seal" | "wildx_write" | "wildx_call" | "wildx_free" => {
                            let Some(var) = first_name_after(&stmt[call + 2..]) else {
                                continue;
                            };
                            let state = wildx_states.get(var).copied();
                            let violation = match (stmt[call].text, state) {
                                (_, Some("FREED")) => Some((
                                    "NITPICK-WILDX-003",
                                    format!("use-after-free on `wildx` buffer `{var}`"),
                                )),
                                ("wildx_write", Some("SEALED_RX")) => Some((
                                    "NITPICK-WILDX-001",
                                    format!("write-after-seal on `wildx` buffer `{var}`"),
                                )),
                                ("wildx_call", Some("ALLOCATED_RW")) => Some((
                                    "NITPICK-WILDX-002",
                                    format!("call-before-seal on `wildx` buffer `{var}`"),
                                )),
                                _ => None,
                            };
                            if let Some((code, message)) = violation {
                                wildx_violations.push(CompilerDiagnostic {
                                    code: code.to_owned(),
                                    severity: "error".to_owned(),
                                    message,
                                    rel_path: rel_path.to_owned(),
                                    range: stmt_range,
                                });
                            }
                            if state != Some("FREED") {
                                match stmt[call].text {
                                    "wildx_seal" => {
                                        wildx_states.insert(var.to_owned(), "SEALED_RX");
                                    }
                                    "wildx_free" => {
                                        wildx_states.insert(var.to_owned(), "FREED");
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }

                // Direct indexed (`code[i] = ...`) or dereferenced (`<-code = ...`)
                // writes to a `wildx` buffer after seal or free.
                if !wildx_states.is_empty() {
                    if let Some(eq_idx) = stmt.iter().position(|t| is_assign_op(t.kind)) {
                        let lhs = &stmt[..eq_idx];
                        let direct_target = if lhs.first().is_some_and(|t| {
                            t.kind == SyntaxKind::Ident
                                && lhs.get(1).is_some_and(|n| n.kind == SyntaxKind::LBracket)
                        }) {
                            Some(lhs[0].text)
                        } else if lhs.first().is_some_and(|t| t.kind == SyntaxKind::DerefOp) {
                            lhs[1..]
                                .iter()
                                .find(|t| t.kind == SyntaxKind::Ident)
                                .map(|t| t.text)
                        } else {
                            None
                        };
                        if let Some(var) = direct_target {
                            let violation = match wildx_states.get(var).copied() {
                                Some("SEALED_RX") => Some((
                                    "NITPICK-WILDX-001",
                                    format!("write-after-seal on `wildx` buffer `{var}`"),
                                )),
                                Some("FREED") => Some((
                                    "NITPICK-WILDX-003",
                                    format!("use-after-free on `wildx` buffer `{var}`"),
                                )),
                                _ => None,
                            };
                            if let Some((code, message)) = violation {
                                wildx_violations.push(CompilerDiagnostic {
                                    code: code.to_owned(),
                                    severity: "error".to_owned(),
                                    message,
                                    rel_path: rel_path.to_owned(),
                                    range: stmt_range,
                                });
                            }
                        }
                    }
                }

                // Trailing `{` opens a nested block for subsequent statements.
                if last_tok.kind == SyntaxKind::LBrace {
                    brace_depth += 1;
                }
            }
        }

        let mut wild_unpaired_alloc_lines: Vec<u32> =
            wild_outstanding.into_values().flatten().collect();
        wild_unpaired_alloc_lines.sort_unstable();

        let mut model = BorrowSwimlaneModel {
            fn_name: fn_name.to_owned(),
            claims,
            bindings: bindings_map.into_values().collect(),
            escape_violations,
            wild_unpaired_alloc_lines,
            wildx_violations,
        };
        take_compiler_reports(&mut model, bundle, rel_path, function_lines);
        Ok(model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_testkit::load_golden_fixtures;

    fn empty_bundle() -> NpkcAnalysisBundle {
        NpkcAnalysisBundle::default()
    }

    #[test]
    fn analyzes_pump_ctrl_and_borrow_013_and_wildx() -> ProtoResult<()> {
        let fixtures = load_golden_fixtures()?;
        let pump = fixtures
            .iter()
            .find(|f| f.name == "03_pump_ctrl.npk")
            .ok_or_else(|| nitpick_proto::error::NitpickProtoError::StorageOrIo {
                detail: "missing 03_pump_ctrl.npk".to_owned(),
            })?;
        let model = BorrowAnalyzer::with_source(&pump.content).compute_borrow_swimlanes(
            &empty_bundle(),
            "src/pump_ctrl.npk",
            "main",
        )?;
        assert_eq!(model.claims.len(), 2);
        assert!(model
            .bindings
            .iter()
            .any(|b| b.name == "flow" && b.is_fixed));

        let b13 = fixtures
            .iter()
            .find(|f| f.name == "22_err_borrow_013_conflict.npk")
            .ok_or_else(|| nitpick_proto::error::NitpickProtoError::StorageOrIo {
                detail: "missing 22_err_borrow_013_conflict.npk".to_owned(),
            })?;
        let m13 = BorrowAnalyzer::with_source(&b13.content).compute_borrow_swimlanes(
            &empty_bundle(),
            "22_err_borrow_013_conflict.npk",
            "main",
        )?;
        assert!(m13
            .escape_violations
            .iter()
            .any(|d| d.code == "NITPICK-BORROW-013"));

        let wx_src = "func:main = int32() {\n    wildx int8->:code = wildx_alloc(64);\n    wildx_seal(code);\n    wildx_write(code, 0);\n    pass 0i32;\n};\n";
        let mwx = BorrowAnalyzer::with_source(wx_src).compute_borrow_swimlanes(
            &empty_bundle(),
            "wx.npk",
            "main",
        )?;
        assert!(mwx
            .wildx_violations
            .iter()
            .any(|d| d.code == "NITPICK-WILDX-001"));
        Ok(())
    }

    #[test]
    fn pairs_allocations_by_call_name_not_by_substring() -> ProtoResult<()> {
        let model = |src: &str| {
            BorrowAnalyzer::with_source(src).compute_borrow_swimlanes(
                &empty_bundle(),
                "a.npk",
                "main",
            )
        };
        // Freed through a cast: paired.
        let paired = "func:main = int32() {\n    wild int8->:p = alloc(64i64);\n    dalloc(p =>! wild int8->);\n    pass 0i32;\n};\n";
        assert!(model(paired)?.wild_unpaired_alloc_lines.is_empty());
        // A free alone, a method named alloc and an allocation that is passed on
        // are not unpaired allocations of this function.
        let none = "func:main = int32() {\n    dalloc(q);\n    int64:n = pool.alloc(8i64);\n    pass (alloc(n) =>! int32);\n};\n";
        assert!(model(none)?.wild_unpaired_alloc_lines.is_empty());
        let leak = "func:main = int32() {\n    wild int8->:p = alloc(64i64);\n    pass 0i32;\n};\n";
        assert_eq!(model(leak)?.wild_unpaired_alloc_lines, vec![2]);
        Ok(())
    }

    #[test]
    fn braces_in_strings_do_not_close_blocks_and_claims_end_with_their_block() -> ProtoResult<()> {
        let model = |src: &str| {
            BorrowAnalyzer::with_source(src).compute_borrow_swimlanes(
                &empty_bundle(),
                "a.npk",
                "main",
            )
        };
        // The `"}"` on line 3 must not end the function block early: the
        // `$$m` claim from line 2 ends on a line at or after its own line,
        // never before it (the old raw-text counting produced end < start).
        let src = "func:main = int32() {\n    int32->:w = $$m buf;\n    string:s = \"}\";\n    discard(s);\n    pass 0i32;\n};\n";
        let m = model(src)?;
        assert_eq!(m.claims.len(), 1, "{m:?}");
        assert!(
            m.claims[0].lexical_end_line >= m.claims[0].decl_line,
            "{m:?}"
        );
        assert_eq!(m.claims[0].lexical_end_line, 6, "{m:?}");
        // Claim opened inside the `if` block ends at its `}` (line 5), and
        // the conflicting write after the block is not flagged.
        let src = "func:main = int32() {\n    if (true) {\n        int32->:w = $$m buf;\n        discard(w);\n    }\n    buf = next();\n    pass 0i32;\n};\n";
        let m = model(src)?;
        assert_eq!(m.claims.len(), 1, "{m:?}");
        assert_eq!(m.claims[0].lexical_end_line, 5, "{m:?}");
        assert!(
            m.escape_violations
                .iter()
                .all(|d| d.code != "NITPICK-BORROW-013"),
            "{m:?}"
        );
        Ok(())
    }

    #[test]
    fn compound_types_and_double_alloc_are_tracked() -> ProtoResult<()> {
        let model = |src: &str| {
            BorrowAnalyzer::with_source(src).compute_borrow_swimlanes(
                &empty_bundle(),
                "a.npk",
                "main",
            )
        };
        let src = "func:main = int32() {\n    wild int8->:p = alloc(8i64);\n    List<int32>:xs = make();\n    p = alloc(9i64);\n    dalloc(p);\n    pass 0i32;\n};\n";
        let m = model(src)?;
        assert!(
            m.bindings
                .iter()
                .any(|b| b.name == "p" && b.type_name == "int8->"),
            "{m:?}"
        );
        assert!(
            m.bindings
                .iter()
                .any(|b| b.name == "xs" && b.type_name == "List<int32>" && b.is_owning),
            "{m:?}"
        );
        // Two allocations, one free: the first allocation leaks.
        assert_eq!(m.wild_unpaired_alloc_lines, vec![2], "{m:?}");
        Ok(())
    }

    #[test]
    fn wildx_use_after_free_is_flagged() -> ProtoResult<()> {
        let src = "func:main = int32() {\n    wildx int8->:code = wildx_alloc(64);\n    wildx_free(code);\n    wildx_write(code, 0);\n    string:s = \"wildx_write(code, 0)\";\n    pass 0i32;\n};\n";
        let m = BorrowAnalyzer::with_source(src).compute_borrow_swimlanes(
            &empty_bundle(),
            "wx.npk",
            "main",
        )?;
        assert_eq!(
            m.wildx_violations
                .iter()
                .filter(|d| d.code == "NITPICK-WILDX-003")
                .count(),
            1,
            "exactly the real call, not the string mention: {m:?}"
        );
        Ok(())
    }

    #[test]
    fn a_wild_pointer_that_leaves_the_function_is_not_a_leak() -> ProtoResult<()> {
        let leaks = |body: &str| -> ProtoResult<Vec<u32>> {
            let src = format!("func:make = wild int8->(Holder->:h) {{\n    wild int8->:p = alloc(8i64);\n{body}\n}};\n");
            Ok(BorrowAnalyzer::with_source(src)
                .compute_borrow_swimlanes(&empty_bundle(), "a.npk", "make")?
                .wild_unpaired_alloc_lines)
        };
        for body in [
            "    pass p;",
            "    pass (p);",
            "    h.data = p;\n    pass NIL;",
            "    Buffer:b = Buffer { data: p, len: 8i64 };\n    pass b;",
            "    if (p == NIL) { pass NIL; }\n    pass p;",
        ] {
            assert!(leaks(body)?.is_empty(), "{body}");
        }
        for body in [
            // What it points to, a comparison and a call leave it here.
            "    int8:first = <-p;\n    pass first;",
            "    bool:none = p == NIL;\n    pass none;",
            "    drop fill(p);\n    pass NIL;",
        ] {
            assert_eq!(leaks(body)?, [2], "{body}");
        }
        Ok(())
    }

    #[test]
    fn a_struct_value_is_not_a_block_or_a_declaration() -> ProtoResult<()> {
        let src = "func:main = int32() {\n    Pair:pr = Pair { a: one, b: two };\n    int32->:w = $$m pr.a;\n    Wrap:q = Wrap { inner: Pair { a: 1i32, b: 2i32 } };\n    pass 0i32;\n};\n";
        let m = BorrowAnalyzer::with_source(src).compute_borrow_swimlanes(
            &empty_bundle(),
            "a.npk",
            "main",
        )?;
        let names: Vec<&str> = m.bindings.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["pr", "q", "w"]);
        assert_eq!(m.claims.len(), 1);
        assert_eq!(m.claims[0].binding, "pr.a");
        assert_eq!(m.claims[0].lexical_end_line, 6);
        Ok(())
    }

    #[test]
    fn chooses_a_function_in_an_impl_or_module_by_line() {
        let src = "func:first = int32() { pass 1i32; };\nimpl:Box = {\n    func:get = int32() {\n        pass 2i32;\n    };\n};\nmod:inner = { func:twice = int32() { pass 3i32; }; };\nfunc:failsafe = int32(Error:e) { exit 1i32; };\nfunc:main = int32() { exit 0i32; };\n";
        let analyzer = BorrowAnalyzer::with_source(src);
        let names: Vec<String> = analyzer.functions().into_iter().map(|f| f.name).collect();
        assert_eq!(
            names,
            ["first", "Box.get", "inner.twice", "main", "failsafe"]
        );
        assert_eq!(analyzer.choose_function(None, Some(4)), "Box.get");
        assert_eq!(analyzer.choose_function(None, Some(7)), "inner.twice");
        // Between functions, and with no position: `main`.
        assert_eq!(analyzer.choose_function(None, Some(6)), "main");
        assert_eq!(analyzer.choose_function(Some(" "), None), "main");
        assert_eq!(analyzer.choose_function(Some("first"), Some(4)), "first");
        assert_eq!(BorrowAnalyzer::new().choose_function(None, None), "main");
    }

    #[test]
    fn finds_the_function_by_its_exact_name() -> ProtoResult<()> {
        let src = "func:main2 = int32() {\n    int32:other = 1i32;\n    pass other;\n};\nfunc:main = int32() {\n    int32:mine = 2i32;\n    pass mine;\n};\n";
        let model = BorrowAnalyzer::with_source(src).compute_borrow_swimlanes(
            &empty_bundle(),
            "a.npk",
            "main",
        )?;
        let names: Vec<&str> = model.bindings.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["mine"]);
        Ok(())
    }

    #[test]
    fn borrows_fixture_has_no_false_positive_borrow_001() -> ProtoResult<()> {
        let fixtures = load_golden_fixtures()?;
        let b05 = fixtures
            .iter()
            .find(|f| f.name == "05_borrows.npk")
            .ok_or_else(|| nitpick_proto::error::NitpickProtoError::StorageOrIo {
                detail: "missing 05_borrows.npk".to_owned(),
            })?;
        let analyzer = BorrowAnalyzer::with_source(&b05.content);
        for func in analyzer.functions() {
            let model =
                analyzer.compute_borrow_swimlanes(&empty_bundle(), "05_borrows.npk", &func.name)?;
            assert!(
                model
                    .escape_violations
                    .iter()
                    .all(|d| d.code != "NITPICK-BORROW-001"),
                "unexpected BORROW-001 in {}: {:?}",
                func.name,
                model.escape_violations
            );
        }
        Ok(())
    }

    #[test]
    fn borrow_013_skips_field_names_and_wild_supports_ralloc_move_nodrop() -> ProtoResult<()> {
        let src = "func:main = int32() {\n    int32:buf = 1i32;\n    int32->:w = $$m buf;\n    int32:x = other.buf;\n    Cfg:c = Cfg{ buf: 2i32 };\n    discard(w);\n    discard(x);\n    discard(c);\n    wild int8->:p = alloc(16i64);\n    p = ralloc(p, 32i64);\n    sink(move(p));\n    nodrop wild int8->:nd = alloc(8i64);\n    discard(nd);\n    pass 0i32;\n};\n";
        let m = BorrowAnalyzer::with_source(src).compute_borrow_swimlanes(
            &empty_bundle(),
            "a.npk",
            "main",
        )?;
        assert!(
            m.escape_violations
                .iter()
                .all(|d| d.code != "NITPICK-BORROW-013"),
            "field accesses/labels must not trigger BORROW-013: {:?}",
            m.escape_violations
        );
        assert!(
            m.wild_unpaired_alloc_lines.is_empty(),
            "ralloc + move(p) and nodrop must not leak: {:?}",
            m.wild_unpaired_alloc_lines
        );
        Ok(())
    }

    #[test]
    fn wildx_direct_indexed_and_deref_writes_after_seal_or_free_are_flagged() -> ProtoResult<()> {
        let src = "func:main = int32() {\n    wildx uint8->:code = wildx_alloc(64i64);\n    wildx_seal(code);\n    code[0i32] = 90hexu8;\n    wildx_free(code);\n    <-code = 0i8;\n    pass 0i32;\n};\n";
        let m = BorrowAnalyzer::with_source(src).compute_borrow_swimlanes(
            &empty_bundle(),
            "wx_direct.npk",
            "main",
        )?;
        assert!(
            m.wildx_violations
                .iter()
                .any(|d| d.code == "NITPICK-WILDX-001"),
            "expected write-after-seal on code[0]: {:?}",
            m.wildx_violations
        );
        assert!(
            m.wildx_violations
                .iter()
                .any(|d| d.code == "NITPICK-WILDX-003"),
            "expected use-after-free on <-code: {:?}",
            m.wildx_violations
        );
        Ok(())
    }

    #[test]
    fn impl_trait_and_mod_functions_extract_parameters_and_flag_escapes() -> ProtoResult<()> {
        let src = "impl:Box = {\n    func:bad = int32->(int32:x) never fails {\n        pass (@x);\n    };\n};\n";
        let m = BorrowAnalyzer::with_source(src).compute_borrow_swimlanes(
            &empty_bundle(),
            "a.npk",
            "Box.bad",
        )?;
        assert!(
            m.bindings.iter().any(|b| b.name == "x"),
            "expected parameter x in bindings: {:?}",
            m.bindings
        );
        assert!(
            m.escape_violations
                .iter()
                .any(|d| d.code == "NITPICK-BORROW-001"),
            "expected BORROW-001 for escaping impl parameter: {:?}",
            m.escape_violations
        );
        Ok(())
    }
}
