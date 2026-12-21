#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::{BTreeMap, BTreeSet};

use nitpick_proto::domain::{
    ArmStatus, DeferHazard, FailsafeArmCategory, FailsafeReachabilityDag, FileSpan, LineColRange,
    NpkcAnalysisBundle, SystemFailsafeError, TextEditHunk, WitnessChain, WitnessHop,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::FailsafeGraphPort;
use nitpick_syntax::{SyntaxKind, parse_syntax_tree};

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

fn byte_to_line(source: &str, byte_offset: usize) -> u32 {
    let capped = byte_offset.min(source.len());
    u32::try_from(source[..capped].bytes().filter(|&b| b == b'\n').count() + 1).unwrap_or(1)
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
        for node in root.children() {
            if node.kind() != SyntaxKind::FuncDecl {
                continue;
            }
            let text = node.text().to_string();
            let start_line = byte_to_line(&self.source_text, usize::from(node.text_range().start()));
            let end_line = byte_to_line(&self.source_text, usize::from(node.text_range().end()));

            if text.contains("func:failsafe") {
                failsafe_span = FileSpan {
                    uri: self.source_uri.clone(),
                    start_line,
                    end_line,
                };
                for sub in node.descendants() {
                    if sub.kind() == SyntaxKind::PickArm {
                        let arm_text = sub.text().to_string();
                        let arm_line = byte_to_line(
                            &self.source_text,
                            usize::from(sub.text_range().start()),
                        );
                        if let Some(open) = arm_text.find('(') {
                            if let Some(close) = arm_text[open..].find(')') {
                                let pat = arm_text[open + 1..open + close].trim();
                                if pat == "*" {
                                    wildcard_line = arm_line;
                                } else {
                                    let exit_code = arm_text
                                        .find("exit")
                                        .and_then(|pos| {
                                            let tail = arm_text[pos + 4..]
                                                .trim_start_matches([' ', '(']);
                                            let digits: String = tail
                                                .chars()
                                                .take_while(char::is_ascii_digit)
                                                .collect();
                                            digits.parse::<u8>().ok()
                                        });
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
                let fn_name = text
                    .find("func:")
                    .map(|p| {
                        text[p + 5..]
                            .chars()
                            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                            .collect::<String>()
                    })
                    .unwrap_or_else(|| "fn".to_owned());
                let mut defer_line: Option<u32> = None;
                let mut trap_site: Option<(u32, String)> = None;
                for sub in node.descendants() {
                    if sub.kind() == SyntaxKind::DeferStmt && defer_line.is_none() {
                        defer_line = Some(byte_to_line(
                            &self.source_text,
                            usize::from(sub.text_range().start()),
                        ));
                    }
                    if sub.kind() == SyntaxKind::Stmt {
                        let st = sub.text().to_string();
                        if st.contains("?!") || st.contains("!!!") || st.contains(" / ") {
                            let ln = byte_to_line(
                                &self.source_text,
                                usize::from(sub.text_range().start()),
                            );
                            if trap_site.is_none() {
                                trap_site = Some((ln, st.trim().to_owned()));
                            }
                            if st.contains(" / ") {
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
                if let (Some(dl), Some((tl, expr))) = (defer_line, trap_site) {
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
                let matches_any = required_set.iter().any(|r| {
                    r == arm_name || r.rsplit('.').next() == Some(arm_name.as_str())
                });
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
    use nitpick_oracle::{NpkcOracle, discover_npkc};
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
}
