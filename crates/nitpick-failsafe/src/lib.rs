#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

pub mod exits;

pub use exits::{ExitMap, FailsafeArm};

use std::collections::{BTreeMap, BTreeSet};

use nitpick_proto::domain::{
    ArmStatus, DeferHazard, FailsafeArmCategory, FailsafeReachabilityDag, FileSpan, LineColRange,
    NpkcAnalysisBundle, SystemFailsafeError, TextEditHunk, WitnessChain, WitnessHop,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::FailsafeGraphPort;
use nitpick_syntax::{
    declared_func_name, lex, parse_syntax_tree, LineIndex, SyntaxKind, SyntaxNode,
};

fn classify_error_id(error_id: &str) -> FailsafeArmCategory {
    let quoted = format!("\"{error_id}\"");
    if let Ok(sys) = serde_json::from_str::<SystemFailsafeError>(&quoted) {
        if sys.is_unconditional_floor() {
            FailsafeArmCategory::UnconditionalSystem
        } else {
            FailsafeArmCategory::ConditionalSystem
        }
    } else {
        FailsafeArmCategory::UserError
    }
}

fn float_literal_is_nonzero(literal: &str) -> bool {
    let cleaned = literal.replace('_', "");
    let numeric_end = cleaned
        .find(|c: char| c.is_ascii_alphabetic() && c != 'e' && c != 'E')
        .unwrap_or(cleaned.len());
    cleaned[..numeric_end]
        .parse::<f64>()
        .is_ok_and(|v| v.is_finite() && v != 0.0)
}

/// Whether `text` names a floating-point type (`flt64`).
fn is_float_type(text: &str) -> bool {
    text.strip_prefix("flt")
        .is_some_and(|bits| !bits.is_empty() && bits.bytes().all(|b| b.is_ascii_digit()))
}

/// The parameters and locals of one function that are floating-point wherever
/// the function declares them.
fn float_names(function: &str) -> BTreeSet<String> {
    let (tokens, _) = lex(function);
    let code: Vec<_> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    let (mut floats, mut others) = (BTreeSet::new(), BTreeSet::new());
    for w in code.windows(3) {
        if w[1].kind == SyntaxKind::Colon && w[2].kind == SyntaxKind::Ident {
            let names = if is_float_type(w[0].text) {
                &mut floats
            } else {
                &mut others
            };
            names.insert(w[2].text.to_owned());
        }
    }
    floats.retain(|name| !others.contains(name));
    floats
}

/// Whether a statement divides or takes a remainder by something that could be
/// zero. Division by a nonzero integer or float literal (including negative or
/// balanced-base literals) cannot trap, nor can the division of floats, and `/`
/// inside a string or comment is not a division.
fn has_risky_division(statement: &str, floats: &BTreeSet<String>) -> bool {
    let (tokens, _) = lex(statement);
    let code: Vec<_> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    code.iter().enumerate().any(|(i, tok)| {
        let is_div_op = matches!(
            tok.kind,
            SyntaxKind::Slash | SyntaxKind::Percent | SyntaxKind::SlashEq | SyntaxKind::PercentEq
        );
        if !is_div_op || i == 0 {
            return false;
        }
        // Both sides of an operator have one type, so one float is enough.
        let is_float = |at: usize| {
            let part_of = |kind, to: Option<usize>| {
                to.and_then(|to| code.get(to))
                    .is_some_and(|t| t.kind == kind)
            };
            code.get(at).is_some_and(|t| {
                t.kind == SyntaxKind::FloatLit
                    || (floats.contains(t.text)
                        && !part_of(SyntaxKind::Dot, at.checked_sub(1))
                        && !part_of(SyntaxKind::Dot, Some(at + 1))
                        && !part_of(SyntaxKind::LParen, Some(at + 1)))
            })
        };
        if is_float(i - 1) || is_float(i + 1) {
            return false;
        }
        let mut idx = i + 1;
        let mut parens = 0usize;
        while code.get(idx).is_some_and(|t| t.kind == SyntaxKind::LParen) {
            parens += 1;
            idx += 1;
        }
        if code.get(idx).is_some_and(|t| t.kind == SyntaxKind::Minus) {
            idx += 1;
        }
        let Some(divisor) = code.get(idx) else {
            return true;
        };
        let is_nonzero_literal = match divisor.kind {
            SyntaxKind::IntLit => {
                nitpick_syntax::int_literal(divisor.text).is_some_and(|lit| lit.value != 0)
            }
            SyntaxKind::FloatLit => float_literal_is_nonzero(divisor.text),
            _ => false,
        };
        if !is_nonzero_literal {
            return true;
        }
        // Only trust the divisor literal if it isn't part of a larger expression
        // like `(2i32 - 2i32)` or `1i32 - x`.
        let mut after = idx + 1;
        for _ in 0..parens {
            if code
                .get(after)
                .is_some_and(|t| t.kind == SyntaxKind::RParen)
            {
                after += 1;
            } else {
                return true;
            }
        }
        code.get(after).is_some_and(|t| {
            matches!(
                t.kind,
                SyntaxKind::Plus
                    | SyntaxKind::Minus
                    | SyntaxKind::Star
                    | SyntaxKind::Slash
                    | SyntaxKind::Percent
                    | SyntaxKind::PlusWrap
                    | SyntaxKind::MinusWrap
                    | SyntaxKind::StarWrap
                    | SyntaxKind::Shl
                    | SyntaxKind::Shr
                    | SyntaxKind::Amp
                    | SyntaxKind::Pipe
                    | SyntaxKind::Caret
            )
        })
    })
}

/// The errors a statement names after `?!`, `??!` and `!!!`.
fn trap_operator_error_ids(statement: &str) -> Vec<String> {
    let (tokens, _) = lex(statement);
    let code: Vec<_> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    let mut ids = Vec::new();
    let mut i = 0;
    while i < code.len() {
        match code[i].kind {
            SyntaxKind::TrapPanic | SyntaxKind::TrapUnwrap | SyntaxKind::QuestionQuestionBang => {
                let mut j = i + 1;
                if code.get(j).is_some_and(|t| t.kind == SyntaxKind::LParen) {
                    j += 1;
                }
                if let Some(first) = code
                    .get(j)
                    .filter(|t| matches!(t.kind, SyntaxKind::Ident | SyntaxKind::Keyword))
                {
                    let mut name = first.text.to_owned();
                    let mut k = j + 1;
                    while code.get(k).is_some_and(|t| t.kind == SyntaxKind::Dot)
                        && code.get(k + 1).is_some_and(|t| {
                            matches!(t.kind, SyntaxKind::Ident | SyntaxKind::Keyword)
                        })
                    {
                        name.push('.');
                        name.push_str(code[k + 1].text);
                        k += 2;
                    }
                    ids.push(name);
                } else if code[i].kind == SyntaxKind::QuestionQuestionBang {
                    ids.push("NullDeref".to_owned());
                }
            }
            _ => {}
        }
        i += 1;
    }
    ids
}

/// Plain function calls (`name(` or `name::<T>(`) inside a statement, returning
/// each callee name once.
fn statement_callees(statement: &str) -> Vec<String> {
    let (tokens, _) = lex(statement);
    let code: Vec<_> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    let mut out = Vec::new();
    for (i, tok) in code.iter().enumerate() {
        if !matches!(tok.kind, SyntaxKind::Ident | SyntaxKind::Keyword) {
            continue;
        }
        if i > 0 && code[i - 1].kind == SyntaxKind::Dot {
            continue;
        }
        let mut next = i + 1;
        if code.get(next).is_some_and(|t| t.kind == SyntaxKind::Colon)
            && code
                .get(next + 1)
                .is_some_and(|t| t.kind == SyntaxKind::Colon)
            && code
                .get(next + 2)
                .is_some_and(|t| t.kind == SyntaxKind::LAngle)
        {
            let mut depth = 0usize;
            next += 2;
            while let Some(t) = code.get(next) {
                match t.kind {
                    SyntaxKind::LAngle => depth += 1,
                    SyntaxKind::RAngle => depth = depth.saturating_sub(1),
                    SyntaxKind::Shr => depth = depth.saturating_sub(2),
                    SyntaxKind::Semi | SyntaxKind::LBrace | SyntaxKind::RBrace => break,
                    _ => {}
                }
                next += 1;
                if depth == 0 {
                    break;
                }
            }
        }
        if code.get(next).is_some_and(|t| t.kind == SyntaxKind::LParen) {
            let name = tok.text.to_owned();
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// The named arm identified by this file alone. Build comparisons also
/// check library exits and display catch-all patterns.
pub fn failsafe_arm_for_exit(source: &str, exit_code: i32) -> Option<String> {
    ExitMap::read(source)
        .arm_for_status(exit_code)
        .filter(|arm| arm != "*")
}

#[derive(Debug, Default)]
pub struct FailsafeGraphAnalyzer {
    source_uri: String,
    source_text: String,
}

struct FailsafeInspection {
    has_failsafe: bool,
    has_main: bool,
    failsafe_span: FileSpan,
    covered: BTreeMap<String, Option<u8>>,
    /// Byte offset of the arm that new arms are written in front of: the
    /// `(*)` arm, or the first arm when the pick has no `(*)`.
    insert_before: Option<usize>,
    /// Each hazard, with the errors its statement can stop with.
    defer_hazards: Vec<(DeferHazard, Vec<String>)>,
    witness_paths: Vec<WitnessChain>,
}

struct FnWalkState<'a> {
    fn_name: &'a str,
    uri: &'a str,
    lines: &'a LineIndex<'a>,
    floats: BTreeSet<String>,
    defer_stack: Vec<u32>,
    defer_hazards: &'a mut Vec<(DeferHazard, Vec<String>)>,
    direct_witnesses: Vec<(String, WitnessHop)>,
    call_sites: Vec<(String, u32, String)>,
}

/// Records what one statement's text can do: a division or trap after a
/// registered defer is a hazard, each is a witness, and each call is a
/// call site.
fn check_statement(st: &str, ln: u32, state: &mut FnWalkState<'_>) {
    let trimmed = st.trim().to_owned();
    let mut errors = trap_operator_error_ids(st);
    if has_risky_division(st, &state.floats) {
        errors.insert(0, "DivByZero".to_owned());
    }
    for error_id in &errors {
        state.direct_witnesses.push((
            error_id.clone(),
            WitnessHop {
                fn_name: state.fn_name.to_owned(),
                uri: state.uri.to_owned(),
                line: ln,
                expr: trimmed.clone(),
                smt_discharged: None,
            },
        ));
    }
    if !errors.is_empty() {
        if let Some(&defer_line) = state.defer_stack.last().filter(|&&dl| ln > dl) {
            state.defer_hazards.push((
                DeferHazard {
                    fn_name: state.fn_name.to_owned(),
                    uri: state.uri.to_owned(),
                    defer_line,
                    trap_line: ln,
                    trap_expr: trimmed.clone(),
                    warning:
                        "defer block is bypassed if this expression traps straight to `failsafe`"
                            .to_owned(),
                },
                errors,
            ));
        }
    }
    for callee in statement_callees(st) {
        state.call_sites.push((callee, ln, trimmed.clone()));
    }
}

/// The header of an `if`, loop or `pick` statement: its text before the
/// body's `{`. The parser leaves these tokens flat under the statement.
fn statement_header(node: &SyntaxNode) -> String {
    let body_start = node.children().next().map(|c| c.text_range().start());
    let end = node.text_range().end();
    let mut header = String::new();
    let mut depth = 0usize;
    let mut tok = node.first_token();
    while let Some(t) = tok {
        let at = t.text_range().start();
        if at >= end || body_start.is_some_and(|s| at >= s) {
            break;
        }
        match t.kind() {
            SyntaxKind::LParen | SyntaxKind::LBracket => depth += 1,
            SyntaxKind::RParen | SyntaxKind::RBracket => depth = depth.saturating_sub(1),
            SyntaxKind::LBrace if depth == 0 => break,
            _ => {}
        }
        header.push_str(t.text());
        tok = t.next_token();
    }
    header
}

fn walk_fn_node(node: &SyntaxNode, state: &mut FnWalkState<'_>) {
    match node.kind() {
        SyntaxKind::Block => {
            let saved = state.defer_stack.len();
            for child in node.children() {
                walk_fn_node(&child, state);
            }
            state.defer_stack.truncate(saved);
        }
        SyntaxKind::DeferStmt => {
            // Check inner statements against any *outer* already-registered defer
            // before pushing this defer so a defer never flags itself.
            for child in node.children() {
                walk_fn_node(&child, state);
            }
            let dl = state.lines.line(usize::from(node.text_range().start()));
            state.defer_stack.push(dl);
        }
        SyntaxKind::Stmt => {
            let st = node.text().to_string();
            let ln = state.lines.line(usize::from(node.text_range().start()));
            check_statement(&st, ln, state);
        }
        SyntaxKind::IfStmt | SyntaxKind::LoopStmt | SyntaxKind::PickStmt => {
            // The condition or scrutinee runs before the body, and can
            // divide, trap or call just as a statement can.
            let ln = state.lines.line(usize::from(node.text_range().start()));
            check_statement(&statement_header(node), ln, state);
            for child in node.children() {
                walk_fn_node(&child, state);
            }
        }
        _ => {
            for child in node.children() {
                walk_fn_node(&child, state);
            }
        }
    }
}

/// Finds a shortest intra-file caller prefix leading to `target` (up to `max_hops`
/// total hops, preferring a path starting at `main` when one exists).
fn find_caller_prefix(
    target: &str,
    callers_of: &BTreeMap<String, Vec<(String, u32, String)>>,
    uri: &str,
    max_prefix: usize,
) -> Vec<WitnessHop> {
    use std::collections::VecDeque;

    let mut best_any: Option<Vec<WitnessHop>> = None;
    let mut queue: VecDeque<(String, Vec<WitnessHop>)> = VecDeque::new();
    let mut visited: BTreeSet<String> = BTreeSet::from([target.to_owned()]);
    queue.push_back((target.to_owned(), Vec::new()));

    while let Some((cur, rev_hops)) = queue.pop_front() {
        if rev_hops.len() >= max_prefix {
            continue;
        }
        let Some(incoming) = callers_of.get(&cur) else {
            continue;
        };
        for (caller, line, expr) in incoming {
            if !visited.insert(caller.clone()) {
                continue;
            }
            let mut next_rev = rev_hops.clone();
            next_rev.push(WitnessHop {
                fn_name: caller.clone(),
                uri: uri.to_owned(),
                line: *line,
                expr: expr.clone(),
                smt_discharged: None,
            });
            if caller == "main" {
                next_rev.reverse();
                return next_rev;
            }
            if best_any.is_none() {
                let mut candidate = next_rev.clone();
                candidate.reverse();
                best_any = Some(candidate);
            }
            queue.push_back((caller.clone(), next_rev));
        }
    }
    best_any.unwrap_or_default()
}

impl FailsafeGraphAnalyzer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_source(source_uri: impl Into<String>, source_text: impl Into<String>) -> Self {
        Self {
            source_uri: source_uri.into(),
            source_text: source_text.into(),
        }
    }

    fn inspect_failsafe_and_hazards(&self) -> FailsafeInspection {
        let mut has_failsafe = false;
        let mut has_main = false;
        let mut failsafe_span = FileSpan {
            uri: self.source_uri.clone(),
            start_line: 1,
            end_line: 1,
        };
        let mut covered: BTreeMap<String, Option<u8>> = BTreeMap::new();
        let mut wildcard_at: Option<usize> = None;
        let mut first_arm_at: Option<usize> = None;
        let mut defer_hazards = Vec::new();
        let mut witness_paths = Vec::new();

        if self.source_text.is_empty() {
            return FailsafeInspection {
                has_failsafe,
                has_main,
                failsafe_span,
                covered,
                insert_before: None,
                defer_hazards,
                witness_paths,
            };
        }

        let root = parse_syntax_tree(&self.source_text);
        let lines = LineIndex::new(&self.source_text);
        type CallSite = (String, u32, String);
        let mut per_fn_witnesses: Vec<(String, Vec<(String, WitnessHop)>)> = Vec::new();
        let mut all_call_sites: Vec<(String, Vec<CallSite>)> = Vec::new();
        let mut known_fns: BTreeSet<String> = BTreeSet::new();

        for node in root.children() {
            if node.kind() != SyntaxKind::FuncDecl {
                continue;
            }
            let text = node.text().to_string();
            let start_line = lines.line(usize::from(node.text_range().start()));
            let end_line = lines.line(usize::from(node.text_range().end()));
            let declared = declared_func_name(&text);

            if declared.as_deref() == Some("failsafe") {
                has_failsafe = true;
                failsafe_span = FileSpan {
                    uri: self.source_uri.clone(),
                    start_line,
                    end_line,
                };
                // Only the arms of the `pick` the compiler reads as
                // `failsafe`'s. A `pick` nested in one of them, or inside a
                // conditional, sorts something else: its patterns are not
                // errors, and a new arm must not land inside it.
                for sub in exits::error_pick_arms(&node) {
                    let arm_text = sub.text().to_string();
                    let arm_at = usize::from(sub.text_range().start())
                        + (arm_text.len() - arm_text.trim_start().len());
                    let arm_line = lines.line(arm_at);
                    let arm = exits::read_arm(&arm_text, arm_line);
                    first_arm_at.get_or_insert(arm_at);
                    if arm.wildcard {
                        wildcard_at = Some(arm_at);
                    } else {
                        // Read from the arm's tokens, so an `exit` inside a
                        // name or a comment is not taken for the statement.
                        let exit_code = arm.exit_statuses.first().copied();
                        for name in arm.names {
                            covered.insert(name, exit_code);
                        }
                    }
                }
            } else {
                let fn_name = declared.unwrap_or_else(|| "fn".to_owned());
                has_main |= fn_name == "main";
                known_fns.insert(fn_name.clone());
                let mut walk = FnWalkState {
                    fn_name: &fn_name,
                    uri: &self.source_uri,
                    lines: &lines,
                    floats: float_names(&text),
                    defer_stack: Vec::new(),
                    defer_hazards: &mut defer_hazards,
                    direct_witnesses: Vec::new(),
                    call_sites: Vec::new(),
                };
                walk_fn_node(&node, &mut walk);
                let FnWalkState {
                    direct_witnesses,
                    call_sites,
                    ..
                } = walk;
                if !direct_witnesses.is_empty() {
                    per_fn_witnesses.push((fn_name.clone(), direct_witnesses));
                }
                if !call_sites.is_empty() {
                    all_call_sites.push((fn_name, call_sites));
                }
            }
        }

        // Build reverse call map restricted to functions defined in this file.
        let mut callers_of: BTreeMap<String, Vec<(String, u32, String)>> = BTreeMap::new();
        for (caller, sites) in all_call_sites {
            for (callee, line, expr) in sites {
                if known_fns.contains(&callee) && callee != caller {
                    callers_of
                        .entry(callee)
                        .or_default()
                        .push((caller.clone(), line, expr));
                }
            }
        }

        for (fn_name, witnesses) in per_fn_witnesses {
            let prefix = find_caller_prefix(&fn_name, &callers_of, &self.source_uri, 5);
            for (error_id, leaf_hop) in witnesses {
                let mut hops = prefix.clone();
                hops.push(leaf_hop);
                witness_paths.push(WitnessChain { error_id, hops });
            }
        }

        FailsafeInspection {
            has_failsafe,
            has_main,
            failsafe_span,
            covered,
            insert_before: wildcard_at.or(first_arm_at),
            defer_hazards,
            witness_paths,
        }
    }
}

fn extract_missing_from_diagnostics(bundle: &NpkcAnalysisBundle) -> Vec<String> {
    let mut missing = Vec::new();
    for d in &bundle.diagnostics {
        if d.code == "NITPICK-REACH-002" {
            // Message format: `failsafe` does not name `<mod.Err>`, which can reach it
            if let Some(pos) = d.message.find("does not name `") {
                let rest = &d.message[pos + "does not name `".len()..];
                if let Some(end) = rest.find('`') {
                    missing.push(rest[..end].to_owned());
                }
            }
        }
    }
    missing
}

impl FailsafeGraphPort for FailsafeGraphAnalyzer {
    fn compute_failsafe_dag(
        &self,
        bundle: &NpkcAnalysisBundle,
        error_filter: Option<&str>,
    ) -> ProtoResult<FailsafeReachabilityDag> {
        let FailsafeInspection {
            has_failsafe,
            has_main,
            failsafe_span,
            covered,
            insert_before: _,
            mut defer_hazards,
            mut witness_paths,
        } = self.inspect_failsafe_and_hazards();
        if let Some(filter) = error_filter {
            witness_paths.retain(|w| w.error_id.contains(filter));
        }

        let mut required_set: BTreeSet<String> = bundle.reach_arms.iter().cloned().collect();
        // What the compiler itself refused the `failsafe` for (REACH-002).
        // Its word is final: an arm `(EBoom)` in this file names this file's
        // `EBoom` and nothing else, so `util.EBoom` can be missing while an
        // arm with the same short name is present.
        let refused: BTreeSet<String> = extract_missing_from_diagnostics(bundle)
            .into_iter()
            .collect();
        required_set.extend(refused.iter().cloned());

        // An early compiler error leaves no reachability information. Treating
        // this as an empty graph would make the editor report full coverage.
        if !bundle.clean_exit && required_set.is_empty() {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: "The compiler stopped before reporting reachability. Fix the diagnostics and try again.".to_owned(),
            });
        }

        // The source alone cannot tell which failures are possible; the
        // compiler can, and lists every error that can reach `failsafe`.
        if !required_set.is_empty() {
            let last = |id: &str| id.rsplit('.').next().map(str::to_owned);
            let possible: BTreeSet<_> = required_set.iter().filter_map(|id| last(id)).collect();
            let can_happen = |id: &String| last(id).is_some_and(|id| possible.contains(&id));
            witness_paths.retain(|w| can_happen(&w.error_id));
            defer_hazards.retain(|(_, errors)| errors.iter().any(can_happen));
        }

        // Only a program has a `failsafe`. A module without `main` leaves its
        // errors to the programs that use it, and a second `failsafe` would be
        // an error in each of them. In a program the compiler accepted, no arm
        // is missing, wherever its arms come from.
        let is_program = has_failsafe || has_main;
        let accepted = is_program && bundle.clean_exit;
        let mut required_arms = Vec::new();
        let mut missing_arms = Vec::new();

        for err_id in &required_set {
            if let Some(filter) = error_filter {
                if !err_id.contains(filter) {
                    continue;
                }
            }
            let short_name = err_id.rsplit('.').next().unwrap_or(err_id);
            let arm = if refused.contains(err_id) {
                None
            } else {
                covered.get(err_id).or_else(|| covered.get(short_name))
            };
            let exit_code = arm.copied().flatten();
            let is_covered = accepted || arm.is_some();
            if is_program && !is_covered {
                missing_arms.push(err_id.clone());
            }
            required_arms.push(ArmStatus {
                error_id: err_id.clone(),
                category: classify_error_id(err_id),
                covered_in_pick: is_covered,
                exit_code,
            });
        }

        let mut dead_arms = Vec::new();
        if !required_set.is_empty() {
            for arm_name in covered.keys() {
                let matches_any = required_set
                    .iter()
                    .any(|r| r == arm_name || r.rsplit('.').next() == Some(arm_name.as_str()));
                if !matches_any {
                    dead_arms.push(arm_name.clone());
                }
            }
        }

        Ok(FailsafeReachabilityDag {
            failsafe_span,
            required_arms,
            missing_arms,
            dead_arms,
            witness_paths,
            defer_hazards: defer_hazards.into_iter().map(|(h, _)| h).collect(),
        })
    }

    fn synthesize_failsafe_arms(
        &self,
        dag: &FailsafeReachabilityDag,
        default_exit_code: u8,
    ) -> ProtoResult<Vec<TextEditHunk>> {
        if default_exit_code == 0 {
            return Err(NitpickProtoError::StorageOrIo {
                detail: "NITPICK-REACH-004: failsafe exit code must be in 1..=255".to_owned(),
            });
        }
        if dag.missing_arms.is_empty() {
            return Ok(Vec::new());
        }
        let inspection = self.inspect_failsafe_and_hazards();
        // Each new arm gets an exit status nothing else in the file writes,
        // so a run that ends with that status names exactly one arm.
        let exits = exits::ExitMap::read(&self.source_text);
        let mut taken: BTreeSet<u8> = BTreeSet::new();
        // A new `failsafe` ends with a catch-all `(*)` arm. Its status is
        // reserved first, as the highest one nothing else writes (255 when
        // free), so it never shares a status with an arm or another exit.
        let catch_all = (!inspection.has_failsafe).then(|| {
            (1..=u8::MAX)
                .rev()
                .find(|s| !exits.writes_status(*s))
                .unwrap_or(u8::MAX)
        });
        taken.extend(catch_all);
        let mut assigned_arms: Vec<(&str, u8)> = Vec::with_capacity(dag.missing_arms.len());
        for arm in &dag.missing_arms {
            let status = (default_exit_code..=u8::MAX)
                .chain(1..default_exit_code)
                .find(|s| !exits.writes_status(*s) && !taken.contains(s))
                .unwrap_or(default_exit_code);
            taken.insert(status);
            assigned_arms.push((arm.as_str(), status));
        }

        if !inspection.has_failsafe {
            let lines = LineIndex::new(&self.source_text);
            let (end_line, end_col) = lines.line_col(self.source_text.len());
            let mut block = String::new();
            if !self.source_text.is_empty() && !self.source_text.ends_with('\n') {
                block.push('\n');
            }
            if !self.source_text.is_empty() {
                block.push('\n');
            }
            block.push_str("func:failsafe = int32(Error:e) {\n    pick (e) {\n");
            for (arm, code) in &assigned_arms {
                block.push_str(&format!("        ({arm}) {{ exit {code}i32; }},\n"));
            }
            let catch_all = catch_all.unwrap_or(u8::MAX);
            block.push_str(&format!(
                "        (*) {{ exit {catch_all}i32; }}\n    }}\n}};\n"
            ));
            return Ok(vec![TextEditHunk {
                range: LineColRange {
                    start_line: end_line,
                    start_col: end_col,
                    end_line,
                    end_col,
                },
                new_text: block,
            }]);
        }

        // New arms go in front of an arm that is already inside the pick, at
        // that arm's own column. Counting lines from the end of `failsafe`
        // put them after the pick when it had no `(*)` arm, and before the
        // whole statement when the pick was written on one line.
        let Some(at) = inspection.insert_before else {
            return Err(NitpickProtoError::StorageOrIo {
                detail: "`failsafe` has no `pick` arm to write the missing arms in front of"
                    .to_owned(),
            });
        };
        let (line, col) = LineIndex::new(&self.source_text).line_col(at);
        let line_start = self.source_text[..at].rfind('\n').map_or(0, |i| i + 1);
        let before = &self.source_text[line_start..at];
        let indent = if before.trim().is_empty() {
            before.to_owned()
        } else {
            let lead: String = before.chars().take_while(|c| c.is_whitespace()).collect();
            format!("{lead}    ")
        };
        let mut snippet = String::new();
        for (arm, status) in &assigned_arms {
            snippet.push_str(&format!("({arm}) {{ exit {status}i32; }},\n{indent}"));
        }
        Ok(vec![TextEditHunk {
            range: LineColRange {
                start_line: line,
                start_col: col,
                end_line: line,
                end_col: col,
            },
            new_text: snippet,
        }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_function_names_and_divisions_by_token() -> ProtoResult<()> {
        // `failsafe_log` is not the failsafe; only `b / d` can divide by zero.
        let src = "func:failsafe_log = int32(Error:e) {\n    pick (e) { (Ghost) { exit 3i32; }, (*) { exit 4i32; } }\n};\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (E9) { exit 9i32; },\n        (*) { exit 99i32; }\n    }\n};\nfunc:work = int32(int32:b, int32:d) {\n    int32:half = b / 2i32;\n    string:s = \"a / b\";\n    int32:q = b / d;\n    pass q;\n};\n";
        let bundle = NpkcAnalysisBundle {
            clean_exit: true,
            diagnostics: Vec::new(),
            reach_arms: vec!["E9".to_owned(), "DivByZero".to_owned()],
            raw_escape_refs: String::new(),
            smt_rows: Vec::new(),
            emitted_ll_path: None,
            files: Vec::new(),
        };
        let dag = FailsafeGraphAnalyzer::with_source("file:///a.npk", src)
            .compute_failsafe_dag(&bundle, None)?;
        assert_eq!(dag.failsafe_span.start_line, 4);
        assert!(dag.missing_arms.is_empty());
        assert!(dag.dead_arms.is_empty());
        let division_lines: Vec<u32> = dag
            .witness_paths
            .iter()
            .flat_map(|w| w.hops.iter().map(|h| h.line))
            .collect();
        assert_eq!(division_lines, vec![13]);
        Ok(())
    }
    use nitpick_oracle::{discover_npkc, NpkcOracle};
    use nitpick_proto::domain::{CompilerDiagnostic, ShadowWorkspaceSnapshot};
    use nitpick_proto::ports::CompilerOraclePort;
    use std::fs;
    use std::path::Path;

    /// Applies an insertion the way the editor does, at its line and column.
    fn apply_line_insert(source: &str, hunk: &TextEditHunk) -> String {
        let line = hunk.range.start_line.saturating_sub(1) as usize;
        let line_start: usize = source.split_inclusive('\n').take(line).map(str::len).sum();
        let mut units = hunk.range.start_col.saturating_sub(1) as usize;
        let mut at = line_start;
        for ch in source[line_start..].chars() {
            if units == 0 || ch == '\n' {
                break;
            }
            units = units.saturating_sub(ch.len_utf16());
            at += ch.len_utf8();
        }
        format!("{}{}{}", &source[..at], hunk.new_text, &source[at..])
    }

    #[tokio::test]
    async fn synthesized_arm_makes_real_npkc_accept_reach_002_fixture() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let src_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("fixtures")
            .join("npk")
            .join("17_err_reach_002_missing_arm.npk");
        let source = fs::read_to_string(src_path).map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        })?;
        fs::write(dir.path().join("err_reach_002.npk"), &source).map_err(|e| {
            NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            }
        })?;

        let oracle = NpkcOracle::new("err_reach_002.npk");
        let first = oracle
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: dir.path().display().to_string(),
                unsaved_buffers: BTreeMap::new(),
                extra_picky_no_wildx: false,
            })
            .await?;
        assert!(!first.clean_exit);

        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/err_reach_002.npk", &source);
        let dag = analyzer.compute_failsafe_dag(&first, None)?;
        assert!(
            dag.missing_arms.contains(&"err_reach_002.EBoom".to_owned()),
            "missing_arms={:?}, diags={:?}",
            dag.missing_arms,
            first.diagnostics
        );

        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        assert_eq!(edits.len(), 1);
        let patched = apply_line_insert(&source, &edits[0]);

        let mut unsaved = BTreeMap::new();
        unsaved.insert("err_reach_002.npk".to_owned(), patched);
        let second = oracle
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: dir.path().display().to_string(),
                unsaved_buffers: unsaved,
                extra_picky_no_wildx: false,
            })
            .await?;
        assert!(
            second.clean_exit,
            "expected patched reach.npk to compile cleanly, got: {:?}",
            second.diagnostics
        );
        Ok(())
    }

    fn same_name_source() -> &'static str {
        "mod:main;\nmod:util;\n\nerror:EBoom;\n\nfunc:local = int32(int32:x) {\n    if (x > 5i32) { fail EBoom; }\n    pass x;\n};\n\nfunc:main = int32(cstring[]:_~argv) {\n    int32:a = util.risky(1i32) ?! util.EBoom;\n    int32:b = local(2i32) ?! EBoom;\n    exit a +% b;\n};\n\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (EBoom) {exit 9i32;\n        },\n        (StackExhausted) {exit 97i32;\n        },\n        (MachineFault) {exit 98i32;\n        },\n        (Unreachable) {exit 95i32;\n        },\n        (HeapOom) {exit 92i32;\n        },\n        (HeapBadRequest) {exit 91i32;\n        },\n        (WildLeak) {exit 96i32;\n        },\n        (*) {exit 99i32;\n        }\n    }\n    exit 99i32;\n};\n"
    }

    #[test]
    fn an_arm_does_not_cover_a_same_named_error_the_compiler_says_is_missing() -> ProtoResult<()> {
        let source = same_name_source();
        let refusal = |name: &str| CompilerDiagnostic {
            code: "NITPICK-REACH-002".to_owned(),
            severity: "error".to_owned(),
            message: format!(
                "`failsafe` does not name `{name}`, which can reach it (D-179): add the arm"
            ),
            rel_path: "main.npk".to_owned(),
            range: LineColRange {
                start_line: 17,
                start_col: 5,
                end_line: 17,
                end_col: 6,
            },
        };
        let bundle = NpkcAnalysisBundle {
            clean_exit: false,
            diagnostics: vec![refusal("util.EBoom")],
            // As the compiler's reach file lists them for this program.
            reach_arms: [
                "main.EBoom",
                "util.EBoom",
                "Unreachable",
                "HeapOom",
                "HeapBadRequest",
                "WildLeak",
                "StackExhausted",
                "MachineFault",
            ]
            .map(str::to_owned)
            .to_vec(),
            raw_escape_refs: String::new(),
            smt_rows: Vec::new(),
            emitted_ll_path: None,
            files: Vec::new(),
        };
        let dag = FailsafeGraphAnalyzer::with_source("file:///ws/main.npk", source)
            .compute_failsafe_dag(&bundle, None)?;
        // `(EBoom)` covers this file's own error and not the other module's.
        assert_eq!(dag.missing_arms, vec!["util.EBoom".to_owned()]);
        let status = |id: &str| {
            dag.required_arms
                .iter()
                .find(|a| a.error_id == id)
                .map(|a| (a.covered_in_pick, a.exit_code))
        };
        assert_eq!(status("main.EBoom"), Some((true, Some(9))));
        assert_eq!(status("util.EBoom"), Some((false, None)));
        assert!(dag.dead_arms.is_empty(), "{:?}", dag.dead_arms);
        Ok(())
    }

    #[tokio::test]
    async fn real_npkc_same_named_errors_from_two_modules_need_two_arms() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let io = |e: std::io::Error| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        };
        let dir = tempfile::tempdir().map_err(io)?;
        let source = same_name_source();
        fs::write(dir.path().join("main.npk"), source).map_err(io)?;
        fs::write(
            dir.path().join("util.npk"),
            "mod:util;\n\npub error:EBoom;\n\npub func:risky = int32(int32:x) {\n    if (x > 3i32) { fail EBoom; }\n    pass x;\n};\n",
        )
        .map_err(io)?;
        let oracle = NpkcOracle::new("main.npk");
        let snapshot = |unsaved: BTreeMap<String, String>| ShadowWorkspaceSnapshot {
            workspace_root: dir.path().display().to_string(),
            unsaved_buffers: unsaved,
            extra_picky_no_wildx: false,
        };
        let first = oracle.run_npkc_analysis(&snapshot(BTreeMap::new())).await?;
        assert!(!first.clean_exit, "{:?}", first.diagnostics);
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/main.npk", source);
        let dag = analyzer.compute_failsafe_dag(&first, None)?;
        assert_eq!(dag.missing_arms, vec!["util.EBoom".to_owned()]);
        // And the arm the IDE then offers is one the compiler accepts.
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        let patched = apply_line_insert(source, &edits[0]);
        let second = oracle
            .run_npkc_analysis(&snapshot(BTreeMap::from([(
                "main.npk".to_owned(),
                patched,
            )])))
            .await?;
        assert!(second.clean_exit, "{:?}", second.diagnostics);
        Ok(())
    }

    #[tokio::test]
    async fn real_npkc_reach_of_a_module_and_of_floats() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let io = |e: std::io::Error| NitpickProtoError::StorageOrIo {
            detail: e.to_string(),
        };
        let dir = tempfile::tempdir().map_err(io)?;
        let source = "mod:lib;\npub error:EBoom;\nfunc:note = NIL() never fails { pass NIL; };\npub func:mean = flt64(flt64:sum, flt64:n) {\n    defer { drop note(); }\n    if (n < 0.0f64) { !!! EBoom; }\n    pass sum / n;\n};\n";
        fs::write(dir.path().join("lib.npk"), source).map_err(io)?;
        let bundle = NpkcOracle::new("lib.npk")
            .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                workspace_root: dir.path().display().to_string(),
                unsaved_buffers: BTreeMap::new(),
                extra_picky_no_wildx: false,
            })
            .await?;
        assert!(bundle.clean_exit, "{:?}", bundle.diagnostics);
        assert!(bundle.reach_arms.contains(&"lib.EBoom".to_owned()));
        let dag = FailsafeGraphAnalyzer::with_source("file:///ws/lib.npk", source)
            .compute_failsafe_dag(&bundle, None)?;
        assert!(dag.missing_arms.is_empty(), "{:?}", dag.missing_arms);
        assert_eq!(dag.required_arms.len(), bundle.reach_arms.len());
        let ids: Vec<_> = dag.witness_paths.iter().map(|w| &w.error_id).collect();
        assert_eq!(ids, ["EBoom"]);
        assert_eq!(dag.defer_hazards.len(), 1);
        Ok(())
    }

    /// What the compiler reports for a file, without its diagnostics.
    fn compiled(clean_exit: bool, reach: &[&str]) -> NpkcAnalysisBundle {
        NpkcAnalysisBundle {
            clean_exit,
            diagnostics: Vec::new(),
            reach_arms: reach.iter().map(|&id| id.to_owned()).collect(),
            raw_escape_refs: String::new(),
            smt_rows: Vec::new(),
            emitted_ll_path: None,
            files: Vec::new(),
        }
    }

    #[test]
    fn a_file_without_main_or_failsafe_misses_no_arm() -> ProtoResult<()> {
        // An importing program has the one `failsafe`. A second one here is
        // an error in every program that uses this module (RESOLVE-013).
        let library = "mod:lib;\nerror:EBoom;\npub func:half = int32(int32:a) { if (a == 1i32) { fail EBoom; } pass a / 2i32; };\n";
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/lib.npk", library);
        let reach = ["lib.EBoom", "HeapOom"];
        for clean in [true, false] {
            let dag = analyzer.compute_failsafe_dag(&compiled(clean, &reach), None)?;
            assert!(dag.missing_arms.is_empty(), "{:?}", dag.missing_arms);
            // What a program that uses the module has to name is still shown.
            assert_eq!(dag.required_arms.len(), 2);
            assert!(dag.required_arms.iter().all(|a| !a.covered_in_pick));
            assert!(analyzer.synthesize_failsafe_arms(&dag, 65)?.is_empty());
        }
        // `main` without a `failsafe` (REACH-003) does need every arm.
        let program = "mod:app;\nfunc:main = int32(cstring[]:argv) { exit 0i32; };\n";
        let dag = FailsafeGraphAnalyzer::with_source("file:///ws/app.npk", program)
            .compute_failsafe_dag(&compiled(false, &["HeapOom"]), None)?;
        assert_eq!(dag.missing_arms, ["HeapOom"]);
        Ok(())
    }

    #[test]
    fn a_program_the_compiler_accepts_misses_no_arm() -> ProtoResult<()> {
        // The arms come from a macro, so this file's text does not name them.
        let source = "mod:app;\nfunc:main = int32(cstring[]:argv) { exit 0i32; };\nfunc:failsafe = int32(Error:e) { floor_arms!(e); };\n";
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/app.npk", source);
        let dag = analyzer.compute_failsafe_dag(&compiled(true, &["HeapOom"]), None)?;
        assert!(dag.missing_arms.is_empty(), "{:?}", dag.missing_arms);
        assert!(dag.required_arms.iter().all(|a| a.covered_in_pick));
        Ok(())
    }

    #[test]
    fn reports_only_failures_that_can_happen() -> ProtoResult<()> {
        let source = "mod:app;\nerror:EBoom;\nfunc:main = int32(cstring[]:argv) {\n    defer { drop println(\"bye\"); }\n    flt64:x = 1.0f64;\n    flt64:y = x / x;\n    flt64:z = y / 2i32 => flt64;\n    int64:n = 9i64 / argv.len;\n    if (n == 4i64) { !!! EBoom; }\n    exit 0i32;\n};\nfunc:failsafe = int32(Error:e) { pick (e) { (EBoom) { exit 4i32; }, (*) { exit 9i32; } } };\n";
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/app.npk", source);
        type Found = (Vec<(String, u32)>, Vec<u32>);
        let found = |reach: &[&str]| -> ProtoResult<Found> {
            let dag = analyzer.compute_failsafe_dag(&compiled(true, reach), None)?;
            let paths = dag.witness_paths.iter();
            Ok((
                paths
                    .map(|w| (w.error_id.clone(), w.hops[w.hops.len() - 1].line))
                    .collect(),
                dag.defer_hazards.iter().map(|h| h.trap_line).collect(),
            ))
        };
        let boom = ("EBoom".to_owned(), 9);
        // Dividing floats never stops a program; `!!! EBoom` names its error.
        assert_eq!(
            found(&["app.EBoom", "DivByZero"])?,
            (vec![("DivByZero".to_owned(), 8), boom.clone()], vec![8, 9])
        );
        // The compiler says which errors can happen at all.
        assert_eq!(found(&["app.EBoom"])?, (vec![boom], vec![9]));
        Ok(())
    }

    fn dag_missing(
        source: &str,
        missing: &[&str],
    ) -> ProtoResult<(FailsafeGraphAnalyzer, FailsafeReachabilityDag)> {
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/main.npk", source);
        let bundle = NpkcAnalysisBundle {
            clean_exit: false,
            diagnostics: Vec::new(),
            reach_arms: missing.iter().map(|m| (*m).to_owned()).collect(),
            raw_escape_refs: String::new(),
            smt_rows: Vec::new(),
            emitted_ll_path: None,
            files: Vec::new(),
        };
        let dag = analyzer.compute_failsafe_dag(&bundle, None)?;
        Ok((analyzer, dag))
    }

    #[test]
    fn new_arms_go_inside_the_pick_whatever_its_shape() -> ProtoResult<()> {
        // No `(*)` arm: the new arm goes in front of the first arm, not after
        // the pick's closing brace.
        let plain = "func:failsafe = int32(Error:e) {\n    pick (e) {\n        (HeapOom) { exit 92i32; }\n    }\n    exit 99i32;\n};\n";
        let (analyzer, dag) = dag_missing(plain, &["HeapOom", "main.EBoom"])?;
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        assert_eq!(
            apply_line_insert(plain, &edits[0]),
            "func:failsafe = int32(Error:e) {\n    pick (e) {\n        (main.EBoom) { exit 65i32; },\n        (HeapOom) { exit 92i32; }\n    }\n    exit 99i32;\n};\n"
        );
        // A pick on one line: in front of `(*)`, not in front of the `pick`.
        let one_line = "func:failsafe = int32(Error:e) {\n    pick (e) { (HeapOom) { exit 92i32; }, (*) { exit 99i32; } }\n};\n";
        let (analyzer, dag) = dag_missing(one_line, &["HeapOom", "main.EBoom"])?;
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        assert_eq!(
            apply_line_insert(one_line, &edits[0]),
            "func:failsafe = int32(Error:e) {\n    pick (e) { (HeapOom) { exit 92i32; }, (main.EBoom) { exit 65i32; },\n        (*) { exit 99i32; } }\n};\n"
        );
        // Non-ASCII text before the arm: the column is counted as the editor counts it.
        let wide =
            "func:failsafe = int32(Error:e) {\n    pick (e) { /* 🌍 */ (*) { exit 99i32; } }\n};\n";
        let (analyzer, dag) = dag_missing(wide, &["main.EBoom"])?;
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        assert!(apply_line_insert(wide, &edits[0])
            .contains("/* 🌍 */ (main.EBoom) { exit 65i32; },\n        (*) { exit 99i32; } }"));
        // Nothing to put the arms in front of: say so instead of guessing.
        let empty = "func:failsafe = int32(Error:e) {\n    exit 99i32;\n};\n";
        let (analyzer, dag) = dag_missing(empty, &["main.EBoom"])?;
        assert!(analyzer.synthesize_failsafe_arms(&dag, 65).is_err());
        Ok(())
    }

    #[test]
    fn each_new_arm_gets_an_exit_status_nothing_else_writes() -> ProtoResult<()> {
        let source = "func:main = int32(cstring[]:_~argv) {\n    exit 66i32;\n};\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (HeapOom) { exit 65i32; },\n        (*) { exit 99i32; }\n    }\n    exit 99i32;\n};\n";
        let (analyzer, dag) = dag_missing(source, &["HeapOom", "a.E1", "a.E2", "a.E3"])?;
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        let patched = apply_line_insert(source, &edits[0]);
        // 65 and 66 are taken, so the three new arms get 67, 68 and 69.
        assert!(patched.contains("        (a.E1) { exit 67i32; },\n        (a.E2) { exit 68i32; },\n        (a.E3) { exit 69i32; },\n        (*) { exit 99i32; }"), "{patched}");
        // And each of those statuses now names its arm.
        assert_eq!(failsafe_arm_for_exit(&patched, 68).as_deref(), Some("a.E2"));
        Ok(())
    }

    /// A scaffolded `failsafe`'s catch-all `(*)` gets a status of its own,
    /// as each arm does, so no status means two things.
    #[test]
    fn the_scaffolded_catch_all_status_is_reserved() -> ProtoResult<()> {
        let catch_all = |text: &str| -> Option<u8> {
            let at = text.find("(*) { exit ")? + "(*) { exit ".len();
            text[at..].split("i32").next()?.parse().ok()
        };
        // `exit -1i32` ends the program with status 255.
        let source = "mod:a;\nfunc:main = int32() {\n    exit -1i32;\n};\n";
        let (analyzer, dag) = dag_missing(source, &["a.E1"])?;
        let block = &analyzer.synthesize_failsafe_arms(&dag, 65)?[0].new_text;
        assert!(block.contains("(a.E1) { exit 65i32; }"), "{block}");
        assert_eq!(catch_all(block), Some(254), "{block}");
        // An arm asked to start at 255 does not take the catch-all's status.
        let source = "mod:a;\nfunc:main = int32() {\n    exit 0i32;\n};\n";
        let (analyzer, dag) = dag_missing(source, &["a.E1", "a.E2"])?;
        let block = &analyzer.synthesize_failsafe_arms(&dag, 255)?[0].new_text;
        assert_eq!(catch_all(block), Some(255), "{block}");
        assert!(block.contains("(a.E1) { exit 1i32; }"), "{block}");
        assert!(block.contains("(a.E2) { exit 2i32; }"), "{block}");
        Ok(())
    }

    #[test]
    fn a_pick_nested_in_an_arm_is_not_the_error_pick() -> ProtoResult<()> {
        // The first arm sorts a retry count with a pick of its own.
        let nested = "func:failsafe = int32(Error:e) {\n    int32:tries = 2i32;\n    pick (e) {\n        (HeapOom) {\n            pick (tries) {\n                (1i32) { exit 91i32; },\n                (*) { exit 92i32; }\n            }\n        },\n        (*) { exit 99i32; }\n    }\n    exit 77i32;\n};\n";
        let (analyzer, dag) = dag_missing(nested, &["HeapOom", "main.EBoom"])?;
        // `1i32` is a retry count, not an error `failsafe` names and nothing
        // can raise.
        assert!(dag.dead_arms.is_empty(), "{:?}", dag.dead_arms);
        assert_eq!(dag.missing_arms, vec!["main.EBoom".to_owned()]);
        // The new arm goes in front of the outer `(*)`, not the inner one,
        // and passes over 91 and 92, which the first arm already writes.
        let edits = analyzer.synthesize_failsafe_arms(&dag, 91)?;
        let patched = apply_line_insert(nested, &edits[0]);
        assert!(
            patched.contains("            }\n        },\n        (main.EBoom) { exit 93i32; },\n        (*) { exit 99i32; }\n    }\n    exit 77i32;"),
            "{patched}"
        );
        assert!(patched.contains("                (*) { exit 92i32; }\n            }"));
        // 77 is written after the pick, so a new arm does not reuse it.
        let edits = analyzer.synthesize_failsafe_arms(&dag, 77)?;
        assert!(edits[0]
            .new_text
            .starts_with("(main.EBoom) { exit 78i32; },"));
        // Both statuses of the nested pick belong to the arm that holds it,
        // and the outer `(*)` is told apart from the inner one.
        assert_eq!(
            failsafe_arm_for_exit(nested, 92).as_deref(),
            Some("HeapOom")
        );
        let map = exits::ExitMap::read(nested);
        assert_eq!(map.arms.len(), 2);
        assert_eq!(map.arm_for_status(99).as_deref(), Some("*"));
        assert_eq!(map.arm_for_status(77), None);
        Ok(())
    }

    /// A program whose `failsafe` holds `picks`, in that order, after a
    /// local `mode`. `ERRORS` names every error an empty `main` can reach.
    fn two_pick_program(module: &str, picks: &[&str]) -> String {
        format!(
            "mod:{module};\n\nfunc:main = int32(cstring[]:_~argv) {{\n    exit 0i32;\n}};\n\nfunc:failsafe = int32(Error:e) {{\n    int32:mode = 1i32;\n{}    exit 99i32;\n}};\n",
            picks.concat()
        )
    }
    const ERRORS: &str = "    pick (e) {\n        (Unreachable) { exit 91i32; },\n        (HeapOom) { exit 92i32; },\n        (HeapBadRequest) { exit 93i32; },\n        (WildLeak) { exit 94i32; },\n        (StackExhausted) { exit 95i32; },\n        (MachineFault) { exit 96i32; },\n        (*) { exit 99i32; }\n    }\n";
    const MODE: &str = "    pick (mode) {\n        (1i32) { mode = 2i32; },\n        (*) { mode = 3i32; }\n    }\n";
    const MODE_IN_IF: &str = "    if (mode == 1i32) {\n        pick (mode) {\n            (1i32) { mode = 2i32; },\n            (*) { mode = 3i32; }\n        }\n    }\n";

    #[test]
    fn the_failsafe_pick_is_the_last_one_written_directly_in_the_body() -> ProtoResult<()> {
        let reach = ["Unreachable", "HeapOom", "main.EBoom"];
        // A pick on something else first: the arms that count are the last
        // pick's, and a new arm goes there.
        let last = two_pick_program("b", &[MODE, ERRORS]);
        let (analyzer, dag) = dag_missing(&last, &reach)?;
        assert_eq!(dag.missing_arms, vec!["main.EBoom".to_owned()]);
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        let patched = apply_line_insert(&last, &edits[0]);
        assert!(
            patched.contains("        (MachineFault) { exit 96i32; },\n        (main.EBoom) { exit 65i32; },\n        (*) { exit 99i32; }"),
            "{patched}"
        );
        assert!(patched.contains(
            "        (1i32) { mode = 2i32; },\n        (*) { mode = 3i32; }\n    }\n    pick (e)"
        ));
        // A pick inside a conditional after it is not the one.
        let then_if = two_pick_program("c", &[ERRORS, MODE_IN_IF]);
        let (_, dag) = dag_missing(&then_if, &reach)?;
        assert_eq!(dag.missing_arms, vec!["main.EBoom".to_owned()]);
        assert!(
            dag.dead_arms.iter().all(|arm| arm != "1i32"),
            "{:?}",
            dag.dead_arms
        );
        // Written the other way round, the compiler reads the pick on `mode`
        // as `failsafe`'s and finds no error named. So does this.
        let first = two_pick_program("a", &[ERRORS, MODE]);
        let (analyzer, dag) = dag_missing(&first, &reach)?;
        assert_eq!(dag.missing_arms.len(), 3, "{:?}", dag.missing_arms);
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        assert!(apply_line_insert(&first, &edits[0])
            .contains("        (1i32) { mode = 2i32; },\n        (HeapOom) {"));
        Ok(())
    }

    #[tokio::test]
    async fn real_npkc_reads_the_last_pick_in_the_body_as_failsafes() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        // The same three programs, put to the compiler: it accepts the two
        // whose last pick in the body names the errors, and for the third
        // reports every error as unnamed, at the pick on `mode`.
        for (module, picks, accepted) in [
            ("b", [MODE, ERRORS], true),
            ("c", [ERRORS, MODE_IN_IF], true),
            ("a", [ERRORS, MODE], false),
        ] {
            let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
                detail: e.to_string(),
            })?;
            let name = format!("{module}.npk");
            let source = two_pick_program(module, &picks);
            let bundle = NpkcOracle::new(&name)
                .run_npkc_analysis(&ShadowWorkspaceSnapshot {
                    workspace_root: dir.path().display().to_string(),
                    unsaved_buffers: BTreeMap::from([(name.clone(), source.clone())]),
                    extra_picky_no_wildx: false,
                })
                .await?;
            assert_eq!(
                bundle.clean_exit, accepted,
                "{module}: {:?}",
                bundle.diagnostics
            );
            let dag = FailsafeGraphAnalyzer::with_source(format!("file:///ws/{name}"), source)
                .compute_failsafe_dag(&bundle, None)?;
            assert_eq!(
                dag.missing_arms.is_empty(),
                accepted,
                "{module}: {:?}",
                dag.missing_arms
            );
            if !accepted {
                let unnamed: Vec<u32> = bundle
                    .diagnostics
                    .iter()
                    .filter(|d| d.code == "NITPICK-REACH-002")
                    .map(|d| d.range.start_line)
                    .collect();
                assert_eq!(unnamed, vec![18; 6], "{:?}", bundle.diagnostics);
            }
        }
        Ok(())
    }

    #[test]
    fn an_exit_that_any_error_can_reach_names_no_arm() {
        let failsafe = |before: &str, after: &str| {
            format!("func:failsafe = int32(Error:e) {{\n{before}    pick (e) {{\n        (HeapOom) {{ exit 92i32; }},\n        (WildLeak) {{ cleanup(); }},\n        (*) {{ exit 99i32; }}\n    }}\n{after}}};\n")
        };
        // The closing exit repeats the catch-all's status. A run that went
        // through `WildLeak`, which does not exit, ends with 99 as well.
        let usual = exits::ExitMap::read(&failsafe("", "    exit 99i32;\n"));
        assert_eq!(usual.arm_for_status(92).as_deref(), Some("HeapOom"));
        assert_eq!(usual.arm_for_status(99), None);
        // The closing exit writes a named arm's status: a run that went
        // through `WildLeak`, which does not exit, ends with 92 as well.
        let shared = exits::ExitMap::read(&failsafe("", "    exit 92i32;\n"));
        assert_eq!(shared.arm_for_status(92), None);
        assert_eq!(shared.arm_for_status(99).as_deref(), Some("*"));
        // An exit in front of the pick runs whatever the error is, so its
        // status names nothing, not even the catch-all.
        let early = exits::ExitMap::read(&failsafe(
            "    if (quiet) { exit 92i32; }\n",
            "    exit 99i32;\n",
        ));
        assert_eq!(early.arm_for_status(92), None);
        assert_eq!(early.arm_for_status(99), None);
        let early_all = exits::ExitMap::read(&failsafe(
            "    if (quiet) { exit 99i32; }\n",
            "    exit 99i32;\n",
        ));
        assert_eq!(early_all.arm_for_status(99), None);
        assert_eq!(early_all.arm_for_status(92).as_deref(), Some("HeapOom"));
        // So does one in a pick that is not the error's.
        let other_pick = exits::ExitMap::read(&failsafe(
            "    pick (mode) { (1i32) { exit 92i32; }, (*) { mode = 2i32; } }\n",
            "    exit 99i32;\n",
        ));
        assert_eq!(other_pick.arm_for_status(92), None);
        assert_eq!(other_pick.arms.len(), 3);
        // A computed exit outside the arms could be any status at all.
        let computed = exits::ExitMap::read(&failsafe("", "    exit code;\n"));
        assert_eq!(computed.arm_for_status(92), None);
        // Each of these is a status the file writes, for whoever picks a new one.
        assert!(shared.writes_status(92) && early.writes_status(92) && usual.writes_status(99));
        assert!(!usual.writes_status(93));
    }

    #[test]
    fn a_repeated_catch_all_status_names_it_only_when_every_named_arm_exits() {
        let status_99 = |arm: &str| {
            exits::ExitMap::read(&format!("func:failsafe = int32(Error:e) {{\n    pick (e) {{\n        (HeapOom) {{ exit 92i32; }},\n        (WildLeak) {{ {arm} }},\n        (*) {{ note(); exit 99i32; }}\n    }}\n    exit 99i32;\n}};\n"))
                .arm_for_status(99)
        };
        // Every named arm ends in an `exit` of its own, so only the
        // catch-all can end a run with 99.
        for arm in [
            "exit 96i32;",
            "cleanup(); exit 96i32;",
            "if (quiet) { cleanup(); } exit (96i32); // done\n",
        ] {
            assert_eq!(status_99(arm).as_deref(), Some("*"), "{arm}");
        }
        // An arm that can run off its end reaches the closing exit.
        for arm in [
            "",
            "cleanup();",
            "exit_code = 96i32;",
            "if (quiet) { exit 96i32; }",
            "if (quiet) { exit 96i32; } cleanup();",
        ] {
            assert_eq!(status_99(arm), None, "{arm}");
        }
        // A deliberate under-claim: both branches exit, so this arm never
        // runs off its end, but only a plain `exit` as the last statement is
        // read as ending the arm. Naming nothing is the safe answer.
        assert_eq!(
            status_99("if (quiet) { exit 96i32; } else { exit 97i32; }"),
            None
        );
    }

    #[test]
    fn a_pass_in_failsafe_ends_the_run_with_its_value() {
        // The first lesson, with one arm ending in `pass` instead of `exit`.
        let lesson = |arm: &str, closing: &str| {
            let source = include_str!("../../../packaging/onboarding/lesson_01.npk")
                .replace("{ exit 66i32; }", arm)
                .replace("    exit 1i32;\n};", closing);
            assert!(source.contains(arm) && source.contains(closing));
            exits::ExitMap::read(&source)
        };
        let error = Some("lesson_01.EBadInput");
        // The arm writes the catch-all's status, so 1 tells neither apart.
        let shared = lesson("{ pass 1i32; }", "    exit 3i32;\n};");
        assert_eq!(shared.arm_for_status(1), None);
        // A status of its own names it, and is taken for whoever picks a new one.
        let own = lesson("{ pass 66i32; }", "    exit 1i32;\n};");
        assert_eq!(own.arm_for_status(66).as_deref(), error);
        assert!(own.writes_status(66));
        // Its `pass` ends the run, so only the catch-all reaches the closing line.
        assert_eq!(own.arm_for_status(1).as_deref(), Some("*"));
        // The closing line can be a `pass` too.
        let closing = lesson("{ note(); }", "    pass 65i32;\n};");
        assert_eq!(closing.arm_for_status(65), None);
        assert!(closing.writes_status(65));
        // The runtime reports 70 for a value that is not positive.
        let zero = lesson("{ pass 0i32; }", "    exit 1i32;\n};");
        assert_eq!(zero.arm_for_status(70), None);
        // A computed value could be any status.
        let computed = lesson("{ pass code; }", "    exit 1i32;\n};");
        assert_eq!(computed.arm_for_status(65), None);
        let computed_closing = lesson("{ note(); }", "    pass code;\n};");
        assert_eq!(computed_closing.arm_for_status(65), None);
    }

    #[test]
    fn detects_defer_hazard_with_trap() {
        let src = "func:run = int32() {\n    defer { close_fd(); }\n    int32:x = read_it() ?! E9;\n    pass x;\n};\n";
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/run.npk", src);
        let dag = analyzer
            .compute_failsafe_dag(
                &NpkcAnalysisBundle {
                    clean_exit: true,
                    diagnostics: Vec::new(),
                    reach_arms: vec!["E9".to_owned()],
                    raw_escape_refs: String::new(),
                    smt_rows: Vec::new(),
                    emitted_ll_path: None,
                    files: Vec::new(),
                },
                None,
            )
            .ok();
        assert!(dag.is_some_and(|d| d.defer_hazards.len() == 1));
    }

    #[test]
    fn exit_code_comes_from_the_statement_not_a_comment() -> ProtoResult<()> {
        let src = "func:failsafe = int32(Error:e) {\n    pick (e) {\n        (E9) { // must exit nonzero\n            exit 9i32;\n        },\n        (*) { exit 4i32; }\n    }\n};\n";
        let dag = FailsafeGraphAnalyzer::with_source("file:///a.npk", src).compute_failsafe_dag(
            &NpkcAnalysisBundle {
                clean_exit: true,
                diagnostics: Vec::new(),
                reach_arms: vec!["E9".to_owned()],
                raw_escape_refs: String::new(),
                smt_rows: Vec::new(),
                emitted_ll_path: None,
                files: Vec::new(),
            },
            None,
        )?;
        let arm = dag.required_arms.iter().find(|arm| arm.error_id == "E9");
        assert_eq!(arm.and_then(|arm| arm.exit_code), Some(9));
        Ok(())
    }

    #[test]
    fn base_suffixed_exit_literal_is_not_status_zero() {
        // `0FFhexu8` is 255 written in hex, not a decimal literal: the arm
        // is associated with 255 instead of 0.
        let src = "func:failsafe = int32(Error:e) {\n    pick (e) {\n        (E9) { exit 0FFhexu8; },\n        (*) { exit 1i32; }\n    }\n};\n";
        assert_eq!(failsafe_arm_for_exit(src, 0), None);
        assert_eq!(failsafe_arm_for_exit(src, 255).as_deref(), Some("E9"));
        // A hex divisor is read by value, not by its decimal prefix.
        assert!(!has_risky_division(
            "int32:q = b / 0FFhexu8;",
            &BTreeSet::new()
        ));
        assert!(has_risky_division(
            "int32:q = b / 0hexu8;",
            &BTreeSet::new()
        ));
        assert!(has_risky_division("int32:q = b / 0i32;", &BTreeSet::new()));
        assert!(!has_risky_division(
            "int32:q = b / 10binu8;",
            &BTreeSet::new()
        ));
    }

    #[test]
    fn trap_before_the_defer_is_not_a_defer_hazard() {
        let src = "func:run = int32() {\n    int32:x = read_it() ?! E9;\n    defer { close_fd(); }\n    pass x;\n};\n";
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/run.npk", src);
        let dag = analyzer
            .compute_failsafe_dag(
                &NpkcAnalysisBundle {
                    clean_exit: true,
                    diagnostics: Vec::new(),
                    reach_arms: vec!["Unreachable".to_owned()],
                    raw_escape_refs: String::new(),
                    smt_rows: Vec::new(),
                    emitted_ll_path: None,
                    files: Vec::new(),
                },
                None,
            )
            .ok();
        assert!(dag.is_some_and(|d| d.defer_hazards.is_empty()));
    }

    #[test]
    fn names_one_failsafe_arm_and_refuses_an_ambiguous_status() {
        let src = "func:main = int32() {\n    exit 0i32;\n};\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (DivByZero) { // the word exit in here is a comment\n            exit 21i32;\n        },\n        (Unreachable, HeapOom) { exit 70i32; },\n        (HeapBadRequest) { exit 9i32; },\n        (WildLeak) { exit 9i32; },\n        (*) { exit 1i32; }\n    }\n    exit 1i32;\n};\n";
        assert_eq!(failsafe_arm_for_exit(src, 21).as_deref(), Some("DivByZero"));
        assert_eq!(
            failsafe_arm_for_exit(src, 70).as_deref(),
            Some("Unreachable, HeapOom")
        );
        // Two named arms, and also the status `main` itself exits with.
        assert_eq!(failsafe_arm_for_exit(src, 9), None);
        assert_eq!(failsafe_arm_for_exit(src, 0), None);
        // The wildcard and the fallthrough both use 1.
        assert_eq!(failsafe_arm_for_exit(src, 1), None);
        assert_eq!(failsafe_arm_for_exit(src, -1), None);
    }

    #[test]
    fn balanced_parens_in_exit_and_block_scoped_defer_hazards() -> ProtoResult<()> {
        // Parenthesized literal exit((22i32)) is parsed accurately, while a non-literal
        // exit expression in `main` conservatively hides failsafe attribution.
        let src = "func:main = int32() {\n    if (true) {\n        defer { close_tmp(); }\n        pass_ok();\n    }\n    int32:v = fallible() ?! E9;\n    exit (0i32);\n};\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (E9) { exit ((22i32)); },\n        (*) { exit 1i32; }\n    }\n};\n";
        assert_eq!(failsafe_arm_for_exit(src, 22).as_deref(), Some("E9"));
        let non_lit_main = src.replace("exit (0i32);", "exit (1i32 + 2i32);");
        assert_eq!(failsafe_arm_for_exit(&non_lit_main, 22), None);
        let dag = FailsafeGraphAnalyzer::with_source("file:///ws/a.npk", src)
            .compute_failsafe_dag(
                &NpkcAnalysisBundle {
                    clean_exit: true,
                    diagnostics: Vec::new(),
                    reach_arms: vec!["E9".to_owned()],
                    raw_escape_refs: String::new(),
                    smt_rows: Vec::new(),
                    emitted_ll_path: None,
                    files: Vec::new(),
                },
                None,
            )?;
        // Defer was inside the closed `if` block before the trap, so zero hazards.
        assert!(dag.defer_hazards.is_empty(), "{:?}", dag.defer_hazards);
        Ok(())
    }

    #[test]
    fn synthesize_failsafe_picks_distinct_unused_codes_and_scaffolds_when_absent() -> ProtoResult<()>
    {
        // Case 1: existing failsafe already uses 65 and 66 -> new arms pick unused distinct codes.
        let src = "func:main = int32() {\n    exit 0i32;\n};\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (E0) { exit 65i32; },\n        (E1) { exit 66i32; },\n        (*) { exit 1i32; }\n    }\n};\n";
        let analyzer = FailsafeGraphAnalyzer::with_source("file:///ws/m.npk", src);
        let dag = analyzer.compute_failsafe_dag(
            &NpkcAnalysisBundle {
                clean_exit: false,
                diagnostics: Vec::new(),
                reach_arms: vec!["E0".into(), "E1".into(), "E2".into(), "E3".into()],
                raw_escape_refs: String::new(),
                smt_rows: Vec::new(),
                emitted_ll_path: None,
                files: Vec::new(),
            },
            None,
        )?;
        let edits = analyzer.synthesize_failsafe_arms(&dag, 65)?;
        assert_eq!(edits.len(), 1);
        assert!(
            edits[0].new_text.contains("(E2) { exit 67i32; }"),
            "{edits:?}"
        );
        assert!(
            edits[0].new_text.contains("(E3) { exit 68i32; }"),
            "{edits:?}"
        );

        // Case 2: completely absent `func:failsafe` -> scaffolds a complete handler.
        let no_fs = "mod:solo;\nfunc:main = int32() {\n    exit 0i32;\n};\n";
        let a2 = FailsafeGraphAnalyzer::with_source("file:///ws/solo.npk", no_fs);
        let d2 = a2.compute_failsafe_dag(
            &NpkcAnalysisBundle {
                clean_exit: false,
                diagnostics: Vec::new(),
                reach_arms: vec!["Unreachable".into(), "DivByZero".into()],
                raw_escape_refs: String::new(),
                smt_rows: Vec::new(),
                emitted_ll_path: None,
                files: Vec::new(),
            },
            None,
        )?;
        let e2 = a2.synthesize_failsafe_arms(&d2, 65)?;
        assert_eq!(e2.len(), 1);
        assert!(e2[0].new_text.contains("func:failsafe = int32(Error:e)"));
        assert!(e2[0].new_text.contains("(Unreachable)"));
        assert!(e2[0].new_text.contains("(DivByZero)"));
        Ok(())
    }

    #[test]
    fn witness_paths_trace_intra_file_caller_to_callee_trap() -> ProtoResult<()> {
        let src = "mod:chain;\nfunc:leaf = int32() {\n    int32:v = bad() ?! ELeaf;\n    pass v;\n};\nfunc:main = int32() {\n    int32:r = leaf() ?! ETop;\n    exit r;\n};\nfunc:failsafe = int32(Error:e) {\n    pick (e) {\n        (ELeaf) { exit 65i32; },\n        (ETop) { exit 66i32; },\n        (*) { exit 1i32; }\n    }\n};\n";
        let dag = FailsafeGraphAnalyzer::with_source("file:///ws/chain.npk", src)
            .compute_failsafe_dag(
                &NpkcAnalysisBundle {
                    clean_exit: true,
                    diagnostics: Vec::new(),
                    reach_arms: vec!["ELeaf".into(), "ETop".into()],
                    raw_escape_refs: String::new(),
                    smt_rows: Vec::new(),
                    emitted_ll_path: None,
                    files: Vec::new(),
                },
                None,
            )?;
        let has_chain = dag.witness_paths.iter().any(|c| {
            c.error_id == "ELeaf"
                && c.hops.iter().any(|h| h.fn_name == "main")
                && c.hops.iter().any(|h| h.fn_name == "leaf")
        });
        assert!(
            has_chain,
            "expected main -> leaf witness chain: {:?}",
            dag.witness_paths
        );
        Ok(())
    }

    #[test]
    fn if_while_and_pick_headers_are_checked_like_statements() -> ProtoResult<()> {
        let src = concat!(
            "func:leaf = int32() {\n",
            "    int32:v = bad() ?! ELeaf;\n",
            "    pass v;\n",
            "};\n",
            "func:main = int32(int32:a, int32:b) {\n",
            "    defer { close_fd(); }\n",
            "    if (a / b > 0i32) {\n",
            "        exit 1i32;\n",
            "    } else if (b % a > 0i32) {\n",
            "        exit 6i32;\n",
            "    }\n",
            "    while (next() ?! E9 > 0i32) {\n",
            "        exit 2i32;\n",
            "    }\n",
            "    pick (a / b) {\n",
            "        (0i32) { exit 3i32; },\n",
            "        (*) { exit 4i32; }\n",
            "    }\n",
            "    if (leaf() > 0i32) {\n",
            "        exit 5i32;\n",
            "    }\n",
            "    exit 0i32;\n",
            "};\n",
        );
        let dag = FailsafeGraphAnalyzer::with_source("file:///ws/heads.npk", src)
            .compute_failsafe_dag(
                &NpkcAnalysisBundle {
                    clean_exit: true,
                    diagnostics: Vec::new(),
                    reach_arms: vec!["ELeaf".into(), "E9".into(), "DivByZero".into()],
                    raw_escape_refs: String::new(),
                    smt_rows: Vec::new(),
                    emitted_ll_path: None,
                    files: Vec::new(),
                },
                None,
            )?;
        // Each header that divides or traps runs after the defer.
        let mut trap_lines: Vec<u32> = dag.defer_hazards.iter().map(|h| h.trap_line).collect();
        trap_lines.sort_unstable();
        assert_eq!(trap_lines, vec![7, 9, 12, 15], "{:?}", dag.defer_hazards);
        let lines_for = |error_id: &str| -> BTreeSet<u32> {
            dag.witness_paths
                .iter()
                .filter(|c| c.error_id == error_id)
                .flat_map(|c| c.hops.iter())
                .filter(|h| h.fn_name == "main")
                .map(|h| h.line)
                .collect()
        };
        assert_eq!(lines_for("DivByZero"), BTreeSet::from([7, 9, 15]));
        assert_eq!(lines_for("E9"), BTreeSet::from([12]));
        // A call made in a condition is a hop of the witness chain.
        assert_eq!(lines_for("ELeaf"), BTreeSet::from([19]));
        Ok(())
    }
}
