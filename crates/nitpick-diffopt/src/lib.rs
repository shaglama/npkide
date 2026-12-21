#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use nitpick_oracle::discover_npkc;
use nitpick_proto::domain::{DualLegDiffReport, OptLegOutcome};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::DiffOptRunnerPort;
use similar::TextDiff;
use tokio::process::Command;

pub fn discover_runtime() -> Option<PathBuf> {
    std::env::var_os("NPKRT_O")
        .map(PathBuf::from)
        .or_else(|| {
            discover_npkc(None)?
                .canonicalize()
                .ok()
                .map(|p| p.with_file_name("npkrt.o"))
        })
        .filter(|p| p.is_file())
}

pub fn compare_leg_outcomes(
    leg_o0: OptLegOutcome,
    leg_o2: OptLegOutcome,
    ir_o0: &str,
    ir_o2: &str,
) -> DualLegDiffReport {
    let identical_behavior = leg_o0.exit_code == leg_o2.exit_code
        && leg_o0.stdout == leg_o2.stdout
        && leg_o0.stderr == leg_o2.stderr
        && leg_o0.trapped_failsafe_error == leg_o2.trapped_failsafe_error;
    let ir_diff_unified = TextDiff::from_lines(ir_o0, ir_o2)
        .unified_diff()
        .context_radius(2)
        .header("out-O0.ll", "out-O2.ll")
        .to_string();
    DualLegDiffReport {
        identical_behavior,
        leg_o0,
        leg_o2,
        ir_diff_unified,
    }
}

#[derive(Debug, Clone)]
pub struct DiffOptRunnerService {
    npkc_path: Option<PathBuf>,
    npkrt_obj: PathBuf,
}

impl Default for DiffOptRunnerService {
    fn default() -> Self {
        Self {
            npkc_path: discover_npkc(None),
            npkrt_obj: discover_runtime().unwrap_or_default(),
        }
    }
}

impl DiffOptRunnerService {
    pub fn new() -> Self {
        Self::default()
    }

    async fn build_and_run_leg(
        &self,
        label: &str,
        ll_path: &Path,
        work_dir: &Path,
        args: &[String],
        timeout_ms: u64,
    ) -> ProtoResult<(OptLegOutcome, String)> {
        let ir_out = if label == "-O2" {
            let opt_ll = work_dir.join("opt.ll");
            let status = Command::new("opt")
                .args(["-O2", "-S"])
                .arg(ll_path)
                .arg("-o")
                .arg(&opt_ll)
                .status()
                .await
                .map_err(|e| NitpickProtoError::OracleExecFailed {
                    detail: format!("failed to run opt: {e}"),
                })?;
            if !status.success() {
                return Err(NitpickProtoError::OracleExecFailed {
                    detail: "opt -O2 failed".to_owned(),
                });
            }
            opt_ll
        } else {
            ll_path.to_path_buf()
        };

        let ir_text = std::fs::read_to_string(&ir_out).unwrap_or_default();
        let obj_path = work_dir.join(format!("prog_{label}.o"));
        let bin_path = work_dir.join(format!("prog_{label}"));
        let llc_opt = if label == "-O2" { "-O2" } else { "-O0" };

        let llc_status = Command::new("llc")
            .args([llc_opt, "-filetype=obj", "-relocation-model=static"])
            .arg(&ir_out)
            .arg("-o")
            .arg(&obj_path)
            .status()
            .await
            .map_err(|e| NitpickProtoError::OracleExecFailed {
                detail: format!("failed to run llc: {e}"),
            })?;
        if !llc_status.success() {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: format!("llc {llc_opt} failed"),
            });
        }

        let link_status = Command::new("ld.lld")
            .arg("-static")
            .arg(&obj_path)
            .arg(&self.npkrt_obj)
            .arg("-o")
            .arg(&bin_path)
            .status()
            .await
            .map_err(|e| NitpickProtoError::OracleExecFailed {
                detail: format!("failed to run ld.lld: {e}"),
            })?;
        if !link_status.success() {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: format!("ld.lld failed for {label}"),
            });
        }

        let output = tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            Command::new(&bin_path)
                .current_dir(work_dir)
                .kill_on_drop(true)
                .args(args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output(),
        )
        .await
        .map_err(|_| NitpickProtoError::OracleExecFailed {
            detail: format!("binary timed out after {timeout_ms}ms"),
        })?
        .map_err(|e| NitpickProtoError::OracleExecFailed {
            detail: format!("failed to run binary: {e}"),
        })?;

        Ok((
            OptLegOutcome {
                opt_label: label.to_owned(),
                exit_code: output.status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                trapped_failsafe_error: None,
            },
            ir_text,
        ))
    }
}

#[async_trait]
impl DiffOptRunnerPort for DiffOptRunnerService {
    async fn run_dual_leg(
        &self,
        entry_rel_path: &str,
        args: &[String],
        timeout_ms: u64,
    ) -> ProtoResult<DualLegDiffReport> {
        let npkc = self
            .npkc_path
            .as_deref()
            .filter(|p| p.is_file())
            .ok_or_else(|| NitpickProtoError::OracleExecFailed {
                detail: "npkc binary not found".to_owned(),
            })?;
        if !self.npkrt_obj.is_file() {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: "npkrt.o missing (set NPKRT_O or place it beside npkc)".to_owned(),
            });
        }
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let ll_path = dir.path().join("out.ll");
        let emit = Command::new(npkc)
            .arg(entry_rel_path)
            .arg("-o")
            .arg(&ll_path)
            .output()
            .await
            .map_err(|e| NitpickProtoError::OracleExecFailed {
                detail: format!("failed to run npkc: {e}"),
            })?;
        if !emit.status.success() {
            let stderr = String::from_utf8_lossy(&emit.stderr);
            return Err(NitpickProtoError::OracleExecFailed {
                detail: format!("npkc failed: {stderr}"),
            });
        }

        let (o0, ir0) = self
            .build_and_run_leg("-O0", &ll_path, dir.path(), args, timeout_ms)
            .await?;
        let (o2, ir2) = self
            .build_and_run_leg("-O2", &ll_path, dir.path(), args, timeout_ms)
            .await?;
        Ok(compare_leg_outcomes(o0, o2, &ir0, &ir2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_planted_divergence() {
        let r = compare_leg_outcomes(
            OptLegOutcome {
                opt_label: "-O0".to_owned(),
                exit_code: 0,
                stdout: "ok\n".to_owned(),
                stderr: String::new(),
                trapped_failsafe_error: None,
            },
            OptLegOutcome {
                opt_label: "-O2".to_owned(),
                exit_code: 65,
                stdout: String::new(),
                stderr: String::new(),
                trapped_failsafe_error: Some("IntOverflow".to_owned()),
            },
            "ret i32 0\n",
            "ret i32 65\n",
        );
        assert!(!r.identical_behavior);
        assert!(r.ir_diff_unified.contains("-ret i32 0"));
        assert!(r.ir_diff_unified.contains("+ret i32 65"));
    }

    #[tokio::test]
    async fn real_o0_vs_o2_matches_on_hello() -> ProtoResult<()> {
        let svc = DiffOptRunnerService::new();
        if svc.npkc_path.is_none() || !svc.npkrt_obj.is_file() {
            return Ok(());
        }
        let hello = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("npk")
            .join("01_hello.npk");
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let target = dir.path().join("hello.npk");
        std::fs::copy(hello, &target).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let report = svc
            .run_dual_leg(&target.display().to_string(), &[], 5_000)
            .await?;
        assert!(report.identical_behavior);
        assert_eq!(report.leg_o0.exit_code, 0);
        assert_eq!(report.leg_o2.stdout, "hello from Nitpick\n");
        Ok(())
    }
}
