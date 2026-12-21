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
use nitpick_syntax::{lex, parse_syntax_tree, SyntaxKind};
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemTree {
    pub module_name: Option<String>,
    pub items: Vec<ItemEntry>,
    pub interface_blake3: String,
}

fn extract_decl_name_and_pub(text: &str, keyword: &str) -> (String, bool) {
    let (tokens, _) = lex(text);
    let code: Vec<_> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    let mut i = 0;
    let mut is_pub = false;
    while i < code.len() {
        // Skip leading `#[...]` attributes
        if code[i].kind == SyntaxKind::Hash
            && code
                .get(i + 1)
                .is_some_and(|t| t.kind == SyntaxKind::LBracket)
        {
            i += 2;
            let mut depth = 1usize;
            while i < code.len() && depth > 0 {
                match code[i].kind {
                    SyntaxKind::LBracket => depth += 1,
                    SyntaxKind::RBracket => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
            continue;
        }
        if code[i].kind == SyntaxKind::Keyword && code[i].text == "pub" {
            is_pub = true;
            i += 1;
            continue;
        }
        if code[i].kind == SyntaxKind::Keyword && code[i].text == keyword {
            let mut j = i + 1;
            if keyword == "Rules" && code.get(j).is_some_and(|t| t.kind == SyntaxKind::LAngle) {
                let mut depth = 0usize;
                while j < code.len() {
                    match code[j].kind {
                        SyntaxKind::LAngle => depth += 1,
                        SyntaxKind::RAngle => {
                            depth = depth.saturating_sub(1);
                            j += 1;
                            if depth == 0 {
                                break;
                            }
                            continue;
                        }
                        SyntaxKind::Shr => {
                            depth = depth.saturating_sub(2);
                            j += 1;
                            if depth == 0 {
                                break;
                            }
                            continue;
                        }
                        _ => {}
                    }
                    j += 1;
                }
            }
            if code.get(j).is_some_and(|t| t.kind == SyntaxKind::Colon) {
                j += 1;
                // Blanket impl `impl:<T: Trait>:Target:Trait`
                if keyword == "impl" && code.get(j).is_some_and(|t| t.kind == SyntaxKind::LAngle) {
                    let mut depth = 0usize;
                    while j < code.len() {
                        match code[j].kind {
                            SyntaxKind::LAngle => depth += 1,
                            SyntaxKind::RAngle => {
                                depth = depth.saturating_sub(1);
                                j += 1;
                                if depth == 0 {
                                    break;
                                }
                                continue;
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    if code.get(j).is_some_and(|t| t.kind == SyntaxKind::Colon) {
                        j += 1;
                    }
                }
                if let Some(name_tok) = code.get(j) {
                    let cleaned = name_tok.text.trim_matches('"');
                    if !cleaned.is_empty() {
                        return (cleaned.to_owned(), is_pub);
                    }
                }
            }
            break;
        }
        i += 1;
    }
    ("unknown".to_owned(), is_pub)
}

fn normalized_interface_text(kind: ItemKind, text: &str) -> String {
    let (tokens, _) = lex(text);
    let mut out = String::new();
    for tok in tokens.iter().filter(|t| !t.kind.is_trivia()) {
        if matches!(kind, ItemKind::Func) && tok.kind == SyntaxKind::LBrace {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(tok.text);
    }
    out
}

pub fn build_item_tree(source: &str) -> ItemTree {
    let root = parse_syntax_tree(source);
    let mut module_name: Option<String> = None;
    let mut items = Vec::new();
    let mut iface_hasher = blake3::Hasher::new();

    for child in root.children() {
        let kind = match child.kind() {
            SyntaxKind::ModDecl => {
                let (name, _) = extract_decl_name_and_pub(&child.text().to_string(), "mod");
                module_name = Some(name);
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
        let sig_slice = normalized_interface_text(kind.0.clone(), &text);
        let sig_hash = blake3::hash(sig_slice.as_bytes()).to_hex().to_string();
        let (name, is_pub) = extract_decl_name_and_pub(&text, kind.1);
        iface_hasher.update(sig_slice.as_bytes());
        iface_hasher.update(b"\n");
        items.push(ItemEntry {
            kind: kind.0,
            name,
            is_pub,
            signature_hash: sig_hash,
            start_byte: child.text_range().start().into(),
            end_byte: child.text_range().end().into(),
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
    let mut user_profile = IdeProfile::Standard;
    for (idx, layer) in [user, workspace].into_iter().enumerate() {
        let Some(layer) = layer else { continue };
        let Some(table) = layer.as_table() else {
            return Err(config_error("root must be a TOML table"));
        };
        for key in table.keys() {
            if !matches!(
                key.as_str(),
                "profile" | "toolchain" | "formatter" | "verify" | "mcp_server"
            ) {
                return Err(config_error(format!("unknown top-level key `{key}`")));
            }
        }
        if let Some(value) = layer.get("profile") {
            profile = value
                .clone()
                .try_into()
                .map_err(|e| config_error(format!("profile: {e}")))?;
            if idx == 0 {
                user_profile = profile;
            }
        }
    }
    let user_extra_picky = user
        .and_then(|u| u.get("toolchain"))
        .and_then(|t| t.get("extra_picky_no_wildx"))
        .and_then(toml::Value::as_bool)
        .unwrap_or_else(|| {
            profile_defaults(user_profile)
                .toolchain
                .extra_picky_no_wildx
        });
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
            next.mcp_server.enabled &= cfg.mcp_server.enabled;
            if cfg.mcp_server.transport == McpTransportMode::UdsOnly {
                next.mcp_server.transport = McpTransportMode::UdsOnly;
            }
            next.toolchain.extra_picky_no_wildx |= user_extra_picky;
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
                60,
                200,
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
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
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
/// `npkc_path` becomes `NPKC` and `z3_path` becomes `Z3`, unless that variable
/// is already set: the environment wins over the file. `llvm_bin_dir` and
/// `nikos_bin_dir` go to the front of `PATH`. A path that does not exist is
/// skipped and reported.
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
        if !dir.is_dir() {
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
                if let Some(ver) = spec.as_str() {
                    dependencies.insert(
                        name.clone(),
                        DependencySourceReq::RegistryStub {
                            version: ver.to_owned(),
                            registry: "ailp-official".to_owned(),
                        },
                    );
                } else if let Some(tbl) = spec.as_table() {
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
        fs::create_dir_all(&ws_dir).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to create {}: {e}", ws_dir.display()),
        })?;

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
        fs::write(&ws_cfg_path, text).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to write {}: {e}", ws_cfg_path.display()),
        })?;

        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
