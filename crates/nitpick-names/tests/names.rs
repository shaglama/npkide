//! What names mean, in programs of one and of several files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nitpick_names::{DeclKind, FileNames, Files, Meaning, Place, Project, Target};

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

/// A program held in memory, its files under `/p`.
#[derive(Default)]
struct Program(BTreeMap<PathBuf, Arc<FileNames>>);

impl Files for Program {
    fn file(&self, path: &Path) -> Option<Arc<FileNames>> {
        self.0.get(path).cloned()
    }
}

fn program(files: &[(&str, &str)]) -> Program {
    let read = |(name, source): &(&str, &str)| {
        let path = Path::new("/p").join(name);
        (path, Arc::new(FileNames::read(*source)))
    };
    Program(files.iter().map(read).collect())
}

impl Program {
    fn paths(&self) -> Vec<PathBuf> {
        self.0.keys().cloned().collect()
    }

    fn source(&self, name: &str) -> &str {
        &self.0[&Path::new("/p").join(name)].source
    }

    /// The place of `|` in `around`, whose text stands once in the file.
    fn offset(&self, name: &str, around: &str) -> usize {
        let (before, after) = around.split_once('|').must("a `|` for the cursor");
        let text = format!("{before}{after}");
        let source = self.source(name);
        assert_eq!(source.matches(&text).count(), 1, "`{text}` in {name}");
        source.find(&text).map_or(0, |at| at + before.len())
    }

    fn meaning(&self, name: &str, around: &str) -> Meaning {
        let path = Path::new("/p").join(name);
        Project::new(self).meaning_at(&path, self.offset(name, around))
    }

    /// `main.npk:3 int32:count`: where the name at the cursor is declared.
    fn declared(&self, name: &str, around: &str) -> String {
        match self.meaning(name, around) {
            Meaning::Known(targets) => {
                let shown: Vec<String> = targets.iter().map(|t| self.shown(t)).collect();
                shown.join(" + ")
            }
            Meaning::File(path) => format!("file {}", path.display()),
            Meaning::BuiltIn => "built in".to_owned(),
            Meaning::Unknown => "unknown".to_owned(),
        }
    }

    fn shown(&self, target: &Target) -> String {
        let project = Project::new(self);
        let file = project.file(&target.path).must("the target's file");
        let decl = &file.decls[target.decl];
        if target.is_prelude() {
            return format!("prelude {}", decl.name);
        }
        let line = 1 + file.source[..decl.name_span.start].matches('\n').count();
        let name = target.path.strip_prefix("/p").must("a file of the program");
        format!("{}:{line} {}", name.display(), decl.name)
    }

    /// The lines that name what is at the cursor, `main.npk:3`.
    fn references(&self, name: &str, around: &str) -> Vec<String> {
        let targets = self.meaning(name, around).targets();
        let found = Project::new(self).references(&self.paths(), &targets, true);
        found.iter().map(|place| self.line(place)).collect()
    }

    fn line(&self, place: &Place) -> String {
        let name = place.path.strip_prefix("/p").must("a file of the program");
        let source = &self.0[&place.path].source;
        let line = 1 + source[..place.span.start].matches('\n').count();
        format!("{}:{line}", name.display())
    }

    /// The program after a rename, or why it was refused.
    fn renamed(&self, name: &str, around: &str, new: &str) -> Result<Vec<String>, String> {
        let path = Path::new("/p").join(name);
        let places =
            Project::new(self).rename(&self.paths(), &path, self.offset(name, around), new)?;
        let mut texts: BTreeMap<PathBuf, String> = self
            .0
            .iter()
            .map(|(path, file)| (path.clone(), file.source.clone()))
            .collect();
        for place in places.iter().rev() {
            if let Some(text) = texts.get_mut(&place.path) {
                text.replace_range(place.span.clone(), new);
            }
        }
        Ok(texts.into_values().collect())
    }

    /// The names of the targets, sorted.
    fn names(&self, targets: Option<Vec<Target>>) -> Vec<String> {
        let project = Project::new(self);
        let mut names: Vec<String> = targets
            .must("an answer")
            .iter()
            .filter_map(|t| Some(project.file(&t.path)?.decls[t.decl].name.clone()))
            .collect();
        names.sort();
        names
    }
}

const SCOPES: &str = "\
mod:main;
fixed int32:LIMIT = 9i32;
func:run = int32(int32:n) {
    int32:x = n;
    if (x > 0i32) {
        int32:x = x + LIMIT;
        n = x;
    }
    outer: for (int64:i in 0i64...4i64) {
        if (i == 2i64) { break outer; }
        for (int64:i in 0i64...i) { drop show(i); }
    }
    pass `&{x} of &{n}`;
};
func:show = NIL(int64:i) { pass NIL; };
";

#[test]
fn an_inner_name_hides_an_outer_one_from_its_declaration_on() {
    let p = program(&[("main.npk", SCOPES)]);
    for (cursor, declared) in [
        ("if (|x > 0i32)", "main.npk:4 x"),
        // The value of a binding still sees the name it is about to hide.
        ("int32:x = |x + LIMIT", "main.npk:4 x"),
        ("x + |LIMIT", "main.npk:2 LIMIT"),
        ("n = |x;\n    }", "main.npk:6 x"),
        ("&{|x} of", "main.npk:4 x"),
        ("of &{|n}", "main.npk:3 n"),
        // What a loop walks over does not know the loop's own name.
        ("in 0i64...|i)", "main.npk:9 i"),
        ("show(|i); }", "main.npk:11 i"),
        ("drop |show(i)", "main.npk:15 show"),
        ("break |outer", "main.npk:9 outer"),
        // On a declaration, that declaration.
        ("int32:|n)", "main.npk:3 n"),
    ] {
        assert_eq!(p.declared("main.npk", cursor), declared, "{cursor}");
    }
    assert_eq!(
        p.references("main.npk", "int32:|n)"),
        ["main.npk:3", "main.npk:4", "main.npk:7", "main.npk:13"]
    );
}

const SHAPES: &str = "\
mod:shapes;
use \"./units.npk\".*;
pub use \"./units.npk\".Unit;
// A point on the grid.
pub struct:Point = { int32:x; int32:y; Unit:scale; };
struct:Secret = { int32:x; };
pub trait:Area = {
    func:area = int32(Self:self);
    func:twice = int32(Self:self) { pass raw self.area() * 2i32; };
};
impl:Point:Area = { func:area = int32(Point:self) { pass self.x * self.y; }; };
impl:Point = { func:flip = Point(Point:self) { pass Point{ x: self.y, y: self.x, scale: self.scale }; }; };
pub enum:Found = { Nothing; At(Point, int64); Many = 3i32; };
error:OffGrid;
pub mod:deep = { pub func:down = Point(int32:n) { pass shallow(n); }; func:shallow = Point(int32:n) { fail 1i32; }; };
";

const UNITS: &str =
    "mod:units;\npub struct:Unit = { string:name; };\npub fixed int32:ONE = 1i32;\n";

const MAIN: &str = "\
mod:main;
use \"./shapes.npk\".*;
use \"./shapes.npk\" as grid;
use \"./units.npk\".{ONE};
func:main = int32(cstring[]:_~argv) {
    Point:p = Point{ x: ONE, y: 2i32, scale: Unit{ name: \"cm\" } };
    int32:a = p.twice() ?! OffGrid;
    string:u = p.flip().scale.name;
    grid.Found:f = Found.At(p, 3i64);
    pick (f) {
        (Found.At(where_at, n)) { a = where_at.y; },
        (Nothing) { a = 0i32; },
        (*) { a = 1i32; }
    }
    List<Point>:all = raw list_init::<Point>(4i64);
    drop list_push(@all, p);
    a = all.items[0i64].x + (raw list_pop(@all)).y;
    Result<Point>:got = grid.deep.down(1i32);
    if (got.is_error) { exit 2i32; }
    a = got.value.x;
    wild int8->:raw_bytes = alloc(8i64);
    a = (<-(raw_bytes =>! wild Point->)).y;
    exit a;
};
func:failsafe = int32(Error:e) { pick (e) { (shapes.OffGrid) { exit 4i32; }, (HeapOom) { exit 5i32; }, (*) { exit 6i32; } } };
";

fn shapes() -> Program {
    program(&[
        ("main.npk", MAIN),
        ("shapes.npk", SHAPES),
        ("units.npk", UNITS),
    ])
}

#[test]
fn names_are_followed_through_imports_types_and_calls() {
    let p = shapes();
    for (cursor, declared) in [
        ("|Point:p = ", "shapes.npk:5 Point"),
        ("{ |x: ONE", "shapes.npk:5 x"),
        ("x: |ONE", "units.npk:3 ONE"),
        (".{|ONE}", "units.npk:3 ONE"),
        // Passed on by `pub use`.
        ("scale: |Unit{", "units.npk:2 Unit"),
        ("{ |name: ", "units.npk:2 name"),
        ("p.|twice()", "shapes.npk:9 twice"),
        ("?! |OffGrid", "shapes.npk:14 OffGrid"),
        ("p.|flip()", "shapes.npk:12 flip"),
        ("flip().|scale", "shapes.npk:5 scale"),
        ("flip().scale.|name", "units.npk:2 name"),
        ("grid.|Found:f", "shapes.npk:13 Found"),
        ("|grid.Found:f", "main.npk:3 grid"),
        ("Found.|At(p", "shapes.npk:13 At"),
        ("where_at.|y", "shapes.npk:5 y"),
        ("(|Nothing)", "shapes.npk:13 Nothing"),
        ("all.|items", "prelude items"),
        ("items[0i64].|x", "shapes.npk:5 x"),
        ("|list_push(", "prelude list_push"),
        ("(raw list_pop(@all)).|y", "shapes.npk:5 y"),
        ("deep.|down(1i32)", "shapes.npk:15 down"),
        ("got.|is_error", "built in"),
        ("got.value.|x", "shapes.npk:5 x"),
        ("wild Point->)).|y", "shapes.npk:5 y"),
        ("shapes.|OffGrid)", "shapes.npk:14 OffGrid"),
        ("(|shapes.OffGrid)", "file /p/shapes.npk"),
        ("(|HeapOom)", "prelude HeapOom"),
        ("int32(|Error:e)", "built in"),
    ] {
        assert_eq!(p.declared("main.npk", cursor), declared, "{cursor}");
    }
    // `area` of a `Self` is the trait's; of a `Point`, the one written for it.
    assert_eq!(
        p.declared("shapes.npk", "self.|area()"),
        "shapes.npk:8 area"
    );
    // An inline module sees nothing of the file around it.
    assert_eq!(
        p.declared("shapes.npk", "= |Point(int32:n) { pass"),
        "unknown"
    );
    assert_eq!(
        p.declared("shapes.npk", "pass |shallow"),
        "shapes.npk:15 shallow"
    );
    assert_eq!(p.declared("shapes.npk", "|Unit:scale"), "units.npk:2 Unit");
}

#[test]
fn an_import_may_be_written_with_escapes() {
    let p = program(&[
        (
            "a.npk",
            "mod:a;\nuse \"./\\x62.npk\".*;\nfunc:f = int32() { pass shown(); };\n",
        ),
        (
            "b.npk",
            "mod:b;\npub func:shown = int32() { pass 1i32; };\n",
        ),
    ]);
    assert_eq!(p.declared("a.npk", "pass |shown"), "b.npk:2 shown");
}

#[test]
fn only_public_names_come_through_a_wildcard_and_the_nearest_one_wins() {
    let p = program(&[
        (
            "a.npk",
            "mod:a;\nuse \"./b.npk\".*;\nuse \"./c.npk\".{both};\nuse \"b.npk\".*;\n\
             func:f = int32() { pass hidden_one() + shown() + both() + own() + passed(); };\n\
             func:own = int32() { pass 1i32; };\n",
        ),
        (
            "b.npk",
            "mod:b;\npub use \"./c.npk\".*;\nfunc:hidden_one = int32() { pass 1i32; };\n\
             pub func:shown = int32() { pass 1i32; };\npub func:both = int32() { pass 1i32; };\n\
             pub func:own = int32() { pass 1i32; };\n",
        ),
        // `b` and `c` pass each other's names on.
        (
            "c.npk",
            "mod:c;\npub use \"./b.npk\".*;\npub func:both = int32() { pass 1i32; };\n\
             pub func:passed = int32() { pass 1i32; };\n",
        ),
    ]);
    for (cursor, declared) in [
        ("|hidden_one()", "unknown"),
        ("|shown()", "b.npk:4 shown"),
        ("+ |both()", "c.npk:3 both"),
        ("+ |own()", "a.npk:6 own"),
        ("|passed()", "c.npk:4 passed"),
    ] {
        assert_eq!(p.declared("a.npk", cursor), declared, "{cursor}");
    }
}

#[test]
fn a_module_is_found_beside_the_file_that_names_it() {
    let p = program(&[
        (
            "app.npk",
            "mod:app;\nmod:tools;\nmod:parts;\nuse tools.*;\nuse parts.{bolt};\n\
             func:f = int32() { pass saw() + tools.saw() + bolt(); };\n",
        ),
        (
            "tools.npk",
            "mod:tools;\npub func:saw = int32() { pass 1i32; };\n",
        ),
        (
            "parts/mod.npk",
            "mod:parts;\npub func:bolt = int32() { pass 1i32; };\n",
        ),
    ]);
    assert_eq!(p.declared("app.npk", "pass |saw()"), "tools.npk:2 saw");
    assert_eq!(p.declared("app.npk", "tools.|saw()"), "tools.npk:2 saw");
    assert_eq!(p.declared("app.npk", "+ |bolt()"), "parts/mod.npk:2 bolt");
    let project = Project::new(&p);
    let at = |around: &str| project.file_at(Path::new("/p/app.npk"), p.offset("app.npk", around));
    assert_eq!(at("mod:|parts"), Some(PathBuf::from("/p/parts/mod.npk")));
    assert_eq!(at("pass s|aw()"), None);
}

const GENERIC: &str = "\
mod:gen;
struct:Point = { int32:x; };
struct:Box<T> = { T:held; Box<T>->?:next; };
enum:Tree<T> = { Leaf(T); Pair(Box<T>, Box<T>); };
trait:Named = { func:label = string(Self:self); assoc:Key; func:key = Key(Self:self); };
impl:<U>:Box<U> = { func:open = U(Box<U>:self) { pass self.held; }; };
#[derive(Clone, Eq)]
struct:Tag = { int64:n; };
impl:Tag:Named = { func:label = string(Tag:self) { pass \"tag\"; }; assoc:Key = Point; func:key = Self.Key(Tag:self) { fail 1i32; }; };
func:first<T> = T(T[]:xs) { pass xs[0i64]; };
func:show<N: Named> = string(N:named) { pass named.label(); };
func:use_all = int32(Tree<Point>:t, Point[]:ps, Tag:tag, Mutex<Point, 1i32>->:m) {
    Box<Point>:b = Box{ held: ps[1i64], next: NIL };
    int32:s = b.held.x + b.open().x + first(ps).x + first::<Point>(ps[0i64..1i64]).x;
    s = b.next?.next?.held.x;
    pick (move(t)) {
        (Tree.Leaf(p)) { s = p.x; },
        (Pair(l, _)) { s = l.held.x; }
    }
    pick (ps[0i64]) { (Point { x }) { s = x; } }
    Tag:copy = tag.clone();
    if (copy.eq(tag)) { s = tag.key().x; }
    Guard<Point>:g = relay m.lock();
    pass g.value.x;
};
Rules<Tag>:r_tag = { $.n > 0i64 };
func:half = Point(Point:p) ensures (result.x <= p.x) { pass p; };
";

#[test]
fn type_parameters_stand_for_what_they_are_given() {
    let p = program(&[("gen.npk", GENERIC)]);
    for (cursor, declared) in [
        ("b.held.|x + ", "gen.npk:2 x"),
        ("b.open().|x", "gen.npk:2 x"),
        ("first(ps).|x", "gen.npk:2 x"),
        ("first::<Point>(ps[0i64..1i64]).|x", "gen.npk:2 x"),
        ("next?.next?.|held", "gen.npk:3 held"),
        ("next?.next?.held.|x", "gen.npk:2 x"),
        ("s = p.|x; }", "gen.npk:2 x"),
        ("(|Pair(l", "gen.npk:4 Pair"),
        ("l.held.|x", "gen.npk:2 x"),
        ("{ s = |x; }", "gen.npk:20 x"),
        ("named.|label()", "gen.npk:5 label"),
        // Methods the compiler writes for `#[derive(…)]`.
        ("tag.|clone()", "prelude clone"),
        ("copy.|eq(tag)", "prelude eq"),
        ("tag.key().|x", "gen.npk:2 x"),
        ("g.value.|x", "gen.npk:2 x"),
        ("$.|n > ", "gen.npk:8 n"),
        ("result.|x", "gen.npk:2 x"),
    ] {
        assert_eq!(p.declared("gen.npk", cursor), declared, "{cursor}");
    }
}

#[test]
fn a_method_is_one_with_its_trait_and_every_impl_of_it() {
    let p = program(&[(
        "m.npk",
        "mod:m;\ntrait:Say = { func:say = int32(Self:self); };\nstruct:Dog = { int32:v; };\nstruct:Cat = { int32:v; };\n\
         impl:Dog:Say = { func:say = int32(Dog:self) { pass 1i32; }; };\n\
         impl:Cat:Say = { func:say = int32(Cat:self) { pass 2i32; }; };\n\
         impl:Dog = { func:say = int32(Dog:self) { pass 3i32; }; };\n\
         func:f = int32(Dog:d, Cat:c, dyn Say:any_one) {\n\
         drop d.say();\n\
         drop c.say();\n\
         drop any_one.say();\n\
         pass d.v + c.v;\n};\n",
    )]);
    // What `Dog` has by itself comes before what a trait gives it.
    assert_eq!(p.declared("m.npk", "d.|say()"), "m.npk:7 say");
    assert_eq!(p.references("m.npk", "d.|say()"), ["m.npk:7", "m.npk:9"]);
    assert_eq!(
        p.references("m.npk", "c.|say()"),
        ["m.npk:2", "m.npk:5", "m.npk:6", "m.npk:10", "m.npk:11"]
    );
    assert_eq!(p.references("m.npk", "d.|v"), ["m.npk:3", "m.npk:12"]);
}

#[test]
fn renaming_changes_every_place_and_nothing_else() {
    let p = shapes();
    let files = p.renamed("main.npk", "where_at.|y", "row").must("a rename");
    let [main, shapes, units] = &files[..] else {
        unreachable!("three files");
    };
    assert!(main.contains("Point{ x: ONE, row: 2i32, scale"), "{main}");
    assert!(main.contains("a = where_at.row;"));
    assert!(main.contains("(raw list_pop(@all)).row"));
    assert!(main.contains("wild Point->)).row"));
    assert!(shapes.contains("struct:Point = { int32:x; int32:row; Unit:scale; }"));
    assert!(shapes.contains("Point{ x: self.row, row: self.x, scale"));
    assert!(shapes.contains("struct:Secret = { int32:x; }"));
    assert_eq!(units, UNITS);
    // Through a `pub use`, a wildcard and a name in braces.
    let files = p
        .renamed("units.npk", "struct:|Unit", "Measure")
        .must("a rename");
    assert!(files[0].contains("scale: Measure{ name"));
    assert!(files[1].contains("pub use \"./units.npk\".Measure;"));
    assert!(files[1].contains("Measure:scale;"));
    let files = p
        .renamed("units.npk", "int32:|ONE", "FIRST")
        .must("a rename");
    assert!(files[0].contains(".{FIRST};") && files[0].contains("{ x: FIRST, y"));

    let g = program(&[("gen.npk", GENERIC)]);
    // The name a pattern binds is the field's, so its uses change too.
    let files = g.renamed("gen.npk", "b.held.|x + ", "col").must("a rename");
    assert!(
        files[0].contains("(Point { col }) { s = col; }"),
        "{}",
        files[0]
    );
    assert!(files[0].contains("ensures (result.col <= p.col)"));
    // An associated type is its trait's and every impl's.
    let files = g.renamed("gen.npk", "assoc:|Key;", "Id").must("a rename");
    assert!(files[0].contains("assoc:Id; func:key = Id(Self:self)"));
    assert!(files[0].contains("assoc:Id = Point; func:key = Self.Id(Tag:self)"));
}

#[test]
fn a_rename_that_would_change_the_program_is_refused() {
    let p = shapes();
    for (file, cursor, new, why) in [
        (
            "main.npk",
            "func:|main",
            "start",
            "`main` is called by the runtime under that name",
        ),
        (
            "main.npk",
            "int32:|a = p",
            "pick",
            "`pick` cannot be a name in Nitpick",
        ),
        (
            "main.npk",
            "int32:|a = p",
            "two words",
            "`two words` cannot be a name in Nitpick",
        ),
        (
            "main.npk",
            "int32:|a = p",
            "p",
            "`p` is already declared at main.npk:6",
        ),
        (
            "main.npk",
            "int32:|a = p",
            "n",
            "`n` is already declared at main.npk:11",
        ),
        (
            "main.npk",
            "|list_push(",
            "add",
            "`list_push` belongs to the language",
        ),
        (
            "main.npk",
            "got.|is_error",
            "bad",
            "this name belongs to the language",
        ),
        (
            "main.npk",
            "(|shapes.OffGrid)",
            "x",
            "this is the name of a file",
        ),
        (
            "main.npk",
            "mod:|main;",
            "x",
            "a file's header is named after the file",
        ),
        (
            "shapes.npk",
            "Point:|self) { pass self.x *",
            "me",
            "`self` is how a method names its value",
        ),
        (
            "shapes.npk",
            "{ int32:|x; int32:y",
            "y",
            "`y` is already declared at shapes.npk:5",
        ),
        (
            "shapes.npk",
            "{ int32:|x; int32:y",
            "flip",
            "`flip` is already declared at shapes.npk:12",
        ),
        (
            "shapes.npk",
            "struct:|Secret",
            "Point",
            "`Point` is already declared at shapes.npk:5",
        ),
        (
            "shapes.npk",
            "struct:|Secret",
            "List",
            "`List` belongs to the language",
        ),
        (
            "shapes.npk",
            "struct:|Secret",
            "Error",
            "`Error` belongs to the language",
        ),
        (
            "shapes.npk",
            "struct:|Secret",
            "grid",
            "`grid` already means something else at main.npk:9",
        ),
    ] {
        let refused = p.renamed(file, cursor, new).err().must(cursor);
        assert_eq!(refused, why, "{cursor} as {new}");
    }
    // A local or a field may have the name of a built-in function.
    assert!(p.renamed("main.npk", "int32:|a = p", "read").is_ok());
    assert!(p
        .renamed("shapes.npk", "{ int32:|x; int32:y", "close")
        .is_ok());

    // Hiding a name that is used further in would change what it means there.
    let p = program(&[(
        "main.npk",
        "mod:main;\nfixed int32:total = 1i32;\nfunc:f = int32(int32:n) { pass n + total; };\n\
         func:g = int32(int32:n) { pass n; };\nmacro:put = () { #caller(slot) = 1i32; };\n\
         func:h = NIL() { int32:slot = 0i32; #put(); pass NIL; };\n",
    )]);
    assert_eq!(
        p.renamed("main.npk", "f = int32(int32:|n)", "total")
            .err()
            .must("hidden"),
        "`total` already means something else at main.npk:3"
    );
    assert!(p
        .renamed("main.npk", "g = int32(int32:|n)", "total")
        .is_ok());
    assert_eq!(
        p.renamed("main.npk", "int32:|slot", "cell")
            .err()
            .must("a macro names it"),
        "cannot tell whether `slot` at main.npk:5 is the same"
    );
    // Files outside the open folders are read, never changed.
    let q = shapes();
    let main = PathBuf::from("/p/main.npk");
    let at = q.offset("main.npk", "|Point:p = ");
    assert_eq!(
        Project::new(&q).rename(std::slice::from_ref(&main), &main, at, "Dot"),
        Err("`Point` is declared outside the open folders".to_owned())
    );
}

#[test]
fn completion_knows_members_fields_and_what_is_in_reach() {
    let p = shapes();
    let main = Path::new("/p/main.npk");
    let project = Project::new(&p);
    let members = |around: &str| {
        let found = project.members_at(main, p.offset("main.npk", around));
        p.names(found.map(|members| members.declared))
    };
    assert_eq!(
        members("p.|twice()"),
        ["area", "flip", "scale", "twice", "x", "y"]
    );
    assert_eq!(
        members("p.tw|ice()"),
        ["area", "flip", "scale", "twice", "x", "y"]
    );
    assert_eq!(members("Found.|At(p"), ["At", "Many", "Nothing"]);
    assert!(members("grid.|deep").contains(&"Point".to_owned()));
    assert!(!members("grid.|deep").contains(&"Secret".to_owned()));
    assert_eq!(
        project.members_at(main, p.offset("main.npk", "exit |a;")),
        None
    );
    let fields = |around: &str| project.fields_at(main, p.offset("main.npk", around));
    assert_eq!(p.names(fields("Point{| x: ONE")), ["scale", "x", "y"]);
    assert_eq!(p.names(fields("2i32, |scale")), ["scale"]);
    assert_eq!(fields("list_push(@all, |p)"), None);

    let visible = p.names(Some(
        project.visible_at(main, p.offset("main.npk", "= Found.At(p, 3i64);|")),
    ));
    for name in [
        "p",
        "f",
        "a",
        "Point",
        "ONE",
        "grid",
        "main",
        "List",
        "string_concat",
    ] {
        assert!(visible.contains(&name.to_owned()), "{name}");
    }
    for name in ["all", "where_at", "Secret", "x", "area", "npk_frac_add"] {
        assert!(!visible.contains(&name.to_owned()), "{name}");
    }

    // While a file is being typed in.
    let typing = "mod:t;\nstruct:P = { int32:x; int32:y; };\nfunc:f = int32(P:p) {\n    P:q = P{ x: 1i32, \n    int32:z = p.\n    pass 0i32;\n};\n";
    let t = program(&[("t.npk", typing)]);
    let project = Project::new(&t);
    let path = Path::new("/p/t.npk");
    assert_eq!(
        t.names(
            project
                .members_at(path, t.offset("t.npk", "p.|\n"))
                .map(|members| members.declared)
        ),
        ["x", "y"]
    );
    assert_eq!(
        t.names(project.fields_at(path, t.offset("t.npk", "1i32, |\n"))),
        ["y"]
    );
}

#[test]
fn a_call_is_found_from_inside_its_arguments() {
    let p = program(&[(
        "c.npk",
        "mod:c;\nenum:E = { Pair(int32, string); };\nfunc:add = int32(int32:a, int32:b) { pass a + b; };\n\
         func:f = int32() {\n    int32:x = add(1i32, (2i32 + add(3i32, 4i32)));\n    E:e = E.Pair(5i32, \"six\");\n\
         \x20   drop list_push::<int32>(@xs, 7i32);\n    pass x;\n};\n",
    )]);
    let project = Project::new(&p);
    let call = |around: &str| {
        let found = project.call_at(Path::new("/p/c.npk"), p.offset("c.npk", around));
        found.map(|call| (p.shown(&call.target), call.argument))
    };
    let known = |name: &str, argument: usize| Some((name.to_owned(), argument));
    assert_eq!(call("add(|1i32"), known("c.npk:3 add", 0));
    assert_eq!(call("(2i32 |+ add"), known("c.npk:3 add", 1));
    assert_eq!(call("(3i32,| 4i32"), known("c.npk:3 add", 1));
    assert_eq!(call("\"si|x\""), known("c.npk:2 Pair", 1));
    assert_eq!(call("@xs, |7i32"), known("prelude list_push", 1));
    assert_eq!(call("pass |x;"), None);
}

#[test]
fn declarations_say_what_they_are() {
    let p = shapes();
    let file = &p.0[Path::new("/p/shapes.npk")];
    let decl = |name: &str| file.named(name)[0];
    assert_eq!(file.signature(decl("Point")), "pub struct:Point");
    assert_eq!(file.signature(decl("area")), "func:area = int32(Self:self)");
    assert_eq!(file.signature(decl("At")), "At(Point, int64)");
    assert_eq!(file.signature(decl("OffGrid")), "error:OffGrid");
    assert_eq!(
        file.comment_above(decl("Point")).as_deref(),
        Some("A point on the grid.")
    );
    assert_eq!(file.comment_above(decl("Secret")), None);
    let kinds: Vec<(DeclKind, &str)> = file
        .members(decl("Found"))
        .map(|i| (file.decls[i].kind, file.decls[i].name.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            (DeclKind::Variant, "Nothing"),
            (DeclKind::Variant, "At"),
            (DeclKind::Variant, "Many")
        ]
    );
}

/// Every name in these programs, which the compiler accepts, has a meaning.
#[test]
fn every_name_in_the_fixtures_and_the_prelude_is_known() {
    #[derive(Default)]
    struct Disk;
    impl Files for Disk {
        fn file(&self, path: &Path) -> Option<Arc<FileNames>> {
            let source = std::fs::read_to_string(path).ok()?;
            Some(Arc::new(FileNames::read(source)))
        }
    }
    let unknown = |project: &Project<'_>, path: &Path| -> Vec<String> {
        let file = project.file(path).must("the file");
        assert!(file.uses.len() > 5, "{}", path.display());
        (0..file.uses.len())
            .filter(|&i| project.meaning(path, &file, i) == Meaning::Unknown)
            .map(|i| file.text(&file.uses[i].span).to_owned())
            .collect()
    };
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/npk");
    let mut read = 0;
    for name in [
        "01_hello",
        "03_pump_ctrl",
        "05_borrows",
        "06_moves",
        "07_fixed_value",
        "08_lock_levels",
        "09_never_fails",
        "10_taint",
        "11_verification_surface",
        "13_bounds_proven",
        "15_disjoint_limit",
        "24_precedence_trap_parens",
        "25_ternary_nonary_templates",
    ] {
        let path = fixtures.join(format!("{name}.npk"));
        assert_eq!(unknown(&Project::new(&Disk), &path), [""; 0], "{name}");
        read += 1;
    }
    assert_eq!(read, 13);
    let prelude = unknown(&Project::new(&Disk), Path::new("prelude.npk"));
    // The prelude's own allocator is not for programs, and the built-in
    // functions with type parameters are written without declaring them.
    let mut left: Vec<&str> = prelude.iter().map(String::as_str).collect();
    left.sort_unstable();
    left.dedup();
    assert_eq!(left, ["CAP", "LEVEL", "N", "T", "alloc_managed"]);
}

/// What a name is read as depends on where it stands, as it does for the
/// compiler.
#[test]
fn a_type_is_no_local_and_a_value_no_associated_type() {
    let p = program(&[
        (
            "main.npk",
            "\
mod:main;
use \"./shapes.npk\" as shapes;
fixed int32:LEN = 2i32;
struct:Item = { int64:v; };
trait:Seq = { assoc:Item; func:next = Item(Self:self); func:zero = int64(Self:self) { pass Item{ v: 0i64 }.v; }; };
func:f = int64(int32:LEN) {
    int32[LEN]:a = [LEN, LEN];
    int64:n = #size_of<int32[LEN]>() + (a =>! int32[LEN]);
    shapes.Point:p = shapes.origin();
    pass n + p.x;
};
func:g = NIL(Item[]:items, string->:s) joins Duration{ ns: 1i64 } { items.ptr[1i64].v = 3i64; <-s = \"\"; };
",
        ),
        (
            "shapes.npk",
            "mod:shapes;\npub struct:Point = { int64:x; };\npub func:origin = Point() { fail 1i32; };\n",
        ),
    ]);
    for (cursor, declared) in [
        ("int32[|LEN]:a", "main.npk:3 LEN"),
        ("a = [|LEN, LEN]", "main.npk:6 LEN"),
        ("size_of<int32[|LEN]>", "main.npk:3 LEN"),
        ("=>! int32[|LEN]", "main.npk:3 LEN"),
        ("next = |Item(", "main.npk:5 Item"),
        ("pass |Item{", "main.npk:4 Item"),
        ("0i64 }.|v;", "main.npk:4 v"),
        ("func:g = NIL(|Item[]", "main.npk:4 Item"),
        ("p.|x;", "shapes.npk:2 x"),
        ("|items.ptr", "main.npk:12 items"),
        ("[1i64].|v = 3i64", "main.npk:4 v"),
        ("<-|s = ", "main.npk:12 s"),
    ] {
        assert_eq!(p.declared("main.npk", cursor), declared, "{cursor}");
    }
}

/// The type of what stands before the dot decides, through every way to
/// unwrap a result and to call a function.
#[test]
fn members_behind_results_calls_and_clauses() {
    let source = "\
mod:m;
error:E5;
struct:H = { int32:k; };
struct:P = { H->:lp; int32:kind; };
func:twice = int32(P:p, int32:n) { pass p.kind * n; };
func:kept = NIL(Result<Result<P->>>:r, H->:v) { (<-((r ?! E5) ?! E5)).lp = v; };
func:walk = int32(P[]:ps, Mutex<P, 1i32>->:lock, Channel<P>->:ch, P:p) {
    int64:i = 0i64;
    while (i < ps.len) decreases ps.len - i {
        P:m = ps[i];
        if (m.kind == 3i32) { pass 1i32; }
        i = i + 1i64;
    }
    drop \"text\".clone();
    drop ch.close();
    int32:len = p.twice(2i32);
    pass ps.nothing + p.missing(1i32);
};
";
    let p = program(&[("m.npk", source)]);
    for (cursor, declared) in [
        ("E5)).|lp = v", "m.npk:4 lp"),
        ("if (m.|kind == 3i32)", "m.npk:4 kind"),
        ("p.|twice(2i32)", "m.npk:5 twice"),
        ("\"text\".|clone()", "prelude clone"),
        ("ch.|close()", "built in"),
        ("decreases ps.|len", "built in"),
        // Nothing is said to belong to the language that does not.
        ("ps.|nothing", "unknown"),
        ("p.|missing(", "unknown"),
    ] {
        assert_eq!(p.declared("m.npk", cursor), declared, "{cursor}");
    }
}

/// A macro used as an item makes what it declares the module's own.
#[test]
fn names_that_come_from_a_macro() {
    let source = "\
mod:m;
struct:Box = { int32:n; };
trait:Pair = { func:one = int32(Self:self); func:two = int32(Self:self); };
macro:methods = () { func:one = int32(Box:self) { pass self.n; }; };
impl:Box:Pair = { #methods(); func:two = int32(Box:self) { pass self.n; }; };
macro:fields = () { int32:left; };
struct:Three = { #fields(); int32:right; };
macro:items = (K) { func:made = int32() { pass K; }; enum:Level = { Low; }; };
#items(3i32);
macro:leave = () { break out; };
func:f = int32(Three:t, Box:b) {
    out: while (true) unbounded { #leave(); }
    if (Level.Low == Level.Low) { pass raw made() + t.left; }
    pass t.right + b.two();
};
";
    let p = program(&[("m.npk", source)]);
    assert_eq!(p.declared("m.npk", "raw |made()"), "m.npk:8 made");
    assert_eq!(p.declared("m.npk", "if (Level.|Low"), "m.npk:8 Low");
    let files = p.renamed("m.npk", "func:|made", "built").must("a rename");
    assert!(files[0].contains("raw built() + t.left"));
    // One of these may be the other, or the name is not the only one.
    for (cursor, line) in [
        ("trait:Pair = { func:|one", 4),
        ("methods = () { func:|one", 3),
        ("int32:|left; };", 13),
        ("|out: while", 10),
    ] {
        let why = p.renamed("m.npk", cursor, "other").err().must(cursor);
        assert!(
            why.starts_with("cannot tell whether") && why.contains(&format!("at m.npk:{line} ")),
            "{cursor}: {why}"
        );
    }
    for (cursor, new) in [
        ("func:two = int32(Box|:self", "Chest"),
        ("int32:|right", "west"),
    ] {
        p.renamed("m.npk", cursor, new).must(cursor);
    }
}

/// Reading stops following what is nested beyond any real program, and says
/// that it does not know instead of leaving a name out.
#[test]
fn a_name_nested_too_deep_is_not_renamed_past() {
    let source = format!(
        "mod:d;\nfunc:f = int32(int32:n) {{ pass {}n{}; }};\nfunc:g = int32(int32:n) {{ pass n; }};\n",
        "(1i32 + ".repeat(1_000),
        ")".repeat(1_000)
    );
    let p = program(&[("d.npk", &source)]);
    assert_eq!(p.declared("d.npk", "+ |n)"), "unknown");
    assert_eq!(
        p.renamed("d.npk", "f = int32(int32:|n)", "m"),
        Err("cannot tell whether `n` at d.npk:2 is the same".to_owned())
    );
}

/// What cannot be a program is read to its end, and quickly.
#[test]
fn broken_and_hostile_files_are_read_to_their_end() {
    let started = std::time::Instant::now();
    let deep = |open: &str, close: &str, n: usize| {
        format!(
            "mod:d;\nfunc:f = int32() {{ int32:x = {}x{}; }};\n",
            open.repeat(n),
            close.repeat(n)
        )
    };
    let chain = format!(
        "mod:d;\nstruct:S = {{ Result<S>:r; S->:n; }};\nfunc:f = int32(S:s) {{ pass s{}; }};\n",
        ".r.value".repeat(3_000)
    );
    for source in [
        String::new(),
        "mod:".to_owned(),
        "}}}} func:f = { ( [ <".to_owned(),
        "func:".repeat(20_000),
        "pick ({ (".repeat(20_000),
        "struct:S = { S:s; };\nfunc:f = int32(S:s) { pass s.s.s.s; };\ntrait:T = T & { };\nimpl:T:T = { };\n".to_owned(),
        "assoc:A = A;\ntrait:T<A> = { assoc:A = A; func:f = A(A:a) { pass a.a; }; };\n".to_owned(),
        "use a.*;\nuse b.*;\nmod:a = { pub use b.*; };\nmod:b = { pub use a.*; };\nfunc:f = int32() { pass a.x + zz; };\n".to_owned(),
        deep("(", ")", 50_000),
        deep("[", "]", 50_000),
        deep("P{ a: ", "}", 50_000),
        deep("pick (x) { (A(x)) { x = ", "} }", 20_000),
        chain,
    ] {
        let p = program(&[("d.npk", &source)]);
        let path = Path::new("/p/d.npk");
        let project = Project::new(&p);
        let file = &p.0[path];
        for i in (0..file.uses.len()).step_by(1 + file.uses.len() / 200) {
            let _ = project.meaning(path, file, i);
        }
        for at in [0, source.len() / 2, source.len()] {
            let _ = project.meaning_at(path, at);
            let _ = project.members_at(path, at);
            let _ = project.visible_at(path, at);
            let _ = project.fields_at(path, at);
            let _ = project.call_at(path, at);
        }
    }
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}
