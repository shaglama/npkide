#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use nitpick_proto::domain::{
    CapabilityBlastRadius, CompilerDiagnostic, DependencySourceReq, LineColRange, LockedPackageV1,
    NitpickLockV1, NitpickManifest, PackageGraph, SystemFailsafeError,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::PackageResolverPort;
use nitpick_syntax::{lex, SyntaxKind};
use sha2::{Digest, Sha256};

fn is_valid_sha1_hex(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn scan_directory_npk_files(dir: &Path, out: &mut Vec<PathBuf>) -> ProtoResult<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to read {}: {e}", dir.display()),
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let path = entry.path();
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !matches!(name, ".git" | "target" | "build" | "node_modules") {
                scan_directory_npk_files(&path, out)?;
            }
        } else if path.extension().and_then(|s| s.to_str()) == Some("npk") {
            out.push(path);
        }
    }
    Ok(())
}

pub fn analyze_package_dir(pkg_dir: &Path) -> ProtoResult<(String, CapabilityBlastRadius)> {
    let mut files = Vec::new();
    scan_directory_npk_files(pkg_dir, &mut files)?;
    files.sort();

    let mut hasher = Sha256::new();
    let mut uses_wild = false;
    let mut uses_wildx = false;
    let mut extern_drivers = BTreeSet::new();
    let mut public_errors = BTreeSet::new();
    let mut traps = BTreeSet::new();
    let lock_levels = BTreeSet::new();

    for file in &files {
        let text = fs::read_to_string(file).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to read {}: {e}", file.display()),
        })?;
        hasher.update(
            file.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .as_bytes(),
        );
        hasher.update(text.as_bytes());

        let (tokens, _) = lex(&text);
        let non_trivia: Vec<_> = tokens.into_iter().filter(|t| !t.kind.is_trivia()).collect();
        for i in 0..non_trivia.len() {
            let tok = non_trivia[i];
            if tok.kind == SyntaxKind::Keyword {
                match tok.text {
                    "wild" => {
                        uses_wild = true;
                        traps.insert(SystemFailsafeError::WildLeak);
                    }
                    "wildx" => {
                        uses_wildx = true;
                        uses_wild = true;
                        traps.insert(SystemFailsafeError::WildLeak);
                    }
                    "extern" => {
                        if let Some(driver) = non_trivia.get(i + 2) {
                            if driver.kind == SyntaxKind::StringLit {
                                extern_drivers.insert(driver.text.trim_matches('"').to_owned());
                            }
                        }
                    }
                    "error" => {
                        let is_pub = i > 0 && non_trivia[i - 1].text == "pub";
                        if is_pub {
                            if let Some(err_name) = non_trivia.get(i + 2) {
                                public_errors.insert(err_name.text.to_owned());
                            }
                        }
                    }
                    _ => {}
                }
            } else if tok.kind == SyntaxKind::Slash {
                traps.insert(SystemFailsafeError::DivByZero);
            }
        }
    }

    let digest = hex::encode(hasher.finalize());
    Ok((
        digest,
        CapabilityBlastRadius {
            uses_wild,
            uses_wildx,
            extern_drivers: extern_drivers.into_iter().collect(),
            added_failsafe_public_errors: public_errors.into_iter().collect(),
            added_conditional_traps: traps.into_iter().collect(),
            lock_levels_used: lock_levels.into_iter().collect(),
        },
    ))
}

pub fn serialize_lock_v1(lock: &NitpickLockV1) -> ProtoResult<String> {
    toml::to_string_pretty(lock).map_err(|e| NitpickProtoError::StorageOrIo {
        detail: format!("failed to serialize nitpick.lock v1: {e}"),
    })
}

pub fn parse_lock_v1(content: &str) -> ProtoResult<NitpickLockV1> {
    let lock: NitpickLockV1 =
        toml::from_str(content).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to parse nitpick.lock v1: {e}"),
        })?;
    if lock.lock_version != 1 {
        return Err(NitpickProtoError::StorageOrIo {
            detail: format!("unsupported nitpick.lock version {}", lock.lock_version),
        });
    }
    Ok(lock)
}

#[derive(Debug, Clone)]
pub struct PackageResolverService {
    workspace_root: PathBuf,
}

impl PackageResolverService {
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
        }
    }

    pub fn build_lockfile(&self, manifest: &NitpickManifest) -> ProtoResult<NitpickLockV1> {
        let mut packages = Vec::new();
        for (name, req) in &manifest.dependencies {
            if let DependencySourceReq::Path { path } = req {
                let target = self.workspace_root.join(path);
                let (tree_sha256, blast) = analyze_package_dir(&target)?;
                packages.push(LockedPackageV1 {
                    name: name.clone(),
                    version: "0.1.0".to_owned(),
                    source: format!("path+{path}"),
                    tree_sha256,
                    uses_wild: blast.uses_wild,
                    uses_wildx: blast.uses_wildx,
                    extern_drivers: blast.extern_drivers,
                    public_errors: blast.added_failsafe_public_errors,
                    conditional_traps_introduced: blast.added_conditional_traps,
                    lock_levels_used: blast.lock_levels_used,
                });
            }
        }
        Ok(NitpickLockV1 {
            lock_version: 1,
            root_project: manifest.project_name.clone(),
            packages,
        })
    }
}

#[async_trait]
impl PackageResolverPort for PackageResolverService {
    async fn resolve_workspace(
        &self,
        manifest: &NitpickManifest,
        _lock: Option<&NitpickLockV1>,
        _offline: bool,
    ) -> ProtoResult<PackageGraph> {
        let mut resolved_local_paths = BTreeMap::new();
        let mut stub_warnings = Vec::new();
        let mut uses_wild = manifest.allows_wild;
        let mut uses_wildx = manifest.allows_wildx;
        let mut extern_drivers = BTreeSet::new();
        let mut public_errors = BTreeSet::new();
        let mut traps = BTreeSet::new();
        let mut lock_levels = BTreeSet::new();

        for (name, req) in &manifest.dependencies {
            match req {
                DependencySourceReq::Path { path } => {
                    let target = self.workspace_root.join(path);
                    resolved_local_paths.insert(name.clone(), path.clone());
                    let (_, blast) = analyze_package_dir(&target)?;
                    uses_wild |= blast.uses_wild;
                    uses_wildx |= blast.uses_wildx;
                    extern_drivers.extend(blast.extern_drivers);
                    public_errors.extend(blast.added_failsafe_public_errors);
                    traps.extend(blast.added_conditional_traps);
                    lock_levels.extend(blast.lock_levels_used);
                }
                DependencySourceReq::GitStub { url, rev_sha1 } => {
                    let msg = if is_valid_sha1_hex(rev_sha1) {
                        format!(
                            "Remote git dependency `{name}` ({url} @ {rev_sha1}) is stubbed until nitpick-package-manager launches; place in vendor/ or use path = \"...\""
                        )
                    } else {
                        format!(
                            "Remote git dependency `{name}` ({url}) is stubbed AND requires a pinned 40-hex commit `rev`"
                        )
                    };
                    stub_warnings.push(CompilerDiagnostic {
                        code: "NITPICK-PKG-STUB-001".to_owned(),
                        severity: "warning".to_owned(),
                        message: msg,
                        rel_path: "nitpick.toml".to_owned(),
                        range: LineColRange {
                            start_line: 1,
                            start_col: 1,
                            end_line: 1,
                            end_col: 1,
                        },
                    });
                }
                DependencySourceReq::RegistryStub { version, registry } => {
                    stub_warnings.push(CompilerDiagnostic {
                        code: "NITPICK-PKG-STUB-001".to_owned(),
                        severity: "warning".to_owned(),
                        message: format!(
                            "Remote registry '{registry}' resolution for `{name} = \"{version}\"` is stubbed until nitpick-package-registry launches; place in vendor/ or use path = \"...\""
                        ),
                        rel_path: "nitpick.toml".to_owned(),
                        range: LineColRange {
                            start_line: 1,
                            start_col: 1,
                            end_line: 1,
                            end_col: 1,
                        },
                    });
                }
            }
        }

        Ok(PackageGraph {
            root_project: manifest.project_name.clone(),
            resolved_local_paths,
            stub_warnings,
            capability_rollup: CapabilityBlastRadius {
                uses_wild,
                uses_wildx,
                extern_drivers: extern_drivers.into_iter().collect(),
                added_failsafe_public_errors: public_errors.into_iter().collect(),
                added_conditional_traps: traps.into_iter().collect(),
                lock_levels_used: lock_levels.into_iter().collect(),
            },
        })
    }

    async fn preview_capability_impact(
        &self,
        dep_req: &DependencySourceReq,
    ) -> ProtoResult<CapabilityBlastRadius> {
        match dep_req {
            DependencySourceReq::Path { path } => {
                let target = self.workspace_root.join(path);
                let (_, blast) = analyze_package_dir(&target)?;
                Ok(blast)
            }
            DependencySourceReq::GitStub { url, .. } => Err(NitpickProtoError::PkgRemoteStubbed {
                pkg_source: url.clone(),
            }),
            DependencySourceReq::RegistryStub { registry, .. } => {
                Err(NitpickProtoError::PkgRemoteStubbed {
                    pkg_source: registry.clone(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resolves_path_dep_and_stubs_registry_and_roundtrips_lock() -> ProtoResult<()> {
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let dep_dir = dir.path().join("dep_lib");
        fs::create_dir_all(&dep_dir).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        fs::write(
            dep_dir.join("lib.npk"),
            "mod:dep_lib;\npub error:ELibFail;\nfunc:f = int32() {\n    wild int8->:p = NULL;\n    pass 1i32;\n};\n",
        )
        .map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;

        let mut deps = BTreeMap::new();
        deps.insert(
            "dep_lib".to_owned(),
            DependencySourceReq::Path {
                path: "dep_lib".to_owned(),
            },
        );
        deps.insert(
            "future_reg".to_owned(),
            DependencySourceReq::RegistryStub {
                version: "0.2.0".to_owned(),
                registry: "ailp-official".to_owned(),
            },
        );
        let manifest = NitpickManifest {
            project_name: "app".to_owned(),
            version: "0.1.0".to_owned(),
            entry_rel_path: "src/main.npk".to_owned(),
            output_rel_path: "build/app".to_owned(),
            allows_wild: false,
            allows_wildx: false,
            dependencies: deps,
        };

        let resolver = PackageResolverService::new(dir.path());
        let graph = resolver.resolve_workspace(&manifest, None, true).await?;
        assert_eq!(graph.resolved_local_paths.len(), 1);
        assert!(graph.capability_rollup.uses_wild);
        assert!(graph
            .capability_rollup
            .added_failsafe_public_errors
            .contains(&"ELibFail".to_owned()));
        assert_eq!(graph.stub_warnings.len(), 1);
        assert_eq!(graph.stub_warnings[0].code, "NITPICK-PKG-STUB-001");

        let lock = resolver.build_lockfile(&manifest)?;
        let encoded = serialize_lock_v1(&lock)?;
        let decoded = parse_lock_v1(&encoded)?;
        assert_eq!(decoded, lock);
        Ok(())
    }
}
