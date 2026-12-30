//! Another declaration of the same name that a declaration cannot stand
//! beside. The compiler refuses a program in which it meets both, whether or
//! not anything uses them.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::file::{is_method, DeclKind, FileNames, Role, ScopeKind, Taken};
use crate::project::{is_extern, module_name, Head, ModuleAt, Project, Target};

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
        let around = scopes_around(&file, decl.scope);
        let beside = file.named(&decl.name).iter().find(|&&i| {
            let other = &file.decls[i];
            around.contains(&other.scope)
                && shares_names(other.kind)
                && !alike.contains(&Target::new(&target.path, i))
        });
        if let Some(&beside) = beside {
            return Some(Target::new(&target.path, beside));
        }
        if file.is_emitted(target.decl) {
            for &scope in &around {
                let s = &file.scopes[scope];
                if s.kind == ScopeKind::Members {
                    if let Some(owner) = s.owner {
                        if let Some(of) = self.holder_of(&Target::new(&target.path, owner)) {
                            if let Some(found) =
                                self.rival_member_of(files, target, &of, &decl.name, alike)
                            {
                                return Some(found);
                            }
                        }
                    }
                }
            }
            if around
                .iter()
                .any(|&scope| file.scopes[scope].kind == ScopeKind::Module)
            {
                return self.rival_in_a_module(files, target, &decl.name, alike);
            }
            return None;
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
        self.rival_member_of(files, target, &of, name, alike)
    }

    fn rival_member_of(
        &self,
        files: &[PathBuf],
        target: &Target,
        of: &Head,
        name: &str,
        alike: &BTreeSet<Target>,
    ) -> Option<Target> {
        let has_member = |path: &&PathBuf| {
            **path != target.path
                && self.mentions(path, name)
                && self.file(path).is_some_and(|file| {
                    file.named(name).iter().any(|&i| {
                        let d = &file.decls[i];
                        d.kind.is_member() || is_method(&file, d) || file.is_emitted(i)
                    })
                })
        };
        let mut heads = vec![of.clone()];
        if let Head::Declared(tr, _) = of {
            if self.kind(tr) == Some(DeclKind::Trait) {
                heads.extend(self.trait_implementors(files, tr));
            }
        }
        let called = |t: &Target| self.kind(t) == Some(DeclKind::Function);
        let with_name: Vec<&PathBuf> = files.iter().filter(has_member).collect();
        for head in &heads {
            let mut from_files: BTreeSet<PathBuf> = BTreeSet::from([target.path.clone()]);
            from_files.extend(with_name.iter().map(|p| (*p).clone()));
            if let Head::Declared(type_target, _) = head {
                for importer in self.importers(files, &type_target.path) {
                    if self.has_impl_for(&importer, head) {
                        from_files.insert(importer);
                    }
                }
            }
            if let Some(found) = from_files
                .iter()
                .flat_map(|from| self.members_named(from, head, name))
                .find(|other| {
                    !alike.contains(other)
                        && called(other) == called(target)
                        && self.meet(files, target, other)
                })
            {
                return Some(found);
            }
        }
        None
    }

    /// Every member of this name that a type has in the program of `from`,
    /// also those that another one hides or that a macro writes.
    fn members_named(&self, from: &Path, of: &Head, name: &str) -> Vec<Target> {
        let mut found = Vec::new();
        for holder in self.holders(from, of) {
            let Some(file) = self.file(&holder.path) else {
                continue;
            };
            let body = file.scopes.iter().position(|scope| {
                scope.kind == ScopeKind::Members && scope.owner == Some(holder.decl)
            });
            let filled = body.map_or_else(BTreeSet::new, |body| filled_by(&file, body));
            let named = file.named(name).iter();
            let own = named.filter(|&&i| filled.contains(&file.decls[i].scope));
            found.extend(own.map(|&i| Target::new(&holder.path, i)));
        }
        found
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
        let own = declared_in(&file, module, name).into_iter();
        let mut found: Vec<Known> = own.map(|t| (t, false)).collect();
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
        let own = declared_in(&file, &from, name).into_iter();
        found.extend(own.filter(|t| {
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
            // A sibling in the same folder imports `shapes/mod.npk` as
            // `use "./mod.npk"`, never mentioning `"shapes"`.
            let is_dir_mod = of.file_stem().is_some_and(|s| s == "mod");
            for file in files {
                if found.contains(file)
                    || (!self.mentions(file, &stem)
                        && !(is_dir_mod && self.mentions(file, "mod.npk")))
                {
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

/// The declarations of a module itself, with those that a macro writes there.
fn declared_in(file: &FileNames, module: &ModuleAt, name: &str) -> Vec<Target> {
    let mut own = file.named(name).to_vec();
    own.retain(|&i| in_a_module(file, i));
    if own.iter().any(|&i| file.is_emitted(i)) {
        let filled = filled_by(file, module.scope);
        own.retain(|&i| filled.contains(&file.decls[i].scope));
    } else {
        own.retain(|&i| file.decls[i].scope == module.scope);
    }
    let own = own.into_iter();
    own.map(|i| Target::new(&module.path, i)).collect()
}

/// The scopes with whose declarations those of `scope` stand together once the
/// macros are written out. One that is used between declarations puts its own
/// among them.
fn scopes_around(file: &FileNames, scope: usize) -> BTreeSet<usize> {
    let mut around = BTreeSet::from([scope]);
    let mut seen = around.clone();
    let mut open = vec![scope];
    while let Some(at) = open.pop() {
        let of_macro = file.scopes[at]
            .parent
            .and_then(|outer| file.scopes[outer].owner)
            .filter(|&owner| file.decls[owner].kind == DeclKind::Macro);
        match of_macro {
            Some(of_macro) => {
                let uses = file.uses.iter().filter(|used| used.role == Role::Macro);
                for used in uses.filter(|used| file.macro_of(used) == Some(of_macro)) {
                    if seen.insert(used.scope) {
                        open.push(used.scope);
                    }
                }
            }
            // What a macro declares among statements is known to itself only.
            None if matches!(file.scopes[at].kind, ScopeKind::Module | ScopeKind::Members) => {
                around.extend(filled_by(file, at));
            }
            None => {}
        }
    }
    around
}

/// `scope`, and the bodies of the macros that are used in it, or in one of
/// those bodies.
fn filled_by(file: &FileNames, scope: usize) -> BTreeSet<usize> {
    let mut found = BTreeSet::from([scope]);
    let mut open = vec![scope];
    while let Some(at) = open.pop() {
        let uses = file.uses.iter().filter(|used| used.scope == at);
        for of_macro in uses.filter_map(|used| file.macro_of(used)) {
            if let Some(body) = file.body_of_macro(of_macro) {
                if found.insert(body) {
                    open.push(body);
                }
            }
        }
    }
    found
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
