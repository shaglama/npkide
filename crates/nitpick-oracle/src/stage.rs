//! The private copy of a program that one compiler run reads.
//!
//! npkc finds an import by its path: `use "../lib/x.npk"` from the folder of
//! the file that says it, and `mod:name;` as `name.npk` or `name/mod.npk`
//! beside that file. The copy holds the files the entry reaches that way and
//! no others, each at its own absolute path below a folder that stands in for
//! `/`. An import that leaves the workspace, or that goes into a folder an
//! editor would not list (`.nitpick/`, `build/`), is found as it is on disk.
//!
//! An import written as an absolute path is the one kind that cannot be
//! copied: npkc opens the path it reads in the source. Such a file is read in
//! place, and so is whatever it imports.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};

use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_syntax::{lex, SyntaxKind};

/// The file whose folder npkc writes paths relative to, and which marks where
/// one package ends and the next begins. Only its presence is read.
const MANIFEST: &str = "nitpick.toml";

/// Collapses `.`, `..` and doubled slashes without looking at the disk, which
/// is how npkc turns an import into a path.
pub fn normalise(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            // Above `/` there is only `/`.
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// A path the compiler will look for.
#[derive(Debug, PartialEq, Eq)]
struct Import {
    path: PathBuf,
    /// The source writes the path from `/`, so npkc opens exactly that file.
    absolute: bool,
}

/// The files `source` imports, as the compiler would look for them from
/// `folder`, in the order the source names them.
fn imports(source: &str, folder: &Path) -> Vec<Import> {
    nitpick_syntax::file_imports(source)
        .into_iter()
        .map(|path| Import {
            absolute: path.is_absolute(),
            path: normalise(&folder.join(path)),
        })
        .collect()
}

/// True when the file declares a function called `name`.
fn declares_function(source: &str, name: &str) -> bool {
    let (tokens, _) = lex(source);
    let code: Vec<_> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    code.windows(3).any(|w| {
        w[0].text == "func"
            && w[0].kind == SyntaxKind::Keyword
            && w[1].kind == SyntaxKind::Colon
            && w[2].text == name
    })
}

fn io_error(what: &str, path: &Path, e: &std::io::Error) -> NitpickProtoError {
    NitpickProtoError::StorageOrIo {
        detail: format!("failed to {what} {}: {e}", path.display()),
    }
}

/// Only source is ever read, and only from a regular file: a pipe would never
/// end.
fn read_source(path: &Path) -> Option<Vec<u8>> {
    if path.extension().is_some_and(|e| e != "npk") || !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    // A quoted import can name an extensionless module. Only include it
    // when it has a module header, so unrelated files stay out of the copy.
    if path.extension().is_none() {
        let source = String::from_utf8_lossy(&bytes);
        let (tokens, _) = lex(&source);
        let mut code = tokens.iter().filter(|t| !t.kind.is_trivia());
        if code.next()?.text != "mod" || code.next()?.kind != SyntaxKind::Colon {
            return None;
        }
    }
    Some(bytes)
}

/// A file of a program, as it is on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub path: PathBuf,
    pub text: String,
}

/// The files the program rooted at `entry` is made of: the entry first, then
/// what it imports, directly or not. A file that cannot be read is left out.
pub fn program_files(entry: &Path) -> Vec<SourceFile> {
    let Ok(entry) = std::path::absolute(entry).map(|p| normalise(&p)) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    let mut seen = BTreeSet::from([entry.clone()]);
    let mut queue = VecDeque::from([entry]);
    while let Some(path) = queue.pop_front() {
        let Some(bytes) = read_source(&path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes).into_owned();
        for import in imports(&text, path.parent().unwrap_or(Path::new("/"))) {
            if seen.insert(import.path.clone()) {
                queue.push_back(import.path);
            }
        }
        files.push(SourceFile { path, text });
    }
    files
}

/// The folder npkc names files from when it compiles `entry` where it is.
pub fn names_from(entry: &Path) -> PathBuf {
    std::path::absolute(entry).map_or_else(
        |_| PathBuf::from("/"),
        |entry| shown_from(&normalise(&entry)),
    )
}

/// A file the run reads: where it really is, and the path npkc opens.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Opened {
    real: PathBuf,
    at: PathBuf,
}

#[derive(Debug)]
pub(crate) struct Stage {
    tmp: tempfile::TempDir,
    /// Stands in for `/`.
    mirror: PathBuf,
    workspace: PathBuf,
    /// The path to hand npkc.
    pub(crate) entry: PathBuf,
    /// The folder npkc writes the names of files relative to.
    shown_from: PathBuf,
    /// The files of each module name. Two files may share one.
    modules: BTreeMap<String, Vec<Opened>>,
}

impl Stage {
    /// Copies `entry` and everything it imports. `drafts` are unsaved texts by
    /// workspace path; they stand in for the files on disk.
    pub(crate) fn new(
        workspace_root: &Path,
        entry: &str,
        drafts: &BTreeMap<String, String>,
    ) -> ProtoResult<Self> {
        let tmp = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: format!("failed to create shadow dir: {e}"),
        })?;
        // The compiler compares paths as text, so a temporary folder reached
        // through a link has to be spelled one way throughout.
        let mirror = fs::canonicalize(tmp.path())
            .map_err(|e| io_error("resolve", tmp.path(), &e))?
            .join("root");
        let workspace = std::path::absolute(workspace_root)
            .map(|p| normalise(&p))
            .map_err(|e| io_error("resolve", workspace_root, &e))?;
        let drafts: BTreeMap<PathBuf, &str> = drafts
            .iter()
            .map(|(rel, text)| (normalise(&workspace.join(rel)), text.as_str()))
            .collect();
        let real_entry = normalise(&workspace.join(entry));
        let mut stage = Self {
            entry: in_mirror(&mirror, &real_entry),
            shown_from: PathBuf::new(),
            modules: BTreeMap::new(),
            workspace,
            mirror,
            tmp,
        };
        stage.copy_reached_from(real_entry, &drafts)?;
        stage.shown_from = shown_from(&stage.entry);
        Ok(stage)
    }

    /// Where the run's own output goes: beside the copy, never inside it.
    pub(crate) fn output_dir(&self) -> &Path {
        self.tmp.path()
    }

    fn copy_reached_from(
        &mut self,
        entry: PathBuf,
        drafts: &BTreeMap<PathBuf, &str>,
    ) -> ProtoResult<()> {
        let first = Opened {
            at: self.entry.clone(),
            real: entry,
        };
        let mut seen = BTreeSet::from([first.clone()]);
        let mut queue = VecDeque::from([first]);
        let mut manifests = BTreeSet::new();
        while let Some(file) = queue.pop_front() {
            let in_place = file.at == file.real;
            let draft = drafts.get(&file.real).filter(|_| !in_place);
            // What cannot be read is left out, and the compiler says so at
            // the import.
            let Some(bytes) = draft
                .map(|text| text.as_bytes().to_vec())
                .or_else(|| read_source(&file.real))
            else {
                continue;
            };
            let folder = file.real.parent().unwrap_or(Path::new("/")).to_path_buf();
            if !in_place {
                self.write(&file.at, &bytes)?;
                self.mark_manifests(&folder, drafts, &mut manifests)?;
            }
            let source = String::from_utf8_lossy(&bytes);
            for import in imports(&source, &folder) {
                let at = if in_place || import.absolute {
                    import.path.clone()
                } else {
                    in_mirror(&self.mirror, &import.path)
                };
                let next = Opened {
                    real: import.path,
                    at,
                };
                if seen.insert(next.clone()) {
                    queue.push_back(next);
                }
            }
            let module = if file.real.file_name().and_then(|n| n.to_str()) == Some("mod.npk") {
                file.real
                    .parent()
                    .and_then(Path::file_name)
                    .or_else(|| file.real.file_stem())
            } else {
                file.real.file_stem()
            };
            if let Some(stem) = module {
                self.modules
                    .entry(stem.to_string_lossy().into_owned())
                    .or_default()
                    .push(file);
            }
        }
        Ok(())
    }

    fn write(&self, at: &Path, bytes: &[u8]) -> ProtoResult<()> {
        if let Some(parent) = at.parent() {
            fs::create_dir_all(parent).map_err(|e| io_error("create", parent, &e))?;
        }
        fs::write(at, bytes).map_err(|e| io_error("stage", at, &e))
    }

    /// Puts an empty `nitpick.toml` in the copy wherever a folder on the way
    /// to `folder` has one.
    fn mark_manifests(
        &self,
        folder: &Path,
        drafts: &BTreeMap<PathBuf, &str>,
        done: &mut BTreeSet<PathBuf>,
    ) -> ProtoResult<()> {
        for dir in folder.ancestors() {
            if !done.insert(dir.to_path_buf()) {
                return Ok(());
            }
            let manifest = dir.join(MANIFEST);
            if drafts.contains_key(&manifest) || manifest.exists() {
                self.write(&in_mirror(&self.mirror, &manifest), b"")?;
            }
        }
        Ok(())
    }

    /// The path npkc opened, given the name it wrote.
    pub(crate) fn opened(&self, reported: &str) -> PathBuf {
        normalise(&self.shown_from.join(reported))
    }

    /// The name the editor knows an opened file by: its path from the
    /// workspace, or its absolute path when it lies outside.
    pub(crate) fn editor_name(&self, opened: &Path) -> String {
        let real = opened
            .strip_prefix(&self.mirror)
            .map_or_else(|_| opened.to_path_buf(), |rel| Path::new("/").join(rel));
        real.strip_prefix(&self.workspace)
            .unwrap_or(&real)
            .to_string_lossy()
            .replace('\\', "/")
    }

    /// Every file of the program, by the editor's name for it.
    pub(crate) fn files(&self) -> Vec<String> {
        let mut all: Vec<_> = self
            .modules
            .values()
            .flatten()
            .map(|file| self.editor_name(&file.real))
            .collect();
        all.sort();
        all.dedup();
        all
    }

    /// The file that declares the function a proof is about, by the editor's
    /// name for it. The compiler spells the function `@"npk.<module>.<name>"`,
    /// and a module is called after its file. `None` when no file fits, as for
    /// the compiler's own prelude, or when several do.
    pub(crate) fn file_of(&self, symbol: &str) -> Option<String> {
        if matches!(symbol, "@main" | "@npk_failsafe") {
            return Some(self.editor_name(&self.entry));
        }
        let path = symbol.strip_prefix("@\"npk.")?.strip_suffix('"')?;
        let (module, function) = path.split_once('.')?;
        let files = self.modules.get(module)?;
        if let ([file], true) = (files.as_slice(), module != "prelude") {
            return Some(self.editor_name(&file.at));
        }
        // `Type<A>:Trait.method<int32>`: strip type arguments before taking the last name.
        let plain = without_type_arguments(function);
        let name = plain.rsplit('.').next()?;
        let mut fitting = files.iter().filter(|file| {
            fs::read(&file.at)
                .is_ok_and(|text| declares_function(&String::from_utf8_lossy(&text), name))
        });
        match (fitting.next(), fitting.next()) {
            (Some(file), None) => Some(self.editor_name(&file.at)),
            _ => None,
        }
    }
}

/// `Map<string, List<T>>:Show.text<int32>` as `Map:Show.text`.
fn without_type_arguments(name: &str) -> String {
    let mut depth = 0usize;
    name.chars()
        .filter(|c| {
            match c {
                '<' => depth += 1,
                '>' => {
                    depth = depth.saturating_sub(1);
                    return false;
                }
                _ => {}
            }
            depth == 0
        })
        .collect()
}

/// Where a real path is kept in the copy.
fn in_mirror(mirror: &Path, real: &Path) -> PathBuf {
    let mut at = mirror.to_path_buf();
    for part in real.components() {
        if let Component::Normal(name) = part {
            at.push(name);
        }
    }
    at
}

/// The folder npkc writes file names relative to: the nearest one above the
/// entry with a manifest, or else the entry's own.
fn shown_from(entry: &Path) -> PathBuf {
    let folder = entry.parent().unwrap_or(Path::new("/"));
    folder
        .ancestors()
        .find(|dir| dir.join(MANIFEST).exists())
        .unwrap_or(folder)
        .to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn put(root: &Path, files: &[(&str, &str)]) -> std::io::Result<()> {
        for (rel, text) in files {
            let path = root.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, text)?;
        }
        Ok(())
    }

    /// Every file in the copy, by its real path below `root`.
    fn copied(stage: &Stage, root: &Path) -> std::io::Result<Vec<String>> {
        let mut found = Vec::new();
        let mut folders = vec![in_mirror(&stage.mirror, root)];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder)? {
                let path = entry?.path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let rel = path.strip_prefix(in_mirror(&stage.mirror, root));
                    found.push(rel.map_or_else(
                        |_| path.display().to_string(),
                        |rel| rel.display().to_string(),
                    ));
                }
            }
        }
        found.sort();
        Ok(found)
    }

    #[test]
    fn imports_are_the_ones_the_compiler_loads() {
        let source = r#"// use "./comment.npk".*;
mod:main;
use "./a.npk".*;
pub use "../lib/./b.npk".{one, two};
use "/opt/c.npk" as c;
use "./\x66.npk".*;
use std.math.*;
use "nfs/d.npk".*;
mod:beside;
mod:inner = {
    use "./e.npk".*;
    func:x = NIL() never fails { drop f("use \"./string.npk\""); pass NIL; };
};
"#;
        let found: Vec<_> = imports(source, Path::new("/ws/src"))
            .into_iter()
            .map(|i| (i.path.display().to_string(), i.absolute))
            .collect();
        let expected = [
            ("/ws/src/a.npk", false),
            ("/ws/lib/b.npk", false),
            ("/opt/c.npk", true),
            ("/ws/src/f.npk", false),
            ("/ws/src/beside.npk", false),
            ("/ws/src/beside/mod.npk", false),
            ("/ws/src/e.npk", false),
        ];
        assert_eq!(found, expected.map(|(p, a)| (p.to_owned(), a)));
    }

    #[test]
    fn only_the_files_the_entry_reaches_are_copied() -> TestResult {
        let dir = tempfile::tempdir()?;
        let root = fs::canonicalize(dir.path())?;
        put(
            &root,
            &[
                (
                    "ws/src/main.npk",
                    "mod:main;\nuse \"../.nitpick/lib/x.npk\".*;\nuse \"../../beside/y.npk\".*;\nmod:part;\nuse \"./gone.npk\".*;\n",
                ),
                ("ws/src/part/mod.npk", "mod:part;\nuse \"../../build/gen.npk\".*;\n"),
                ("ws/.nitpick/lib/x.npk", "mod:x;\nuse \"./x2.npk\".*;\n"),
                ("ws/.nitpick/lib/x2.npk", "mod:x2;\nuse \"./x.npk\".*;\n"),
                ("ws/.nitpick/nitpick.toml", "[project]\n"),
                ("ws/build/gen.npk", "mod:gen;\n"),
                ("ws/src/unrelated.npk", "mod:unrelated;\n"),
                ("beside/y.npk", "mod:y;\n"),
            ],
        )?;
        let drafts = BTreeMap::from([
            // A draft of a file the program reaches, and one of a file it does not.
            (
                "src/../build/gen.npk".to_owned(),
                "mod:gen;\nuse \"./new.npk\".*;\n".to_owned(),
            ),
            ("build/new.npk".to_owned(), "mod:new;\n".to_owned()),
            (
                "src/unrelated.npk".to_owned(),
                "mod:unrelated;\n".to_owned(),
            ),
        ]);
        let stage = Stage::new(&root.join("ws"), "src/main.npk", &drafts)?;
        assert_eq!(
            copied(&stage, &root)?,
            [
                "beside/y.npk",
                "ws/.nitpick/lib/x.npk",
                "ws/.nitpick/lib/x2.npk",
                "ws/.nitpick/nitpick.toml",
                "ws/build/gen.npk",
                "ws/build/new.npk",
                "ws/src/main.npk",
                "ws/src/part/mod.npk",
            ]
        );
        let gen = stage.opened("../build/gen.npk");
        assert!(fs::read_to_string(&gen)?.contains("new.npk"), "the draft");
        assert_eq!(stage.editor_name(&gen), "build/gen.npk");
        // A file outside the workspace is named by where it really is.
        let beside = root.join("beside/y.npk").display().to_string();
        assert_eq!(
            stage.editor_name(&stage.opened("../../beside/y.npk")),
            beside
        );
        assert_eq!(
            stage.files(),
            [
                ".nitpick/lib/x.npk",
                ".nitpick/lib/x2.npk",
                &beside,
                "build/gen.npk",
                "build/new.npk",
                "src/main.npk",
                "src/part/mod.npk",
            ]
        );
        Ok(())
    }

    #[test]
    fn file_names_are_read_from_the_package_folder() -> TestResult {
        let dir = tempfile::tempdir()?;
        let main = "mod:main;\nuse \"../lib/x.npk\".*;\n";
        put(
            dir.path(),
            &[("p/src/main.npk", main), ("p/lib/x.npk", "mod:x;\n")],
        )?;
        let stage = Stage::new(dir.path(), "p/src/main.npk", &BTreeMap::new())?;
        let name = |stage: &Stage, shown: &str| stage.editor_name(&stage.opened(shown));
        assert_eq!(name(&stage, "main.npk"), "p/src/main.npk");
        assert_eq!(name(&stage, "../lib/x.npk"), "p/lib/x.npk");

        put(dir.path(), &[("p/nitpick.toml", "")])?;
        let stage = Stage::new(dir.path(), "p/src/main.npk", &BTreeMap::new())?;
        assert_eq!(name(&stage, "src/main.npk"), "p/src/main.npk");
        assert_eq!(name(&stage, "lib/x.npk"), "p/lib/x.npk");
        // The workspace may be a folder inside the package.
        let stage = Stage::new(&dir.path().join("p/src"), "main.npk", &BTreeMap::new())?;
        assert_eq!(name(&stage, "src/main.npk"), "main.npk");
        Ok(())
    }

    #[test]
    fn a_proof_is_placed_in_the_file_that_declares_its_function() -> TestResult {
        let dir = tempfile::tempdir()?;
        put(
            dir.path(),
            &[
                (
                    "main.npk",
                    "mod:main;\nuse \"./a/x.npk\".*;\nuse \"./b/x.npk\".*;\nuse \"./b/prelude.npk\".*;\n",
                ),
                ("a/x.npk", "mod:x;\npub func:one = NIL() never fails { pass NIL; };\npub func:both = NIL() never fails { pass NIL; };\n"),
                ("b/x.npk", "mod:x;\n// func:one is not here\npub func:two = NIL() never fails { pass NIL; };\npub func:both = NIL() never fails { pass NIL; };\n"),
                ("b/prelude.npk", "mod:prelude;\npub func:mine = NIL() never fails { pass NIL; };\n"),
            ],
        )?;
        let stage = Stage::new(dir.path(), "main.npk", &BTreeMap::new())?;
        let file = |symbol: &str| stage.file_of(symbol);
        let at = |rel: &str| Some(rel.to_owned());
        assert_eq!(file("@main"), at("main.npk"));
        assert_eq!(file("@npk_failsafe"), at("main.npk"));
        assert_eq!(file("@\"npk.main.inner.f\""), at("main.npk"));
        // Two modules may share a name; the function tells them apart.
        assert_eq!(file("@\"npk.x.one\""), at("a/x.npk"));
        assert_eq!(file("@\"npk.x.T:Trait.two<int32, x.P>\""), at("b/x.npk"));
        assert_eq!(file("@\"npk.x.both\""), None);
        // The compiler's prelude is in no file, whatever the program calls its own.
        assert_eq!(file("@\"npk.prelude.list_init<int8>\""), None);
        assert_eq!(file("@\"npk.prelude.mine\""), at("b/prelude.npk"));
        assert_eq!(file("@\"npk.derived.f\""), None);
        Ok(())
    }

    #[test]
    fn file_of_resolves_directory_modules_and_generic_receiver_methods() -> TestResult {
        let dir = tempfile::tempdir()?;
        put(
            dir.path(),
            &[
                (
                    "src/main.npk",
                    "mod:main;\nmod:part;\nuse \"./a/x.npk\".*;\nuse \"./b/x.npk\".*;\n",
                ),
                (
                    "src/part/mod.npk",
                    "mod:part;\npub func:f = int32() { pass 1i32; };\n",
                ),
                (
                    "src/a/x.npk",
                    "mod:x;\nimpl:Box<int32> = { func:get = int32() { pass 1i32; }; };\n",
                ),
                (
                    "src/b/x.npk",
                    "mod:x;\nimpl:Map<string, int32>:Show = { func:text = string() { pass \"\"; }; };\n",
                ),
            ],
        )?;
        let stage = Stage::new(dir.path(), "src/main.npk", &BTreeMap::new())?;
        assert_eq!(
            stage.file_of("@\"npk.part.f\"").as_deref(),
            Some("src/part/mod.npk")
        );
        assert_eq!(
            stage.file_of("@\"npk.x.Box<int32>.get\"").as_deref(),
            Some("src/a/x.npk")
        );
        assert_eq!(
            stage
                .file_of("@\"npk.x.Map<string, int32>:Show.text\"")
                .as_deref(),
            Some("src/b/x.npk")
        );
        Ok(())
    }

    #[test]
    fn a_file_named_absolutely_is_read_in_place_with_its_imports() -> TestResult {
        let dir = tempfile::tempdir()?;
        let root = fs::canonicalize(dir.path())?;
        let main = format!("mod:main;\nuse \"{}/far/x.npk\".*;\n", root.display());
        put(
            &root,
            &[
                ("ws/main.npk", &main),
                ("far/x.npk", "mod:x;\nuse \"./y.npk\".*;\n"),
                ("far/y.npk", "mod:y;\n"),
            ],
        )?;
        let stage = Stage::new(&root.join("ws"), "main.npk", &BTreeMap::new())?;
        assert_eq!(copied(&stage, &root)?, ["ws/main.npk"]);
        let far = |name: &str| Some(root.join("far").join(name).display().to_string());
        assert_eq!(stage.file_of("@\"npk.x.f\""), far("x.npk"));
        assert_eq!(stage.file_of("@\"npk.y.f\""), far("y.npk"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn links_are_followed_and_pipes_are_not_read() -> TestResult {
        let dir = tempfile::tempdir()?;
        let root = fs::canonicalize(dir.path())?;
        put(
            &root,
            &[
                (
                    "ws/main.npk",
                    "mod:main;\nuse \"./dep/x.npk\".*;\nuse \"./pipe.npk\".*;\nuse \"./notes.txt\".*;\n",
                ),
                ("ws/notes.txt", "not source\n"),
                ("elsewhere/x.npk", "mod:x;\nuse \"./y.npk\".*;\n"),
                ("elsewhere/y.npk", "mod:y;\n"),
            ],
        )?;
        std::os::unix::fs::symlink(root.join("elsewhere"), root.join("ws/dep"))?;
        let made = std::process::Command::new("mkfifo")
            .arg(root.join("ws/pipe.npk"))
            .status()?;
        assert!(made.success());
        let stage = Stage::new(&root.join("ws"), "main.npk", &BTreeMap::new())?;
        // Kept under the name the program uses, as the compiler sees it.
        assert_eq!(
            copied(&stage, &root)?,
            ["ws/dep/x.npk", "ws/dep/y.npk", "ws/main.npk"]
        );
        Ok(())
    }
}
