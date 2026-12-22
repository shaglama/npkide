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
use nitpick_syntax::{int_literal, lex, SyntaxKind};
use sha2::{Digest, Sha256};

const MAX_SCAN_DEPTH: usize = 24;
const MAX_SCAN_FILES: usize = 4_000;

fn is_valid_sha1_hex(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Collects the package's `.npk` files. A package past either limit is an
/// error: a partial scan would give a blast radius and tree hash that
/// depend on the order the folders happen to list their entries.
fn scan_directory_npk_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> ProtoResult<()> {
    if depth > MAX_SCAN_DEPTH {
        return Err(NitpickProtoError::StorageOrIo {
            detail: format!(
                "{} is more than {MAX_SCAN_DEPTH} folders deep in the package; it was not scanned",
                dir.display()
            ),
        });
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
            if !matches!(
                name,
                ".git" | ".nitpick" | "target" | "build" | "node_modules"
            ) {
                scan_directory_npk_files(&path, depth + 1, out)?;
            }
        } else if path.extension().and_then(|s| s.to_str()) == Some("npk") {
            if out.len() >= MAX_SCAN_FILES {
                return Err(NitpickProtoError::StorageOrIo {
                    detail: format!(
                        "the package has more than {MAX_SCAN_FILES} .npk files; it was not scanned"
                    ),
                });
            }
            out.push(path);
        }
    }
    Ok(())
}

fn parse_u16_level(text: &str) -> Option<u16> {
    // Read the literal as the compiler does (`0FFhex` is 255, `0T0t` is -3):
    // `nitpick_syntax::int_literal` is the workspace's one reader of values.
    let value = int_literal(text)?.value;
    u16::try_from(value).ok()
}

fn divisor_is_nonzero_literal(text: &str, kind: SyntaxKind) -> bool {
    match kind {
        // By value, through the workspace's one literal reader: a balanced
        // literal with a leading zero (`0T0t` is -3, `0A0n` is -9) is a
        // nonzero divisor, and a literal the compiler refuses proves nothing.
        SyntaxKind::IntLit => int_literal(text).is_some_and(|lit| lit.value != 0),
        SyntaxKind::FloatLit => {
            let cleaned = text.replace('_', "");
            let end = cleaned
                .find(|c: char| c.is_ascii_alphabetic() && c != 'e' && c != 'E')
                .unwrap_or(cleaned.len());
            cleaned[..end]
                .parse::<f64>()
                .is_ok_and(|v| v.is_finite() && v != 0.0)
        }
        _ => false,
    }
}

fn read_dep_version(pkg_dir: &Path) -> String {
    let manifest_path = pkg_dir.join("nitpick.toml");
    let Ok(raw) = fs::read_to_string(&manifest_path) else {
        return "0.1.0".to_owned();
    };
    let Ok(val) = toml::from_str::<toml::Value>(&raw) else {
        return "0.1.0".to_owned();
    };
    val.get("project")
        .and_then(|p| p.get("version"))
        .and_then(toml::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("0.1.0")
        .to_owned()
}

pub fn analyze_package_dir(pkg_dir: &Path) -> ProtoResult<(String, CapabilityBlastRadius)> {
    if !pkg_dir.is_dir() {
        return Err(NitpickProtoError::StorageOrIo {
            detail: format!("dependency directory does not exist: {}", pkg_dir.display()),
        });
    }
    let mut files = Vec::new();
    scan_directory_npk_files(pkg_dir, 0, &mut files)?;
    let mut rel_files: Vec<(String, PathBuf)> = files
        .into_iter()
        .map(|p| {
            let rel = p
                .strip_prefix(pkg_dir)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            (rel, p)
        })
        .collect();
    rel_files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    let mut uses_wild = false;
    let mut uses_wildx = false;
    let mut extern_drivers = BTreeSet::new();
    let mut public_errors = BTreeSet::new();
    let mut traps = BTreeSet::new();
    let mut lock_levels = BTreeSet::new();

    for (rel_posix, file) in &rel_files {
        let text = fs::read_to_string(file).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to read {}: {e}", file.display()),
        })?;
        hasher.update(rel_posix.as_bytes());
        hasher.update([0u8]);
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
                    "acquires" => {
                        // Extract numeric lock levels from `acquires ...` up to `{` / `;` / next contract kw.
                        for t in non_trivia.iter().skip(i + 1) {
                            if matches!(t.kind, SyntaxKind::LBrace | SyntaxKind::Semi) {
                                break;
                            }
                            if t.kind == SyntaxKind::IntLit {
                                if let Some(lvl) = parse_u16_level(t.text) {
                                    lock_levels.insert(lvl);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            } else if matches!(tok.text, "Mutex" | "RwLock")
                && non_trivia
                    .get(i + 1)
                    .is_some_and(|t| t.kind == SyntaxKind::LAngle)
            {
                let mut depth = 0usize;
                for t in non_trivia.iter().skip(i + 1) {
                    match t.kind {
                        SyntaxKind::LAngle => depth += 1,
                        SyntaxKind::RAngle => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                break;
                            }
                        }
                        SyntaxKind::Shr => {
                            depth = depth.saturating_sub(2);
                            if depth == 0 {
                                break;
                            }
                        }
                        SyntaxKind::IntLit if depth == 1 => {
                            if let Some(lvl) = parse_u16_level(t.text) {
                                lock_levels.insert(lvl);
                            }
                        }
                        SyntaxKind::Semi | SyntaxKind::LBrace => break,
                        _ => {}
                    }
                }
            } else if matches!(
                tok.kind,
                SyntaxKind::Slash
                    | SyntaxKind::Percent
                    | SyntaxKind::SlashEq
                    | SyntaxKind::PercentEq
            ) {
                let mut idx = i + 1;
                if non_trivia
                    .get(idx)
                    .is_some_and(|t| t.kind == SyntaxKind::Minus)
                {
                    idx += 1;
                }
                let safe = non_trivia
                    .get(idx)
                    .is_some_and(|d| divisor_is_nonzero_literal(d.text, d.kind));
                if !safe {
                    traps.insert(SystemFailsafeError::DivByZero);
                }
            } else if tok.kind == SyntaxKind::TrapPanic {
                traps.insert(SystemFailsafeError::Unreachable);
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

    fn resolve_dep_dir(&self, path: &str) -> ProtoResult<PathBuf> {
        let rel = Path::new(path);
        if rel.is_absolute() {
            return Err(NitpickProtoError::StorageOrIo {
                detail: format!("dependency path `{path}` must be relative to workspace root"),
            });
        }
        let canon_root =
            fs::canonicalize(&self.workspace_root).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!(
                    "failed to resolve workspace root {}: {e}",
                    self.workspace_root.display()
                ),
            })?;
        let candidate = self.workspace_root.join(rel);
        let canon_target =
            fs::canonicalize(&candidate).map_err(|e| NitpickProtoError::StorageOrIo {
                detail: format!("dependency path `{path}` not found: {e}"),
            })?;
        if !canon_target.starts_with(&canon_root) {
            return Err(NitpickProtoError::StorageOrIo {
                detail: format!("dependency path `{path}` escapes workspace root"),
            });
        }
        if !canon_target.is_dir() {
            return Err(NitpickProtoError::StorageOrIo {
                detail: format!("dependency path `{path}` is not a directory"),
            });
        }
        Ok(canon_target)
    }

    pub fn build_lockfile(&self, manifest: &NitpickManifest) -> ProtoResult<NitpickLockV1> {
        let mut packages = Vec::new();
        for (name, req) in &manifest.dependencies {
            if let DependencySourceReq::Path { path } = req {
                let target = self.resolve_dep_dir(path)?;
                let (tree_sha256, blast) = analyze_package_dir(&target)?;
                let version = read_dep_version(&target);
                packages.push(LockedPackageV1 {
                    name: name.clone(),
                    version,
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
                    let target = self.resolve_dep_dir(path)?;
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
                let target = self.resolve_dep_dir(path)?;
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

    /// A package too large or too deep to scan whole is an error, not a
    /// blast radius and tree hash made from whichever files came first.
    #[test]
    fn a_package_past_the_scan_limits_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let many = tempfile::tempdir()?;
        for n in 0..MAX_SCAN_FILES {
            fs::write(many.path().join(format!("m{n}.npk")), "mod:m;\n")?;
        }
        analyze_package_dir(many.path())?;
        fs::write(many.path().join("one_more.npk"), "mod:m;\n")?;
        let err = analyze_package_dir(many.path())
            .err()
            .ok_or("accepted 4,001 files")?;
        assert!(err.to_string().contains("4000"), "{err}");

        let deep = tempfile::tempdir()?;
        let mut dir = deep.path().to_path_buf();
        for n in 0..MAX_SCAN_DEPTH {
            dir.push(format!("d{n}"));
        }
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("ok.npk"), "mod:ok;\n")?;
        analyze_package_dir(deep.path())?;
        fs::create_dir_all(dir.join("deeper"))?;
        fs::write(dir.join("deeper/lost.npk"), "mod:lost;\n")?;
        let err = analyze_package_dir(deep.path())
            .err()
            .ok_or("accepted 25 levels")?;
        assert!(err.to_string().contains("24"), "{err}");
        Ok(())
    }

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

    #[tokio::test]
    async fn balanced_and_hex_literals_are_read_by_value() -> ProtoResult<()> {
        let write_dep =
            |dir: &std::path::Path, name: &str, body: &str| -> ProtoResult<std::path::PathBuf> {
                let dep_dir = dir.join(name);
                fs::create_dir_all(&dep_dir).map_err(|e| NitpickProtoError::StorageOrIo {
                    detail: e.to_string(),
                })?;
                fs::write(dep_dir.join("lib.npk"), body).map_err(|e| {
                    NitpickProtoError::StorageOrIo {
                        detail: e.to_string(),
                    }
                })?;
                Ok(dep_dir)
            };
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        // 0T0t is -3 and 0A0n is -9: neither division can trap.
        // 0FFhex is 255, so the lock level is 255, not 0.
        let dep = write_dep(
            dir.path(),
            "balanced_lib",
            "mod:balanced_lib;\nfunc:f = int32(int32:x) acquires 0FFhex {\n    int32:a = x / 0T0t;\n    int32:b = x % 0A0n;\n    pass a + b;\n};\n",
        )?;
        let (_, blast) = analyze_package_dir(&dep)?;
        assert!(
            !blast
                .added_conditional_traps
                .contains(&SystemFailsafeError::DivByZero),
            "nonzero balanced divisors must not add DivByZero: {blast:?}"
        );
        assert!(
            blast.lock_levels_used.contains(&255),
            "0FFhex level must read as 255: {blast:?}"
        );
        // Control: a literal zero divisor still introduces the trap.
        let zero_dep = write_dep(
            dir.path(),
            "zero_lib",
            "mod:zero_lib;\nfunc:g = int32(int32:x) {\n    pass x / 0i32;\n};\n",
        )?;
        let (_, zero_blast) = analyze_package_dir(&zero_dep)?;
        assert!(
            zero_blast
                .added_conditional_traps
                .contains(&SystemFailsafeError::DivByZero),
            "zero divisor must add DivByZero: {zero_blast:?}"
        );
        Ok(())
    }
}
