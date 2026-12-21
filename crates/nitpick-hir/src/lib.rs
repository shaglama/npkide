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
use nitpick_syntax::{parse_syntax_tree, SyntaxKind};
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

fn extract_decl_name(text: &str, keyword: &str) -> String {
    if let Some(pos) = text.find(&format!("{keyword}:")) {
        let rest = &text[pos + keyword.len() + 1..];
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '"')
            .collect();
        return name.trim_matches('"').to_owned();
    }
    if keyword == "Rules" {
        if let Some(pos) = text.find(">:") {
            let rest = &text[pos + 2..];
            return rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
        }
    }
    "unknown".to_owned()
}

pub fn build_item_tree(source: &str) -> ItemTree {
    let root = parse_syntax_tree(source);
    let mut module_name: Option<String> = None;
    let mut items = Vec::new();
    let mut iface_hasher = blake3::Hasher::new();

    for child in root.children() {
        let kind = match child.kind() {
            SyntaxKind::ModDecl => {
                let name = extract_decl_name(&child.text().to_string(), "mod");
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
            _ => continue,
        };
        let text = child.text().to_string();
        let sig_slice = text.split('{').next().unwrap_or(&text).trim();
        let sig_hash = blake3::hash(sig_slice.as_bytes()).to_hex().to_string();
        let is_pub = text.trim_start().starts_with("pub ");
        let name = extract_decl_name(&text, kind.1);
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

fn parse_profile_str(raw: &str) -> IdeProfile {
    match raw {
        "learner" => IdeProfile::Learner,
        "formal-strict" => IdeProfile::FormalStrict,
        "compiler-hacker" => IdeProfile::CompilerHacker,
        _ => IdeProfile::Standard,
    }
}

fn parse_trigger_str(raw: &str) -> VerifyTrigger {
    match raw {
        "on_type" => VerifyTrigger::OnType,
        "manual" => VerifyTrigger::Manual,
        _ => VerifyTrigger::OnSave,
    }
}

fn parse_transport_str(raw: &str) -> McpTransportMode {
    match raw {
        "uds_only" => McpTransportMode::UdsOnly,
        _ => McpTransportMode::UdsAndLoopbackHttp,
    }
}

/// The profile a layer names, if it names one.
fn layer_profile(value: &toml::Value) -> Option<IdeProfile> {
    value
        .get("profile")
        .and_then(toml::Value::as_str)
        .map(parse_profile_str)
}

/// Builds the effective configuration from the user's file and the
/// workspace's. The profile is settled first (the workspace's choice wins) and
/// gives the defaults; then each file's own keys are laid over them, the
/// workspace last. Choosing a profile in a workspace therefore no longer
/// discards what the user set for every workspace, such as a tool path.
fn layered_config(user: Option<&toml::Value>, workspace: Option<&toml::Value>) -> LayeredIdeConfig {
    let profile = workspace
        .and_then(layer_profile)
        .or_else(|| user.and_then(layer_profile))
        .unwrap_or(IdeProfile::Standard);
    let mut cfg = profile_defaults(profile);
    for layer in [user, workspace].into_iter().flatten() {
        apply_toml_layer(&mut cfg, layer);
    }
    cfg
}

fn apply_toml_layer(cfg: &mut LayeredIdeConfig, value: &toml::Value) {
    if let Some(tc) = value.get("toolchain").and_then(toml::Value::as_table) {
        if let Some(v) = tc.get("npkc_path").and_then(toml::Value::as_str) {
            cfg.toolchain.npkc_path = Some(v.to_owned());
        }
        if let Some(v) = tc.get("npkg_path").and_then(toml::Value::as_str) {
            cfg.toolchain.npkg_path = Some(v.to_owned());
        }
        if let Some(v) = tc.get("llvm_bin_dir").and_then(toml::Value::as_str) {
            cfg.toolchain.llvm_bin_dir = Some(v.to_owned());
        }
        if let Some(v) = tc.get("z3_path").and_then(toml::Value::as_str) {
            cfg.toolchain.z3_path = Some(v.to_owned());
        }
        if let Some(v) = tc.get("nikos_bin_dir").and_then(toml::Value::as_str) {
            cfg.toolchain.nikos_bin_dir = Some(v.to_owned());
        }
        if let Some(v) = tc
            .get("extra_picky_no_wildx")
            .and_then(toml::Value::as_bool)
        {
            cfg.toolchain.extra_picky_no_wildx = v;
        }
        if let Some(v) = tc
            .get("shadow_debounce_ms")
            .and_then(toml::Value::as_integer)
        {
            if let Ok(u) = u32::try_from(v) {
                cfg.toolchain.shadow_debounce_ms = u;
            }
        }
    }
    if let Some(vf) = value.get("verify").and_then(toml::Value::as_table) {
        if let Some(v) = vf.get("trigger").and_then(toml::Value::as_str) {
            cfg.verify.trigger = parse_trigger_str(v);
        }
        if let Some(v) = vf.get("tier1_rlimit").and_then(toml::Value::as_integer) {
            if let Ok(u) = u64::try_from(v) {
                cfg.verify.tier1_rlimit = u;
            }
        }
        if let Some(v) = vf.get("tier1_timeout_ms").and_then(toml::Value::as_integer) {
            if let Ok(u) = u64::try_from(v) {
                cfg.verify.tier1_timeout_ms = u;
            }
        }
        if let Some(v) = vf.get("tier2_rlimit").and_then(toml::Value::as_integer) {
            if let Ok(u) = u64::try_from(v) {
                cfg.verify.tier2_rlimit = u;
            }
        }
        if let Some(v) = vf.get("tier2_timeout_ms").and_then(toml::Value::as_integer) {
            if let Ok(u) = u64::try_from(v) {
                cfg.verify.tier2_timeout_ms = u;
            }
        }
    }
    if let Some(fm) = value.get("formatter").and_then(toml::Value::as_table) {
        if let Some(v) = fm.get("format_on_save").and_then(toml::Value::as_bool) {
            cfg.formatter.format_on_save = v;
        }
        if let Some(v) = fm.get("max_width").and_then(toml::Value::as_integer) {
            if let Ok(u) = u32::try_from(v) {
                cfg.formatter.max_width = u;
            }
        }
        if let Some(v) = fm.get("indent_spaces").and_then(toml::Value::as_integer) {
            if let Ok(u) = u32::try_from(v) {
                if u <= 16 {
                    cfg.formatter.indent_spaces = u;
                }
            }
        }
    }
    if let Some(mc) = value.get("mcp_server").and_then(toml::Value::as_table) {
        if let Some(v) = mc.get("enabled").and_then(toml::Value::as_bool) {
            cfg.mcp_server.enabled = v;
        }
        if let Some(v) = mc.get("transport").and_then(toml::Value::as_str) {
            cfg.mcp_server.transport = parse_transport_str(v);
        }
        if let Some(v) = mc
            .get("await_reply_max_sec")
            .and_then(toml::Value::as_integer)
        {
            if let Ok(u) = u32::try_from(v) {
                cfg.mcp_server.await_reply_max_sec = u;
            }
        }
        if let Some(v) = mc
            .get("require_diff_approval")
            .and_then(toml::Value::as_bool)
        {
            cfg.mcp_server.require_diff_approval = v;
        }
    }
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
    Ok(read_config_layer(&path)?.map(|layer| layered_config(Some(&layer), None).toolchain))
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
        let user = match user_global_config_path() {
            Some(path) => read_config_layer(&path)?,
            None => None,
        };
        let workspace =
            read_config_layer(&Path::new(workspace_root).join(".nitpick").join("ide.toml"))?;
        Ok(layered_config(user.as_ref(), workspace.as_ref()))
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
        fs::write(&ws_cfg_path, doc.to_string()).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to write {}: {e}", ws_cfg_path.display()),
        })?;

        self.load_ide_config(workspace_root).await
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
        let cfg = layered_config(Some(&user), Some(&workspace));
        let strict = profile_defaults(IdeProfile::FormalStrict);
        // The profile's defaults, the user's keys, then the workspace's keys.
        assert_eq!(cfg.verify, strict.verify);
        assert_eq!(cfg.toolchain.z3_path.as_deref(), Some("/opt/z3/bin/z3"));
        assert_eq!(cfg.formatter.max_width, 120);
        assert_eq!(cfg.formatter.indent_spaces, 2);
        // With no workspace choice the user's profile stands.
        let learner = parse("profile = \"learner\"\n")?;
        assert_eq!(
            layered_config(Some(&learner), None),
            profile_defaults(IdeProfile::Learner)
        );
        assert_eq!(
            layered_config(None, None),
            profile_defaults(IdeProfile::Standard)
        );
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
