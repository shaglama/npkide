use std::env;
use std::fs;
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use nitpick_proto::constants::{
    MCP_ERR_HEADER_BODY_MISMATCH, MCP_VERSION_2025_11_25, MCP_VERSION_2026_07_28,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub fn validate_loopback_bind(addr: IpAddr) -> ProtoResult<()> {
    if !addr.is_loopback() {
        return Err(NitpickProtoError::McpNonLoopbackForbidden {
            addr: addr.to_string(),
        });
    }
    Ok(())
}

pub fn generate_ephemeral_token_hex() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = std::process::id();
    let mut h = Sha256::new();
    h.update(nanos.to_le_bytes());
    h.update(pid.to_le_bytes());
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        use std::io::Read;
        let mut entropy = [0u8; 32];
        let _ = f.read_exact(&mut entropy);
        h.update(entropy);
    }
    hex::encode(h.finalize())
}

pub fn runtime_dir() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("nitpick")
}

pub fn write_session_and_token_files(
    workspace_root: &Path,
    http_endpoint: &str,
    bearer_token: &str,
) -> ProtoResult<(PathBuf, PathBuf)> {
    let rt = runtime_dir();
    fs::create_dir_all(&rt).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to create runtime dir {}: {e}", rt.display()),
    })?;
    let mut ws_hash = Sha256::new();
    ws_hash.update(workspace_root.display().to_string().as_bytes());
    let short_hash = &hex::encode(ws_hash.finalize())[..8];

    let token_path = rt.join(format!("token-{short_hash}.secret"));
    fs::write(&token_path, bearer_token).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to write token file: {e}"),
    })?;
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).map_err(|e| {
        NitpickProtoError::StorageOrIo {
            detail: format!("failed to chmod token file: {e}"),
        }
    })?;

    let session_json = serde_json::json!({
        "schemaVersion": 1,
        "workspaceRoot": workspace_root.display().to_string(),
        "pid": std::process::id(),
        "httpEndpoint": http_endpoint,
        "bearerTokenFile": token_path.display().to_string(),
        "supportedMcpVersions": [MCP_VERSION_2026_07_28, MCP_VERSION_2025_11_25]
    });
    let session_path = rt.join("ide-session.json");
    let body = serde_json::to_string_pretty(&session_json).unwrap_or_default();
    fs::write(&session_path, &body).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to write session file: {e}"),
    })?;
    let _ = fs::set_permissions(&session_path, fs::Permissions::from_mode(0o600));

    // Mirror endpoint pointer (NO bearer secret!) into workspace `.nitpick/mcp-endpoint.json`
    let ws_npk = workspace_root.join(".nitpick");
    if fs::create_dir_all(&ws_npk).is_ok() {
        let ep_path = ws_npk.join("mcp-endpoint.json");
        let _ = fs::write(&ep_path, &body);
        let _ = fs::set_permissions(&ep_path, fs::Permissions::from_mode(0o600));
    }

    Ok((session_path, token_path))
}

pub fn verify_bearer_constant_time(auth_header: Option<&str>, expected_token: &str) -> bool {
    let Some(raw) = auth_header else {
        return false;
    };
    let Some(presented) = raw.strip_prefix("Bearer ") else {
        return false;
    };
    if presented.len() != expected_token.len() {
        return false;
    }
    presented.as_bytes().ct_eq(expected_token.as_bytes()).into()
}

pub fn verify_origin_allowed(origin_header: Option<&str>) -> bool {
    let Some(origin) = origin_header else {
        return true;
    };
    let trimmed = origin.trim();
    trimmed == "null"
        || trimmed.starts_with("http://127.0.0.1")
        || trimmed.starts_with("http://localhost")
        || trimmed.starts_with("http://[::1]")
}

pub fn validate_mcp_header_parity(
    proto_ver_header: Option<&str>,
    mcp_method_header: Option<&str>,
    mcp_name_header: Option<&str>,
    body_method: &str,
    body_tool_name: Option<&str>,
) -> Result<(), (i32, String)> {
    if let Some(ver) = proto_ver_header {
        if ver != MCP_VERSION_2026_07_28 && ver != MCP_VERSION_2025_11_25 {
            return Err((
                MCP_ERR_HEADER_BODY_MISMATCH,
                format!("unsupported MCP-Protocol-Version `{ver}`"),
            ));
        }
    }
    if let Some(hm) = mcp_method_header {
        if hm != body_method {
            return Err((
                MCP_ERR_HEADER_BODY_MISMATCH,
                format!("Mcp-Method header `{hm}` != body method `{body_method}`"),
            ));
        }
    }
    if let Some(hn) = mcp_name_header {
        if body_tool_name != Some(hn) {
            return Err((
                MCP_ERR_HEADER_BODY_MISMATCH,
                format!("Mcp-Name header `{hn}` != body tool name `{body_tool_name:?}`"),
            ));
        }
    }
    Ok(())
}
