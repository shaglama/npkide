#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

use async_trait::async_trait;
use nitpick_proto::domain::{CompilerDiagnostic, LineColRange, NikosSarifReport};
use nitpick_proto::error::ProtoResult;
use nitpick_proto::ports::NikosAnalyzerPort;
use serde_json::Value;

pub fn parse_sarif_report(sarif_json: &str, domain: &str) -> NikosSarifReport {
    let mut findings = Vec::new();
    let mut debug_info_present = false;
    if let Ok(root) = serde_json::from_str::<Value>(sarif_json) {
        if let Some(runs) = root.get("runs").and_then(Value::as_array) {
            for run in runs {
                if let Some(results) = run.get("results").and_then(Value::as_array) {
                    for res in results {
                        let rule_id = res
                            .get("ruleId")
                            .and_then(Value::as_str)
                            .unwrap_or("nikos-check")
                            .to_owned();
                        let message = res
                            .get("message")
                            .and_then(|m| m.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let severity = match res.get("level").and_then(Value::as_str) {
                            Some("error") => "error",
                            Some("note") => "info",
                            _ => "warning",
                        }
                        .to_owned();
                        let (rel_path, start_line, start_col, end_line, end_col) = res
                            .get("locations")
                            .and_then(Value::as_array)
                            .and_then(|a| a.first())
                            .and_then(|l| l.get("physicalLocation"))
                            .map(|pl| {
                                let raw_uri = pl
                                    .get("artifactLocation")
                                    .and_then(|a| a.get("uri"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                let uri = raw_uri
                                    .strip_prefix("file://")
                                    .unwrap_or(raw_uri)
                                    .to_owned();
                                let region = pl.get("region");
                                let ln = region
                                    .and_then(|r| r.get("startLine"))
                                    .and_then(Value::as_u64)
                                    .and_then(|v| u32::try_from(v).ok())
                                    .unwrap_or(0);
                                let cl = region
                                    .and_then(|r| r.get("startColumn"))
                                    .and_then(Value::as_u64)
                                    .and_then(|v| u32::try_from(v).ok())
                                    .unwrap_or(1);
                                let eln = region
                                    .and_then(|r| r.get("endLine"))
                                    .and_then(Value::as_u64)
                                    .and_then(|v| u32::try_from(v).ok())
                                    .unwrap_or(ln);
                                let ecl = region
                                    .and_then(|r| r.get("endColumn"))
                                    .and_then(Value::as_u64)
                                    .and_then(|v| u32::try_from(v).ok())
                                    .unwrap_or_else(|| cl.saturating_add(1));
                                if ln > 0 {
                                    debug_info_present = true;
                                }
                                (uri, ln.max(1), cl.max(1), eln.max(ln.max(1)), ecl.max(1))
                            })
                            .unwrap_or_else(|| (String::new(), 1, 1, 1, 2));
                        findings.push(CompilerDiagnostic {
                            code: format!("NIKOS-{rule_id}"),
                            severity,
                            message,
                            rel_path,
                            range: LineColRange {
                                start_line,
                                start_col,
                                end_line,
                                end_col,
                            },
                        });
                    }
                }
            }
        }
    }
    NikosSarifReport {
        domain: domain.to_owned(),
        debug_info_present,
        findings,
        line_invariants: BTreeMap::new(),
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NikosAnalyzerService;

impl NikosAnalyzerService {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl NikosAnalyzerPort for NikosAnalyzerService {
    async fn run_nikos(
        &self,
        emitted_ll_path: &str,
        domain: &str,
        _checkers: &[String],
    ) -> ProtoResult<NikosSarifReport> {
        let probe = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(|| Command::new("ikos-analyzer").arg("--version").output()),
        )
        .await;
        match probe {
            Ok(Ok(Ok(out))) if out.status.success() => Ok(NikosSarifReport {
                domain: domain.to_owned(),
                debug_info_present: false,
                findings: vec![CompilerDiagnostic {
                    code: "NITPICK-NIKOS-DBG".to_owned(),
                    severity: "info".to_owned(),
                    message: format!(
                        "NIKOS ready for `{emitted_ll_path}`; `!dbg` metadata absent until `npkc -g` lands (see docs/compiler-handoffs/DWARF-V5-SPEC.md)"
                    ),
                    rel_path: emitted_ll_path.to_owned(),
                    range: LineColRange {
                        start_line: 1,
                        start_col: 1,
                        end_line: 1,
                        end_col: 1,
                    },
                }],
                line_invariants: BTreeMap::new(),
            }),
            Ok(Ok(Ok(out))) => {
                let err_line = String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .next()
                    .unwrap_or("runtime error")
                    .to_owned();
                Ok(NikosSarifReport {
                    domain: domain.to_owned(),
                    debug_info_present: false,
                    findings: vec![CompilerDiagnostic {
                        code: "NITPICK-NIKOS-ENV".to_owned(),
                        severity: "warning".to_owned(),
                        message: format!("ikos-analyzer unavailable: {err_line}"),
                        rel_path: emitted_ll_path.to_owned(),
                        range: LineColRange {
                            start_line: 1,
                            start_col: 1,
                            end_line: 1,
                            end_col: 1,
                        },
                    }],
                    line_invariants: BTreeMap::new(),
                })
            }
            Ok(Ok(Err(err))) => Ok(NikosSarifReport {
                domain: domain.to_owned(),
                debug_info_present: false,
                findings: vec![CompilerDiagnostic {
                    code: "NITPICK-NIKOS-ENV".to_owned(),
                    severity: "info".to_owned(),
                    message: format!("ikos-analyzer not found on PATH: {err}"),
                    rel_path: emitted_ll_path.to_owned(),
                    range: LineColRange {
                        start_line: 1,
                        start_col: 1,
                        end_line: 1,
                        end_col: 1,
                    },
                }],
                line_invariants: BTreeMap::new(),
            }),
            Ok(Err(join_err)) => Ok(NikosSarifReport {
                domain: domain.to_owned(),
                debug_info_present: false,
                findings: vec![CompilerDiagnostic {
                    code: "NITPICK-NIKOS-ENV".to_owned(),
                    severity: "warning".to_owned(),
                    message: format!("ikos-analyzer probe task failed: {join_err}"),
                    rel_path: emitted_ll_path.to_owned(),
                    range: LineColRange {
                        start_line: 1,
                        start_col: 1,
                        end_line: 1,
                        end_col: 1,
                    },
                }],
                line_invariants: BTreeMap::new(),
            }),
            Err(_) => Ok(NikosSarifReport {
                domain: domain.to_owned(),
                debug_info_present: false,
                findings: vec![CompilerDiagnostic {
                    code: "NITPICK-NIKOS-ENV".to_owned(),
                    severity: "warning".to_owned(),
                    message: "ikos-analyzer --version timed out after 5s".to_owned(),
                    rel_path: emitted_ll_path.to_owned(),
                    range: LineColRange {
                        start_line: 1,
                        start_col: 1,
                        end_line: 1,
                        end_col: 1,
                    },
                }],
                line_invariants: BTreeMap::new(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sarif_without_crashing_when_dbg_absent() {
        let sarif = r#"{
            "runs": [{
                "results": [{
                    "ruleId": "boa",
                    "message": { "text": "possible buffer overflow" }
                }]
            }]
        }"#;
        let report = parse_sarif_report(sarif, "interval");
        assert!(!report.debug_info_present);
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].code, "NIKOS-boa");
    }

    #[tokio::test]
    async fn handles_missing_libboost_gracefully() -> ProtoResult<()> {
        let report = NikosAnalyzerService::new()
            .run_nikos("/tmp/x.ll", "interval", &[])
            .await?;
        assert_eq!(report.domain, "interval");
        assert!(!report.findings.is_empty());
        Ok(())
    }
}
