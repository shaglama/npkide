//! What the source says about a stopped program: where its functions are
//! declared, what its errors are called, and which lines its error sites are.
//!
//! `npkc` writes no debug information, but it does put a table of error sites
//! in every program: the file and line of each place that can raise an error
//! or pass one on. The runtime keeps the sites the current error went through.

use std::path::{Path, PathBuf};

use nitpick_oracle::{names_from, program_files};
use nitpick_syntax::{functions, lex, parse_syntax_tree, LineIndex, SyntaxKind};

use crate::trap::{ErrorStep, TrapFrame};

/// The errors `npkc` declares itself, by the number the runtime hands to
/// `failsafe`. All but the last have a number of their own there; it is the
/// negative of the one in the compiler's `prelude.npk`.
const SYSTEM_ERRORS: [(i32, &str); 31] = [
    (-4097, "DivByZero"),
    (-4098, "DivOverflow"),
    (-4099, "OutOfBounds"),
    (-4100, "TbbErr"),
    (-4101, "BadStep"),
    (-4102, "Unreachable"),
    (-4103, "HeapOom"),
    (-4104, "HeapBadRequest"),
    (-4105, "WildLeak"),
    (-4106, "StaleHandle"),
    (-4107, "DeadlineExceeded"),
    (-4108, "ChannelClosed"),
    (-4109, "DriverLeak"),
    (-4110, "IntOverflow"),
    (-4111, "LimitViolated"),
    (-4112, "RequiresViolated"),
    (-4113, "EnsuresViolated"),
    (-4114, "InvariantViolated"),
    (-4115, "ShiftRange"),
    (-4116, "BorrowOverlap"),
    (-4117, "CastRange"),
    (-4118, "StackExhausted"),
    (-4119, "DecreasesViolated"),
    (-4120, "MachineFault"),
    (-4096, "IoEof"),
    (-11, "WouldBlock"),
    (-4, "Interrupted"),
    (-2, "NotFound"),
    (-17, "Exists"),
    (-18, "CrossDevice"),
    (error_number("prelude", "BadPath"), "BadPath"),
];

/// The number `npkc` gives an error a program declares: the FNV-1a hash of
/// `file.Name`, cut to a positive `int32`.
const fn error_number(module: &str, name: &str) -> i32 {
    const fn over(mut hash: u64, text: &[u8]) -> u64 {
        let mut i = 0;
        while i < text.len() {
            hash = (hash ^ text[i] as u64).wrapping_mul(0x0000_0100_0000_01b3);
            i += 1;
        }
        hash
    }
    let hash = over(0xcbf2_9ce4_8422_2325, module.as_bytes());
    let hash = over(over(hash, b"."), name.as_bytes());
    (hash & 0x3fff_fffe) as i32 + 1
}

/// One file of the program, read before the program ran.
#[derive(Debug)]
struct ProgramFile {
    path: PathBuf,
    /// The path as the caller would write it.
    shown: String,
    /// What the compiler calls the module: the name of the file.
    module: String,
    text: String,
    functions: Vec<(String, u32)>,
}

#[derive(Debug)]
pub(crate) struct Program {
    names_from: PathBuf,
    /// The entry first.
    files: Vec<ProgramFile>,
    sites: Vec<(String, u32)>,
}

impl Program {
    /// `ir` is the program as `npkc` wrote it.
    pub(crate) fn read(entry: &Path, ir: &str) -> Self {
        // A path given from the current folder is answered from there.
        let here = std::env::current_dir().ok().filter(|_| entry.is_relative());
        let files = program_files(entry)
            .into_iter()
            .map(|file| {
                let shown = here
                    .as_deref()
                    .and_then(|here| file.path.strip_prefix(here).ok())
                    .unwrap_or(&file.path);
                let lines = LineIndex::new(&file.text);
                ProgramFile {
                    shown: shown.display().to_string(),
                    module: file
                        .path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    functions: functions(&parse_syntax_tree(&file.text))
                        .into_iter()
                        .map(|f| {
                            let at = f.node.text_range().start();
                            (f.name, lines.line(usize::from(at)))
                        })
                        .collect(),
                    path: file.path,
                    text: file.text,
                }
            })
            .collect();
        Self {
            names_from: names_from(entry),
            files,
            sites: error_sites(ir),
        }
    }

    /// The error the runtime raised, as a `failsafe` arm spells it.
    pub(crate) fn error_name(&self, number: i32) -> Option<String> {
        let system = SYSTEM_ERRORS.iter().find(|(n, _)| *n == number);
        if let Some((_, name)) = system {
            return Some((*name).to_owned());
        }
        self.files.iter().find_map(|file| {
            let (tokens, _) = lex(&file.text);
            let code: Vec<_> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
            code.windows(3).find_map(|w| {
                (w[0].text == "error"
                    && w[1].kind == SyntaxKind::Colon
                    && error_number(&file.module, w[2].text) == number)
                    .then(|| format!("{}.{}", file.module, w[2].text))
            })
        })
    }

    /// The place of an error site. `None` for a site of the runtime's own.
    pub(crate) fn step(&self, site: usize) -> Option<ErrorStep> {
        let (name, line) = self.sites.get(site).filter(|(_, line)| *line > 0)?;
        let path = nitpick_oracle::normalise(&self.names_from.join(name));
        let file = self.files.iter().find(|f| f.path == path);
        let source = file.and_then(|f| f.text.lines().nth(usize::try_from(line - 1).ok()?));
        Some(ErrorStep {
            module: Path::new(name)
                .file_stem()
                .map_or_else(|| name.clone(), |s| s.to_string_lossy().into_owned()),
            file: file.map(|f| f.shown.clone()),
            line: *line,
            source: source.map(|text| text.trim().chars().take(200).collect()),
        })
    }

    /// Adds the line a frame's function is declared on.
    pub(crate) fn locate(&self, frame: &mut TrapFrame) {
        let Some((index, line)) = self.declaration(frame) else {
            return;
        };
        if index == 0 {
            frame.declared_at_line = Some(line);
        } else {
            frame.declared_in_file = self.files.get(index).map(|f| f.shown.clone());
            frame.module_line = Some(line);
        }
    }

    /// The file and the line. `None` when no declaration fits or several do.
    fn declaration(&self, frame: &TrapFrame) -> Option<(usize, u32)> {
        let only = |fits: &dyn Fn(&str) -> bool| {
            let mut found = self
                .files
                .iter()
                .enumerate()
                .filter(|(index, file)| match &frame.module {
                    Some(module) => file.module == *module,
                    None => *index == 0,
                })
                .flat_map(|(index, file)| file.functions.iter().map(move |f| (index, f)))
                .filter(|(_, (name, _))| fits(name))
                .map(|(index, (_, line))| (index, *line));
            found.next().filter(|_| found.next().is_none())
        };
        // `Box<int32>.get` may be declared for that type, or in an
        // `impl:<T>:Box<T>` for any.
        let plain = without_type_arguments(&frame.function);
        only(&|name| name == frame.function)
            .or_else(|| only(&|name| without_type_arguments(name) == plain))
    }
}

/// `Map<string, List<T>>:Show.text` as `Map:Show.text`.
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

/// The table of error sites in the IR: the file, as `npkc` names it, and the
/// line. The first entry stands for no site at all.
fn error_sites(ir: &str) -> Vec<(String, u32)> {
    let mut names = std::collections::BTreeMap::new();
    let (mut lines, mut paths) = ("", "");
    for global in ir.lines().filter(|l| l.starts_with("@npk.site")) {
        let Some((name, value)) = global.split_once(" = ") else {
            continue;
        };
        if name == "@npk.site.lines" {
            lines = value;
        } else if name == "@npk.site.paths" {
            paths = value;
        } else if let Some(text) = value
            .split_once(" c\"")
            .and_then(|(_, text)| text.strip_suffix('"'))
        {
            names.insert(name, ir_text(text));
        }
    }
    // `[2 x i32] [i32 0, i32 8]` and
    // `[2 x { ptr, i64 }] [{ ptr, i64 } { ptr null, i64 0 }, { ptr, i64 } { ptr @npk.sitep.1, i64 9 }]`
    let lines = lines
        .split_once("] [")
        .map_or("", |(_, items)| items)
        .split(',')
        .map(|item| {
            item.trim_matches([' ', ']'])
                .strip_prefix("i32 ")
                .and_then(|n| n.parse::<u32>().ok())
                .unwrap_or(0)
        });
    let paths = paths.split("{ ptr, i64 } { ptr ").skip(1).map(|item| {
        item.split(',')
            .next()
            .and_then(|name| names.get(name))
            .cloned()
            .unwrap_or_default()
    });
    paths.zip(lines).collect()
}

/// The bytes of an LLVM string constant, where `\C3` is one byte.
fn ir_text(escaped: &str) -> String {
    let mut bytes = Vec::with_capacity(escaped.len());
    let mut rest = escaped.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        let code = after
            .get(..2)
            .filter(|_| *first == b'\\')
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        bytes.push(code.unwrap_or(*first));
        rest = if code.is_some() { &after[2..] } else { after };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const IR: &str = r#"declare void @npk_trap(i32)
@npk.sitep.1 = internal constant [9 x i8] c"chain.npk"
@npk.sitep.2 = internal constant [14 x i8] c"lib/caf\C3\A9 \22.npk"
@npk.site.lines = internal constant [4 x i32] [i32 0, i32 8, i32 14, i32 3]
@npk.site.paths = internal constant [4 x { ptr, i64 }] [{ ptr, i64 } { ptr null, i64 0 }, { ptr, i64 } { ptr @npk.sitep.1, i64 9 }, { ptr, i64 } { ptr @npk.sitep.2, i64 14 }, { ptr, i64 } { ptr @npk.sitep.1, i64 9 }]
define internal i32 @npk_site_line(i32 %i) {
"#;

    #[test]
    fn reads_the_table_of_error_sites() {
        let name = |s: &str| s.to_owned();
        assert_eq!(
            error_sites(IR),
            [
                (name(""), 0),
                (name("chain.npk"), 8),
                (name("lib/café \".npk"), 14),
                (name("chain.npk"), 3),
            ]
        );
        assert!(error_sites("").is_empty());
        assert!(error_sites("@npk.site.lines = external global i32\n").is_empty());
    }

    #[test]
    fn type_arguments_do_not_tell_functions_apart() {
        for (written, plain) in [
            ("main", "main"),
            ("max<int32>", "max"),
            ("Map<string, List<T>>:Show.text", "Map:Show.text"),
            ("inner.Box<T>.get<U>", "inner.Box.get"),
        ] {
            assert_eq!(without_type_arguments(written), plain);
        }
    }

    /// Both numbers were read from programs `npkc` compiled.
    #[test]
    fn numbers_errors_as_the_compiler_does() {
        assert_eq!(error_number("chain", "EOther"), 534_385_251);
        assert_eq!(error_number("lesson_01", "EBadInput"), 1_073_398_901);
    }

    #[test]
    fn declarations_that_could_be_several_are_left_out() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join("other"))?;
        let entry = dir.path().join("app.npk");
        std::fs::write(
            &entry,
            "mod:app;
use \"./util.npk\".*;
use \"./other/util.npk\" as other;
pub error:EMine;
impl:Box<int32> = {
    func:get = int32(Self->:self) never fails { pass 1i32; };
};
impl:Box<int64> = {
    func:get = int32(Self->:self) never fails { pass 2i32; };
};
impl:<T>:List<T> = {
    func:first = int32(Self->:self) never fails { pass 3i32; };
};
",
        )?;
        std::fs::write(
            dir.path().join("util.npk"),
            "mod:util;\npub func:one = int32() { pass 1i32; };\npub func:both = int32() { pass 1i32; };\n",
        )?;
        std::fs::write(
            dir.path().join("other/util.npk"),
            "mod:util;\n\npub func:two = int32() { pass 1i32; };\npub func:both = int32() { pass 1i32; };\n",
        )?;
        let program = Program::read(&entry, "");
        let place = |module: &str, function: &str| {
            let frame = TrapFrame {
                symbol: String::new(),
                module: Some(module.to_owned()),
                function: function.to_owned(),
                declared_at_line: None,
                declared_in_file: None,
                module_line: None,
            };
            program.declaration(&frame)
        };
        assert_eq!(place("app", "Box<int32>.get"), Some((0, 6)));
        assert_eq!(place("app", "Box<int64>.get"), Some((0, 9)));
        assert_eq!(place("app", "Box<int8>.get"), None, "either would fit");
        assert_eq!(place("app", "List<string>.first"), Some((0, 12)));
        // Two files may share a module name.
        assert_eq!(place("util", "one"), Some((1, 2)));
        assert_eq!(place("util", "two"), Some((2, 3)));
        assert_eq!(place("util", "both"), None);
        assert_eq!(place("prelude", "list_push"), None);

        let number = error_number("app", "EMine");
        assert_eq!(program.error_name(number).as_deref(), Some("app.EMine"));
        assert_eq!(program.error_name(-4118).as_deref(), Some("StackExhausted"));
        assert_eq!(program.error_name(7), None);
        assert_eq!(program.error_name(-9), None);
        Ok(())
    }

    #[test]
    fn step_normalises_parent_directory_paths() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join("src"))?;
        std::fs::create_dir(dir.path().join("lib"))?;
        let main = dir.path().join("src/main.npk");
        let input = dir.path().join("lib/input.npk");
        std::fs::write(
            &main,
            "mod:main;\nuse \"../lib/input.npk\".*;\nfunc:main = int32() { pass raw f(); };\n",
        )?;
        std::fs::write(
            &input,
            "mod:input;\nerror:EBad;\npub func:f = int32() { fail EBad; };\n",
        )?;
        let ir = "@npk.sitep.0 = internal constant [16 x i8] c\"../lib/input.npk\"\n\
@npk.site.lines = internal constant [2 x i32] [i32 0, i32 3]\n\
@npk.site.paths = internal constant [2 x { ptr, i64 }] [{ ptr, i64 } { ptr null, i64 0 }, { ptr, i64 } { ptr @npk.sitep.0, i64 16 }]\n";
        let program = Program::read(&main, ir);
        let step = program
            .step(1)
            .ok_or_else(|| std::io::Error::other("missing error step"))?;
        assert!(
            step.file
                .as_deref()
                .is_some_and(|f| f.ends_with("lib/input.npk")),
            "expected lib/input.npk, got {:?}",
            step.file
        );
        assert_eq!(
            step.source.as_deref(),
            Some("pub func:f = int32() { fail EBad; };")
        );
        Ok(())
    }

    /// The compiler is asked for the number of every error it declares: the
    /// `pick` below becomes a `switch` on them, in the order written.
    #[test]
    fn real_npkc_uses_these_numbers() -> Result<(), Box<dyn std::error::Error>> {
        let Some(npkc) = nitpick_oracle::discover_npkc(None) else {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        };
        let dir = tempfile::tempdir()?;
        let arms: String = SYSTEM_ERRORS
            .iter()
            .enumerate()
            .map(|(i, (_, name))| format!("        ({name}) {{ exit {}i32; }},\n", i + 1))
            .collect();
        let entry = dir.path().join("all.npk");
        std::fs::write(
            &entry,
            format!(
                "mod:all;
func:main = int32(cstring[]:_~argv) {{ exit 0i32; }};
func:failsafe = int32(Error:e) {{
    pick (e) {{
{arms}        (*) {{ exit 99i32; }}
    }}
    exit 99i32;
}};
"
            ),
        )?;
        let ll = dir.path().join("all.ll");
        let run = std::process::Command::new(npkc)
            .arg(&entry)
            .arg("-o")
            .arg(&ll)
            .output()?;
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let ir = std::fs::read_to_string(&ll)?;
        let switch = ir
            .split_once("define i32 @npk_failsafe")
            .and_then(|(_, body)| body.split_once("switch i32 "))
            .and_then(|(_, rest)| rest.split_once('\n'))
            .ok_or("no switch in `failsafe`")?
            .0;
        for (i, (number, name)) in SYSTEM_ERRORS.iter().enumerate() {
            assert!(
                switch.contains(&format!("i32 {number}, label %pk")),
                "{name} is arm {i}, not {number}: {switch}"
            );
        }
        Ok(())
    }
}
