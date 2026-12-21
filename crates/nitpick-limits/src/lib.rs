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

pub fn parse_nitpick_int(raw: &str) -> Option<i128> {
    let s = raw.trim().replace('_', "");
    let stripped = s
        .strip_suffix("i4096")
        .or_else(|| s.strip_suffix("i2048"))
        .or_else(|| s.strip_suffix("i1024"))
        .or_else(|| s.strip_suffix("i512"))
        .or_else(|| s.strip_suffix("i256"))
        .or_else(|| s.strip_suffix("i128"))
        .or_else(|| s.strip_suffix("i64"))
        .or_else(|| s.strip_suffix("i32"))
        .or_else(|| s.strip_suffix("i16"))
        .or_else(|| s.strip_suffix("i8"))
        .or_else(|| s.strip_suffix("u64"))
        .or_else(|| s.strip_suffix("u32"))
        .or_else(|| s.strip_suffix("u16"))
        .or_else(|| s.strip_suffix("u8"))
        .unwrap_or(&s);
    stripped.parse::<i128>().ok()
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

fn extract_rules(
    root: &nitpick_syntax::SyntaxNode,
) -> (Vec<RuleAnalysis>, BTreeMap<String, IntInterval>) {
    let mut rules = Vec::new();
    let mut intervals = BTreeMap::new();

    for node in root.children() {
        if node.kind() != SyntaxKind::RulesDecl {
            continue;
        }
        let text = node.text().to_string();
        let target_type = text
            .find('<')
            .and_then(|s| {
                text[s + 1..]
                    .find('>')
                    .map(|e| text[s + 1..s + 1 + e].trim().to_owned())
            })
            .unwrap_or_else(|| "int32".to_owned());
        let rule_name = text
            .find(">:")
            .map(|p| {
                text[p + 2..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect::<String>()
            })
            .unwrap_or_else(|| "unknown".to_owned());
        let body = text
            .find('{')
            .and_then(|s| text.rfind('}').map(|e| &text[s + 1..e]))
            .unwrap_or("");
        let clauses: Vec<String> = body
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let interval = eval_clauses_interval(&clauses);
        let includes_vacant_zero = interval.contains(0);
        intervals.insert(rule_name.clone(), interval);
        rules.push(RuleAnalysis {
            rule_name,
            target_type,
            clauses,
            includes_vacant_zero,
            interval_summary: interval.format_summary(),
        });
    }
    (rules, intervals)
}

fn tarjan_sccs(graph: &BTreeMap<String, BTreeSet<String>>) -> Vec<Vec<String>> {
    struct State<'a> {
        graph: &'a BTreeMap<String, BTreeSet<String>>,
        index: usize,
        indices: BTreeMap<String, usize>,
        lowlink: BTreeMap<String, usize>,
        stack: Vec<String>,
        on_stack: BTreeSet<String>,
        sccs: Vec<Vec<String>>,
    }

    impl State<'_> {
        fn strongconnect(&mut self, v: &str) {
            self.indices.insert(v.to_owned(), self.index);
            self.lowlink.insert(v.to_owned(), self.index);
            self.index += 1;
            self.stack.push(v.to_owned());
            self.on_stack.insert(v.to_owned());

            if let Some(neighbors) = self.graph.get(v) {
                let list: Vec<String> = neighbors.iter().cloned().collect();
                for w in list {
                    if !self.indices.contains_key(&w) {
                        self.strongconnect(&w);
                        let lw = self.lowlink.get(&w).copied().unwrap_or(usize::MAX);
                        let lv = self.lowlink.get(v).copied().unwrap_or(usize::MAX);
                        self.lowlink.insert(v.to_owned(), lv.min(lw));
                    } else if self.on_stack.contains(&w) {
                        let iw = self.indices.get(&w).copied().unwrap_or(usize::MAX);
                        let lv = self.lowlink.get(v).copied().unwrap_or(usize::MAX);
                        self.lowlink.insert(v.to_owned(), lv.min(iw));
                    }
                }
            }

            if self.lowlink.get(v) == self.indices.get(v) {
                let mut scc = Vec::new();
                while let Some(w) = self.stack.pop() {
                    self.on_stack.remove(&w);
                    let done = w == v;
                    scc.push(w);
                    if done {
                        break;
                    }
                }
                let is_self_rec =
                    scc.len() == 1 && self.graph.get(&scc[0]).is_some_and(|n| n.contains(&scc[0]));
                if scc.len() > 1 || is_self_rec {
                    scc.sort();
                    self.sccs.push(scc);
                }
            }
        }
    }

    let mut st = State {
        graph,
        index: 0,
        indices: BTreeMap::new(),
        lowlink: BTreeMap::new(),
        stack: Vec::new(),
        on_stack: BTreeSet::new(),
        sccs: Vec::new(),
    };
    let nodes: Vec<String> = graph.keys().cloned().collect();
    for v in nodes {
        if !st.indices.contains_key(&v) {
            st.strongconnect(&v);
        }
    }
    st.sccs
}

#[derive(Debug, Default)]
pub struct LimitRuleAnalyzer {
    known_intervals: BTreeMap<String, IntInterval>,
}

impl LimitRuleAnalyzer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_source(source: &str) -> Self {
        let (_, known_intervals) = extract_rules(&parse_syntax_tree(source));
        Self { known_intervals }
    }

    pub fn evaluate_samples(&self, rule_name: &str, literals: &[String]) -> Vec<(String, bool)> {
        let interval = self
            .known_intervals
            .get(rule_name)
            .copied()
            .unwrap_or(IntInterval {
                min: None,
                max: None,
            });
        literals
            .iter()
            .map(|lit| {
                let ok = parse_nitpick_int(lit).is_some_and(|v| interval.contains(v));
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
        let (rules, intervals) = extract_rules(&root);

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
                    if intervals.get(rule_name).is_some_and(|iv| !iv.contains(0)) {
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
            let starts_statement = i.checked_sub(1).is_none_or(|p| {
                matches!(
                    tokens[p].kind,
                    SyntaxKind::Semi | SyntaxKind::LBrace | SyntaxKind::RBrace
                )
            });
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
            recursive_sccs: tarjan_sccs(&call_graph),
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
