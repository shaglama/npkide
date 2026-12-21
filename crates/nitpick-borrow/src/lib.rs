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
    declared_func_name, lex, parse_syntax_tree, LexToken, LineIndex, SyntaxKind, SyntaxNode,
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
            | SyntaxKind::PlusPercentEq
            | SyntaxKind::MinusPercentEq
            | SyntaxKind::StarPercentEq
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

/// Splits the function body tokens (starting from its opening `{`) into logical
/// statement chunks ending on top-level `;`, `{`, or `}`.
fn split_body_statements<'a>(body_tokens: &[LexToken<'a>]) -> Vec<Vec<LexToken<'a>>> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    for &tok in body_tokens {
        match tok.kind {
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
    pub fn function_names(&self) -> Vec<String> {
        let root = parse_syntax_tree(&self.source_text);
        let mut names = Vec::new();
        let mut has_failsafe = false;
        for node in root.children() {
            if node.kind() != SyntaxKind::FuncDecl {
                continue;
            }
            if let Some(name) = declared_func_name(&node.text().to_string()) {
                if name == "failsafe" {
                    has_failsafe = true;
                } else if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        if has_failsafe {
            names.push("failsafe".to_owned());
        }
        names
    }

    fn find_function_node(&self, fn_name: &str) -> Option<SyntaxNode> {
        let root = parse_syntax_tree(&self.source_text);
        for node in root.children() {
            if node.kind() != SyntaxKind::FuncDecl {
                continue;
            }
            if declared_func_name(&node.text().to_string()).as_deref() == Some(fn_name) {
                return Some(node);
            }
        }
        None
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
        let mut borrow_locals: BTreeSet<String> = BTreeSet::new();
        let mut escape_violations: Vec<CompilerDiagnostic> = Vec::new();
        let mut wild_outstanding: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        let mut wildx_states: BTreeMap<String, &'static str> = BTreeMap::new();
        let mut wildx_violations: Vec<CompilerDiagnostic> = Vec::new();

        let _has_dump_refs = !bundle.raw_escape_refs.is_empty();
        let file_lines = LineIndex::new(&self.source_text);

        if let Some(fn_node) = self.find_function_node(fn_name) {
            for child in fn_node.children() {
                if child.kind() == SyntaxKind::ParamList {
                    extract_params(&child, &file_lines, &mut bindings_map, &mut nodrop_bindings);
                    break;
                }
            }

            let fn_base = usize::from(fn_node.text_range().start());
            let fn_end = usize::from(fn_node.text_range().end());
            let mut block_end_line = file_lines.line(fn_end.saturating_sub(1));
            let fn_text = fn_node.text().to_string();
            let (all_tokens, _) = lex(&fn_text);
            let nt_all: Vec<_> = all_tokens
                .into_iter()
                .filter(|t| !t.kind.is_trivia())
                .collect();

            // Start scanning at the function body's opening `{`.
            let body_start_idx = nt_all.iter().position(|t| t.kind == SyntaxKind::LBrace);
            let body_tokens = body_start_idx.map_or(&[][..], |idx| &nt_all[idx..]);
            let stmts = split_body_statements(body_tokens);

            let mut brace_depth: usize = 0;
            let mut open_mut_claims: BTreeMap<String, (usize, u32)> = BTreeMap::new();
            let mut open_claims: Vec<(usize, usize)> = Vec::new();
            let mut claim_counter: u32 = 1;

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
                    let mut still_open = Vec::new();
                    for (claim_idx, claim_depth) in open_claims.drain(..) {
                        if claim_depth > brace_depth {
                            if let Some(claim) = claims.get_mut(claim_idx) {
                                claim.lexical_end_line = stmt_line;
                            }
                            open_mut_claims.retain(|_, (idx, _)| *idx != claim_idx);
                        } else {
                            still_open.push((claim_idx, claim_depth));
                        }
                    }
                    open_claims = still_open;
                    continue;
                }

                // Track local declarations & fixed/owning/nodrop metadata.
                let mut declared_name: Option<&str> = None;
                if let Some(parsed) = declared_binding(stmt, false) {
                    declared_name = Some(parsed.name);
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

                // Track lexical borrows: `$$m x`, `$$i x`, `@x`.
                let mut stmt_assigned_borrow = false;
                for i in 0..stmt.len() {
                    let sigil = match stmt[i].kind {
                        SyntaxKind::BorrowMut => Some("$$m"),
                        SyntaxKind::BorrowImm => Some("$$i"),
                        SyntaxKind::At => Some("@"),
                        _ => None,
                    };
                    if let (Some(sig), Some(target)) = (sigil, stmt.get(i + 1)) {
                        if target.kind == SyntaxKind::Ident {
                            let id = format!("c{claim_counter}");
                            claim_counter += 1;
                            let in_call = inside_call_args(stmt, i);
                            let claim_line = file_lines.line(fn_base + stmt[i].start as usize);
                            let end_line = if in_call {
                                stmt_end_line
                            } else {
                                block_end_line
                            };
                            if sig == "$$m" && !in_call {
                                open_mut_claims
                                    .insert(target.text.to_owned(), (claims.len(), claim_line));
                            }
                            if !in_call {
                                open_claims.push((claims.len(), brace_depth));
                                stmt_assigned_borrow = true;
                            }
                            claims.push(BorrowClaim {
                                claim_id: id,
                                binding: target.text.to_owned(),
                                sigil: sig.to_owned(),
                                decl_line: claim_line,
                                lexical_end_line: end_line,
                                conflicts_with: Vec::new(),
                            });
                            // BORROW-011: only direct top-level borrow return, never a call arg.
                            if is_return_stmt && !in_call {
                                escape_violations.push(CompilerDiagnostic {
                                    code: "BORROW-011".to_owned(),
                                    severity: "error".to_owned(),
                                    message: format!(
                                        "second-class borrow `{sig} {}` cannot escape `{fn_name}` via return/pass",
                                        target.text
                                    ),
                                    rel_path: rel_path.to_owned(),
                                    range: token_span(
                                        &file_lines,
                                        fn_base,
                                        stmt[i].start,
                                        target.end,
                                    ),
                                });
                            }
                        }
                    }
                }

                // Track locals holding a second-class borrow (`int32->:w = $$m buf;`).
                if stmt_assigned_borrow {
                    if let Some(lhs) = declared_name.or_else(|| assigned_name(stmt)) {
                        borrow_locals.insert(lhs.to_owned());
                    }
                }

                // BORROW-011: returning a local that holds a borrow (`pass w;` or `pass (w);`),
                // excluding dereferences (`pass (<-w);`) and function calls (`pass sum(w);`).
                if is_return_stmt && !borrow_locals.is_empty() {
                    let expr_tokens: Vec<_> = stmt[1..]
                        .iter()
                        .take_while(|t| t.kind != SyntaxKind::Semi)
                        .filter(|t| !matches!(t.kind, SyntaxKind::LParen | SyntaxKind::RParen))
                        .copied()
                        .collect();
                    if expr_tokens.len() == 1
                        && expr_tokens[0].kind == SyntaxKind::Ident
                        && borrow_locals.contains(expr_tokens[0].text)
                    {
                        escape_violations.push(CompilerDiagnostic {
                            code: "BORROW-011".to_owned(),
                            severity: "error".to_owned(),
                            message: format!(
                                "second-class borrow binding `{}` cannot escape `{fn_name}` via return/pass",
                                expr_tokens[0].text
                            ),
                            rel_path: rel_path.to_owned(),
                            range: token_span(
                                &file_lines,
                                fn_base,
                                expr_tokens[0].start,
                                expr_tokens[0].end,
                            ),
                        });
                    }
                }

                // BORROW-013: direct read or write of a binding while an exclusive `$$m`
                // claim on it is still open. Skip `.field` member accesses and `field:` labels.
                for (borrowed, (claim_idx, open_line)) in &open_mut_claims {
                    if stmt_line <= *open_line {
                        continue;
                    }
                    let conflict_tok = stmt.iter().enumerate().find_map(|(k, t)| {
                        if t.kind != SyntaxKind::Ident || t.text != borrowed.as_str() {
                            return None;
                        }
                        if k > 0 && stmt[k - 1].kind == SyntaxKind::Dot {
                            return None;
                        }
                        if stmt
                            .get(k + 1)
                            .is_some_and(|next| next.kind == SyntaxKind::Colon)
                        {
                            return None;
                        }
                        Some(*t)
                    });
                    if let Some(tok) = conflict_tok {
                        let conflict_line = file_lines.line(fn_base + tok.start as usize);
                        if let Some(c) = claims.get_mut(*claim_idx) {
                            let conflict_tag = format!("line:{conflict_line}");
                            if !c.conflicts_with.contains(&conflict_tag) {
                                c.conflicts_with.push(conflict_tag);
                            }
                        }
                        escape_violations.push(CompilerDiagnostic {
                            code: "BORROW-013".to_owned(),
                            severity: "error".to_owned(),
                            message: format!(
                                "exclusive claim `$$m {borrowed}` opened at line {open_line} conflicts with access at line {conflict_line}"
                            ),
                            rel_path: rel_path.to_owned(),
                            range: token_span(&file_lines, fn_base, tok.start, tok.end),
                        });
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

        Ok(BorrowSwimlaneModel {
            fn_name: fn_name.to_owned(),
            claims,
            bindings: bindings_map.into_values().collect(),
            escape_violations,
            wild_unpaired_alloc_lines,
            wildx_violations,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_testkit::load_golden_fixtures;

    fn empty_bundle() -> NpkcAnalysisBundle {
        NpkcAnalysisBundle {
            clean_exit: true,
            diagnostics: Vec::new(),
            reach_arms: Vec::new(),
            raw_escape_refs: String::new(),
            smt_rows: Vec::new(),
            emitted_ll_path: None,
        }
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
        assert!(m13.escape_violations.iter().any(|d| d.code == "BORROW-013"));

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
            m.escape_violations.iter().all(|d| d.code != "BORROW-013"),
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
    fn borrows_fixture_has_no_false_positive_borrow_011() -> ProtoResult<()> {
        let fixtures = load_golden_fixtures()?;
        let b05 = fixtures
            .iter()
            .find(|f| f.name == "05_borrows.npk")
            .ok_or_else(|| nitpick_proto::error::NitpickProtoError::StorageOrIo {
                detail: "missing 05_borrows.npk".to_owned(),
            })?;
        let analyzer = BorrowAnalyzer::with_source(&b05.content);
        for func in analyzer.function_names() {
            let model =
                analyzer.compute_borrow_swimlanes(&empty_bundle(), "05_borrows.npk", &func)?;
            assert!(
                model
                    .escape_violations
                    .iter()
                    .all(|d| d.code != "BORROW-011"),
                "unexpected BORROW-011 in {func}: {:?}",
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
            m.escape_violations.iter().all(|d| d.code != "BORROW-013"),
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
}
