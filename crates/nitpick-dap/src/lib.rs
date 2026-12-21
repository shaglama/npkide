#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

pub mod ir_map;
pub mod launcher;
pub mod repl;
pub mod trap;

use std::collections::BTreeMap;
use std::fs;

use async_trait::async_trait;
use nitpick_proto::domain::{DapLaunchConfig, StructuredDebugValue};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::DebugAdapterPort;

#[derive(Debug, Default, Clone, Copy)]
pub struct NitpickDebugAdapter;

impl NitpickDebugAdapter {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl DebugAdapterPort for NitpickDebugAdapter {
    async fn launch_dap_session(&self, cfg: &DapLaunchConfig) -> ProtoResult<String> {
        let lldb =
            launcher::discover_lldb_dap().ok_or_else(|| NitpickProtoError::OracleExecFailed {
                detail: "lldb-dap binary not found".to_owned(),
            })?;
        let trap_note = if cfg.break_on_failsafe_trap {
            ir_map::failsafe_trap_breakpoint_symbol()
        } else {
            "none"
        };
        Ok(format!(
            "dap-ready:{} program={} trap_bp={trap_note}",
            lldb.display(),
            cfg.program_path
        ))
    }

    async fn map_ir_to_npk(&self, ll_path: &str) -> ProtoResult<BTreeMap<u32, (String, u32)>> {
        let text = fs::read_to_string(ll_path).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to read {ll_path}: {e}"),
        })?;
        Ok(ir_map::map_ll_functions(&text))
    }

    async fn format_npk_value(
        &self,
        raw_bytes_hex: &str,
        nitpick_type: &str,
    ) -> ProtoResult<StructuredDebugValue> {
        Ok(repl::format_value(raw_bytes_hex, nitpick_type))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn maps_ll_and_formats_balanced_ternary() -> ProtoResult<()> {
        let map = ir_map::map_ll_functions("define i32 @main() {\n  ret i32 0\n}\ndefine i32 @npk_failsafe(i64 %e) {\n  ret i32 1\n}\n");
        assert!(map.values().any(|(name, _)| name == "npk_failsafe"));
        assert_eq!(repl::to_balanced_ternary(5), "1TTtri");
        let val = NitpickDebugAdapter::new()
            .format_npk_value("0x05", "npk::Tryte")
            .await?;
        assert!(val.display_summary.contains("1TTtri"));
        Ok(())
    }
}
