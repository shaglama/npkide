//! Files as an editor sees them: what is open in it, laid over the disk.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use nitpick_hir::is_filled_by_tools;
use nitpick_syntax::file_imports;

use crate::editor::Kind;
use crate::file::{DeclKind, FileNames, Span};
use crate::project::{normalise, Files};

/// The text and the names of files on disk, kept from one question to the
/// next. A file is read again when its time or its length has changed.
#[derive(Debug)]
pub struct Store {
    /// The most files that are listed.
    max_files: usize,
    disk: Mutex<Disk>,
    /// What each file declares, which is little and is kept for all of them.
    symbols: Mutex<HashMap<PathBuf, (Stamp, Symbols)>>,
    /// Where the imports of each file may lead, kept for the same reason.
    imports: Mutex<HashMap<PathBuf, (Stamp, Imports)>>,
    listed: Mutex<Option<Listed>>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            max_files: 20_000,
            disk: Mutex::default(),
            symbols: Mutex::default(),
            imports: Mutex::default(),
            listed: Mutex::default(),
        }
    }
}

/// When a file was last written, and its length.
type Stamp = (SystemTime, u64);

type Symbols = Arc<Vec<Symbol>>;

type Imports = Arc<[PathBuf]>;

/// A declaration that is not local to a function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub kind: Kind,
    pub is_pub: bool,
    /// Its place in [`FileNames::decls`].
    pub decl: usize,
    pub span: Span,
    /// The type, `impl` or inline module it is written in.
    pub container: Option<String>,
}

fn symbols_of(file: &FileNames) -> Vec<Symbol> {
    let listed = |i: usize, kind: DeclKind| {
        !kind.is_local()
            && !matches!(kind, DeclKind::Impl | DeclKind::Extern)
            && !file.is_emitted(i)
    };
    file.decls
        .iter()
        .enumerate()
        .filter(|(i, d)| listed(*i, d.kind))
        .map(|(decl, d)| Symbol {
            name: d.name.clone(),
            kind: Kind::of(file, d),
            is_pub: d.is_pub,
            decl,
            span: d.name_span.clone(),
            container: d
                .parent
                .and_then(|p| file.decls.get(p))
                .filter(|p| p.kind != DeclKind::Extern)
                .map(|p| p.name.clone()),
        })
        .collect()
}

#[derive(Debug, Default)]
struct Disk {
    held: HashMap<PathBuf, Held>,
    weight: usize,
    clock: u64,
}

#[derive(Debug)]
struct Held {
    stamp: Stamp,
    body: Body,
    used: u64,
}

#[derive(Debug, Clone)]
enum Body {
    Text(Arc<str>),
    Names(Arc<FileNames>),
}

impl Body {
    fn text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::Names(names) => &names.source,
        }
    }

    /// Roughly the bytes it takes: the names of a file are some twenty times
    /// its text.
    fn weight(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Names(names) => names.source.len() * 20,
        }
    }
}

/// The longest file that is read. The compiler's own largest is 1.6 MB.
const MAX_FILE: u64 = 16 * 1024 * 1024;

/// What the store may hold before it drops what was not asked for lately.
const MAX_WEIGHT: usize = 256 * 1024 * 1024;

#[derive(Debug)]
struct Listed {
    at: Instant,
    folders: Vec<PathBuf>,
    found: Arc<Listing>,
}

/// The Nitpick files below some folders.
#[derive(Debug, Default)]
pub struct Listing {
    pub files: Vec<PathBuf>,
    /// There are more files than are looked at.
    pub incomplete: bool,
    /// A directory or entry that could not be inspected.
    pub unreadable: Option<PathBuf>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Store {
    /// Reads a file again the next time it is asked for, whatever its time
    /// says, and looks for new files.
    pub fn forget(&self, path: &Path) {
        self.drop_file(path);
        *locked(&self.listed) = None;
    }

    fn drop_file(&self, path: &Path) {
        let mut disk = locked(&self.disk);
        if let Some(held) = disk.held.remove(path) {
            disk.weight = disk.weight.saturating_sub(held.body.weight());
        }
        locked(&self.symbols).remove(path);
        locked(&self.imports).remove(path);
    }

    /// The Nitpick files below `folders`. What was found is good for a second:
    /// one keystroke asks several questions.
    pub fn list(&self, folders: &[PathBuf]) -> Arc<Listing> {
        self.list_files(folders, false)
    }

    /// A rename must see even an unannounced file created since completion.
    pub(crate) fn list_files(&self, folders: &[PathBuf], refresh: bool) -> Arc<Listing> {
        let mut listed = locked(&self.listed);
        if let Some(last) = listed.as_ref() {
            if !refresh && last.folders == folders && last.at.elapsed() < Duration::from_secs(1) {
                return Arc::clone(&last.found);
            }
        }
        let found = Arc::new(source_files(folders, self.max_files));
        *listed = Some(Listed {
            at: Instant::now(),
            folders: folders.to_vec(),
            found: Arc::clone(&found),
        });
        found
    }

    /// The time and length of a file that can be read.
    fn stamp(&self, path: &Path) -> Option<Stamp> {
        // A path that is not absolute would be read from wherever the server
        // was started.
        let meta = path
            .is_absolute()
            .then(|| std::fs::metadata(path).ok())
            .flatten()
            .filter(|m| m.is_file() && m.len() <= MAX_FILE);
        let Some(meta) = meta else {
            self.drop_file(path);
            return None;
        };
        Some((meta.modified().ok()?, meta.len()))
    }

    fn body(&self, path: &Path) -> Option<(Stamp, Body)> {
        let stamp = self.stamp(path)?;
        {
            let mut disk = locked(&self.disk);
            disk.clock += 1;
            let clock = disk.clock;
            if let Some(held) = disk.held.get_mut(path).filter(|h| h.stamp == stamp) {
                held.used = clock;
                return Some((stamp, held.body.clone()));
            }
        }
        // The compiler does not mind bytes in a comment that are no UTF-8.
        // Each of them takes one column, as it does in an editor.
        let text = match String::from_utf8(std::fs::read(path).ok()?) {
            Ok(text) => text,
            Err(other) => String::from_utf8_lossy(other.as_bytes()).into_owned(),
        };
        let body = Body::Text(text.into());
        self.hold(path, stamp, body.clone());
        Some((stamp, body))
    }

    fn hold(&self, path: &Path, stamp: Stamp, body: Body) {
        let mut disk = locked(&self.disk);
        disk.clock += 1;
        let used = disk.clock;
        disk.weight += body.weight();
        let before = disk
            .held
            .insert(path.to_path_buf(), Held { stamp, body, used });
        if let Some(before) = before {
            disk.weight = disk.weight.saturating_sub(before.body.weight());
        }
        if disk.weight > MAX_WEIGHT {
            disk.shrink(MAX_WEIGHT / 4 * 3);
        }
    }

    fn names(&self, path: &Path) -> Option<Arc<FileNames>> {
        let (stamp, text) = match self.body(path)? {
            (_, Body::Names(names)) => return Some(names),
            (stamp, Body::Text(text)) => (stamp, text),
        };
        let names = Arc::new(FileNames::read(&*text));
        self.hold(path, stamp, Body::Names(Arc::clone(&names)));
        Some(names)
    }

    fn mentions(&self, path: &Path, word: &str) -> bool {
        self.body(path)
            .is_some_and(|(_, b)| b.text().contains(word))
    }

    /// The files that a file on disk may import.
    fn imports(&self, path: &Path) -> Option<Imports> {
        let stamp = self.stamp(path)?;
        if let Some((read, imports)) = locked(&self.imports).get(path) {
            if *read == stamp {
                return Some(Arc::clone(imports));
            }
        }
        let (stamp, body) = self.body(path)?;
        let imports: Imports = may_import(path, body.text()).into();
        locked(&self.imports).insert(path.to_path_buf(), (stamp, Arc::clone(&imports)));
        Some(imports)
    }

    fn symbols(&self, path: &Path) -> Option<Symbols> {
        let stamp = self.stamp(path)?;
        if let Some((read, symbols)) = locked(&self.symbols).get(path) {
            if *read == stamp {
                return Some(Arc::clone(symbols));
            }
        }
        // The names of every file of a project are not kept for this: they
        // would push out those of the program that is being worked on.
        let (stamp, body) = self.body(path)?;
        let symbols = match body {
            Body::Names(names) => symbols_of(&names),
            Body::Text(text) => symbols_of(&FileNames::read(&*text)),
        };
        let symbols = Arc::new(symbols);
        locked(&self.symbols).insert(path.to_path_buf(), (stamp, Arc::clone(&symbols)));
        Some(symbols)
    }

    /// Reads what many files declare, several of them at a time.
    pub fn read_symbols(&self, files: &[PathBuf]) {
        const WORKERS: usize = 4;
        let next = std::sync::atomic::AtomicUsize::new(0);
        let unread: Vec<&PathBuf> = {
            let known = locked(&self.symbols);
            files.iter().filter(|p| !known.contains_key(*p)).collect()
        };
        let work = || {
            while let Some(path) =
                unread.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
            {
                self.symbols(path);
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..WORKERS.min(unread.len() / 16) {
                scope.spawn(work);
            }
            work();
        });
    }
}

impl Disk {
    /// Drops what was used longest ago until no more than `weight` is held.
    fn shrink(&mut self, weight: usize) {
        let mut oldest: Vec<(u64, PathBuf)> = self
            .held
            .iter()
            .map(|(path, held)| (held.used, path.clone()))
            .collect();
        oldest.sort_unstable();
        for (_, path) in oldest {
            if self.weight <= weight {
                break;
            }
            if let Some(held) = self.held.remove(&path) {
                self.weight = self.weight.saturating_sub(held.body.weight());
            }
        }
    }
}

/// The Nitpick files below `folders`, those near the top first.
///
/// Folders with a hidden name and the ones that builds and package managers
/// fill hold no source of the project. Links are not followed: one that leads
/// back up would never end.
fn source_files(folders: &[PathBuf], max_files: usize) -> Listing {
    const MAX_ENTRIES: usize = 100_000;
    let mut found = Listing::default();
    let mut entries_left = MAX_ENTRIES;
    let mut open: VecDeque<PathBuf> = folders.iter().cloned().collect();
    while let Some(folder) = open.pop_front() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            found.unreadable.get_or_insert(folder);
            continue;
        };
        let mut below = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else {
                found.unreadable.get_or_insert_with(|| folder.clone());
                continue;
            };
            if entries_left == 0 || found.files.len() >= max_files {
                found.incomplete = true;
                break;
            }
            entries_left -= 1;
            let (Ok(kind), name) = (entry.file_type(), entry.file_name()) else {
                found.unreadable.get_or_insert_with(|| entry.path());
                continue;
            };
            if kind.is_dir() {
                if passed_over(&folder, &name.to_string_lossy()).is_none() {
                    below.push(entry.path());
                }
            } else if kind.is_file() && name.to_string_lossy().ends_with(".npk") {
                found.files.push(entry.path());
            }
        }
        if found.incomplete {
            break;
        }
        below.sort_unstable();
        open.extend(below);
    }
    found.files.sort_unstable();
    // One folder can be open together with one above it.
    found.files.dedup();
    found
}

/// Why the folder `name` in `parent` is not looked through for source.
pub(crate) fn passed_over(parent: &Path, name: &str) -> Option<String> {
    if name.starts_with('.') {
        return Some(format!("lies in the hidden folder `{name}`"));
    }
    is_filled_by_tools(name, |top| parent.join(top).exists())
        .then(|| format!("lies in `{name}`, which other programs fill"))
}

/// The same import paths as compiler staging, including comments between
/// tokens, escaped filenames and the empty body form of a sibling module.
fn may_import(path: &Path, text: &str) -> Vec<PathBuf> {
    let Some(folder) = path.parent() else {
        return Vec::new();
    };
    let mut found: Vec<_> = file_imports(text)
        .into_iter()
        .map(|written| normalise(&folder.join(written)))
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// The files that are open in an editor, with the text it shows. A copy
/// shares what was read of them.
#[derive(Debug, Clone, Default)]
pub struct OpenFiles(BTreeMap<PathBuf, Arc<OpenFile>>);

#[derive(Debug)]
struct OpenFile {
    text: String,
    names: OnceLock<Arc<FileNames>>,
}

impl OpenFile {
    fn new(text: String) -> Arc<Self> {
        Arc::new(Self {
            text,
            names: OnceLock::new(),
        })
    }
}

impl OpenFiles {
    pub fn set(&mut self, path: PathBuf, text: impl Into<String>) {
        self.0.insert(path, OpenFile::new(text.into()));
    }

    /// These files and no others are open. A file whose text is the same as
    /// here is not read again.
    pub fn now(&self, files: impl IntoIterator<Item = (PathBuf, String)>) -> Self {
        let kept = |path: &Path, text: &str| self.0.get(path).filter(|open| open.text == text);
        let open = files.into_iter().map(|(path, text)| {
            let file = match kept(&path, &text) {
                Some(open) => Arc::clone(open),
                None => OpenFile::new(text),
            };
            (path, file)
        });
        Self(open.collect())
    }

    pub fn close(&mut self, path: &Path) {
        self.0.remove(path);
    }

    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.0.keys()
    }

    pub fn text(&self, path: &Path) -> Option<&str> {
        self.0.get(path).map(|open| open.text.as_str())
    }

    fn names(&self, path: &Path) -> Option<Arc<FileNames>> {
        let open = self.0.get(path)?;
        let names = open
            .names
            .get_or_init(|| Arc::new(FileNames::read(open.text.as_str())));
        Some(Arc::clone(names))
    }
}

/// The disk with the open files laid over it.
#[derive(Debug, Clone, Copy)]
pub struct View<'a> {
    pub store: &'a Store,
    pub open: &'a OpenFiles,
}

impl View<'_> {
    /// Hands the text of a file to `read`, without reading its names.
    pub fn with_text<T>(&self, path: &Path, read: impl FnOnce(&str) -> T) -> Option<T> {
        match self.open.text(path) {
            Some(text) => Some(read(text)),
            None => self.store.body(path).map(|(_, body)| read(body.text())),
        }
    }

    /// The files that a file may import, found by a glance at its text.
    pub(crate) fn imports(&self, path: &Path) -> Option<Imports> {
        match self.open.text(path) {
            Some(text) => Some(may_import(path, text).into()),
            None => self.store.imports(path),
        }
    }

    /// Whether there is a file at `path`, open or on disk, even if it is too
    /// large or unreadable (so callers such as rename can detect that it could
    /// not be read instead of silently ignoring it).
    pub(crate) fn exists(&self, path: &Path) -> bool {
        if self.open.text(path).is_some() {
            return true;
        }
        if !path.is_absolute() {
            return false;
        }
        match std::fs::metadata(path) {
            Ok(meta) => meta.is_file(),
            Err(e) => e.kind() == std::io::ErrorKind::PermissionDenied,
        }
    }

    /// What a file declares outside its functions.
    pub fn symbols(&self, path: &Path) -> Option<Arc<Vec<Symbol>>> {
        match self.open.names(path) {
            Some(file) => Some(Arc::new(symbols_of(&file))),
            None => self.store.symbols(path),
        }
    }
}

impl Files for View<'_> {
    fn file(&self, path: &Path) -> Option<Arc<FileNames>> {
        self.open.names(path).or_else(|| self.store.names(path))
    }

    fn mentions(&self, path: &Path, word: &str) -> bool {
        match self.open.0.get(path) {
            Some(open) => open.text.contains(word),
            None => self.store.mentions(path, word),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn declares(view: View<'_>, path: &Path, name: &str) -> bool {
        view.file(path).is_some_and(|f| !f.named(name).is_empty())
    }

    #[test]
    fn a_changed_file_is_read_again_and_an_open_one_wins() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("a.npk");
        let store = Store::default();
        let mut open = OpenFiles::default();
        fs::write(&path, "mod:a;\nerror:One;\n")?;
        let view = View {
            store: &store,
            open: &open,
        };
        assert!(view.mentions(&path, "One") && !view.mentions(&path, "Two"));
        assert!(declares(view, &path, "One"));
        // The same file is not read twice.
        let names = |view: View<'_>| view.file(&path).map(|f| Arc::as_ptr(&f));
        assert_eq!(names(view), names(view));
        fs::write(&path, "mod:a;\nerror:Longer;\n")?;
        assert!(declares(view, &path, "Longer") && !declares(view, &path, "One"));
        // A change that keeps the length and the time is seen when told of.
        let time = fs::metadata(&path)?.modified()?;
        fs::write(&path, "mod:a;\nerror:Other1;\n")?;
        fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(time)?;
        assert!(declares(view, &path, "Longer"));
        store.forget(&path);
        assert!(declares(view, &path, "Other1"));

        open.set(path.clone(), "mod:a;\nerror:Typed;\n");
        let view = View {
            store: &store,
            open: &open,
        };
        assert!(declares(view, &path, "Typed") && view.mentions(&path, "Typed"));
        assert!(!view.mentions(&path, "Other1"));
        open.close(&path);
        fs::remove_file(&path)?;
        let view = View {
            store: &store,
            open: &open,
        };
        assert!(view.file(&path).is_none() && !view.mentions(&path, "Typed"));
        // A path of the server's own folder is nobody's file.
        assert!(view.file(Path::new("Cargo.toml")).is_none());
        Ok(())
    }

    #[test]
    fn only_a_file_with_other_text_is_read_again() {
        let paths = ["/a.npk", "/b.npk", "/c.npk"].map(PathBuf::from);
        let file = |i: usize, text: &str| (paths[i].clone(), text.to_owned());
        let before = OpenFiles::default().now([file(0, "mod:a;\n"), file(1, "mod:b;\n")]);
        let names = |open: &OpenFiles| paths.each_ref().map(|p| open.names(p));
        let read = names(&before);
        let now = before.now([file(0, "mod:a;\n"), file(2, "mod:c;\n")]);
        let [a, b, c] = names(&now);
        assert!(a
            .zip(read[0].clone())
            .is_some_and(|(x, y)| Arc::ptr_eq(&x, &y)));
        assert!(b.is_none() && c.is_some());
        let [a, ..] = names(&now.now([file(0, "mod:a2;\n")]));
        assert!(a.is_some_and(|a| a.source.contains("a2")));
    }

    #[test]
    fn what_was_not_used_lately_is_dropped() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Store::default();
        let text = "mod:a;\nerror:One;\n";
        for i in 0..20 {
            let path = tmp.path().join(format!("f{i}.npk"));
            fs::write(&path, text)?;
            assert!(store.names(&path).is_some());
        }
        let first = tmp.path().join("f0.npk");
        assert!(store.names(&first).is_some());
        let mut disk = locked(&store.disk);
        assert_eq!(disk.weight, 20 * 20 * text.len());
        disk.shrink(5 * 20 * text.len());
        assert_eq!(disk.held.len(), 5);
        assert!(disk.held.contains_key(&first));
        assert_eq!(disk.weight, 5 * 20 * text.len());
        Ok(())
    }

    #[test]
    fn source_files_are_found_and_build_output_is_not() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        for name in [
            "main.npk",
            "nitpick.toml",
            "src/deep/er/a.npk",
            "src/b.npk",
            "target/c.npk",
            ".cache/d.npk",
            "node_modules/x/e.npk",
            "notes.md",
            // Only where a project begins are these filled by its build.
            "src/target/f.npk",
            "tools/dist/g.npk",
            "tools/dist/deep/build/h.npk",
            "tools/web/package.json",
            "tools/web/dist/i.npk",
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap_or(root))?;
            fs::write(path, "")?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root, root.join("src/loop"))?;
        let store = Store::default();
        let list = |folders: &[PathBuf]| {
            let found = store.list(folders);
            assert!(!found.incomplete);
            let short = |p: &PathBuf| {
                p.strip_prefix(root)
                    .unwrap_or(p)
                    .display()
                    .to_string()
                    .replace('\\', "/")
            };
            found.files.iter().map(short).collect::<Vec<_>>()
        };
        let all = [
            "main.npk",
            "src/b.npk",
            "src/deep/er/a.npk",
            "src/target/f.npk",
            "tools/dist/deep/build/h.npk",
            "tools/dist/g.npk",
        ];
        assert_eq!(list(&[root.to_path_buf()]), all);
        // A folder inside another one adds nothing.
        assert_eq!(list(&[root.to_path_buf(), root.join("src")]), all);
        // A new file is found at once when the client tells of it.
        fs::write(root.join("new.npk"), "")?;
        store.forget(&root.join("new.npk"));
        assert_eq!(
            list(&[root.to_path_buf(), root.join("src")]).len(),
            all.len() + 1
        );
        Ok(())
    }

    #[test]
    fn file_imports_skip_the_header_and_keep_relative_paths() {
        let text = "mod:main;\nuse \"./a.npk\".*; use\n  \"../lib/b.npk\" as b;\n\
                    pub use \"/abs/c.npk\".{x};\nmod:shapes ;\nmod : apart;\n\
                    mod:inline = { use \"./\\x64.npk\".*; };\n\
                    reuse \"./no.npk\"; use core.math.*; use \"bare.npk\".*;\n\
                    use \"./cut.npk;\nuse";
        let found = may_import(Path::new("/p/src/main.npk"), text);
        let found: Vec<String> = found.iter().map(|p| p.display().to_string()).collect();
        assert_eq!(
            found,
            [
                "/abs/c.npk",
                "/p/lib/b.npk",
                "/p/src/a.npk",
                "/p/src/apart/mod.npk",
                "/p/src/apart.npk",
                "/p/src/d.npk",
                "/p/src/shapes/mod.npk",
                "/p/src/shapes.npk",
            ]
        );
    }

    /// The compiler takes a comment in Latin-1. Every byte that is no UTF-8 is
    /// one column in an editor, and so it is here.
    #[test]
    fn a_file_that_is_not_utf8_is_read_all_the_same() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("a.npk");
        fs::write(&path, b"mod:a;\n/* caf\xe9 \xe0 \xe9\xe8 */ error:One;\n")?;
        let store = Store::default();
        let open = OpenFiles::default();
        let view = View {
            store: &store,
            open: &open,
        };
        assert!(declares(view, &path, "One"));
        let column = view.with_text(&path, |text| {
            let at = text.find("One").unwrap_or(0);
            nitpick_syntax::LineIndex::new(text).position_utf16(at)
        });
        assert_eq!(column, Some((1, "/* cafe a ee */ error:".len() as u32)));
        Ok(())
    }

    /// A name that may be used in files nobody read is not renamed by halves.
    #[test]
    fn a_project_too_large_to_read_is_not_renamed_in() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let main = tmp.path().join("main.npk");
        let text = "mod:main;\nfunc:used = int32(int32:n) { pass n; };\n";
        fs::write(&main, text)?;
        fs::write(tmp.path().join("other.npk"), "")?;
        let folders = [tmp.path().to_path_buf()];
        let open = OpenFiles::default();
        let renamed = |max_files: usize, name: &str| {
            let store = Store {
                max_files,
                ..Store::default()
            };
            let editor = crate::Editor::new(&store, &open, &folders);
            let places = editor.rename(&main, text.find(name).unwrap_or(0), "x");
            places.map(|p| p.len())
        };
        assert_eq!(renamed(2, "used"), Ok(1));
        let refused = renamed(1, "used");
        assert!(
            refused.as_ref().is_err_and(|e| e.contains("too many")),
            "{refused:?}"
        );
        // A local is in its own file.
        assert_eq!(renamed(1, "n)"), Ok(2));
        // The name index cannot read the whole of this source file.
        fs::File::create(tmp.path().join("other.npk"))?.set_len(MAX_FILE + 1)?;
        assert!(renamed(2, "used").is_err_and(|why| why.contains("other.npk")));
        assert_eq!(renamed(2, "n)"), Ok(2));
        Ok(())
    }
}
