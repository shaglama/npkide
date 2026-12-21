#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::{BTreeMap, BTreeSet};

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
        let mut wild_allocs: Vec<(String, u32)> = Vec::new();
        let mut wild_frees: BTreeSet<String> = BTreeSet::new();
        let mut wildx_states: BTreeMap<String, &'static str> = BTreeMap::new();
        let mut wildx_violations: Vec<CompilerDiagnostic> = Vec::new();

        // Count refs reported by real `npkc --dump-refs` for diagnostic enrichment
        let _has_dump_refs = !bundle.raw_escape_refs.is_empty();

        if let Some((base_line, fn_text)) = self.extract_function_block(fn_name) {
            let mut brace_depth: usize = 0;
            let mut block_end_line =
                base_line + u32::try_from(fn_text.lines().count()).unwrap_or(1);
            let mut open_mut_claims: BTreeMap<String, (usize, u32)> = BTreeMap::new();
            let mut claim_counter: u32 = 1;

            for (idx, line_raw) in fn_text.lines().enumerate() {
                let line_no = base_line + u32::try_from(idx).unwrap_or(0);
                let line = line_raw.trim();
                if line.contains('{') {
                    brace_depth += line.matches('{').count();
                }

                // Track local declarations & fixed/owning metadata
                let (tokens, _) = lex(line);
                let nt: Vec<_> = tokens.into_iter().filter(|t| !t.kind.is_trivia()).collect();

                let mut is_fixed = false;
                let mut start_idx = 0;
                if nt.first().is_some_and(|t| t.text == "fixed") {
                    is_fixed = true;
                    start_idx = 1;
                }
                if let (Some(ty), Some(colon), Some(name)) = (
                    nt.get(start_idx),
                    nt.get(start_idx + 1),
                    nt.get(start_idx + 2),
                ) {
                    if colon.kind == SyntaxKind::Colon
                        && name.kind == SyntaxKind::Ident
                        && !matches!(ty.text, "func" | "mod" | "struct" | "enum" | "error")
                    {
                        bindings_map.entry(name.text.to_owned()).or_insert_with(|| {
                            BindingLifecycle {
                                name: name.text.to_owned(),
                                type_name: ty.text.to_owned(),
                                is_owning: is_owning_type(ty.text),
                                is_fixed,
                                init_line: Some(line_no),
                                moved_at_line: None,
                            }
                        });
                    }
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
                let is_call_arg_line =
                    line.contains('(') && line.contains(')') && !line.contains("= $$");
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
                            claims.push(BorrowClaim {
                                claim_id: id,
                                binding: target.text.to_owned(),
                                sigil: sig.to_owned(),
                                decl_line: line_no,
                                lexical_end_line: end_line,
                                conflicts_with: Vec::new(),
                            });
                            // Detect escaping borrow on `pass` / `return` / `fail`
                            if line.starts_with("pass ") || line.starts_with("return ") {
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
                        && !line.contains("<-")
                        && nt.iter().any(|t| t.text == borrowed.as_str())
                        && line.contains('=')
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

                // Track `wild` allocations vs frees. Calls are matched by
                // token, so `dalloc(p)` is not an `alloc(` and `a.alloc()` is a
                // method of something else.
                for call in plain_calls(&nt) {
                    match nt[call].text {
                        "alloc" | "aalloc" | "calloc" | "ralloc" => {
                            if let Some(var) = assigned_name(&nt[..call]) {
                                wild_allocs.push((var.to_owned(), line_no));
                            }
                        }
                        "dalloc" => {
                            if let Some(var) = first_name_after(&nt[call + 2..]) {
                                wild_frees.insert(var.to_owned());
                            }
                        }
                        _ => {}
                    }
                }

                // Track `wildx` one-way W^X state machine
                if line.contains("wildx_alloc(") {
                    if let Some(lhs) = line.split('=').next() {
                        let var = lhs.split(':').next_back().unwrap_or("wx").trim().to_owned();
                        wildx_states.insert(var, "ALLOCATED_RW");
                    }
                }
                if line.contains("wildx_seal(") {
                    if let Some(after) = line.split("wildx_seal(").nth(1) {
                        let var = after
                            .split([')', ','])
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_owned();
                        wildx_states.insert(var, "SEALED_RX");
                    }
                }
                if line.contains("wildx_write(") {
                    if let Some(after) = line.split("wildx_write(").nth(1) {
                        let var = after.split([')', ',']).next().unwrap_or("").trim();
                        if wildx_states.get(var) == Some(&"SEALED_RX") {
                            wildx_violations.push(CompilerDiagnostic {
                                code: "NITPICK-WILDX-001".to_owned(),
                                severity: "error".to_owned(),
                                message: format!("write-after-seal on `wildx` buffer `{var}`"),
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
                if line.contains("wildx_call(") {
                    if let Some(after) = line.split("wildx_call(").nth(1) {
                        let var = after.split([')', ',']).next().unwrap_or("").trim();
                        if wildx_states.get(var) == Some(&"ALLOCATED_RW") {
                            wildx_violations.push(CompilerDiagnostic {
                                code: "NITPICK-WILDX-002".to_owned(),
                                severity: "error".to_owned(),
                                message: format!("call-before-seal on `wildx` buffer `{var}`"),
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
                if line.contains("wildx_free(") {
                    if let Some(after) = line.split("wildx_free(").nth(1) {
                        let var = after
                            .split([')', ','])
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_owned();
                        wildx_states.insert(var, "FREED");
                    }
                }

                if line.contains('}') {
                    let closes = line.matches('}').count();
                    brace_depth = brace_depth.saturating_sub(closes);
                    if brace_depth == 0 {
                        block_end_line = line_no;
                    }
                }
            }
        }

        let wild_unpaired_alloc_lines: Vec<u32> = wild_allocs
            .into_iter()
            .filter(|(name, _)| !wild_frees.contains(name))
            .map(|(_, line)| line)
            .collect();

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
