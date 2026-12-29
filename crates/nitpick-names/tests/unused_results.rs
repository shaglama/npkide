//! What is offered for a call whose result is left over, in the words of the
//! editor and in the judgement of the compiler.

use std::collections::BTreeMap;
use std::fs;
use std::io::Error;
use std::path::PathBuf;

use nitpick_names::{Editor, OpenFiles, Store};
use nitpick_oracle::{discover_npkc, NpkcOracle};
use nitpick_proto::domain::{CodeFix, ShadowWorkspaceSnapshot};
use nitpick_proto::ports::CompilerOraclePort;
use nitpick_syntax::LineIndex;

const TOOLS: &str = "\
mod:tools;
pub error:Worn;
pub func:sharpen = NIL() never fails { pass; };
pub func:count = int32() never fails { pass 3i32; };
pub func:lend = NIL(int32:n) { if (n > 3i32) { fail Worn; } pass; };
";

/// Each line that ends in a comment holds a call whose result is left over.
const MAIN: &str = "\
mod:main;
use \"./tools.npk\".*;
use \"./tools.npk\" as tools;

struct:Box = { int32:n; };
enum:Shape = { Circle(int32); Square; };
trait:Hums = {
    func:hum = NIL(Self->:self) never fails;
};
impl:Box = {
    func:shut = NIL(Box->:self) never fails { self.n = 1i32; pass; };
    func:read = int32(Box->:self) never fails { pass self.n; };
    func:shake = NIL(Box->:self) { if (self.n > 3i32) { fail tools.Worn; } pass; };
};
impl:Box:Hums = {
    func:hum = NIL(Box->:self) never fails { self.n = 2i32; pass; };
};
func:maybe = int32(int32:n) { if (n > 3i32) { fail tools.Worn; } pass n; };
func:same<T> = T(move T:v) never fails { pass v; };

func:calls = NIL(int32:n) {
    Box:b = Box{ n: 1i32 };
    Box[2]:both = [Box{ n: 1i32 }, Box{ n: 2i32 }];
    sharpen(); // drop sharpen();
    tools.sharpen(); // drop tools.sharpen();
    count(); // discard(raw count());
    lend(n); // relay lend(n); | lend(n) ?| NIL;
    maybe(n + 1i32); // discard(relay maybe(n + 1i32));
    b.shut(); // drop b.shut();
    b.hum(); // drop b.hum();
    b.read(); // discard(raw b.read());
    both[1i64].shake(); // relay both[1i64].shake(); | both[1i64].shake() ?| NIL;
    same::<int32>(n); // discard(raw same::<int32>(n));
    if (n > 1i32) { sharpen(); } // drop sharpen();
    defer { lend(1i32); } // lend(1i32) ?| NIL;
    wild int8->:page = alloc(8i64);
    mcpy(page, page, 0i64); // discard(mcpy(page, page, 0i64));
    dalloc(page);
    pass;
};
func:safe = int32(int32:n) never fails {
    lend(n); // lend(n) ?| NIL;
    pass n;
};
func:main = int32(cstring[]:_~argv) {
    calls(1i32); // calls(1i32) ?| NIL;
    discard(raw safe(1i32));
    drop sharpen();
    exit 0i32;
};
";

struct Work {
    folder: tempfile::TempDir,
    store: Store,
    open: OpenFiles,
}

impl Work {
    fn new(main: &str) -> Result<Self, Error> {
        let folder = tempfile::tempdir()?;
        fs::write(folder.path().join("tools.npk"), TOOLS)?;
        fs::write(folder.path().join("main.npk"), main)?;
        Ok(Self {
            folder,
            store: Store::default(),
            open: OpenFiles::default(),
        })
    }

    fn main(&self) -> PathBuf {
        self.folder.path().join("main.npk")
    }

    fn fixes(&self) -> Vec<CodeFix> {
        let folders = [self.folder.path().to_path_buf()];
        Editor::new(&self.store, &self.open, &folders).unused_results(&self.main())
    }
}

/// A text with some fixes made, the way an editor would.
fn fixed<'f>(text: &str, fixes: impl IntoIterator<Item = &'f CodeFix>) -> String {
    let lines = LineIndex::new(text);
    let mut edits: Vec<(usize, usize, &str)> = fixes
        .into_iter()
        .flat_map(|fix| &fix.edits)
        .map(|e| {
            (
                lines.offset_utf16(e.range.start_line - 1, e.range.start_col - 1),
                lines.offset_utf16(e.range.end_line - 1, e.range.end_col - 1),
                e.new_text.as_str(),
            )
        })
        .collect();
    edits.sort_by_key(|e| std::cmp::Reverse((e.0, e.1)));
    let mut out = text.to_owned();
    for (start, end, new) in edits {
        out.replace_range(start..end, new);
    }
    out
}

/// What is offered on each line, as the statements it makes.
fn offered(text: &str, fixes: &[CodeFix]) -> BTreeMap<u32, Vec<String>> {
    let mut found: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for fix in fixes {
        let line = fix.edits[0].range.start_line;
        let after = fixed(text, [fix]);
        let changed = after.lines().nth(line as usize - 1).unwrap_or_default();
        let (code, _) = changed.split_once(" // ").unwrap_or((changed, ""));
        found.entry(line).or_default().push(code.trim().to_owned());
    }
    found
}

#[test]
fn a_call_is_written_the_way_its_function_needs() -> Result<(), Error> {
    let fixes = Work::new(MAIN)?.fixes();
    let wanted: BTreeMap<u32, Vec<String>> = (1u32..)
        .zip(MAIN.lines())
        .filter_map(|(number, line)| {
            let (code, ways) = line.split_once(" // ")?;
            // What stands around the statement on its line stays.
            let around = |way: &str| match code.trim().split_once("{ ") {
                Some((before, _)) => format!("{before}{{ {way} }}"),
                None => way.to_owned(),
            };
            Some((number, ways.split(" | ").map(around).collect()))
        })
        .collect();
    assert_eq!(offered(MAIN, &fixes), wanted);
    assert!(fixes.iter().all(|f| f.code == "NITPICK-TYPE-039"));
    let title = |line: u32| {
        let on_line = fixes.iter().filter(|f| f.edits[0].range.start_line == line);
        on_line.map(|f| f.title.as_str()).collect::<Vec<_>>()
    };
    let of = |text: &str| (1u32..).zip(MAIN.lines()).find(|(_, l)| l.contains(text));
    let line = of("    lend(n); // relay").map_or(0, |(number, _)| number);
    assert_eq!(
        title(line),
        [
            "Hand its error on: `relay lend(n);`",
            "Go on after an error: `lend(n) ?| NIL;`"
        ]
    );
    Ok(())
}

#[test]
fn nothing_is_offered_where_no_result_is_left_over() -> Result<(), Error> {
    let main = "\
mod:main;
use \"./tools.npk\".*;
enum:Shape = { Circle(int32); Square; };
async func:later = NIL() { pass; };
func:main = int32(cstring[]:_~argv) {
    func int32():pick_one = count;
    int32:a = raw count();
    a = raw count();
    drop sharpen();
    lend(1i32) ?! Worn;
    lend(1i32) ?| NIL;
    discard(raw count());
    unknown(a);
    pick_one();
    later();
    (count());
    raw count() + raw count();
    a = count();
    `&{count()}`;
    // count();
    exit a;
};
";
    let fixes = Work::new(main)?.fixes();
    assert_eq!(offered(main, &fixes), BTreeMap::new());
    // Half a program is no reason to stop reading.
    for cut in (0..MAIN.len()).step_by(7) {
        let part = MAIN.get(..cut).unwrap_or_default();
        Work::new(part)?.fixes();
    }
    Ok(())
}

#[tokio::test]
async fn the_compiler_takes_every_way() -> Result<(), Error> {
    if discover_npkc(None).is_none() {
        nitpick_testkit::skipped("npkc");
        return Ok(());
    }
    let work = Work::new(MAIN)?;
    let fixes = work.fixes();
    let codes = |text: String| {
        let snapshot = ShadowWorkspaceSnapshot {
            workspace_root: work.folder.path().display().to_string(),
            unsaved_buffers: BTreeMap::from([("main.npk".to_owned(), text)]),
            extra_picky_no_wildx: false,
        };
        async move {
            let bundle = NpkcOracle::new("main.npk")
                .run_npkc_analysis(&snapshot)
                .await
                .map_err(Error::other)?;
            let said = bundle.diagnostics.into_iter();
            // The program has no `failsafe`, which npkc says last of all.
            let said = said.filter(|d| !d.code.starts_with("NITPICK-REACH-"));
            Ok::<_, Error>(
                said.map(|d| (d.range.start_line, d.code))
                    .collect::<Vec<_>>(),
            )
        }
    };
    let refused: Vec<(u32, String)> = offered(MAIN, &fixes)
        .into_keys()
        .map(|line| (line, "NITPICK-TYPE-039".to_owned()))
        .collect();
    assert_eq!(codes(MAIN.to_owned()).await?, refused);
    // The first offer for every call, then the last one.
    let mut first: BTreeMap<u32, &CodeFix> = BTreeMap::new();
    let mut last: BTreeMap<u32, &CodeFix> = BTreeMap::new();
    for fix in &fixes {
        let line = fix.edits[0].range.start_line;
        first.entry(line).or_insert(fix);
        last.insert(line, fix);
    }
    for chosen in [first, last] {
        let text = fixed(MAIN, chosen.into_values());
        assert_eq!(codes(text.clone()).await?, [], "{text}");
    }
    Ok(())
}
