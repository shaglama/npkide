//! Workbench-only Git operations (status, side-by-side diff, stage, unstage,
//! discard, commit, branch switch/create, pull, and push).
//!
//! Security model:
//! - Every route lives behind `check_page` (requiring the per-start workbench
//!   token and matching workspace tag) and is never exposed to MCP clients.
//! - `git` is always invoked directly via argv (`tokio::process::Command::new("git")`),
//!   never through a shell, with `GIT_TERMINAL_PROMPT=0`, `NITPICKD_UI_TOKEN`
//!   removed, `--` separating file paths, strict path and branch validation,
//!   and bounded timeouts.
//! - A path that the page names is that one file, never a pattern: Git would
//!   otherwise take `data[1].txt` for `data1.txt` as well.

use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::transport::AppState;

const LOCAL_GIT_TIMEOUT: Duration = Duration::from_secs(15);
/// A commit, pull or push can run the project's hooks or move a lot of data.
const LONG_GIT_TIMEOUT: Duration = Duration::from_secs(300);
/// Makes every path of a command stand for itself.
const LITERAL: &str = "--literal-pathspecs";
const MAX_DIFF_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
struct GitOutput {
    status: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl GitOutput {
    fn ok(&self) -> bool {
        self.status == 0
    }

    fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_owned()
    }
}

#[derive(Debug)]
enum GitExecError {
    NotInstalled,
    Timeout,
    Io(String),
}

async fn run_git(
    cwd: &Path,
    args: &[&str],
    stdin_data: Option<&[u8]>,
    timeout: Duration,
) -> Result<GitOutput, GitExecError> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("LC_ALL", "C")
        .env("GCM_INTERACTIVE", "never")
        // The page asks for the status every few seconds. That must not take
        // the index from a command that runs in a terminal.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove("NITPICKD_UI_TOKEN")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(GitExecError::NotInstalled),
        Err(e) => return Err(GitExecError::Io(e.to_string())),
    };

    if let Some(bytes) = stdin_data {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(bytes).await;
            let _ = stdin.shutdown().await;
        }
    }

    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => Ok(GitOutput {
            status: out.status.code().unwrap_or(-1),
            stdout: out.stdout,
            stderr: out.stderr,
        }),
        Ok(Err(e)) => Err(GitExecError::Io(e.to_string())),
        Err(_) => Err(GitExecError::Timeout),
    }
}

/// Options for a command that talks to a remote. `ssh` asks for a passphrase or
/// about an unknown host on the terminal that `nitpickd` was started from,
/// where nobody looks. It fails with its reason instead, unless the person has
/// set a command of their own.
async fn remote_options(repo_root: &Path) -> Vec<&'static str> {
    let own = ["GIT_SSH_COMMAND", "GIT_SSH"]
        .iter()
        .any(|name| std::env::var_os(name).is_some())
        || run_git(
            repo_root,
            &["config", "--get", "core.sshCommand"],
            None,
            LOCAL_GIT_TIMEOUT,
        )
        .await
        .is_ok_and(|out| out.ok());
    if own {
        Vec::new()
    } else {
        vec!["-c", "core.sshCommand=ssh -o BatchMode=yes"]
    }
}

fn fail(status: StatusCode, error: impl Into<String>) -> Response {
    (status, Json(json!({ "error": error.into() }))).into_response()
}

fn exec_err_response(err: GitExecError) -> Response {
    match err {
        GitExecError::NotInstalled => fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "git is not installed on PATH",
        ),
        GitExecError::Timeout => fail(StatusCode::GATEWAY_TIMEOUT, "git command timed out"),
        GitExecError::Io(msg) => fail(StatusCode::INTERNAL_SERVER_ERROR, msg),
    }
}

#[derive(Debug)]
struct RepoContext {
    repo_root: PathBuf,
    /// Workspace path relative to `repo_root`, empty or ending with `/`.
    prefix: String,
    /// Relative prefix of daemon `state_dir` if it lives inside workspace (tests).
    state_rel_prefix: Option<String>,
}

impl RepoContext {
    fn to_repo_rel(&self, ws_rel: &str) -> String {
        format!("{}{}", self.prefix, ws_rel)
    }

    fn strip_repo_rel<'a>(&self, repo_rel: &'a str) -> Option<&'a str> {
        let ws_rel = if self.prefix.is_empty() {
            repo_rel
        } else {
            repo_rel.strip_prefix(&self.prefix)?
        };
        if is_ephemeral_runtime_file(ws_rel) {
            return None;
        }
        if let Some(state_prefix) = &self.state_rel_prefix {
            if ws_rel == state_prefix.trim_end_matches('/') || ws_rel.starts_with(state_prefix) {
                return None;
            }
        }
        Some(ws_rel)
    }
}

fn is_ephemeral_runtime_file(ws_rel: &str) -> bool {
    ws_rel.eq_ignore_ascii_case(".nitpick/mcp-endpoint.json")
}

async fn detect_repo(state: &AppState) -> Result<Option<RepoContext>, GitExecError> {
    let ws = state.wb.workspace_root();
    let out = run_git(
        ws,
        &["rev-parse", "--show-toplevel", "--show-prefix"],
        None,
        LOCAL_GIT_TIMEOUT,
    )
    .await?;
    if !out.ok() {
        return Ok(None);
    }
    let text = out.stdout_str();
    let mut lines = text.lines();
    let Some(top) = lines.next().filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let prefix = lines.next().unwrap_or("").to_owned();
    let state_rel_prefix = state
        .state_dir
        .strip_prefix(ws)
        .ok()
        .map(|p| {
            let mut s = p.to_string_lossy().replace('\\', "/");
            if !s.is_empty() && !s.ends_with('/') {
                s.push('/');
            }
            s
        })
        .filter(|s| !s.is_empty());

    Ok(Some(RepoContext {
        repo_root: PathBuf::from(top),
        prefix,
        state_rel_prefix,
    }))
}

fn validate_git_rel_path(state: &AppState, rel_path: &str) -> Result<PathBuf, Response> {
    if rel_path.is_empty()
        || rel_path.starts_with('/')
        || rel_path.contains('\\')
        || rel_path.bytes().any(|b| b < 0x20 || b == 0x7f)
        || is_ephemeral_runtime_file(rel_path)
    {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            format!("Invalid relative path: {rel_path}"),
        ));
    }
    if rel_path
        .split('/')
        .any(|c| matches!(c, "" | "." | "..") || c.eq_ignore_ascii_case(".git"))
        || !Path::new(rel_path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            format!("Unsafe path: {rel_path}"),
        ));
    }
    let root = state.wb.workspace_root();
    let full = root.join(rel_path);
    if full.starts_with(&state.state_dir) {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            format!("Refusing to access daemon state path {rel_path}"),
        ));
    }
    // Reject symlinked ancestor traversal outside workspace_root.
    let mut cur = root.to_path_buf();
    for comp in Path::new(rel_path).components() {
        cur.push(comp);
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                if let Ok(canon) = cur.canonicalize() {
                    if !canon.starts_with(root) {
                        return Err(fail(
                            StatusCode::BAD_REQUEST,
                            format!("Symlink escapes workspace: {rel_path}"),
                        ));
                    }
                }
            }
        }
    }
    Ok(full)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GitFileChange {
    rel_path: String,
    status: String,
    orig_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GitBranchInfo {
    name: String,
    current: bool,
    upstream: Option<String>,
    ahead: u32,
    behind: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GitCommitSummary {
    oid: String,
    subject: String,
    author: String,
    relative_time: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GitStatusPayload {
    available: bool,
    is_repo: bool,
    repo_root: Option<String>,
    branch: Option<String>,
    head_oid: Option<String>,
    detached: bool,
    unborn: bool,
    upstream: Option<String>,
    ahead: u32,
    behind: u32,
    has_remote: bool,
    staged: Vec<GitFileChange>,
    unstaged: Vec<GitFileChange>,
    untracked: Vec<GitFileChange>,
    conflicts: Vec<GitFileChange>,
    /// Staged files outside the folder that is served, from the top of the
    /// repository. A commit takes them too.
    staged_outside: Vec<String>,
    /// A merge waits to be committed.
    merging: bool,
    branches: Vec<GitBranchInfo>,
    recent_commits: Vec<GitCommitSummary>,
}

fn empty_status(available: bool) -> GitStatusPayload {
    GitStatusPayload {
        available,
        is_repo: false,
        repo_root: None,
        branch: None,
        head_oid: None,
        detached: false,
        unborn: false,
        upstream: None,
        ahead: 0,
        behind: 0,
        has_remote: false,
        staged: Vec::new(),
        unstaged: Vec::new(),
        untracked: Vec::new(),
        conflicts: Vec::new(),
        staged_outside: Vec::new(),
        merging: false,
        branches: Vec::new(),
        recent_commits: Vec::new(),
    }
}

fn parse_track_counts(track: &str) -> (u32, u32) {
    let mut ahead = 0u32;
    let mut behind = 0u32;
    for part in track.split(',') {
        let trimmed = part.trim();
        if let Some(n) = trimmed.strip_prefix("ahead ") {
            ahead = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = trimmed.strip_prefix("behind ") {
            behind = n.trim().parse().unwrap_or(0);
        }
    }
    (ahead, behind)
}

#[derive(Debug, Default)]
struct ParsedStatus {
    branch: Option<String>,
    head_oid: Option<String>,
    detached: bool,
    unborn: bool,
    upstream: Option<String>,
    ahead: u32,
    behind: u32,
    staged: Vec<GitFileChange>,
    unstaged: Vec<GitFileChange>,
    untracked: Vec<GitFileChange>,
    conflicts: Vec<GitFileChange>,
}

fn parse_porcelain_v2_z(raw: &[u8], repo: &RepoContext) -> ParsedStatus {
    let mut parsed = ParsedStatus::default();
    let entries: Vec<&[u8]> = raw.split(|&b| b == 0).filter(|s| !s.is_empty()).collect();
    let mut i = 0usize;
    while i < entries.len() {
        let entry = String::from_utf8_lossy(entries[i]);
        i += 1;
        if let Some(rest) = entry.strip_prefix("# ") {
            if let Some(oid) = rest.strip_prefix("branch.oid ") {
                if oid == "(initial)" {
                    parsed.unborn = true;
                } else {
                    parsed.head_oid = Some(oid.chars().take(7).collect());
                }
            } else if let Some(head) = rest.strip_prefix("branch.head ") {
                if head == "(detached)" {
                    parsed.detached = true;
                } else {
                    parsed.branch = Some(head.to_owned());
                }
            } else if let Some(up) = rest.strip_prefix("branch.upstream ") {
                parsed.upstream = Some(up.to_owned());
            } else if let Some(ab) = rest.strip_prefix("branch.ab ") {
                let mut parts = ab.split_whitespace();
                if let Some(a) = parts.next().and_then(|s| s.strip_prefix('+')) {
                    parsed.ahead = a.parse().unwrap_or(0);
                }
                if let Some(b) = parts.next().and_then(|s| s.strip_prefix('-')) {
                    parsed.behind = b.parse().unwrap_or(0);
                }
            }
            continue;
        }

        if let Some(rest) = entry.strip_prefix("1 ") {
            // `1 XY sub mH mI mW hH hI path`
            let mut fields = rest.splitn(8, ' ');
            let Some(xy) = fields.next() else { continue };
            let Some(repo_rel) = fields.nth(6) else {
                continue;
            };
            let Some(ws_rel) = repo.strip_repo_rel(repo_rel) else {
                continue;
            };
            let mut chars = xy.chars();
            let x = chars.next().unwrap_or('.');
            let y = chars.next().unwrap_or('.');
            if x != '.' {
                parsed.staged.push(GitFileChange {
                    rel_path: ws_rel.to_owned(),
                    status: x.to_string(),
                    orig_path: None,
                });
            }
            if y != '.' {
                parsed.unstaged.push(GitFileChange {
                    rel_path: ws_rel.to_owned(),
                    status: y.to_string(),
                    orig_path: None,
                });
            }
        } else if let Some(rest) = entry.strip_prefix("2 ") {
            // `2 XY sub mH mI mW hH hI Xscore path\0origPath`
            let orig_raw = entries
                .get(i)
                .map(|b| String::from_utf8_lossy(b).into_owned());
            if orig_raw.is_some() {
                i += 1;
            }
            let mut fields = rest.splitn(9, ' ');
            let Some(xy) = fields.next() else { continue };
            let Some(repo_rel) = fields.nth(7) else {
                continue;
            };
            let Some(ws_rel) = repo.strip_repo_rel(repo_rel) else {
                continue;
            };
            let orig_path = orig_raw
                .as_deref()
                .and_then(|o| repo.strip_repo_rel(o))
                .map(str::to_owned);
            let mut chars = xy.chars();
            let x = chars.next().unwrap_or('.');
            let y = chars.next().unwrap_or('.');
            if x != '.' {
                parsed.staged.push(GitFileChange {
                    rel_path: ws_rel.to_owned(),
                    status: x.to_string(),
                    orig_path: orig_path.clone(),
                });
            }
            if y != '.' {
                parsed.unstaged.push(GitFileChange {
                    rel_path: ws_rel.to_owned(),
                    status: y.to_string(),
                    orig_path: None,
                });
            }
        } else if let Some(rest) = entry.strip_prefix("u ") {
            // `u XY sub m1 m2 m3 mW h1 h2 h3 path`
            let mut fields = rest.splitn(10, ' ');
            let Some(xy) = fields.next() else { continue };
            let Some(repo_rel) = fields.nth(8) else {
                continue;
            };
            let Some(ws_rel) = repo.strip_repo_rel(repo_rel) else {
                continue;
            };
            parsed.conflicts.push(GitFileChange {
                rel_path: ws_rel.to_owned(),
                status: xy.to_owned(),
                orig_path: None,
            });
        } else if let Some(repo_rel) = entry.strip_prefix("? ") {
            if let Some(ws_rel) = repo.strip_repo_rel(repo_rel) {
                parsed.untracked.push(GitFileChange {
                    rel_path: ws_rel.to_owned(),
                    status: "?".to_owned(),
                    orig_path: None,
                });
            }
        }
    }

    parsed.staged.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    parsed.unstaged.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    parsed.untracked.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    parsed.conflicts.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    parsed
}

/// What is staged outside the folder that is served.
async fn staged_outside(repo: &RepoContext) -> Result<Vec<String>, GitExecError> {
    if repo.prefix.is_empty() {
        return Ok(Vec::new());
    }
    let out = run_git(
        &repo.repo_root,
        &["diff", "--cached", "--name-only", "--no-renames", "-z"],
        None,
        LOCAL_GIT_TIMEOUT,
    )
    .await?;
    if !out.ok() {
        return Err(GitExecError::Io(out.stderr_str()));
    }
    Ok(out
        .stdout_str()
        .split('\0')
        .filter(|path| !path.is_empty() && !path.starts_with(&repo.prefix))
        .map(str::to_owned)
        .collect())
}

/// Where a staged file was before it was renamed or copied, from the top of
/// the repository, with the letter for which of the two it was.
async fn staged_origin(
    repo: &RepoContext,
    repo_rel: &str,
) -> Result<Option<(char, String)>, GitExecError> {
    let out = run_git(
        &repo.repo_root,
        &["diff", "--cached", "--name-status", "-M", "-z"],
        None,
        LOCAL_GIT_TIMEOUT,
    )
    .await?;
    let text = out.stdout_str();
    let mut fields = text.split('\0');
    while let (Some(kind), Some(path)) = (fields.next(), fields.next()) {
        if let Some(letter) = kind.chars().next().filter(|c| matches!(c, 'R' | 'C')) {
            if fields.next() == Some(repo_rel) {
                return Ok(Some((letter, path.to_owned())));
            }
        }
    }
    Ok(None)
}

async fn collect_status(state: &AppState) -> Result<GitStatusPayload, GitExecError> {
    let repo = match detect_repo(state).await {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(empty_status(true)),
        Err(GitExecError::NotInstalled) => return Ok(empty_status(false)),
        Err(e) => return Err(e),
    };

    let ws = state.wb.workspace_root();
    let (status_out, branches_out, remotes_out, log_out, outside, merge_head) = tokio::join!(
        run_git(
            ws,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--untracked-files=all",
                "--",
                ".",
            ],
            None,
            LOCAL_GIT_TIMEOUT,
        ),
        run_git(
            &repo.repo_root,
            &[
                "for-each-ref",
                "--sort=refname",
                "--format=%(HEAD)\t%(refname:short)\t%(upstream:short)\t%(upstream:track,nobracket)",
                "refs/heads",
            ],
            None,
            LOCAL_GIT_TIMEOUT,
        ),
        run_git(&repo.repo_root, &["remote"], None, LOCAL_GIT_TIMEOUT),
        run_git(
            &repo.repo_root,
            &[
                "-c",
                "log.showSignature=false",
                "log",
                "-n",
                "12",
                "--no-color",
                "--format=%h%x09%s%x09%an%x09%cr",
            ],
            None,
            LOCAL_GIT_TIMEOUT,
        ),
        staged_outside(&repo),
        run_git(
            &repo.repo_root,
            &["rev-parse", "--quiet", "--verify", "MERGE_HEAD"],
            None,
            LOCAL_GIT_TIMEOUT,
        ),
    );

    let status_out = status_out?;
    if !status_out.ok() {
        return Err(GitExecError::Io(status_out.stderr_str()));
    }
    let parsed = parse_porcelain_v2_z(&status_out.stdout, &repo);

    let mut branches = Vec::new();
    if let Ok(br_out) = branches_out {
        if br_out.ok() {
            for line in br_out.stdout_str().lines() {
                if line.is_empty() {
                    continue;
                }
                let parts: Vec<&str> = line.split('\t').collect();
                let current = parts.first().copied() == Some("*");
                let Some(name) = parts.get(1).copied().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let upstream = parts
                    .get(2)
                    .copied()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let (ahead, behind) = parts
                    .get(3)
                    .copied()
                    .map(parse_track_counts)
                    .unwrap_or((0, 0));
                branches.push(GitBranchInfo {
                    name: name.to_owned(),
                    current,
                    upstream,
                    ahead,
                    behind,
                });
            }
        }
    }
    if branches.is_empty() {
        if let Some(name) = &parsed.branch {
            branches.push(GitBranchInfo {
                name: name.clone(),
                current: true,
                upstream: parsed.upstream.clone(),
                ahead: parsed.ahead,
                behind: parsed.behind,
            });
        }
    }

    let has_remote = remotes_out
        .ok()
        .is_some_and(|r| r.ok() && !r.stdout_str().trim().is_empty());

    let mut recent_commits = Vec::new();
    if let Ok(log) = log_out {
        if log.ok() {
            for line in log.stdout_str().lines() {
                if line.is_empty() {
                    continue;
                }
                let mut parts = line.splitn(4, '\t');
                let Some(oid) = parts.next().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let subject = parts.next().unwrap_or("").to_owned();
                let author = parts.next().unwrap_or("").to_owned();
                let relative_time = parts.next().unwrap_or("").to_owned();
                recent_commits.push(GitCommitSummary {
                    oid: oid.to_owned(),
                    subject,
                    author,
                    relative_time,
                });
            }
        }
    }

    Ok(GitStatusPayload {
        available: true,
        is_repo: true,
        repo_root: Some(repo.repo_root.display().to_string()),
        branch: parsed.branch,
        head_oid: parsed.head_oid,
        detached: parsed.detached,
        unborn: parsed.unborn,
        upstream: parsed.upstream,
        ahead: parsed.ahead,
        behind: parsed.behind,
        has_remote,
        staged: parsed.staged,
        unstaged: parsed.unstaged,
        untracked: parsed.untracked,
        conflicts: parsed.conflicts,
        staged_outside: outside?,
        merging: merge_head.is_ok_and(|out| out.ok()),
        branches,
        recent_commits,
    })
}

async fn require_repo(state: &AppState) -> Result<RepoContext, Response> {
    match detect_repo(state).await {
        Ok(Some(r)) => Ok(r),
        Ok(None) => Err(fail(
            StatusCode::BAD_REQUEST,
            "This workspace is not a Git repository",
        )),
        Err(e) => Err(exec_err_response(e)),
    }
}

pub(crate) async fn api_git_status(State(state): State<AppState>) -> Response {
    match collect_status(&state).await {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => exec_err_response(e),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiffQuery {
    rel_path: String,
    #[serde(default)]
    staged: bool,
}

async fn git_show_blob(repo_root: &Path, spec: &str) -> Result<Option<Vec<u8>>, GitExecError> {
    let out = run_git(repo_root, &["show", spec], None, LOCAL_GIT_TIMEOUT).await?;
    if out.ok() {
        Ok(Some(out.stdout))
    } else {
        Ok(None)
    }
}

fn decode_text_or_binary(bytes: &[u8]) -> Result<Option<String>, ()> {
    if bytes.len() > MAX_DIFF_BYTES {
        return Err(());
    }
    if bytes.contains(&0) {
        return Ok(None);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok(Some(s.to_owned())),
        Err(_) => Ok(None),
    }
}

pub(crate) async fn api_git_diff(
    State(state): State<AppState>,
    Query(q): Query<DiffQuery>,
) -> Response {
    let repo = match require_repo(&state).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let full = match validate_git_rel_path(&state, &q.rel_path) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let repo_rel = repo.to_repo_rel(&q.rel_path);

    let (orig_bytes, mod_bytes, orig_label, mod_label) = if q.staged {
        let head_spec = format!("HEAD:{repo_rel}");
        let idx_spec = format!(":0:{repo_rel}");
        let (head_res, idx_res) = tokio::join!(
            git_show_blob(&repo.repo_root, &head_spec),
            git_show_blob(&repo.repo_root, &idx_spec),
        );
        let orig = match head_res {
            Ok(Some(bytes)) => bytes,
            // It is new under this name, but what it was before may be known.
            Ok(None) => match staged_origin(&repo, &repo_rel).await {
                Ok(Some((_, from))) => {
                    match git_show_blob(&repo.repo_root, &format!("HEAD:{from}")).await {
                        Ok(v) => v.unwrap_or_default(),
                        Err(e) => return exec_err_response(e),
                    }
                }
                Ok(None) => Vec::new(),
                Err(e) => return exec_err_response(e),
            },
            Err(e) => return exec_err_response(e),
        };
        let modi = match idx_res {
            Ok(v) => v.unwrap_or_default(),
            Err(e) => return exec_err_response(e),
        };
        (orig, modi, "HEAD", "Index (staged)")
    } else {
        let idx_spec = format!(":0:{repo_rel}");
        let idx = match git_show_blob(&repo.repo_root, &idx_spec).await {
            Ok(v) => v,
            Err(e) => return exec_err_response(e),
        };
        let (orig, orig_label) = match idx {
            Some(bytes) => (bytes, "Index (staged)"),
            // A file in conflict has this branch's text beside the other's.
            None => match git_show_blob(&repo.repo_root, &format!(":2:{repo_rel}")).await {
                Ok(Some(bytes)) => (bytes, "This branch"),
                Ok(None) => (Vec::new(), "Untracked"),
                Err(e) => return exec_err_response(e),
            },
        };
        let modi = match tokio::fs::metadata(&full).await {
            Ok(m) if m.is_file() => {
                if usize::try_from(m.len()).unwrap_or(usize::MAX) > MAX_DIFF_BYTES {
                    return Json(json!({
                        "relPath": q.rel_path,
                        "staged": false,
                        "originalLabel": orig_label,
                        "modifiedLabel": "Working tree",
                        "original": "",
                        "modified": "",
                        "binary": false,
                        "truncated": true,
                    }))
                    .into_response();
                }
                match tokio::fs::read(&full).await {
                    Ok(bytes) => bytes,
                    Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
                }
            }
            _ => Vec::new(),
        };
        (orig, modi, orig_label, "Working tree")
    };

    let (original, modified, binary, truncated) = match (
        decode_text_or_binary(&orig_bytes),
        decode_text_or_binary(&mod_bytes),
    ) {
        (Err(()), _) | (_, Err(())) => (String::new(), String::new(), false, true),
        (Ok(Some(a)), Ok(Some(b))) => (a, b, false, false),
        _ => (String::new(), String::new(), true, false),
    };

    Json(json!({
        "relPath": q.rel_path,
        "staged": q.staged,
        "originalLabel": orig_label,
        "modifiedLabel": mod_label,
        "original": original,
        "modified": modified,
        "binary": binary,
        "truncated": truncated,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StageReq {
    #[serde(default)]
    rel_paths: Vec<String>,
    #[serde(default)]
    all: bool,
}

pub(crate) async fn api_git_stage(
    State(state): State<AppState>,
    Json(req): Json<StageReq>,
) -> Response {
    let _repo = match require_repo(&state).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.wb.workspace_root();
    let out = if req.all {
        run_git(
            ws,
            &[
                "add",
                "-A",
                "--",
                ".",
                ":(exclude).nitpick/mcp-endpoint.json",
            ],
            None,
            LOCAL_GIT_TIMEOUT,
        )
        .await
    } else {
        if req.rel_paths.is_empty() {
            return fail(StatusCode::BAD_REQUEST, "No files specified to stage");
        }
        for p in &req.rel_paths {
            if let Err(resp) = validate_git_rel_path(&state, p) {
                return resp;
            }
        }
        let mut args: Vec<&str> = vec![LITERAL, "add", "--"];
        args.extend(req.rel_paths.iter().map(String::as_str));
        run_git(ws, &args, None, LOCAL_GIT_TIMEOUT).await
    };

    let out = match out {
        Ok(o) => o,
        Err(e) => return exec_err_response(e),
    };
    if !out.ok() {
        return fail(
            StatusCode::BAD_REQUEST,
            non_empty_err(&out, "git add failed"),
        );
    }
    match collect_status(&state).await {
        Ok(status) => Json(json!({ "ok": true, "status": status })).into_response(),
        Err(e) => exec_err_response(e),
    }
}

pub(crate) async fn api_git_unstage(
    State(state): State<AppState>,
    Json(req): Json<StageReq>,
) -> Response {
    let repo = match require_repo(&state).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.wb.workspace_root();
    let has_head = run_git(
        &repo.repo_root,
        &["rev-parse", "--verify", "HEAD"],
        None,
        LOCAL_GIT_TIMEOUT,
    )
    .await
    .map(|o| o.ok())
    .unwrap_or(false);

    let out = if req.all {
        if has_head {
            run_git(
                ws,
                &["restore", "--staged", "--", "."],
                None,
                LOCAL_GIT_TIMEOUT,
            )
            .await
        } else {
            run_git(
                ws,
                &["rm", "--cached", "-r", "-f", "--", "."],
                None,
                LOCAL_GIT_TIMEOUT,
            )
            .await
        }
    } else {
        if req.rel_paths.is_empty() {
            return fail(StatusCode::BAD_REQUEST, "No files specified to unstage");
        }
        for p in &req.rel_paths {
            if let Err(resp) = validate_git_rel_path(&state, p) {
                return resp;
            }
        }
        // `-f` as the file may have changed since. It stays where it is.
        let mut args: Vec<&str> = if has_head {
            vec![LITERAL, "restore", "--staged", "--"]
        } else {
            vec![LITERAL, "rm", "--cached", "-f", "--"]
        };
        args.extend(req.rel_paths.iter().map(String::as_str));
        // A rename is staged under both names, and shown under the new one.
        let mut old_names = Vec::new();
        if has_head {
            for p in &req.rel_paths {
                match staged_origin(&repo, &repo.to_repo_rel(p)).await {
                    Ok(Some(('R', from))) => {
                        old_names.extend(repo.strip_repo_rel(&from).map(str::to_owned));
                    }
                    Ok(_) => {}
                    Err(e) => return exec_err_response(e),
                }
            }
        }
        args.extend(old_names.iter().map(String::as_str));
        run_git(ws, &args, None, LOCAL_GIT_TIMEOUT).await
    };

    let out = match out {
        Ok(o) => o,
        Err(e) => return exec_err_response(e),
    };
    if !out.ok() {
        return fail(
            StatusCode::BAD_REQUEST,
            non_empty_err(&out, "git unstage failed"),
        );
    }
    match collect_status(&state).await {
        Ok(status) => Json(json!({ "ok": true, "status": status })).into_response(),
        Err(e) => exec_err_response(e),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscardReq {
    rel_path: String,
    #[serde(default)]
    untracked: bool,
}

pub(crate) async fn api_git_discard(
    State(state): State<AppState>,
    Json(req): Json<DiscardReq>,
) -> Response {
    let _repo = match require_repo(&state).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let full = match validate_git_rel_path(&state, &req.rel_path) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if req.untracked {
        let meta = match fs::symlink_metadata(&full) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return fail(
                    StatusCode::NOT_FOUND,
                    format!("{} does not exist", req.rel_path),
                );
            }
            Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
        if meta.file_type().is_symlink() || meta.is_dir() {
            return fail(
                StatusCode::BAD_REQUEST,
                format!("Refusing to discard non-regular file {}", req.rel_path),
            );
        }
        if let Err(e) = fs::remove_file(&full) {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
    } else {
        let out = match run_git(
            state.wb.workspace_root(),
            &[LITERAL, "restore", "--worktree", "--", &req.rel_path],
            None,
            LOCAL_GIT_TIMEOUT,
        )
        .await
        {
            Ok(o) => o,
            Err(e) => return exec_err_response(e),
        };
        if !out.ok() {
            return fail(
                StatusCode::BAD_REQUEST,
                non_empty_err(&out, "git restore failed"),
            );
        }
    }
    if req.rel_path.ends_with(".npk") {
        state.names.forget(&full);
    }
    match collect_status(&state).await {
        Ok(status) => Json(json!({ "ok": true, "status": status })).into_response(),
        Err(e) => exec_err_response(e),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CommitReq {
    message: String,
    /// The person knows that staged files outside the folder go along.
    #[serde(default)]
    with_outside: bool,
    /// The exact list of staged files outside the folder the user confirmed.
    #[serde(default)]
    confirmed_outside: Option<Vec<String>>,
}

pub(crate) async fn api_git_commit(
    State(state): State<AppState>,
    Json(req): Json<CommitReq>,
) -> Response {
    let repo = match require_repo(&state).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let message = req.message.trim();
    if message.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "Commit message cannot be empty");
    }
    if req.confirmed_outside.is_some() || !req.with_outside {
        match staged_outside(&repo).await {
            Ok(outside) if outside.is_empty() => {}
            Ok(outside) => {
                let confirmed = req.confirmed_outside.as_deref().unwrap_or(&[]);
                let unconfirmed: Vec<&String> =
                    outside.iter().filter(|p| !confirmed.contains(p)).collect();
                if !unconfirmed.is_empty() {
                    let names: Vec<&str> = unconfirmed.iter().map(|s| s.as_str()).collect();
                    return fail(
                        StatusCode::CONFLICT,
                        format!(
                            "Files outside this folder are staged too: {}",
                            names.join(", ")
                        ),
                    );
                }
            }
            Err(e) => return exec_err_response(e),
        }
    }
    let out = match run_git(
        &repo.repo_root,
        &["commit", "-F", "-"],
        Some(message.as_bytes()),
        LONG_GIT_TIMEOUT,
    )
    .await
    {
        Ok(o) => o,
        Err(e) => return exec_err_response(e),
    };
    if !out.ok() {
        return fail(
            StatusCode::BAD_REQUEST,
            non_empty_err(&out, "git commit failed"),
        );
    }
    let oid = run_git(
        &repo.repo_root,
        &["rev-parse", "--short", "HEAD"],
        None,
        LOCAL_GIT_TIMEOUT,
    )
    .await
    .ok()
    .filter(GitOutput::ok)
    .map(|o| o.stdout_str().trim().to_owned());

    match collect_status(&state).await {
        Ok(status) => Json(json!({
            "ok": true,
            "oid": oid,
            "summary": out.stdout_str().lines().next().unwrap_or("Committed"),
            "status": status,
        }))
        .into_response(),
        Err(e) => exec_err_response(e),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SwitchBranchReq {
    branch: String,
    #[serde(default)]
    create: bool,
}

pub(crate) async fn api_git_switch_branch(
    State(state): State<AppState>,
    Json(req): Json<SwitchBranchReq>,
) -> Response {
    let repo = match require_repo(&state).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let branch = req.branch.trim();
    if branch.is_empty() || branch.starts_with('-') || branch.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return fail(StatusCode::BAD_REQUEST, "Invalid branch name");
    }
    let check = match run_git(
        &repo.repo_root,
        &["check-ref-format", "--branch", branch],
        None,
        LOCAL_GIT_TIMEOUT,
    )
    .await
    {
        Ok(o) => o,
        Err(e) => return exec_err_response(e),
    };
    if !check.ok() {
        return fail(
            StatusCode::BAD_REQUEST,
            format!("Invalid branch name: {branch}"),
        );
    }

    let args: Vec<&str> = if req.create {
        vec!["switch", "-c", branch]
    } else {
        vec!["switch", branch]
    };
    let out = match run_git(&repo.repo_root, &args, None, LOCAL_GIT_TIMEOUT).await {
        Ok(o) => o,
        Err(e) => return exec_err_response(e),
    };
    if !out.ok() {
        return fail(
            StatusCode::CONFLICT,
            non_empty_err(&out, "Could not switch branch"),
        );
    }
    match collect_status(&state).await {
        Ok(status) => {
            Json(json!({ "ok": true, "branch": branch, "status": status })).into_response()
        }
        Err(e) => exec_err_response(e),
    }
}

pub(crate) async fn api_git_pull(State(state): State<AppState>) -> Response {
    let repo = match require_repo(&state).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let mut args = remote_options(&repo.repo_root).await;
    args.extend(["pull", "--no-edit"]);
    let out = match run_git(&repo.repo_root, &args, None, LONG_GIT_TIMEOUT).await {
        Ok(o) => o,
        Err(e) => return exec_err_response(e),
    };
    if !out.ok() {
        // Git names the conflicts among its answers, and not as an error.
        let stdout = out.stdout_str();
        let conflicts: Vec<&str> = stdout
            .lines()
            .filter(|line| line.starts_with("CONFLICT"))
            .collect();
        if !conflicts.is_empty() {
            return fail(
                StatusCode::CONFLICT,
                format!("The pull stopped. {}", conflicts.join(". ")),
            );
        }
        return fail(
            StatusCode::BAD_REQUEST,
            non_empty_err(&out, "git pull failed"),
        );
    }
    let summary = first_non_empty(&out.stdout_str(), &out.stderr_str(), "Pulled");
    match collect_status(&state).await {
        Ok(status) => {
            Json(json!({ "ok": true, "output": summary, "status": status })).into_response()
        }
        Err(e) => exec_err_response(e),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PushReq {
    #[serde(default)]
    set_upstream: bool,
}

pub(crate) async fn api_git_push(
    State(state): State<AppState>,
    body: Option<Json<PushReq>>,
) -> Response {
    let repo = match require_repo(&state).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let req = body.map(|b| b.0).unwrap_or_default();
    let current = match collect_status(&state).await {
        Ok(s) => s,
        Err(e) => return exec_err_response(e),
    };
    let args: Vec<String> = if current.upstream.is_some() && !req.set_upstream {
        vec!["push".to_owned()]
    } else {
        let Some(branch) = current.branch else {
            return fail(
                StatusCode::BAD_REQUEST,
                "Cannot push from detached HEAD without a branch name",
            );
        };
        let remote = match run_git(&repo.repo_root, &["remote"], None, LOCAL_GIT_TIMEOUT).await {
            Ok(o) if o.ok() => {
                let list: Vec<String> = o
                    .stdout_str()
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                if list.iter().any(|r| r == "origin") {
                    Some("origin".to_owned())
                } else {
                    list.into_iter().next()
                }
            }
            Ok(_) => None,
            Err(e) => return exec_err_response(e),
        };
        let Some(remote) = remote else {
            return fail(StatusCode::BAD_REQUEST, "No Git remote is configured");
        };
        vec!["push".to_owned(), "-u".to_owned(), remote, branch]
    };

    let mut arg_refs = remote_options(&repo.repo_root).await;
    arg_refs.extend(args.iter().map(String::as_str));
    let out = match run_git(&repo.repo_root, &arg_refs, None, LONG_GIT_TIMEOUT).await {
        Ok(o) => o,
        Err(e) => return exec_err_response(e),
    };
    if !out.ok() {
        return fail(
            StatusCode::BAD_REQUEST,
            non_empty_err(&out, "git push failed"),
        );
    }
    let summary = first_non_empty(&out.stderr_str(), &out.stdout_str(), "Pushed");
    match collect_status(&state).await {
        Ok(status) => {
            Json(json!({ "ok": true, "output": summary, "status": status })).into_response()
        }
        Err(e) => exec_err_response(e),
    }
}

fn non_empty_err(out: &GitOutput, fallback: &str) -> String {
    let err = out.stderr_str();
    if !err.is_empty() {
        return err;
    }
    let std = out.stdout_str().trim().to_owned();
    if !std.is_empty() {
        return std;
    }
    fallback.to_owned()
}

fn first_non_empty(a: &str, b: &str, fallback: &str) -> String {
    for src in [a, b] {
        if let Some(line) = src.lines().map(str::trim).find(|l| !l.is_empty()) {
            return line.to_owned();
        }
    }
    fallback.to_owned()
}
