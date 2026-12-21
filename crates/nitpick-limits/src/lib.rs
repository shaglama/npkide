#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use nitpick_proto::domain::{
    CompilerDiagnostic, LimitWorkspaceReport, LineColRange, LosslessCstHandle, NpkcAnalysisBundle,
    RuleAnalysis,
};
use nitpick_proto::error::ProtoResult;
use nitpick_proto::ports::LimitRulePort;
use nitpick_syntax::{declared_func_name, lex, parse_syntax_tree, LexToken, LineIndex, SyntaxKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntInterval {
    pub min: Option<i128>,
    pub max: Option<i128>,
}

impl IntInterval {
    pub fn contains(self, v: i128) -> bool {
        self.min.is_none_or(|lo| v >= lo) && self.max.is_none_or(|hi| v <= hi)
    }

    pub fn format_summary(self) -> String {
        let lo = self
            .min
            .map_or_else(|| "-inf".to_owned(), |v| v.to_string());
        let hi = self
            .max
            .map_or_else(|| "+inf".to_owned(), |v| v.to_string());
        format!("[{lo}, {hi}]")
    }

    pub fn intersect(self, other: Self) -> Self {
        let min = match (self.min, other.min) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let max = match (self.max, other.max) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        Self { min, max }
    }

    pub fn subsumed_by(self, sup: Self) -> Result<(), i128> {
        if let Some(sup_lo) = sup.min {
            match self.min {
                Some(lo) if lo >= sup_lo => {}
                _ => return Err(sup_lo.saturating_sub(1)),
            }
        }
        if let Some(sup_hi) = sup.max {
            match self.max {
                Some(hi) if hi <= sup_hi => {}
                _ => return Err(sup_hi.saturating_add(1)),
            }
        }
        Ok(())
    }
}

/// The value of an integer written in a rule: a literal as the compiler
/// reads it (`100`, `1_000i64`, `0FFhex`, `1T0t`), with an optional sign.
pub fn parse_nitpick_int(raw: &str) -> Option<i128> {
    let text = raw.trim();
    let (negative, literal) = match text.strip_prefix('-') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, text),
    };
    let value = i128::from(nitpick_syntax::int_literal(literal)?.value);
    Some(if negative { -value } else { value })
}

/// The rule a `limit<name>` clause pulls in, if this clause is one.
fn clause_limit_ref(clause: &str) -> Option<String> {
    let compact: String = clause.split_whitespace().collect();
    compact
        .strip_prefix("limit<")?
        .strip_suffix('>')
        .map(str::to_owned)
}

/// Whether value `v` satisfies one clause. `None` when the clause is not a
/// form this evaluator understands — callers must not read that as a pass.
/// `limit<name>` clauses resolve through `clauses_of` with a visited set, so
/// a rule that (transitively) includes itself cannot loop forever.
fn eval_clause_value(
    clause: &str,
    v: i128,
    clauses_of: &BTreeMap<String, Vec<String>>,
    visiting: &mut BTreeSet<String>,
) -> Option<bool> {
    let compact: String = clause.split_whitespace().collect();
    let c = compact.as_str();
    if let Some(name) = c.strip_prefix("limit<").and_then(|s| s.strip_suffix('>')) {
        if !visiting.insert(name.to_owned()) {
            return None;
        }
        let inner = clauses_of.get(name)?;
        let mut all = true;
        for sub in inner.clone() {
            match eval_clause_value(&sub, v, clauses_of, visiting) {
                Some(true) => {}
                Some(false) => all = false,
                None => {
                    visiting.remove(name);
                    return None;
                }
            }
        }
        visiting.remove(name);
        return Some(all);
    }
    if let Some(rest) = c.strip_prefix("$%") {
        let (k, r, negated) = if let Some((k, r)) = rest.split_once("==") {
            (k, r, false)
        } else if let Some((k, r)) = rest.split_once("!=") {
            (k, r, true)
        } else {
            return None;
        };
        let k = parse_nitpick_int(k)?;
        let r = parse_nitpick_int(r)?;
        if k == 0 {
            return None;
        }
        // Nitpick's `%` keeps the dividend's sign: `-7 % 2` is `-1`
        // (Operator Reference §1; confirmed by running a built program).
        let equal = v.checked_rem(k)? == r;
        return Some(equal != negated);
    }
    // Longest operators first, so `$>=` is not read as `$>`.
    for op in ["$>=", "$<=", "$==", "$!=", "$>", "$<"] {
        if let Some(rhs) = c.strip_prefix(op) {
            let k = parse_nitpick_int(rhs)?;
            return Some(match op {
                "$>=" => v >= k,
                "$<=" => v <= k,
                "$==" => v == k,
                "$!=" => v != k,
                "$>" => v > k,
                _ => v < k,
            });
        }
    }
    None
}

/// Whether `v` satisfies every clause of `rule`; `None` when the rule is
/// unknown or some clause cannot be evaluated.
fn eval_rule_value(
    clauses_of: &BTreeMap<String, Vec<String>>,
    rule: &str,
    v: i128,
) -> Option<bool> {
    let clauses = clauses_of.get(rule)?.clone();
    let mut visiting = BTreeSet::from([rule.to_owned()]);
    let mut all = true;
    for clause in &clauses {
        match eval_clause_value(clause, v, clauses_of, &mut visiting) {
            Some(true) => {}
            Some(false) => all = false,
            None => return None,
        }
    }
    Some(all)
}

pub fn eval_clauses_interval(clauses: &[String]) -> IntInterval {
    let mut lo: Option<i128> = None;
    let mut hi: Option<i128> = None;
    for clause in clauses {
        // Spacing is the author's: `$ >= 0i32` and `$>=0i32` mean the same.
        let compact: String = clause.split_whitespace().collect();
        let c = compact.as_str();
        if let Some(rhs) = c.strip_prefix("$>=") {
            if let Some(v) = parse_nitpick_int(rhs) {
                lo = Some(lo.map_or(v, |prev| prev.max(v)));
            }
        } else if let Some(rhs) = c.strip_prefix("$>") {
            if let Some(v) = parse_nitpick_int(rhs) {
                let bound = v.saturating_add(1);
                lo = Some(lo.map_or(bound, |prev| prev.max(bound)));
            }
        } else if let Some(rhs) = c.strip_prefix("$<=") {
            if let Some(v) = parse_nitpick_int(rhs) {
                hi = Some(hi.map_or(v, |prev| prev.min(v)));
            }
        } else if let Some(rhs) = c.strip_prefix("$<") {
            if let Some(v) = parse_nitpick_int(rhs) {
                let bound = v.saturating_sub(1);
                hi = Some(hi.map_or(bound, |prev| prev.min(bound)));
            }
        }
    }
    IntInterval { min: lo, max: hi }
}

fn code_tokens<'a>(text: &'a str) -> Vec<LexToken<'a>> {
    lex(text)
        .0
        .into_iter()
        .filter(|t| !t.kind.is_trivia())
        .collect()
}

fn is_name(tok: &LexToken<'_>) -> bool {
    matches!(tok.kind, SyntaxKind::Ident | SyntaxKind::Keyword)
}

fn span(lines: &LineIndex<'_>, start: u32, end: u32) -> LineColRange {
    let at = |offset: u32| lines.line_col(usize::try_from(offset).unwrap_or(usize::MAX));
    let (start_line, start_col) = at(start);
    let (end_line, end_col) = at(end);
    LineColRange {
        start_line,
        start_col,
        end_line,
        end_col,
    }
}

/// Names a function body calls as plain functions, `name(` or `name::<T>(`.
fn called_names<'a>(tokens: &[LexToken<'a>]) -> BTreeSet<&'a str> {
    let mut calls = BTreeSet::new();
    for (i, tok) in tokens.iter().enumerate() {
        if !is_name(tok)
            || i.checked_sub(1)
                .is_some_and(|p| tokens[p].kind == SyntaxKind::Dot)
        {
            continue;
        }
        let mut next = i + 1;
        // Skip explicit type arguments.
        if tokens
            .get(next)
            .is_some_and(|t| t.kind == SyntaxKind::Colon)
            && tokens
                .get(next + 1)
                .is_some_and(|t| t.kind == SyntaxKind::Colon)
            && tokens
                .get(next + 2)
                .is_some_and(|t| t.kind == SyntaxKind::LAngle)
        {
            let mut depth = 0usize;
            next += 2;
            while let Some(t) = tokens.get(next) {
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
        if tokens
            .get(next)
            .is_some_and(|t| t.kind == SyntaxKind::LParen)
        {
            calls.insert(tok.text);
        }
    }
    calls
}

/// One parsed `Rules<…>:name = { … }` declaration, before resolution.
#[derive(Debug)]
struct RawRule {
    name: String,
    target_type: String,
    clauses: Vec<String>,
}

fn parse_raw_rules(root: &nitpick_syntax::SyntaxNode) -> Vec<RawRule> {
    let mut raw = Vec::new();
    for node in root.children() {
        if node.kind() != SyntaxKind::RulesDecl {
            continue;
        }
        let text = node.text().to_string();
        let toks = code_tokens(&text);
        // Header by token, so `Rules<int32> : r_spaced` names the same rule
        // as `Rules<int32>:r_spaced`; searching raw text for `>:` missed it.
        let mut target_type = "int32".to_owned();
        let mut rule_name = None;
        let mut i = 0;
        while i < toks.len() {
            if toks[i].kind == SyntaxKind::LAngle && rule_name.is_none() {
                let mut ty = String::new();
                let mut j = i + 1;
                while j < toks.len() && toks[j].kind != SyntaxKind::RAngle {
                    ty.push_str(toks[j].text);
                    j += 1;
                }
                if !ty.is_empty() {
                    target_type = ty;
                }
                // The name follows the `:` after the closing angle.
                let mut k = j + 1;
                if toks.get(k).is_some_and(|t| t.kind == SyntaxKind::Colon) {
                    k += 1;
                    if let Some(n) = toks.get(k).filter(|t| is_name(t)) {
                        rule_name = Some(n.text.to_owned());
                    }
                }
                break;
            }
            i += 1;
        }
        let Some(rule_name) = rule_name else { continue };
        // Clauses are the comma-separated spans between the braces, cut at
        // top-level commas so a comma inside a clause cannot split it.
        let Some(open) = toks.iter().position(|t| t.kind == SyntaxKind::LBrace) else {
            continue;
        };
        let mut clauses = Vec::new();
        let mut depth = 0usize;
        let mut span_start = toks[open].end as usize;
        for tok in &toks[open + 1..] {
            match tok.kind {
                SyntaxKind::LBrace | SyntaxKind::LParen | SyntaxKind::LBracket => depth += 1,
                SyntaxKind::RBrace if depth == 0 => {
                    let piece = text[span_start..tok.start as usize].trim();
                    if !piece.is_empty() {
                        clauses.push(piece.to_owned());
                    }
                    break;
                }
                SyntaxKind::RBrace | SyntaxKind::RParen | SyntaxKind::RBracket => {
                    depth = depth.saturating_sub(1);
                }
                SyntaxKind::Comma if depth == 0 => {
                    let piece = text[span_start..tok.start as usize].trim();
                    if !piece.is_empty() {
                        clauses.push(piece.to_owned());
                    }
                    span_start = tok.end as usize;
                }
                _ => {}
            }
        }
        raw.push(RawRule {
            name: rule_name,
            target_type,
            clauses,
        });
    }
    raw
}

/// Resolves each rule's interval, intersecting the intervals of rules it
/// pulls in with `limit<…>` clauses. A reference cycle contributes no bounds
/// beyond the rule's own clauses instead of looping.
fn resolve_intervals(raw: &[RawRule]) -> BTreeMap<String, IntInterval> {
    fn resolve(
        name: &str,
        by_name: &BTreeMap<String, &RawRule>,
        memo: &mut BTreeMap<String, IntInterval>,
        visiting: &mut BTreeSet<String>,
    ) -> IntInterval {
        if let Some(iv) = memo.get(name) {
            return *iv;
        }
        let Some(rule) = by_name.get(name) else {
            return IntInterval {
                min: None,
                max: None,
            };
        };
        if !visiting.insert(name.to_owned()) {
            return eval_clauses_interval(&rule.clauses);
        }
        let mut interval = eval_clauses_interval(&rule.clauses);
        for clause in &rule.clauses {
            if let Some(other) = clause_limit_ref(clause) {
                let sub = resolve(&other, by_name, memo, visiting);
                interval = interval.intersect(sub);
            }
        }
        visiting.remove(name);
        memo.insert(name.to_owned(), interval);
        interval
    }
    let by_name: BTreeMap<String, &RawRule> = raw.iter().map(|r| (r.name.clone(), r)).collect();
    let mut memo = BTreeMap::new();
    for rule in raw {
        resolve(&rule.name, &by_name, &mut memo, &mut BTreeSet::new());
    }
    memo
}

fn extract_rules(
    root: &nitpick_syntax::SyntaxNode,
) -> (Vec<RuleAnalysis>, BTreeMap<String, IntInterval>) {
    let raw = parse_raw_rules(root);
    let intervals = resolve_intervals(&raw);
    let clauses_of: BTreeMap<String, Vec<String>> = raw
        .iter()
        .map(|r| (r.name.clone(), r.clauses.clone()))
        .collect();
    let rules = raw
        .into_iter()
        .map(|rule| {
            let interval = intervals.get(&rule.name).copied().unwrap_or(IntInterval {
                min: None,
                max: None,
            });
            // Clause-accurate when every clause can be evaluated (a parity
            // rule's interval alone would still answer for 0 correctly, but
            // a `$ != 0` rule's would not); the interval is the fallback.
            let includes_vacant_zero =
                eval_rule_value(&clauses_of, &rule.name, 0).unwrap_or_else(|| interval.contains(0));
            RuleAnalysis {
                rule_name: rule.name,
                target_type: rule.target_type,
                clauses: rule.clauses,
                includes_vacant_zero,
                interval_summary: interval.format_summary(),
            }
        })
        .collect();
    (rules, intervals)
}

/// Strongly connected components of the call graph that recurse (more than
/// one member, or a self-loop). Iterative Kosaraju: a generated file with a
/// very long call chain must not overflow the stack the way a recursive
/// Tarjan walk did.
fn recursive_sccs(graph: &BTreeMap<String, BTreeSet<String>>) -> Vec<Vec<String>> {
    // Pass 1: finishing order by iterative DFS.
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let mut finish: Vec<&str> = Vec::new();
    for root in graph.keys() {
        if !visited.insert(root.as_str()) {
            continue;
        }
        let mut stack: Vec<(&str, usize)> = vec![(root.as_str(), 0)];
        while let Some(&(v, next)) = stack.last() {
            let neighbors: Vec<&str> = graph
                .get(v)
                .map(|ns| ns.iter().map(String::as_str).collect())
                .unwrap_or_default();
            if next < neighbors.len() {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
                let w = neighbors[next];
                if visited.insert(w) {
                    stack.push((w, 0));
                }
            } else {
                finish.push(v);
                stack.pop();
            }
        }
    }
    // Reverse graph.
    let mut reversed: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (v, ns) in graph {
        reversed.entry(v.as_str()).or_default();
        for w in ns {
            reversed.entry(w.as_str()).or_default().push(v.as_str());
        }
    }
    // Pass 2: components in reverse finishing order.
    let mut assigned: BTreeSet<&str> = BTreeSet::new();
    let mut sccs = Vec::new();
    for root in finish.iter().rev().copied() {
        if !assigned.insert(root) {
            continue;
        }
        let mut component = vec![root.to_owned()];
        let mut stack = vec![root];
        while let Some(v) = stack.pop() {
            if let Some(ns) = reversed.get(v) {
                for &w in ns {
                    if assigned.insert(w) {
                        component.push(w.to_owned());
                        stack.push(w);
                    }
                }
            }
        }
        let is_self_rec = component.len() == 1
            && graph
                .get(&component[0])
                .is_some_and(|n| n.contains(&component[0]));
        if component.len() > 1 || is_self_rec {
            component.sort();
            sccs.push(component);
        }
    }
    sccs
}

#[derive(Debug, Default)]
pub struct LimitRuleAnalyzer {
    known_intervals: BTreeMap<String, IntInterval>,
    known_clauses: BTreeMap<String, Vec<String>>,
}

impl LimitRuleAnalyzer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_source(source: &str) -> Self {
        let raw = parse_raw_rules(&parse_syntax_tree(source));
        let known_intervals = resolve_intervals(&raw);
        let known_clauses = raw.into_iter().map(|r| (r.name, r.clauses)).collect();
        Self {
            known_intervals,
            known_clauses,
        }
    }

    /// Whether each literal satisfies *every* clause of the rule — parity
    /// and `limit<…>` clauses included, not just the interval hull. An
    /// unknown rule, an unparsable literal, or a clause this evaluator does
    /// not understand reports `false`: never a silent pass.
    pub fn evaluate_samples(&self, rule_name: &str, literals: &[String]) -> Vec<(String, bool)> {
        literals
            .iter()
            .map(|lit| {
                let ok = parse_nitpick_int(lit)
                    .and_then(|v| eval_rule_value(&self.known_clauses, rule_name, v))
                    .unwrap_or(false);
                (lit.clone(), ok)
            })
            .collect()
    }
}

#[async_trait]
impl LimitRulePort for LimitRuleAnalyzer {
    async fn analyze_rules(
        &self,
        cst: &LosslessCstHandle,
        _bundle: &NpkcAnalysisBundle,
    ) -> ProtoResult<LimitWorkspaceReport> {
        let source = &cst.lossless_text;
        let lines = LineIndex::new(source);
        let root = parse_syntax_tree(source);
        let (rules, _intervals) = extract_rules(&root);
        // Vacant-zero is clause-accurate, as computed for the rule list:
        // a `$ != 0i32` rule's interval hull contains 0 but the rule does not.
        let excludes_zero: BTreeSet<&str> = rules
            .iter()
            .filter(|r| !r.includes_vacant_zero)
            .map(|r| r.rule_name.as_str())
            .collect();

        let mut vacant_zero_struct_violations = Vec::new();
        let mut limit_fields: BTreeSet<String> = BTreeSet::new();
        let mut call_graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut fn_names: Vec<String> = Vec::new();
        let mut fn_texts: Vec<(String, String)> = Vec::new();

        for node in root.children() {
            if node.kind() == SyntaxKind::StructDecl {
                let base = u32::from(node.text_range().start());
                let st_text = node.text().to_string();
                // `limit<Rule> Type:field`, wherever the author broke the lines.
                let st_tokens = code_tokens(&st_text);
                for (at, w) in st_tokens.windows(4).enumerate() {
                    let is_limit = w[0].text == "limit"
                        && w[1].kind == SyntaxKind::LAngle
                        && is_name(&w[2])
                        && w[3].kind == SyntaxKind::RAngle;
                    if !is_limit {
                        continue;
                    }
                    // The field name follows the `:` that ends its type.
                    let field = st_tokens[at + 4..]
                        .iter()
                        .take_while(|t| {
                            !matches!(
                                t.kind,
                                SyntaxKind::Semi | SyntaxKind::Comma | SyntaxKind::RBrace
                            )
                        })
                        .skip_while(|t| t.kind != SyntaxKind::Colon)
                        .nth(1)
                        .filter(|t| is_name(t));
                    let Some(field) = field else {
                        continue;
                    };
                    let rule_name = w[2].text;
                    limit_fields.insert(field.text.to_owned());
                    if excludes_zero.contains(rule_name) {
                        vacant_zero_struct_violations.push(CompilerDiagnostic {
                            code: "NITPICK-TYPE-077".to_owned(),
                            severity: "error".to_owned(),
                            message: format!(
                                "struct field rule `{rule_name}` excludes vacant zero (0)"
                            ),
                            rel_path: String::new(),
                            range: span(&lines, base + w[0].start, base + field.end),
                        });
                    }
                }
            } else if node.kind() == SyntaxKind::FuncDecl {
                let text = node.text().to_string();
                if let Some(name) = declared_func_name(&text) {
                    fn_names.push(name.clone());
                    fn_texts.push((name, text));
                }
            }
        }

        // One pass over each body's tokens: a call is `name(`, so `refill(` is
        // not a call of `fill`, and a mention in a comment or string is none.
        let known: BTreeSet<&str> = fn_names.iter().map(String::as_str).collect();
        for (caller, text) in &fn_texts {
            let entry = call_graph.entry(caller.clone()).or_default();
            for callee in called_names(&code_tokens(text)) {
                if known.contains(callee) {
                    entry.insert(callee.to_owned());
                }
            }
        }

        let tokens = code_tokens(source);
        let mut address_taken_violations = Vec::new();
        let mut unbounded_or_missing_decreases = Vec::new();
        for (i, tok) in tokens.iter().enumerate() {
            // A borrow or address-of whose operand path reaches a `limit` field.
            if matches!(
                tok.kind,
                SyntaxKind::BorrowMut | SyntaxKind::BorrowImm | SyntaxKind::At
            ) {
                let mut depth = 0usize;
                for (j, t) in tokens.iter().enumerate().skip(i + 1) {
                    match t.kind {
                        SyntaxKind::LParen | SyntaxKind::LBracket => depth += 1,
                        SyntaxKind::RParen | SyntaxKind::RBracket if depth > 0 => depth -= 1,
                        SyntaxKind::Ident | SyntaxKind::Keyword | SyntaxKind::DerefOp => {}
                        SyntaxKind::IntLit if depth > 0 => {}
                        SyntaxKind::Dot => {
                            let field = tokens.get(j + 1).filter(|f| is_name(f));
                            if let Some(field) = field.filter(|f| limit_fields.contains(f.text)) {
                                address_taken_violations.push(CompilerDiagnostic {
                                    code: "NITPICK-TYPE-063".to_owned(),
                                    severity: "error".to_owned(),
                                    message: format!(
                                        "cannot take address/borrow of `limit`-guarded field `{}`",
                                        field.text
                                    ),
                                    rel_path: String::new(),
                                    range: span(&lines, tok.start, field.end),
                                });
                                break;
                            }
                        }
                        _ => break,
                    }
                }
            }
            // A loop header runs from the keyword to its body's `{`, over as
            // many lines as the author used.
            let after_boundary = |at: usize| {
                at.checked_sub(1).is_none_or(|p| {
                    matches!(
                        tokens[p].kind,
                        SyntaxKind::Semi | SyntaxKind::LBrace | SyntaxKind::RBrace
                    )
                })
            };
            // `outer: while (...)` is a loop too: a label and its colon may
            // stand between the statement's start and the keyword.
            let labelled = i >= 2
                && tokens[i - 1].kind == SyntaxKind::Colon
                && tokens[i - 2].kind == SyntaxKind::Ident
                && after_boundary(i - 2);
            let starts_statement = after_boundary(i) || labelled;
            let is_loop = tok.kind == SyntaxKind::Keyword
                && matches!(tok.text, "while" | "when")
                && starts_statement
                && tokens
                    .get(i + 1)
                    .is_some_and(|t| t.kind == SyntaxKind::LParen);
            if is_loop {
                let mut depth = 0usize;
                let mut bounded = false;
                let mut header_end = tok.end;
                for t in tokens.iter().skip(i + 1) {
                    match t.kind {
                        SyntaxKind::LParen | SyntaxKind::LBracket => depth += 1,
                        SyntaxKind::RParen | SyntaxKind::RBracket => {
                            depth = depth.saturating_sub(1);
                        }
                        SyntaxKind::LBrace | SyntaxKind::Semi if depth == 0 => break,
                        SyntaxKind::Keyword
                            if depth == 0 && matches!(t.text, "decreases" | "unbounded") =>
                        {
                            bounded = true;
                        }
                        _ => {}
                    }
                    header_end = t.end;
                }
                if !bounded {
                    unbounded_or_missing_decreases.push(CompilerDiagnostic {
                        code: "NITPICK-TYPE-072".to_owned(),
                        severity: "error".to_owned(),
                        message: "loop must declare `decreases <expr>` or `unbounded`".to_owned(),
                        rel_path: String::new(),
                        range: span(&lines, tok.start, header_end),
                    });
                }
            }
        }

        Ok(LimitWorkspaceReport {
            rules,
            vacant_zero_struct_violations,
            address_taken_violations,
            unbounded_or_missing_decreases,
            recursive_sccs: recursive_sccs(&call_graph),
        })
    }

    async fn check_rule_subsumption(
        &self,
        sub_rule: &str,
        super_rule: &str,
    ) -> ProtoResult<Option<String>> {
        let (Some(sub), Some(sup)) = (
            self.known_intervals.get(sub_rule),
            self.known_intervals.get(super_rule),
        ) else {
            return Ok(Some("unknown_rule".to_owned()));
        };
        match sub.subsumed_by(*sup) {
            Ok(()) => Ok(None),
            Err(cex) => Ok(Some(format!("{cex}i32"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_proto::ports::SyntaxEnginePort;
    use nitpick_syntax::SyntaxEngine;
    use nitpick_testkit::load_golden_fixtures;

    fn empty_bundle() -> NpkcAnalysisBundle {
        NpkcAnalysisBundle {
            clean_exit: true,
            diagnostics: Vec::new(),
            reach_arms: Vec::new(),
            raw_escape_refs: String::new(),
            smt_rows: Vec::new(),
            emitted_ll_path: None,
        }
    }

    #[tokio::test]
    async fn verifies_rules_subsumption_and_type_077_063_072() -> ProtoResult<()> {
        let syntax = SyntaxEngine::new();
        let fixtures = load_golden_fixtures()?;
        let find = |name: &str| {
            fixtures
                .iter()
                .find(|f| f.name == name)
                .map(|f| f.content.as_str())
                .unwrap_or("")
        };

        let pump = find("03_pump_ctrl.npk");
        let analyzer = LimitRuleAnalyzer::from_source(pump);
        let rep = analyzer
            .analyze_rules(&syntax.parse_cst(pump), &empty_bundle())
            .await?;
        assert_eq!(rep.rules.len(), 3);
        assert!(analyzer
            .check_rule_subsumption("r_cruise_pct", "r_duty_pct")
            .await?
            .is_none());
        assert!(analyzer
            .check_rule_subsumption("r_nonzero_div", "r_duty_pct")
            .await?
            .is_some());

        let f77 = find("20_err_type_077_vacant_zero.npk");
        let r77 = LimitRuleAnalyzer::from_source(f77)
            .analyze_rules(&syntax.parse_cst(f77), &empty_bundle())
            .await?;
        assert!(r77
            .vacant_zero_struct_violations
            .iter()
            .any(|d| d.code == "NITPICK-TYPE-077"));

        let f63 = find("21_err_type_063_addr_limit_field.npk");
        let r63 = LimitRuleAnalyzer::from_source(f63)
            .analyze_rules(&syntax.parse_cst(f63), &empty_bundle())
            .await?;
        assert!(r63
            .address_taken_violations
            .iter()
            .any(|d| d.code == "NITPICK-TYPE-063"));

        let f72 = find("23_err_type_072_missing_decreases.npk");
        let r72 = LimitRuleAnalyzer::from_source(f72)
            .analyze_rules(&syntax.parse_cst(f72), &empty_bundle())
            .await?;
        assert!(r72
            .unbounded_or_missing_decreases
            .iter()
            .any(|d| d.code == "NITPICK-TYPE-072"));
        Ok(())
    }

    #[tokio::test]
    async fn reads_loops_structs_and_calls_by_token() -> ProtoResult<()> {
        let syntax = SyntaxEngine::new();
        let report = |src: &'static str| async move {
            LimitRuleAnalyzer::from_source(src)
                .analyze_rules(&SyntaxEngine::new().parse_cst(src), &empty_bundle())
                .await
        };
        let _ = &syntax;

        // The `decreases` clause sits on the header's second line.
        let split_header = "func:f = NIL(int64:n) {\n    int64:i = 0i64;\n    while (i < n)\n        decreases n - i {\n        i = i + 1i64;\n    }\n    pass NIL;\n};\n";
        assert!(report(split_header)
            .await?
            .unbounded_or_missing_decreases
            .is_empty());
        let missing = "func:f = NIL(int64:n) {\n    int64:i = 0i64;\n    while (i < n) {\n        i = i + 1i64;\n    }\n    pass NIL;\n};\n";
        let found = report(missing).await?.unbounded_or_missing_decreases;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].range.start_line, 3);
        assert_eq!(found[0].range.start_col, 5);

        // `refill(` is not a call of `fill`; a name in a comment is no call.
        let no_cycle = "func:fill = NIL() { drop refill(); /* fill() */ pass NIL; };\nfunc:refill = NIL() { pass NIL; };\n";
        assert!(report(no_cycle).await?.recursive_sccs.is_empty());
        let direct = "func:down = int64(int64:n) { pass raw down::<int64>(n - 1i64); };\n";
        assert_eq!(
            report(direct).await?.recursive_sccs,
            vec![vec!["down".to_owned()]]
        );

        // A one-line struct, rule clauses without spaces, and a borrow of a
        // different field on the line that reads the guarded one.
        let one_line = "Rules<int32>:r_pos = { $>=1i32, $<=9i32 };\nstruct:S = { limit<r_pos> int32:duty; int32:other; };\nfunc:g = int32(S->:s) {\n    int32:a = s.duty; int32->:p = @s.other;\n    int32->:q = @(s.duty);\n    pass a;\n};\n";
        let rep = report(one_line).await?;
        assert_eq!(rep.rules[0].interval_summary, "[1, 9]");
        assert_eq!(rep.vacant_zero_struct_violations.len(), 1);
        assert_eq!(rep.vacant_zero_struct_violations[0].range.start_line, 2);
        assert_eq!(rep.address_taken_violations.len(), 1);
        assert_eq!(rep.address_taken_violations[0].range.start_line, 5);
        Ok(())
    }

    #[tokio::test]
    async fn limit_refs_intersect_and_all_clauses_are_evaluated() -> ProtoResult<()> {
        let src = "Rules<int32>:r_positive = { $ > 0i32 };\nRules<int32> : r_small = { limit<r_positive>, $ < 100i32 };\nRules<int32>:EvenIdx = { $ % 2i32 == 0i32 };\n";
        let analyzer = LimitRuleAnalyzer::from_source(src);
        let rep = analyzer
            .analyze_rules(&SyntaxEngine::new().parse_cst(src), &empty_bundle())
            .await?;
        let names: Vec<&str> = rep.rules.iter().map(|r| r.rule_name.as_str()).collect();
        assert_eq!(names, ["r_positive", "r_small", "EvenIdx"], "{rep:?}");
        // The `limit<r_positive>` clause contributes its lower bound.
        assert_eq!(rep.rules[1].interval_summary, "[1, 99]", "{rep:?}");
        let samples = |rule: &str, lits: &[&str]| -> Vec<bool> {
            analyzer
                .evaluate_samples(
                    rule,
                    &lits.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
                )
                .into_iter()
                .map(|(_, ok)| ok)
                .collect()
        };
        assert_eq!(
            samples("r_small", &["-5i32", "0i32", "50i32", "100i32"]),
            [false, false, true, false]
        );
        assert_eq!(samples("EvenIdx", &["3i32", "4i32"]), [false, true]);
        // A misspelled rule passes nothing.
        assert_eq!(samples("r_smal", &["1i32"]), [false]);
        Ok(())
    }

    #[tokio::test]
    async fn remainder_rules_keep_the_dividends_sign_and_read_every_base() -> ProtoResult<()> {
        // `-7 % 2` is `-1` in Nitpick, so an odd negative number does not
        // satisfy `$ % 2 == 1`, and does satisfy `$ % 2 == -1`.
        let src = "Rules<int32>:OddUp = { $ % 2i32 == 1i32 };\nRules<int32>:OddDown = { $ % 2i32 == -1i32 };\nRules<int32>:Byte = { $ >= 0i32, $ <= 0FFhex };\nRules<int32>:Tern = { $ >= 0TTt, $ <= 11t };\n";
        let analyzer = LimitRuleAnalyzer::from_source(src);
        let samples = |rule: &str, lits: &[&str]| -> Vec<bool> {
            analyzer
                .evaluate_samples(
                    rule,
                    &lits.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
                )
                .into_iter()
                .map(|(_, ok)| ok)
                .collect()
        };
        assert_eq!(
            samples("OddUp", &["7i32", "-7i32", "4i32"]),
            [true, false, false]
        );
        assert_eq!(
            samples("OddDown", &["7i32", "-7i32", "-4i32"]),
            [false, true, false]
        );
        // Bounds written in another base are read as the compiler reads them.
        assert_eq!(
            samples("Byte", &["0FFhex", "100hex", "255", "256", "-1"]),
            [true, false, true, false, false]
        );
        assert_eq!(
            samples("Tern", &["0TTt", "11t", "-5", "5", "0"]),
            [true, true, false, false, true]
        );
        let rep = analyzer
            .analyze_rules(&SyntaxEngine::new().parse_cst(src), &empty_bundle())
            .await?;
        let summary = |name: &str| {
            rep.rules
                .iter()
                .find(|r| r.rule_name == name)
                .map(|r| r.interval_summary.clone())
        };
        assert_eq!(summary("Byte").as_deref(), Some("[0, 255]"));
        assert_eq!(summary("Tern").as_deref(), Some("[-4, 4]"));
        // Text that is not one literal is not a number.
        for not_a_number in ["", "x", "1 + 1", "--1", "0x10", "9223372036854775808"] {
            assert_eq!(parse_nitpick_int(not_a_number), None, "{not_a_number}");
        }
        assert_eq!(parse_nitpick_int(" -1_000i64 "), Some(-1000));
        Ok(())
    }

    #[tokio::test]
    async fn a_labelled_loop_without_a_bound_is_flagged_like_any_other() -> ProtoResult<()> {
        let src = "func:run = int32(int32:start) {\n    int32:n = start;\n    outer: while (n > 0i32) {\n        n -= 1i32;\n    }\n    inner: when (n > 0i32) unbounded { n = 0i32; }\n    bounded: while (n > 0i32) decreases n { n -= 1i32; }\n    is (n > 0i32) : 1i32 : 2i32;\n    pass n;\n};\n";
        let rep = LimitRuleAnalyzer::new()
            .analyze_rules(&SyntaxEngine::new().parse_cst(src), &empty_bundle())
            .await?;
        let lines: Vec<u32> = rep
            .unbounded_or_missing_decreases
            .iter()
            .map(|d| d.range.start_line)
            .collect();
        // Only the first loop: the other two say why they end.
        assert_eq!(lines, [3], "{:?}", rep.unbounded_or_missing_decreases);
        Ok(())
    }

    #[tokio::test]
    async fn long_call_chains_do_not_overflow() -> ProtoResult<()> {
        let mut src = String::new();
        for i in 0..3_000 {
            src.push_str(&format!(
                "func:f{i} = int32(int32:n) {{ pass f{}(n); }};\n",
                i + 1
            ));
        }
        src.push_str("func:f3000 = int32(int32:n) { pass n; };\n");
        let rep = LimitRuleAnalyzer::from_source(&src)
            .analyze_rules(&SyntaxEngine::new().parse_cst(&src), &empty_bundle())
            .await?;
        assert!(rep.recursive_sccs.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn detects_recursive_tarjan_scc() -> ProtoResult<()> {
        let src = "func:even = bool(int32:n) { pass odd(n - 1i32); };\nfunc:odd = bool(int32:n) { pass even(n - 1i32); };\n";
        let syntax = SyntaxEngine::new();
        let rep = LimitRuleAnalyzer::from_source(src)
            .analyze_rules(&syntax.parse_cst(src), &empty_bundle())
            .await?;
        assert_eq!(
            rep.recursive_sccs,
            vec![vec!["even".to_owned(), "odd".to_owned()]]
        );
        Ok(())
    }
}
