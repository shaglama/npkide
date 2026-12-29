use std::env;
use std::ffi::OsString;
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

/// The protocol versions this server speaks, newest first. 2025-06-18 asks
/// for nothing the server does otherwise than under 2025-11-25, and agents
/// built on older libraries still open with it.
pub(crate) const MCP_VERSIONS: [&str; 3] =
    [MCP_VERSION_2026_07_28, MCP_VERSION_2025_11_25, "2025-06-18"];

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

pub fn runtime_dir() -> PathBuf {
    if let Some(xdg) = env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(xdg).join("nitpick");
    }
    // The shared temp dir needs a per-user name, or two users' daemons would
    // fight over the same session files (and the first user's 0700-less
    // directory would block the second outright).
    let uid = std::fs::metadata("/proc/self").map_or(0, |m| {
        use std::os::unix::fs::MetadataExt;
        m.uid()
    });
    env::temp_dir().join(format!("nitpick-{uid}"))
}

/// The user this process runs as, read from the owner of a file it creates.
/// (The workspace forbids `unsafe`, which calling `geteuid` would need.)
fn current_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    tempfile::tempfile()
        .and_then(|file| file.metadata())
        .or_else(|_| fs::metadata("/proc/self"))
        .ok()
        .map(|meta| meta.uid())
}

/// Why `dir` cannot hold this user's session files, if it cannot: it must be
/// a real directory that this user owns and nobody else can write to. When
/// the user cannot be told, the directory is not trusted.
fn runtime_dir_fault(dir: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return Some(format!("{} cannot be read", dir.display()));
    };
    if !meta.is_dir() {
        return Some(format!("{} is not a directory", dir.display()));
    }
    match current_uid() {
        None => {
            return Some(format!(
                "{} cannot be checked: the user this process runs as is unknown",
                dir.display()
            ))
        }
        Some(me) if me != meta.uid() => {
            return Some(format!("{} belongs to another user", dir.display()))
        }
        Some(_) => {}
    }
    (meta.mode() & 0o022 != 0).then(|| format!("{} can be written by other users", dir.display()))
}

/// Creates the runtime directory if needed and makes sure it is this user's
/// alone. Without `XDG_RUNTIME_DIR` it lives in the shared temp directory,
/// where another user could have made `nitpick-<uid>` first and would then
/// be able to swap the session, token and socket files written into it.
pub fn private_runtime_dir() -> ProtoResult<PathBuf> {
    let dir = runtime_dir();
    make_private(&dir)?;
    Ok(dir)
}

/// Creates `dir` if needed, tightens it if it is this user's, and refuses
/// it if it then is not a directory that this user alone can write.
fn make_private(dir: &Path) -> ProtoResult<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to create runtime dir {}: {e}", dir.display()),
        })?;
    // An older version, or the desktop session, may have made the directory
    // with the default mode, and then it is ours to tighten. Whose it is
    // comes first: changing the mode of a name another user owns would
    // follow wherever they point that name the moment after it was looked
    // at. A directory this user owns cannot be swapped by anyone else.
    let loose_and_ours = fs::symlink_metadata(dir).is_ok_and(|meta| {
        meta.is_dir() && meta.mode() & 0o077 != 0 && current_uid() == Some(meta.uid())
    });
    if loose_and_ours {
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    match runtime_dir_fault(dir) {
        Some(why) => Err(NitpickProtoError::UnsafePath {
            path: format!("directory {why}"),
        }),
        None => Ok(()),
    }
}

/// Whether `path` is this user's own file, socket or directory, and not a
/// link. The runtime directory may have been open to others before it was
/// tightened (an older version made it with whatever mode the umask gave),
/// and a file planted then would still be in it. What another user made is
/// still theirs, which is how a client tells it from what the server wrote.
pub fn owned_by_this_user(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::symlink_metadata(path)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && current_uid() == Some(meta.uid()))
}

/// Whether the runtime directory can be trusted to hold this user's token:
/// what a client checks before it reads a token from it or sends one to a
/// socket inside it.
pub fn runtime_dir_is_private() -> bool {
    runtime_dir_fault(&runtime_dir()).is_none()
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

/// The eight hex digits that name a workspace's files in the runtime
/// directory, and the workspace to its page, from its canonical path.
pub(crate) fn workspace_tag(workspace_root: &Path) -> String {
    let mut hash = Sha256::new();
    hash.update(workspace_root.display().to_string().as_bytes());
    hex::encode(hash.finalize())[..8].to_owned()
}

/// The folder for this user's persistent state: `$XDG_STATE_HOME`, else
/// `~/.local/state`. An empty or relative value is ignored, as the XDG base
/// directory specification says, so it cannot point into the current folder.
fn state_home(xdg_state_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let absolute = |value: OsString| Some(PathBuf::from(value)).filter(|p| p.is_absolute());
    xdg_state_home.and_then(absolute).or_else(|| {
        home.and_then(absolute)
            .map(|h| h.join(".local").join("state"))
    })
}

/// Where the daemon keeps the chat history and the proof cache for the
/// project whose canonical path is given: a folder in the user's state
/// folder that only this user can write. A checkout can ship files of
/// any name, so nothing the daemon trusts is read from it.
pub fn workspace_state_dir(workspace_root: &Path) -> ProtoResult<PathBuf> {
    let base = state_home(env::var_os("XDG_STATE_HOME"), env::var_os("HOME")).ok_or_else(|| {
        NitpickProtoError::StorageOrIo {
            detail: "no state folder: set HOME or XDG_STATE_HOME to an absolute path".to_owned(),
        }
    })?;
    let mut hash = Sha256::new();
    hash.update(workspace_root.display().to_string().as_bytes());
    let dir = base
        .join("nitpick-ide")
        .join(&hex::encode(hash.finalize())[..16]);
    make_private(&dir)?;
    Ok(dir)
}

/// Where the server for the workspace at `workspace_root` (its canonical
/// path) writes its session file. It is in the runtime directory, which
/// only this user can write. The copy in the workspace's own
/// `.nitpick/mcp-endpoint.json` is a pointer for people and tools to look
/// at; a checkout can ship a file of that name, so nothing that carries the
/// token goes by it.
pub fn workspace_session_path(workspace_root: &Path) -> PathBuf {
    runtime_dir().join(format!(
        "ide-session-{}.json",
        workspace_tag(workspace_root)
    ))
}

/// Where the server for the workspace at `workspace_root` keeps its bearer
/// token. A session for one workspace names this file and no other, so a
/// session file cannot hand out another workspace's token.
pub fn workspace_token_path(workspace_root: &Path) -> PathBuf {
    runtime_dir().join(format!("token-{}.secret", workspace_tag(workspace_root)))
}

pub fn write_session_and_token_files(
    workspace_root: &Path,
    http_endpoint: Option<&str>,
    socket: &Path,
    bearer_token: &str,
) -> ProtoResult<(PathBuf, PathBuf)> {
    let rt = private_runtime_dir()?;

    let token_path = workspace_token_path(workspace_root);
    if rt.is_symlink() || workspace_root.join(".nitpick").is_symlink() {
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
        "supportedMcpVersions": MCP_VERSIONS
    });
    if let Some(endpoint) = http_endpoint {
        session_json["httpEndpoint"] = serde_json::json!(endpoint);
    }
    // Per-workspace name first (so two daemons do not overwrite each other),
    // plus the historical shared name for clients that look there.
    let session_path = workspace_session_path(workspace_root);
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
        if !MCP_VERSIONS.contains(&ver) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_home_ignores_relative_and_empty_values() {
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(
            state_home(os("/x/state"), os("/h")),
            Some(PathBuf::from("/x/state"))
        );
        for odd in ["", "state", "./state"] {
            assert_eq!(
                state_home(os(odd), os("/h")),
                Some(PathBuf::from("/h/.local/state")),
                "XDG_STATE_HOME={odd:?}"
            );
        }
        assert_eq!(state_home(None, os("relative/home")), None);
        assert_eq!(state_home(None, None), None);
    }

    #[test]
    fn only_a_directory_this_user_alone_can_write_holds_session_files() -> std::io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir()?;
        let dir = root.path().join("nitpick");
        assert!(runtime_dir_fault(&dir).is_some_and(|why| why.contains("cannot be read")));

        fs::create_dir(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        assert_eq!(runtime_dir_fault(&dir), None);
        // Readable by others is fine (the files inside are 0600); writable is not.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
        assert_eq!(runtime_dir_fault(&dir), None);
        for mode in [0o777, 0o770, 0o1777, 0o702] {
            fs::set_permissions(&dir, fs::Permissions::from_mode(mode))?;
            assert!(
                runtime_dir_fault(&dir).is_some_and(|why| why.contains("written by other users")),
                "{mode:o}"
            );
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;

        // A link to a good directory is still refused: whoever made the link
        // decides where it points tomorrow.
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&dir, &link)?;
        assert!(runtime_dir_fault(&link).is_some_and(|why| why.contains("not a directory")));
        let file = root.path().join("file");
        fs::write(&file, "")?;
        assert!(runtime_dir_fault(&file).is_some_and(|why| why.contains("not a directory")));

        // The owner of a new file is this user, whoever that is.
        assert_eq!(current_uid(), Some(fs::metadata(&dir)?.uid()));
        // Giving the directory away needs privileges; where the test has
        // them, a directory that belongs to someone else is refused.
        let other = fs::metadata(&dir)?.uid().wrapping_add(1);
        if std::os::unix::fs::chown(&dir, Some(other), None).is_ok() {
            assert!(runtime_dir_fault(&dir).is_some_and(|why| why.contains("another user")));
        }
        Ok(())
    }

    #[test]
    fn a_directory_is_tightened_only_once_it_is_known_to_be_ours() -> std::io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir()?;
        let mode = |path: &Path| fs::symlink_metadata(path).map(|meta| meta.mode() & 0o7777);
        // A new directory is made private, and so is a loose one of ours.
        let fresh = root.path().join("a").join("nitpick");
        assert!(make_private(&fresh).is_ok());
        assert_eq!(mode(&fresh)?, 0o700);
        for loose in [0o755, 0o777, 0o770] {
            fs::set_permissions(&fresh, fs::Permissions::from_mode(loose))?;
            assert!(make_private(&fresh).is_ok(), "{loose:o}");
            assert_eq!(mode(&fresh)?, 0o700, "{loose:o}");
        }
        // A link is refused, and what it points to keeps its mode: the
        // mode is not changed through a name that may not be ours.
        let target = root.path().join("target");
        fs::create_dir(&target)?;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&target, &link)?;
        assert!(make_private(&link).is_err());
        assert_eq!(mode(&target)?, 0o755);
        // Where the test may give a directory away, one that belongs to
        // someone else is refused and left exactly as it was.
        let theirs = root.path().join("theirs");
        fs::create_dir(&theirs)?;
        fs::set_permissions(&theirs, fs::Permissions::from_mode(0o777))?;
        let other = fs::metadata(&theirs)?.uid().wrapping_add(1);
        if std::os::unix::fs::chown(&theirs, Some(other), None).is_ok() {
            let refused = make_private(&theirs);
            assert!(
                format!("{refused:?}").contains("another user"),
                "{refused:?}"
            );
            assert_eq!(mode(&theirs)?, 0o777);
        }
        Ok(())
    }

    #[test]
    fn what_another_user_made_is_told_apart_by_its_owner() -> std::io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir()?;
        let mine = root.path().join("ide-session-0a1b2c3d.json");
        fs::write(&mine, "{}")?;
        assert!(owned_by_this_user(&mine));
        assert!(owned_by_this_user(root.path()));
        assert!(!owned_by_this_user(&root.path().join("missing")));
        // A link to a file of ours is not that file: whoever made the link
        // chose the name it answers to.
        let link = root.path().join("link.json");
        std::os::unix::fs::symlink(&mine, &link)?;
        assert!(!owned_by_this_user(&link));
        // Where the test may give a file away, it stops being ours.
        let other = fs::metadata(&mine)?.uid().wrapping_add(1);
        if std::os::unix::fs::chown(&mine, Some(other), None).is_ok() {
            assert!(!owned_by_this_user(&mine));
        }
        Ok(())
    }

    #[test]
    fn a_workspace_has_its_own_session_file_in_the_runtime_directory() {
        let a = workspace_session_path(Path::new("/home/someone/project-a"));
        let b = workspace_session_path(Path::new("/home/someone/project-b"));
        assert_ne!(a, b);
        assert_eq!(a.parent(), Some(runtime_dir().as_path()));
        let name = a.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        assert!(
            name.starts_with("ide-session-") && name.ends_with(".json"),
            "{name}"
        );
        assert_eq!(name.len(), "ide-session-".len() + 8 + ".json".len());
        // Its token file carries the same tag, and no other workspace's.
        let tag = &name["ide-session-".len()..name.len() - ".json".len()];
        let token = workspace_token_path(Path::new("/home/someone/project-a"));
        assert_eq!(
            token.file_name().and_then(|n| n.to_str()),
            Some(format!("token-{tag}.secret").as_str())
        );
        assert_ne!(
            token,
            workspace_token_path(Path::new("/home/someone/project-b"))
        );
        // The same workspace always gets the same file.
        assert_eq!(
            a,
            workspace_session_path(Path::new("/home/someone/project-a"))
        );
    }
}
