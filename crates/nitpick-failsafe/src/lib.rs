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

/// Whether a statement divides or takes a remainder by something that could be
/// zero. Division by a nonzero integer or float literal (including negative or
/// balanced-base literals) cannot trap, and `/` inside a string or comment is
/// not a division.
fn has_risky_division(statement: &str) -> bool {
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
            SyntaxKind::IntLit => exits::int_literal_value(divisor.text).is_some_and(|v| v != 0),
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
                    | SyntaxKind::PlusPercent
                    | SyntaxKind::MinusPercent
                    | SyntaxKind::StarPercent
                    | SyntaxKind::Shl
                    | SyntaxKind::Shr
                    | SyntaxKind::Amp
                    | SyntaxKind::Pipe
                    | SyntaxKind::Caret
            )
        })
    })
}

fn has_trap_operator(statement: &str) -> bool {
    lex(statement).0.iter().any(|t| {
        matches!(
            t.kind,
            SyntaxKind::TrapUnwrap | SyntaxKind::TrapPanic | SyntaxKind::CoalesceTrap
        )
    })
}

/// Extracts error IDs referenced by explicit trap operators (`?!`, `??!`, `!!!`)
/// in a statement so they can be surfaced in witness chains.
fn trap_operator_error_ids(statement: &str) -> Vec<String> {
    let (tokens, _) = lex(statement);
    let code: Vec<_> = tokens.iter().filter(|t| !t.kind.is_trivia()).collect();
    let mut ids = Vec::new();
    let mut i = 0;
    while i < code.len() {
        match code[i].kind {
            SyntaxKind::TrapPanic => {
                ids.push("Unreachable".to_owned());
            }
            SyntaxKind::TrapUnwrap | SyntaxKind::CoalesceTrap => {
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
                } else if code[i].kind == SyntaxKind::CoalesceTrap {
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
    failsafe_span: FileSpan,
    covered: BTreeMap<String, Option<u8>>,
    wildcard_line: u32,
    pick_close_offset: Option<usize>,
    last_arm_end_offset: Option<usize>,
    last_arm_has_comma: bool,
    defer_hazards: Vec<DeferHazard>,
    witness_paths: Vec<WitnessChain>,
}

struct FnWalkState<'a> {
    fn_name: &'a str,
    uri: &'a str,
    lines: &'a LineIndex<'a>,
    defer_stack: Vec<u32>,
    defer_hazards: &'a mut Vec<DeferHazard>,
    direct_witnesses: Vec<(String, WitnessHop)>,
    call_sites: Vec<(String, u32, String)>,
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
            let trimmed = st.trim().to_owned();
            let ln = state.lines.line(usize::from(node.text_range().start()));
            let divides = has_risky_division(&st);
            let traps = has_trap_operator(&st);
            if divides || traps {
                if let Some(&dl) = state.defer_stack.last() {
                    if ln > dl {
                        state.defer_hazards.push(DeferHazard {
                            fn_name: state.fn_name.to_owned(),
                            uri: state.uri.to_owned(),
                            defer_line: dl,
                            trap_line: ln,
                            trap_expr: trimmed.clone(),
                            warning: "defer block is bypassed if this expression traps straight to `failsafe`".to_owned(),
                        });
                    }
                }
                if divides {
                    state.direct_witnesses.push((
                        "DivByZero".to_owned(),
                        WitnessHop {
                            fn_name: state.fn_name.to_owned(),
                            uri: state.uri.to_owned(),
                            line: ln,
                            expr: trimmed.clone(),
                            smt_discharged: None,
                        },
                    ));
                }
                if traps {
                    for err_id in trap_operator_error_ids(&st) {
                        state.direct_witnesses.push((
                            err_id,
                            WitnessHop {
                                fn_name: state.fn_name.to_owned(),
                                uri: state.uri.to_owned(),
                                line: ln,
                                expr: trimmed.clone(),
                                smt_discharged: None,
                            },
                        ));
                    }
                }
            }
            for callee in statement_callees(&st) {
                state.call_sites.push((callee, ln, trimmed.clone()));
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
        let mut failsafe_span = FileSpan {
            uri: self.source_uri.clone(),
            start_line: 1,
            end_line: 1,
        };
        let mut covered: BTreeMap<String, Option<u8>> = BTreeMap::new();
        let mut wildcard_line: u32 = 1;
        let mut pick_close_offset: Option<usize> = None;
        let mut last_arm_end_offset: Option<usize> = None;
        let mut last_arm_has_comma = false;
        let mut defer_hazards = Vec::new();
        let mut witness_paths = Vec::new();

        if self.source_text.is_empty() {
            return FailsafeInspection {
                has_failsafe,
                failsafe_span,
                covered,
                wildcard_line,
                pick_close_offset,
                last_arm_end_offset,
                last_arm_has_comma,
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
                for sub in node.descendants() {
                    if sub.kind() == SyntaxKind::PickStmt && pick_close_offset.is_none() {
                        let pick_end = usize::from(sub.text_range().end());
                        let pick_start = usize::from(sub.text_range().start());
                        if let Some(rel_brace) = self.source_text[pick_start..pick_end].rfind('}') {
                            pick_close_offset = Some(pick_start + rel_brace);
                        }
                    }
                    if sub.kind() == SyntaxKind::PickArm {
                        let arm_start = usize::from(sub.text_range().start());
                        let arm_text = sub.text().to_string();
                        let arm_line = lines.line(arm_start);
                        let arm = exits::read_arm(&arm_text, arm_line);
                        if arm.wildcard {
                            wildcard_line = arm_line;
                        } else {
                            let exit_code = arm.exit_statuses.first().copied();
                            for name in arm.names {
                                covered.insert(name, exit_code);
                            }
                        }
                        let trimmed_end = arm_text.trim_end();
                        last_arm_has_comma = trimmed_end.ends_with(',');
                        last_arm_end_offset = Some(arm_start + trimmed_end.len());
                    }
                }
            } else {
                let fn_name = declared.unwrap_or_else(|| "fn".to_owned());
                known_fns.insert(fn_name.clone());
                let mut walk = FnWalkState {
                    fn_name: &fn_name,
                    uri: &self.source_uri,
                    lines: &lines,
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
            failsafe_span,
            covered,
            wildcard_line,
            pick_close_offset,
            last_arm_end_offset,
            last_arm_has_comma,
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
            has_failsafe: _,
            failsafe_span,
            covered,
            wildcard_line: _,
            pick_close_offset: _,
            last_arm_end_offset: _,
            last_arm_has_comma: _,
            defer_hazards,
            mut witness_paths,
        } = self.inspect_failsafe_and_hazards();

        // Correlate witness hops with `bundle.smt_rows` by line number so the UI
        // can show whether the compiler already discharged an obligation.
        if !bundle.smt_rows.is_empty() {
            for chain in &mut witness_paths {
                for hop in &mut chain.hops {
                    let matching: Vec<_> = bundle
                        .smt_rows
                        .iter()
                        .filter(|row| row.site_line == hop.line)
                        .collect();
                    if !matching.is_empty() {
                        let all_checker_discharged =
                            matching.iter().all(|row| !row.encoded && !row.unencoded);
                        hop.smt_discharged = Some(all_checker_discharged);
                    }
                }
            }
        }
        if let Some(filter) = error_filter {
            witness_paths.retain(|w| w.error_id.contains(filter));
        }

        let mut required_set: BTreeSet<String> = bundle.reach_arms.iter().cloned().collect();
        for missing_diag in extract_missing_from_diagnostics(bundle) {
            required_set.insert(missing_diag);
        }

        // An early compiler error leaves no reachability information. Treating
        // this as an empty graph would make the editor report full coverage.
        if !bundle.clean_exit && required_set.is_empty() {
            return Err(NitpickProtoError::OracleExecFailed {
                detail: "The compiler stopped before reporting reachability. Fix the diagnostics and try again.".to_owned(),
            });
        }

        let mut required_arms = Vec::new();
        let mut missing_arms = Vec::new();

        for err_id in &required_set {
            if let Some(filter) = error_filter {
                if !err_id.contains(filter) {
                    continue;
                }
            }
            let short_name = err_id.rsplit('.').next().unwrap_or(err_id);
            let exit_code = covered
                .get(err_id)
                .or_else(|| covered.get(short_name))
                .copied()
                .flatten();
            let is_covered = covered.contains_key(err_id) || covered.contains_key(short_name);
            if !is_covered {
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
            defer_hazards,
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
        let mut used = ExitMap::read(&self.source_text).all_used_statuses();
        let mut next_code = |start: u8| -> u8 {
            let mut candidate = start.clamp(1, 254);
            for _ in 0..254 {
                if used.insert(candidate) {
                    return candidate;
                }
                candidate = if candidate >= 254 { 1 } else { candidate + 1 };
            }
            start
        };

        let mut assigned_arms: Vec<(&str, u8)> = Vec::with_capacity(dag.missing_arms.len());
        let mut seed = default_exit_code;
        for arm in &dag.missing_arms {
            let code = next_code(seed);
            assigned_arms.push((arm.as_str(), code));
            seed = if code >= 254 { 1 } else { code + 1 };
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
            block.push_str("        (*) { exit 255i32; }\n    }\n};\n");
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

        let snippet: String = assigned_arms
            .iter()
            .map(|(arm, code)| format!("        ({arm}) {{ exit {code}i32; }},\n"))
            .collect();

        if inspection.wildcard_line > 1 {
            return Ok(vec![TextEditHunk {
                range: LineColRange {
                    start_line: inspection.wildcard_line,
                    start_col: 1,
                    end_line: inspection.wildcard_line,
                    end_col: 1,
                },
                new_text: snippet,
            }]);
        }

        if let Some(close_off) = inspection.pick_close_offset {
            let lines = LineIndex::new(&self.source_text);
            if let (Some(arm_end), false) = (
                inspection.last_arm_end_offset,
                inspection.last_arm_has_comma,
            ) {
                let (sl, sc) = lines.line_col(arm_end);
                let (el, ec) = lines.line_col(close_off);
                let formatted = format!(",\n{snippet}    ");
                return Ok(vec![TextEditHunk {
                    range: LineColRange {
                        start_line: sl,
                        start_col: sc,
                        end_line: el,
                        end_col: ec,
                    },
                    new_text: formatted,
                }]);
            }
            let (cl, cc) = lines.line_col(close_off);
            let leading = if cc > 1 { "\n" } else { "" };
            let trailing = if cc > 1 { "    " } else { "" };
            return Ok(vec![TextEditHunk {
                range: LineColRange {
                    start_line: cl,
                    start_col: cc,
                    end_line: cl,
                    end_col: cc,
                },
                new_text: format!("{leading}{snippet}{trailing}"),
            }]);
        }

        let insert_line = dag.failsafe_span.end_line.saturating_sub(1).max(1);
        Ok(vec![TextEditHunk {
            range: LineColRange {
                start_line: insert_line,
                start_col: 1,
                end_line: insert_line,
                end_col: 1,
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
            reach_arms: vec!["E9".to_owned()],
            raw_escape_refs: String::new(),
            smt_rows: Vec::new(),
            emitted_ll_path: None,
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
    use nitpick_proto::domain::ShadowWorkspaceSnapshot;
    use nitpick_proto::ports::CompilerOraclePort;
    use std::fs;
    use std::path::Path;

    fn apply_line_insert(source: &str, hunk: &TextEditHunk) -> String {
        let mut lines: Vec<String> = source.lines().map(|l| format!("{l}\n")).collect();
        let idx = hunk.range.start_line.saturating_sub(1) as usize;
        lines.insert(idx.min(lines.len()), hunk.new_text.clone());
        lines.concat()
    }

    #[tokio::test]
    async fn synthesized_arm_makes_real_npkc_accept_reach_002_fixture() -> ProtoResult<()> {
        if discover_npkc(None).is_none() {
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

    #[test]
    fn detects_defer_hazard_with_trap() {
        let src = "func:run = int32() {\n    defer { close_fd(); }\n    int32:x = read_it() ?! E9;\n    pass x;\n};\n";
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
        assert!(!has_risky_division("int32:q = b / 0FFhexu8;"));
        assert!(has_risky_division("int32:q = b / 0hexu8;"));
        assert!(has_risky_division("int32:q = b / 0i32;"));
        assert!(!has_risky_division("int32:q = b / 10binu8;"));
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
}
