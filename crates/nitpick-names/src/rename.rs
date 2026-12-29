//! Every place that names a declaration, and whether it can have another name.
//!
//! A new name is tried out before it is given: the changed files are read as
//! they would be, and every use of either name must mean there what it means
//! now. What cannot be told is a reason to refuse, never one to guess.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nitpick_syntax::{unfinished, Half, SyntaxKind, Unfinished};

use crate::file::{is_method, Decl, DeclKind, FileNames, Role, Source, Span, Taken, Use};
use crate::project::{in_prelude, is_extern, Files, Meaning, Project, Target, COMPILER_NAMES};

/// A stretch of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    pub span: Span,
}

/// The files that are looked through for a name.
#[derive(Debug, Clone, Default)]
pub struct Reach {
    /// The files that may change.
    pub own: BTreeSet<PathBuf>,
    /// Files that are read as well and stay as they are, each with the reason:
    /// "lies outside the open folders".
    pub fixed: BTreeMap<PathBuf, String>,
}

impl Reach {
    pub fn all(&self) -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = self.own.iter().chain(self.fixed.keys()).cloned().collect();
        all.sort_unstable();
        all
    }
}

impl<P: Into<PathBuf>> FromIterator<P> for Reach {
    /// These files, all of which may change.
    fn from_iter<I: IntoIterator<Item = P>>(files: I) -> Self {
        Self {
            own: files.into_iter().map(Into::into).collect(),
            fixed: BTreeMap::new(),
        }
    }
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

/// The files as they are once the new name is written.
struct Tried<'a> {
    files: &'a dyn Files,
    changed: BTreeMap<PathBuf, Arc<FileNames>>,
}

impl Files for Tried<'_> {
    fn file(&self, path: &Path) -> Option<Arc<FileNames>> {
        match self.changed.get(path) {
            Some(file) => Some(Arc::clone(file)),
            None => self.files.file(path),
        }
    }

    fn mentions(&self, path: &Path, word: &str) -> bool {
        match self.changed.get(path) {
            Some(file) => file.source.contains(word),
            None => self.files.mentions(path, word),
        }
    }
}

/// One rename while it is checked.
struct Change<'a> {
    old: &'a str,
    new: &'a str,
    /// Everything that gets the new name.
    targets: BTreeSet<Target>,
    /// Where the old name is written for one of them.
    places: Places,
    /// They all live in one function, so in one file.
    local: bool,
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
            let Some(declared) = self.declared_at(target) else {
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

    /// Where a target's name is declared, unless the language does it.
    fn declared_at(&self, target: &Target) -> Option<(PathBuf, usize, usize)> {
        let file = self.file(&target.path).filter(|_| !target.is_prelude())?;
        let span = &file.decls.get(target.decl)?.name_span;
        Some((target.path.clone(), span.start, span.end))
    }

    fn families(&self, files: &[PathBuf], targets: &[Target]) -> BTreeSet<Target> {
        targets.iter().flat_map(|t| self.family(files, t)).collect()
    }

    fn is_local(&self, target: &Target) -> bool {
        self.kind(target).is_some_and(DeclKind::is_local)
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
                false => self.may_see(path, &own),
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
                        let alone = matches!(
                            used.role,
                            Role::Plain | Role::Type | Role::Struct | Role::Imported(_)
                        );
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

    /// Whether what `own` declares can be used in the file at `path`: it is one
    /// of them, imports one, or has an import that leads nowhere and may have
    /// been meant to.
    fn may_see(&self, path: &PathBuf, own: &BTreeSet<&PathBuf>) -> bool {
        own.contains(path)
            || self.program(path).iter().any(|p| own.contains(p))
            || self.lost_import(path).is_some()
    }

    /// What a rename at `offset` would change and the name it has now, or why
    /// nothing can be renamed there.
    pub fn renamable(
        &self,
        reach: &Reach,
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
        let family: Vec<Target> = self.families(&reach.all(), &targets).into_iter().collect();
        let mut name = String::new();
        for target in &family {
            let Some(file) = self.file(&target.path) else {
                continue;
            };
            let decl = &file.decls[target.decl];
            name.clone_from(&decl.name);
            // A local is the business of the file that is being edited.
            let here = decl.kind.is_local() && target.path == path;
            let refusal = if target.is_prelude() {
                "belongs to the language".to_owned()
            } else if let Some(why) = reach.fixed.get(&target.path).filter(|_| !here) {
                format!("is declared in {}, which {why}", file_name(&target.path))
            } else if !here && !reach.own.contains(&target.path) {
                "is declared outside the open folders".to_owned()
            } else {
                match fixed_name(&file, target.decl, decl) {
                    Some(why) => why.to_owned(),
                    None => continue,
                }
            };
            return Err(format!("`{name}` {refusal}"));
        }
        Ok((family, name))
    }

    /// The places that change when what stands at `offset` is called `new`,
    /// or why it cannot be.
    pub fn rename(
        &self,
        reach: &Reach,
        path: &Path,
        offset: usize,
        new: &str,
    ) -> Result<Vec<Place>, String> {
        let (targets, old) = self.renamable(reach, path, offset)?;
        if new == old {
            return Ok(Vec::new());
        }
        if !is_identifier(new) {
            return Err(format!("`{new}` cannot be a name in Nitpick"));
        }
        let files = reach.all();
        let mut change = Change {
            old: &old,
            new,
            local: targets.iter().all(|t| self.is_local(t)),
            targets: BTreeSet::new(),
            places: Places::new(),
        };
        self.check_whole(&files, &targets, &change)?;
        let mut open = vec![targets.into_iter().collect::<BTreeSet<Target>>()];
        while let Some(family) = open.pop() {
            let found = self.occurrences(&files, &family);
            if let Some(first) = found.unclear.first() {
                return Err(self.unclear(&old, first, found.unclear.len()));
            }
            for target in &family {
                self.check_language(&files, target, new)?;
            }
            change.places.extend(found.places);
            change
                .places
                .extend(family.iter().filter_map(|t| self.declared_at(t)));
            change.targets.extend(family);
            // `x` in `(Point { x, y })` is also a local of the same name.
            open.extend(found.bound.into_iter().map(|t| BTreeSet::from([t])));
        }
        let kept = |at: &&(PathBuf, usize, usize)| !change.local && reach.fixed.contains_key(&at.0);
        if let Some(at) = change.places.iter().find(kept) {
            let why = &reach.fixed[&at.0];
            return Err(format!(
                "`{old}` is used at {}, which {why}",
                self.shown(at)
            ));
        }
        self.try_out(&files, &change)?;
        Ok(listed(change.places))
    }

    fn unclear(&self, name: &str, first: &(PathBuf, usize, usize), count: usize) -> String {
        let more = match count {
            1 => String::new(),
            n => format!(", nor {} more", n - 1),
        };
        let lost = self
            .lost_import(&first.0)
            .map_or(String::new(), |lost| format!(": `{lost}` is not found"));
        let at = self.shown(first);
        format!("cannot tell whether `{name}` at {at} is the same{more}{lost}")
    }

    /// Refuses when a file may use one of the names where it cannot be seen:
    /// behind a bracket too many, or in a comment that was never closed.
    fn check_whole(
        &self,
        files: &[PathBuf],
        targets: &[Target],
        change: &Change<'_>,
    ) -> Result<(), String> {
        let own: BTreeSet<&PathBuf> = targets.iter().map(|t| &t.path).collect();
        let files: Vec<&PathBuf> = match change.local {
            true => own.iter().copied().collect(),
            false => files.iter().collect(),
        };
        for path in files {
            for name in [change.old, change.new] {
                if !self.mentions(path, name) {
                    continue;
                }
                let Some(file) = self.file(path) else {
                    continue;
                };
                let half = unfinished(&file.source);
                let swallowed = |u: &&Unfinished| {
                    matches!(u.what, Half::Comment | Half::Text)
                        && has_word(file.text(&u.span), name)
                };
                let bracket = |u: &&Unfinished| matches!(u.what, Half::Open | Half::Close);
                let named = || {
                    file.decls.iter().any(|d| d.name == name)
                        || file.uses.iter().any(|u| file.text(&u.span) == name)
                };
                let found = half.iter().find(swallowed).or_else(|| {
                    let unpaired = half.iter().find(bracket)?;
                    // A comment that goes on to the end has taken the partner.
                    let cause = half.first().unwrap_or(unpaired);
                    (named() && (change.local || self.may_see(path, &own))).then_some(cause)
                });
                if let Some(found) = found {
                    return Err(self.half_written(name, path, &file, found));
                }
            }
        }
        Ok(())
    }

    fn half_written(&self, name: &str, path: &Path, file: &FileNames, at: &Unfinished) -> String {
        let bracket = file.text(&at.span);
        let (what, how) = match at.what {
            Half::Comment => ("comment".to_owned(), "is not closed"),
            Half::Text => ("text".to_owned(), "is not closed"),
            Half::Open => (format!("`{bracket}`"), "is not closed"),
            Half::Close => (format!("`{bracket}`"), "closes nothing"),
        };
        let line = line_of(&file.source, at.span.start);
        let file = file_name(path);
        format!("`{name}` may be used in {file}, where the {what} at line {line} {how}")
    }

    /// Refuses the names that the language keeps for itself where `target` is
    /// declared.
    fn check_language(&self, files: &[PathBuf], target: &Target, new: &str) -> Result<(), String> {
        let Some(file) = self.file(&target.path) else {
            return Ok(());
        };
        let decl = &file.decls[target.decl];
        let method = is_method(&file, decl);
        let reserved = match decl.kind {
            DeclKind::Field | DeclKind::Variant => false,
            DeclKind::TypeParameter => true,
            kind => !kind.is_local() && !method,
        };
        let module = decl.kind == DeclKind::Module;
        if reserved && (COMPILER_NAMES.contains(&new) || in_prelude(new).is_some())
            || module && new == "std"
        {
            return Err(format!("`{new}` belongs to the language"));
        }
        let entry = decl.kind == DeclKind::Function && matches!(new, "main" | "failsafe");
        if entry && (decl.scope != 0 || self.importers(files, &target.path).len() > 1) {
            let what = match new {
                "main" => "starts with",
                _ => "ends with after an error",
            };
            return Err(format!(
                "`{new}` is the function a program {what}, at the top of its first file"
            ));
        }
        Ok(())
    }

    /// Reads the files as they would be, and refuses the new name when another
    /// declaration has it already or when a name would mean something else.
    fn try_out(&self, files: &[PathBuf], change: &Change<'_>) -> Result<(), String> {
        let mut changed = BTreeMap::new();
        let mut edits: BTreeMap<&PathBuf, Vec<Span>> = BTreeMap::new();
        for (path, start, end) in &change.places {
            edits.entry(path).or_default().push(*start..*end);
        }
        for (path, spans) in edits {
            let Some(file) = self.file(path) else {
                continue;
            };
            let mut text = String::with_capacity(file.source.len());
            let mut done = 0;
            for span in spans {
                text.push_str(&file.source[done..span.start]);
                text.push_str(change.new);
                done = span.end;
            }
            text.push_str(&file.source[done..]);
            changed.insert(path.clone(), Arc::new(FileNames::read(text)));
        }
        let tried = Tried {
            files: self.files,
            changed,
        };
        let after = Project::new(&tried);
        for target in &change.targets {
            if let Some(other) = after.rival(files, target, &change.targets) {
                return Err(self.not_free(change.new, &other));
            }
        }
        for path in tried.changed.keys() {
            self.check_lists(&after, path, change)?;
        }
        let own: BTreeSet<&PathBuf> = change.targets.iter().map(|t| &t.path).collect();
        for path in files {
            let concerns = match change.local {
                true => own.contains(path),
                false => self.mentions(path, change.old) || self.mentions(path, change.new),
            };
            if concerns {
                self.check_meanings(&after, path, &own, change)?;
            }
        }
        Ok(())
    }

    /// A parameter hides a type or a constant of its name in the whole list,
    /// where only types and constants can be meant. The compiler knows its own
    /// types before it looks for a declaration.
    fn check_lists(
        &self,
        after: &Project<'_>,
        path: &Path,
        change: &Change<'_>,
    ) -> Result<(), String> {
        if COMPILER_NAMES.contains(&change.new) {
            return Ok(());
        }
        let Some((was, file)) = self.file(path).zip(after.file(path)) else {
            return Ok(());
        };
        for &i in file.named(change.new) {
            let decl = &file.decls[i];
            let list = file.scopes[decl.scope]
                .owner
                .and_then(|f| file.decls[f].params.clone())
                .filter(|list| {
                    decl.kind == DeclKind::Parameter && list.contains(&decl.name_span.start)
                });
            let Some(list) = list else { continue };
            let in_type = |u: &Use| {
                u.role == Role::Type
                    && list.contains(&u.span.start)
                    && file.text(&u.span) == change.new
            };
            let Some(used) = file.uses.iter().position(in_type) else {
                continue;
            };
            if change.targets.contains(&Target::new(path, i)) {
                let span = &was.uses[used].span;
                return Err(self.means_something(change.new, path, span));
            }
            if was.text(&was.uses[used].span) == change.old {
                return Err(self.not_free(change.new, &Target::new(path, i)));
            }
        }
        Ok(())
    }

    /// Every use of the old and of the new name in one file has to mean what it
    /// meant, or to have been renamed with what it means.
    fn check_meanings(
        &self,
        after: &Project<'_>,
        path: &PathBuf,
        own: &BTreeSet<&PathBuf>,
        change: &Change<'_>,
    ) -> Result<(), String> {
        let (old, new) = (change.old, change.new);
        let Some((was, now)) = self.file(path).zip(after.file(path)) else {
            return Ok(());
        };
        if was.uses.len() != now.uses.len() || was.decls.len() != now.decls.len() {
            let file = file_name(path);
            return Err(format!(
                "{file} would be read differently with `{new}` in it"
            ));
        }
        // What is reached through a value whose type is not known.
        let by_dot = change.targets.iter().any(|t| {
            matches!(
                self.kind(t),
                Some(
                    DeclKind::Function | DeclKind::Field | DeclKind::Variant | DeclKind::AssocType
                )
            )
        });
        for (i, used) in was.uses.iter().enumerate() {
            let name = was.text(&used.span);
            if name != old && name != new {
                continue;
            }
            let (meant, means) = (self.meaning(path, &was, i), after.meaning(path, &now, i));
            if meant == means {
                let hidden = match used.role {
                    Role::Member | Role::FieldOf(_) => by_dot,
                    Role::Unclear | Role::Pattern(_) => true,
                    _ => false,
                };
                if name == new
                    && meant == Meaning::Unknown
                    && hidden
                    && (change.local || self.may_see(path, own))
                {
                    let at = (path.clone(), used.span.start, used.span.end);
                    return Err(format!(
                        "cannot tell what `{new}` at {} is",
                        self.shown(&at)
                    ));
                }
                continue;
            }
            let renamed = change
                .places
                .contains(&(path.clone(), used.span.start, used.span.end));
            let meant = meant.targets();
            let other = means
                .clone()
                .targets()
                .into_iter()
                .find(|t| !meant.contains(t));
            return Err(match other.filter(|_| renamed) {
                Some(other) => self.not_free(new, &other),
                None if renamed && means == Meaning::BuiltIn => {
                    format!("`{new}` belongs to the language")
                }
                None => self.means_something(name, path, &used.span),
            });
        }
        Ok(())
    }

    fn means_something(&self, name: &str, path: &Path, span: &Span) -> String {
        let at = self.shown(&(path.to_path_buf(), span.start, span.end));
        format!("`{name}` already means something else at {at}")
    }

    /// Why a name is not free. The declaration that has it keeps its line when
    /// other names of its file change, so it is looked up in the present file.
    fn not_free(&self, name: &str, other: &Target) -> String {
        match self.declared_at(other) {
            _ if other.is_prelude() => format!("`{name}` belongs to the language"),
            Some(at) => format!("`{name}` is already declared at {}", self.shown(&at)),
            None => format!("`{name}` is already declared"),
        }
    }

    /// `parser.npk:12`
    fn shown(&self, (path, start, _): &(PathBuf, usize, usize)) -> String {
        let line = self
            .file(path)
            .map_or(1, |file| line_of(&file.source, *start));
        format!("{}:{line}", file_name(path))
    }
}

fn line_of(source: &str, offset: usize) -> usize {
    let before = source.as_bytes().iter().take(offset);
    1 + before.filter(|b| **b == b'\n').count()
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Whether `name` stands in a text as a word of its own.
fn has_word(text: &str, name: &str) -> bool {
    let of_word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name).any(|(at, _)| {
        !text[..at].ends_with(of_word) && !text[at + name.len()..].starts_with(of_word)
    })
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
