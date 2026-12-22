#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use nitpick_proto::domain::{
    DependencySourceReq, FormatConfig, IdeProfile, LayeredIdeConfig, McpServerConfig,
    McpTransportMode, NitpickManifest, ToolchainConfig, VerifyConfig, VerifyTrigger,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::WorkspaceManifestPort;
use nitpick_syntax::{lex, parse_syntax_tree, LexToken, SyntaxKind};
use toml_edit::DocumentMut;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    Func,
    Struct,
    Enum,
    Trait,
    Impl,
    Error,
    Rules,
    Extern,
    Unit,
    Macro,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemEntry {
    pub kind: ItemKind,
    pub name: String,
    pub is_pub: bool,
    pub signature_hash: String,
    pub start_byte: u32,
    pub end_byte: u32,
    /// Where the name is written, for an outline's selection.
    pub name_start_byte: u32,
    pub name_end_byte: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemTree {
    pub module_name: Option<String>,
    pub items: Vec<ItemEntry>,
    pub interface_blake3: String,
}

/// A declaration's name as the outline shows it, where the name is written
/// inside the declaration's text, and whether the declaration is `pub`.
struct DeclHeader {
    name: String,
    /// Byte range of the name inside the declaration's text.
    name_range: (usize, usize),
    is_pub: bool,
}

/// Reads a declaration's header from its tokens.
///
/// The text search this replaces took the first `func:` it found, which could
/// be one inside a comment above the declaration; gave a generic
/// `impl:<T: Ord>:Box<T>:Ord` an empty name, which editors refuse in an
/// outline; and did not see `pub` behind a leading comment.
fn decl_header(text: &str, keyword: &str) -> Option<DeclHeader> {
    let (tokens, _) = lex(text);
    let code: Vec<&LexToken<'_>> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    let is_pub = code.first().is_some_and(|t| t.text == "pub");
    // The header ends where the declaration's value begins.
    let header_len = code
        .iter()
        .position(|t| {
            matches!(
                t.kind,
                SyntaxKind::Eq | SyntaxKind::LBrace | SyntaxKind::Semi
            )
        })
        .unwrap_or(code.len());
    let header = &code[..header_len];
    let at = header.iter().position(|t| t.text == keyword)?;
    let span = |from: &LexToken<'_>, to: &LexToken<'_>| (from.start as usize, to.end as usize);
    let (name, name_range) = match keyword {
        // `Rules<Point>:r_q1`: the rule's own name is the last word.
        "Rules" => {
            let name = header.last().filter(|t| t.kind == SyntaxKind::Ident)?;
            (name.text.to_owned(), span(name, name))
        }
        // `impl:<T: Ord>:Box<T>:Ord`: everything after `impl:`, as written.
        "impl" => {
            let first = header.get(at + 2)?;
            let last = header.last()?;
            let (from, to) = span(first, last);
            let written = text.get(from..to)?;
            let name = written.split_whitespace().collect::<Vec<_>>().join(" ");
            (name, (from, to))
        }
        _ => {
            let colon = header.get(at + 1)?;
            let name = header.get(at + 2)?;
            if colon.kind != SyntaxKind::Colon {
                return None;
            }
            let shown = match name.kind {
                SyntaxKind::Ident | SyntaxKind::Keyword => name.text,
                // `extern:"libc"`
                SyntaxKind::StringLit => name.text.trim_matches('"'),
                _ => return None,
            };
            (shown.to_owned(), span(name, name))
        }
    };
    (!name.is_empty()).then_some(DeclHeader {
        name,
        name_range,
        is_pub,
    })
}

pub fn build_item_tree(source: &str) -> ItemTree {
    let root = parse_syntax_tree(source);
    let mut module_name: Option<String> = None;
    let mut items = Vec::new();
    let mut iface_hasher = blake3::Hasher::new();

    for child in root.children() {
        let kind = match child.kind() {
            SyntaxKind::ModDecl => {
                // The file's own header comes first; a later `mod:util;`
                // names a module the file loads.
                if module_name.is_none() {
                    module_name =
                        decl_header(&child.text().to_string(), "mod").map(|header| header.name);
                }
                continue;
            }
            SyntaxKind::FuncDecl => (ItemKind::Func, "func"),
            SyntaxKind::StructDecl => (ItemKind::Struct, "struct"),
            SyntaxKind::EnumDecl => (ItemKind::Enum, "enum"),
            SyntaxKind::TraitDecl => (ItemKind::Trait, "trait"),
            SyntaxKind::ImplDecl => (ItemKind::Impl, "impl"),
            SyntaxKind::ErrorDecl => (ItemKind::Error, "error"),
            SyntaxKind::RulesDecl => (ItemKind::Rules, "Rules"),
            SyntaxKind::ExternDecl => (ItemKind::Extern, "extern"),
            SyntaxKind::UnitDecl => (ItemKind::Unit, "unit"),
            SyntaxKind::MacroDecl => (ItemKind::Macro, "macro"),
            _ => continue,
        };
        let text = child.text().to_string();
        let sig_slice = text.split('{').next().unwrap_or(&text).trim();
        let sig_hash = blake3::hash(sig_slice.as_bytes()).to_hex().to_string();
        let start_byte: u32 = child.text_range().start().into();
        let end_byte: u32 = child.text_range().end().into();
        let header = decl_header(&text, kind.1);
        // A declaration too broken to name still gets a line in the outline,
        // and a name an editor accepts (an empty one is refused).
        let (name, name_range, is_pub) = match header {
            Some(h) => (h.name, h.name_range, h.is_pub),
            None => (format!("({})", kind.1), (0, 0), false),
        };
        let within = |offset: usize| {
            start_byte
                .saturating_add(u32::try_from(offset).unwrap_or(u32::MAX))
                .min(end_byte)
        };
        iface_hasher.update(sig_slice.as_bytes());
        iface_hasher.update(b"\n");
        items.push(ItemEntry {
            kind: kind.0,
            name,
            is_pub,
            signature_hash: sig_hash,
            start_byte,
            end_byte,
            name_start_byte: within(name_range.0),
            name_end_byte: within(name_range.1),
        });
    }

    ItemTree {
        module_name,
        items,
        interface_blake3: iface_hasher.finalize().to_hex().to_string(),
    }
}

pub fn profile_defaults(profile: IdeProfile) -> LayeredIdeConfig {
    let (extra_picky, debounce, trigger, tier1_rlimit) = match profile {
        IdeProfile::Learner => (false, 500, VerifyTrigger::OnSave, 2_000_000),
        IdeProfile::Standard => (false, 350, VerifyTrigger::OnSave, 2_000_000),
        IdeProfile::FormalStrict => (true, 250, VerifyTrigger::OnType, 5_000_000),
        IdeProfile::CompilerHacker => (false, 180, VerifyTrigger::Manual, 20_000_000),
    };
    LayeredIdeConfig {
        profile,
        toolchain: ToolchainConfig {
            npkc_path: None,
            npkg_path: None,
            llvm_bin_dir: None,
            z3_path: None,
            nikos_bin_dir: None,
            extra_picky_no_wildx: extra_picky,
            shadow_debounce_ms: debounce,
        },
        verify: VerifyConfig {
            trigger,
            tier1_rlimit,
            tier1_timeout_ms: 5_000,
            tier2_rlimit: 20_000_000,
            tier2_timeout_ms: 30_000,
        },
        formatter: FormatConfig {
            format_on_save: true,
            max_width: 100,
            indent_spaces: 4,
        },
        mcp_server: McpServerConfig {
            enabled: true,
            transport: McpTransportMode::UdsAndLoopbackHttp,
            await_reply_max_sec: 50,
            require_diff_approval: true,
        },
    }
}

/// The formatter widths the settings accept. A width given with one format
/// request is held to the same range.
pub const FORMATTER_MAX_WIDTH: std::ops::RangeInclusive<u32> = 60..=200;

fn config_error(detail: impl std::fmt::Display) -> NitpickProtoError {
    NitpickProtoError::StorageOrIo {
        detail: format!("invalid IDE settings: {detail}"),
    }
}

/// Pick profile defaults before layering explicit values. Deserialize each
/// layer with the protocol types so a malformed key cannot silently enable
/// a service, lower the verification tier or select a different profile.
fn layered_config(
    user: Option<&toml::Value>,
    workspace: Option<&toml::Value>,
) -> ProtoResult<LayeredIdeConfig> {
    let mut profile = IdeProfile::Standard;
    for layer in [user, workspace].into_iter().flatten() {
        if let Some(value) = layer.get("profile") {
            profile = value
                .clone()
                .try_into()
                .map_err(|e| config_error(format!("profile: {e}")))?;
        }
    }
    let mut cfg = profile_defaults(profile);
    for (layer, is_workspace) in [(user, false), (workspace, true)] {
        let Some(layer) = layer else { continue };
        let mut effective = toml::Value::try_from(&cfg).map_err(config_error)?;
        for section in ["toolchain", "formatter", "verify", "mcp_server"] {
            let Some(values) = layer.get(section) else {
                continue;
            };
            let values = values
                .as_table()
                .ok_or_else(|| config_error(format!("{section} must be a table")))?;
            let target = effective
                .get_mut(section)
                .and_then(toml::Value::as_table_mut)
                .ok_or_else(|| config_error(section))?;
            for (key, value) in values {
                // A checkout may tighten access. It cannot select an executable
                // or reverse a restriction from the user's own file.
                if is_workspace
                    && section == "toolchain"
                    && (key.ends_with("_path") || key.ends_with("_dir"))
                {
                    continue;
                }
                target.insert(key.clone(), value.clone());
            }
        }
        let mut next: LayeredIdeConfig = effective.try_into().map_err(config_error)?;
        if !next.mcp_server.require_diff_approval {
            return Err(config_error(
                "mcp_server.require_diff_approval must be true",
            ));
        }
        if is_workspace {
            // `no-wildx` is a refusal the person asked the compiler for, in
            // their own file or through the profile they chose there. A
            // checkout may add it; it may not take it away, whether by
            // setting the key or by choosing a laxer profile.
            next.toolchain.extra_picky_no_wildx |=
                layered_config(user, None)?.toolchain.extra_picky_no_wildx;
            next.mcp_server.enabled &= cfg.mcp_server.enabled;
            if cfg.mcp_server.transport == McpTransportMode::UdsOnly {
                next.mcp_server.transport = McpTransportMode::UdsOnly;
            }
        }
        for (key, value, min, max) in [
            (
                "mcp_server.await_reply_max_sec",
                u64::from(next.mcp_server.await_reply_max_sec),
                5,
                55,
            ),
            (
                "toolchain.shadow_debounce_ms",
                u64::from(next.toolchain.shadow_debounce_ms),
                50,
                5000,
            ),
            (
                "formatter.indent_spaces",
                u64::from(next.formatter.indent_spaces),
                1,
                16,
            ),
            (
                "formatter.max_width",
                u64::from(next.formatter.max_width),
                u64::from(*FORMATTER_MAX_WIDTH.start()),
                u64::from(*FORMATTER_MAX_WIDTH.end()),
            ),
            (
                "verify.tier1_rlimit",
                next.verify.tier1_rlimit,
                10_000,
                100_000_000,
            ),
            (
                "verify.tier2_rlimit",
                next.verify.tier2_rlimit,
                100_000,
                500_000_000,
            ),
            (
                "verify.tier1_timeout_ms",
                next.verify.tier1_timeout_ms,
                500,
                60_000,
            ),
            (
                "verify.tier2_timeout_ms",
                next.verify.tier2_timeout_ms,
                1000,
                300_000,
            ),
        ] {
            if !(min..=max).contains(&value) {
                return Err(config_error(format!("{key} must be in {min}..={max}")));
            }
        }
        cfg = next;
    }
    Ok(cfg)
}

fn merge_toml_edit_table(target: &mut toml_edit::Table, patch: &toml_edit::Table) {
    for (k, v) in patch.iter() {
        if let Some(patch_tbl) = v.as_table() {
            if let Some(existing_tbl) = target.get_mut(k).and_then(toml_edit::Item::as_table_mut) {
                merge_toml_edit_table(existing_tbl, patch_tbl);
                continue;
            }
        }
        if let Some(existing) = target.get_mut(k) {
            // Preserve leading/trailing decor comments when replacing scalar values
            if let (Some(old_val), Some(new_val)) = (existing.as_value(), v.as_value()) {
                let mut cloned = new_val.clone();
                *cloned.decor_mut() = old_val.decor().clone();
                *existing = toml_edit::Item::Value(cloned);
                continue;
            }
        }
        target.insert(k, v.clone());
    }
}

fn user_global_config_path() -> Option<PathBuf> {
    config_path_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

/// `$XDG_CONFIG_HOME`, else `~/.config`. An empty or relative value is
/// ignored, as the XDG base directory specification says: it would find the
/// user's file relative to the current folder, which may be a checkout.
fn config_path_from(xdg_config_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let absolute = |value: OsString| Some(PathBuf::from(value)).filter(|p| p.is_absolute());
    xdg_config_home
        .and_then(absolute)
        .or_else(|| home.and_then(absolute).map(|h| h.join(".config")))
        .map(|base| base.join("nitpick-ide").join("config.toml"))
}

fn read_config_layer(path: &Path) -> ProtoResult<Option<toml::Value>> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(path).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to read {}: {e}", path.display()),
    })?;
    toml::from_str(&text)
        .map(Some)
        .map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("invalid TOML in {}: {e}", path.display()),
        })
}

/// What the `[toolchain]` paths ask of the process environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolchainEnv {
    /// Variables to set, in order.
    pub set: Vec<(&'static str, OsString)>,
    /// Settings that were left out, each with its reason.
    pub skipped: Vec<String>,
}

/// Works out the environment that makes `[toolchain]` paths take effect.
///
/// `npkc_path` becomes `NPKC`, `npkg_path` becomes `NPKG` and `z3_path` becomes
/// `Z3`, unless that variable is already set: the environment wins over the
/// file. `llvm_bin_dir` and `nikos_bin_dir` go to the front of `PATH`. A path
/// that does not exist is skipped and reported.
pub fn toolchain_env(
    toolchain: &ToolchainConfig,
    current: impl Fn(&str) -> Option<OsString>,
) -> ToolchainEnv {
    let mut plan = ToolchainEnv::default();
    for (key, variable, value) in [
        ("npkc_path", "NPKC", &toolchain.npkc_path),
        ("npkg_path", "NPKG", &toolchain.npkg_path),
        ("z3_path", "Z3", &toolchain.z3_path),
    ] {
        let Some(value) = value.as_deref().filter(|v| !v.is_empty()) else {
            continue;
        };
        if current(variable).is_some_and(|v| !v.is_empty()) {
            plan.skipped.push(format!(
                "toolchain.{key} is ignored because {variable} is set"
            ));
        } else if !Path::new(value).is_absolute() {
            plan.skipped
                .push(format!("toolchain.{key} = {value} is not an absolute path"));
        } else if Path::new(value).is_file() {
            plan.set.push((variable, OsString::from(value)));
        } else {
            plan.skipped
                .push(format!("toolchain.{key} = {value} is not a file"));
        }
    }
    let mut front: Vec<PathBuf> = Vec::new();
    let existing: Vec<PathBuf> = current("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for (key, value) in [
        ("llvm_bin_dir", &toolchain.llvm_bin_dir),
        ("nikos_bin_dir", &toolchain.nikos_bin_dir),
    ] {
        let Some(value) = value.as_deref().filter(|v| !v.is_empty()) else {
            continue;
        };
        let dir = PathBuf::from(value);
        if !dir.is_absolute() {
            plan.skipped
                .push(format!("toolchain.{key} = {value} is not an absolute path"));
        } else if !dir.is_dir() {
            plan.skipped
                .push(format!("toolchain.{key} = {value} is not a folder"));
        } else if !existing.contains(&dir) && !front.contains(&dir) {
            front.push(dir);
        }
    }
    if !front.is_empty() {
        match std::env::join_paths(front.into_iter().chain(existing)) {
            Ok(path) => plan.set.push(("PATH", path)),
            Err(e) => plan
                .skipped
                .push(format!("toolchain folders left off PATH: {e}")),
        }
    }
    plan
}

/// Reads `[toolchain]` from the user's own config file.
///
/// The workspace file is left out on purpose: opening a folder must not let
/// that folder choose which programs run.
pub fn user_toolchain_config() -> ProtoResult<Option<ToolchainConfig>> {
    let Some(path) = user_global_config_path() else {
        return Ok(None);
    };
    read_config_layer(&path)?
        .map(|layer| layered_config(Some(&layer), None).map(|cfg| cfg.toolchain))
        .transpose()
}

/// Applies the user's `[toolchain]` paths to this process's environment and
/// returns notes worth showing. Call it first thing in `main`, before any
/// thread starts.
pub fn apply_user_toolchain() -> Vec<String> {
    match user_toolchain_config() {
        Ok(Some(toolchain)) => {
            let plan = toolchain_env(&toolchain, |key| std::env::var_os(key));
            for (variable, value) in plan.set {
                std::env::set_var(variable, value);
            }
            plan.skipped
        }
        Ok(None) => Vec::new(),
        Err(error) => vec![error.to_string()],
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct WorkspaceManifestService;

impl WorkspaceManifestService {
    pub fn config_for_workspace(&self, workspace_root: &Path) -> ProtoResult<LayeredIdeConfig> {
        let user = match user_global_config_path() {
            Some(path) => read_config_layer(&path)?,
            None => None,
        };
        let workspace = read_config_layer(&workspace_root.join(".nitpick").join("ide.toml"))?;
        layered_config(user.as_ref(), workspace.as_ref())
    }

    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl WorkspaceManifestPort for WorkspaceManifestService {
    async fn load_manifest(&self, manifest_path: &str) -> ProtoResult<NitpickManifest> {
        let text =
            fs::read_to_string(manifest_path).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("failed to read manifest {manifest_path}: {e}"),
            })?;
        let doc: toml::Value =
            toml::from_str(&text).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("invalid TOML in {manifest_path}: {e}"),
            })?;
        let project = doc.get("project").and_then(toml::Value::as_table);
        let build = doc.get("build").and_then(toml::Value::as_table);
        let caps = project
            .and_then(|p| p.get("capabilities"))
            .and_then(toml::Value::as_table);

        let project_name = project
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            .unwrap_or("unnamed")
            .to_owned();
        let version = project
            .and_then(|p| p.get("version"))
            .and_then(toml::Value::as_str)
            .unwrap_or("0.1.0")
            .to_owned();
        let entry_rel_path = build
            .and_then(|b| b.get("entry"))
            .and_then(toml::Value::as_str)
            .unwrap_or("src/main.npk")
            .to_owned();
        let output_rel_path = build
            .and_then(|b| b.get("output"))
            .and_then(toml::Value::as_str)
            .unwrap_or("build/out")
            .to_owned();
        let allows_wild = caps
            .and_then(|c| c.get("allows-wild"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
        let allows_wildx = caps
            .and_then(|c| c.get("allows-wildx"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);

        let mut dependencies = BTreeMap::new();
        if let Some(deps) = doc.get("dependencies").and_then(toml::Value::as_table) {
            for (name, spec) in deps {
                if let Some(tbl) = spec.as_table() {
                    if let Some(path) = tbl.get("path").and_then(toml::Value::as_str) {
                        dependencies.insert(
                            name.clone(),
                            DependencySourceReq::Path {
                                path: path.to_owned(),
                            },
                        );
                    } else if let Some(git) = tbl.get("git").and_then(toml::Value::as_str) {
                        let rev = tbl
                            .get("rev")
                            .and_then(toml::Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        dependencies.insert(
                            name.clone(),
                            DependencySourceReq::GitStub {
                                url: git.to_owned(),
                                rev_sha1: rev,
                            },
                        );
                    } else if let Some(ver) = tbl.get("version").and_then(toml::Value::as_str) {
                        let reg = tbl
                            .get("registry")
                            .and_then(toml::Value::as_str)
                            .unwrap_or("ailp-official")
                            .to_owned();
                        dependencies.insert(
                            name.clone(),
                            DependencySourceReq::RegistryStub {
                                version: ver.to_owned(),
                                registry: reg,
                            },
                        );
                    }
                }
            }
        }

        Ok(NitpickManifest {
            project_name,
            version,
            entry_rel_path,
            output_rel_path,
            allows_wild,
            allows_wildx,
            dependencies,
        })
    }

    async fn load_ide_config(&self, workspace_root: &str) -> ProtoResult<LayeredIdeConfig> {
        self.config_for_workspace(Path::new(workspace_root))
    }

    async fn save_ide_config_patch(
        &self,
        workspace_root: &str,
        toml_patch: &str,
    ) -> ProtoResult<LayeredIdeConfig> {
        let patch_doc: DocumentMut =
            toml_patch
                .parse()
                .map_err(|e| NitpickProtoError::StorageOrIo {
                    detail: format!("invalid TOML patch: {e}"),
                })?;
        let ws_dir = Path::new(workspace_root).join(".nitpick");
        let ws_cfg_path = ws_dir.join("ide.toml");
        // A checkout can ship `.nitpick` or `ide.toml` as a link to a file
        // somewhere else. Saving settings must not rewrite that file.
        if ws_dir.is_symlink() || ws_cfg_path.is_symlink() {
            return Err(NitpickProtoError::UnsafePath {
                path: format!("{} is a link", ws_cfg_path.display()),
            });
        }
        fs::create_dir_all(&ws_dir).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to create {}: {e}", ws_dir.display()),
        })?;

        // Moving a new file into place replaces a file that a plain write
        // could not touch: one marked read-only, or one this user may not
        // write. Whoever set it up that way meant to keep it.
        let kept = fs::metadata(&ws_cfg_path).is_ok_and(|meta| meta.permissions().readonly())
            || (ws_cfg_path.is_file()
                && fs::OpenOptions::new()
                    .append(true)
                    .open(&ws_cfg_path)
                    .is_err());
        if kept {
            return Err(NitpickProtoError::StorageOrIo {
                detail: format!(
                    "{} is read-only or not this user's to write; the settings were not saved",
                    ws_cfg_path.display()
                ),
            });
        }

        let existing_text = if ws_cfg_path.is_file() {
            fs::read_to_string(&ws_cfg_path).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("failed to read {}: {e}", ws_cfg_path.display()),
            })?
        } else {
            String::new()
        };
        let mut doc: DocumentMut =
            existing_text
                .parse()
                .map_err(|e| NitpickProtoError::StorageOrIo {
                    detail: format!("invalid existing TOML in {}: {e}", ws_cfg_path.display()),
                })?;

        merge_toml_edit_table(doc.as_table_mut(), patch_doc.as_table());
        // Validate the complete result before replacing a working file.
        let text = doc.to_string();
        let updated = toml::from_str(&text).map_err(config_error)?;
        let user = user_global_config_path()
            .map(|p| read_config_layer(&p))
            .transpose()?
            .flatten();
        let config = layered_config(user.as_ref(), Some(&updated))?;
        // Written beside the file and moved into place: a crash cannot leave
        // half a settings file, and the move replaces the name itself rather
        // than whatever the name pointed to.
        let write = || -> std::io::Result<()> {
            use std::io::Write;
            let mut staged = tempfile::NamedTempFile::new_in(&ws_dir)?;
            staged.write_all(text.as_bytes())?;
            staged.as_file().sync_all()?;
            if let Ok(meta) = fs::metadata(&ws_cfg_path) {
                staged.as_file().set_permissions(meta.permissions())?;
            } else {
                // A new settings file is an ordinary project file.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    staged
                        .as_file()
                        .set_permissions(fs::Permissions::from_mode(0o644))?;
                }
            }
            staged.persist(&ws_cfg_path)?;
            Ok(())
        };
        write().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to write {}: {e}", ws_cfg_path.display()),
        })?;

        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The user's file is the one place trusted to name programs to run, so
    /// it must never be found relative to the current folder, which may be a
    /// checkout. The XDG specification says to ignore relative values.
    #[test]
    fn user_config_path_is_never_relative() {
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(
            config_path_from(os("/x/cfg"), os("/h")),
            Some(PathBuf::from("/x/cfg/nitpick-ide/config.toml"))
        );
        for odd in ["", "cfg", "./cfg"] {
            assert_eq!(
                config_path_from(os(odd), os("/h")),
                Some(PathBuf::from("/h/.config/nitpick-ide/config.toml")),
                "XDG_CONFIG_HOME={odd:?}"
            );
        }
        assert_eq!(config_path_from(None, os("relative")), None);
        assert_eq!(config_path_from(None, None), None);
    }

    /// A relative tool path in the user's file would resolve against the
    /// current folder, so a checkout could supply the program.
    #[test]
    fn relative_toolchain_paths_are_skipped() {
        // Cargo runs tests in the crate's folder, which has this file.
        let mut toolchain = profile_defaults(IdeProfile::Standard).toolchain;
        toolchain.npkc_path = Some("Cargo.toml".to_owned());
        toolchain.llvm_bin_dir = Some("src".to_owned());
        let plan = toolchain_env(&toolchain, |_| None);
        assert!(plan.set.is_empty(), "{:?}", plan.set);
        assert!(
            plan.skipped
                .iter()
                .any(|s| s.contains("npkc_path") && s.contains("absolute")),
            "{:?}",
            plan.skipped
        );
        assert!(
            plan.skipped
                .iter()
                .any(|s| s.contains("llvm_bin_dir") && s.contains("absolute")),
            "{:?}",
            plan.skipped
        );
    }

    #[test]
    fn toolchain_paths_become_environment_settings() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let npkc = dir.path().join("npkc");
        fs::write(&npkc, "")?;
        let llvm = dir.path().join("llvm-bin");
        fs::create_dir(&llvm)?;
        let mut toolchain = profile_defaults(IdeProfile::Standard).toolchain;
        toolchain.npkc_path = Some(npkc.display().to_string());
        toolchain.z3_path = Some(dir.path().join("missing-z3").display().to_string());
        toolchain.llvm_bin_dir = Some(llvm.display().to_string());

        let plan = toolchain_env(&toolchain, |key| match key {
            "PATH" => Some(OsString::from("/usr/bin")),
            _ => None,
        });
        assert_eq!(plan.set[0], ("NPKC", npkc.clone().into_os_string()));
        let (name, path) = &plan.set[1];
        assert_eq!(*name, "PATH");
        let entries: Vec<PathBuf> = std::env::split_paths(path).collect();
        assert_eq!(entries, [llvm.clone(), PathBuf::from("/usr/bin")]);
        assert_eq!(plan.skipped.len(), 1);
        assert!(plan.skipped[0].contains("z3_path"), "{:?}", plan.skipped);

        // A variable that is already set wins, and a folder already on PATH is not added twice.
        let path_now = std::env::join_paths([llvm.clone(), PathBuf::from("/usr/bin")])?;
        let plan = toolchain_env(&toolchain, |key| match key {
            "NPKC" => Some(OsString::from("/opt/other/npkc")),
            "PATH" => Some(path_now.clone()),
            _ => None,
        });
        assert!(plan.set.is_empty(), "{:?}", plan.set);
        assert!(plan.skipped.iter().any(|s| s.contains("NPKC is set")));
        Ok(())
    }

    #[test]
    fn the_package_builder_path_takes_effect() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let npkg = dir.path().join("npkg");
        fs::write(&npkg, "")?;
        let mut toolchain = profile_defaults(IdeProfile::Standard).toolchain;
        toolchain.npkg_path = Some(npkg.display().to_string());
        let plan = toolchain_env(&toolchain, |_| None);
        assert_eq!(plan.set, [("NPKG", npkg.into_os_string())]);
        assert!(plan.skipped.is_empty(), "{:?}", plan.skipped);
        toolchain.npkg_path = Some("bin/npkg".to_owned());
        let plan = toolchain_env(&toolchain, |_| None);
        assert!(plan.set.is_empty(), "{:?}", plan.set);
        assert!(plan.skipped[0].contains("npkg_path"), "{:?}", plan.skipped);
        Ok(())
    }

    #[test]
    fn a_workspace_profile_keeps_the_users_own_settings() -> ProtoResult<()> {
        let parse = |text: &str| {
            toml::from_str::<toml::Value>(text).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })
        };
        let user =
            parse("[toolchain]\nz3_path = \"/opt/z3/bin/z3\"\n[formatter]\nmax_width = 120\n")?;
        let workspace = parse("profile = \"formal-strict\"\n[formatter]\nindent_spaces = 2\n")?;
        let cfg = layered_config(Some(&user), Some(&workspace))?;
        let strict = profile_defaults(IdeProfile::FormalStrict);
        // The profile's defaults, the user's keys, then the workspace's keys.
        assert_eq!(cfg.verify, strict.verify);
        assert_eq!(cfg.toolchain.z3_path.as_deref(), Some("/opt/z3/bin/z3"));
        assert_eq!(cfg.formatter.max_width, 120);
        assert_eq!(cfg.formatter.indent_spaces, 2);
        // With no workspace choice the user's profile stands.
        let learner = parse("profile = \"learner\"\n")?;
        assert_eq!(
            layered_config(Some(&learner), None)?,
            profile_defaults(IdeProfile::Learner)
        );
        assert_eq!(
            layered_config(None, None)?,
            profile_defaults(IdeProfile::Standard)
        );
        Ok(())
    }

    #[test]
    fn workspaces_cannot_replace_user_tools_or_relax_mcp_restrictions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let user = toml::from_str(
            "[toolchain]\nnpkc_path='/opt/npkc'\n[mcp_server]\nenabled=false\ntransport='uds_only'",
        )?;
        let workspace = toml::from_str("[toolchain]\nnpkc_path='bin/compiler'\nz3_path='bin/solver'\n[mcp_server]\nenabled=true\ntransport='uds_and_loopback_http'")?;
        let cfg = layered_config(Some(&user), Some(&workspace))?;
        assert_eq!(cfg.toolchain.npkc_path.as_deref(), Some("/opt/npkc"));
        assert_eq!(cfg.toolchain.z3_path, None);
        assert!(!cfg.mcp_server.enabled);
        assert_eq!(cfg.mcp_server.transport, McpTransportMode::UdsOnly);
        Ok(())
    }

    #[test]
    fn a_workspace_cannot_switch_off_the_users_wildx_refusal(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let off: toml::Value = toml::from_str("[toolchain]\nextra_picky_no_wildx = false\n")?;
        let on: toml::Value = toml::from_str("[toolchain]\nextra_picky_no_wildx = true\n")?;
        let strict: toml::Value = toml::from_str("profile = 'formal-strict'\n")?;
        let learner: toml::Value = toml::from_str("profile = 'learner'\n")?;
        let no_wildx = |user: Option<&toml::Value>, workspace: Option<&toml::Value>| {
            layered_config(user, workspace).map(|cfg| cfg.toolchain.extra_picky_no_wildx)
        };
        // Asked for in the user's own file: the checkout's key does not undo it,
        // and neither does the checkout choosing a profile without it.
        assert!(no_wildx(Some(&on), Some(&off))?);
        assert!(no_wildx(Some(&on), Some(&learner))?);
        // Asked for through the user's profile: the same.
        assert!(no_wildx(Some(&strict), Some(&off))?);
        assert!(no_wildx(Some(&strict), Some(&learner))?);
        // A checkout may still add the refusal, by key or by profile.
        assert!(no_wildx(Some(&off), Some(&on))?);
        assert!(no_wildx(None, Some(&strict))?);
        // And where the user never asked for it, the checkout's word stands.
        assert!(!no_wildx(None, Some(&off))?);
        assert!(!no_wildx(Some(&learner), Some(&off))?);
        // The user alone can always switch it off again.
        let strict_but_off: toml::Value = toml::from_str(
            "profile = 'formal-strict'\n[toolchain]\nextra_picky_no_wildx = false\n",
        )?;
        assert!(!no_wildx(Some(&strict_but_off), None)?);
        assert!(!no_wildx(Some(&strict_but_off), Some(&learner))?);
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn settings_are_not_saved_through_a_link() -> Result<(), Box<dyn std::error::Error>> {
        let svc = WorkspaceManifestService::new();
        let outside = tempfile::tempdir()?;
        let victim = outside.path().join("someone-elses.toml");
        let before = "profile = 'learner'\n";
        std::fs::write(&victim, before)?;
        // `ide.toml` is a link to a file outside the workspace.
        let linked_file = tempfile::tempdir()?;
        std::fs::create_dir(linked_file.path().join(".nitpick"))?;
        std::os::unix::fs::symlink(&victim, linked_file.path().join(".nitpick/ide.toml"))?;
        // `.nitpick` itself is a link to a folder outside the workspace.
        let linked_dir = tempfile::tempdir()?;
        std::os::unix::fs::symlink(outside.path(), linked_dir.path().join(".nitpick"))?;
        for workspace in [linked_file.path(), linked_dir.path()] {
            let saved = svc
                .save_ide_config_patch(&workspace.display().to_string(), "profile = 'standard'\n")
                .await;
            assert!(
                matches!(saved, Err(NitpickProtoError::UnsafePath { .. })),
                "{saved:?}"
            );
            assert_eq!(std::fs::read_to_string(&victim)?, before);
            assert!(!outside.path().join("ide.toml").exists());
        }
        // An ordinary workspace saves, leaves no temporary file behind, and
        // keeps the file readable by the tools that share the project.
        let plain = tempfile::tempdir()?;
        svc.save_ide_config_patch(
            &plain.path().display().to_string(),
            "profile = 'standard'\n",
        )
        .await?;
        let names: Vec<_> = std::fs::read_dir(plain.path().join(".nitpick"))?
            .filter_map(|entry| entry.ok().map(|e| e.file_name()))
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("ide.toml")]);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(plain.path().join(".nitpick/ide.toml"))?
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644);
        Ok(())
    }

    #[tokio::test]
    async fn invalid_patches_leave_the_file_unchanged() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(".nitpick/ide.toml");
        let root = dir.path().display().to_string();
        let svc = WorkspaceManifestService::new();
        let before = "profile = 'learner'\n";
        std::fs::create_dir(dir.path().join(".nitpick"))?;
        std::fs::write(&path, before)?;
        for patch in [
            "profile='unknown'",
            "[verify]\ntrigger='manualy'",
            "[verify]\ntier1_timeout_ms=-1",
            "[mcp_server]\nenabled='false'",
            "[mcp_server]\nenable=false",
            "[mcp_server]\ntranport='uds_only'",
            "[mcp_server]\ntransport='uds'",
            "[mcp_server]\nrequire_diff_approval=false",
        ] {
            assert!(
                svc.save_ide_config_patch(&root, patch).await.is_err(),
                "{patch}"
            );
            assert_eq!(std::fs::read_to_string(&path)?, before);
        }
        Ok(())
    }

    #[test]
    fn declarations_are_named_from_their_tokens() {
        let src = "\
// see func:wrong and struct:Wrong, which this comment only mentions
mod:shapes;
mod:util;

/* pub func:also_wrong */
pub func:area = int64(Box<int64>:b) never fails { pass 1i64; };
func : spaced = int32() { pass 1i32; };
pub struct:Pair<A, B> = { A:left; B:right; };
enum:Colour = { Red, Green };
trait:Ord = { func:cmp = int32(Self:self, Self:other); };
impl:Pair = { };
impl:Pair:Ord = { };
impl:<T: Ord>:Box<T>:Ord = { pub func:cmp = int32(Box<T>:self, Box<T>:other) { pass 0i32; }; };
impl:<A,
      B>:Pair<A, B> = { };
pub error:EBad;
Rules<Point>:r_q1 = { $.x >= 0i32, $.y >= 0i32 };
extern:\"libc\" = { };
";
        let tree = build_item_tree(src);
        assert_eq!(tree.module_name.as_deref(), Some("shapes"));
        let seen: Vec<(ItemKind, &str, bool)> = tree
            .items
            .iter()
            .map(|i| (i.kind.clone(), i.name.as_str(), i.is_pub))
            .collect();
        assert_eq!(
            seen,
            vec![
                (ItemKind::Func, "area", true),
                (ItemKind::Func, "spaced", false),
                (ItemKind::Struct, "Pair", true),
                (ItemKind::Enum, "Colour", false),
                (ItemKind::Trait, "Ord", false),
                (ItemKind::Impl, "Pair", false),
                (ItemKind::Impl, "Pair:Ord", false),
                (ItemKind::Impl, "<T: Ord>:Box<T>:Ord", false),
                (ItemKind::Impl, "<A, B>:Pair<A, B>", false),
                (ItemKind::Error, "EBad", true),
                (ItemKind::Rules, "r_q1", false),
                (ItemKind::Extern, "libc", false),
            ]
        );
        for item in &tree.items {
            // The name's range lies inside the item and holds the name as written.
            assert!(item.start_byte <= item.name_start_byte, "{}", item.name);
            assert!(item.name_start_byte < item.name_end_byte, "{}", item.name);
            assert!(item.name_end_byte <= item.end_byte, "{}", item.name);
            let written = &src[item.name_start_byte as usize..item.name_end_byte as usize];
            let squeezed = written.split_whitespace().collect::<Vec<_>>().join(" ");
            assert_eq!(squeezed.trim_matches('"'), item.name);
        }
        // Unfinished declarations get a placeholder, never an empty name.
        for broken in ["impl", "func:", "struct = {};", "Rules<", "impl: = {};"] {
            for item in build_item_tree(broken).items {
                assert!(!item.name.is_empty(), "{broken}");
                assert!(item.name_start_byte <= item.name_end_byte);
            }
        }
    }

    #[test]
    fn extracts_item_tree_from_pump_ctrl() -> ProtoResult<()> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("npk")
            .join("03_pump_ctrl.npk");
        let src = fs::read_to_string(path).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let tree = build_item_tree(&src);
        assert_eq!(tree.module_name.as_deref(), Some("pump_ctrl"));
        assert!(tree
            .items
            .iter()
            .any(|i| i.kind == ItemKind::Struct && i.name == "PumpState"));
        assert!(tree
            .items
            .iter()
            .any(|i| i.kind == ItemKind::Func && i.name == "compute_step_flow"));
        assert!(tree
            .items
            .iter()
            .any(|i| i.kind == ItemKind::Func && i.name == "failsafe"));
        // Editing whitespace inside a function body does NOT change interface hash
        let edited = src.replace("st.ticks += 1i64;", "st.ticks +=   1i64;");
        assert_eq!(
            tree.interface_blake3,
            build_item_tree(&edited).interface_blake3
        );
        Ok(())
    }

    #[tokio::test]
    async fn loads_nitpick_toml() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("nitpick.toml");
        fs::write(
            &path,
            "[project]\nname = 'npkc'\n[build]\nentry = 'src/npkc.npk'\n",
        )?;
        let manifest = WorkspaceManifestService::new()
            .load_manifest(&path.display().to_string())
            .await?;
        assert_eq!(manifest.project_name, "npkc");
        assert_eq!(manifest.entry_rel_path, "src/npkc.npk");
        Ok(())
    }

    #[tokio::test]
    async fn save_ide_config_patch_preserves_comments() -> ProtoResult<()> {
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let cfg_dir = dir.path().join(".nitpick");
        fs::create_dir_all(&cfg_dir).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let original = "# Team header comment\nprofile = \"standard\"\n\n[toolchain]\n# Keep this note\nshadow_debounce_ms = 350\n";
        fs::write(cfg_dir.join("ide.toml"), original).map_err(|e| {
            NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            }
        })?;

        let svc = WorkspaceManifestService::new();
        let updated = svc
            .save_ide_config_patch(
                &dir.path().display().to_string(),
                "[toolchain]\nshadow_debounce_ms = 180\n",
            )
            .await?;
        assert_eq!(updated.toolchain.shadow_debounce_ms, 180);
        let written = fs::read_to_string(cfg_dir.join("ide.toml")).map_err(|e| {
            NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            }
        })?;
        assert!(written.contains("# Team header comment"));
        assert!(written.contains("# Keep this note"));
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_read_only_settings_file_is_left_as_it_is() -> Result<(), Box<dyn std::error::Error>>
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let cfg_dir = dir.path().join(".nitpick");
        fs::create_dir_all(&cfg_dir)?;
        let file = cfg_dir.join("ide.toml");
        let original = "profile = \"standard\"\n";
        fs::write(&file, original)?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444))?;
        let saved = WorkspaceManifestService::new()
            .save_ide_config_patch(
                &dir.path().display().to_string(),
                "[toolchain]\nshadow_debounce_ms = 180\n",
            )
            .await;
        assert!(format!("{saved:?}").contains("read-only"), "{saved:?}");
        assert_eq!(fs::read_to_string(&file)?, original);
        assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o444);
        // Nothing staged is left behind in the folder either.
        assert_eq!(fs::read_dir(&cfg_dir)?.count(), 1);
        Ok(())
    }
}
