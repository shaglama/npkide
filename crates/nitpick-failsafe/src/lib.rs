#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::{BTreeMap, BTreeSet};

use nitpick_proto::domain::{
    ArmStatus, DeferHazard, FailsafeArmCategory, FailsafeReachabilityDag, FileSpan, LineColRange,
    NpkcAnalysisBundle, SystemFailsafeError, TextEditHunk, WitnessChain, WitnessHop,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::FailsafeGraphPort;
use nitpick_syntax::{declared_func_name, lex, parse_syntax_tree, LineIndex, SyntaxKind};

fn classify_error_id(error_id: &str) -> FailsafeArmCategory {
    let quoted = format!("\"{error_id}\"");
    if let Ok(sys) = serde_json::from_str::<SystemFailsafeError>(&quoted) {
        if sys.is_unconditional_floor() {
            FailsafeArmCategory::UnconditionalSystem
        } else {
            FailsafeArmCategory::ConditionalSystem
        }
    } else {
        FailsafeArmCategory::UserError
    }
}

/// Whether a statement divides by something that could be zero. A division
/// by a non-zero literal cannot trap, and a `/` inside a string or comment is
/// not a division.
/// The digit run of an integer literal: everything before a base marker
/// (`hex`/`bin`/`oct`/`tri`), or the leading decimal run otherwise. Reading
/// only a decimal prefix would call `0FFhexu8` zero.
fn literal_digits(literal: &str) -> &str {
    for marker in ["hex", "bin", "oct", "tri"] {
        if let Some(pos) = literal.find(marker) {
            return &literal[..pos];
        }
    }
    let end = literal
        .find(|c: char| !(c.is_ascii_digit() || c == '_'))
        .unwrap_or(literal.len());
    &literal[..end]
}

/// Whether an integer literal's value is known to be nonzero. In every base
/// the language writes, zero is written with `0` digits alone.
fn literal_is_nonzero(literal: &str) -> bool {
    literal_digits(literal)
        .chars()
        .any(|c| c != '0' && c != '_')
}

fn has_risky_division(statement: &str) -> bool {
    let (tokens, _) = lex(statement);
    let code: Vec<_> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    code.iter().enumerate().any(|(i, tok)| {
        tok.kind == SyntaxKind::Slash
            && i > 0
            && code.get(i + 1).is_none_or(|divisor| {
                let nonzero_literal =
                    matches!(divisor.kind, SyntaxKind::IntLit) && literal_is_nonzero(divisor.text);
                !nonzero_literal
            })
    })
}

fn has_trap_operator(statement: &str) -> bool {
    lex(statement)
        .0
        .iter()
        .any(|t| matches!(t.kind, SyntaxKind::TrapUnwrap | SyntaxKind::TrapPanic))
}

/// The process status a decimal `exit` literal produces. `300i32` is status
/// 44, which is what the operating system reports. Base-suffixed literals
/// (`0FFhexu8`) are left unnamed: a failsafe arm's code is a decimal literal.
fn decimal_status(literal: &str) -> Option<u8> {
    let mut rest = literal.chars().peekable();
    let mut digits = String::new();
    while let Some(ch) = rest.peek().copied() {
        if ch.is_ascii_digit() {
            digits.push(ch);
            rest.next();
        } else if ch == '_' {
            rest.next();
        } else {
            break;
        }
    }
    if digits.is_empty() {
        return None;
    }
    let suffix: String = rest.collect();
    // A base marker anywhere after the digit prefix (`0FFhexu8` leaves the
    // suffix `FFhexu8`) means this is not a decimal literal.
    if ["hex", "bin", "oct", "tri"]
        .iter()
        .any(|marker| suffix.contains(marker))
    {
        return None;
    }
    let value: u64 = digits.parse().ok()?;
    u8::try_from(value & 0xff).ok()
}

fn code_tokens(text: &str) -> Vec<nitpick_syntax::LexToken<'_>> {
    lex(text)
        .0
        .into_iter()
        .filter(|tok| !tok.kind.is_trivia())
        .collect()
}

/// Every literal `exit` status in `text`, in source order. Comments are
/// trivia, so the word "exit" inside one is not a statement.
fn exit_statuses(text: &str) -> Vec<u8> {
    let code = code_tokens(text);
    let mut out = Vec::new();
    for (i, tok) in code.iter().enumerate() {
        if tok.kind != SyntaxKind::Keyword || tok.text != "exit" {
            continue;
        }
        let mut next = i + 1;
        if code.get(next).is_some_and(|t| t.kind == SyntaxKind::LParen) {
            next += 1;
        }
        if let Some(status) = code
            .get(next)
            .filter(|t| t.kind == SyntaxKind::IntLit)
            .and_then(|t| decimal_status(t.text))
        {
            out.push(status);
        }
    }
    out
}

/// Names in a `pick` arm, without a `*` pattern. `None` when the arm is the
/// wildcard or has no name: that exit status does not identify one error.
fn named_arm(arm_text: &str) -> Option<Vec<String>> {
    let code = code_tokens(arm_text);
    let open = code.iter().position(|t| t.kind == SyntaxKind::LParen)?;
    let mut names = Vec::new();
    let mut current = String::new();
    let mut depth = 1usize;
    let mut wildcard = false;
    for tok in code.iter().skip(open + 1) {
        match tok.kind {
            SyntaxKind::LParen => {
                depth += 1;
                current.push_str(tok.text);
            }
            SyntaxKind::RParen => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                current.push_str(tok.text);
            }
            SyntaxKind::Comma if depth == 1 => {
                if !current.is_empty() {
                    names.push(std::mem::take(&mut current));
                }
            }
            SyntaxKind::Star if depth == 1 => wildcard = true,
            _ => current.push_str(tok.text),
        }
    }
    if !current.is_empty() {
        names.push(current);
    }
    if wildcard || names.is_empty() {
        None
    } else {
        Some(names)
    }
}

/// The failsafe arm whose `exit` is this process status, when that status
/// belongs to exactly one named arm and to no `exit` outside those arms.
/// Several names written in the one arm are joined with ", ". A status the
/// `*` arm also uses, or that `main` (or any other function) exits with, is
/// unnamed: the exit alone does not say which error it was.
pub fn failsafe_arm_for_exit(source: &str, exit_code: i32) -> Option<String> {
    let status = u8::try_from(exit_code).ok()?;
    let root = parse_syntax_tree(source);
    let mut arms: Vec<(u8, Vec<String>)> = Vec::new();
    let mut wildcards: Vec<u8> = Vec::new();
    let mut outside: Vec<u8> = Vec::new();
    for node in root.children() {
        let text = node.text().to_string();
        if node.kind() != SyntaxKind::FuncDecl
            || declared_func_name(&text).as_deref() != Some("failsafe")
        {
            outside.extend(exit_statuses(&text));
            continue;
        }
        let mut in_arms = Vec::new();
        for sub in node.descendants() {
            if sub.kind() != SyntaxKind::PickArm {
                continue;
            }
            let arm = sub.text().to_string();
            let codes = exit_statuses(&arm);
            in_arms.extend(codes.iter().copied());
            if let Some(&code) = codes.first() {
                match named_arm(&arm) {
                    Some(names) => arms.push((code, names)),
                    None => wildcards.push(code),
                }
            }
        }
        let mut remaining = exit_statuses(&text);
        for code in in_arms {
            if let Some(pos) = remaining.iter().position(|item| *item == code) {
                remaining.remove(pos);
            }
        }
        outside.extend(remaining);
    }
    if outside.contains(&status) || wildcards.contains(&status) {
        return None;
    }
    let matching: Vec<&Vec<String>> = arms
        .iter()
        .filter(|(code, _)| *code == status)
        .map(|(_, names)| names)
        .collect();
    let [only] = matching.as_slice() else {
        return None;
    };
    Some(only.join(", "))
}

#[derive(Debug, Default)]
pub struct FailsafeGraphAnalyzer {
    source_uri: String,
    source_text: String,
}

struct FailsafeInspection {
    failsafe_span: FileSpan,
    covered: BTreeMap<String, Option<u8>>,
    wildcard_line: u32,
    defer_hazards: Vec<DeferHazard>,
    witness_paths: Vec<WitnessChain>,
}

impl FailsafeGraphAnalyzer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_source(source_uri: impl Into<String>, source_text: impl Into<String>) -> Self {
        Self {
            source_uri: source_uri.into(),
            source_text: source_text.into(),
        }
    }

    fn inspect_failsafe_and_hazards(&self) -> FailsafeInspection {
        let mut failsafe_span = FileSpan {
            uri: self.source_uri.clone(),
            start_line: 1,
            end_line: 1,
        };
        let mut covered: BTreeMap<String, Option<u8>> = BTreeMap::new();
        let mut wildcard_line: u32 = 1;
        let mut defer_hazards = Vec::new();
        let mut witness_paths = Vec::new();

        if self.source_text.is_empty() {
            return FailsafeInspection {
                failsafe_span,
                covered,
                wildcard_line,
                defer_hazards,
                witness_paths,
            };
        }

        let root = parse_syntax_tree(&self.source_text);
        let lines = LineIndex::new(&self.source_text);
        for node in root.children() {
            if node.kind() != SyntaxKind::FuncDecl {
                continue;
            }
            let text = node.text().to_string();
            let start_line = lines.line(usize::from(node.text_range().start()));
            let end_line = lines.line(usize::from(node.text_range().end()));
            let declared = declared_func_name(&text);

            if declared.as_deref() == Some("failsafe") {
                failsafe_span = FileSpan {
                    uri: self.source_uri.clone(),
                    start_line,
                    end_line,
                };
                for sub in node.descendants() {
                    if sub.kind() == SyntaxKind::PickArm {
                        let arm_text = sub.text().to_string();
                        let arm_line = lines.line(usize::from(sub.text_range().start()));
                        if let Some(open) = arm_text.find('(') {
                            if let Some(close) = arm_text[open..].find(')') {
                                let pat = arm_text[open + 1..open + close].trim();
                                if pat == "*" {
                                    wildcard_line = arm_line;
                                } else {
                                    // The word "exit" in a comment is not the statement.
                                    let exit_code = exit_statuses(&arm_text).into_iter().next();
                                    for name in pat.split(',') {
                                        let id = name.trim();
                                        if !id.is_empty() {
                                            covered.insert(id.to_owned(), exit_code);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                // Detect defer hazards & trap sites
                let fn_name = declared.unwrap_or_else(|| "fn".to_owned());
                let mut defer_line: Option<u32> = None;
                let mut trap_site: Option<(u32, String)> = None;
                for sub in node.descendants() {
                    if sub.kind() == SyntaxKind::DeferStmt && defer_line.is_none() {
                        defer_line = Some(lines.line(usize::from(sub.text_range().start())));
                    }
                    if sub.kind() == SyntaxKind::Stmt {
                        let st = sub.text().to_string();
                        let divides = has_risky_division(&st);
                        if divides || has_trap_operator(&st) {
                            let ln = lines.line(usize::from(sub.text_range().start()));
                            if trap_site.is_none() {
                                trap_site = Some((ln, st.trim().to_owned()));
                            }
                            if divides {
                                witness_paths.push(WitnessChain {
                                    error_id: "DivByZero".to_owned(),
                                    hops: vec![WitnessHop {
                                        fn_name: fn_name.clone(),
                                        uri: self.source_uri.clone(),
                                        line: ln,
                                        expr: st.trim().to_owned(),
                                        smt_discharged: None,
                                    }],
                                });
                            }
                        }
                    }
                }
                // A trap above the `defer` cannot bypass it: the defer has
                // not been registered yet when that line runs.
                if let (Some(dl), Some((tl, expr))) = (defer_line, trap_site) {
                    if tl > dl {
                        defer_hazards.push(DeferHazard {
                            fn_name,
                            uri: self.source_uri.clone(),
                            defer_line: dl,
                            trap_line: tl,
                            trap_expr: expr,
                            warning: "defer block is bypassed if this expression traps straight to `failsafe`".to_owned(),
                        });
                    }
                }
            }
        }

        FailsafeInspection {
            failsafe_span,
            covered,
            wildcard_line,
            defer_hazards,
            witness_paths,
        }
    }
}

fn extract_missing_from_diagnostics(bundle: &NpkcAnalysisBundle) -> Vec<String> {
    let mut missing = Vec::new();
    for d in &bundle.diagnostics {
        if d.code == "NITPICK-REACH-002" {
            // Message format: `failsafe` does not name `<mod.Err>`, which can reach it
            if let Some(pos) = d.message.find("does not name `") {
                let rest = &d.message[pos + "does not name `".len()..];
                if let Some(end) = rest.find('`') {
                    missing.push(rest[..end].to_owned());
                }
            }
        }
    }
    missing
}

impl FailsafeGraphPort for FailsafeGraphAnalyzer {
    fn compute_failsafe_dag(
        &self,
        bundle: &NpkcAnalysisBundle,
        error_filter: Option<&str>,
    ) -> ProtoResult<FailsafeReachabilityDag> {
        let FailsafeInspection {
            failsafe_span,
            covered,
            wildcard_line: _,
            defer_hazards,
            witness_paths,
        } = self.inspect_failsafe_and_hazards();

        let mut required_set: BTreeSet<String> = bundle.reach_arms.iter().cloned().collect();
        for missing_diag in extract_missing_from_diagnostics(bundle) {
            required_set.insert(missing_diag);
        }

        let mut required_arms = Vec::new();
        let mut missing_arms = Vec::new();

        for err_id in &required_set {
            if let Some(filter) = error_filter {
                if !err_id.contains(filter) {
                    continue;
                }
            }
            let short_name = err_id.rsplit('.').next().unwrap_or(err_id);
            let exit_code = covered
                .get(err_id)
                .or_else(|| covered.get(short_name))
                .copied()
                .flatten();
            let is_covered = covered.contains_key(err_id) || covered.contains_key(short_name);
            if !is_covered {
                missing_arms.push(err_id.clone());
            }
            required_arms.push(ArmStatus {
                error_id: err_id.clone(),
                category: classify_error_id(err_id),
                covered_in_pick: is_covered,
                exit_code,
            });
        }

        let mut dead_arms = Vec::new();
        if !required_set.is_empty() {
            for arm_name in covered.keys() {
                let matches_any = required_set
                    .iter()
                    .any(|r| r == arm_name || r.rsplit('.').next() == Some(arm_name.as_str()));
                if !matches_any {
                    dead_arms.push(arm_name.clone());
                }
            }
        }

        Ok(FailsafeReachabilityDag {
            failsafe_span,
            required_arms,
            missing_arms,
            dead_arms,
            witness_paths,
            defer_hazards,
        })
    }

    fn synthesize_failsafe_arms(
        &self,
        dag: &FailsafeReachabilityDag,
        default_exit_code: u8,
    ) -> ProtoResult<Vec<TextEditHunk>> {
        if default_exit_code == 0 {
            return Err(NitpickProtoError::StorageOrIo {
                detail: "NITPICK-REACH-004: failsafe exit code must be in 1..=255".to_owned(),
            });
        }
        if dag.missing_arms.is_empty() {
            return Ok(Vec::new());
        }
        let wildcard_line = self.inspect_failsafe_and_hazards().wildcard_line;
        let insert_line = if wildcard_line > 1 {
            wildcard_line
        } else {
            dag.failsafe_span.end_line.saturating_sub(1).max(1)
        };
        let snippet: String = dag
            .missing_arms
            .iter()
            .map(|arm| format!("        ({arm}) {{ exit {default_exit_code}i32; }},\n"))
            .collect();
        Ok(vec![TextEditHunk {
            range: LineColRange {
                start_line: insert_line,
                start_col: 1,
                end_line: insert_line,
                end_col: 1,
            },
            new_text: snippet,
        }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_function_names_and_divisions_by_token() -> ProtoResult<()> {
        // `failsafe_log` is not the failsafe; only `b / d` can divide by zero.
        let src = "func:failsafe_log = int32(Error:e) {\n    pick (e) { (Ghost) { exit 3i32; }, (*) { exit 4i32; } }\n};\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (E9) { exit 9i32; },\n        (*) { exit 99i32; }\n    }\n};\nfunc:work = int32(int32:b, int32:d) {\n    int32:half = b / 2i32;\n    string:s = \"a / b\";\n    int32:q = b / d;\n    pass q;\n};\n";
        let bundle = NpkcAnalysisBundle {
            clean_exit: true,
            diagnostics: Vec::new(),
            reach_arms: vec!["E9".to_owned()],
            raw_escape_refs: String::new(),
            smt_rows: Vec::new(),
            emitted_ll_path: None,
        };
        let dag = FailsafeGraphAnalyzer::with_source("file:///a.npk", src)
            .compute_failsafe_dag(&bundle, None)?;
        assert_eq!(dag.failsafe_span.start_line, 4);
        assert!(dag.missing_arms.is_empty());
        assert!(dag.dead_arms.is_empty());
        let division_lines: Vec<u32> = dag
            .witness_paths
            .iter()
            .flat_map(|w| w.hops.iter().map(|h| h.line))
            .collect();
        assert_eq!(division_lines, vec![13]);
        Ok(())
    }
    use nitpick_oracle::{discover_npkc, NpkcOracle};
    use nitpick_proto::domain::ShadowWorkspaceSnapshot;
    use nitpick_proto::ports::CompilerOraclePort;
    use std::fs;
    use std::path::Path;

    fn apply_line_insert(source: &str, hunk: &TextEditHunk) -> String {
        let mut lines: Vec<String> = source.lines().map(|l| format!("{l}\n")).collect();
        let idx = hunk.range.start_line.saturating_sub(1) as usize;
        lines.insert(idx.min(lines.len()), hunk.new_text.clone());
        lines.concat()
    }

    #[tokio::test]
    async fn synthesized_arm_makes_real_npkc_accept_reach_002_fixture() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
            return Ok(());
        }
        let src_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("npk")
            .join("17_err_reach_002_missing_arm.npk");
        let source = fs::read_to_string(src_path).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        fs::write(dir.path().join("err_reach_002.npk"), &source).map_err(|e| {
            NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            }
        })?;

        let oracle = NpkcOracle::new("err_reach_002.npk");
        let first = oracle
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: dir.path().display().to_string(),
                unsaved_buffers: BTreeMap::new(),
                extra_picky_no_wildx: false,
            })
            .await?;
        assert!(!first.clean_exit);

        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/err_reach_002.npk", &source);
        let dag = analyzer.compute_failsafe_dag(&first, None)?;
        assert!(
            dag.missing_arms.contains(&"err_reach_002.EBoom".to_owned()),
            "missing_arms={:?}, diags={:?}",
            dag.missing_arms,
            first.diagnostics
        );

        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        assert_eq!(edits.len(), 1);
        let patched = apply_line_insert(&source, &edits[0]);

        let mut unsaved = BTreeMap::new();
        unsaved.insert("err_reach_002.npk".to_owned(), patched);
        let second = oracle
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: dir.path().display().to_string(),
                unsaved_buffers: unsaved,
                extra_picky_no_wildx: false,
            })
            .await?;
        assert!(
            second.clean_exit,
            "expected patched reach.npk to compile cleanly, got: {:?}",
            second.diagnostics
        );
        Ok(())
    }

    #[test]
    fn detects_defer_hazard_with_trap() {
        let src = "func:run = int32() {\n    defer { close_fd(); }\n    int32:x = read_it() ?! E9;\n    pass x;\n};\n";
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/run.npk", src);
        let dag = analyzer
            .compute_failsafe_dag(
                &NpkcAnalysisBundle {
                    clean_exit: true,
                    diagnostics: Vec::new(),
                    reach_arms: vec!["Unreachable".to_owned()],
                    raw_escape_refs: String::new(),
                    smt_rows: Vec::new(),
                    emitted_ll_path: None,
                },
                None,
            )
            .ok();
        assert!(dag.is_some_and(|d| d.defer_hazards.len() == 1));
    }

    #[test]
    fn exit_code_comes_from_the_statement_not_a_comment() -> ProtoResult<()> {
        let src = "func:failsafe = int32(Error:e) {\n    pick (e) {\n        (E9) { // must exit nonzero\n            exit 9i32;\n        },\n        (*) { exit 4i32; }\n    }\n};\n";
        let dag = FailsafeGraphAnalyzer::with_source("file:///a.npk", src).compute_failsafe_dag(
            &NpkcAnalysisBundle {
                clean_exit: true,
                diagnostics: Vec::new(),
                reach_arms: vec!["E9".to_owned()],
                raw_escape_refs: String::new(),
                smt_rows: Vec::new(),
                emitted_ll_path: None,
            },
            None,
        )?;
        let arm = dag.required_arms.iter().find(|arm| arm.error_id == "E9");
        assert_eq!(arm.and_then(|arm| arm.exit_code), Some(9));
        Ok(())
    }

    #[test]
    fn base_suffixed_exit_literal_is_not_status_zero() {
        // `0FFhexu8` is 255 written in hex, not a decimal literal: the arm
        // stays unnamed rather than claiming status 0.
        let src = "func:failsafe = int32(Error:e) {\n    pick (e) {\n        (E9) { exit 0FFhexu8; },\n        (*) { exit 1i32; }\n    }\n};\n";
        assert_eq!(failsafe_arm_for_exit(src, 0), None);
        assert_eq!(decimal_status("0FFhexu8"), None);
        assert_eq!(decimal_status("0binu8"), None);
        assert_eq!(decimal_status("9i32"), Some(9));
        assert_eq!(decimal_status("300i32"), Some(44));
        // A hex divisor is read by value, not by its decimal prefix.
        assert!(!has_risky_division("int32:q = b / 0FFhexu8;"));
        assert!(has_risky_division("int32:q = b / 0hexu8;"));
        assert!(has_risky_division("int32:q = b / 0i32;"));
        assert!(!has_risky_division("int32:q = b / 10binu8;"));
    }

    #[test]
    fn trap_before_the_defer_is_not_a_defer_hazard() {
        let src = "func:run = int32() {\n    int32:x = read_it() ?! E9;\n    defer { close_fd(); }\n    pass x;\n};\n";
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/run.npk", src);
        let dag = analyzer
            .compute_failsafe_dag(
                &NpkcAnalysisBundle {
                    clean_exit: true,
                    diagnostics: Vec::new(),
                    reach_arms: vec!["Unreachable".to_owned()],
                    raw_escape_refs: String::new(),
                    smt_rows: Vec::new(),
                    emitted_ll_path: None,
                },
                None,
            )
            .ok();
        assert!(dag.is_some_and(|d| d.defer_hazards.is_empty()));
    }

    #[test]
    fn names_one_failsafe_arm_and_refuses_an_ambiguous_status() {
        let src = "func:main = int32() {\n    exit 0i32;\n};\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (DivByZero) { // the word exit in here is a comment\n            exit 21i32;\n        },\n        (Unreachable, HeapOom) { exit 70i32; },\n        (HeapBadRequest) { exit 9i32; },\n        (WildLeak) { exit 9i32; },\n        (*) { exit 1i32; }\n    }\n    exit 1i32;\n};\n";
        assert_eq!(failsafe_arm_for_exit(src, 21).as_deref(), Some("DivByZero"));
        assert_eq!(
            failsafe_arm_for_exit(src, 70).as_deref(),
            Some("Unreachable, HeapOom")
        );
        // Two named arms, and also the status `main` itself exits with.
        assert_eq!(failsafe_arm_for_exit(src, 9), None);
        assert_eq!(failsafe_arm_for_exit(src, 0), None);
        // The wildcard and the fallthrough both use 1.
        assert_eq!(failsafe_arm_for_exit(src, 1), None);
        assert_eq!(failsafe_arm_for_exit(src, -1), None);
    }
}
