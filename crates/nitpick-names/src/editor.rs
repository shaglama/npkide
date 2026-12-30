//! What an editor asks about names, for the language server and the workbench
//! alike.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use nitpick_syntax::{in_prose, LineIndex, SyntaxKind, KEYWORDS};
use serde::Serialize;

use crate::file::{Decl, DeclKind, FileNames, Role, Source, Span, Taken};
use crate::move_file::{plan_file_moves, FileEdit};
use crate::project::{normalise, Files, Meaning, Project, Target};
use crate::rename::{Place, Reach};
use crate::store::{passed_over, OpenFiles, Store, Symbol, View};

/// Answers questions about the files under some folders and what is open.
#[derive(Debug, Clone, Copy)]
pub struct Editor<'a> {
    view: View<'a>,
    /// The folders of the user's work. Only files below them are changed.
    folders: &'a [PathBuf],
}

/// What a name is, for the picture or the colour an editor gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Module,
    Function,
    Method,
    Struct,
    Enum,
    Variant,
    Trait,
    Impl,
    Error,
    Rules,
    Unit,
    Macro,
    /// An associated type, or one of the language.
    Type,
    TypeParameter,
    Field,
    /// A `fixed` binding.
    Constant,
    Variable,
    Parameter,
    Label,
    Keyword,
    File,
    Folder,
}

impl Kind {
    pub(crate) fn of(file: &FileNames, decl: &Decl) -> Self {
        let in_type = || {
            decl.parent.is_some_and(|p| {
                matches!(
                    file.decls[p].kind,
                    DeclKind::Trait | DeclKind::Impl | DeclKind::Struct
                )
            })
        };
        let fixed = || {
            let before = decl.header.start..decl.name_span.start;
            file.text(&before)
                .split_whitespace()
                .any(|word| word == "fixed")
        };
        match decl.kind {
            DeclKind::Module => Self::Module,
            DeclKind::Function if in_type() => Self::Method,
            DeclKind::Function => Self::Function,
            DeclKind::Struct => Self::Struct,
            DeclKind::Enum => Self::Enum,
            DeclKind::Variant => Self::Variant,
            DeclKind::Trait => Self::Trait,
            DeclKind::Impl | DeclKind::Extern => Self::Impl,
            DeclKind::Error => Self::Error,
            DeclKind::Rules => Self::Rules,
            DeclKind::Unit => Self::Unit,
            DeclKind::Macro => Self::Macro,
            DeclKind::AssocType => Self::Type,
            DeclKind::TypeParameter => Self::TypeParameter,
            DeclKind::Field => Self::Field,
            DeclKind::Global | DeclKind::Local if fixed() => Self::Constant,
            DeclKind::Global | DeclKind::Local => Self::Variable,
            DeclKind::Parameter => Self::Parameter,
            DeclKind::Label => Self::Label,
        }
    }
}

/// One entry of a file's outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// `int32(int32:value)` of a function, `int32` of a field.
    pub detail: String,
    pub kind: Kind,
    pub span: Span,
    pub name_span: Span,
    pub children: Vec<Entry>,
}

/// A declaration somewhere in the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    pub kind: Kind,
    /// The type, `impl` or inline module it is written in.
    pub container: Option<String>,
    pub place: Place,
}

/// Something that can be written at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub label: String,
    pub kind: Kind,
    pub detail: String,
    pub comment: Option<String>,
    /// What is written, when that is not the label.
    pub insert: Option<String>,
    /// Lower comes first: what is nearest to the cursor.
    pub rank: u8,
    /// The import the name needs first: where it is written, and its text.
    pub import: Option<(usize, String)>,
}

impl Candidate {
    fn plain(label: &str, kind: Kind, detail: &str, rank: u8) -> Self {
        Self {
            label: label.to_owned(),
            kind,
            detail: detail.to_owned(),
            comment: None,
            insert: None,
            rank,
            import: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completion {
    pub candidates: Vec<Candidate>,
    /// More may be found when more of the word is typed.
    pub incomplete: bool,
    /// The part of the word that is there already.
    pub typed: Span,
}

/// How the function whose arguments are being written is called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub label: String,
    /// The bytes of `label` that each parameter takes.
    pub parameters: Vec<Span>,
    pub active: usize,
    pub comment: Option<String>,
}

/// What is known about a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Description {
    pub code: String,
    /// Where it is declared, when `code` does not say it.
    pub note: Option<String>,
    pub comment: Option<String>,
    pub span: Span,
    /// Whether this is the `main` or the `failsafe` of a program, which the
    /// language itself calls. The reference then has something to say too.
    pub entry: bool,
}

impl Description {
    /// The text an editor shows beside the pointer, with what the reference
    /// says about the name below it.
    pub fn markdown(&self, reference: Option<&str>) -> String {
        let code = format!("```nitpick\n{}\n```", self.code);
        let prose = [&self.note, &self.comment].into_iter().flatten();
        let mut parts: Vec<String> = [code]
            .into_iter()
            .chain(prose.map(|t| as_prose(t)))
            .collect();
        if let Some(reference) = reference {
            parts.extend(["---".to_owned(), reference.to_owned()]);
        }
        parts.join("\n\n")
    }
}

/// Markdown takes `Box<T>` for a tag and leaves out the `<T>`.
fn as_prose(text: &str) -> String {
    let mut in_code = false;
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        in_code ^= c == '`';
        if c == '<' && !in_code {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A name in a file with what it is, for colouring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coloured {
    pub span: Span,
    pub kind: Kind,
    /// This is where it is declared.
    pub declared: bool,
    /// The language has it; no file declares it.
    pub language: bool,
}

/// The compiler's own `#name` forms.
const HASH_BUILT_INS: &[(&str, &str, &str)] = &[
    (
        "size_of",
        "#size_of<T>() -> int64",
        "The size in bytes of the type `T`, known when the program is compiled.",
    ),
    (
        "ptr_add",
        "#ptr_add<T>(ptr, offset) -> wild T->",
        "Pointer arithmetic. `offset` counts elements of `T`, not bytes.",
    ),
    (
        "wild_ptr",
        "#wild_ptr<T>(addr) -> wild T->",
        "Makes a pointer from an integer address. Legal only in `wild` context.",
    ),
    (
        "wild_slice",
        "#wild_slice<T>(ptr, len) -> T[]",
        "Makes a slice from a raw pointer and an element count.",
    ),
    (
        "sqrt",
        "#sqrt(x)",
        "The square root of a `flt32` or `flt64`, by the machine's instruction.",
    ),
    (
        "unreachable",
        "#unreachable()",
        "Marks a point the program never reaches. It traps with `Unreachable`.",
    ),
];

/// How many names that need an import first are offered at once.
const MAX_TO_IMPORT: usize = 50;

/// In a file with more names than this, what stands behind a dot is coloured
/// by how it is written, not by looking up its type.
const MAX_LOOKED_UP: usize = 20_000;

/// Why an editor could spoil a file that it has yet to open by changing it.
/// `before` is the text up to the last change.
fn hard_to_edit(path: &Path, before: &str) -> Option<&'static str> {
    // Such a file is read with stand-ins for the bytes that are no text, and
    // writing it back would keep the stand-ins.
    if std::fs::read(path).is_ok_and(|bytes| String::from_utf8(bytes).is_err()) {
        return Some(", which is not UTF-8 text");
    }
    let (bytes, mut returns) = (before.as_bytes(), before.match_indices('\r'));
    returns
        .any(|(at, _)| bytes.get(at + 1) != Some(&b'\n'))
        .then_some(
            " behind a carriage return that ends no line, and not every editor counts the \
             lines after it alike; take it out first",
        )
}

impl<'a> Editor<'a> {
    pub fn new(store: &'a Store, open: &'a OpenFiles, folders: &'a [PathBuf]) -> Self {
        Self {
            view: View { store, open },
            folders,
        }
    }

    pub(crate) fn view(&self) -> &View<'a> {
        &self.view
    }

    /// Whether the file at `from` imports the one at `path`, also through
    /// others.
    pub fn imports(&self, from: &Path, path: &Path) -> bool {
        let mut seen = HashSet::from([from.to_path_buf()]);
        let mut next = vec![from.to_path_buf()];
        while let Some(at) = next.pop() {
            for import in self.view.imports(&at).iter().flat_map(|i| i.iter()) {
                if import == path {
                    return true;
                }
                if seen.insert(import.clone()) {
                    next.push(import.clone());
                }
            }
        }
        false
    }

    /// The files whose names can be asked for, and whether some were left out:
    /// those below the open folders, those open in the editor, and everything
    /// that one of these imports. Not all of them may be changed.
    fn reach(&self, path: &Path, refresh: bool) -> (Reach, Option<String>) {
        let listing = self.view.store.list_files(self.folders, refresh);
        let mut unreadable = listing.unreadable.clone();
        let mut reach: Reach = listing.files.iter().collect();
        let mut more: Vec<PathBuf> = vec![path.to_path_buf()];
        more.extend(self.view.open.paths().cloned());
        let mut seen: HashSet<PathBuf> = listing.files.iter().chain(&more).cloned().collect();
        let mut next: Vec<PathBuf> = seen.iter().cloned().collect();
        while let Some(at) = next.pop() {
            let Some(imports) = self.view.imports(&at) else {
                unreadable.get_or_insert(at);
                continue;
            };
            for import in imports.iter() {
                if !seen.contains(import) && self.view.exists(import) {
                    seen.insert(import.clone());
                    next.push(import.clone());
                    more.push(import.clone());
                }
            }
        }
        let mut linked: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
        for file in more {
            if reach.own.contains(&file) {
                continue;
            }
            match self.kept_apart(&file, &mut linked) {
                Some(why) => reach.fixed.insert(file, why),
                None => {
                    reach.own.insert(file);
                    continue;
                }
            };
        }
        // What is written to a file is there by each of its paths, but only
        // one of them is a name's own.
        for (real, link) in linked {
            if reach.own.remove(&real) {
                let why = format!("is also read as `{}`, through a link", self.short(&link));
                reach.fixed.insert(real, why);
            }
        }
        let reason = if listing.incomplete {
            Some(
                "there are too many below the open folder; open the project's own folder"
                    .to_owned(),
            )
        } else {
            unreadable.map(|p| format!("{} could not be read", self.short(&p)))
        };
        (reach, reason)
    }

    /// Why a file that is not among those below the open folders must not be
    /// changed. A link is noted with the file it leads to.
    fn kept_apart(&self, file: &Path, linked: &mut BTreeMap<PathBuf, PathBuf>) -> Option<String> {
        let outside = || Some("lies outside the open folders".to_owned());
        let Some(folder) = self.folders.iter().find(|f| file.starts_with(f)) else {
            return outside();
        };
        let below = file.strip_prefix(folder).unwrap_or(file);
        let mut at = folder.clone();
        for part in below.parent().into_iter().flat_map(Path::components) {
            if let Some(why) = passed_over(&at, &part.as_os_str().to_string_lossy()) {
                return Some(why);
            }
            at.push(part);
        }
        // What is typed and was never saved has no other path.
        let real = std::fs::canonicalize(file).ok()?;
        for folder in self.folders {
            let Ok(top) = std::fs::canonicalize(folder) else {
                continue;
            };
            if let Ok(below) = real.strip_prefix(&top) {
                let target = folder.join(below);
                if target == file {
                    return None;
                }
                let why = format!("is a link to `{}`", self.short(&target));
                linked.insert(target, file.to_path_buf());
                return Some(why);
            }
        }
        outside()
    }

    /// A path from the open folder on, as it is shown.
    fn short(&self, path: &Path) -> String {
        let below = self.folders.iter().find_map(|f| path.strip_prefix(f).ok());
        below.unwrap_or(path).display().to_string()
    }

    fn is_ours(&self, path: &Path) -> bool {
        self.folders.iter().any(|folder| path.starts_with(folder))
    }

    /// Hands the text of a file to `read`: what is typed, or what is on disk.
    pub fn with_text<T>(&self, path: &Path, read: impl FnOnce(&str) -> T) -> Option<T> {
        self.view.with_text(path, read)
    }

    /// Reads something at every place, with the text of its file at hand. The
    /// lines of a file are counted once for all the places in it. There is
    /// nothing for a place whose file cannot be read any more.
    pub fn at_each<T>(
        &self,
        places: &[Place],
        read: impl Fn(&str, &LineIndex<'_>, &Span) -> T,
    ) -> Vec<Option<T>> {
        let mut order: Vec<usize> = (0..places.len()).collect();
        order.sort_by_key(|&i| &places[i].path);
        let mut found: Vec<Option<T>> = places.iter().map(|_| None).collect();
        for in_file in order.chunk_by(|&a, &b| places[a].path == places[b].path) {
            self.with_text(&places[in_file[0]].path, |text| {
                let lines = LineIndex::new(text);
                for &i in in_file {
                    found[i] = Some(read(text, &lines, &places[i].span));
                }
            });
        }
        found
    }

    /// What each file of the project declares.
    fn symbols(&self) -> Vec<(PathBuf, std::sync::Arc<Vec<Symbol>>)> {
        let listing = self.view.store.list(self.folders);
        self.view.store.read_symbols(&listing.files);
        let files: BTreeSet<&PathBuf> =
            listing.files.iter().chain(self.view.open.paths()).collect();
        files
            .into_iter()
            .filter_map(|path| Some((path.clone(), self.view.symbols(path)?)))
            .collect()
    }

    /// Where what is named at `offset` is declared. An empty span is the
    /// start of a file.
    pub fn definition(&self, path: &Path, offset: usize) -> Vec<Place> {
        let project = Project::new(&self.view);
        let start_of = |path: PathBuf| Place { path, span: 0..0 };
        if let Some(file) = project.file_at(path, offset) {
            return vec![start_of(file)];
        }
        match meant(&project, path, offset) {
            Meaning::Known(targets) => targets
                .iter()
                .filter(|t| !t.is_prelude())
                .filter_map(|t| {
                    if let Some(file) = project.file_of_module(t) {
                        return Some(start_of(file));
                    }
                    let file = project.file(&t.path)?;
                    Some(Place {
                        path: t.path.clone(),
                        span: file.decls.get(t.decl)?.name_span.clone(),
                    })
                })
                .collect(),
            Meaning::File(file) => vec![start_of(file)],
            Meaning::BuiltIn => Vec::new(),
            Meaning::Unknown => self
                .not_imported(&project, path, offset)
                .into_iter()
                .map(|(path, symbol)| Place {
                    path,
                    span: symbol.span,
                })
                .collect(),
        }
    }

    /// The declarations of the project that the name at `offset` could mean if
    /// their files were imported.
    fn not_imported(
        &self,
        project: &Project<'_>,
        path: &Path,
        offset: usize,
    ) -> Vec<(PathBuf, Symbol)> {
        let named = project.file(path).and_then(|file| {
            let used = &file.uses[file.use_at(offset)?];
            let alone = matches!(
                used.role,
                Role::Plain | Role::Type | Role::Struct | Role::Pattern(_)
            );
            alone.then(|| file.text(&used.span).to_owned())
        });
        let Some(name) = named else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for (other, symbols) in self.symbols() {
            let wanted = symbols
                .iter()
                .filter(|s| other != path && s.name == name && can_be_imported(s));
            found.extend(wanted.map(|s| (other.clone(), s.clone())));
        }
        found
    }

    /// Every place that names what is named at `offset`.
    pub fn references(&self, path: &Path, offset: usize, declarations: bool) -> Vec<Place> {
        let project = Project::new(&self.view);
        let targets = project.meaning_at(path, offset).targets();
        let (reach, _) = self.reach(path, false);
        project.references(&reach.all(), &targets, declarations)
    }

    /// The places of a file that name what is named at `offset`, and whether
    /// each gives it a value.
    pub fn highlights(&self, path: &Path, offset: usize) -> Vec<(Span, bool)> {
        let project = Project::new(&self.view);
        let targets = project.meaning_at(path, offset).targets();
        let files = [path.to_path_buf()];
        let Some(file) = project.file(path) else {
            return Vec::new();
        };
        project
            .references(&files, &targets, true)
            .into_iter()
            .filter(|place| place.path == path)
            .map(|place| {
                let written = file.is_written(&place.span);
                (place.span, written)
            })
            .collect()
    }

    /// The name a rename at `offset` would change, or why there can be none.
    pub fn rename_span(&self, path: &Path, offset: usize) -> Result<Span, String> {
        let project = Project::new(&self.view);
        let (reach, _) = self.reach(path, false);
        project.renamable(&reach, path, offset)?;
        project
            .file(path)
            .and_then(|f| f.name_at(offset))
            .ok_or_else(|| "no name stands here".to_owned())
    }

    /// The places to change so that what is named at `offset` is called `new`,
    /// or why it cannot be.
    pub fn rename(&self, path: &Path, offset: usize, new: &str) -> Result<Vec<Place>, String> {
        self.rename_files(path, offset, new, |_, _, places| places.to_vec())
            .map(|files| files.into_iter().flatten().collect())
    }

    /// Build each file's edits against the exact text used to resolve names.
    /// Reading again for line offsets could pair old spans with newer text.
    pub fn rename_files<T>(
        &self,
        path: &Path,
        offset: usize,
        new: &str,
        edits: impl Fn(&Path, &str, &[Place]) -> T,
    ) -> Result<Vec<T>, String> {
        let project = Project::new(&self.view);
        let (reach, incomplete) = self.reach(path, true);
        if let Some(why) = incomplete {
            let (targets, old) = project.renamable(&reach, path, offset)?;
            let local = targets.iter().all(|t| {
                let file = project.file(&t.path);
                file.is_some_and(|f| f.decls[t.decl].kind.is_local())
            });
            if !local {
                return Err(format!(
                    "`{old}` may be used in files that were not read, because {why}"
                ));
            }
        }
        let places = project.rename(&reach, path, offset, new)?;
        let mut files = Vec::new();
        for in_file in places.chunk_by(|a, b| a.path == b.path) {
            let (Place { path, span }, last) = (&in_file[0], &in_file[in_file.len() - 1].span);
            let file = project
                .file(path)
                .ok_or_else(|| format!("{} could not be read", self.short(path)))?;
            let text = &file.source;
            if self.view.open.text(path).is_none() {
                if let Some(why) = hard_to_edit(path, &text[..last.start]) {
                    return Err(format!(
                        "`{}` is used in {}{why}",
                        &text[span.clone()],
                        self.short(path)
                    ));
                }
            }
            files.push(edits(path, text, in_file));
        }
        Ok(files)
    }

    /// Plans `mod:` header and `use`/`mod:` import updates across the open
    /// folders for a batch of `.npk` path moves (`old_path -> new_path`).
    pub fn plan_file_moves(
        &self,
        moved: &BTreeMap<PathBuf, PathBuf>,
    ) -> BTreeMap<PathBuf, Vec<FileEdit>> {
        let listing = self.view.store.list(self.folders);
        let mut files = listing.files.clone();
        files.extend(self.view.open.paths().cloned());
        plan_file_moves(&self.view, &files, moved)
    }

    /// The declarations of a file, each with what is written inside it.
    pub fn outline(&self, path: &Path) -> Vec<Entry> {
        self.view.file(path).map_or_else(Vec::new, |f| outline(&f))
    }

    /// The declarations of the project whose name is like `query`, the best
    /// first.
    pub fn find(&self, query: &str, limit: usize) -> Vec<Found> {
        let mut found: Vec<(usize, Found)> = Vec::new();
        for (path, symbols) in self.symbols() {
            for symbol in symbols.iter() {
                // Fields are too many to look through, and each is found by
                // its struct.
                if matches!(symbol.kind, Kind::Field | Kind::Type) {
                    continue;
                }
                if let Some(rank) = likeness(query, &symbol.name) {
                    let one = Found {
                        name: symbol.name.clone(),
                        kind: symbol.kind,
                        container: symbol.container.clone(),
                        place: Place {
                            path: path.clone(),
                            span: symbol.span.clone(),
                        },
                    };
                    found.push((rank, one));
                }
            }
        }
        // The files are in order already, and a file's names in theirs.
        found.sort_by_key(|(rank, f)| (*rank, f.name.len()));
        found.truncate(limit);
        found.into_iter().map(|(_, f)| f).collect()
    }

    /// What can be written at `offset` that fits the letters typed so far.
    pub fn complete(&self, path: &Path, offset: usize) -> Completion {
        let mut done = self.can_follow(path, offset);
        self.view.with_text(path, |source| {
            let typed = source.get(done.typed.clone()).unwrap_or_default();
            done.candidates.retain(|c| abbreviates(typed, &c.label));
        });
        done
    }

    /// The same for an editor that asks by itself because `trigger` was typed.
    /// A slash or a quote is a reason to offer something in the path of an
    /// import; anywhere else it is a division, a comment or a string.
    pub fn complete_after(&self, path: &Path, offset: usize, trigger: &str) -> Completion {
        let importing = |source: &str| {
            source.is_char_boundary(offset) && imported_path(source, offset).is_some()
        };
        if matches!(trigger, "/" | "\"") && self.view.with_text(path, importing) != Some(true) {
            return Completion::default();
        }
        self.complete(path, offset)
    }

    fn can_follow(&self, path: &Path, offset: usize) -> Completion {
        let project = Project::new(&self.view);
        let Some(file) = project.file(path) else {
            return Completion::default();
        };
        let source = file.source.as_str();
        if !source.is_char_boundary(offset) {
            return Completion::default();
        }
        if let Some(quoted) = imported_path(source, offset) {
            return self.files_to_import(path, &source[quoted], offset);
        }
        let start = word_start(source, offset);
        let typed = &source[start..offset];
        let mut done = Completion {
            typed: start..offset,
            ..Completion::default()
        };
        if typed.starts_with(|c: char| c.is_ascii_digit()) || in_prose(source, offset) {
            return done;
        }
        let told = |target: &Target, rank: u8| candidate(&project, target, rank);
        let before = source[..start].trim_end();
        if before.ends_with('.') && !before.ends_with("..") {
            done.candidates = after_a_dot(&project, path, start, before);
            return done;
        }
        if source[..start].ends_with('#') {
            let own = (0..file.decls.len()).filter(|&i| file.decls[i].kind == DeclKind::Macro);
            let own = own.filter_map(|i| told(&Target::new(path, i), 0));
            let language = HASH_BUILT_INS
                .iter()
                .map(|(name, code, comment)| Candidate {
                    comment: Some((*comment).to_owned()),
                    ..Candidate::plain(name, Kind::Macro, code, 1)
                });
            done.candidates = own.chain(language).collect();
            return done;
        }
        if matches!(last_word(before), "break" | "continue" | "fall") {
            let labels = file.labels_at(start).into_iter();
            done.candidates = labels
                .filter_map(|i| told(&Target::new(path, i), 0))
                .collect();
            return done;
        }
        if let Some(fields) = project.fields_at(path, start) {
            let fields = fields.iter().filter_map(|t| told(t, 0));
            done.candidates = fields
                .map(|field| Candidate {
                    insert: Some(format!("{}: ", field.label)),
                    ..field
                })
                .collect();
            return done;
        }
        if names_something_new(&project, path, &file, start) {
            return done;
        }

        let mut seen: BTreeSet<String> = BTreeSet::new();
        for target in project.picked_at(path, start) {
            done.candidates.extend(told(&target, 0));
        }
        seen.extend(done.candidates.iter().map(|c| c.label.clone()));
        for target in project.visible_at(path, offset) {
            let rank = match project.file(&target.path) {
                _ if target.is_prelude() => 4,
                Some(of) if of.decls[target.decl].kind.is_local() => 1,
                _ if target.path == path => 2,
                _ => 3,
            };
            done.candidates
                .extend(told(&target, rank).filter(|c| seen.insert(c.label.clone())));
        }
        let keywords = KEYWORDS.iter().filter(|word| !seen.contains(**word));
        done.candidates
            .extend(keywords.map(|word| Candidate::plain(word, Kind::Keyword, "", 5)));
        // What needs an import first is looked for once the word says
        // something.
        if typed.len() < 3 {
            done.incomplete = true;
        } else {
            let more = self.needing_import(&project, path, &file, start..offset, &seen);
            done.incomplete = more.len() >= MAX_TO_IMPORT;
            done.candidates.extend(more);
        }
        done
    }

    /// The project's declarations that start with what is typed and are not
    /// known in this file, each with the import that makes them known.
    fn needing_import(
        &self,
        project: &Project<'_>,
        path: &Path,
        file: &FileNames,
        typed: Span,
        seen: &BTreeSet<String>,
    ) -> Vec<Candidate> {
        // An inline module has imports of its own; the file's do not count.
        if file.module_at(typed.start) != 0 {
            return Vec::new();
        }
        let typed = file.text(&typed).to_lowercase();
        let mut found = Vec::new();
        for (other, symbols) in self.symbols() {
            let wanted = symbols.iter().filter(|s| {
                can_be_imported(s)
                    && s.name.to_lowercase().starts_with(&typed)
                    && !seen.contains(&s.name)
            });
            for symbol in wanted.filter(|_| other != path) {
                found.push((written_path(path, &other), other.clone(), symbol.clone()));
            }
        }
        // The nearest file first: the one with the fewest steps to it.
        found.sort_by_key(|(written, _, symbol)| {
            let steps = written
                .as_ref()
                .map_or(usize::MAX, |w| w.matches('/').count());
            (steps, symbol.name.clone())
        });
        found.truncate(MAX_TO_IMPORT);
        found
            .into_iter()
            .filter_map(|(written, other, symbol)| {
                let written = written?;
                let known = candidate(project, &Target::new(&other, symbol.decl), 6)?;
                let mut insert = None;
                let there = match import_of(project, path, file, &other) {
                    Some((_, Taken::Whole(alias))) => {
                        insert = Some(format!("{}.{}", file.decls[*alias].name, symbol.name));
                        None
                    }
                    Some((span, Taken::Names(_))) => file.one_more_in(span, &symbol.name),
                    _ => None,
                };
                let import = there.or_else(|| {
                    insert
                        .is_none()
                        .then(|| new_import(file, &written, &symbol.name))
                });
                Some(Candidate {
                    detail: format!("{}  ({written})", known.detail),
                    insert,
                    import,
                    ..known
                })
            })
            .collect()
    }

    /// The files and folders that can go on the path being written in a `use`.
    fn files_to_import(&self, path: &Path, written: &str, offset: usize) -> Completion {
        let (folder, typed) = written.rsplit_once('/').unwrap_or(("", written));
        let mut done = Completion {
            typed: offset - typed.len()..offset,
            ..Completion::default()
        };
        if folder.is_empty() {
            let starts = ["./", "../"];
            done.candidates = starts
                .map(|s| Candidate::plain(s, Kind::Folder, "", 0))
                .to_vec();
            done.typed = offset - written.len()..offset;
            return done;
        }
        let Some(own) = path.parent().filter(|p| p.is_absolute()) else {
            return done;
        };
        let folder = normalise(&own.join(folder));
        // What lies outside the project is not looked through.
        if !(self.is_ours(&folder) || folder == own) {
            return done;
        }
        let Ok(entries) = std::fs::read_dir(&folder) else {
            return done;
        };
        for entry in entries.flatten().take(5_000) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_folder = entry.path().is_dir();
            if name.starts_with('.') || entry.path() == path {
                continue;
            }
            if is_folder {
                done.candidates
                    .push(Candidate::plain(&format!("{name}/"), Kind::Folder, "", 1));
            } else if name.ends_with(".npk") {
                done.candidates
                    .push(Candidate::plain(&name, Kind::File, "", 0));
            }
        }
        done.candidates
            .sort_by(|a, b| (a.rank, &a.label).cmp(&(b.rank, &b.label)));
        done
    }

    /// How the function around `offset` is called, and which of its arguments
    /// is being written.
    pub fn signature(&self, path: &Path, offset: usize) -> Option<Signature> {
        let project = Project::new(&self.view);
        let call = project.call_at(path, offset)?;
        let file = project.file(&call.target.path)?;
        let decl = file.decls.get(call.target.decl)?;
        let params = decl.params.clone()?;
        let head = file.text(&(decl.header.start..params.start));
        let mut label = one_line(head);
        // `= int32(…)`, and `macro:twice = (…)`.
        label.push_str(if head.ends_with(char::is_whitespace) {
            " ("
        } else {
            "("
        });
        let mut parameters = Vec::new();
        for part in file.arguments(&params) {
            if !parameters.is_empty() {
                label.push_str(", ");
            }
            let start = label.len();
            label.push_str(&one_line(file.text(&part)));
            parameters.push(start..label.len());
        }
        label.push(')');
        let behind = one_line(file.text(&(params.end..decl.header.end)));
        if !behind.is_empty() {
            label.push(' ');
            label.push_str(&shortened(&behind, 120));
        }
        Some(Signature {
            label,
            parameters,
            active: call.argument + usize::from(call.has_receiver),
            comment: comment(&file, call.target.decl),
        })
    }

    /// What the name at `offset` is.
    pub fn describe(&self, path: &Path, offset: usize) -> Option<Description> {
        let project = Project::new(&self.view);
        let file = project.file(path)?;
        let span = file.name_at(offset)?;
        let described = |target: &Target| {
            let of = project.file(&target.path)?;
            let decl = of.decls.get(target.decl)?;
            let owner = decl.parent.and_then(|p| of.decls.get(p));
            let part = owner.and_then(|owner| {
                let what = match (decl.kind, owner.kind) {
                    (DeclKind::Field, _) => "A field of",
                    (DeclKind::Variant, _) => "A variant of",
                    (DeclKind::AssocType, _) => "An associated type of",
                    (_, DeclKind::Module) => "In the module",
                    (_, DeclKind::Trait | DeclKind::Impl) => "A method of",
                    _ => return None,
                };
                Some(format!("{what} `{}`", owner.name))
            });
            let place = if target.is_prelude() {
                Some("Part of the language".to_owned())
            } else if target.path == path {
                None
            } else {
                Some(format!("Declared in `{}`", self.shown(&target.path)))
            };
            let notes: Vec<String> = part.into_iter().chain(place).collect();
            Some(Description {
                code: of.signature(target.decl),
                note: (!notes.is_empty()).then(|| notes.join(". ") + "."),
                comment: comment(&of, target.decl),
                span: span.clone(),
                entry: decl.kind == DeclKind::Function
                    && decl.parent.is_none()
                    && matches!(decl.name.as_str(), "main" | "failsafe"),
            })
        };
        let of_language = |code: &str, comment: Option<&str>| Description {
            code: code.to_owned(),
            note: Some("Part of the language.".to_owned()),
            comment: comment.map(str::to_owned),
            span: span.clone(),
            entry: false,
        };
        match meant(&project, path, offset) {
            Meaning::Known(targets) => described(targets.first()?),
            Meaning::File(at) => Some(Description {
                code: format!("mod:{};", file.text(&span)),
                note: Some(format!("The file `{}`.", self.shown(&at))),
                comment: None,
                span: span.clone(),
                entry: false,
            }),
            Meaning::BuiltIn => {
                let name = file.text(&span);
                let used = file.use_at(offset)?;
                if file.uses[used].role == Role::Macro {
                    let (_, code, text) = HASH_BUILT_INS.iter().find(|(n, ..)| *n == name)?;
                    return Some(of_language(code, Some(text)));
                }
                let code = project.language_member(path, &file, used).unwrap_or(name);
                Some(of_language(code, None))
            }
            Meaning::Unknown => {
                let elsewhere = self.not_imported(&project, path, offset);
                let (at, symbol) = elsewhere.first()?;
                let known = described(&Target::new(at, symbol.decl))?;
                Some(Description {
                    note: known.note.map(|note| format!("Not imported here. {note}")),
                    ..known
                })
            }
        }
    }

    /// Every name of a file with what it is, in the order they are written.
    pub fn colours(&self, path: &Path) -> Vec<Coloured> {
        let project = Project::new(&self.view);
        let Some(file) = project.file(path) else {
            return Vec::new();
        };
        let declared = |span: &Span, kind| Coloured {
            span: span.clone(),
            kind,
            declared: true,
            language: false,
        };
        let header = file.header.iter();
        let mut found: Vec<Coloured> = header
            .map(|(_, name)| declared(name, Kind::Module))
            .chain(
                file.decls
                    .iter()
                    .filter(|d| !matches!(d.kind, DeclKind::Impl | DeclKind::Extern))
                    .map(|decl| declared(&decl.name_span, Kind::of(&file, decl))),
            )
            .collect();
        let many = file.uses.len() > MAX_LOOKED_UP;
        for (i, used) in file.uses.iter().enumerate() {
            let behind_dot = matches!(used.role, Role::Member | Role::FieldOf(_));
            let meaning = match many && behind_dot {
                true => Meaning::Unknown,
                false => project.meaning(path, &file, i),
            };
            let called = || {
                let next = file.token(used.token + 1);
                matches!(next, Some((SyntaxKind::LParen, _)))
            };
            let by_look = match used.role {
                Role::Member if called() => Some(Kind::Method),
                Role::Member | Role::FieldOf(_) => Some(Kind::Field),
                Role::Macro => Some(Kind::Macro),
                Role::Label => Some(Kind::Label),
                _ => None,
            };
            let mut language = false;
            let kind = match meaning {
                Meaning::Known(targets) => targets.first().and_then(|t| {
                    language = t.is_prelude();
                    let of = project.file(&t.path)?;
                    Some(Kind::of(&of, of.decls.get(t.decl)?))
                }),
                Meaning::File(_) => Some(Kind::Module),
                Meaning::BuiltIn => {
                    language = true;
                    by_look.or(Some(Kind::Type))
                }
                Meaning::Unknown => by_look,
            };
            found.extend(kind.map(|kind| Coloured {
                span: used.span.clone(),
                kind,
                declared: false,
                language,
            }));
        }
        // `x` in `(Point { x })` is declared there and names a field.
        found.sort_by_key(|c| (c.span.start, Reverse(c.declared)));
        found.dedup_by_key(|c| c.span.start);
        found
    }

    /// A path as the user knows it: from the open folder it is in.
    fn shown(&self, path: &Path) -> String {
        let folder = self
            .folders
            .iter()
            .filter(|f| path.starts_with(f))
            .max_by_key(|f| f.components().count());
        let short = folder.and_then(|f| path.strip_prefix(f).ok());
        short.unwrap_or(path).display().to_string()
    }
}

/// What the name at `offset` means. `x` in the pattern `(Point { x })` is the
/// field here, though it is also a local of its own.
fn meant(project: &Project<'_>, path: &Path, offset: usize) -> Meaning {
    let field = project.file(path).and_then(|file| {
        let decl = file.decl_at(offset)?;
        let used = file
            .use_at(offset)
            .filter(|_| file.decls[decl].binds_field())?;
        Some(project.meaning(path, &file, used))
    });
    match field {
        Some(Meaning::Known(field)) => Meaning::Known(field),
        _ => project.meaning_at(path, offset),
    }
}

/// Whether a declaration can be named in the braces of a `use`.
fn can_be_imported(symbol: &Symbol) -> bool {
    symbol.is_pub
        && symbol.container.is_none()
        && !matches!(
            symbol.kind,
            Kind::Macro | Kind::Field | Kind::Variant | Kind::Type
        )
}

fn candidate(project: &Project<'_>, target: &Target, rank: u8) -> Option<Candidate> {
    let file = project.file(&target.path)?;
    let decl = file.decls.get(target.decl)?;
    Some(Candidate {
        label: decl.name.clone(),
        kind: Kind::of(&file, decl),
        detail: file.signature(target.decl),
        comment: comment(&file, target.decl),
        insert: None,
        rank,
        import: None,
    })
}

/// The comment above a declaration, as much of it as can be read at a glance.
fn comment(file: &FileNames, decl: usize) -> Option<String> {
    let text = file.comment_above(decl)?;
    let mut short: String = text.lines().take(16).collect::<Vec<_>>().join("\n");
    if short.len() < text.len() {
        short.push_str("\n…");
    }
    Some(shortened(&short, 1_500))
}

fn shortened(text: &str, chars: usize) -> String {
    match text.char_indices().nth(chars) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The members of what stands before the dot, or the errors of the file it
/// names.
fn after_a_dot(project: &Project<'_>, path: &Path, start: usize, before: &str) -> Vec<Candidate> {
    if let Some(members) = project.members_at(path, start) {
        let language = members.of_language.iter().map(|(name, code)| {
            let kind = match code.ends_with(')') {
                true => Kind::Method,
                false => Kind::Field,
            };
            Candidate::plain(name, kind, code, 0)
        });
        let declared = members.declared.iter();
        let declared = declared.filter_map(|t| candidate(project, t, 0));
        return language.chain(declared).collect();
    }
    let stem = last_word(before.trim_end_matches('.'));
    let Some(other) = project.file_with_module_name(path, stem) else {
        return Vec::new();
    };
    let Some(of) = project.file(&other) else {
        return Vec::new();
    };
    (0..of.decls.len())
        .filter(|&i| of.decls[i].kind == DeclKind::Error)
        .filter_map(|i| candidate(project, &Target::new(&other, i), 0))
        .collect()
}

/// Whether the word at `start` is the name of a declaration that is being
/// written, for which there is nothing to suggest.
fn names_something_new(project: &Project<'_>, path: &Path, file: &FileNames, start: usize) -> bool {
    let Some(colon) = file.tokens_before(start).checked_sub(1) else {
        return false;
    };
    let flush = file.token_end(colon) == start;
    if !flush || !matches!(file.token(colon), Some((SyntaxKind::Colon, _))) {
        return false;
    }
    let Some(head) = colon.checked_sub(1) else {
        return false;
    };
    match file.token(head) {
        Some((SyntaxKind::Keyword, word)) => word != "impl",
        Some((
            SyntaxKind::RAngle
            | SyntaxKind::FatPtr
            | SyntaxKind::Question
            | SyntaxKind::RBracket
            | SyntaxKind::RParen,
            _,
        )) => true,
        Some((SyntaxKind::Ident, _)) => {
            // `impl:Point:Show`, and `Point{x:value}` written without spaces.
            let before = file.token_start(head);
            let of_impl = head
                .checked_sub(2)
                .and_then(|i| file.token(i))
                .is_some_and(|(_, word)| word == "impl");
            !of_impl && project.fields_at(path, before).is_none()
        }
        _ => false,
    }
}

/// How like a name is to what is looked for, 0 the most.
fn likeness(query: &str, name: &str) -> Option<usize> {
    if query.is_empty() {
        return Some(0);
    }
    if name == query {
        return Some(0);
    }
    match name.to_lowercase().find(&query.to_lowercase()) {
        Some(0) if name.len() == query.len() => Some(1),
        Some(0) => Some(2),
        Some(_) => Some(3),
        None => abbreviates(query, name).then_some(4),
    }
}

/// Whether the letters of `short` stand in `name` in their order, the first
/// of them where a word of the name begins: `twr` for `TextWriter`.
fn abbreviates(short: &str, name: &str) -> bool {
    let mut letters = short.chars().map(|c| c.to_ascii_lowercase());
    let Some(first) = letters.next() else {
        return true;
    };
    let mut before = '_';
    name.char_indices().any(|(at, c)| {
        let begins = before == '_' || (c.is_uppercase() && !before.is_uppercase());
        before = c;
        let mut rest = name[at..].chars().skip(1).map(|c| c.to_ascii_lowercase());
        begins
            && c.to_ascii_lowercase() == first
            && letters.clone().all(|wanted| rest.any(|c| c == wanted))
    })
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn word_start(source: &str, offset: usize) -> usize {
    let before = source.as_bytes()[..offset].iter().rev();
    offset - before.take_while(|b| is_word_byte(**b)).count()
}

fn last_word(text: &str) -> &str {
    &text[word_start(text, text.len())..]
}

/// The path being written in `use "./sh…`, up to the cursor.
fn imported_path(source: &str, offset: usize) -> Option<Range<usize>> {
    let line = source[..offset].rfind('\n').map_or(0, |i| i + 1);
    let written = &source[line..offset];
    let quote = written.find('"')?;
    let is_use = last_word(written[..quote].trim_end()) == "use";
    (is_use && !written[quote + 1..].contains('"')).then_some(line + quote + 1..offset)
}

/// How `to` is written in an import of `from`: `./shapes.npk`.
fn written_path(from: &Path, to: &Path) -> Option<String> {
    let folder = from.parent().filter(|p| p.is_absolute())?;
    let (mut own, mut other) = (folder.components().peekable(), to.components().peekable());
    while own.peek().is_some() && own.peek() == other.peek() {
        own.next();
        other.next();
    }
    let up = own.count();
    let mut written = if up == 0 {
        "./".to_owned()
    } else {
        "../".repeat(up)
    };
    let rest: Option<Vec<&str>> = other
        .map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect();
    written.push_str(&rest?.join("/"));
    Some(written)
}

/// The import of `to` a file has already.
fn import_of<'f>(
    project: &Project<'_>,
    path: &Path,
    file: &'f FileNames,
    to: &Path,
) -> Option<(&'f Span, &'f Taken)> {
    let import = file.imports.iter().find(|i| {
        i.scope == 0
            && matches!(i.source, Source::File(_))
            && project.imported_file(path, i).as_deref() == Some(to)
    })?;
    Some((&import.span, &import.taken))
}

/// A new line with an import, behind the last one or the file's header.
fn new_import(file: &FileNames, written: &str, name: &str) -> (usize, String) {
    let line = format!("use \"{written}\".{{{name}}};");
    let end = if file.source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let last = file.imports.iter().rfind(|i| i.scope == 0);
    let after = last.map(|i| i.span.end).or_else(|| {
        let header = &file.header.as_ref()?.1;
        let semi = file.source[header.end..].find(';')?;
        Some(header.end + semi + 1)
    });
    match after {
        Some(at) => (at, format!("{end}{line}")),
        None => (0, format!("{line}{end}")),
    }
}

fn outline(file: &FileNames) -> Vec<Entry> {
    // Each declaration comes after the one it is in, so that going backwards
    // finishes a list before the entry it belongs to.
    let mut inside: Vec<Vec<Entry>> = Vec::new();
    inside.resize_with(file.decls.len() + 1, Vec::new);
    for (i, decl) in file.decls.iter().enumerate().rev() {
        let children = std::mem::take(&mut inside[i]);
        let top = decl.parent.is_none() && decl.scope == 0;
        if decl.kind.is_local() || !(top || decl.parent.is_some()) {
            continue;
        }
        let entry = Entry {
            name: match decl.kind {
                DeclKind::Impl => format!("impl {}", decl.name),
                DeclKind::Extern => format!("extern \"{}\"", decl.name),
                _ => decl.name.clone(),
            },
            detail: detail(file, decl),
            kind: Kind::of(file, decl),
            span: decl.span.clone(),
            name_span: decl.name_span.clone(),
            children: children.into_iter().rev().collect(),
        };
        inside[decl.parent.unwrap_or(file.decls.len())].push(entry);
    }
    let mut top = inside.pop().unwrap_or_default();
    top.reverse();
    top
}

/// What an outline shows beside the name.
fn detail(file: &FileNames, decl: &Decl) -> String {
    let text = match decl.kind {
        DeclKind::Function => {
            let end = decl.params.as_ref().map_or(decl.header.end, |p| p.end);
            one_line(file.text(&(decl.name_span.end..end)))
                .trim_start_matches(|c: char| c == '=' || c.is_whitespace())
                .to_owned()
        }
        DeclKind::Variant => decl
            .params
            .as_ref()
            .map_or_else(String::new, |p| one_line(file.text(p))),
        DeclKind::Field | DeclKind::Global => {
            one_line(file.text(&(decl.header.start..decl.name_span.start)))
                .trim_end_matches(|c: char| c == ':' || c.is_whitespace())
                .to_owned()
        }
        _ => String::new(),
    };
    shortened(&text, 200)
}

#[cfg(test)]
mod tests {
    use super::{abbreviates, likeness};

    #[test]
    fn a_name_is_found_by_the_letters_of_its_words() {
        for (short, name) in [
            ("", "x"),
            ("tw", "twice"),
            ("twr", "TextWriter"),
            ("wri", "TextWriter"),
            ("sc", "string_concat"),
            ("con", "string_concat"),
            ("pw", "PROT_WRITE"),
            ("ü", "x_üb"),
        ] {
            assert!(abbreviates(short, name), "{short} {name}");
        }
        for (short, name) in [
            ("twi", "PROT_WRITE"),
            ("ice", "twice"),
            ("wt", "twice"),
            ("twices", "twice"),
        ] {
            assert!(!abbreviates(short, name), "{short} {name}");
        }
        let ranks = ["twice", "Twice", "twiceMore", "aTwice", "tw_ice", "ice"];
        assert_eq!(
            ranks.map(|name| likeness("twice", name)),
            [Some(0), Some(1), Some(2), Some(3), Some(4), None]
        );
    }
}
