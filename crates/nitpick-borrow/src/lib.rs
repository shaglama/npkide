#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;

use nitpick_proto::domain::{
    BindingLifecycle, BorrowClaim, BorrowSwimlaneModel, CompilerDiagnostic, LineColRange,
    NpkcAnalysisBundle,
};
use nitpick_proto::error::ProtoResult;
use nitpick_proto::ports::BorrowModelPort;
use nitpick_syntax::{declared_func_name, lex, parse_syntax_tree, LexToken, SyntaxKind};

fn byte_to_line(source: &str, byte_offset: usize) -> u32 {
    let capped = byte_offset.min(source.len());
    u32::try_from(source[..capped].bytes().filter(|&b| b == b'\n').count() + 1).unwrap_or(1)
}

fn is_owning_type(ty: &str) -> bool {
    matches!(ty, "string" | "OwnedFd" | "Buffer")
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

/// The binding a line assigns to: `p` in `wild int8->:p = alloc(64)`.
fn assigned_name<'a>(before_call: &[LexToken<'a>]) -> Option<&'a str> {
    let eq = before_call.iter().position(|t| t.kind == SyntaxKind::Eq)?;
    before_call[..eq]
        .iter()
        .rev()
        .find(|t| t.kind == SyntaxKind::Ident)
        .map(|t| t.text)
}

/// The local a line declares: `(name, type text, is_fixed)` for
/// `wild int8->:p = …`, `List<int32>:xs;`, `fixed int32:n = …`. The type may
/// span several tokens; reading only its first token missed compound types
/// entirely. `None` for lines that are not declarations.
fn declared_binding<'a>(nt: &[LexToken<'a>]) -> Option<(&'a str, String, bool)> {
    const NOT_A_DECL: &[&str] = &[
        "if", "while", "when", "for", "loop", "pick", "pass", "fail", "return", "exit", "defer",
        "func", "mod", "struct", "enum", "error", "trait", "impl", "extern", "use", "else",
    ];
    let mut start = 0;
    let mut is_fixed = false;
    while let Some(tok) = nt.get(start) {
        match tok.text {
            "fixed" => is_fixed = true,
            "wild" | "wildx" => {}
            _ => break,
        }
        start += 1;
    }
    let first = nt.get(start)?;
    if NOT_A_DECL.contains(&first.text)
        || !matches!(first.kind, SyntaxKind::Ident | SyntaxKind::Keyword)
    {
        return None;
    }
    // First top-level `:` ends the type; an `=` first means assignment.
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
        _ => return None,
    }
    let type_name: String = nt[start..colon].iter().map(|t| t.text).collect();
    Some((name.text, type_name, is_fixed))
}

/// The first name in a call's arguments: `p` in `dalloc(p =>! wild int8->)`.
fn first_name_after<'a>(arguments: &[LexToken<'a>]) -> Option<&'a str> {
    arguments
        .iter()
        .take_while(|t| !matches!(t.kind, SyntaxKind::RParen | SyntaxKind::Comma))
        .find(|t| t.kind == SyntaxKind::Ident)
        .map(|t| t.text)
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

    fn extract_function_block(&self, fn_name: &str) -> Option<(u32, String)> {
        let root = parse_syntax_tree(&self.source_text);
        for node in root.children() {
            if node.kind() != SyntaxKind::FuncDecl {
                continue;
            }
            let text = node.text().to_string();
            if declared_func_name(&text).as_deref() == Some(fn_name) {
                let start_line =
                    byte_to_line(&self.source_text, usize::from(node.text_range().start()));
                return Some((start_line, text));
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
        let mut escape_violations: Vec<CompilerDiagnostic> = Vec::new();
        // Outstanding `wild` allocations per binding, as a stack of lines:
        // a free pairs with the most recent allocation, so allocating into
        // the same name twice and freeing once leaves the first one leaked.
        let mut wild_outstanding: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        let mut wildx_states: BTreeMap<String, &'static str> = BTreeMap::new();
        let mut wildx_violations: Vec<CompilerDiagnostic> = Vec::new();

        // Count refs reported by real `npkc --dump-refs` for diagnostic enrichment
        let _has_dump_refs = !bundle.raw_escape_refs.is_empty();

        if let Some((base_line, fn_text)) = self.extract_function_block(fn_name) {
            let mut brace_depth: usize = 0;
            let mut block_end_line =
                base_line + u32::try_from(fn_text.lines().count()).unwrap_or(1);
            // Open claims by binding (for `$$m` conflicts) and every open
            // claim with the brace depth of its block, so a claim ends where
            // its block ends instead of living to the end of the function.
            let mut open_mut_claims: BTreeMap<String, (usize, u32)> = BTreeMap::new();
            let mut open_claims: Vec<(usize, usize)> = Vec::new();
            let mut claim_counter: u32 = 1;

            for (idx, line_raw) in fn_text.lines().enumerate() {
                let line_no = base_line + u32::try_from(idx).unwrap_or(0);
                let line = line_raw.trim();

                // Track local declarations & fixed/owning metadata
                let (tokens, _) = lex(line);
                let nt: Vec<_> = tokens.into_iter().filter(|t| !t.kind.is_trivia()).collect();

                // Braces are counted from tokens: a `"}"` string or a `// }`
                // comment must not close the block early.
                brace_depth += nt.iter().filter(|t| t.kind == SyntaxKind::LBrace).count();

                if let Some((name, type_name, is_fixed)) = declared_binding(&nt) {
                    bindings_map
                        .entry(name.to_owned())
                        .or_insert_with(|| BindingLifecycle {
                            name: name.to_owned(),
                            is_owning: is_owning_type(&type_name),
                            type_name,
                            is_fixed,
                            init_line: Some(line_no),
                            moved_at_line: None,
                        });
                }

                // Track move(...) sites
                for w in nt.windows(3) {
                    if w[0].text == "move" && w[1].text == "(" && w[2].kind == SyntaxKind::Ident {
                        if let Some(b) = bindings_map.get_mut(w[2].text) {
                            b.moved_at_line = Some(line_no);
                        }
                    }
                }

                // Track lexical borrows: `$$m x`, `$$i x`, `@x`
                let is_call_arg_line = nt.iter().any(|t| t.kind == SyntaxKind::LParen)
                    && nt.iter().any(|t| t.kind == SyntaxKind::RParen)
                    && !nt.windows(2).any(|w| {
                        w[0].kind == SyntaxKind::Eq
                            && matches!(w[1].kind, SyntaxKind::BorrowMut | SyntaxKind::BorrowImm)
                    });
                for i in 0..nt.len() {
                    let sigil = match nt[i].kind {
                        SyntaxKind::BorrowMut => Some("$$m"),
                        SyntaxKind::BorrowImm => Some("$$i"),
                        SyntaxKind::At => Some("@"),
                        _ => None,
                    };
                    if let (Some(sig), Some(target)) = (sigil, nt.get(i + 1)) {
                        if target.kind == SyntaxKind::Ident {
                            let id = format!("c{claim_counter}");
                            claim_counter += 1;
                            let end_line = if is_call_arg_line {
                                line_no
                            } else {
                                block_end_line
                            };
                            if sig == "$$m" && !is_call_arg_line {
                                open_mut_claims
                                    .insert(target.text.to_owned(), (claims.len(), line_no));
                            }
                            if !is_call_arg_line {
                                open_claims.push((claims.len(), brace_depth));
                            }
                            claims.push(BorrowClaim {
                                claim_id: id,
                                binding: target.text.to_owned(),
                                sigil: sig.to_owned(),
                                decl_line: line_no,
                                lexical_end_line: end_line,
                                conflicts_with: Vec::new(),
                            });
                            // Detect escaping borrow on `pass` / `return`
                            if nt
                                .first()
                                .is_some_and(|t| matches!(t.text, "pass" | "return"))
                            {
                                escape_violations.push(CompilerDiagnostic {
                                    code: "BORROW-011".to_owned(),
                                    severity: "error".to_owned(),
                                    message: format!(
                                        "second-class borrow `{sig} {}` cannot escape `{fn_name}` via return/pass",
                                        target.text
                                    ),
                                    rel_path: rel_path.to_owned(),
                                    range: LineColRange {
                                        start_line: line_no,
                                        start_col: 1,
                                        end_line: line_no,
                                        end_col: u32::try_from(line.len() + 1).unwrap_or(1),
                                    },
                                });
                            }
                        }
                    }
                }

                // Detect BORROW-013: direct read/write of binding while exclusive `$$m` claim is open
                for (borrowed, (claim_idx, open_line)) in &open_mut_claims {
                    if line_no > *open_line
                        && !nt.iter().any(|t| t.kind == SyntaxKind::DerefOp)
                        && nt.iter().any(|t| t.text == borrowed.as_str())
                        && nt.iter().any(|t| t.kind == SyntaxKind::Eq)
                    {
                        if let Some(c) = claims.get_mut(*claim_idx) {
                            let conflict_tag = format!("line:{line_no}");
                            if !c.conflicts_with.contains(&conflict_tag) {
                                c.conflicts_with.push(conflict_tag);
                            }
                        }
                        escape_violations.push(CompilerDiagnostic {
                            code: "BORROW-013".to_owned(),
                            severity: "error".to_owned(),
                            message: format!(
                                "exclusive claim `$$m {borrowed}` opened at line {open_line} conflicts with access at line {line_no}"
                            ),
                            rel_path: rel_path.to_owned(),
                            range: LineColRange {
                                start_line: line_no,
                                start_col: 1,
                                end_line: line_no,
                                end_col: u32::try_from(line.len() + 1).unwrap_or(1),
                            },
                        });
                    }
                }

                // Track `wild` allocations vs frees and the `wildx` one-way
                // W^X state machine. Calls are matched by token, so
                // `dalloc(p)` is not an `alloc(` and `a.alloc()` is a method
                // of something else; mentions inside strings never register.
                let line_range = |line_no: u32| LineColRange {
                    start_line: line_no,
                    start_col: 1,
                    end_line: line_no,
                    end_col: u32::try_from(line.len() + 1).unwrap_or(1),
                };
                for call in plain_calls(&nt) {
                    match nt[call].text {
                        "alloc" | "aalloc" | "calloc" | "ralloc" => {
                            if let Some(var) = assigned_name(&nt[..call]) {
                                wild_outstanding
                                    .entry(var.to_owned())
                                    .or_default()
                                    .push(line_no);
                            }
                        }
                        "dalloc" => {
                            if let Some(var) = first_name_after(&nt[call + 2..]) {
                                if let Some(stack) = wild_outstanding.get_mut(var) {
                                    stack.pop();
                                }
                            }
                        }
                        "wildx_alloc" => {
                            if let Some(var) = assigned_name(&nt[..call]) {
                                wildx_states.insert(var.to_owned(), "ALLOCATED_RW");
                            }
                        }
                        "wildx_seal" | "wildx_write" | "wildx_call" | "wildx_free" => {
                            let Some(var) = first_name_after(&nt[call + 2..]) else {
                                continue;
                            };
                            let state = wildx_states.get(var).copied();
                            let violation = match (nt[call].text, state) {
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
                                    range: line_range(line_no),
                                });
                            }
                            // A freed buffer stays freed; later calls are
                            // violations, not state changes.
                            if state != Some("FREED") {
                                match nt[call].text {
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

                let closes = nt.iter().filter(|t| t.kind == SyntaxKind::RBrace).count();
                if closes > 0 {
                    brace_depth = brace_depth.saturating_sub(closes);
                    if brace_depth == 0 {
                        block_end_line = line_no;
                    }
                    // Claims opened in a block that just closed end here,
                    // and stop conflicting with later statements.
                    let mut still_open = Vec::new();
                    for (claim_idx, claim_depth) in open_claims.drain(..) {
                        if claim_depth > brace_depth {
                            if let Some(claim) = claims.get_mut(claim_idx) {
                                claim.lexical_end_line = line_no;
                            }
                            open_mut_claims.retain(|_, (idx, _)| *idx != claim_idx);
                        } else {
                            still_open.push((claim_idx, claim_depth));
                        }
                    }
                    open_claims = still_open;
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
}
