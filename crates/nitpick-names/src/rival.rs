//! Another declaration of the same name that a declaration cannot stand
//! beside. The compiler refuses a program in which it meets both, whether or
//! not anything uses them.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::file::{is_method, DeclKind, FileNames, Taken};
use crate::project::{is_extern, module_name, ModuleAt, Project, Target};

/// A declaration a module knows, and whether a `.*` brought it.
type Known = (Target, bool);

impl Project<'_> {
    /// A declaration with the name of `target`, other than those of `alike`,
    /// that a program cannot have together with it.
    pub(crate) fn rival(
        &self,
        files: &[PathBuf],
        target: &Target,
        alike: &BTreeSet<Target>,
    ) -> Option<Target> {
        let file = self.file(&target.path)?;
        let decl = file.decls.get(target.decl)?;
        // Labels are apart from all other names and may repeat.
        if decl.kind == DeclKind::Label {
            return None;
        }
        let beside = file.named(&decl.name).iter().find(|&&i| {
            let other = &file.decls[i];
            other.scope == decl.scope
                && shares_names(other.kind)
                && !alike.contains(&Target::new(&target.path, i))
        });
        if let Some(&beside) = beside {
            return Some(Target::new(&target.path, beside));
        }
        if decl.kind.is_local() {
            None
        } else if decl.kind.is_member() || is_method(&file, decl) {
            self.rival_member(files, target, &decl.name, alike)
        } else {
            self.rival_in_a_module(files, target, &decl.name, alike)
        }
    }

    /// Another member of the same type: beside it, in an `impl` of any file or
    /// from a trait. A field and a method of one name are told apart by the
    /// call.
    fn rival_member(
        &self,
        files: &[PathBuf],
        target: &Target,
        name: &str,
        alike: &BTreeSet<Target>,
    ) -> Option<Target> {
        let of = self.holder(target)?;
        let has_member = |path: &&PathBuf| {
            **path != target.path
                && self.mentions(path, name)
                && self.file(path).is_some_and(|file| {
                    let mut named = file.named(name).iter().map(|&i| &file.decls[i]);
                    named.any(|d| d.kind.is_member() || is_method(&file, d))
                })
        };
        let called = |t: &Target| self.kind(t) == Some(DeclKind::Function);
        std::iter::once(&target.path)
            .chain(files.iter().filter(has_member))
            .flat_map(|from| self.members_named(from, &of, name))
            .find(|other| {
                !alike.contains(other)
                    && called(other) == called(target)
                    && self.meet(files, target, other)
            })
    }

    /// Whether one program holds the files of both.
    fn meet(&self, files: &[PathBuf], one: &Target, other: &Target) -> bool {
        let both = |path: &PathBuf| {
            let program = self.program(path);
            program.contains(&one.path) && program.contains(&other.path)
        };
        one.path == other.path
            || other.is_prelude()
            || [&one.path, &other.path].into_iter().any(both)
            || files.iter().any(both)
    }

    /// Another declaration in a module that knows this one: its own, or one it
    /// imports it into.
    fn rival_in_a_module(
        &self,
        files: &[PathBuf],
        target: &Target,
        name: &str,
        alike: &BTreeSet<Target>,
    ) -> Option<Target> {
        let declared = |path: &PathBuf| {
            self.mentions(path, name)
                && self.file(path).is_some_and(|file| {
                    file.named(name)
                        .iter()
                        .any(|&i| in_a_module(&file, i) && !alike.contains(&Target::new(path, i)))
                })
        };
        if !files.iter().any(declared) {
            return None;
        }
        for path in self.importers(files, &target.path) {
            let Some(file) = self.file(&path) else {
                continue;
            };
            let mut scopes: BTreeSet<usize> = file.imports.iter().map(|i| i.scope).collect();
            if path == target.path {
                scopes.extend(file.decls.get(target.decl).map(|d| d.scope));
            }
            for scope in scopes {
                let module = ModuleAt {
                    path: path.clone(),
                    scope,
                };
                let known = self.known_as(&module, name);
                let Some((_, by_wildcard)) = known.iter().find(|(t, _)| alike.contains(t)) else {
                    continue;
                };
                // Two files may name their errors alike.
                let errors = |other: &Target| {
                    [target, other]
                        .iter()
                        .all(|t| self.kind(t) == Some(DeclKind::Error))
                };
                let rival = known.iter().find(|(other, wild)| {
                    !alike.contains(other) && !(errors(other) && (*by_wildcard || *wild))
                });
                if let Some((rival, _)) = rival {
                    return Some(rival.clone());
                }
            }
        }
        None
    }

    /// Everything a module has under `name`: declared there, or imported.
    fn known_as(&self, module: &ModuleAt, name: &str) -> Vec<Known> {
        let Some(file) = self.file(&module.path) else {
            return Vec::new();
        };
        let own = declared_in(&file, module, name).map(|t| (t, false));
        let mut found: Vec<Known> = own.collect();
        for import in file.imports.iter().filter(|i| i.scope == module.scope) {
            let mut from = Vec::new();
            self.passed_by(module, &file, import, name, &mut BTreeSet::new(), &mut from);
            let wild = import.taken == Taken::All;
            found.extend(from.into_iter().map(|target| (target, wild)));
        }
        found
    }

    /// Adds what one import of `module` brings in under `name`.
    fn passed_by(
        &self,
        module: &ModuleAt,
        file: &FileNames,
        import: &crate::file::Import,
        name: &str,
        seen: &mut BTreeSet<ModuleAt>,
        found: &mut Vec<Target>,
    ) {
        let wanted = match &import.taken {
            Taken::All => true,
            Taken::Names(names) => names.iter().any(|n| n == name),
            // The name of an alias is a declaration of the module itself.
            Taken::Whole(_) => false,
        };
        let from = wanted
            .then(|| self.imported_module(&module.path, file, import))
            .flatten();
        let Some(from) = from.filter(|from| seen.insert(from.clone())) else {
            return;
        };
        let Some(file) = self.file(&from.path) else {
            return;
        };
        let only_pub = import.taken == Taken::All && from.path != module.path;
        found.extend(declared_in(&file, &from, name).filter(|t| {
            let decl = &file.decls[t.decl];
            decl.is_pub || !only_pub || is_extern(&file, decl.parent)
        }));
        let passed_on = file.imports.iter();
        for import in passed_on.filter(|i| i.is_pub && i.scope == from.scope) {
            self.passed_by(&from, &file, import, name, seen, found);
        }
    }

    /// The file at `path` and those that import it, also through a `pub use` of
    /// another file.
    pub(crate) fn importers(&self, files: &[PathBuf], path: &Path) -> Vec<PathBuf> {
        let mut found = vec![path.to_path_buf()];
        let mut open = vec![path.to_path_buf()];
        while let Some(of) = open.pop() {
            let Some(stem) = module_name(&of) else {
                continue;
            };
            for file in files {
                if found.contains(file) || !self.mentions(file, &stem) {
                    continue;
                }
                let Some(names) = self.file(file) else {
                    continue;
                };
                let of_it = |i: &&crate::file::Import| {
                    self.imported_file(file, i).as_deref() == Some(of.as_path())
                };
                let mut passes_on = false;
                let mut imports = names.imports.iter().filter(of_it).peekable();
                if imports.peek().is_some() {
                    found.push(file.clone());
                    passes_on = imports.any(|i| i.is_pub);
                }
                if passes_on {
                    open.push(file.clone());
                }
            }
        }
        found
    }
}

/// The declarations of a module itself.
fn declared_in<'a>(
    file: &'a FileNames,
    module: &'a ModuleAt,
    name: &str,
) -> impl Iterator<Item = Target> + 'a {
    let own: Vec<usize> = file.named(name).to_vec();
    own.into_iter()
        .filter(|&i| file.decls[i].scope == module.scope && in_a_module(file, i))
        .map(|i| Target::new(&module.path, i))
}

/// Whether a declaration's name is one of its module's.
fn in_a_module(file: &FileNames, decl: usize) -> bool {
    let decl = &file.decls[decl];
    shares_names(decl.kind)
        && !decl.kind.is_local()
        && !decl.kind.is_member()
        && !is_method(file, decl)
}

/// Whether a declaration of this kind takes a name from the others around it.
/// An `impl` is named after its type, and an `extern` after a library.
fn shares_names(kind: DeclKind) -> bool {
    !matches!(kind, DeclKind::Impl | DeclKind::Extern | DeclKind::Label)
}
