//! What an editor is told about a project on disk with unsaved changes.

use std::fs;
use std::path::{Path, PathBuf};

use nitpick_names::{Candidate, Completion, Editor, Entry, Kind, OpenFiles, Place, Store};

/// Takes out what a test cannot go on without.
trait Must<T> {
    fn must(self, what: &str) -> T;
}

impl<T> Must<T> for Option<T> {
    fn must(self, what: &str) -> T {
        self.unwrap_or_else(|| unreachable!("no {what}"))
    }
}

impl<T, E: std::fmt::Display> Must<T> for Result<T, E> {
    fn must(self, what: &str) -> T {
        self.unwrap_or_else(|e| unreachable!("no {what}: {e}"))
    }
}

/// A project folder, the files open in the editor and what is remembered of
/// the disk.
struct Work {
    folder: tempfile::TempDir,
    folders: Vec<PathBuf>,
    store: Store,
    open: OpenFiles,
}

const SHAPES: &str = "\
mod:shapes;

// A point on the grid.
// Both sides count from 0.
pub struct:Point = { int32:x; int32:y; };

pub fixed int32:EDGE = 64i32;
error:OffGrid;
struct:Hidden = { int32:z; };

impl:Point = {
    // The point mirrored.
    pub func:flip = Point(Point:self) never fails { pass Point{ x: self.y, y: self.x }; };
    pub func:moved = Point(Point:self, int32:dx, int32:dy) never fails {
        pass Point{ x: self.x + dx, y: self.y + dy };
    };
};

// The point where both sides begin.
pub func:origin = Point() never fails { pass Point{ x: 0i32, y: 0i32 }; };
pub enum:Found = { Nothing; At(Point, int64); };
";

const MAIN: &str = "\
mod:main;
use \"./lib/shapes.npk\".{Point, origin};
macro:twice = (E) { E + E; };
func:main = int32(cstring[]:_~argv) {
    Point:p = raw origin();
    int32:sum = p.x + p.y;
    sum = #twice(sum);
    outer: while (sum > 0i32) decreases sum {
        if (sum == 3i32) { break outer; }
        sum = sum - 1i32;
    }
    Point:q = raw p.moved(sum, 2i32);
    exit q.x;
};
";

impl Work {
    fn new() -> Self {
        let folder = tempfile::tempdir().must("a folder");
        let work = Self {
            folders: vec![folder.path().to_path_buf()],
            folder,
            store: Store::default(),
            open: OpenFiles::default(),
        };
        work.write("lib/shapes.npk", SHAPES);
        work.write("main.npk", MAIN);
        work
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().must("a folder")).must("a folder");
        fs::write(path, text).must("a file");
    }

    fn editor(&self) -> Editor<'_> {
        Editor::new(&self.store, &self.open, &self.folders)
    }

    /// Opens a file with `around`, which holds the cursor as `|`, written
    /// behind `after`, and returns where the cursor is.
    fn type_in(&mut self, name: &str, after: &str, around: &str) -> usize {
        let text = fs::read_to_string(self.path(name)).must("the file");
        let at = text.find(after).must("the place to type") + after.len();
        let (left, right) = around.split_once('|').must("a `|` for the cursor");
        let typed = format!("{}{left}{right}{}", &text[..at], &text[at..]);
        self.open.set(self.path(name), typed);
        at + left.len()
    }

    fn complete(&mut self, after: &str, around: &str) -> Completion {
        let at = self.type_in("main.npk", after, around);
        self.editor().complete(&self.path("main.npk"), at)
    }

    /// `lib/shapes.npk:5 Point`; a place without a name is a whole file.
    fn shown(&self, places: &[Place]) -> Vec<String> {
        let show = |place: &Place| {
            let text = fs::read_to_string(&place.path).must("the file");
            let line = 1 + text[..place.span.start].matches('\n').count();
            let name = place.path.strip_prefix(self.folder.path()).must("ours");
            format!("{}:{line} {}", name.display(), &text[place.span.clone()])
        };
        places.iter().map(show).collect()
    }
}

fn at(text: &str, around: &str) -> usize {
    let (left, right) = around.split_once('|').must("a `|` for the cursor");
    let whole = format!("{left}{right}");
    assert_eq!(text.matches(&whole).count(), 1, "`{whole}`");
    text.find(&whole).unwrap_or(0) + left.len()
}

fn labels(done: &Completion) -> Vec<&str> {
    done.candidates.iter().map(|c| c.label.as_str()).collect()
}

fn one<'c>(done: &'c Completion, label: &str) -> &'c Candidate {
    let found: Vec<_> = done
        .candidates
        .iter()
        .filter(|c| c.label == label)
        .collect();
    assert_eq!(found.len(), 1, "`{label}` in {:?}", labels(done));
    found[0]
}

#[test]
fn goes_to_declarations_files_and_what_is_not_imported() {
    let work = Work::new();
    let main = work.path("main.npk");
    let go = |around: &str| work.shown(&work.editor().definition(&main, at(MAIN, around)));
    assert_eq!(go("|Point:p"), ["lib/shapes.npk:5 Point"]);
    assert_eq!(go("raw p.mo|ved("), ["lib/shapes.npk:14 moved"]);
    assert_eq!(go("exit |q.x"), ["main.npk:12 q"]);
    // The string of a `use` is the file.
    assert_eq!(go("\"./lib/|shapes.npk\""), ["lib/shapes.npk:1 "]);
    // The language has no file to go to.
    assert_eq!(go("cstr|ing[]"), [""; 0]);

    work.write(
        "other.npk",
        "mod:other;\nuse \"./lib/shapes.npk\" as shapes;\nuse \"./lib/shapes.npk\".{Point};\nfunc:f = int32(shapes.Point:p) {\n    pick (p) { (Point { x, y }) { pass x + EDGE; } }\n    pass shapes.EDGE;\n};\n",
    );
    let other = work.path("other.npk");
    let text = fs::read_to_string(&other).must("the file");
    let go = |around: &str| work.shown(&work.editor().definition(&other, at(&text, around)));
    assert_eq!(go("(|shapes.Point:p"), ["lib/shapes.npk:1 "]);
    // In a pattern the field is meant.
    assert_eq!(go("{ |x, y })"), ["lib/shapes.npk:5 x"]);
    // Not imported here, so it is offered from where it is declared.
    assert_eq!(go("x + ED|GE"), ["lib/shapes.npk:7 EDGE"]);
}

#[test]
fn references_and_renames_cover_the_project_and_unsaved_text() {
    let mut work = Work::new();
    work.write(
        "tests/deep.npk",
        "mod:deep;\nuse \"../lib/shapes.npk\".*;\nfunc:f = Point(Point:p) { pass p.flip(); };\n",
    );
    // A program of its own with the same names.
    work.write(
        "apart.npk",
        "mod:apart;\nstruct:Point = { int32:x; };\nfunc:g = int32(Point:p) { pass p.x; };\n",
    );
    let shapes = work.path("lib/shapes.npk");
    let point = at(SHAPES, "struct:Po|int = ");
    let editor = work.editor();
    let all = work.shown(&editor.references(&shapes, point, true));
    assert_eq!(all.len(), 16, "{all:#?}");
    assert!(all.iter().all(|l| !l.starts_with("apart")), "{all:#?}");
    assert_eq!(editor.references(&shapes, point, false).len(), 15);
    assert_eq!(
        editor.rename(&shapes, point, "Dot").map(|p| p.len()),
        Ok(16)
    );
    assert_eq!(
        editor.rename_span(&shapes, point).map(|s| &SHAPES[s]),
        Ok("Point")
    );
    let main = at(MAIN, "func:ma|in");
    assert_eq!(
        editor.rename_span(&work.path("main.npk"), main),
        Err("`main` is called by the runtime under that name".to_owned())
    );

    // What is typed and not saved yet counts.
    work.type_in("main.npk", "exit q.x;", " drop origin();|");
    let origin = at(SHAPES, "func:ori|gin");
    assert_eq!(work.editor().references(&shapes, origin, true).len(), 4);

    let main = work.path("main.npk");
    work.open.close(&main);
    let marks = |around: &str| {
        let found = work.editor().highlights(&main, at(MAIN, around));
        let writes = found.iter().filter(|(_, written)| *written).count();
        (found.len(), writes)
    };
    assert_eq!(marks("int32:s|um = "), (9, 3));
    assert_eq!(marks("break ou|ter"), (2, 1));
}

#[test]
fn rename_includes_a_new_file_even_when_completion_just_listed_the_project() {
    let work = Work::new();
    let editor = work.editor();
    let shapes = work.path("lib/shapes.npk");
    let origin = at(SHAPES, "func:|origin");
    editor.rename_span(&shapes, origin).must("a name");
    work.write(
        "added.npk",
        "mod:added;\nuse \"./lib/shapes.npk\".{origin};\n",
    );
    let changes = editor.rename(&shapes, origin, "zero").must("a rename");
    assert!(changes.iter().any(|p| p.path == work.path("added.npk")));
}

#[test]
fn a_comment_in_an_import_does_not_hide_a_use_outside_the_source_tree() {
    let work = Work::new();
    work.write(
        ".generated/consumer.npk",
        "mod:consumer;\nuse \"../lib/shapes.npk\".{origin};\n",
    );
    work.write(
        "entry.npk",
        "mod:entry;\nuse /* generated */ \"./.generated/consumer.npk\".*;\n",
    );
    let editor = work.editor();
    let result = editor.rename(
        &work.path("lib/shapes.npk"),
        at(SHAPES, "func:|origin"),
        "zero",
    );
    assert!(result.is_err_and(|why| why.contains("consumer.npk")));
    assert!(editor.imports(
        &work.path("entry.npk"),
        &work.path(".generated/consumer.npk")
    ));
}

#[test]
fn rename_refuses_when_oversized_imported_file_outside_listing_cannot_be_read(
) -> std::io::Result<()> {
    let work = Work::new();
    work.write(
        "entry.npk",
        "mod:entry;\nuse \"./.generated/consumer.npk\".*;\n",
    );
    let consumer = work.path(".generated/consumer.npk");
    if let Some(parent) = consumer.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let f = std::fs::File::create(&consumer)?;
    f.set_len(16 * 1024 * 1024 + 1)?;
    let editor = work.editor();
    let result = editor.rename(
        &work.path("lib/shapes.npk"),
        at(SHAPES, "func:|origin"),
        "zero",
    );
    assert!(
        result.is_err_and(|why| why.contains("consumer.npk")),
        "oversized imported file outside listing must block non-local rename"
    );
    Ok(())
}

/// A rename that leaves out a file breaks the program without a word, so every
/// file that uses the name is changed, or the rename is refused.
#[test]
fn a_rename_leaves_no_file_out() {
    let util = "mod:util;\npub func:helper = int32() never fails { pass 1i32; };\n";
    let uses = |import: &str| {
        format!(
            "mod:uses;\nuse \"{import}\".*;\nfunc:f = int32() never fails {{ pass helper(); }};\n"
        )
    };
    let mut work = Work::new();
    work.write("nitpick.toml", "");
    work.write("src/util.npk", util);
    // An ordinary folder, whatever it is called.
    work.write("src/target/uses.npk", &uses("../util.npk"));
    let path = work.path("src/util.npk");
    let renamed = |work: &Work, path: &Path| {
        let text = fs::read_to_string(path).must("the file");
        let places = work.editor().rename(path, at(&text, "func:|helper"), "aid");
        places.map(|places| work.shown(&places))
    };
    let own = ["src/target/uses.npk:3 helper", "src/util.npk:2 helper"];
    assert_eq!(renamed(&work, &path), Ok(own.map(str::to_owned).to_vec()));
    let found = |work: &Work, path: &Path| {
        let text = fs::read_to_string(path).must("the file");
        let places = work
            .editor()
            .references(path, at(&text, "func:|helper"), true);
        work.shown(&places)
    };
    assert_eq!(found(&work, &path), own);

    // Output of a build that nothing imports is nobody's source.
    work.write("target/copy/uses.npk", &uses("../../src/util.npk"));
    work.store.forget(&path);
    assert_eq!(found(&work, &path), own);

    // A package of the project's is read, and changed where it comes from.
    work.write(".nitpick/lib/pack/pack.npk", util);
    work.write(".nitpick/lib/more/more.npk", &uses("../pack/pack.npk"));
    work.write(
        "src/program.npk",
        "mod:program;\nuse \"../.nitpick/lib/more/more.npk\".*;\n",
    );
    work.store.forget(&path);
    let pack = work.path(".nitpick/lib/pack/pack.npk");
    assert_eq!(
        found(&work, &pack),
        [
            ".nitpick/lib/more/more.npk:3 helper",
            ".nitpick/lib/pack/pack.npk:2 helper",
        ]
    );
    assert_eq!(
        renamed(&work, &pack),
        Err(
            "`helper` is declared in pack.npk, which lies in the hidden folder `.nitpick`"
                .to_owned()
        )
    );
    // What is local to one of its functions concerns nobody else.
    work.write(
        ".nitpick/lib/pack/pack.npk",
        "mod:pack;\nfunc:g = int32(int32:n) { pass n; };\n",
    );
    work.store.forget(&pack);
    let local = work
        .editor()
        .rename(&pack, "mod:pack;\nfunc:g = int32(int32:".len(), "m");
    assert_eq!(local.map(|places| places.len()), Ok(2));

    // A file open in the editor that lies elsewhere.
    let elsewhere = tempfile::tempdir().must("a folder");
    let other = elsewhere.path().join("other.npk");
    let import = path.display().to_string();
    fs::write(&other, uses(&import)).must("a file");
    work.open.set(other.clone(), uses(&import));
    assert_eq!(
        renamed(&work, &path),
        Err("`helper` is used at other.npk:3, which lies outside the open folders".to_owned())
    );
    work.open.close(&other);

    // A comment in Latin-1 would be written back as something else.
    let latin = work.path("src/latin.npk");
    let mut bytes = b"// caf\xe9\n".to_vec();
    bytes.extend(uses("./util.npk").replace("uses;", "latin;").bytes());
    fs::write(&latin, &bytes).must("a file");
    work.store.forget(&latin);
    assert_eq!(
        renamed(&work, &path),
        Err("`helper` is used in src/latin.npk, which is not UTF-8 text".to_owned())
    );
    assert_eq!(
        work.editor()
            .references(&path, at(util, "func:|helper"), true)
            .len(),
        3
    );
    // One that does not use it is in nobody's way.
    fs::write(&latin, b"// helper caf\xe9\nmod:latin;\n").must("a file");
    work.store.forget(&latin);
    assert_eq!(renamed(&work, &path), Ok(own.map(str::to_owned).to_vec()));
}

/// The compiler takes a file and a link to it for two modules. What one path
/// says of a name, the other says of another.
#[cfg(unix)]
#[test]
fn a_file_that_is_also_read_through_a_link_is_not_renamed_in() {
    let work = Work::new();
    let util = "mod:util;\npub func:helper = int32(int32:n) never fails { pass n; };\n";
    work.write("src/util.npk", util);
    work.write(
        "tests/uses.npk",
        "mod:uses;\nuse \"./util.npk\".*;\nfunc:f = int32() never fails { pass helper(1i32); };\n",
    );
    let (real, link) = (work.path("src/util.npk"), work.path("tests/util.npk"));
    std::os::unix::fs::symlink("../src/util.npk", &link).must("a link");
    let rename = |path: &Path, around: &str| {
        let places = work.editor().rename(path, at(util, around), "aid");
        places.map(|places| places.len())
    };
    assert_eq!(
        rename(&real, "func:|helper"),
        Err("`helper` is declared in util.npk, which is also read as `tests/util.npk`, through a link".to_owned())
    );
    assert_eq!(
        rename(&link, "func:|helper"),
        Err("`helper` is declared in util.npk, which is a link to `src/util.npk`".to_owned())
    );
    assert_eq!(rename(&real, "int32:|n)"), Ok(2));

    // Through a link, a project can hold a file that is not its own.
    let elsewhere = tempfile::tempdir().must("a folder");
    fs::write(elsewhere.path().join("util.npk"), util).must("a file");
    fs::remove_file(&link).must("the link");
    std::os::unix::fs::symlink(elsewhere.path().join("util.npk"), &link).must("a link");
    work.store.forget(&link);
    assert_eq!(
        rename(&link, "func:|helper"),
        Err("`helper` is declared in util.npk, which lies outside the open folders".to_owned())
    );
    assert_eq!(rename(&real, "func:|helper"), Ok(1));
}

/// Some editors end a line at a carriage return that stands alone and some do
/// not, so a place behind one means another line to each of them.
#[test]
fn a_file_with_stray_carriage_returns_is_not_renamed_in() {
    let mut work = Work::new();
    let rename = |work: &Work, shapes: &str| {
        work.write("lib/shapes.npk", shapes);
        work.store.forget(&work.path("lib/shapes.npk"));
        let main = work.path("main.npk");
        let places = work.editor().rename(&main, at(MAIN, "raw |origin"), "zero");
        places.map(|places| places.len())
    };
    assert_eq!(rename(&work, SHAPES), Ok(3));
    assert_eq!(rename(&work, &SHAPES.replace('\n', "\r\n")), Ok(3));
    assert_eq!(rename(&work, &format!("{SHAPES}// one\rtwo\n")), Ok(3));

    let stray = format!("// one\rtwo\n{SHAPES}");
    let refused = "`origin` is used in lib/shapes.npk behind a carriage return that ends no line, \
                   and not every editor counts the lines after it alike; take it out first";
    assert_eq!(rename(&work, &stray), Err(refused.to_owned()));
    // An editor counts the lines of its own text as it sent them.
    work.open.set(work.path("lib/shapes.npk"), stray.clone());
    assert_eq!(rename(&work, &stray), Ok(3));
}

#[test]
fn completion_offers_what_fits_the_place() {
    let mut work = Work::new();
    let body = "decreases sum {";
    let members = work.complete("exit q.x;", " p.|");
    assert_eq!(labels(&members), ["x", "y", "flip", "moved"]);
    assert_eq!(one(&members, "x").detail, "int32:x");
    assert_eq!(
        one(&members, "flip").comment.as_deref(),
        Some("The point mirrored.")
    );
    let bytes = work.complete("exit q.x;", " \"text\".|");
    assert_eq!(one(&bytes, "len").detail, "int64:len");
    assert_eq!(one(&bytes, "clone").kind, Kind::Method);

    let fields = work.complete("exit q.x;", " Point:r = Point{ y: 1i32, |");
    assert_eq!(labels(&fields), ["x"]);
    assert_eq!(fields.candidates[0].insert.as_deref(), Some("x: "));
    assert_eq!(labels(&work.complete(body, " break |;")), ["outer"]);
    let macros = work.complete(body, " sum = #|;");
    assert_eq!(macros.candidates[0].label, "twice");
    assert_eq!(one(&macros, "size_of").detail, "#size_of<T>() -> int64");

    // The name of something new, a number, a comment and a string.
    for typed in [
        " int32:co|",
        " Point:se|",
        " sum = 12i|",
        " // the po|",
        " // |\n",
        " drop f(\"po|\");",
        " drop f(`po| &{sum}`);",
    ] {
        assert_eq!(labels(&work.complete(body, typed)), [""; 0], "{typed}");
    }
    assert!(labels(&work.complete(body, " drop f(`&{su|}`);")).contains(&"sum"));

    // Everything in reach, what is nearest first.
    let all = work.complete(body, " |");
    let rank = |label: &str| one(&all, label).rank;
    assert_eq!(
        ["sum", "twice", "origin", "string_concat", "while"].map(rank),
        [1, 2, 3, 4, 5]
    );
    assert_eq!(one(&all, "while").kind, Kind::Keyword);
    assert!(all.incomplete && !labels(&all).contains(&"EDGE"));
    // What fits the letters typed so far.
    let names = work.complete(body, " su|");
    assert_eq!(&names.typed, &(names.typed.end - 2..names.typed.end));
    assert!(names.incomplete && labels(&names).contains(&"sum"));
    assert!(!labels(&names).contains(&"origin"));
    let names = work.complete(body, " sc|");
    assert!(labels(&names).contains(&"string_concat"));
}

/// An editor asks by itself when a slash or a quote is typed, for the sake of
/// imports.
#[test]
fn a_slash_or_a_quote_offers_only_files() {
    let mut work = Work::new();
    let mut typed = |after: &str, around: &str, trigger: &str| {
        let at = work.type_in("main.npk", after, around);
        let main = work.path("main.npk");
        let done = work.editor().complete_after(&main, at, trigger);
        labels(&done)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let body = "decreases sum {";
    assert_eq!(typed("mod:main;", "\nuse \"|", "\""), ["./", "../"]);
    assert_eq!(typed("mod:main;", "\nuse \"./lib/|", "/"), ["shapes.npk"]);
    // A division, the first half of a comment, and a string.
    assert_eq!(typed(body, " sum = sum /|", "/"), [""; 0]);
    assert_eq!(typed(body, " /|", "/"), [""; 0]);
    assert_eq!(typed(body, " drop f(\"|", "\""), [""; 0]);
    assert!(typed(body, " p.|", ".").contains(&"flip".to_owned()));
    assert!(typed(body, " sum = #|", "#").contains(&"twice".to_owned()));
}

#[test]
fn completion_knows_what_a_pick_picks_from() {
    let mut work = Work::new();
    work.write(
        "main.npk",
        "mod:main;\nuse \"./lib/shapes.npk\".*;\nfunc:f = int32(Found:f, Error:e) {\n    pick (f) { (Nothing) { pass 0i32; }, \n    }\n    pick (e) { \n    }\n    pass 1i32;\n};\n",
    );
    let first = |done: &Completion| -> Vec<String> {
        let near = done.candidates.iter().filter(|c| c.rank == 0);
        near.map(|c| c.label.clone()).collect()
    };
    let variants = work.complete("pass 0i32; }, ", "(|");
    assert_eq!(first(&variants), ["Nothing", "At"]);
    assert_eq!(one(&variants, "At").detail, "At(Point, int64)");
    let errors = first(&work.complete("pick (e) { ", "(|"));
    assert!(errors.contains(&"OffGrid".to_owned()), "{errors:?}");
    assert!(errors.contains(&"DivByZero".to_owned()), "{errors:?}");
    // An error by its file, with or without an import.
    let of_file = work.complete("pick (e) { ", "(shapes.|");
    assert_eq!(labels(&of_file), ["OffGrid"]);
}

/// Choosing a name of another file writes the import that it needs.
#[test]
fn completion_adds_the_import() {
    let mut work = Work::new();
    work.write(
        "tests/deep.npk",
        "mod:deep;\n\npub func:edges = int32() { pass 1i32; };\n",
    );
    let applied = |work: &mut Work, name: &str, after: &str, typed: &str, label: &str| {
        let cursor = work.type_in(name, after, typed);
        let done = work.editor().complete(&work.path(name), cursor);
        let chosen = one(&done, label).clone();
        let text = fs::read_to_string(work.path(name)).must("the file");
        let (place, import) = chosen.import.unwrap_or((0, String::new()));
        let mut text = text;
        text.insert_str(place, &import);
        (text, chosen.insert)
    };
    // Into the braces of the import that is there.
    let (text, insert) = applied(&mut work, "main.npk", "exit q.x;", " EDG|", "EDGE");
    assert!(text.contains("use \"./lib/shapes.npk\".{Point, origin, EDGE};"));
    assert_eq!(insert, None);
    // However the list is written.
    for (list, longer) in [
        ("{ Point, origin }", "{ Point, origin, EDGE }"),
        ("{Point, origin,}", "{Point, origin, EDGE,}"),
        ("{}", "{EDGE}"),
        (
            "{\n    Point,\n    origin\n}",
            "{\n    Point,\n    origin,\n    EDGE\n}",
        ),
        (
            "{\n    Point,\n    origin,\n}",
            "{\n    Point,\n    origin,\n    EDGE,\n}",
        ),
        ("{\r\n\tPoint,\r\n}", "{\r\n\tPoint,\r\n\tEDGE,\r\n}"),
        (
            "{\n    Point, origin, // both\n}",
            "{\n    Point, origin, EDGE, // both\n}",
        ),
        (
            "{ Point // {the} point\n}",
            "{ Point, EDGE // {the} point\n}",
        ),
    ] {
        let source = |list: &str| {
            format!("mod:list;\nuse \"./lib/shapes.npk\".{list};\nfunc:f = int32() {{ }};\n")
        };
        work.write("list.npk", &source(list));
        let (text, _) = applied(&mut work, "list.npk", "int32() {", " EDG|", "EDGE");
        assert_eq!(text, source(longer));
    }
    // On a line of its own, behind the others or the header.
    let (text, _) = applied(&mut work, "main.npk", "exit q.x;", " edg|", "edges");
    assert!(text.contains("origin};\nuse \"./tests/deep.npk\".{edges};\nmacro"));
    let (text, _) = applied(&mut work, "tests/deep.npk", "{ pass 1i32;", " EDG|", "EDGE");
    assert!(text.starts_with("mod:deep;\nuse \"../lib/shapes.npk\".{EDGE};\n\npub"));
    work.write("crlf.npk", "mod:crlf;\r\nfunc:f = int32() {\r\n};\r\n");
    let (text, _) = applied(&mut work, "crlf.npk", "() {", " EDG|", "EDGE");
    assert!(text.starts_with("mod:crlf;\r\nuse \"./lib/shapes.npk\".{EDGE};\r\n"));
    // Through the name the file has already.
    work.write(
        "alias.npk",
        "mod:alias;\nuse \"./lib/shapes.npk\" as shapes;\nfunc:f = int32() { };\n",
    );
    let (text, insert) = applied(&mut work, "alias.npk", "int32() {", " EDG|", "EDGE");
    assert_eq!(insert.as_deref(), Some("shapes.EDGE"));
    assert_eq!(text, fs::read_to_string(work.path("alias.npk")).must("it"));
    // What a file keeps to itself is not offered.
    let hidden = work.complete("exit q.x;", " Hid|");
    assert!(!labels(&hidden).contains(&"Hidden"));

    // The path of an import is completed too.
    work.write("lib/more/a.npk", "mod:a;\n");
    let paths = work.complete("mod:main;", "\nuse \"./lib/|");
    assert_eq!(labels(&paths), ["shapes.npk", "more/"]);
    let paths = work.complete("mod:main;", "\nuse \"|");
    assert_eq!(labels(&paths), ["./", "../"]);
    // Nothing outside the project is listed.
    let paths = work.complete("mod:main;", "\nuse \"../|");
    assert_eq!(labels(&paths), [""; 0]);
}

#[test]
fn a_call_shows_its_parameters() {
    let mut work = Work::new();
    let mut shown = |typed: &str| {
        let cursor = work.type_in("main.npk", "exit q.x;", typed);
        let found = work.editor().signature(&work.path("main.npk"), cursor);
        found.map(|s| {
            let active = s
                .parameters
                .get(s.active)
                .map(|p| s.label[p.clone()].to_owned());
            (s.label, active)
        })
    };
    let moved = "pub func:moved = Point(Point:self, int32:dx, int32:dy) never fails";
    // The value in front of the dot is the first parameter.
    assert_eq!(
        shown(" p.moved(|"),
        Some((moved.to_owned(), Some("int32:dx".to_owned())))
    );
    assert_eq!(
        shown(" p.moved((1i32 + 2i32), |"),
        Some((moved.to_owned(), Some("int32:dy".to_owned())))
    );
    assert_eq!(
        shown(" Point.moved(p, |").and_then(|s| s.1).as_deref(),
        Some("int32:dx")
    );
    assert_eq!(
        shown(" #twice(|").map(|s| s.0).as_deref(),
        Some("macro:twice = (E)")
    );
    assert_eq!(shown(" Point:r = p; |"), None);
}

#[test]
fn names_are_described() {
    let work = Work::new();
    let main = work.path("main.npk");
    let told = |around: &str| {
        let found = work.editor().describe(&main, at(MAIN, around)).must(around);
        (
            found.code,
            found.note.unwrap_or_default(),
            found.comment.unwrap_or_default(),
        )
    };
    let shapes = "Declared in `lib/shapes.npk`.";
    assert_eq!(
        told("|Point:p"),
        (
            "pub struct:Point".to_owned(),
            shapes.to_owned(),
            "A point on the grid.\nBoth sides count from 0.".to_owned()
        )
    );
    assert_eq!(told("p.|y;").1, format!("A field of `Point`. {shapes}"));
    assert_eq!(
        told("p.|moved(").1,
        format!("A method of `Point`. {shapes}")
    );
    assert_eq!(
        told("exit |q.x"),
        (
            "Point:q = raw p.moved(sum, 2i32)".to_owned(),
            String::new(),
            String::new()
        )
    );
    let editor = work.editor();
    assert_eq!(editor.describe(&main, at(MAIN, "decr|eases")), None);

    work.write(
        "b.npk",
        "mod:b;\nfunc:f = int32(string:s) { drop string_concat(s, s); if (s.len == EDGE) { pass #size_of<int32>(); } };\n",
    );
    let b = work.path("b.npk");
    let text = fs::read_to_string(&b).must("the file");
    let told = |around: &str| editor.describe(&b, at(&text, around)).must(around);
    assert!(told("|string_concat")
        .note
        .is_some_and(|n| n == "Part of the language."));
    assert_eq!(told("s.|len").code, "int64:len");
    assert!(told("#size|_of")
        .comment
        .is_some_and(|c| c.contains("size in bytes")));
    assert_eq!(
        told("== |EDGE").note.as_deref(),
        Some("Not imported here. Declared in `lib/shapes.npk`.")
    );
}

/// The reference has something to say about the functions that the language
/// itself calls, and nothing about other things with their names.
#[test]
fn the_entry_functions_are_told_from_their_namesakes() {
    let work = Work::new();
    let text = "mod:c;\n// Begins here.\nfunc:main = int32(cstring[]:_~argv) { int32:failsafe = 1i32; exit failsafe; };\nmod:sub = { func:main = NIL() never fails { pass NIL; }; };\nfunc:failsafe = int32(Error:e) { exit 1i32; };\nfunc:other = NIL() never fails { sub.main(); pass NIL; };\n";
    work.write("c.npk", text);
    let c = work.path("c.npk");
    let editor = work.editor();
    let told = |around: &str| editor.describe(&c, at(text, around)).must(around);
    for (around, entry) in [
        ("func:|main = int32", true),
        ("func:|failsafe", true),
        ("int32:|failsafe", false),
        ("exit |failsafe", false),
        ("{ func:|main", false),
        ("sub.|main()", false),
        ("func:|other", false),
    ] {
        assert_eq!(told(around).entry, entry, "{around}");
    }
    let shown = told("func:|main = int32").markdown(Some("**`main`** starts it."));
    assert_eq!(
        shown,
        "```nitpick\nfunc:main = int32(cstring[]:_~argv)\n```\n\nBegins here.\n\n---\n\n**`main`** starts it."
    );
}

#[test]
fn an_outline_nests_what_is_written_inside() {
    let work = Work::new();
    fn lines(entries: &[Entry], depth: usize, out: &mut Vec<String>) {
        for e in entries {
            out.push(
                format!("{}{:?} {} {}", "  ".repeat(depth), e.kind, e.name, e.detail)
                    .trim_end()
                    .to_owned(),
            );
            assert!(e.span.start <= e.name_span.start && e.name_span.end <= e.span.end);
            for child in &e.children {
                assert!(e.span.start <= child.span.start && child.span.end <= e.span.end);
            }
            lines(&e.children, depth + 1, out);
        }
    }
    let outline = |name: &str| {
        let mut out = Vec::new();
        lines(&work.editor().outline(&work.path(name)), 0, &mut out);
        out
    };
    assert_eq!(
        outline("lib/shapes.npk"),
        [
            "Struct Point",
            "  Field x int32",
            "  Field y int32",
            "Constant EDGE pub fixed int32",
            "Error OffGrid",
            "Struct Hidden",
            "  Field z int32",
            "Impl impl Point",
            "  Method flip Point(Point:self)",
            "  Method moved Point(Point:self, int32:dx, int32:dy)",
            "Function origin Point()",
            "Enum Found",
            "  Variant Nothing",
            "  Variant At (Point, int64)",
        ]
    );
    // Locals, labels and what a macro holds are no part of it.
    work.write(
        "m.npk",
        "mod:m;\nmod:inner = { fixed int32:K = 1i32; pub func:g = int32() { int32:x = 1i32; pass x; }; };\nmacro:mk = () { func:made = int32() { pass 1i32; }; };\nextern:\"libc\" = { func:getpid = int32(); };\n",
    );
    assert_eq!(
        outline("m.npk"),
        [
            "Module inner",
            "  Constant K fixed int32",
            "  Function g int32()",
            "Macro mk",
            "Impl extern \"libc\"",
            "  Function getpid int32()",
        ]
    );
    assert_eq!(outline("missing.npk"), [""; 0]);
}

/// However a declaration is spelled, and also when it is not finished.
#[test]
fn an_outline_names_every_declaration() {
    let work = Work::new();
    let source = "\
// see func:wrong and struct:Wrong, which this comment only mentions
mod:shapes;
mod:util;

/* pub func:also_wrong */
func : spaced = int32() { pass 1i32; };
pub struct:Pair<A, B> = { A:left; B:right; };
trait:Ord = { func:cmp = int32(Self:self, Self:other); type:Item; };
impl:Pair:Ord = { };
impl:<T: Ord>:Box<T>:Ord = { };
impl:<A,
      B>:Pair<A, B> = { };
Rules<Point>:r_q1 = { $.x >= 0i32, $.y >= 0i32 };
unit:metre;
";
    work.write("odd.npk", source);
    let names: Vec<(Kind, String)> = work
        .editor()
        .outline(&work.path("odd.npk"))
        .into_iter()
        .map(|e| (e.kind, e.name))
        .collect();
    let shown: Vec<(Kind, &str)> = names.iter().map(|(k, n)| (*k, n.as_str())).collect();
    assert_eq!(
        shown,
        [
            (Kind::Module, "util"),
            (Kind::Function, "spaced"),
            (Kind::Struct, "Pair"),
            (Kind::Trait, "Ord"),
            (Kind::Impl, "impl Pair:Ord"),
            (Kind::Impl, "impl Box<T>:Ord"),
            (Kind::Impl, "impl Pair<A, B>"),
            (Kind::Rules, "r_q1"),
            (Kind::Unit, "metre"),
        ]
    );
    // An editor refuses an outline with an empty name in it.
    for broken in [
        "impl",
        "func:",
        "struct = {};",
        "Rules<",
        "impl: = {};",
        "func:f",
    ] {
        work.write("broken.npk", broken);
        for entry in work.editor().outline(&work.path("broken.npk")) {
            assert!(!entry.name.trim().is_empty(), "{broken}: {entry:?}");
            assert!(entry.name_span.end <= broken.len() && entry.span.end <= broken.len());
        }
    }
}

#[test]
fn the_project_is_searched_by_name() {
    let mut work = Work::new();
    work.write("z.npk", "mod:z;\nfunc:mopped = NIL() { };\nfunc:demo = NIL() { };\nfunc:mo = NIL() { };\nfunc:MO = NIL() { };\n");
    let find = |work: &Work, query: &str| -> Vec<String> {
        let found = work.editor().find(query, 5);
        found.into_iter().map(|f| f.name).collect()
    };
    assert_eq!(find(&work, "Point"), ["Point"]);
    assert_eq!(find(&work, "origin"), ["origin"]);
    // The start of a name before its middle, that before its letters.
    assert_eq!(find(&work, "mo"), ["mo", "MO", "moved", "mopped", "demo"]);
    let edge = &work.editor().find("edge", 5)[0];
    assert_eq!(
        (edge.kind, edge.container.as_deref()),
        (Kind::Constant, None)
    );
    assert_eq!(
        work.editor().find("flip", 5)[0].container.as_deref(),
        Some("Point")
    );
    // Neither fields nor locals, but what is typed and not saved.
    assert_eq!(find(&work, "sum"), [""; 0]);
    work.open.set(
        work.path("main.npk"),
        "mod:main;\nfunc:fresh = NIL() { };\n",
    );
    assert_eq!(find(&work, "fresh"), ["fresh"]);
    assert_eq!(find(&work, "twice"), [""; 0]);
}

#[test]
fn names_are_coloured_by_what_they_are() {
    let mut work = Work::new();
    work.open.set(
        work.path("c.npk"),
        "mod:c;\nuse \"./lib/shapes.npk\" as shapes;\nenum:Way = { Up; Down; };\nfixed int32:TOP = 9i32;\nfunc:go<T> = int32(shapes.Point:p, T[]:all) {\n    int32:n = p.x + all.len + shapes.EDGE;\n    if (Way.Up == Way.Down) { pass #size_of<T>(); }\n    pass p.flip().y + n + TOP + nowhere;\n};\n",
    );
    let path = work.path("c.npk");
    let editor = work.editor();
    let source = "mod:c;\nuse \"./lib/shapes.npk\" as shapes;\nenum:Way = { Up; Down; };\nfixed int32:TOP = 9i32;\nfunc:go<T> = int32(shapes.Point:p, T[]:all) {\n    int32:n = p.x + all.len + shapes.EDGE;\n    if (Way.Up == Way.Down) { pass #size_of<T>(); }\n    pass p.flip().y + n + TOP + nowhere;\n};\n";
    let shown: Vec<String> = editor
        .colours(&path)
        .into_iter()
        .map(|c| {
            let mark = if c.declared {
                "!"
            } else if c.language {
                "*"
            } else {
                ""
            };
            format!("{}{mark} {:?}", &source[c.span], c.kind)
        })
        .collect();
    assert_eq!(
        shown,
        [
            "c! Module",
            "shapes! Module",
            "Way! Enum",
            "Up! Variant",
            "Down! Variant",
            "TOP! Constant",
            "go! Function",
            "T! TypeParameter",
            "shapes Module",
            "Point Struct",
            "p! Parameter",
            "T TypeParameter",
            "all! Parameter",
            "n! Variable",
            "p Parameter",
            "x Field",
            "all Parameter",
            "len* Field",
            "shapes Module",
            "EDGE Constant",
            "Way Enum",
            "Up Variant",
            "Way Enum",
            "Down Variant",
            "size_of* Macro",
            "T TypeParameter",
            "p Parameter",
            "flip Method",
            "y Field",
            "n Variable",
            "TOP Constant",
        ]
    );
    assert!(Path::new("c.npk").is_relative());
}
