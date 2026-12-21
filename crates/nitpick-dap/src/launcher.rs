use std::env;
use std::path::{Path, PathBuf};

use nitpick_proto::domain::DapLaunchConfig;

pub fn discover_lldb_dap() -> Option<PathBuf> {
    for fixed in ["/usr/bin/lldb-dap-20", "/usr/bin/lldb-dap"] {
        let p = Path::new(fixed);
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            for bin in ["lldb-dap-20", "lldb-dap"] {
                let candidate = dir.join(bin);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub fn default_launch_config(program_path: impl Into<String>) -> DapLaunchConfig {
    DapLaunchConfig {
        program_path: program_path.into(),
        emitted_ll_path: None,
        args: Vec::new(),
        break_on_failsafe_trap: true,
    }
}
