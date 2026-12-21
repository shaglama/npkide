//! Which `failsafe` arm a program's exit status belongs to, read from source.
//!
//! A trap reaches the program's own `failsafe`, whose `pick (e)` arms usually
//! end in `exit <literal>`. When the status a run ended with is written by one
//! arm and by nothing else in the program, the run ended in that arm. This is
//! a reading of the source, like the other source views: it names an arm only
//! when no other `exit` could have produced the same status.

use std::collections::BTreeSet;

use nitpick_syntax::{declared_func_name, lex, parse_syntax_tree, LexToken, LineIndex, SyntaxKind};

/// One arm of the `failsafe` pick, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailsafeArm {
    /// The errors the arm names, such as `lesson_01.EBadInput`; empty for `(*)`.
    pub names: Vec<String>,
    pub wildcard: bool,
    /// The statuses the arm's `exit` statements write, as the process reports them.
    pub exit_statuses: BTreeSet<u8>,
    /// Whether one of its `exit` statements takes a computed value.
    pub computed_exit: bool,
    pub line: u32,
}

/// The ways a program's source can end its process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExitMap {
    pub arms: Vec<FailsafeArm>,
    /// Statuses written by `exit` outside the arms, or by `pass` in `main`.
    other_statuses: BTreeSet<u8>,
    /// Whether such an exit takes a computed value, which could be any status.
    other_computed: bool,
    /// Whether the file declares `main` or `failsafe`, as only a program's root does.
    pub is_program_root: bool,
}

/// What `exit` or `pass` is followed by: a literal status, or something computed.
enum ExitValue {
    Literal(u8),
    Computed,
}

/// The status a process reports for `exit <value>`: the low eight bits.
fn status_of(value: i128) -> u8 {
    u8::try_from(value.rem_euclid(256)).unwrap_or(u8::MAX)
}

/// The value of an integer literal such as `97i32`, `1_000u16`, `0FFhexu8`,
/// `1T0t`, or `0Bnon`.
pub(crate) fn int_literal_value(text: &str) -> Option<i128> {
    let trimmed = text.trim();
    let (negative, rest) = match trimmed.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, trimmed),
    };
    let body = rest.replace('_', "");
    let digits_end = body
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(body.len());
    let body = &body[..digits_end];
    if body.is_empty() {
        return None;
    }
    // Drop the type suffix (`i8`..`i4096`, `u8`..`u4096`), longest first.
    let unsuffixed = [
        "i4096", "i2048", "i1024", "i512", "i256", "i128", "i64", "i32", "i16", "i8", "u4096",
        "u2048", "u1024", "u512", "u256", "u128", "u64", "u32", "u16", "u8",
    ]
    .iter()
    .find_map(|suffix| {
        let head = body.strip_suffix(suffix)?;
        (!head.is_empty()).then_some(head)
    })
    .unwrap_or(body);

    let val = if let Some(digits) = unsuffixed.strip_suffix("hex") {
        (!digits.is_empty()).then(|| i128::from_str_radix(digits, 16).ok())?
    } else if let Some(digits) = unsuffixed.strip_suffix("oct") {
        (!digits.is_empty()).then(|| i128::from_str_radix(digits, 8).ok())?
    } else if let Some(digits) = unsuffixed.strip_suffix("bin") {
        (!digits.is_empty()).then(|| i128::from_str_radix(digits, 2).ok())?
    } else if let Some(digits) = unsuffixed
        .strip_suffix("tri")
        .or_else(|| unsuffixed.strip_suffix("ter"))
        .or_else(|| unsuffixed.strip_suffix('t'))
    {
        parse_balanced_ternary(digits)
    } else if let Some(digits) = unsuffixed
        .strip_suffix("non")
        .or_else(|| unsuffixed.strip_suffix('n'))
    {
        parse_balanced_nonary(digits)
    } else {
        unsuffixed.parse::<i128>().ok()
    }?;

    if negative {
        val.checked_neg()
    } else {
        Some(val)
    }
}

fn parse_balanced_ternary(digits: &str) -> Option<i128> {
    if digits.is_empty() {
        return None;
    }
    let mut acc: i128 = 0;
    for b in digits.bytes() {
        let d = match b {
            b'0' => 0,
            b'1' => 1,
            b'T' | b't' => -1,
            _ => return None,
        };
        acc = acc.checked_mul(3)?.checked_add(d)?;
    }
    Some(acc)
}

fn parse_balanced_nonary(digits: &str) -> Option<i128> {
    if digits.is_empty() {
        return None;
    }
    let mut acc: i128 = 0;
    for b in digits.bytes() {
        let d = match b {
            b'0'..=b'4' => i128::from(b - b'0'),
            b'a'..=b'd' => -i128::from(b - b'a' + 1),
            b'A'..=b'D' => -i128::from(b - b'A' + 1),
            _ => return None,
        };
        acc = acc.checked_mul(9)?.checked_add(d)?;
    }
    Some(acc)
}

/// Reads the value after an `exit` or `pass` keyword at `code[at]`, unwrapping
/// balanced outer parentheses such as `exit(65i32);` or `exit((-1i32));`.
fn exit_value(code: &[&LexToken<'_>], at: usize) -> ExitValue {
    let mut idx = at + 1;
    let mut outer_parens = 0usize;
    while code.get(idx).is_some_and(|t| t.kind == SyntaxKind::LParen) {
        outer_parens += 1;
        idx += 1;
    }
    let negative = code.get(idx).is_some_and(|t| t.kind == SyntaxKind::Minus);
    if negative {
        idx += 1;
    }
    let mut inner_parens = 0usize;
    while code.get(idx).is_some_and(|t| t.kind == SyntaxKind::LParen) {
        inner_parens += 1;
        idx += 1;
    }
    let Some(value) = code
        .get(idx)
        .filter(|t| t.kind == SyntaxKind::IntLit)
        .and_then(|t| int_literal_value(t.text))
    else {
        return ExitValue::Computed;
    };
    idx += 1;
    for _ in 0..(outer_parens + inner_parens) {
        if code.get(idx).is_some_and(|t| t.kind == SyntaxKind::RParen) {
            idx += 1;
        } else {
            return ExitValue::Computed;
        }
    }
    if code.get(idx).is_some_and(|t| t.kind == SyntaxKind::Semi) {
        ExitValue::Literal(status_of(if negative { -value } else { value }))
    } else {
        ExitValue::Computed
    }
}

impl ExitMap {
    /// Reads one source file: its `failsafe` arms, if it defines `failsafe`,
    /// and every other `exit`.
    pub fn read(source: &str) -> Self {
        let mut map = Self::default();
        let root = parse_syntax_tree(source);
        let lines = LineIndex::new(source);
        let mut failsafe_range = None;
        let mut main_range = None;
        for node in root.children() {
            if node.kind() != SyntaxKind::FuncDecl {
                continue;
            }
            let range = node.text_range();
            let span = usize::from(range.start())..usize::from(range.end());
            match declared_func_name(&node.text().to_string()).as_deref() {
                Some("failsafe") => {
                    failsafe_range = Some(span);
                    for arm in node
                        .descendants()
                        .filter(|n| n.kind() == SyntaxKind::PickArm)
                    {
                        let start = usize::from(arm.text_range().start());
                        map.arms
                            .push(read_arm(&arm.text().to_string(), lines.line(start)));
                    }
                }
                Some("main") => main_range = Some(span),
                _ => {}
            }
            map.is_program_root |= failsafe_range.is_some() || main_range.is_some();
        }

        let (tokens, _) = lex(source);
        let code: Vec<&LexToken<'_>> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
        let within = |range: &Option<std::ops::Range<usize>>, at: usize| {
            range.as_ref().is_some_and(|r| r.contains(&at))
        };
        for (idx, tok) in code.iter().enumerate() {
            let at = usize::try_from(tok.start).unwrap_or(usize::MAX);
            let ends_process = tok.kind == SyntaxKind::Keyword
                && (tok.text == "exit" || (tok.text == "pass" && within(&main_range, at)));
            // Exits inside an arm were read with the arm; the rest of
            // `failsafe` runs only when no arm exited, so it names no error.
            if !ends_process || within(&failsafe_range, at) {
                continue;
            }
            match exit_value(&code, idx) {
                ExitValue::Literal(status) => {
                    map.other_statuses.insert(status);
                }
                ExitValue::Computed => map.other_computed = true,
            }
        }
        map
    }

    /// Adds a library file of the same program, whose exits can also end it.
    /// A file with its own `main` or `failsafe` is the root of another program
    /// and is left out.
    pub fn include(&mut self, other: Self) {
        if other.is_program_root {
            return;
        }
        self.other_statuses.extend(other.other_statuses);
        self.other_computed |= other.other_computed;
    }

    /// Every literal exit status currently written anywhere in the file
    /// (both inside `failsafe` arms and outside).
    pub fn all_used_statuses(&self) -> BTreeSet<u8> {
        let mut used = self.other_statuses.clone();
        for arm in &self.arms {
            used.extend(arm.exit_statuses.iter().copied());
        }
        used
    }

    /// The arm a run that ended with `status` ended in, spelled as the arm's
    /// pattern (`lesson_01.EBadInput`, `Unreachable, HeapOom` or `*`). `None`
    /// when the status is 0, when no arm writes it, or when something else in
    /// the program could have written it too.
    pub fn arm_for_status(&self, status: i32) -> Option<String> {
        let status = u8::try_from(status).ok().filter(|s| *s != 0)?;
        if self.other_computed
            || self.other_statuses.contains(&status)
            || self.arms.iter().any(|arm| arm.computed_exit)
        {
            return None;
        }
        let mut matching = self
            .arms
            .iter()
            .filter(|arm| arm.exit_statuses.contains(&status));
        let arm = matching.next()?;
        if matching.next().is_some() {
            return None;
        }
        if arm.wildcard {
            return Some("*".to_owned());
        }
        (!arm.names.is_empty()).then(|| arm.names.join(", "))
    }
}

/// Reads one `pick` arm: the names between its parentheses (strictly before
/// the arm's `{` body) and its exits.
pub(crate) fn read_arm(text: &str, line: u32) -> FailsafeArm {
    let (tokens, _) = lex(text);
    let code: Vec<&LexToken<'_>> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    let brace = code
        .iter()
        .position(|t| t.kind == SyntaxKind::LBrace)
        .unwrap_or(code.len());
    let header = &code[..brace];
    let open = header.iter().position(|t| t.kind == SyntaxKind::LParen);
    let close = open.and_then(|o| {
        header[o + 1..]
            .iter()
            .position(|t| t.kind == SyntaxKind::RParen)
            .map(|rel| o + 1 + rel)
    });
    let pattern: Vec<&str> = match (open, close) {
        (Some(open), Some(close)) if open < close => {
            header[open + 1..close].iter().map(|t| t.text).collect()
        }
        _ => Vec::new(),
    };
    let wildcard = pattern == ["*"];
    let names = if wildcard {
        Vec::new()
    } else {
        pattern
            .split(|part| *part == ",")
            .map(|parts| parts.concat())
            .filter(|name| !name.is_empty())
            .collect()
    };
    let mut arm = FailsafeArm {
        names,
        wildcard,
        exit_statuses: BTreeSet::new(),
        computed_exit: false,
        line,
    };
    let body_start = close.map_or(brace, |close| close + 1);
    for idx in body_start..code.len() {
        if code[idx].kind == SyntaxKind::Keyword && code[idx].text == "exit" {
            match exit_value(&code, idx) {
                ExitValue::Literal(status) => {
                    arm.exit_statuses.insert(status);
                }
                ExitValue::Computed => arm.computed_exit = true,
            }
        }
    }
    arm
}

#[cfg(test)]
mod tests {
    use super::*;

    const LESSON: &str = include_str!("../../../packaging/onboarding/lesson_01.npk");
    const HELLO: &str = include_str!("../../../fixtures/npk/01_hello.npk");

    #[test]
    fn reads_literals_with_suffixes_and_bases() {
        assert_eq!(int_literal_value("97i32"), Some(97));
        assert_eq!(int_literal_value("1_000u16"), Some(1000));
        assert_eq!(int_literal_value("0FFhexu8"), Some(255));
        assert_eq!(int_literal_value("101bin"), Some(5));
        assert_eq!(status_of(-1), 255);
        assert_eq!(status_of(300), 44);
    }

    #[test]
    fn names_the_arm_an_exit_status_belongs_to() {
        let map = ExitMap::read(LESSON);
        assert_eq!(map.arms.len(), 4);
        assert_eq!(
            map.arm_for_status(66).as_deref(),
            Some("lesson_01.EBadInput")
        );
        assert_eq!(map.arm_for_status(65).as_deref(), Some("IntOverflow"));
        assert_eq!(
            map.arm_for_status(70).as_deref(),
            Some("Unreachable, HeapOom, HeapBadRequest, WildLeak, StackExhausted, MachineFault")
        );
        // A clean exit, and a status no arm writes, name nothing.
        assert_eq!(map.arm_for_status(0), None);
        assert_eq!(map.arm_for_status(3), None);
        assert_eq!(map.arm_for_status(-1), None);

        let hello = ExitMap::read(HELLO);
        assert_eq!(hello.arm_for_status(9).as_deref(), Some("E9"));
        assert_eq!(hello.arm_for_status(99).as_deref(), Some("*"));
    }

    #[test]
    fn a_status_main_can_also_exit_with_names_nothing() {
        let shared = LESSON.replace(
            "exit 0i32;\n};",
            "if (v > 100i32) { exit 66i32; }\n    exit 0i32;\n};",
        );
        let map = ExitMap::read(&shared);
        assert_eq!(map.arm_for_status(66), None);
        assert_eq!(map.arm_for_status(65).as_deref(), Some("IntOverflow"));

        // An exit whose value is computed could be any status.
        let computed = LESSON.replace("exit 0i32;\n};", "exit v;\n};");
        assert_eq!(ExitMap::read(&computed).arm_for_status(65), None);

        // A library file of the program counts too; another program's root does not.
        let mut program = ExitMap::read(LESSON);
        program.include(ExitMap::read(HELLO));
        assert_eq!(program.arm_for_status(9), None);
        program.include(ExitMap::read(
            "mod:util;\nfunc:stop = int32() { exit 65i32; };\n",
        ));
        assert_eq!(program.arm_for_status(65), None);
        assert_eq!(
            program.arm_for_status(66).as_deref(),
            Some("lesson_01.EBadInput")
        );
    }
}
