#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

pub mod ir_map;
pub mod launcher;
mod places;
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
    async fn launch_dap_session(&self, _cfg: &DapLaunchConfig) -> ProtoResult<String> {
        // There is no DAP session behind this yet: `npkc` emits no debug
        // information (docs/compiler-handoffs/DWARF-V5-SPEC.md), so source
        // stepping cannot work. Say so instead of reporting a ready session
        // that nothing is attached to. `npkdb --trap` is the supported path.
        let _ = launcher::discover_lldb_dap();
        let _ = ir_map::failsafe_trap_breakpoint_symbol();
        Err(NitpickProtoError::OracleExecFailed {
            detail: "interactive DAP sessions are not implemented yet (the compiler emits no debug information); use `npkdb --trap <file.npk>` for a trap backtrace".to_owned(),
        })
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
        // Full-width patterns and separators are values, not zero.
        let wide = repl::format_value("0xFFFF_FFFF_FFFF_FFFF", "uint64");
        assert!(
            wide.display_summary.contains("18446744073709551615"),
            "{}",
            wide.display_summary
        );
        let bad = repl::format_value("0xZZ", "uint64");
        assert!(bad.display_summary.contains("not a 64-bit hex value"));
        Ok(())
    }
}
