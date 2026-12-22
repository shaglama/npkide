//! Which `failsafe` arm a program's exit status belongs to, read from source.
//!
//! A trap reaches the program's own `failsafe`, whose `pick (e)` arms usually
//! end in `exit <literal>`, or in `pass <literal>`, which ends the run just the
//! same. When the status a run ended with is written by one arm and by nothing
//! else in the program, the run ended in that arm. This is a reading of the
//! source, like the other source views: it names an arm only when nothing else
//! could have produced the same status. The `exit` that closes `failsafe` after
//! its pick usually writes the `(*)` arm's status again. That status still
//! means the catch-all when every named arm ends in an `exit` or `pass` of its
//! own, since no named arm then reaches the closing one. When a named arm might
//! run off its end, the status names nothing.

use std::collections::BTreeSet;

use nitpick_syntax::{
    declared_func_name, lex, parse_syntax_tree, LexToken, LineIndex, SyntaxKind, SyntaxNode,
};

/// One arm of the `failsafe` pick, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailsafeArm {
    /// The errors the arm names, such as `lesson_01.EBadInput`; empty for `(*)`.
    pub names: Vec<String>,
    pub wildcard: bool,
    /// The statuses the arm's `exit` and `pass` statements write, as the
    /// process reports them.
    pub exit_statuses: BTreeSet<u8>,
    /// Whether one of those statements takes a computed value.
    pub computed_exit: bool,
    /// Whether its last statement is a plain `exit` or `pass`, so that a run which took
    /// it never reaches the lines after the pick. Any other ending counts as
    /// one that might, even an `if` whose branches both exit.
    pub ends_in_exit: bool,
    pub line: u32,
}

/// The ways a program's source can end its process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExitMap {
    pub arms: Vec<FailsafeArm>,
    /// Statuses written by `exit` outside the arms, or by `pass` in `main` and
    /// in `failsafe`.
    other_statuses: BTreeSet<u8>,
    /// Whether such an exit takes a computed value, which could be any status.
    other_computed: bool,
    /// Statuses written in `failsafe` after its `pick`, where a run arrives
    /// when the arm it took did not exit. By convention this repeats the
    /// `(*)` arm's status. See `arm_for_status` for when that still means `(*)`.
    after_pick_statuses: BTreeSet<u8>,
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

/// The value of an integer literal such as `97i32`, `1_000u16`, `0FFhexu8`
/// or `10t`, as the compiler reads it.
fn int_literal_value(text: &str) -> Option<i128> {
    nitpick_syntax::int_literal(text).map(|literal| i128::from(literal.value))
}

/// The status for a value `failsafe` ends with. The runtime does not report
/// success after a fault: it turns a value that is not positive into 70.
fn failsafe_status(value: i128) -> u8 {
    if value > 0 {
        status_of(value)
    } else {
        70
    }
}

/// Reads the value after an `exit` or `pass` keyword at `code[at]`, with
/// `status` turning it into what the process reports.
fn exit_value(code: &[&LexToken<'_>], at: usize, status: fn(i128) -> u8) -> ExitValue {
    let mut idx = at + 1;
    let mut parens = 0usize;
    while code.get(idx).is_some_and(|t| t.kind == SyntaxKind::LParen) {
        parens += 1;
        idx += 1;
    }
    let negative = code.get(idx).is_some_and(|t| t.kind == SyntaxKind::Minus);
    if negative {
        idx += 1;
    }
    let literal = code
        .get(idx)
        .filter(|t| t.kind == SyntaxKind::IntLit)
        .filter(|_| {
            let mut after = idx + 1;
            for _ in 0..parens {
                if code
                    .get(after)
                    .is_some_and(|t| t.kind == SyntaxKind::RParen)
                {
                    after += 1;
                } else {
                    return false;
                }
            }
            code.get(after).is_some_and(|t| t.kind == SyntaxKind::Semi)
        })
        .and_then(|t| int_literal_value(t.text));
    match literal {
        Some(value) => ExitValue::Literal(status(if negative { -value } else { value })),
        None => ExitValue::Computed,
    }
}

impl ExitMap {
    /// Whether an `exit` literal anywhere in the file writes `status`.
    pub fn writes_status(&self, status: u8) -> bool {
        self.other_statuses.contains(&status)
            || self.after_pick_statuses.contains(&status)
            || self
                .arms
                .iter()
                .any(|arm| arm.exit_statuses.contains(&status))
    }

    /// Reads one source file: its `failsafe` arms, if it defines `failsafe`,
    /// and every other `exit`.
    pub fn read(source: &str) -> Self {
        let mut map = Self::default();
        let root = parse_syntax_tree(source);
        let lines = LineIndex::new(source);
        let mut failsafe_range = None;
        let mut main_range = None;
        let mut arm_ranges: Vec<std::ops::Range<usize>> = Vec::new();
        let mut pick_end: Option<usize> = None;
        for node in root.children() {
            if node.kind() != SyntaxKind::FuncDecl {
                continue;
            }
            let range = node.text_range();
            let span = usize::from(range.start())..usize::from(range.end());
            match declared_func_name(&node.text().to_string()).as_deref() {
                Some("failsafe") => {
                    failsafe_range = Some(span);
                    pick_end =
                        failsafe_pick(&node).map(|pick| usize::from(pick.text_range().end()));
                    for arm in error_pick_arms(&node) {
                        let range = arm.text_range();
                        let start = usize::from(range.start());
                        arm_ranges.push(start..usize::from(range.end()));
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
                && (tok.text == "exit"
                    || (tok.text == "pass"
                        && (within(&main_range, at) || within(&failsafe_range, at))));
            if !ends_process {
                continue;
            }
            if arm_ranges.iter().any(|arm| arm.contains(&at)) {
                // Read with its arm.
                continue;
            }
            let after_pick = within(&failsafe_range, at) && pick_end.is_some_and(|end| at >= end);
            let value = if within(&failsafe_range, at) {
                exit_value(&code, idx, failsafe_status)
            } else {
                exit_value(&code, idx, status_of)
            };
            if let (true, ExitValue::Literal(status)) = (after_pick, &value) {
                // The lines after the pick run when the arm taken did not
                // exit. See `arm_for_status` for what that says of an arm.
                map.after_pick_statuses.insert(*status);
                continue;
            }
            // Everything else can end a run whatever the error was: `main`,
            // a library function, and in `failsafe` itself an `exit` in
            // front of the pick, in a `pick` that is not the error's, or
            // one after the pick whose value is computed.
            match value {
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
            // The lines after the pick write it too: it is the catch-all's
            // only when no named arm can reach them.
            let certain = !self.after_pick_statuses.contains(&status)
                || self.arms.iter().all(|a| a.wildcard || a.ends_in_exit);
            return certain.then(|| "*".to_owned());
        }
        // A named arm shares its status with the lines after the pick: the
        // run may have gone through another arm that did not exit.
        if self.after_pick_statuses.contains(&status) {
            return None;
        }
        (!arm.names.is_empty()).then(|| arm.names.join(", "))
    }
}

/// The `pick` of `failsafe` whose arms name the errors, found by the
/// compiler's own rule (`failsafe_pick_in` in its reach analysis): the last
/// `pick` statement written directly in the function's body, or in a bare
/// `{ ... }` block there. A `pick` inside a conditional, a loop, a `defer`
/// or another pick's arm belongs to that statement and is not the one, so
/// its patterns are not errors `failsafe` names, and a new arm does not
/// belong in it.
pub(crate) fn failsafe_pick(func: &SyntaxNode) -> Option<SyntaxNode> {
    fn last_pick_in(block: &SyntaxNode) -> Option<SyntaxNode> {
        let mut found = None;
        for statement in block.children() {
            match statement.kind() {
                SyntaxKind::PickStmt => found = Some(statement),
                SyntaxKind::Block => {
                    if let Some(inner) = last_pick_in(&statement) {
                        found = Some(inner);
                    }
                }
                _ => {}
            }
        }
        found
    }
    let body = func
        .children()
        .find(|node| node.kind() == SyntaxKind::Block)?;
    last_pick_in(&body)
}

/// The arms of [`failsafe_pick`], in the order they are written.
pub(crate) fn error_pick_arms(func: &SyntaxNode) -> Vec<SyntaxNode> {
    failsafe_pick(func).map_or_else(Vec::new, |pick| {
        pick.children()
            .filter(|node| node.kind() == SyntaxKind::PickArm)
            .collect()
    })
}

/// Whether a statement in `failsafe` that begins with `tok` ends the process.
/// `failsafe` returns to the runtime's trap handler, which exits with the value
/// returned, so a `pass` ends the run just as an `exit` does.
fn ends_the_run(tok: &LexToken<'_>) -> bool {
    tok.kind == SyntaxKind::Keyword && (tok.text == "exit" || tok.text == "pass")
}

/// Whether an arm's `{ ... }` has a plain `exit <value>;`, or a `pass`, as its
/// last statement.
fn ends_in_exit(body: &[&LexToken<'_>]) -> bool {
    if body.first().is_none_or(|t| t.kind != SyntaxKind::LBrace) {
        return false;
    }
    let mut depth = 0usize;
    // Whether the next token begins a statement written directly in the body.
    let mut starts_statement = false;
    let mut last_is_exit = false;
    for tok in body {
        match tok.kind {
            SyntaxKind::LBrace | SyntaxKind::LParen | SyntaxKind::LBracket => {
                if depth == 1 && starts_statement {
                    last_is_exit = false;
                }
                depth += 1;
                starts_statement = depth == 1;
            }
            SyntaxKind::RBrace | SyntaxKind::RParen | SyntaxKind::RBracket => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return last_is_exit;
                }
                starts_statement = depth == 1 && tok.kind == SyntaxKind::RBrace;
            }
            SyntaxKind::Semi => starts_statement = depth == 1,
            _ => {
                if depth == 1 && starts_statement {
                    last_is_exit = ends_the_run(tok);
                }
                starts_statement = false;
            }
        }
    }
    false
}

/// Reads one `pick` arm: the names between its parentheses and its exits.
pub(crate) fn read_arm(text: &str, line: u32) -> FailsafeArm {
    let (tokens, _) = lex(text);
    let code: Vec<&LexToken<'_>> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    let open = code.iter().position(|t| t.kind == SyntaxKind::LParen);
    let close = code.iter().position(|t| t.kind == SyntaxKind::RParen);
    let pattern: Vec<&str> = match (open, close) {
        (Some(open), Some(close)) if open < close => {
            code[open + 1..close].iter().map(|t| t.text).collect()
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
        ends_in_exit: false,
        line,
    };
    let body_start = close.map_or(0, |close| close + 1);
    arm.ends_in_exit = ends_in_exit(&code[body_start..]);
    for idx in body_start..code.len() {
        if ends_the_run(code[idx]) {
            match exit_value(&code, idx, failsafe_status) {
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
