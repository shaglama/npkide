//! What a name means, followed through imports and types.
//!
//! Every binding, field and result in Nitpick is written with its type, so
//! the struct a `.name` belongs to can be read off the declarations. Where it
//! cannot, such as for a macro's result, the answer is that it is not known,
//! never a guess.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use nitpick_syntax::SyntaxKind;

use crate::file::{Binding, Decl, DeclKind, FileNames, Import, Role, ScopeKind, Source, Taken};
use crate::types::Type;

/// Where the files of a project come from: the disk, with what is open in an
/// editor laid over it.
pub trait Files {
    /// The file at an absolute path, or `None` when there is none.
    fn file(&self, path: &Path) -> Option<Arc<FileNames>>;

    /// Whether `word` is written anywhere in a file. Looking for it in the
    /// text is much quicker than reading the file's names.
    fn mentions(&self, path: &Path, word: &str) -> bool {
        self.file(path).is_some_and(|f| f.source.contains(word))
    }
}

/// What every program can use without an import, as a file no project has.
const PRELUDE: &str = "prelude.npk";

/// The compiler's built-in functions and its prelude.
pub fn prelude() -> &'static Arc<FileNames> {
    static READ: OnceLock<Arc<FileNames>> = OnceLock::new();
    READ.get_or_init(|| {
        Arc::new(FileNames::read(include_str!(
            "../../../assets/docs-bundle/prelude.npk"
        )))
    })
}

/// Names the compiler knows and no source declares.
pub(crate) const COMPILER_NAMES: &[&str] = &[
    "Error",
    "Kilograms",
    "Meters",
    "Seconds",
    "Amperes",
    "Kelvin",
    "Moles",
    "Candela",
];

/// A declaration: the file it is in and its place in [`FileNames::decls`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Target {
    pub path: PathBuf,
    pub decl: usize,
}

impl Target {
    pub(crate) fn new(path: &Path, decl: usize) -> Self {
        Self {
            path: path.to_path_buf(),
            decl,
        }
    }

    /// Whether the compiler declares it, not a file.
    pub fn is_prelude(&self) -> bool {
        self.path == Path::new(PRELUDE)
    }
}

/// What a written name refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Meaning {
    /// These declarations. More than one for a method of several `impl`s.
    Known(Vec<Target>),
    /// `digits` in `(digits.NotADigit)`: a file of the program.
    File(PathBuf),
    /// Something the language has and no source declares, such as the
    /// `is_error` of a `Result`.
    BuiltIn,
    Unknown,
}

impl Meaning {
    pub fn targets(self) -> Vec<Target> {
        match self {
            Self::Known(targets) => targets,
            Self::File(_) | Self::BuiltIn | Self::Unknown => Vec::new(),
        }
    }

    fn of(targets: Vec<Target>) -> Self {
        if targets.is_empty() {
            Self::Unknown
        } else {
            Self::Known(targets)
        }
    }

    fn one(target: Option<Target>) -> Self {
        Self::of(target.into_iter().collect())
    }
}

/// A module: a whole file (scope 0) or an inline module in one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ModuleAt {
    pub path: PathBuf,
    pub scope: usize,
}

/// What type parameters stand for.
pub(crate) type Bound = Rc<Vec<(String, Typed)>>;

/// A type with the place it is written at, which decides what its names mean.
#[derive(Debug, Clone)]
pub(crate) struct Typed {
    path: PathBuf,
    scope: usize,
    ty: Type,
    with: Bound,
}

impl Typed {
    fn part(&self, ty: &Type) -> Self {
        Self {
            ty: ty.clone(),
            ..self.clone()
        }
    }
}

/// What can be written after a dot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members {
    pub declared: Vec<Target>,
    /// The name of each member the language gives, and how it is written.
    pub of_language: &'static [(&'static str, &'static str)],
}

/// The call a place is in the arguments of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The function, variant or macro.
    pub target: Target,
    /// Which of the written arguments, from 0.
    pub argument: usize,
    /// It is called on a value, which is its first parameter.
    pub has_receiver: bool,
}

/// What a type is, once pointers and optionals are taken off.
#[derive(Debug, Clone)]
pub(crate) enum Head {
    Declared(Target, Bound),
    /// A type of the language itself, by its keyword; `[]` for an array.
    BuiltIn(String, Vec<Typed>),
}

/// What a name on its own can stand for where it is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum As {
    Value,
    Type,
    Struct,
}

impl As {
    pub(crate) fn of(role: &Role) -> Self {
        match role {
            Role::Type => Self::Type,
            Role::Struct => Self::Struct,
            _ => Self::Value,
        }
    }

    /// Whether `decl`, which is declared in `file`, can be meant.
    fn fits(self, file: &FileNames, decl: &Decl) -> bool {
        match (self, decl.kind) {
            // The size of an array is a constant of the module, whatever the
            // function around it calls by the same name.
            (Self::Type, DeclKind::Local) => false,
            (Self::Type, DeclKind::Parameter) => {
                let owner = file.scopes[decl.scope].owner;
                owner.is_some_and(|o| file.decls[o].kind == DeclKind::Macro)
            }
            // A struct literal `Point{ ... }` ignores locals, ordinary
            // parameters, type parameters and associated types, while still
            // seeing macro parameters in enclosing macro scopes.
            (Self::Struct, DeclKind::Local | DeclKind::TypeParameter | DeclKind::AssocType) => {
                false
            }
            (Self::Struct, DeclKind::Parameter) => {
                let owner = file.scopes[decl.scope].owner;
                owner.is_some_and(|o| file.decls[o].kind == DeclKind::Macro)
            }
            // `Item{ … }` in a trait with an `assoc:Item;` is a struct.
            (Self::Value, DeclKind::AssocType) => false,
            _ => true,
        }
    }
}

/// What stands in front of a dot.
#[derive(Debug, Clone)]
enum Place {
    Module(ModuleAt),
    Type(Target),
    Value(Typed),
}

/// The `impl`s of one file by what they are for.
#[derive(Debug, Default)]
struct Impls {
    declared: BTreeMap<Target, Vec<usize>>,
    built_in: BTreeMap<String, Vec<usize>>,
    /// `impl:<T: Show>:T:Print` is for every type.
    every: Vec<usize>,
}

/// The token of a type that is known without being written.
const NO_TOKEN: usize = usize::MAX;

/// Types refer to types and expressions hold expressions; a file can make
/// either go on for ever, or branch at every step.
const MAX_STEPS: usize = 60;
const MAX_WORK: usize = 20_000;

/// The files of a project and what their names mean. Made for one question:
/// it keeps what it has worked out, and does not notice a file that changes.
pub struct Project<'f> {
    pub(crate) files: &'f dyn Files,
    read: RefCell<HashMap<PathBuf, Option<Arc<FileNames>>>>,
    programs: RefCell<BTreeMap<PathBuf, Program>>,
    impls: RefCell<BTreeMap<PathBuf, Rc<Impls>>>,
    /// How deep the present question has led, and how many steps it has taken.
    steps: Cell<usize>,
    work: Cell<usize>,
}

/// What a file is compiled with.
#[derive(Debug, Clone, Default)]
struct Program {
    files: Rc<Vec<PathBuf>>,
    /// An import that leads to no file, as it is written.
    lost: Option<Rc<str>>,
}

impl std::fmt::Debug for Project<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Project")
    }
}

/// `a/./b/../c` as `a/c`, without asking the disk.
pub fn normalise(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

impl<'f> Project<'f> {
    pub fn new(files: &'f dyn Files) -> Self {
        Self {
            files,
            read: RefCell::default(),
            programs: RefCell::default(),
            impls: RefCell::default(),
            steps: Cell::new(0),
            work: Cell::new(0),
        }
    }

    /// The file a [`Target`] is in.
    pub fn file(&self, path: &Path) -> Option<Arc<FileNames>> {
        if path == Path::new(PRELUDE) {
            return Some(Arc::clone(prelude()));
        }
        if let Some(known) = self.read.borrow().get(path) {
            return known.clone();
        }
        let file = self.files.file(path);
        self.read
            .borrow_mut()
            .insert(path.to_path_buf(), file.clone());
        file
    }

    pub(crate) fn mentions(&self, path: &Path, word: &str) -> bool {
        let known = self.read.borrow().get(path).cloned();
        match known {
            Some(file) => file.is_some_and(|f| f.source.contains(word)),
            None => self.files.mentions(path, word),
        }
    }

    /// Runs `look` with what a target declares.
    fn with_decl<T>(
        &self,
        target: &Target,
        look: impl FnOnce(&FileNames, &Decl) -> T,
    ) -> Option<T> {
        let file = self.file(&target.path)?;
        let decl = file.decls.get(target.decl)?;
        Some(look(&file, decl))
    }

    pub(crate) fn kind(&self, target: &Target) -> Option<DeclKind> {
        self.with_decl(target, |_, d| d.kind)
    }

    /// Runs `look` unless one thing has led to another for too long.
    fn step<T>(&self, look: impl FnOnce() -> Option<T>) -> Option<T> {
        if self.steps.get() == 0 {
            self.work.set(0);
        }
        self.work.set(self.work.get() + 1);
        if self.steps.get() >= MAX_STEPS || self.work.get() > MAX_WORK {
            return None;
        }
        self.steps.set(self.steps.get() + 1);
        let found = look();
        self.steps.set(self.steps.get() - 1);
        found
    }

    /// The files `from` is compiled with: itself, everything it imports,
    /// directly or not, and the prelude.
    pub fn program(&self, from: &Path) -> Rc<Vec<PathBuf>> {
        self.whole_program(from).files
    }

    /// An import among the files `from` is compiled with that leads nowhere,
    /// as it is written. What it was meant to bring in is not known.
    pub(crate) fn lost_import(&self, from: &Path) -> Option<Rc<str>> {
        self.whole_program(from).lost
    }

    fn whole_program(&self, from: &Path) -> Program {
        if let Some(known) = self.programs.borrow().get(from) {
            return known.clone();
        }
        let mut found = Vec::new();
        let mut lost = None;
        let mut seen = BTreeSet::from([from.to_path_buf()]);
        let mut queue = VecDeque::from([(from.to_path_buf(), None)]);
        while let Some((path, written)) = queue.pop_front() {
            let Some(file) = self.file(&path) else {
                lost = lost.or(written);
                continue;
            };
            for import in &file.imports {
                let written: Rc<str> = match &import.source {
                    Source::File(written) => written.as_str().into(),
                    Source::Sibling(name) => format!("{name}.npk").into(),
                    Source::Module(_) => continue,
                };
                match self.imported_file(&path, import) {
                    Some(next) if seen.insert(next.clone()) => {
                        queue.push_back((next, Some(written)));
                    }
                    Some(_) => {}
                    None => lost = lost.or(Some(written)),
                }
            }
            found.push(path);
        }
        if from != Path::new(PRELUDE) {
            found.push(PathBuf::from(PRELUDE));
        }
        let program = Program {
            files: Rc::new(found),
            lost,
        };
        self.programs
            .borrow_mut()
            .insert(from.to_path_buf(), program.clone());
        program
    }

    /// The file an import loads, when it names one.
    pub fn imported_file(&self, path: &Path, import: &Import) -> Option<PathBuf> {
        let folder = path.parent()?;
        match &import.source {
            // Only a path from the file's own folder or an absolute one is
            // ever found by the compiler.
            Source::File(written) => {
                let named = Path::new(written);
                let relative = written.starts_with("./") || written.starts_with("../");
                (relative || named.is_absolute()).then(|| normalise(&folder.join(named)))
            }
            Source::Sibling(name) => [
                folder.join(format!("{name}.npk")),
                folder.join(name).join("mod.npk"),
            ]
            .into_iter()
            .find(|at| self.file(at).is_some()),
            Source::Module(_) => None,
        }
    }

    /// The file a module's name stands for: that of an alias or of a
    /// `mod:name;`.
    pub fn file_of_module(&self, target: &Target) -> Option<PathBuf> {
        match self.module_of(target)? {
            ModuleAt { path, scope: 0 } => Some(path),
            ModuleAt { .. } => None,
        }
    }

    fn module_of(&self, target: &Target) -> Option<ModuleAt> {
        let file = self.file(&target.path)?;
        let whole = Taken::Whole(target.decl);
        if let Some(import) = file.imports.iter().find(|i| i.taken == whole) {
            return self.imported_module(&target.path, &file, import);
        }
        let scope = file
            .scopes
            .iter()
            .position(|s| s.owner == Some(target.decl) && s.kind == ScopeKind::Module)?;
        Some(ModuleAt {
            path: target.path.clone(),
            scope,
        })
    }

    pub(crate) fn imported_module(
        &self,
        path: &Path,
        file: &FileNames,
        import: &Import,
    ) -> Option<ModuleAt> {
        let Source::Module(words) = &import.source else {
            return Some(ModuleAt {
                path: self.imported_file(path, import)?,
                scope: 0,
            });
        };
        // `use core.math…`: a module in scope, then the ones inside it.
        self.step(|| {
            let (first, rest) = words.split_first()?;
            let first = self.lookup(path, file, import.scope, usize::MAX, first, As::Value)?;
            let mut at = self.module_of(&first)?;
            for word in rest {
                at = self.module_of(&self.in_module(&at, word, false)?)?;
            }
            Some(at)
        })
    }

    /// The declaration a module has under `name`, or passes on with `pub use`.
    fn in_module(&self, module: &ModuleAt, name: &str, only_pub: bool) -> Option<Target> {
        self.in_modules(module, name, only_pub, &mut BTreeSet::new())
    }

    fn in_modules(
        &self,
        module: &ModuleAt,
        name: &str,
        only_pub: bool,
        seen: &mut BTreeSet<ModuleAt>,
    ) -> Option<Target> {
        // Two modules may pass each other's names on.
        if !seen.insert(module.clone()) {
            return None;
        }
        let file = self.file(&module.path)?;
        let own = file.named(name).iter().copied().find(|&i| {
            let decl = &file.decls[i];
            decl.scope == module.scope
                && in_module_scope(decl.kind)
                && (decl.is_pub || !only_pub || is_extern(&file, decl.parent))
        });
        if let Some(decl) = own {
            return Some(Target::new(&module.path, decl));
        }
        file.imports
            .iter()
            .filter(|i| i.is_pub && i.scope == module.scope)
            .find_map(|i| self.taken(&module.path, &file, i, name, seen))
            .or_else(|| emitted(&module.path, &file, module.scope, name))
    }

    /// The declaration one import brings in under `name`.
    fn taken(
        &self,
        path: &Path,
        file: &FileNames,
        import: &Import,
        name: &str,
        seen: &mut BTreeSet<ModuleAt>,
    ) -> Option<Target> {
        let wanted = match &import.taken {
            Taken::All => true,
            Taken::Names(names) => names.iter().any(|n| n == name),
            // The name of an alias is a declaration of the file itself.
            Taken::Whole(_) => false,
        };
        if !wanted {
            return None;
        }
        let module = self.imported_module(path, file, import)?;
        let same_file = module.path == path;
        let only_pub = import.taken == Taken::All && !same_file;
        self.in_modules(&module, name, only_pub, seen)
    }

    /// What `name` on its own means at a place of a file.
    pub(crate) fn lookup(
        &self,
        path: &Path,
        file: &FileNames,
        scope: usize,
        at: usize,
        name: &str,
        wanted: As,
    ) -> Option<Target> {
        let here = file.named(name);
        let mut next = Some(scope);
        while let Some(index) = next {
            let scope = file.scopes.get(index)?;
            let found = here.iter().rev().copied().find(|&i| {
                let decl = &file.decls[i];
                decl.scope == index
                    && decl.visible_from <= at
                    && wanted.fits(file, decl)
                    && match scope.kind {
                        // An associated type is known by its name alone in
                        // the trait that has it. The rest of a trait, a
                        // struct or an `impl` is reached with a dot.
                        ScopeKind::Members => {
                            let owner = scope.owner.map(|o| file.decls[o].kind);
                            decl.kind == DeclKind::AssocType && owner == Some(DeclKind::Trait)
                        }
                        _ => in_module_scope(decl.kind) && decl.kind != DeclKind::Label,
                    }
            });
            let is_module = scope.kind == ScopeKind::Module;
            let given = || is_module.then(|| file.given(index, name)).flatten();
            if let Some(decl) = found.or_else(given) {
                return Some(Target::new(path, decl));
            }
            if is_module {
                // A name taken by name wins over one from a `.*`.
                let mut imports: Vec<&Import> =
                    file.imports.iter().filter(|i| i.scope == index).collect();
                imports.sort_by_key(|i| i.taken == Taken::All);
                return imports
                    .into_iter()
                    .find_map(|i| self.taken(path, file, i, name, &mut BTreeSet::new()))
                    .or_else(|| in_prelude(name))
                    .or_else(|| emitted(path, file, index, name));
            }
            next = scope.parent;
        }
        None
    }

    /// What the name at `offset` of a file means, whether it is used or
    /// declared there.
    pub fn meaning_at(&self, path: &Path, offset: usize) -> Meaning {
        let Some(file) = self.file(path) else {
            return Meaning::Unknown;
        };
        if let Some(decl) = file.decl_at(offset) {
            // The name of an `impl` is that of the type it is for.
            if file.decls[decl].kind != DeclKind::Impl {
                return Meaning::Known(vec![Target::new(path, decl)]);
            }
        }
        file.use_at(offset)
            .map_or(Meaning::Unknown, |i| self.meaning(path, &file, i))
    }

    /// The file named by the string of a `use` or by a `mod:name;` at `offset`.
    pub fn file_at(&self, path: &Path, offset: usize) -> Option<PathBuf> {
        let file = self.file(path)?;
        let import = file.imports.iter().find(|i| {
            matches!(i.source, Source::File(_) | Source::Sibling(_))
                && i.source_span.start <= offset
                && offset <= i.source_span.end
        })?;
        self.imported_file(path, import)
            .filter(|at| self.file(at).is_some())
    }

    /// What the use at `index` of [`FileNames::uses`] means. `file` is the
    /// file at `path`.
    pub fn meaning(&self, path: &Path, file: &FileNames, index: usize) -> Meaning {
        let Some(used) = file.uses.get(index) else {
            return Meaning::Unknown;
        };
        let name = file.text(&used.span);
        match used.role {
            Role::Plain | Role::Type | Role::Struct | Role::Pattern(_) => {
                if let Role::Pattern(picked) = used.role {
                    if let Some((variant, _)) = self.variant(path, file, used.scope, picked, name) {
                        return Meaning::Known(vec![variant]);
                    }
                }
                let wanted = As::of(&used.role);
                let at = used.span.start;
                let scope = file.looked_up_from(used);
                if let Some(found) = self.lookup(path, file, scope, at, name, wanted) {
                    return Meaning::Known(vec![found]);
                }
                if COMPILER_NAMES.contains(&name) {
                    return Meaning::BuiltIn;
                }
                let dotted = matches!(file.token(used.token + 1), Some((SyntaxKind::Dot, _)));
                dotted
                    .then(|| self.file_with_module_name(path, name))
                    .flatten()
                    .map_or(Meaning::Unknown, Meaning::File)
            }
            Role::Unclear => Meaning::Unknown,
            Role::Imported(import) => Meaning::one(
                file.imports
                    .get(import)
                    .and_then(|i| self.taken(path, file, i, name, &mut BTreeSet::new())),
            ),
            Role::Label => {
                let mut scope = Some(used.scope);
                while let Some(index) = scope {
                    let label = file.named(name).iter().copied().find(|&i| {
                        file.decls[i].kind == DeclKind::Label && file.decls[i].scope == index
                    });
                    if let Some(decl) = label {
                        return Meaning::Known(vec![Target::new(path, decl)]);
                    }
                    scope = file.scopes[index].parent;
                }
                Meaning::Unknown
            }
            Role::Macro => match file.macro_of(used) {
                Some(decl) => Meaning::Known(vec![Target::new(path, decl)]),
                // `#size_of`, `#ptr_add` and the like.
                None => Meaning::BuiltIn,
            },
            Role::FieldOf(owner) => match self.place(path, file, used.scope, owner) {
                Some(Place::Type(of)) => Meaning::one(self.own_member(&of, name)),
                _ if matches!(file.token(owner), Some((SyntaxKind::Keyword, _))) => {
                    Meaning::BuiltIn
                }
                _ => Meaning::Unknown,
            },
            Role::Member => self.member(path, file, used.scope, used.token, name).0,
        }
    }

    /// The variant `name` of the enum that the expression ending at token
    /// `picked` is, and what the enum's type parameters stand for there.
    fn variant(
        &self,
        path: &Path,
        file: &FileNames,
        scope: usize,
        picked: usize,
        name: &str,
    ) -> Option<(Target, Bound)> {
        let Place::Value(value) = self.place(path, file, scope, picked)? else {
            return None;
        };
        let Head::Declared(of, with) = self.head(&value)? else {
            return None;
        };
        let found = self.own_member(&of, name)?;
        (self.kind(&found)? == DeclKind::Variant).then_some((found, with))
    }

    /// `(digits.NotADigit)` in a `pick` names the file that declares the
    /// error, with or without an import of it.
    pub(crate) fn file_with_module_name(&self, path: &Path, name: &str) -> Option<PathBuf> {
        self.program(path)
            .iter()
            .find(|at| module_name(at).is_some_and(|m| m == name))
            .cloned()
    }

    /// The field, variant or function written directly inside a declaration.
    fn own_member(&self, of: &Target, name: &str) -> Option<Target> {
        let file = self.file(&of.path)?;
        file.named(name)
            .iter()
            .find(|&&i| file.decls[i].parent == Some(of.decl))
            .map(|&decl| Target::new(&of.path, decl))
    }

    /// `name` behind the dot in front of token `token`, and what the type
    /// parameters of the value before the dot stand for.
    ///
    /// Both come from one look at that value: asking for them one by one
    /// would double the work with every dot of a chain.
    fn member(
        &self,
        path: &Path,
        file: &FileNames,
        scope: usize,
        token: usize,
        name: &str,
    ) -> (Meaning, Bound) {
        let none = Rc::default;
        let Some(base) = token.checked_sub(2) else {
            return (Meaning::Unknown, none());
        };
        match self.place(path, file, scope, base) {
            Some(Place::Module(module)) => {
                (Meaning::one(self.in_module(&module, name, false)), none())
            }
            Some(Place::Type(of)) => (
                Meaning::of(self.named_members(path, &Head::Declared(of, none()), name, |_| true)),
                none(),
            ),
            Some(Place::Value(value)) => match self.head(&value) {
                Some(head) => {
                    let meaning = self.member_of_value(path, file, scope, token, &head);
                    let with = match head {
                        Head::Declared(_, with) => with,
                        // What a built-in type holds has no name of its own.
                        Head::BuiltIn(_, args) => {
                            Rc::new(args.into_iter().map(|a| (String::new(), a)).collect())
                        }
                    };
                    (meaning, with)
                }
                None => (Meaning::Unknown, none()),
            },
            None => {
                let error = file
                    .token(base)
                    .filter(|(kind, _)| *kind == SyntaxKind::Ident)
                    .and_then(|(_, stem)| self.file_with_module_name(path, stem))
                    .and_then(|at| {
                        let other = self.file(&at)?;
                        other
                            .named(name)
                            .iter()
                            .find(|&&i| other.decls[i].kind == DeclKind::Error)
                            .map(|&decl| Target::new(&at, decl))
                    });
                (Meaning::one(error), none())
            }
        }
    }

    /// Which of all that the name at `token` can be behind a value it is.
    ///
    /// The compiler's order, `type_method_call` in its `type_members.npk`: a
    /// call is one of what the type itself does, then a method, then a field
    /// that holds a function, then a function of the module. Without a call it
    /// is a field.
    fn member_of_value(
        &self,
        path: &Path,
        file: &FileNames,
        scope: usize,
        token: usize,
        of: &Head,
    ) -> Meaning {
        let Some((_, name)) = file.token(token) else {
            return Meaning::Unknown;
        };
        let called = matches!(file.token(token + 1), Some((SyntaxKind::LParen, _)));
        if let Head::BuiltIn(word, _) = of {
            let is_it = |&(n, code): &(&str, &str)| n == name && code.ends_with(')') == called;
            if built_in_members(word).iter().any(is_it) {
                return Meaning::BuiltIn;
            }
            if called && has_no_other_calls(word) {
                return Meaning::Unknown;
            }
        }
        let is_method = |m: &Target| self.kind(m) == Some(DeclKind::Function);
        let methods = || self.named_members(path, of, name, is_method);
        let fields = || self.named_members(path, of, name, |m| !is_method(m));
        // The last of each is for text that is still being written.
        Meaning::of(if called {
            let mut found = methods();
            if found.is_empty() {
                let fields = fields();
                let holds_a_function = |m: &Target| {
                    self.with_decl(m, |_, d| matches!(d.ty, Some(Type::Function(_)))) == Some(true)
                };
                found.extend(match fields.iter().any(holds_a_function) {
                    true => fields,
                    false => match self.free_function(path, file, scope, token, of) {
                        Some(function) => vec![function],
                        None => fields,
                    },
                });
            }
            found
        } else {
            let mut found = fields();
            if found.is_empty() {
                found = methods();
            }
            found
        })
    }

    /// `p.doubled()` is `doubled(p)` when no member of `p` has the name.
    fn free_function(
        &self,
        path: &Path,
        file: &FileNames,
        scope: usize,
        token: usize,
        receiver: &Head,
    ) -> Option<Target> {
        let (_, name) = file.token(token)?;
        let at = file.token_start(token);
        let found = self.lookup(path, file, scope, at, name, As::Value)?;
        let of = self.file(&found.path)?;
        if of.decls[found.decl].kind != DeclKind::Function {
            return None;
        }
        let first = parameters(&of, found.decl).next()?;
        let same = match (
            self.head(&typed_in(&found, &of, first.ty.as_ref()?))?,
            receiver,
        ) {
            (Head::Declared(wanted, _), Head::Declared(given, _)) => {
                wanted == *given || self.kind(&wanted) == Some(DeclKind::TypeParameter)
            }
            (Head::Declared(wanted, _), Head::BuiltIn(..)) => {
                self.kind(&wanted) == Some(DeclKind::TypeParameter)
            }
            (Head::BuiltIn(wanted, _), Head::BuiltIn(given, _)) => wanted == *given,
            (Head::BuiltIn(..), Head::Declared(..)) => false,
        };
        same.then_some(found)
    }

    /// The members of one name that a value of a type has, of those that are
    /// asked for.
    fn named_members(
        &self,
        from: &Path,
        of: &Head,
        name: &str,
        wanted: impl Fn(&Target) -> bool,
    ) -> Vec<Target> {
        let mut found: Vec<Target> = Vec::new();
        for holder in self.holders(from, of) {
            if let Some(member) = self.own_member(&holder, name) {
                if wanted(&member) && !found.contains(&member) {
                    found.push(member);
                }
            }
        }
        // What the type has by itself comes before what a trait gives it, and
        // a method written for the type before the trait's own.
        let rank = |m: &Target| {
            self.with_decl(m, |file, decl| {
                let parent = decl.parent.map(|p| &file.decls[p]);
                parent.map_or(0, |p| match p.kind {
                    DeclKind::Trait => 2,
                    DeclKind::Impl if !p.traits.is_empty() => 1,
                    _ => 0,
                })
            })
        };
        let best = found.iter().map(rank).min();
        found.retain(|m| Some(rank(m)) == best);
        found
    }

    /// The declarations whose members a value of a type has: the type, its
    /// `impl`s and its traits.
    pub(crate) fn holders(&self, from: &Path, of: &Head) -> Vec<Target> {
        let mut found: Vec<Target> = Vec::new();
        let mut open: Vec<Target> = Vec::new();
        if let Head::Declared(of, _) = of {
            open.push(of.clone());
        }
        let mut impls = Vec::new();
        for path in self.program(from).iter() {
            let here = self.impls(path);
            let own = match of {
                Head::Declared(target, _) => here.declared.get(target),
                Head::BuiltIn(word, _) => here.built_in.get(word),
            };
            for &decl in own.into_iter().flatten().chain(&here.every) {
                impls.push(Target::new(path, decl));
            }
        }
        // The type first, then what is written for it, then the traits.
        open.reverse();
        open.splice(0..0, impls.into_iter().rev());
        while let Some(holder) = open.pop() {
            if found.contains(&holder) {
                continue;
            }
            let traits = self.with_decl(&holder, |file, decl| {
                // An `impl` names its trait in sight of its own type parameters.
                // A bound, and what a trait builds on, are read outside of them.
                let typed = match decl.kind {
                    DeclKind::TypeParameter | DeclKind::Trait => typed_outside,
                    _ => typed_in,
                };
                decl.traits
                    .iter()
                    .filter_map(|ty| self.declared(&typed(&holder, file, ty)))
                    .collect::<Vec<_>>()
            });
            open.splice(0..0, traits.into_iter().flatten());
            found.push(holder);
        }
        found
    }

    fn impls(&self, path: &Path) -> Rc<Impls> {
        if let Some(known) = self.impls.borrow().get(path) {
            return Rc::clone(known);
        }
        let mut found = Impls::default();
        if let Some(file) = self.file(path) {
            for (i, decl) in file.decls.iter().enumerate() {
                let Some(ty) = decl.ty.as_ref().filter(|_| decl.kind == DeclKind::Impl) else {
                    continue;
                };
                match self.head(&typed_in(&Target::new(path, i), &file, ty)) {
                    Some(Head::Declared(target, _))
                        if self.kind(&target) == Some(DeclKind::TypeParameter) =>
                    {
                        found.every.push(i);
                    }
                    Some(Head::Declared(target, _)) => {
                        found.declared.entry(target).or_default().push(i);
                    }
                    Some(Head::BuiltIn(word, _)) => {
                        found.built_in.entry(word).or_default().push(i);
                    }
                    None => {}
                }
            }
        }
        let found = Rc::new(found);
        self.impls
            .borrow_mut()
            .insert(path.to_path_buf(), Rc::clone(&found));
        found
    }

    fn declared(&self, ty: &Typed) -> Option<Target> {
        match self.head(ty)? {
            Head::Declared(target, _) => Some(target),
            Head::BuiltIn(..) => None,
        }
    }

    /// The type itself when it is a type parameter that stands for one.
    fn settled(&self, typed: &Typed) -> Typed {
        let mut typed = typed.clone();
        for _ in 0..MAX_STEPS {
            let Type::Named { name, args, .. } = &typed.ty else {
                break;
            };
            let known = typed
                .with
                .iter()
                .find(|(n, _)| args.is_empty() && n == name);
            let Some((_, is)) = known else { break };
            typed = is.clone();
        }
        typed
    }

    fn head(&self, typed: &Typed) -> Option<Head> {
        self.step(|| {
            let typed = self.settled(typed);
            let (name, token, args) = match &typed.ty {
                Type::Wrapped(inner) => return self.head(&typed.part(inner)),
                Type::Array(inner) => {
                    return Some(Head::BuiltIn("[]".to_owned(), vec![typed.part(inner)]))
                }
                Type::Named { name, token, args } => (name, *token, args),
                Type::Function(_) | Type::Other => return None,
            };
            let file = self.file(&typed.path)?;
            if name == "Self" {
                return self.self_type(&typed.path, &file, typed.scope);
            }
            let args: Vec<Typed> = args.iter().map(|ty| typed.part(ty)).collect();
            if token == NO_TOKEN || file.token(token)?.0 == SyntaxKind::Keyword {
                return Some(Head::BuiltIn(name.clone(), args));
            }
            let (path, scope) = (&typed.path, typed.scope);
            let found = if follows_dot(&file, token) {
                // `shapes.Point`, `Self.Item`
                let of = self.member(path, &file, scope, token, name).0;
                of.targets().into_iter().next()
            } else {
                self.lookup(path, &file, scope, usize::MAX, name, As::Type)
            };
            let Some(target) = found else {
                return COMPILER_NAMES
                    .contains(&name.as_str())
                    .then(|| Head::BuiltIn(name.clone(), args));
            };
            let of = self.file(&target.path)?;
            let decl = &of.decls[target.decl];
            if !names_a_type(decl.kind) {
                return None;
            }
            // `assoc:Item = int32;`
            if let Some(ty) = decl
                .ty
                .as_ref()
                .filter(|_| decl.kind == DeclKind::AssocType)
            {
                return self.head(&match of.is_default(target.decl) {
                    true => typed_outside(&target, &of, ty),
                    false => typed_in(&target, &of, ty),
                });
            }
            let with = type_parameters(&of, target.decl).zip(args).collect();
            Some(Head::Declared(target, Rc::new(with)))
        })
    }

    /// `Self` in an `impl` or a `trait`.
    fn self_type(&self, path: &Path, file: &FileNames, scope: usize) -> Option<Head> {
        let mut next = Some(scope);
        while let Some(index) = next {
            let scope = file.scopes.get(index)?;
            if let Some(owner) = scope.owner {
                let decl = &file.decls[owner];
                let target = Target::new(path, owner);
                match decl.kind {
                    DeclKind::Trait => return Some(Head::Declared(target, Rc::default())),
                    DeclKind::Impl => {
                        return self.head(&typed_in(&target, file, decl.ty.as_ref()?));
                    }
                    _ => {}
                }
            }
            next = scope.parent;
        }
        None
    }

    /// What the expression that ends at token `end` is.
    fn place(&self, path: &Path, file: &FileNames, scope: usize, end: usize) -> Option<Place> {
        self.step(|| {
            let (kind, text) = file.token(end)?;
            match kind {
                SyntaxKind::Ident if follows_dot(file, end) => {
                    let (meaning, with) = self.member(path, file, scope, end, text);
                    match meaning {
                        Meaning::Known(found) => self.place_of(found.first()?, with),
                        // `r.value` of a `Result<Point>` or a `Guard<Point>`
                        Meaning::BuiltIn if text == "value" => {
                            with.first().map(|(_, held)| Place::Value(held.clone()))
                        }
                        // `points.ptr` of a `Point[]`
                        Meaning::BuiltIn if text == "ptr" => with.first().map(|(_, held)| {
                            let pointer = Type::Wrapped(Box::new(held.ty.clone()));
                            Place::Value(held.part(&pointer))
                        }),
                        _ => None,
                    }
                }
                SyntaxKind::Ident => {
                    let at = file.token_start(end);
                    let used = file.use_of_token(end);
                    let scope = used.map_or(scope, |used| file.looked_up_from(used));
                    let wanted = used.map_or(As::Value, |used| As::of(&used.role));
                    let found = self.lookup(path, file, scope, at, text, wanted)?;
                    self.place_of(&found, Rc::default())
                }
                SyntaxKind::Keyword if text == "Self" => {
                    match self.self_type(path, file, scope)? {
                        Head::Declared(target, _) => Some(Place::Type(target)),
                        Head::BuiltIn(..) => None,
                    }
                }
                // What a function returns, in its `ensures`.
                SyntaxKind::Keyword if text == "result" => {
                    let function = enclosing_function(file, scope)?;
                    let ty = file.decls[function].ty.as_ref()?;
                    Some(Place::Value(typed_in(
                        &Target::new(path, function),
                        file,
                        ty,
                    )))
                }
                // `$.count`: the value a `Rules` block is about.
                SyntaxKind::Dollar => {
                    let at = file.token_start(end);
                    let rules = file
                        .decls
                        .iter()
                        .position(|d| d.kind == DeclKind::Rules && d.span.contains(&at))?;
                    let ty = file.decls[rules].ty.as_ref()?;
                    Some(Place::Value(typed_in(&Target::new(path, rules), file, ty)))
                }
                SyntaxKind::RParen => {
                    let open = opening(file, end)?;
                    match callee(file, open) {
                        Some(callee) => self.called(path, file, scope, callee, open),
                        None => self.grouped(path, file, scope, open, end),
                    }
                }
                SyntaxKind::StringLit
                | SyntaxKind::RawStringLit
                | SyntaxKind::BlockStringLit
                | SyntaxKind::TemplateString => Some(Place::Value(Typed {
                    path: path.to_path_buf(),
                    scope,
                    ty: Type::Named {
                        name: "string".to_owned(),
                        token: NO_TOKEN,
                        args: Vec::new(),
                    },
                    with: Rc::default(),
                })),
                SyntaxKind::RBracket => self.indexed(path, file, scope, end),
                SyntaxKind::RBrace => {
                    let name = opening(file, end)?.checked_sub(1)?;
                    match self.place(path, file, scope, name)? {
                        Place::Type(of) => self.value_of_type(&of, Rc::default()),
                        _ => None,
                    }
                }
                _ => None,
            }
        })
    }

    /// `points[0i64]` is one of what `points` holds; `points[1i64..3i64]` is
    /// several of them.
    fn indexed(&self, path: &Path, file: &FileNames, scope: usize, close: usize) -> Option<Place> {
        let open = opening(file, close)?;
        let base = self.place(path, file, scope, open.checked_sub(1)?)?;
        let Place::Value(mut value) = base else {
            return None;
        };
        let mut pointer = false;
        for _ in 0..MAX_STEPS {
            value = self.settled(&value);
            let Type::Wrapped(inner) = &value.ty else {
                break;
            };
            pointer = true;
            value = value.part(inner);
        }
        let is_range = |i: usize| {
            matches!(
                file.token(i),
                Some((SyntaxKind::DotDot | SyntaxKind::DotDotDot, _))
            )
        };
        let element = match &value.ty {
            Type::Array(inner) => value.part(inner),
            Type::Named { name, args, .. } if name == "List" => value.part(args.first()?),
            // `items[i]` of a `wild T->:items`
            _ if pointer => value,
            _ => return None,
        };
        if (open + 1..close).any(is_range) {
            let several = Type::Array(Box::new(element.ty.clone()));
            return Some(Place::Value(element.part(&several)));
        }
        Some(Place::Value(element))
    }

    /// The result of the call of the function named at token `callee`, with
    /// its arguments in the brackets that open at `open`.
    fn called(
        &self,
        path: &Path,
        file: &FileNames,
        scope: usize,
        callee: usize,
        open: usize,
    ) -> Option<Place> {
        let (_, name) = file.token(callee)?;
        let (target, with) = if follows_dot(file, callee) {
            let (meaning, with) = self.member(path, file, scope, callee, name);
            (meaning.targets().into_iter().next()?, with)
        } else {
            let start = file.token_start(callee);
            let found = self.lookup(path, file, scope, start, name, As::Value)?;
            (found, Rc::default())
        };
        let of = self.file(&target.path)?;
        let decl = of.decls.get(target.decl)?;
        match decl.kind {
            DeclKind::Function => {
                let mut typed = typed_in(&target, &of, decl.ty.as_ref()?);
                typed.with =
                    self.type_arguments(path, file, scope, (callee, open), (&target, &of), &with);
                Some(Place::Value(typed))
            }
            // `Found.At(3i32)` is a `Found`.
            DeclKind::Variant => {
                self.value_of_type(&Target::new(&target.path, decl.parent?), Rc::default())
            }
            // A function held in a binding or a field.
            _ => match &decl.ty {
                Some(Type::Function(result)) => Some(Place::Value(typed_in(&target, &of, result))),
                _ => None,
            },
        }
    }

    /// What the type parameters of a function stand for in one call.
    fn type_arguments(
        &self,
        path: &Path,
        file: &FileNames,
        scope: usize,
        (callee, open): (usize, usize),
        (target, of): (&Target, &FileNames),
        receiver: &Bound,
    ) -> Bound {
        let mut found: Vec<(String, Typed)> = Vec::new();
        // In `impl:<U>:Box<U>` the struct's own parameter has another name.
        let decl = &of.decls[target.decl];
        if let Some(Type::Named { args, .. }) = decl.parent.and_then(|p| of.decls[p].ty.as_ref()) {
            for (arg, (_, is)) in args.iter().zip(receiver.iter()) {
                if let Type::Named { name, args, .. } = arg {
                    if args.is_empty() {
                        found.push((name.clone(), is.clone()));
                    }
                }
            }
        }
        found.extend(receiver.iter().cloned());
        let names: Vec<String> = type_parameters(of, target.decl).collect();
        if names.is_empty() {
            return Rc::new(found);
        }
        if let Some(types) = file.type_arguments(callee) {
            for (name, ty) in names.iter().zip(types) {
                let typed = Typed {
                    path: path.to_path_buf(),
                    scope,
                    ty: ty.clone(),
                    with: Rc::default(),
                };
                found.push((name.clone(), typed));
            }
            return Rc::new(found);
        }
        let wanted = parameters(of, target.decl).filter_map(|d| d.ty.as_ref());
        for (wanted, end) in wanted.zip(argument_ends(file, open)) {
            if let Some(Place::Value(given)) = self.place(path, file, scope, end) {
                self.infer(wanted, &given, &names, &mut found);
            }
        }
        Rc::new(found)
    }

    /// Finds what `names` stand for when `given` is passed for `wanted`.
    fn infer(
        &self,
        wanted: &Type,
        given: &Typed,
        names: &[String],
        found: &mut Vec<(String, Typed)>,
    ) {
        let given = self.settled(given);
        match (wanted, &given.ty) {
            (Type::Named { name, args, .. }, _) if args.is_empty() && names.contains(name) => {
                if !found.iter().any(|(n, _)| n == name) {
                    found.push((name.clone(), given));
                }
            }
            (Type::Wrapped(wanted), Type::Wrapped(inner)) => {
                self.infer(wanted, &given.part(inner), names, found);
            }
            // `@x` for a `T->` has the type of `x` here.
            (Type::Wrapped(wanted), _) => self.infer(wanted, &given, names, found),
            (_, Type::Wrapped(inner)) => self.infer(wanted, &given.part(inner), names, found),
            (Type::Array(wanted), Type::Array(inner)) => {
                self.infer(wanted, &given.part(inner), names, found);
            }
            (Type::Named { args: wanted, .. }, Type::Named { args, .. }) => {
                for (wanted, arg) in wanted.iter().zip(args) {
                    self.infer(wanted, &given.part(arg), names, found);
                }
            }
            _ => {}
        }
    }

    /// `(raw next(it))`, `(<-p)`, `(x =>! Point->)`: what is in the brackets.
    fn grouped(
        &self,
        path: &Path,
        file: &FileNames,
        scope: usize,
        open: usize,
        close: usize,
    ) -> Option<Place> {
        let mut end = close;
        let mut depth = 0usize;
        let mut unwraps = file
            .token(open + 1)
            .is_some_and(|t| matches!(t, (SyntaxKind::Keyword, "relay")));
        for i in open + 1..close {
            match file.token(i)?.0 {
                SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => depth += 1,
                SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => {
                    depth = depth.saturating_sub(1);
                }
                _ if depth > 0 => {}
                SyntaxKind::CastWide | SyntaxKind::CastUnchecked => {
                    return Some(Place::Value(Typed {
                        path: path.to_path_buf(),
                        scope,
                        ty: file.cast(i)?.clone(),
                        with: Rc::default(),
                    }));
                }
                // A `?!`, `?|` or `??` gives what stands in front of it.
                SyntaxKind::TrapUnwrap
                | SyntaxKind::DefaultUnwrap
                | SyntaxKind::QuestionQuestion
                | SyntaxKind::QuestionQuestionBang => {
                    end = end.min(i);
                    unwraps = true;
                }
                // Arithmetic and comparisons have a built-in type.
                SyntaxKind::Plus
                | SyntaxKind::Minus
                | SyntaxKind::Star
                | SyntaxKind::Slash
                | SyntaxKind::EqEq
                | SyntaxKind::BangEq => return None,
                _ => {}
            }
        }
        let last = end.checked_sub(1)?;
        let Place::Value(mut value) = self.place(path, file, scope, last)? else {
            return None;
        };
        // A call has the type its function gives. What else is unwrapped is a
        // `Result<…>` that was kept.
        let is_call = opening(file, last).is_some_and(|open| callee(file, open).is_some());
        if unwraps && !is_call {
            value = self.settled(&value);
            if let Type::Named { name, args, .. } = &value.ty {
                if let Some(held) = args.first().filter(|_| name == "Result") {
                    value = value.part(held);
                }
            }
        }
        Some(Place::Value(value))
    }

    fn place_of(&self, target: &Target, with: Bound) -> Option<Place> {
        let file = self.file(&target.path)?;
        let decl = file.decls.get(target.decl)?;
        match decl.kind {
            DeclKind::Module => self.module_of(target).map(Place::Module),
            kind if names_a_type(kind) => Some(Place::Type(target.clone())),
            DeclKind::Variant => self.value_of_type(&Target::new(&target.path, decl.parent?), with),
            DeclKind::Global | DeclKind::Parameter | DeclKind::Local | DeclKind::Field => {
                if let Some(binding) = decl.binding {
                    return self.bound(&target.path, &file, decl.scope, &decl.name, binding);
                }
                Some(Place::Value(Typed {
                    path: target.path.clone(),
                    scope: decl.scope,
                    ty: decl.ty.clone()?,
                    with,
                }))
            }
            _ => None,
        }
    }

    /// What a name in a pattern stands for.
    fn bound(
        &self,
        path: &Path,
        file: &FileNames,
        scope: usize,
        name: &str,
        binding: Binding,
    ) -> Option<Place> {
        match binding {
            Binding::Field(owner) => {
                let Some(Place::Type(of)) = self.place(path, file, scope, owner) else {
                    return None;
                };
                self.place_of(&self.own_member(&of, name)?, Rc::default())
            }
            Binding::Payload {
                variant,
                place,
                picked,
            } => {
                let (_, name) = file.token(variant)?;
                let (variant, with) =
                    self.variant(path, file, scope, picked, name).or_else(|| {
                        let (meaning, with) = self.member(path, file, scope, variant, name);
                        Some((meaning.targets().into_iter().next()?, with))
                    })?;
                self.with_decl(&variant, |of, decl| {
                    let mut typed = typed_in(&variant, of, decl.payload.get(place)?);
                    typed.with = with;
                    Some(Place::Value(typed))
                })?
            }
        }
    }

    /// A value of the type a target declares.
    fn value_of_type(&self, of: &Target, with: Bound) -> Option<Place> {
        let file = self.file(&of.path)?;
        let decl = file.decls.get(of.decl)?;
        Some(Place::Value(Typed {
            path: of.path.clone(),
            scope: decl.scope,
            ty: Type::Named {
                name: decl.name.clone(),
                token: file.tokens_before(decl.name_span.start),
                args: Vec::new(),
            },
            with,
        }))
    }

    /// What the language calls the member a use names, such as `int64:len`.
    pub(crate) fn language_member(
        &self,
        path: &Path,
        file: &FileNames,
        index: usize,
    ) -> Option<&'static str> {
        let used = file.uses.get(index).filter(|u| u.role == Role::Member)?;
        let base = used.token.checked_sub(2)?;
        let Place::Value(value) = self.place(path, file, used.scope, base)? else {
            return None;
        };
        let Head::BuiltIn(word, _) = self.head(&value)? else {
            return None;
        };
        let name = file.text(&used.span);
        let mut members = built_in_members(&word).iter();
        members.find(|(n, _)| *n == name).map(|(_, code)| *code)
    }

    /// The names that can be written after the dot in front of `offset`, and
    /// those the language has there, or `None` when there is no dot or
    /// nothing is known about what it follows.
    pub fn members_at(&self, path: &Path, offset: usize) -> Option<Members> {
        let file = self.file(path)?;
        let dot = before_name(&file, offset).checked_sub(1)?;
        if !matches!(
            file.token(dot)?.0,
            SyntaxKind::Dot | SyntaxKind::QuestionDot
        ) {
            return None;
        }
        let scope = file.scope_at(offset);
        let head = match self.place(path, &file, scope, dot.checked_sub(1)?)? {
            Place::Module(module) => {
                let of = self.file(&module.path)?;
                let same = module.path == path;
                let found = of.decls.iter().enumerate().filter(|(_, d)| {
                    d.scope == module.scope && (d.is_pub || same) && in_module_scope(d.kind)
                });
                let found = found.map(|(decl, _)| Target::new(&module.path, decl));
                return Some(Members {
                    declared: found.collect(),
                    of_language: &[],
                });
            }
            Place::Type(of) => Head::Declared(of, Rc::default()),
            Place::Value(value) => self.head(&value)?,
        };
        let mut declared: Vec<Target> = Vec::new();
        let mut names = BTreeSet::new();
        for holder in self.holders(path, &head) {
            let Some(file) = self.file(&holder.path) else {
                continue;
            };
            for decl in file.members(holder.decl) {
                // The nearest of several, as `named_members` does.
                if names.insert(file.decls[decl].name.clone()) {
                    declared.push(Target::new(&holder.path, decl));
                }
            }
        }
        let of_language = match &head {
            Head::BuiltIn(word, _) => built_in_members(word),
            Head::Declared(..) => &[],
        };
        Some(Members {
            declared,
            of_language,
        })
    }

    /// The variants or errors that a `pick` arm being written at `offset` can
    /// name.
    pub(crate) fn picked_at(&self, path: &Path, offset: usize) -> Vec<Target> {
        self.picked(path, offset).unwrap_or_default()
    }

    fn picked(&self, path: &Path, offset: usize) -> Option<Vec<Target>> {
        let file = self.file(path)?;
        let is = |i: usize, kind: SyntaxKind| file.token(i).is_some_and(|t| t.0 == kind);
        // `pick (x) { … (`
        let pattern = before_name(&file, offset).checked_sub(1)?;
        let braces = is(pattern, SyntaxKind::LParen)
            .then(|| open_before(&file, pattern))
            .flatten()
            .filter(|&i| is(i, SyntaxKind::LBrace))?;
        let close = braces
            .checked_sub(1)
            .filter(|&i| is(i, SyntaxKind::RParen))?;
        let open = opening(&file, close)?;
        if file.token(open.checked_sub(1)?)? != (SyntaxKind::Keyword, "pick") {
            return None;
        }
        let scope = file.scope_at(file.token_start(open));
        let Place::Value(value) = self.place(path, &file, scope, close.checked_sub(1)?)? else {
            return None;
        };
        match self.head(&value)? {
            Head::Declared(of, _) => {
                let file = self.file(&of.path)?;
                let variants = file.members(of.decl);
                Some(variants.map(|i| Target::new(&of.path, i)).collect())
            }
            Head::BuiltIn(word, _) if word == "Error" => {
                let mut errors = self.visible_at(path, offset);
                errors.retain(|t| self.kind(t) == Some(DeclKind::Error));
                Some(errors)
            }
            Head::BuiltIn(..) => None,
        }
    }

    /// The fields that can still be written at `offset` in the braces of a
    /// struct literal, or `None` anywhere else.
    pub fn fields_at(&self, path: &Path, offset: usize) -> Option<Vec<Target>> {
        let file = self.file(path)?;
        let last = before_name(&file, offset).checked_sub(1)?;
        if !matches!(file.token(last)?.0, SyntaxKind::LBrace | SyntaxKind::Comma) {
            return None;
        }
        let mut depth = 0usize;
        let mut written = BTreeSet::new();
        let open = (0..=last).rev().find(|&i| match file.token(i) {
            Some((SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace, _)) => {
                depth += 1;
                false
            }
            Some((SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace, _)) => {
                let outermost = depth == 0;
                depth = depth.saturating_sub(1);
                outermost
            }
            Some((SyntaxKind::Colon, _)) if depth == 0 => {
                if let Some((_, name)) = i.checked_sub(1).and_then(|i| file.token(i)) {
                    written.insert(name.to_owned());
                }
                false
            }
            _ => false,
        })?;
        if file.token(open)?.0 != SyntaxKind::LBrace {
            return None;
        }
        let owner = open.checked_sub(1)?;
        let Place::Type(of) = self.place(path, &file, file.scope_at(offset), owner)? else {
            return None;
        };
        let file = self.file(&of.path)?;
        if file.decls[of.decl].kind != DeclKind::Struct {
            return None;
        }
        Some(
            file.members(of.decl)
                .filter(|&i| !written.contains(&file.decls[i].name))
                .map(|decl| Target::new(&of.path, decl))
                .collect(),
        )
    }

    /// Every name that can be written on its own at `offset`, the nearest
    /// declaration of each.
    pub fn visible_at(&self, path: &Path, offset: usize) -> Vec<Target> {
        let Some(file) = self.file(path) else {
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        let mut found = Vec::new();
        let mut next = Some(file.scope_at(offset));
        while let Some(index) = next {
            let Some(scope) = file.scopes.get(index) else {
                break;
            };
            if scope.kind != ScopeKind::Members {
                for (decl, d) in file.decls.iter().enumerate().rev() {
                    if d.scope == index
                        && d.visible_from <= offset
                        && (in_module_scope(d.kind) || d.kind == DeclKind::Macro)
                        && d.kind != DeclKind::Label
                        && seen.insert(d.name.clone())
                    {
                        found.push(Target::new(path, decl));
                    }
                }
            }
            if scope.kind == ScopeKind::Module {
                let mut modules = BTreeSet::new();
                let mut brought = Vec::new();
                for import in file.imports.iter().filter(|i| i.scope == index) {
                    self.brought_in(path, &file, import, &mut modules, &mut brought);
                }
                let prelude = prelude().decls.iter().enumerate().filter(|(_, d)| {
                    // `npk_…` is there for the code the compiler writes.
                    d.is_pub && d.scope == 0 && !d.name.starts_with("npk_")
                });
                brought.extend(prelude.map(|(i, _)| Target::new(Path::new(PRELUDE), i)));
                for target in brought {
                    if self.with_decl(&target, |_, d| seen.insert(d.name.clone())) == Some(true) {
                        found.push(target);
                    }
                }
                break;
            }
            next = scope.parent;
        }
        found
    }

    /// Adds every declaration one import makes usable by its own name.
    fn brought_in(
        &self,
        path: &Path,
        file: &FileNames,
        import: &Import,
        seen: &mut BTreeSet<ModuleAt>,
        found: &mut Vec<Target>,
    ) {
        match &import.taken {
            Taken::Whole(_) => {}
            Taken::Names(names) => found.extend(
                names
                    .iter()
                    .filter_map(|n| self.taken(path, file, import, n, &mut BTreeSet::new())),
            ),
            Taken::All => {
                let Some(module) = self.imported_module(path, file, import) else {
                    return;
                };
                let Some(of) = self.file(&module.path) else {
                    return;
                };
                if !seen.insert(module.clone()) {
                    return;
                }
                for (i, d) in of.decls.iter().enumerate() {
                    if d.scope == module.scope
                        && in_module_scope(d.kind)
                        && (d.is_pub || is_extern(&of, d.parent))
                    {
                        found.push(Target::new(&module.path, i));
                    }
                }
                let passed_on = of
                    .imports
                    .iter()
                    .filter(|i| i.is_pub && i.scope == module.scope);
                for passed in passed_on {
                    self.brought_in(&module.path, &of, passed, seen, found);
                }
            }
        }
    }

    /// The call around `offset`.
    pub fn call_at(&self, path: &Path, offset: usize) -> Option<Call> {
        let file = self.file(path)?;
        let mut depth = 0usize;
        let mut argument = 0usize;
        for i in (0..file.tokens_before(offset)).rev() {
            match file.token(i)?.0 {
                SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => depth += 1,
                SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace if depth > 0 => {
                    depth -= 1;
                }
                SyntaxKind::Comma if depth == 0 => argument += 1,
                SyntaxKind::Semi | SyntaxKind::LBrace if depth == 0 => return None,
                SyntaxKind::LBracket => argument = 0,
                SyntaxKind::LParen => {
                    let found = callee(&file, i).and_then(|callee| {
                        let used = file.uses.iter().position(|u| u.token == callee)?;
                        let targets = self.meaning(path, &file, used).targets();
                        let target = targets
                            .into_iter()
                            .find(|t| self.with_decl(t, |_, d| d.params.is_some()) == Some(true))?;
                        let base = callee.checked_sub(2).filter(|_| follows_dot(&file, callee));
                        let base =
                            base.and_then(|i| self.place(path, &file, file.uses[used].scope, i));
                        Some(Call {
                            has_receiver: matches!(base, Some(Place::Value(_)))
                                && self.kind(&target) == Some(DeclKind::Function),
                            target,
                            argument,
                        })
                    });
                    if found.is_some() {
                        return found;
                    }
                    // Brackets around a part of an argument.
                    argument = 0;
                }
                _ => {}
            }
        }
        None
    }

    /// The declarations that are one with `target`: a trait's method or
    /// associated type and every `impl` of it among `files`.
    pub(crate) fn family(&self, files: &[PathBuf], target: &Target) -> BTreeSet<Target> {
        let mut family = BTreeSet::from([target.clone()]);
        let method = self.with_decl(target, |file, decl| {
            let shared = matches!(decl.kind, DeclKind::Function | DeclKind::AssocType);
            let parent = decl.parent.filter(|_| shared)?;
            let holder = Target::new(&target.path, parent);
            let of = match file.decls[parent].kind {
                DeclKind::Trait => holder,
                DeclKind::Impl => self.trait_of(&holder)?,
                _ => return None,
            };
            Some((of, decl.name.clone()))
        });
        let Some(Some((of, name))) = method else {
            return family;
        };
        family.extend(self.own_member(&of, &name));
        for path in files {
            if !self.mentions(path, &name) {
                continue;
            }
            let Some(file) = self.file(path) else {
                continue;
            };
            for &i in file.named(&name) {
                let Some(parent) = file.decls[i].parent else {
                    continue;
                };
                if file.decls[parent].kind == DeclKind::Impl
                    && self.trait_of(&Target::new(path, parent)).as_ref() == Some(&of)
                {
                    family.insert(Target::new(path, i));
                }
            }
        }
        family
    }

    fn trait_of(&self, holder: &Target) -> Option<Target> {
        self.with_decl(holder, |file, decl| {
            self.declared(&typed_in(holder, file, decl.traits.first()?))
        })?
    }

    /// The type or the trait that a member belongs to.
    pub(crate) fn holder(&self, member: &Target) -> Option<Head> {
        let parent = self.with_decl(member, |_, d| d.parent)??;
        self.holder_of(&Target::new(&member.path, parent))
    }

    /// Resolves a member scope's owning declaration (`impl`, `struct`, `trait`,
    /// `enum`) to its `Head`.
    pub(crate) fn holder_of(&self, holder: &Target) -> Option<Head> {
        match self.kind(holder)? {
            DeclKind::Impl => self.with_decl(holder, |file, decl| {
                self.head(&typed_in(holder, file, decl.ty.as_ref()?))
            })?,
            _ => Some(Head::Declared(holder.clone(), Rc::default())),
        }
    }

    /// Whether `path` declares an `impl` that applies to `of`.
    pub(crate) fn has_impl_for(&self, path: &Path, of: &Head) -> bool {
        let here = self.impls(path);
        !here.every.is_empty()
            || match of {
                Head::Declared(target, _) => here.declared.contains_key(target),
                Head::BuiltIn(word, _) => here.built_in.contains_key(word),
            }
    }

    /// Types implementing `trait_target` and subtraits extending it across
    /// `files`.
    pub(crate) fn trait_implementors(&self, files: &[PathBuf], trait_target: &Target) -> Vec<Head> {
        let mut heads = Vec::new();
        let mut seen_declared = BTreeSet::new();
        let mut seen_builtin = BTreeSet::new();
        let mut seen_traits = BTreeSet::from([trait_target.clone()]);
        let mut open = vec![trait_target.clone()];
        let mut push_head = |head: Head| {
            let fresh = match &head {
                Head::Declared(target, _) => seen_declared.insert(target.clone()),
                Head::BuiltIn(word, _) => seen_builtin.insert(word.clone()),
            };
            if fresh {
                heads.push(head);
            }
        };
        while let Some(tr) = open.pop() {
            for path in self.importers(files, &tr.path) {
                let Some(file) = self.file(&path) else {
                    continue;
                };
                for (i, decl) in file.decls.iter().enumerate() {
                    let here = Target::new(&path, i);
                    if decl.kind == DeclKind::Impl && self.trait_of(&here).as_ref() == Some(&tr) {
                        if let Some(head) = self.holder_of(&here) {
                            push_head(head);
                        }
                    } else if matches!(
                        decl.kind,
                        DeclKind::Trait | DeclKind::Struct | DeclKind::Enum
                    ) && decl.traits.iter().any(|ty| {
                        let typed = if decl.kind == DeclKind::Trait {
                            typed_outside(&here, &file, ty)
                        } else {
                            typed_in(&here, &file, ty)
                        };
                        self.declared(&typed).as_ref() == Some(&tr)
                    }) {
                        push_head(Head::Declared(here.clone(), Rc::default()));
                        if decl.kind == DeclKind::Trait && seen_traits.insert(here.clone()) {
                            open.push(here);
                        }
                    }
                }
            }
        }
        heads
    }
}

/// A type written in the header or among the parameters of a declaration.
fn typed_in(at: &Target, file: &FileNames, ty: &Type) -> Typed {
    Typed {
        path: at.path.clone(),
        scope: inner_scope(file, at.decl),
        ty: ty.clone(),
        with: Rc::default(),
    }
}

/// A type of a declaration that is read where the declaration stands, so that
/// its names are the module's: a bound, a base of a trait, or what a trait gives
/// when an `impl` does not.
fn typed_outside(at: &Target, file: &FileNames, ty: &Type) -> Typed {
    let scope = file.decls.get(at.decl).map_or(0, |d| d.scope);
    Typed {
        scope: file.module_of(scope),
        ..typed_in(at, file, ty)
    }
}

/// The scope a declaration's own type parameters are in, or the one it is in
/// itself when it has none.
fn inner_scope(file: &FileNames, decl: usize) -> usize {
    file.scopes
        .iter()
        .position(|s| s.owner == Some(decl))
        .unwrap_or_else(|| file.decls.get(decl).map_or(0, |d| d.scope))
}

fn type_parameters(file: &FileNames, decl: usize) -> impl Iterator<Item = String> + '_ {
    let scope = inner_scope(file, decl);
    file.decls
        .iter()
        .filter(move |d| d.kind == DeclKind::TypeParameter && d.scope == scope)
        .map(|d| d.name.clone())
}

pub(crate) fn enclosing_function(file: &FileNames, scope: usize) -> Option<usize> {
    let mut next = Some(scope);
    while let Some(index) = next {
        let scope = file.scopes.get(index)?;
        if scope.kind == ScopeKind::Function {
            return scope.owner;
        }
        next = scope.parent;
    }
    None
}

/// The members a type of the language has besides what the prelude writes for
/// it, each with its type or, for a method, how it is called. `T` is what the
/// type holds. This follows `type_members.npk` of the compiler.
pub(crate) fn built_in_members(of: &str) -> &'static [(&'static str, &'static str)] {
    match of {
        "Result" => &[
            ("value", "T:value"),
            ("err", "Error:err"),
            ("is_error", "bool:is_error"),
        ],
        "Guard" | "RGuard" => &[("value", "T:value")],
        "OwnedFd" => &[("value", "fd:value")],
        "[]" => &[("len", "int64:len"), ("ptr", "T->:ptr")],
        "string" | "cstring" | "buffer" => &[
            ("len", "int64:len"),
            ("cap", "int64:cap"),
            ("ptr", "uint8->:ptr"),
        ],
        "trit" | "nit" => &[("len", "int64:len")],
        "tryte" => &[("len", "int64:len"), ("trit", "trit(i)")],
        "nyte" => &[("len", "int64:len"), ("nit", "nit(i)")],
        "simd" => &[
            ("len", "int64:len"),
            ("sum", "sum()"),
            ("min", "min()"),
            ("max", "max()"),
            ("all", "all()"),
            ("any", "any()"),
        ],
        "complex" => &[
            ("re", "re()"),
            ("im", "im()"),
            ("conj", "conj()"),
            ("abs2", "abs2()"),
            ("abs", "abs()"),
        ],
        "atomic" => &[
            ("load", "load()"),
            ("store", "store(v)"),
            ("swap", "swap(v)"),
            ("fetch_add", "fetch_add(v)"),
            ("fetch_sub", "fetch_sub(v)"),
            ("compare_exchange", "compare_exchange(expected, desired)"),
        ],
        "arena" => &[
            ("alloc", "alloc()"),
            ("get", "get(handle)"),
            ("put", "put(handle, v)"),
            ("free", "free(handle)"),
            ("reset", "reset()"),
            ("destroy", "destroy()"),
        ],
        "shared_arena" => &[
            ("alloc", "alloc(v)"),
            ("get", "get(handle)"),
            ("destroy", "destroy()"),
        ],
        "Mutex" => &[("acquire", "acquire(deadline)")],
        "RwLock" => &[("read", "read(deadline)"), ("write", "write(deadline)")],
        "CondVar" => &[
            ("signal", "signal()"),
            ("broadcast", "broadcast()"),
            ("timedwait", "timedwait(guard, deadline)"),
        ],
        "Barrier" => &[("arrive", "arrive(deadline)")],
        "Channel" => &[
            ("send", "send(v, deadline)"),
            ("recv", "recv(deadline)"),
            ("close", "close()"),
        ],
        word if word.starts_with("frac") => {
            &[("whole", "whole"), ("num", "num"), ("denom", "denom")]
        }
        word if word.starts_with("tfp") || word == "dim256" => {
            &[("floor", "floor()"), ("trunc", "trunc()")]
        }
        _ => &[],
    }
}

/// Whether a type of the language does nothing but what it does by itself: no
/// method and no function of a module is looked for behind such a value.
fn has_no_other_calls(of: &str) -> bool {
    matches!(
        of,
        "arena"
            | "shared_arena"
            | "atomic"
            | "Channel"
            | "Mutex"
            | "RwLock"
            | "CondVar"
            | "Barrier"
    )
}

/// The parameters of a function, in order.
fn parameters(file: &FileNames, function: usize) -> impl Iterator<Item = &Decl> {
    let inside = inner_scope(file, function);
    file.decls
        .iter()
        .skip(function)
        .filter(move |d| d.kind == DeclKind::Parameter && d.scope == inside)
}

/// What a macro of the module declares as `name`: used as an item, the macro
/// makes it a declaration of the module.
fn emitted(path: &Path, file: &FileNames, module: usize, name: &str) -> Option<Target> {
    let decl = file.named(name).iter().copied().find(|&i| {
        let decl = &file.decls[i];
        in_module_scope(decl.kind)
            && !decl.kind.is_local()
            && file.is_emitted(i)
            && file.module_of(decl.scope) == module
    })?;
    Some(Target::new(path, decl))
}

/// Whether a declaration can be meant by its name alone.
fn in_module_scope(kind: DeclKind) -> bool {
    !matches!(
        kind,
        DeclKind::Impl
            | DeclKind::Extern
            | DeclKind::Macro
            | DeclKind::Field
            | DeclKind::Variant
            | DeclKind::AssocType
    )
}

fn names_a_type(kind: DeclKind) -> bool {
    matches!(
        kind,
        DeclKind::Struct
            | DeclKind::Enum
            | DeclKind::Trait
            | DeclKind::TypeParameter
            | DeclKind::AssocType
    )
}

pub(crate) fn in_prelude(name: &str) -> Option<Target> {
    let file = prelude();
    file.named(name)
        .iter()
        .find(|&&i| {
            let decl = &file.decls[i];
            decl.scope == 0 && decl.is_pub && in_module_scope(decl.kind)
        })
        .map(|&decl| Target::new(Path::new(PRELUDE), decl))
}

pub(crate) fn is_extern(file: &FileNames, parent: Option<usize>) -> bool {
    parent.is_some_and(|p| file.decls[p].kind == DeclKind::Extern)
}

/// The name a file's errors go by: `digits` for `digits.npk` and for
/// `digits/mod.npk`.
pub(crate) fn module_name(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_string_lossy();
    if stem == "mod" {
        return Some(path.parent()?.file_name()?.to_string_lossy().into_owned());
    }
    Some(stem.into_owned())
}

fn follows_dot(file: &FileNames, token: usize) -> bool {
    matches!(
        token.checked_sub(1).and_then(|i| file.token(i)),
        Some((SyntaxKind::Dot | SyntaxKind::QuestionDot, _))
    )
}

/// How many tokens stand before the name that is being typed at `offset`.
fn before_name(file: &FileNames, offset: usize) -> usize {
    let count = file.tokens_before(offset);
    let typed = count.checked_sub(1).is_some_and(|i| {
        matches!(
            file.token(i),
            Some((SyntaxKind::Ident | SyntaxKind::Keyword, _))
        ) && file.token_end(i) >= offset
    });
    count - usize::from(typed)
}

/// The bracket that is open in front of token `i`.
fn open_before(file: &FileNames, i: usize) -> Option<usize> {
    let mut depth = 0usize;
    for j in (0..i).rev() {
        match file.token(j)?.0 {
            SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => depth += 1,
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => {
                if depth == 0 {
                    return Some(j);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// The token that opens the bracket closed at `close`.
pub(crate) fn opening(file: &FileNames, close: usize) -> Option<usize> {
    let mut depth = 0usize;
    for i in (0..=close).rev() {
        match file.token(i)?.0 {
            SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => depth += 1,
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The name of the function whose arguments open at `open`.
pub(crate) fn callee(file: &FileNames, open: usize) -> Option<usize> {
    let before = open.checked_sub(1)?;
    match file.token(before)?.0 {
        SyntaxKind::Ident => Some(before),
        // `list_init::<Point>(…)`
        SyntaxKind::RAngle => (0..before)
            .rev()
            .take(200)
            .find(|&i| file.type_arguments(i).is_some()),
        _ => None,
    }
}

/// The last token of each argument in the brackets that open at `open`.
fn argument_ends(file: &FileNames, open: usize) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut depth = 0usize;
    let mut i = open + 1;
    while let Some((kind, _)) = file.token(i) {
        match kind {
            SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => depth += 1,
            SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            SyntaxKind::Comma if depth == 0 => ends.push(i - 1),
            SyntaxKind::Semi if depth == 0 => break,
            _ => {}
        }
        i += 1;
    }
    if i > open + 1 {
        ends.push(i - 1);
    }
    ends
}
