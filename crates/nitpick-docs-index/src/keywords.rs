//! Cards for the keywords: what a word does, an example, and where to read on.
//!
//! A search cannot find these. Half of the keywords are everyday words (`in`,
//! `is`, `end`, `use`, `move`) that stand in hundreds of sections, and most
//! sections that are about a keyword begin with how a design came about. So
//! the place where the documentation explains each keyword is written down
//! here, and a test holds every keyword to a place that exists. The words on
//! a card are the documentation's own, except for the few it has none for.

use std::collections::BTreeMap;

use crate::cards::{closed_fences, code_spans, shortened, table_cells, DESCRIPTION_CHARS};
use crate::BundleEntry;

/// What the documentation says about a keyword.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeywordCard {
    /// The word, what it does, an example and the section's title, in Markdown.
    pub markdown: String,
    /// The section to read on in.
    pub section_id: u32,
}

/// Its rows are an example and what it means.
const CHEAT_SHEET: &str = "02_CHEAT_SHEET";

/// Characters of a section shown where the section's beginning is the answer.
const BEGINNING_CHARS: usize = 600;

/// Where each keyword is explained: the words, the file and the beginning of
/// the section's title, the beginning of the paragraph or list item that
/// explains them, and the beginning of an example in the cheat sheet.
///
/// Without a paragraph it is the meaning the cheat sheet gives its example,
/// and without either the beginning of the section.
#[rustfmt::skip]
const PLACES: &[[&str; 5]] = &[
    // Deciding and repeating.
    ["if else", "06_CONTROL", "Choosing with `if`", "", "if (flag)"],
    ["is", "06_CONTROL", "Choosing with `if`", "`is (cond) : a : b` is", ""],
    ["pick", "06_CONTROL", "Matching a value with `pick`", "`pick` compares one value", "pick (n)"],
    ["where", "06_CONTROL", "Matching a value with `pick`", "`where (…)` adds a guard", ""],
    ["fall", "06_CONTROL", "Running a later arm too with `fall`", "`fall second;` runs", ""],
    ["give", "CONTROL_REFERENCE", "1.2.2 `pick` Control Modifiers", "**`give expr;`**", ""],
    ["for in", "06_CONTROL", "Walking a range or an array with `for`", "`for` goes through a range", "for (int32:i in 1i32..3i32)"],
    ["while decreases", "06_CONTROL", "Repeating with `while`", "", "while (x < 3i32) decreases"],
    ["unbounded", "06_CONTROL", "A loop that may not end", "", "while (true) unbounded"],
    ["when then end", "06_CONTROL", "Knowing whether a loop ran", "", "when (k > 0i32)"],
    ["till", "06_CONTROL", "Counting with `till` and `loop`", "", "int64:s = 0i64; till("],
    ["loop", "06_CONTROL", "Counting with `till` and `loop`", "`loop(start, limit, step)`", "loop(0i32, 10i32, 3i32)"],
    ["break continue", "06_CONTROL", "Leaving early with `break` and `continue`", "", "break;"],
    ["exit", "06_CONTROL", "Ending the program with `exit`", "`exit status;` ends", ""],
    // Not keywords, but the two functions that the language itself calls.
    ["main", "01_QUICK_START", "A first program", "`main` takes the command line", ""],
    ["failsafe", "05_ERRORS", "`failsafe`", "Every program has exactly one", ""],
    // Functions and their results.
    ["func", "MODULE_REFERENCE", "4. Functions (`func:`)", "", "func:f = int32() never fails"],
    ["never fails", "05_ERRORS", "A function that can fail", "", "func:f = int32() never fails"],
    ["pass", "CONTROL_REFERENCE", "4.3 Returns", "**`pass expr;`**", ""],
    ["return", "CONTROL_REFERENCE", "4.3 Returns", "**`return Result{value: v};`**", ""],
    ["fail", "05_ERRORS", "A function that can fail", "", "fail MissingItem"],
    ["relay", "05_ERRORS", "Passing a failure up with `relay`", "", "int32:a = relay lookup"],
    ["raw", "01_QUICK_START", "Functions and Result", "", "int32:a = raw answer"],
    ["drop", "05_ERRORS", "Setting a result aside on purpose", "", "drop note();"],
    ["discard", "05_ERRORS", "Setting a result aside on purpose", "", "discard(raw answer"],
    ["defer", "05_ERRORS", "`defer`, and what a trap skips", "", "defer {"],
    ["error", "05_ERRORS", "Declaring your own errors", "", ""],
    ["Result", "TYPE_REFERENCE", "11.2 Result", "", "Result<T>"],
    ["inline noinline", CHEAT_SHEET, "Declarations and modules", "", "inline func:a"],
    ["comptime", "MACRO_REFERENCE", "8. `comptime`", "", "comptime func:f"],
    ["macro", "MACRO_REFERENCE", "1. Declaring a macro", "", ""],
    ["defaults", "OP_REFERENCE", "0.1 Expression semantics", "**The `Result` fallback is `?|`", ""],

    // Modules.
    ["mod", "10_MODULES", "A program in two files", "", "mod:example;"],
    ["pub", "10_MODULES", "What stays private", "To let other files use a function", ""],
    ["use", "10_MODULES", "The ways to import", "", "use \"./helpers.npk\""],
    ["as", "10_MODULES", "The ways to import", "`use \"./shapes.npk\" as sh;`", ""],
    ["extern", "MODULE_REFERENCE", "5. Driver Interfaces (`extern`)", "", ""],
    // Types a program declares.
    ["struct", "07_STRUCTS_ENUMS", "Declaring a struct and making one", "`struct:Point = { … };` declares", "struct:Point ="],
    ["enum", "07_STRUCTS_ENUMS", "Enums: one of a fixed list", "An enum lists every choice", "enum:Color ="],
    ["fixed", "TYPE_REFERENCE", "26. `fixed`", "", "fixed int64:n"],
    ["sealed", "10_MODULES", "`sealed` and `hidden` fields", "", "pub struct:S = { sealed"],
    ["hidden", "10_MODULES", "`sealed` and `hidden` fields", "", "hidden int32:x;"],
    ["Rules limit", "VERIFICATION_REFERENCE", "2. Value Constraints: `limit<Rules>`", "", "Rules<int64>:small"],
    ["trait", "11_GENERICS_TRAITS", "Saying what a type can do: traits", "", "trait:Read ="],
    ["impl", "11_GENERICS_TRAITS", "Saying what a type can do: traits", "", "impl:Point:Read ="],
    ["Self", "11_GENERICS_TRAITS", "Saying what a type can do: traits", "`trait:Shape` declares two methods", ""],
    ["assoc", "TRAITS_REFERENCE", "2.3 Associated Types (`assoc`)", "", ""],
    ["derive", "TRAITS_REFERENCE", "2.5 Derive Attributes", "", ""],
    ["opaque", "TRAITS_REFERENCE", "2.7 Data Hiding and Opaque Types", "`opaque` is a", ""],
    ["dyn", "TRAITS_REFERENCE", "5.2 Dynamic (`dyn`)", "Explicit opt-in", ""],
    // Types the language has.
    ["bool", "TYPE_REFERENCE", "1.1 Booleans", "", "bool"],
    ["int8 int16 int32 int64 uint8 uint16 uint32 uint64", "04_NUMBERS", "Choosing an integer type", "The everyday signed types are", ""],
    ["int128 int256 int512 int1024 int2048 int4096", "04_NUMBERS", "Wide integers", "When 64 bits are not enough", ""],
    ["uint128 uint256 uint512 uint1024 uint2048 uint4096", "04_NUMBERS", "Wide integers", "When 64 bits are not enough", ""],
    ["flt32 flt64", "04_NUMBERS", "Floats", "`flt32` keeps about 7", ""],
    ["flt128", "04_NUMBERS", "Floats", "`flt128` only stores", ""],
    ["flt256 flt512", "TYPE_REFERENCE", "1.4 IEEE Floating Point", "`flt256`/`flt512` are", ""],
    ["tbb8 tbb16 tbb32 tbb64 tbb128 tbb256 ERR", "04_NUMBERS", "When overflow should be a value: tbb", "Sometimes a program should notice", ""],
    ["is_err", "04_NUMBERS", "When overflow should be a value: tbb", "`is_err(x)` tells you", ""],
    ["tfp32 tfp64 tfp128 tfp256", "04_NUMBERS", "Fixed point: tfp", "The `tfp` types hold", ""],
    ["frac8 frac16 frac32 frac64", "04_NUMBERS", "Exact fractions: frac", "`frac8`, `frac16`", ""],
    ["trit tryte nit nyte", "12_TERNARY_NONARY", "The four types and their literals", "", "tryte:n = 29524;"],
    ["dim256", "TYPE_REFERENCE", "5a. Dimensional Analysis Type", "", "dim256<Meters>:d"],
    ["char8 char16 char32", "TYPE_REFERENCE", "2.1 Character Widths", "", ""],
    ["string", "08_STRINGS_MOVES", "A string owns its text", "A `string` is a small header", "string:s = \"hello\""],
    ["cstring", "TYPE_REFERENCE", "3.2.1 `cstring`", "`string` is `{ptr, len, cap}`", ""],
    ["buffer", "TYPE_REFERENCE", "23. buffer", "The **owning** byte container", ""],
    ["Optional", "TYPE_REFERENCE", "11.1 Optional", "", "T?"],
    ["NIL", "TYPE_REFERENCE", "`NIL` — No Value", "", ""],

    ["any", "TYPE_REFERENCE", "`any` — Type-Erased Pointer", "", ""],
    ["range", "DECISIONS", "1. `lo..hi` has a type of its own", "**A range is a value of type", ""],
    ["simd", "TYPE_REFERENCE", "14. SIMD Types", "", ""],
    ["complex", "TYPE_REFERENCE", "21. complex<T>", "", ""],
    ["fd", "BUILTIN_REFERENCE", "3. Syscalls", "", "fd"],
    ["pid tid", "BUILTIN_REFERENCE", "3. Syscalls", "", "pid, tid"],
    ["uid gid", "BUILTIN_REFERENCE", "3. Syscalls", "", "uid, gid"],
    ["oflags", "TYPE_REFERENCE", "8. Flag Types", "", "oflags"],
    ["prot", "TYPE_REFERENCE", "8. Flag Types", "", "prot"],
    ["mflags", "TYPE_REFERENCE", "8. Flag Types", "", "mflags"],
    ["fmode", "TYPE_REFERENCE", "8. Flag Types", "", "fmode"],
    ["OwnedFd", "IO_REFERENCE", "6. Lifetime", "", "OwnedFd:o"],
    // Memory.
    ["move", "08_STRINGS_MOVES", "Handing a string over with `move`", "`move(name)` hands", ""],
    ["stack", "MEMORY_REFERENCE", "1.2 `stack`", "", "stack int32[2]:a"],
    ["wild", "MEMORY_REFERENCE", "1.3 `wild`", "", "wild int8->:p"],
    ["wildx", "MEMORY_REFERENCE", "1.4 `wildx`", "", "wildx uint8->:p"],
    ["nodrop", "MEMORY_REFERENCE", "2.2 `nodrop`", "The `nodrop` keyword acts", ""],
    ["arena", "MEMORY_REFERENCE", "4. `Handle<T>` and Arena Allocators", "", "arena<int64>:a"],
    ["Handle", "MEMORY_REFERENCE", "4. `Handle<T>` and Arena Allocators", "", "Handle<int64>:h"],
    ["shared_arena", "MEMORY_REFERENCE", "4.3 `shared_arena<T>`", "", "shared_arena<int64>:a"],
    // Doing several things at once.
    ["async await", "CONCURRENCY_REFERENCE", "2.1 Declaring and awaiting", "", "async func:later"],
    ["thread", "DECISIONS", "1. A thread body is a function", "", ""],
    ["Future", "CONCURRENCY_REFERENCE", "2.4 `Future<T>` and coroutine frames", "**`Future<T>` is an internal", ""],
    ["atomic", "CONCURRENCY_REFERENCE", "4. Atomics", "", "atomic<int32>:at"],
    ["relaxed acquire release acq_rel seq_cst", "CONCURRENCY_REFERENCE", "4.3 Strict sequential consistency", "**All high-level `atomic<T>`", ""],
    ["Channel", "CONCURRENCY_REFERENCE", "6.1 Shape", "", ""],
    ["gives", "CONCURRENCY_REFERENCE", "6.1 Shape", "", "func:make = Channel"],
    ["Mutex RwLock CondVar Barrier", "CONCURRENCY_REFERENCE", "9. Synchronization primitives", "", ""],
    ["acquires", "VERIFICATION_REFERENCE", "7. Deadlock", "", "func:take = int32() acquires"],
    // Contracts and proofs.
    ["requires", "VERIFICATION_REFERENCE", "3. Function Contracts", "", "requires n > 0i32"],
    ["ensures old result", "VERIFICATION_REFERENCE", "3. Function Contracts", "", "ensures result == old(n)"],
    ["invariant", "VERIFICATION_REFERENCE", "4. Loop Invariants", "", "while (n < 3i32) decreases 3i32 - n invariant"],
    ["prove", "VERIFICATION_REFERENCE", "1.2 `prove`", "", "prove(1i32"],
    ["assert_static", "VERIFICATION_REFERENCE", "1.1 `assert_static`", "", "assert_static(1i32"],
];

/// The keywords no page explains in a sentence or two: the words, the file
/// and the beginning of the title of the section to read on in, what they do
/// and an example.
#[rustfmt::skip]
const IN_OUR_WORDS: &[[&str; 5]] = &[
    [
        "array", "TYPE_REFERENCE", "9.2 Arrays (Fixed)",
        "Reserved. The type of an array is written with the number of its elements after the type of one.",
        "int32[3]:a = [1i32, 2i32, 3i32];",
    ],
    [
        "cfg", "LEXICAL_REFERENCE", "4. Keywords",
        "Reserved: nothing in the language uses this word yet, and it cannot name anything.",
        "",
    ],
    [
        "Guard", "CONCURRENCY_REFERENCE", "9. Synchronization primitives",
        "Holds a `Mutex`, or an `RwLock` for writing. The value it protects is the guard's `.value`, and the lock is released at the end of the guard's block.",
        "Guard<Config>:guard = relay await cfg_lock.acquire(deadline);",
    ],
    [
        "RGuard", "CONCURRENCY_REFERENCE", "9. Synchronization primitives",
        "Holds an `RwLock` for reading, beside other readers. The guard's `.value` can be read and not written, and the lock is released at the end of the guard's block.",
        "RGuard<Config>:guard = relay await cfg_lock.read(deadline);",
    ],
    [
        "joins", "DECISIONS", "2. `joins <const Duration>`",
        "The longest time the end of a block waits for a `thread` function started in it: a constant `Duration`, written after the parameters. A thread that takes longer sends the program to `failsafe`.",
        "thread async func:worker = NIL(int64:n) joins LIMIT { … };",
    ],
    [
        "NULL", "TYPE_REFERENCE", "`NULL` — No Pointer",
        "The pointer to nothing. Only a `wild` pointer can hold it. A plain pointer always points at something, and one that may be absent is an Optional, `T->?`, whose empty value is `NIL`.",
        "wild int32->:p = NULL;",
    ],
    [
        "on with", "TYPE_REFERENCE", "11.2 Result",
        "Part of `fails on … with errno`, the contract a C function had to declare while programs could call C directly. They no longer can, and the compiler refuses the contract (`NITPICK-EXTERN-002`).",
        "",
    ],
    [
        "pure", "VERIFICATION_REFERENCE", "3. Function Contracts",
        "Promises that a function's result depends on its arguments and on nothing else: it allocates nothing, reads and writes nothing outside, and calls only functions that are `pure` too. The compiler checks that. A contract can call only a function that is `pure` and `never fails`.",
        "func:twice = int32(int32:n) pure never fails { … };",
    ],
    [
        "true false", "TYPE_REFERENCE", "1.1 Booleans",
        "The two values of `bool`.",
        "bool:found = false;",
    ],
    [
        "unit", "TYPE_REFERENCE", "5a. Dimensional Analysis Type",
        "Names a unit for `dim256`, made of other units with `*` and `/`.",
        "unit:Newtons = Kilograms * Meters / (Seconds * Seconds);",
    ],
];

/// Reads the card of every keyword out of the bundled documentation.
pub(crate) fn read_keyword_cards(sections: &[BundleEntry]) -> BTreeMap<String, KeywordCard> {
    let mut cards = BTreeMap::new();
    for [words, file, title, start, example] in PLACES {
        let Some((id, section)) = section_of(sections, file, title) else {
            continue;
        };
        let row = cheat_sheet_row(sections, example);
        let text = if !start.is_empty() {
            passage(&section.markdown, start)
        } else if !example.is_empty() {
            row.as_ref()
                .map(|(_, meaning)| shortened(meaning, DESCRIPTION_CHARS))
        } else {
            Some(beginning(&section.markdown))
        };
        let Some(text) = text else {
            continue;
        };
        let example = row.map(|(example, _)| example).unwrap_or_default();
        for word in words.split(' ') {
            cards.insert(word.to_owned(), card(word, &text, &example, id, section));
        }
    }
    for [words, file, title, text, example] in IN_OUR_WORDS {
        let Some((id, section)) = section_of(sections, file, title) else {
            continue;
        };
        let example = if example.is_empty() {
            String::new()
        } else {
            format!("`{example}`")
        };
        for word in words.split(' ') {
            cards.insert(word.to_owned(), card(word, text, &example, id, section));
        }
    }
    cards
}

fn card(word: &str, text: &str, example: &str, id: usize, section: &BundleEntry) -> KeywordCard {
    let mut markdown = format!("**`{word}`**\n\n{text}");
    // A list of names is the spelling of a type, not an example of its use.
    let names = |c: char| c.is_alphanumeric() || matches!(c, ' ' | ',' | '`' | '_');
    if !example.chars().all(names) {
        markdown.push_str(&format!("\n\nExample: {example}"));
    }
    // Without the notes behind it: "8. Flag Types (D-044, D-230; landed 1.4.8)".
    let title = section.title.split(" (D-").next().unwrap_or_default();
    let title = title.replace("**", "");
    let file = file_name(&section.rel_path);
    markdown.push_str(&format!("\n\n*{} ({file})*", title.trim()));
    KeywordCard {
        markdown,
        section_id: u32::try_from(id).unwrap_or(u32::MAX),
    }
}

fn file_name(rel_path: &str) -> &str {
    rel_path.rsplit('/').next().unwrap_or(rel_path)
}

/// The section of a file whose title begins like this.
fn section_of<'a>(
    sections: &'a [BundleEntry],
    file: &str,
    title: &str,
) -> Option<(usize, &'a BundleEntry)> {
    sections.iter().enumerate().find(|(_, section)| {
        section.title.starts_with(title)
            && file_name(&section.rel_path).strip_suffix(".md") == Some(file)
    })
}

/// The cheat sheet's row whose example begins like this: the example and what
/// it means, both in Markdown.
fn cheat_sheet_row(sections: &[BundleEntry], example: &str) -> Option<(String, String)> {
    if example.is_empty() {
        return None;
    }
    sections
        .iter()
        .filter(|s| file_name(&s.rel_path).strip_suffix(".md") == Some(CHEAT_SHEET))
        .flat_map(|section| section.markdown.lines())
        .filter_map(table_cells)
        .find_map(|cells| match cells.as_slice() {
            [shown, meaning]
                if code_spans(shown)
                    .first()
                    .is_some_and(|code| code.starts_with(example)) =>
            {
                Some((shown.clone(), without_links(meaning)))
            }
            _ => None,
        })
}

/// A line without the marks of a quotation and of a list item before it.
fn content(line: &str) -> &str {
    let line = line.trim_start_matches(['>', ' ']);
    line.strip_prefix("- ")
        .or(line.strip_prefix("* "))
        .unwrap_or(line)
        .trim()
}

/// Whether a line cannot belong to the paragraph the line before it is in.
fn starts_anew(line: &str) -> bool {
    let line = line.trim_start_matches(['>', ' ']);
    line.trim().is_empty()
        || ["- ", "* ", "|", "#", "```"]
            .iter()
            .any(|mark| line.starts_with(mark))
}

/// The paragraph or list item of a section that begins like this, on one line.
fn passage(markdown: &str, start: &str) -> Option<String> {
    let mut lines = markdown
        .lines()
        .skip_while(|line| !content(line).starts_with(start));
    let mut text = content(lines.next()?).to_owned();
    for line in lines.take_while(|line| !starts_anew(line)) {
        text.push(' ');
        text.push_str(content(line));
    }
    // The last sentence of a paragraph that ends in a colon is about what
    // follows it, which is not shown.
    if text.ends_with(':') {
        let end = |mark: &str| text.rfind(mark).map(|at| at + mark.len() - 1);
        if let Some(at) = end(". ").max(end(".) ")) {
            text.truncate(at);
        }
    }
    Some(shortened(&without_links(&text), DESCRIPTION_CHARS))
}

/// The beginning of a section, without its heading: as many of its first
/// paragraphs, list items and table rows as fit, each of them whole.
fn beginning(markdown: &str) -> String {
    let body = match markdown.split_once('\n') {
        Some((heading, body)) if heading.starts_with('#') => body.trim(),
        _ => markdown.trim(),
    };
    let (mut length, mut end) = (0, 0);
    let mut lines = body.split_inclusive('\n').peekable();
    let mut in_code = false;
    while let Some(line) = lines.next() {
        in_code ^= line.trim_start().starts_with("```");
        length += line.len();
        let whole = in_code || lines.peek().is_none_or(|next| starts_anew(next));
        if whole {
            if end > 0 && body[..length].chars().count() > BEGINNING_CHARS {
                break;
            }
            end = length;
        }
    }
    let shown = closed_fences(&without_links(&body[..end]));
    if end < body.len() {
        format!("{shown}\n\n…")
    } else {
        shown
    }
}

/// Text with every `[words](target)` reduced to its words: a target is a file
/// of the documentation, which the place a card is shown in cannot open.
fn without_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let link = rest[open..].find("](").and_then(|middle| {
            let words = &rest[open + 1..open + middle];
            let target = &rest[open + middle + 2..];
            let end = target.find(')')?;
            (!words.contains(['[', '\n'])).then(|| (words, open + middle + 2 + end + 1))
        });
        match link {
            Some((words, end)) => {
                out.push_str(&rest[..open]);
                out.push_str(words);
                rest = &rest[end..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = &rest[open + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}
