//! Every place that names a declaration, and whether it can have another name.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use nitpick_syntax::SyntaxKind;

use crate::file::{Decl, DeclKind, FileNames, Role, Source, Span, Taken};
use crate::project::{in_prelude, is_extern, As, Meaning, Project, Target, COMPILER_NAMES};

/// A stretch of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    pub span: Span,
}

/// Places in the order of their files and offsets.
type Places = BTreeSet<(PathBuf, usize, usize)>;

#[derive(Default)]
struct Found {
    places: Places,
    /// The same name where it could not be worked out what it belongs to.
    unclear: Places,
    /// Names in patterns that are a renamed field's name and a local at once.
    bound: Vec<Target>,
}

impl Project<'_> {
    /// Every place among `files` that names one of `targets`, by file and
    /// offset, with the declarations themselves when asked for.
    pub fn references(
        &self,
        files: &[PathBuf],
        targets: &[Target],
        with_declarations: bool,
    ) -> Vec<Place> {
        let family = self.families(files, targets);
        let mut found = self.occurrences(files, &family).places;
        for target in &family {
            let declared = self.file(&target.path).and_then(|file| {
                let span = &file.decls.get(target.decl)?.name_span;
                Some((target.path.clone(), span.start, span.end))
            });
            let Some(declared) = declared.filter(|_| !target.is_prelude()) else {
                continue;
            };
            if with_declarations {
                found.insert(declared);
            } else {
                found.remove(&declared);
            }
        }
        listed(found)
    }

    fn families(&self, files: &[PathBuf], targets: &[Target]) -> BTreeSet<Target> {
        targets.iter().flat_map(|t| self.family(files, t)).collect()
    }

    fn occurrences(&self, files: &[PathBuf], family: &BTreeSet<Target>) -> Found {
        let mut found = Found::default();
        let mut name = String::new();
        let (mut local, mut emitted, mut method) = (false, false, false);
        for target in family {
            let Some(file) = self.file(&target.path) else {
                continue;
            };
            let decl = &file.decls[target.decl];
            name.clone_from(&decl.name);
            local |= decl.kind.is_local();
            emitted |= file.is_emitted(target.decl);
            method |= is_method(&file, decl);
        }
        let own: BTreeSet<&PathBuf> = family.iter().map(|t| &t.path).collect();
        let files: Vec<&PathBuf> = if local {
            own.iter().copied().collect()
        } else {
            files.iter().collect()
        };
        for path in files {
            if !self.mentions(path, &name) {
                continue;
            }
            let Some(file) = self.file(path) else {
                continue;
            };
            // A macro can write a method into an `impl`: of a method and a
            // macro's function of the same name, one may be the other.
            for &i in file.named(&name) {
                let decl = &file.decls[i];
                let other = !family.contains(&Target::new(path, i))
                    && decl.kind == DeclKind::Function
                    && (method && file.is_emitted(i) || emitted && is_method(&file, decl));
                if other {
                    let span = &decl.name_span;
                    found.unclear.insert((path.clone(), span.start, span.end));
                }
            }
            // Whether a name nothing explains can be the one looked for.
            let sees = || match local {
                true => emitted,
                false => own.contains(path) || self.program(path).iter().any(|p| own.contains(p)),
            };
            for (i, used) in file.uses.iter().enumerate() {
                if file.text(&used.span) != name {
                    continue;
                }
                let place = (path.clone(), used.span.start, used.span.end);
                match self.meaning(path, &file, i) {
                    Meaning::Known(means) if means.iter().any(|m| family.contains(m)) => {
                        found.places.insert(place);
                        if matches!(used.role, Role::FieldOf(_)) {
                            found.bound.extend(
                                file.named(&name)
                                    .iter()
                                    .filter(|&&d| file.decls[d].name_span == used.span)
                                    .map(|&d| Target::new(path, d)),
                            );
                        }
                    }
                    Meaning::Unknown => {
                        let alone =
                            matches!(used.role, Role::Plain | Role::Type | Role::Imported(_));
                        if !alone || sees() {
                            found.unclear.insert(place);
                        }
                    }
                    _ => {}
                }
            }
        }
        found
    }

    /// What a rename at `offset` would change and the name it has now, or why
    /// nothing can be renamed there. `files` are the files that may change.
    pub fn renamable(
        &self,
        files: &[PathBuf],
        path: &Path,
        offset: usize,
    ) -> Result<(Vec<Target>, String), String> {
        let targets = match self.meaning_at(path, offset) {
            Meaning::Known(targets) => targets,
            Meaning::File(_) => return Err("this is the name of a file".to_owned()),
            Meaning::BuiltIn => return Err("this name belongs to the language".to_owned()),
            Meaning::Unknown => {
                return Err(match self.file(path) {
                    Some(file)
                        if file
                            .header
                            .as_ref()
                            .is_some_and(|(_, s)| touches(s, offset)) =>
                    {
                        "a file's header is named after the file".to_owned()
                    }
                    _ => "no declaration of a name was found here".to_owned(),
                })
            }
        };
        let family: Vec<Target> = self.families(files, &targets).into_iter().collect();
        let mut name = String::new();
        for target in &family {
            let Some(file) = self.file(&target.path) else {
                continue;
            };
            let decl = &file.decls[target.decl];
            name.clone_from(&decl.name);
            let refusal = if target.is_prelude() {
                "belongs to the language"
            } else if !files.contains(&target.path) {
                "is declared outside the open folders"
            } else {
                match fixed_name(&file, target.decl, decl) {
                    Some(why) => why,
                    None => continue,
                }
            };
            return Err(format!("`{name}` {refusal}"));
        }
        Ok((family, name))
    }

    /// The places that change when what stands at `offset` is called `new`,
    /// or why it cannot be. `files` are the files that may change.
    pub fn rename(
        &self,
        files: &[PathBuf],
        path: &Path,
        offset: usize,
        new: &str,
    ) -> Result<Vec<Place>, String> {
        let (targets, old) = self.renamable(files, path, offset)?;
        if new == old {
            return Ok(Vec::new());
        }
        if !is_identifier(new) {
            return Err(format!("`{new}` cannot be a name in Nitpick"));
        }
        let family: BTreeSet<Target> = targets.into_iter().collect();
        let mut places = Places::new();
        let mut open = vec![family];
        while let Some(family) = open.pop() {
            let found = self.occurrences(files, &family);
            if let Some(first) = found.unclear.first() {
                let more = match found.unclear.len() {
                    1 => String::new(),
                    n => format!(", nor {} more", n - 1),
                };
                return Err(format!(
                    "cannot tell whether `{old}` at {} is the same{more}",
                    self.shown(first)
                ));
            }
            for target in &family {
                self.check_free(files, target, &found.places, new)?;
                if let Some(file) = self.file(&target.path) {
                    let span = &file.decls[target.decl].name_span;
                    places.insert((target.path.clone(), span.start, span.end));
                }
            }
            places.extend(found.places);
            // `x` in `(Point { x, y })` is also a local of the same name.
            open.extend(found.bound.into_iter().map(|t| BTreeSet::from([t])));
        }
        Ok(listed(places))
    }

    /// Refuses `new` for `target` when another declaration of that name would
    /// be meant at one of its `places`, or `target` where another is meant now.
    fn check_free(
        &self,
        files: &[PathBuf],
        target: &Target,
        places: &Places,
        new: &str,
    ) -> Result<(), String> {
        let Some(file) = self.file(&target.path) else {
            return Ok(());
        };
        let decl = &file.decls[target.decl];
        let taken = |other: &Target| {
            Err(match self.file(&other.path) {
                _ if other.is_prelude() => format!("`{new}` belongs to the language"),
                Some(file) => {
                    let span = &file.decls[other.decl].name_span;
                    let at = (other.path.clone(), span.start, span.end);
                    format!("`{new}` is already declared at {}", self.shown(&at))
                }
                None => format!("`{new}` is already declared"),
            })
        };
        match decl.kind {
            DeclKind::Field | DeclKind::Variant | DeclKind::AssocType => {
                return self
                    .member_named(&target.path, target, new)
                    .map_or(Ok(()), |other| taken(&other));
            }
            DeclKind::Function if decl.parent.is_some() => {
                return self
                    .member_named(&target.path, target, new)
                    .map_or(Ok(()), |other| taken(&other));
            }
            DeclKind::Label | DeclKind::Macro => {
                let other = file
                    .named(new)
                    .iter()
                    .find(|&&i| file.decls[i].kind == decl.kind);
                return other.map_or(Ok(()), |&i| taken(&Target::new(&target.path, i)));
            }
            _ => {}
        }
        let inside = |file: &FileNames, scope: usize| {
            let mut next = Some(scope);
            while let Some(index) = next {
                if index == decl.scope {
                    return true;
                }
                next = file.scopes[index].parent;
            }
            false
        };
        let local = decl.kind.is_local();
        if !local || decl.kind == DeclKind::TypeParameter {
            // A program may not declare a name the language has.
            if COMPILER_NAMES.contains(&new) {
                return Err(format!("`{new}` belongs to the language"));
            }
            if let Some(other) = in_prelude(new) {
                return taken(&other);
            }
        }
        let clashes = |other: &Target| {
            if other.is_prelude() {
                return false;
            }
            !local || (other.path == target.path && inside(&file, file.decls[other.decl].scope))
        };
        // Where the name is declared.
        let same_scope = file.named(new).iter().copied().find(|&i| {
            let other = &file.decls[i];
            other.scope == decl.scope && other.kind != DeclKind::Label
        });
        if let Some(other) = same_scope {
            return taken(&Target::new(&target.path, other));
        }
        // Where it is used.
        for (path, start, end) in places {
            let Some(at) = self.file(path) else { continue };
            let Some(used) = at.uses.iter().find(|u| u.span == (*start..*end)) else {
                continue;
            };
            if !stands_alone(&used.role) {
                continue;
            }
            let wanted = As::of(&used.role);
            if let Some(other) = self.lookup(path, &at, used.scope, *start, new, wanted) {
                if clashes(&other) {
                    return taken(&other);
                }
            }
        }
        // Where the new name is used for something else now.
        let own = [target.path.clone()];
        for path in if local { &own[..] } else { files } {
            if !self.mentions(path, new)
                || !(local || path == &target.path || self.program(path).contains(&target.path))
            {
                continue;
            }
            let Some(at) = self.file(path) else { continue };
            for (i, used) in at.uses.iter().enumerate() {
                if at.text(&used.span) != new
                    || !stands_alone(&used.role)
                    || (local && (!inside(&at, used.scope) || used.span.start < decl.visible_from))
                {
                    continue;
                }
                let nearer = self.meaning(path, &at, i).targets().iter().any(|t| {
                    t.path == *path && {
                        let other = &at.decls[t.decl];
                        if local {
                            inside(&at, other.scope)
                        } else {
                            other.kind.is_local()
                        }
                    }
                });
                if !nearer {
                    let place = (path.clone(), used.span.start, used.span.end);
                    return Err(format!(
                        "`{new}` already means something else at {}",
                        self.shown(&place)
                    ));
                }
            }
        }
        Ok(())
    }

    /// `parser.npk:12`
    fn shown(&self, (path, start, _): &(PathBuf, usize, usize)) -> String {
        let line = self.file(path).map_or(1, |file| {
            1 + file.source[..*start]
                .bytes()
                .filter(|b| *b == b'\n')
                .count()
        });
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        format!("{name}:{line}")
    }
}

/// Whether a name is looked up in the scopes around it.
fn stands_alone(role: &Role) -> bool {
    matches!(
        role,
        Role::Plain | Role::Type | Role::Pattern(_) | Role::Imported(_)
    )
}

fn is_method(file: &FileNames, decl: &Decl) -> bool {
    decl.kind == DeclKind::Function
        && decl
            .parent
            .is_some_and(|p| matches!(file.decls[p].kind, DeclKind::Trait | DeclKind::Impl))
}

fn listed(places: Places) -> Vec<Place> {
    places
        .into_iter()
        .map(|(path, start, end)| Place {
            path,
            span: start..end,
        })
        .collect()
}

fn touches(span: &Span, offset: usize) -> bool {
    span.start <= offset && offset <= span.end
}

/// Why a declaration has to keep its name.
fn fixed_name(file: &FileNames, index: usize, decl: &Decl) -> Option<&'static str> {
    if decl.kind == DeclKind::Function
        && decl.scope == 0
        && matches!(decl.name.as_str(), "main" | "failsafe")
    {
        return Some("is called by the runtime under that name");
    }
    if is_extern(file, decl.parent) || decl.kind == DeclKind::Extern {
        return Some("is the name another library gives it");
    }
    if decl.kind == DeclKind::Parameter && decl.name == "self" {
        return Some("is how a method names its value");
    }
    if decl.binds_field() {
        return Some("takes its name from a field; rename the field");
    }
    let is_file = file
        .imports
        .iter()
        .any(|i| i.taken == Taken::Whole(index) && matches!(i.source, Source::Sibling(_)));
    is_file.then_some("is named after its file; rename the file")
}

/// Whether `text` can be the name of a declaration.
fn is_identifier(text: &str) -> bool {
    let (tokens, problems) = nitpick_syntax::lex(text);
    problems.is_empty() && text != "_" && tokens.len() == 1 && tokens[0].kind == SyntaxKind::Ident
}
