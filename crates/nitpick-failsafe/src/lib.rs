#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

pub mod exits;

pub use exits::{ExitMap, FailsafeArm};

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

/// The named arm identified by this file alone. Build comparisons also
/// check library exits and display catch-all patterns.
pub fn failsafe_arm_for_exit(source: &str, exit_code: i32) -> Option<String> {
    ExitMap::read(source)
        .arm_for_status(exit_code)
        .filter(|arm| arm != "*")
}

#[derive(Debug, Default)]
pub struct FailsafeGraphAnalyzer {
    source_uri: String,
    source_text: String,
}

struct FailsafeInspection {
    failsafe_span: FileSpan,
    covered: BTreeMap<String, Option<u8>>,
    /// Byte offset of the arm that new arms are written in front of: the
    /// `(*)` arm, or the first arm when the pick has no `(*)`.
    insert_before: Option<usize>,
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
        let mut wildcard_at: Option<usize> = None;
        let mut first_arm_at: Option<usize> = None;
        let mut defer_hazards = Vec::new();
        let mut witness_paths = Vec::new();

        if self.source_text.is_empty() {
            return FailsafeInspection {
                failsafe_span,
                covered,
                insert_before: None,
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
                // Only the arms of the `pick` the compiler reads as
                // `failsafe`'s. A `pick` nested in one of them, or inside a
                // conditional, sorts something else: its patterns are not
                // errors, and a new arm must not land inside it.
                for sub in exits::error_pick_arms(&node) {
                    let arm_text = sub.text().to_string();
                    let arm_at = usize::from(sub.text_range().start())
                        + (arm_text.len() - arm_text.trim_start().len());
                    let arm_line = lines.line(arm_at);
                    let arm = exits::read_arm(&arm_text, arm_line);
                    first_arm_at.get_or_insert(arm_at);
                    if arm.wildcard {
                        wildcard_at = Some(arm_at);
                    } else {
                        // Read from the arm's tokens, so an `exit` inside a
                        // name or a comment is not taken for the statement.
                        let exit_code = arm.exit_statuses.first().copied();
                        for name in arm.names {
                            covered.insert(name, exit_code);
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
            insert_before: wildcard_at.or(first_arm_at),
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
            insert_before: _,
            defer_hazards,
            witness_paths,
        } = self.inspect_failsafe_and_hazards();

        let mut required_set: BTreeSet<String> = bundle.reach_arms.iter().cloned().collect();
        // What the compiler itself refused the `failsafe` for (REACH-002).
        // Its word is final: an arm `(EBoom)` in this file names this file's
        // `EBoom` and nothing else, so `util.EBoom` can be missing while an
        // arm with the same short name is present.
        let refused: BTreeSet<String> = extract_missing_from_diagnostics(bundle)
            .into_iter()
            .collect();
        required_set.extend(refused.iter().cloned());

        // An early compiler error leaves no reachability information. Treating
        // this as an empty graph would make the editor report full coverage.
        if !bundle.clean_exit && required_set.is_empty() {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: "The compiler stopped before reporting reachability. Fix the diagnostics and try again.".to_owned(),
            });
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
            let arm = if refused.contains(err_id) {
                None
            } else {
                covered.get(err_id).or_else(|| covered.get(short_name))
            };
            let exit_code = arm.copied().flatten();
            let is_covered = arm.is_some();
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
        // New arms go in front of an arm that is already inside the pick, at
        // that arm's own column. Counting lines from the end of `failsafe`
        // put them after the pick when it had no `(*)` arm, and before the
        // whole statement when the pick was written on one line.
        let Some(at) = self.inspect_failsafe_and_hazards().insert_before else {
            return Err(NitpickProtoError::StorageOrIo {
                detail: "`failsafe` has no `pick` arm to write the missing arms in front of"
                    .to_owned(),
            });
        };
        let (line, col) = LineIndex::new(&self.source_text).line_col(at);
        let line_start = self.source_text[..at].rfind('\n').map_or(0, |i| i + 1);
        let before = &self.source_text[line_start..at];
        let indent = if before.trim().is_empty() {
            before.to_owned()
        } else {
            let lead: String = before.chars().take_while(|c| c.is_whitespace()).collect();
            format!("{lead}    ")
        };
        // Each new arm gets an exit status nothing else in the file writes,
        // so a run that ends with that status names exactly one arm.
        let exits = exits::ExitMap::read(&self.source_text);
        let mut taken: BTreeSet<u8> = BTreeSet::new();
        let mut snippet = String::new();
        for arm in &dag.missing_arms {
            let status = (default_exit_code..=u8::MAX)
                .chain(1..default_exit_code)
                .find(|s| !exits.writes_status(*s) && !taken.contains(s))
                .unwrap_or(default_exit_code);
            taken.insert(status);
            snippet.push_str(&format!("({arm}) {{ exit {status}i32; }},\n{indent}"));
        }
        Ok(vec![TextEditHunk {
            range: LineColRange {
                start_line: line,
                start_col: col,
                end_line: line,
                end_col: col,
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
    use nitpick_proto::domain::{CompilerDiagnostic, ShadowWorkspaceSnapshot};
    use nitpick_proto::ports::CompilerOraclePort;
    use std::fs;
    use std::path::Path;

    /// Applies an insertion the way the editor does, at its line and column.
    fn apply_line_insert(source: &str, hunk: &TextEditHunk) -> String {
        let line = hunk.range.start_line.saturating_sub(1) as usize;
        let line_start: usize = source.split_inclusive('\n').take(line).map(str::len).sum();
        let mut units = hunk.range.start_col.saturating_sub(1) as usize;
        let mut at = line_start;
        for ch in source[line_start..].chars() {
            if units == 0 || ch == '\n' {
                break;
            }
            units = units.saturating_sub(ch.len_utf16());
            at += ch.len_utf8();
        }
        format!("{}{}{}", &source[..at], hunk.new_text, &source[at..])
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

    fn same_name_source() -> &'static str {
        "mod:main;\nmod:util;\n\nerror:EBoom;\n\nfunc:local = int32(int32:x) {\n    if (x > 5i32) { fail EBoom; }\n    pass x;\n};\n\nfunc:main = int32(cstring[]:_~argv) {\n    int32:a = util.risky(1i32) ?! util.EBoom;\n    int32:b = local(2i32) ?! EBoom;\n    exit a +% b;\n};\n\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (EBoom) {exit 9i32;\n        },\n        (StackExhausted) {exit 97i32;\n        },\n        (MachineFault) {exit 98i32;\n        },\n        (Unreachable) {exit 95i32;\n        },\n        (HeapOom) {exit 92i32;\n        },\n        (HeapBadRequest) {exit 91i32;\n        },\n        (WildLeak) {exit 96i32;\n        },\n        (*) {exit 99i32;\n        }\n    }\n    exit 99i32;\n};\n"
    }

    #[test]
    fn an_arm_does_not_cover_a_same_named_error_the_compiler_says_is_missing() -> ProtoResult<()> {
        let source = same_name_source();
        let refusal = |name: &str| CompilerDiagnostic {
            code: "NITPICK-REACH-002".to_owned(),
            severity: "error".to_owned(),
            message: format!(
                "`failsafe` does not name `{name}`, which can reach it (D-179): add the arm"
            ),
            rel_path: "main.npk".to_owned(),
            range: LineColRange {
                start_line: 17,
                start_col: 5,
                end_line: 17,
                end_col: 6,
            },
        };
        let bundle = NpkcAnalysisBundle {
            clean_exit: false,
            diagnostics: vec![refusal("util.EBoom")],
            // As the compiler's reach file lists them for this program.
            reach_arms: [
                "main.EBoom",
                "util.EBoom",
                "Unreachable",
                "HeapOom",
                "HeapBadRequest",
                "WildLeak",
                "StackExhausted",
                "MachineFault",
            ]
            .map(str::to_owned)
            .to_vec(),
            raw_escape_refs: String::new(),
            smt_rows: Vec::new(),
            emitted_ll_path: None,
        };
        let dag = FailsafeGraphAnalyzer::with_source("file:///ws/main.npk", source)
            .compute_failsafe_dag(&bundle, None)?;
        // `(EBoom)` covers this file's own error and not the other module's.
        assert_eq!(dag.missing_arms, vec!["util.EBoom".to_owned()]);
        let status = |id: &str| {
            dag.required_arms
                .iter()
                .find(|a| a.error_id == id)
                .map(|a| (a.covered_in_pick, a.exit_code))
        };
        assert_eq!(status("main.EBoom"), Some((true, Some(9))));
        assert_eq!(status("util.EBoom"), Some((false, None)));
        assert!(dag.dead_arms.is_empty(), "{:?}", dag.dead_arms);
        Ok(())
    }

    #[tokio::test]
    async fn real_npkc_same_named_errors_from_two_modules_need_two_arms() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
            return Ok(());
        }
        let io = |e: std::io::Error| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        };
        let dir = tempfile::tempdir().map_err(io)?;
        let source = same_name_source();
        fs::write(dir.path().join("main.npk"), source).map_err(io)?;
        fs::write(
            dir.path().join("util.npk"),
            "mod:util;\n\npub error:EBoom;\n\npub func:risky = int32(int32:x) {\n    if (x > 3i32) { fail EBoom; }\n    pass x;\n};\n",
        )
        .map_err(io)?;
        let oracle = NpkcOracle::new("main.npk");
        let snapshot = |unsaved: BTreeMap<String, String>| ShadowWorkspaceSnapshot {
            workspace_root: dir.path().display().to_string(),
            unsaved_buffers: unsaved,
            extra_picky_no_wildx: false,
        };
        let first = oracle.run_npkc_analysis(&snapshot(BTreeMap::new())).await?;
        assert!(!first.clean_exit, "{:?}", first.diagnostics);
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/main.npk", source);
        let dag = analyzer.compute_failsafe_dag(&first, None)?;
        assert_eq!(dag.missing_arms, vec!["util.EBoom".to_owned()]);
        // And the arm the IDE then offers is one the compiler accepts.
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        let patched = apply_line_insert(source, &edits[0]);
        let second = oracle
            .run_npkc_analysis(&snapshot(BTreeMap::from([(
                "main.npk".to_owned(),
                patched,
            )])))
            .await?;
        assert!(second.clean_exit, "{:?}", second.diagnostics);
        Ok(())
    }

    fn dag_missing(
        source: &str,
        missing: &[&str],
    ) -> ProtoResult<(FailsafeGraphAnalyzer, FailsafeReachabilityDag)> {
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/main.npk", source);
        let bundle = NpkcAnalysisBundle {
            clean_exit: false,
            diagnostics: Vec::new(),
            reach_arms: missing.iter().map(|m| (*m).to_owned()).collect(),
            raw_escape_refs: String::new(),
            smt_rows: Vec::new(),
            emitted_ll_path: None,
        };
        let dag = analyzer.compute_failsafe_dag(&bundle, None)?;
        Ok((analyzer, dag))
    }

    #[test]
    fn new_arms_go_inside_the_pick_whatever_its_shape() -> ProtoResult<()> {
        // No `(*)` arm: the new arm goes in front of the first arm, not after
        // the pick's closing brace.
        let plain = "func:failsafe = int32(Error:e) {\n    pick (e) {\n        (HeapOom) { exit 92i32; }\n    }\n    exit 99i32;\n};\n";
        let (analyzer, dag) = dag_missing(plain, &["HeapOom", "main.EBoom"])?;
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        assert_eq!(
            apply_line_insert(plain, &edits[0]),
            "func:failsafe = int32(Error:e) {\n    pick (e) {\n        (main.EBoom) { exit 65i32; },\n        (HeapOom) { exit 92i32; }\n    }\n    exit 99i32;\n};\n"
        );
        // A pick on one line: in front of `(*)`, not in front of the `pick`.
        let one_line = "func:failsafe = int32(Error:e) {\n    pick (e) { (HeapOom) { exit 92i32; }, (*) { exit 99i32; } }\n};\n";
        let (analyzer, dag) = dag_missing(one_line, &["HeapOom", "main.EBoom"])?;
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        assert_eq!(
            apply_line_insert(one_line, &edits[0]),
            "func:failsafe = int32(Error:e) {\n    pick (e) { (HeapOom) { exit 92i32; }, (main.EBoom) { exit 65i32; },\n        (*) { exit 99i32; } }\n};\n"
        );
        // Non-ASCII text before the arm: the column is counted as the editor counts it.
        let wide =
            "func:failsafe = int32(Error:e) {\n    pick (e) { /* 🌍 */ (*) { exit 99i32; } }\n};\n";
        let (analyzer, dag) = dag_missing(wide, &["main.EBoom"])?;
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        assert!(apply_line_insert(wide, &edits[0])
            .contains("/* 🌍 */ (main.EBoom) { exit 65i32; },\n        (*) { exit 99i32; } }"));
        // Nothing to put the arms in front of: say so instead of guessing.
        let empty = "func:failsafe = int32(Error:e) {\n    exit 99i32;\n};\n";
        let (analyzer, dag) = dag_missing(empty, &["main.EBoom"])?;
        assert!(analyzer.synthesize_failsafe_arms(&dag, 65).is_err());
        Ok(())
    }

    #[test]
    fn each_new_arm_gets_an_exit_status_nothing_else_writes() -> ProtoResult<()> {
        let source = "func:main = int32(cstring[]:_~argv) {\n    exit 66i32;\n};\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (HeapOom) { exit 65i32; },\n        (*) { exit 99i32; }\n    }\n    exit 99i32;\n};\n";
        let (analyzer, dag) = dag_missing(source, &["HeapOom", "a.E1", "a.E2", "a.E3"])?;
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        let patched = apply_line_insert(source, &edits[0]);
        // 65 and 66 are taken, so the three new arms get 67, 68 and 69.
        assert!(patched.contains("        (a.E1) { exit 67i32; },\n        (a.E2) { exit 68i32; },\n        (a.E3) { exit 69i32; },\n        (*) { exit 99i32; }"), "{patched}");
        // And each of those statuses now names its arm.
        assert_eq!(failsafe_arm_for_exit(&patched, 68).as_deref(), Some("a.E2"));
        Ok(())
    }

    #[test]
    fn a_pick_nested_in_an_arm_is_not_the_error_pick() -> ProtoResult<()> {
        // The first arm sorts a retry count with a pick of its own.
        let nested = "func:failsafe = int32(Error:e) {\n    int32:tries = 2i32;\n    pick (e) {\n        (HeapOom) {\n            pick (tries) {\n                (1i32) { exit 91i32; },\n                (*) { exit 92i32; }\n            }\n        },\n        (*) { exit 99i32; }\n    }\n    exit 77i32;\n};\n";
        let (analyzer, dag) = dag_missing(nested, &["HeapOom", "main.EBoom"])?;
        // `1i32` is a retry count, not an error `failsafe` names and nothing
        // can raise.
        assert!(dag.dead_arms.is_empty(), "{:?}", dag.dead_arms);
        assert_eq!(dag.missing_arms, vec!["main.EBoom".to_owned()]);
        // The new arm goes in front of the outer `(*)`, not the inner one,
        // and passes over 91 and 92, which the first arm already writes.
        let edits = analyzer.synthesize_failsafe_arms(&dag, 91)?;
        let patched = apply_line_insert(nested, &edits[0]);
        assert!(
            patched.contains("            }\n        },\n        (main.EBoom) { exit 93i32; },\n        (*) { exit 99i32; }\n    }\n    exit 77i32;"),
            "{patched}"
        );
        assert!(patched.contains("                (*) { exit 92i32; }\n            }"));
        // 77 is written after the pick, so a new arm does not reuse it.
        let edits = analyzer.synthesize_failsafe_arms(&dag, 77)?;
        assert!(edits[0]
            .new_text
            .starts_with("(main.EBoom) { exit 78i32; },"));
        // Both statuses of the nested pick belong to the arm that holds it,
        // and the outer `(*)` is told apart from the inner one.
        assert_eq!(
            failsafe_arm_for_exit(nested, 92).as_deref(),
            Some("HeapOom")
        );
        let map = exits::ExitMap::read(nested);
        assert_eq!(map.arms.len(), 2);
        assert_eq!(map.arm_for_status(99).as_deref(), Some("*"));
        assert_eq!(map.arm_for_status(77), None);
        Ok(())
    }

    /// A program whose `failsafe` holds `picks`, in that order, after a
    /// local `mode`. `ERRORS` names every error an empty `main` can reach.
    fn two_pick_program(module: &str, picks: &[&str]) -> String {
        format!(
            "mod:{module};\n\nfunc:main = int32(cstring[]:_~argv) {{\n    exit 0i32;\n}};\n\nfunc:failsafe = int32(Error:e) {{\n    int32:mode = 1i32;\n{}    exit 99i32;\n}};\n",
            picks.concat()
        )
    }
    const ERRORS: &str = "    pick (e) {\n        (Unreachable) { exit 91i32; },\n        (HeapOom) { exit 92i32; },\n        (HeapBadRequest) { exit 93i32; },\n        (WildLeak) { exit 94i32; },\n        (StackExhausted) { exit 95i32; },\n        (MachineFault) { exit 96i32; },\n        (*) { exit 99i32; }\n    }\n";
    const MODE: &str = "    pick (mode) {\n        (1i32) { mode = 2i32; },\n        (*) { mode = 3i32; }\n    }\n";
    const MODE_IN_IF: &str = "    if (mode == 1i32) {\n        pick (mode) {\n            (1i32) { mode = 2i32; },\n            (*) { mode = 3i32; }\n        }\n    }\n";

    #[test]
    fn the_failsafe_pick_is_the_last_one_written_directly_in_the_body() -> ProtoResult<()> {
        let reach = ["Unreachable", "HeapOom", "main.EBoom"];
        // A pick on something else first: the arms that count are the last
        // pick's, and a new arm goes there.
        let last = two_pick_program("b", &[MODE, ERRORS]);
        let (analyzer, dag) = dag_missing(&last, &reach)?;
        assert_eq!(dag.missing_arms, vec!["main.EBoom".to_owned()]);
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        let patched = apply_line_insert(&last, &edits[0]);
        assert!(
            patched.contains("        (MachineFault) { exit 96i32; },\n        (main.EBoom) { exit 65i32; },\n        (*) { exit 99i32; }"),
            "{patched}"
        );
        assert!(patched.contains(
            "        (1i32) { mode = 2i32; },\n        (*) { mode = 3i32; }\n    }\n    pick (e)"
        ));
        // A pick inside a conditional after it is not the one.
        let then_if = two_pick_program("c", &[ERRORS, MODE_IN_IF]);
        let (_, dag) = dag_missing(&then_if, &reach)?;
        assert_eq!(dag.missing_arms, vec!["main.EBoom".to_owned()]);
        assert!(
            dag.dead_arms.iter().all(|arm| arm != "1i32"),
            "{:?}",
            dag.dead_arms
        );
        // Written the other way round, the compiler reads the pick on `mode`
        // as `failsafe`'s and finds no error named. So does this.
        let first = two_pick_program("a", &[ERRORS, MODE]);
        let (analyzer, dag) = dag_missing(&first, &reach)?;
        assert_eq!(dag.missing_arms.len(), 3, "{:?}", dag.missing_arms);
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        assert!(apply_line_insert(&first, &edits[0])
            .contains("        (1i32) { mode = 2i32; },\n        (HeapOom) {"));
        Ok(())
    }

    #[tokio::test]
    async fn real_npkc_reads_the_last_pick_in_the_body_as_failsafes() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
            return Ok(());
        }
        // The same three programs, put to the compiler: it accepts the two
        // whose last pick in the body names the errors, and for the third
        // reports every error as unnamed, at the pick on `mode`.
        for (module, picks, accepted) in [
            ("b", [MODE, ERRORS], true),
            ("c", [ERRORS, MODE_IN_IF], true),
            ("a", [ERRORS, MODE], false),
        ] {
            let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?;
            let name = format!("{module}.npk");
            let source = two_pick_program(module, &picks);
            let bundle = NpkcOracle::new(&name)
                .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                    workspace_root: dir.path().display().to_string(),
                    unsaved_buffers: BTreeMap::from([(name.clone(), source.clone())]),
                    extra_picky_no_wildx: false,
                })
                .await?;
            assert_eq!(
                bundle.clean_exit, accepted,
                "{module}: {:?}",
                bundle.diagnostics
            );
            let dag = FailsafeGraphAnalyzer::with_source(format!("file:///ws/{name}"), source)
                .compute_failsafe_dag(&bundle, None)?;
            assert_eq!(
                dag.missing_arms.is_empty(),
                accepted,
                "{module}: {:?}",
                dag.missing_arms
            );
            if !accepted {
                let unnamed: Vec<u32> = bundle
                    .diagnostics
                    .iter()
                    .filter(|d| d.code == "NITPICK-REACH-002")
                    .map(|d| d.range.start_line)
                    .collect();
                assert_eq!(unnamed, vec![18; 6], "{:?}", bundle.diagnostics);
            }
        }
        Ok(())
    }

    #[test]
    fn an_exit_that_any_error_can_reach_names_no_arm() {
        let failsafe = |before: &str, after: &str| {
            format!("func:failsafe = int32(Error:e) {{\n{before}    pick (e) {{\n        (HeapOom) {{ exit 92i32; }},\n        (WildLeak) {{ cleanup(); }},\n        (*) {{ exit 99i32; }}\n    }}\n{after}}};\n")
        };
        // The usual shape: the closing exit repeats the catch-all's status.
        let usual = exits::ExitMap::read(&failsafe("", "    exit 99i32;\n"));
        assert_eq!(usual.arm_for_status(92).as_deref(), Some("HeapOom"));
        assert_eq!(usual.arm_for_status(99).as_deref(), Some("*"));
        // The closing exit writes a named arm's status: a run that went
        // through `WildLeak`, which does not exit, ends with 92 as well.
        let shared = exits::ExitMap::read(&failsafe("", "    exit 92i32;\n"));
        assert_eq!(shared.arm_for_status(92), None);
        assert_eq!(shared.arm_for_status(99).as_deref(), Some("*"));
        // An exit in front of the pick runs whatever the error is, so its
        // status names nothing, not even the catch-all.
        let early = exits::ExitMap::read(&failsafe(
            "    if (quiet) { exit 92i32; }\n",
            "    exit 99i32;\n",
        ));
        assert_eq!(early.arm_for_status(92), None);
        assert_eq!(early.arm_for_status(99).as_deref(), Some("*"));
        let early_all = exits::ExitMap::read(&failsafe(
            "    if (quiet) { exit 99i32; }\n",
            "    exit 99i32;\n",
        ));
        assert_eq!(early_all.arm_for_status(99), None);
        assert_eq!(early_all.arm_for_status(92).as_deref(), Some("HeapOom"));
        // So does one in a pick that is not the error's.
        let other_pick = exits::ExitMap::read(&failsafe(
            "    pick (mode) { (1i32) { exit 92i32; }, (*) { mode = 2i32; } }\n",
            "    exit 99i32;\n",
        ));
        assert_eq!(other_pick.arm_for_status(92), None);
        assert_eq!(other_pick.arms.len(), 3);
        // A computed exit outside the arms could be any status at all.
        let computed = exits::ExitMap::read(&failsafe("", "    exit code;\n"));
        assert_eq!(computed.arm_for_status(92), None);
        // Each of these is a status the file writes, for whoever picks a new one.
        assert!(shared.writes_status(92) && early.writes_status(92) && usual.writes_status(99));
        assert!(!usual.writes_status(93));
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
        // is associated with 255 instead of 0.
        let src = "func:failsafe = int32(Error:e) {\n    pick (e) {\n        (E9) { exit 0FFhexu8; },\n        (*) { exit 1i32; }\n    }\n};\n";
        assert_eq!(failsafe_arm_for_exit(src, 0), None);
        assert_eq!(failsafe_arm_for_exit(src, 255).as_deref(), Some("E9"));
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
