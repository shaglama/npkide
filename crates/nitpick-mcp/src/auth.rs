use std::env;
use std::fs;
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use nitpick_proto::constants::{
    MCP_ERR_HEADER_BODY_MISMATCH, MCP_ERR_UNSUPPORTED_VERSION, MCP_VERSION_2025_11_25,
    MCP_VERSION_2026_07_28,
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

/// A fresh random token. Fails closed: without working entropy there is no
/// token worth having, and a time-and-pid hash is guessable by any local
/// user who can read the process list.
pub fn generate_ephemeral_token_hex() -> ProtoResult<String> {
    use std::io::Read;
    let mut entropy = [0u8; 32];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut entropy))
        .map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("cannot read /dev/urandom for a session token: {e}"),
        })?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut h = Sha256::new();
    h.update(entropy);
    h.update(nanos.to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    Ok(hex::encode(h.finalize()))
}

pub fn current_uid() -> u32 {
    std::fs::metadata("/proc/self").map_or(0, |m| {
        use std::os::unix::fs::MetadataExt;
        m.uid()
    })
}

pub fn runtime_dir() -> PathBuf {
    if let Some(xdg) = env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(xdg).join("nitpick");
    }
    // The shared temp dir needs a per-user name, or two users' daemons would
    // fight over the same session files (and the first user's 0700-less
    // directory would block the second outright).
    env::temp_dir().join(format!("nitpick-{}", current_uid()))
}

/// Ensures the runtime directory exists, is not a symlink, is owned by the
/// current user, and is restricted to mode `0700`.
pub fn ensure_secure_runtime_dir() -> ProtoResult<PathBuf> {
    use std::os::unix::fs::MetadataExt;

    let rt = runtime_dir();
    if let Ok(meta) = fs::symlink_metadata(&rt) {
        if meta.file_type().is_symlink() {
            return Err(NitpickProtoError::UnsafePath {
                path: format!("linked runtime directory: {}", rt.display()),
            });
        }
        if !meta.is_dir() {
            return Err(NitpickProtoError::UnsafePath {
                path: format!("runtime path is not a directory: {}", rt.display()),
            });
        }
        if meta.uid() != current_uid() {
            return Err(NitpickProtoError::UnsafePath {
                path: format!(
                    "runtime directory not owned by current user: {}",
                    rt.display()
                ),
            });
        }
    } else {
        fs::create_dir_all(&rt).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to create runtime dir {}: {e}", rt.display()),
        })?;
    }
    let meta = fs::symlink_metadata(&rt).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to inspect runtime dir {}: {e}", rt.display()),
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != current_uid() {
        return Err(NitpickProtoError::UnsafePath {
            path: format!("unsafe runtime directory: {}", rt.display()),
        });
    }
    if meta.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(&rt, fs::Permissions::from_mode(0o700)).map_err(|e| {
            NitpickProtoError::StorageOrIo {
                detail: format!("failed to secure runtime dir {}: {e}", rt.display()),
            }
        })?;
    }
    Ok(rt)
}

/// Constant-time comparison of a presented token against the expected one.
pub fn verify_token_constant_time(presented: Option<&str>, expected_token: &str) -> bool {
    let Some(presented) = presented else {
        return false;
    };
    if presented.len() != expected_token.len() {
        return false;
    }
    presented.as_bytes().ct_eq(expected_token.as_bytes()).into()
}

fn write_private(path: &Path, data: &str) -> ProtoResult<()> {
    use std::io::Write;
    let write = || -> std::io::Result<()> {
        let mut f = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        f.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        f.write_all(data.as_bytes())?;
        f.persist(path)?;
        Ok(())
    };
    write().map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("cannot write {}: {e}", path.display()),
    })
}

pub fn write_session_and_token_files(
    workspace_root: &Path,
    http_endpoint: Option<&str>,
    socket: &Path,
    bearer_token: &str,
) -> ProtoResult<(PathBuf, PathBuf)> {
    let rt = ensure_secure_runtime_dir()?;
    let mut ws_hash = Sha256::new();
    ws_hash.update(workspace_root.display().to_string().as_bytes());
    let short_hash = &hex::encode(ws_hash.finalize())[..8];

    let token_path = rt.join(format!("token-{short_hash}.secret"));
    if workspace_root.join(".nitpick").is_symlink() {
        return Err(NitpickProtoError::UnsafePath {
            path: "linked session directory".to_owned(),
        });
    }

    let mut session_json = serde_json::json!({
        "schemaVersion": 1,
        "workspaceRoot": workspace_root.display().to_string(),
        "pid": std::process::id(),
        "unixSocket": socket,
        "bearerTokenFile": token_path.display().to_string(),
        "supportedMcpVersions": [MCP_VERSION_2026_07_28, MCP_VERSION_2025_11_25]
    });
    if let Some(endpoint) = http_endpoint {
        session_json["httpEndpoint"] = serde_json::json!(endpoint);
    }
    // Per-workspace name first (so two daemons do not overwrite each other),
    // plus the historical shared name for clients that look there.
    let session_path = rt.join(format!("ide-session-{short_hash}.json"));
    let body = serde_json::to_string_pretty(&session_json).unwrap_or_default();
    let ws_npk = workspace_root.join(".nitpick");
    fs::create_dir_all(&ws_npk).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: e.to_string(),
    })?;
    write_private(&token_path, bearer_token)?;
    let publish = write_private(&ws_npk.join("mcp-endpoint.json"), &body)
        .and_then(|()| write_private(&session_path, &body))
        .and_then(|()| write_private(&rt.join("ide-session.json"), &body));
    if let Err(e) = publish {
        remove_session_and_token_files(workspace_root, socket, &session_path, &token_path);
        let _ = fs::remove_file(&token_path);
        return Err(e);
    }
    Ok((session_path, token_path))
}

/// Removes the session, endpoint and token files a server wrote at startup.
///
/// A file is removed only while it still names this server's own endpoint,
/// so a newer server that replaced it keeps its files.
pub fn remove_session_and_token_files(
    workspace_root: &Path,
    socket: &Path,
    session_path: &Path,
    token_path: &Path,
) {
    let is_ours = |path: &Path| {
        fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|session| {
                session
                    .get("unixSocket")
                    .and_then(|v| v.as_str())
                    .map(Path::new)
                    == Some(socket)
            })
    };
    let endpoint_path = workspace_root.join(".nitpick").join("mcp-endpoint.json");
    if is_ours(&endpoint_path) {
        // The token file is per workspace, so it goes with the workspace's endpoint file.
        let _ = fs::remove_file(token_path);
        let _ = fs::remove_file(&endpoint_path);
    }
    if is_ours(session_path) {
        let _ = fs::remove_file(session_path);
    }
    let shared = runtime_dir().join("ide-session.json");
    if is_ours(&shared) {
        let _ = fs::remove_file(&shared);
    }
}

pub fn verify_bearer_constant_time(auth_header: Option<&str>, expected_token: &str) -> bool {
    let presented = auth_header.and_then(|raw| raw.strip_prefix("Bearer "));
    verify_token_constant_time(presented, expected_token)
}

pub fn verify_origin_allowed(origin_header: Option<&str>) -> bool {
    let Some(origin) = origin_header else {
        return true;
    };
    origin
        .strip_prefix("http://")
        .is_some_and(is_loopback_authority)
}

pub fn is_loopback_authority(value: &str) -> bool {
    let Ok(authority) = value.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    matches!(authority.host(), "localhost" | "127.0.0.1" | "[::1]")
        && (value == authority.host() || (authority.port_u16().is_some() && !value.contains('@')))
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
                MCP_ERR_UNSUPPORTED_VERSION,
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
