#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use nitpick_proto::domain::{
    CompilerDiagnostic, LimitWorkspaceReport, LineColRange, LosslessCstHandle, NpkcAnalysisBundle,
    RuleAnalysis,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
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

/// A constant a clause compares with, as a whole number: an integer, a
/// character (its code) or a truth value (0 or 1).
fn constant(raw: &str) -> Option<i128> {
    let text = raw.trim();
    match text {
        "false" => return Some(0),
        "true" => return Some(1),
        _ => {}
    }
    let Some(quoted) = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) else {
        return parse_nitpick_int(text);
    };
    let code = match quoted.strip_prefix('\\') {
        Some("n") => 10,
        Some("r") => 13,
        Some("t") => 9,
        Some("0") => 0,
        Some(escape) => match escape.strip_prefix('x') {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => match escape.strip_prefix("u{").and_then(|e| e.strip_suffix('}')) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => u32::from(escape.parse::<char>().ok()?),
            },
        },
        None => u32::from(quoted.parse::<char>().ok()?),
    };
    Some(i128::from(code))
}

/// A value of `target_type` as a program writes it: `5u16`, `'a'`, `true`.
fn written(value: i128, target_type: &str) -> String {
    match target_type.trim() {
        "bool" => (value != 0).to_string(),
        "char8" | "char16" | "char32" => match u8::try_from(value).map(char::from) {
            Ok('\0') => "'\\0'".to_owned(),
            Ok(c @ ('\'' | '\\')) => format!("'\\{c}'"),
            Ok(c) if c.is_ascii_graphic() || c == ' ' => format!("'{c}'"),
            _ => format!("'\\u{{{value:x}}}'"),
        },
        other => format!("{value}{}", type_literal_suffix(other)),
    }
}

/// A clause without its spaces and comments.
fn compact(clause: &str) -> String {
    code_tokens(clause).iter().map(|t| t.text).collect()
}

/// The conditions a clause joins with `&&`, each without the parentheses
/// around it: `($ >= 1i32) && $ < 9i32` is `$>=1i32` and `$<9i32`.
fn conjuncts(clause: &str) -> Vec<String> {
    fn split(mut tokens: &[LexToken<'_>], out: &mut Vec<String>) {
        // Where the text nests no deeper than the whole of it does.
        let outside = |tokens: &[LexToken<'_>]| -> Vec<usize> {
            let mut depth = 0i32;
            let mut at = Vec::new();
            for (i, t) in tokens.iter().enumerate() {
                match t.kind {
                    SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => depth += 1,
                    SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    at.push(i);
                }
            }
            at
        };
        while tokens.first().is_some_and(|t| t.kind == SyntaxKind::LParen)
            && outside(tokens).first() == Some(&(tokens.len() - 1))
        {
            tokens = &tokens[1..tokens.len() - 1];
        }
        let outer = outside(tokens);
        let is = |i: &usize, kind| tokens[*i].kind == kind;
        // `&&` binds tighter than `||`, so an `||` keeps the clause whole.
        if outer.iter().any(|i| is(i, SyntaxKind::PipePipe)) {
            out.push(tokens.iter().map(|t| t.text).collect());
            return;
        }
        let mut from = 0;
        for i in outer.iter().filter(|i| is(i, SyntaxKind::AmpAmp)) {
            split(&tokens[from..*i], out);
            from = i + 1;
        }
        if from > 0 {
            split(&tokens[from..], out);
        } else {
            out.push(tokens.iter().map(|t| t.text).collect());
        }
    }
    let mut out = Vec::new();
    split(&code_tokens(clause), &mut out);
    out
}

fn parse_nitpick_float(raw: &str) -> Option<f64> {
    let toks = code_tokens(raw);
    let (sign, lit) = match toks.as_slice() {
        [t] if t.kind == SyntaxKind::FloatLit => (1.0, t.text),
        [s, t] if s.kind == SyntaxKind::Minus && t.kind == SyntaxKind::FloatLit => (-1.0, t.text),
        [s, t] if s.kind == SyntaxKind::Plus && t.kind == SyntaxKind::FloatLit => (1.0, t.text),
        _ => return None,
    };
    let cleaned = lit.replace('_', "");
    let num_end = cleaned
        .find(|c: char| c.is_ascii_alphabetic() && c != 'e' && c != 'E')
        .unwrap_or(cleaned.len());
    cleaned[..num_end]
        .parse::<f64>()
        .ok()
        .map(|v| sign * v)
        .filter(|v| v.is_finite())
}

fn type_literal_suffix(target_type: &str) -> &'static str {
    match target_type.trim() {
        "int8" => "i8",
        "int16" => "i16",
        "int32" => "i32",
        "int64" => "i64",
        "int128" => "i128",
        "int256" => "i256",
        "int512" => "i512",
        "int1024" => "i1024",
        "int2048" => "i2048",
        "int4096" => "i4096",
        "uint8" => "u8",
        "uint16" => "u16",
        "uint32" => "u32",
        "uint64" => "u64",
        "uint128" => "u128",
        "uint256" => "u256",
        "uint512" => "u512",
        "uint1024" => "u1024",
        "uint2048" => "u2048",
        "uint4096" => "u4096",
        _ => "i32",
    }
}

/// The values a `Rules<T>` rule can hold, as far as an `i128` reaches:
/// `uint8` is [0, 255] and `int8` is [-128, 127]. A side a wider type
/// passes is left open, and so is an unknown type.
fn type_range(target_type: &str) -> IntInterval {
    let open = IntInterval {
        min: None,
        max: None,
    };
    let t = target_type.trim();
    let up_to = |max| IntInterval {
        min: Some(0),
        max: Some(max),
    };
    match t {
        "bool" => return up_to(1),
        "char8" => return up_to(0xFF),
        "char16" => return up_to(0xFFFF),
        "char32" => return up_to(0x10_FFFF),
        _ => {}
    }
    let (unsigned, bits) = match t.strip_prefix("uint") {
        Some(bits) => (true, bits),
        None => match t.strip_prefix("int") {
            Some(bits) => (false, bits),
            None => return open,
        },
    };
    let Ok(bits) = bits.parse::<u32>() else {
        return open;
    };
    if ![8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096].contains(&bits) {
        return open;
    }
    if unsigned {
        IntInterval {
            min: Some(0),
            max: (bits < 128).then(|| (1i128 << bits) - 1),
        }
    } else if bits < 128 {
        IntInterval {
            min: Some(-(1i128 << (bits - 1))),
            max: Some((1i128 << (bits - 1)) - 1),
        }
    } else if bits == 128 {
        IntInterval {
            min: Some(i128::MIN),
            max: Some(i128::MAX),
        }
    } else {
        open
    }
}

/// Whether the compiler works out a rule for the zero a field of this type
/// starts as. It refuses the rule on a field of any other type.
fn starts_as_a_known_zero(target_type: &str) -> bool {
    let t = target_type.trim();
    matches!(t, "bool" | "char8" | "char16" | "char32")
        || ["uint", "int"].iter().any(|family| {
            t.strip_prefix(family)
                .is_some_and(|bits| bits.parse::<u32>().is_ok())
        })
}

/// Whether every value of the type is a whole number. `tfp64`, `flt64`,
/// `frac32` and the like have values between them, and an unknown type may.
fn holds_whole_numbers(target_type: &str) -> bool {
    let t = target_type.trim();
    matches!(t, "trit" | "tryte" | "nit" | "nyte")
        || starts_as_a_known_zero(t)
        || ["uint", "int", "tbb"].iter().any(|family| {
            t.strip_prefix(family)
                .is_some_and(|bits| bits.parse::<u32>().is_ok())
        })
}

/// The rule a `limit<name>` clause pulls in, if this clause is one.
fn clause_limit_ref(clause: &str) -> Option<String> {
    let compact = compact(clause);
    compact
        .strip_prefix("limit<")?
        .strip_suffix('>')
        .map(str::to_owned)
}

/// Whether value `v` satisfies one clause. `None` when the clause is not a
/// form this evaluator understands — callers must not read that as a pass.
/// `limit<name>` clauses resolve through `clauses_of` with a visited set, so
/// a rule that (transitively) includes itself cannot loop forever. Each
/// rule's answer for `v` is kept in `memo`, so a rule pulled in by many
/// others is evaluated once rather than once per path to it.
fn eval_clause_value(
    clause: &str,
    v: i128,
    clauses_of: &BTreeMap<String, Vec<String>>,
    visiting: &mut BTreeSet<String>,
    memo: &mut BTreeMap<String, Option<bool>>,
) -> Option<bool> {
    let compact = compact(clause);
    let c = compact.as_str();
    if let Some(name) = c.strip_prefix("limit<").and_then(|s| s.strip_suffix('>')) {
        if let Some(&known) = memo.get(name) {
            return known;
        }
        if !visiting.insert(name.to_owned()) {
            return None;
        }
        // A rule's answer does not depend on the path that reached it: a
        // rule that meets one still being evaluated lies on a cycle, and
        // answers None from any path.
        let answer = eval_rule_clauses(name, v, clauses_of, visiting, memo);
        visiting.remove(name);
        memo.insert(name.to_owned(), answer);
        return answer;
    }
    if let Some(rest) = c.strip_prefix("$%") {
        let (k, r, negated) = if let Some((k, r)) = rest.split_once("==") {
            (k, r, false)
        } else if let Some((k, r)) = rest.split_once("!=") {
            (k, r, true)
        } else {
            return None;
        };
        let k = constant(k)?;
        let r = constant(r)?;
        if k == 0 {
            return None;
        }
        // Nitpick's `%` keeps the dividend's sign: `-7 % 2` is `-1`
        // (Operator Reference §1; confirmed by running a built program).
        let equal = v.checked_rem(k)? == r;
        return Some(equal != negated);
    }
    // `$.len` comparison clauses against vacant zero (length 0).
    if let Some(rest) = c.strip_prefix("$.len") {
        for op in [">=", "<=", "==", "!=", ">", "<"] {
            if let Some(rhs) = rest.strip_prefix(op) {
                let k = constant(rhs)?;
                return Some(match op {
                    ">=" => v >= k,
                    "<=" => v <= k,
                    "==" => v == k,
                    "!=" => v != k,
                    ">" => v > k,
                    _ => v < k,
                });
            }
        }
    }
    // Longest operators first, so `$>=` is not read as `$>`.
    for op in ["$>=", "$<=", "$==", "$!=", "$>", "$<"] {
        if let Some(rhs) = c.strip_prefix(op) {
            if let Some(k) = constant(rhs) {
                return Some(match op {
                    "$>=" => v >= k,
                    "$<=" => v <= k,
                    "$==" => v == k,
                    "$!=" => v != k,
                    "$>" => v > k,
                    _ => v < k,
                });
            }
            if let Some(kf) = parse_nitpick_float(rhs) {
                let vf = v as f64;
                return Some(match op {
                    "$>=" => vf >= kf,
                    "$<=" => vf <= kf,
                    "$==" => (vf - kf).abs() == 0.0,
                    "$!=" => (vf - kf).abs() > 0.0,
                    "$>" => vf > kf,
                    _ => vf < kf,
                });
            }
        }
    }
    // Reversed comparisons: `0i32 <= $`, `100i32 >= $`, `0.0f64 < $`.
    for op in [">=$", "<=$", "==$", "!=$", ">$", "<$"] {
        if let Some(lhs) = c.strip_suffix(op) {
            if let Some(k) = constant(lhs) {
                return Some(match op {
                    ">=$" => k >= v,
                    "<=$" => k <= v,
                    "==$" => k == v,
                    "!=$" => k != v,
                    ">$" => k > v,
                    _ => k < v,
                });
            }
            if let Some(kf) = parse_nitpick_float(lhs) {
                let vf = v as f64;
                return Some(match op {
                    ">=$" => kf >= vf,
                    "<=$" => kf <= vf,
                    "==$" => (kf - vf).abs() == 0.0,
                    "!=$" => (kf - vf).abs() > 0.0,
                    ">$" => kf > vf,
                    _ => kf < vf,
                });
            }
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
    let mut visiting = BTreeSet::from([rule.to_owned()]);
    eval_rule_clauses(rule, v, clauses_of, &mut visiting, &mut BTreeMap::new())
}

/// Whether `v` satisfies every clause of `rule`, with `rule` already in
/// `visiting`; `None` when the rule is unknown or a clause cannot be
/// evaluated.
fn eval_rule_clauses(
    rule: &str,
    v: i128,
    clauses_of: &BTreeMap<String, Vec<String>>,
    visiting: &mut BTreeSet<String>,
    memo: &mut BTreeMap<String, Option<bool>>,
) -> Option<bool> {
    let clauses = clauses_of.get(rule)?;
    let mut all = true;
    for clause in clauses {
        match eval_clause_value(clause, v, clauses_of, visiting, memo) {
            Some(true) => {}
            Some(false) => all = false,
            None => return None,
        }
    }
    Some(all)
}

/// Whether `clause` is a bound that [`eval_clauses_interval`] reads whole:
/// `$ >= k`, `$ > k`, `$ <= k`, `$ < k`, `$ == k` or one of these reversed.
fn is_interval_clause(clause: &str) -> bool {
    let compact = compact(clause);
    ["$>=", "$<=", "$==", "$>", "$<"].iter().any(|op| {
        compact
            .strip_prefix(op)
            .is_some_and(|k| constant(k).is_some())
    }) || ["<=$", ">=$", "==$", "<$", ">$"].iter().any(|op| {
        compact
            .strip_suffix(op)
            .is_some_and(|k| constant(k).is_some())
    })
}

pub fn eval_clauses_interval(clauses: &[String]) -> IntInterval {
    let mut lo: Option<i128> = None;
    let mut hi: Option<i128> = None;
    let mut set_lo = |v: i128| lo = Some(lo.map_or(v, |prev| prev.max(v)));
    let mut set_hi = |v: i128| hi = Some(hi.map_or(v, |prev| prev.min(v)));
    for clause in clauses {
        // Spacing is the author's: `$ >= 0i32` and `$>=0i32` mean the same.
        let compact = compact(clause);
        let c = compact.as_str();
        if let Some(rhs) = c.strip_prefix("$>=") {
            if let Some(v) = constant(rhs) {
                set_lo(v);
            }
        } else if let Some(rhs) = c.strip_prefix("$>") {
            if let Some(v) = constant(rhs) {
                set_lo(v.saturating_add(1));
            }
        } else if let Some(rhs) = c.strip_prefix("$<=") {
            if let Some(v) = constant(rhs) {
                set_hi(v);
            }
        } else if let Some(rhs) = c.strip_prefix("$<") {
            if let Some(v) = constant(rhs) {
                set_hi(v.saturating_sub(1));
            }
        } else if let Some(rhs) = c.strip_prefix("$==") {
            if let Some(v) = constant(rhs) {
                set_lo(v);
                set_hi(v);
            }
        } else if let Some(lhs) = c.strip_suffix("<=$") {
            if let Some(v) = constant(lhs) {
                set_lo(v);
            }
        } else if let Some(lhs) = c.strip_suffix("<$") {
            if let Some(v) = constant(lhs) {
                set_lo(v.saturating_add(1));
            }
        } else if let Some(lhs) = c.strip_suffix(">=$") {
            if let Some(v) = constant(lhs) {
                set_hi(v);
            }
        } else if let Some(lhs) = c.strip_suffix(">$") {
            if let Some(v) = constant(lhs) {
                set_hi(v.saturating_sub(1));
            }
        } else if let Some(lhs) = c.strip_suffix("==$") {
            if let Some(v) = constant(lhs) {
                set_lo(v);
                set_hi(v);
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
    /// As written.
    clauses: Vec<String>,
    /// The conditions of all clauses, one each.
    conditions: Vec<String>,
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
                let mut depth = 1usize;
                while j < toks.len() && depth > 0 {
                    match toks[j].kind {
                        SyntaxKind::LAngle => {
                            depth += 1;
                            ty.push_str(toks[j].text);
                        }
                        SyntaxKind::RAngle => {
                            depth -= 1;
                            if depth > 0 {
                                ty.push('>');
                            }
                        }
                        SyntaxKind::Shr => {
                            for _ in 0..2 {
                                if depth > 0 {
                                    depth -= 1;
                                    if depth > 0 {
                                        ty.push('>');
                                    }
                                }
                            }
                        }
                        _ => ty.push_str(toks[j].text),
                    }
                    j += 1;
                }
                if !ty.is_empty() {
                    target_type = ty;
                }
                // The name follows the `:` after the closing angle.
                let mut k = j;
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
            conditions: clauses.iter().flat_map(|c| conjuncts(c)).collect(),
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
            return eval_clauses_interval(&rule.conditions);
        }
        let mut interval = eval_clauses_interval(&rule.conditions);
        for clause in &rule.conditions {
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
        .map(|r| (r.name.clone(), r.conditions.clone()))
        .collect();
    let rules = raw
        .into_iter()
        .map(|rule| {
            let interval = intervals.get(&rule.name).copied().unwrap_or(IntInterval {
                min: None,
                max: None,
            });
            let includes_vacant_zero = if starts_as_a_known_zero(&rule.target_type) {
                eval_rule_value(&clauses_of, &rule.name, 0)
            } else {
                Some(false)
            };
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
    known_target_types: BTreeMap<String, String>,
}

impl LimitRuleAnalyzer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_source(source: &str) -> Self {
        let raw = parse_raw_rules(&parse_syntax_tree(source));
        let known_intervals = resolve_intervals(&raw);
        let mut known_clauses = BTreeMap::new();
        let mut known_target_types = BTreeMap::new();
        for r in raw {
            known_target_types.insert(r.name.clone(), r.target_type);
            known_clauses.insert(r.name, r.conditions);
        }
        Self {
            known_intervals,
            known_clauses,
            known_target_types,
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
                let ok = constant(lit)
                    .and_then(|v| eval_rule_value(&self.known_clauses, rule_name, v))
                    .unwrap_or(false);
                (lit.clone(), ok)
            })
            .collect()
    }

    /// Collects integers explicitly excluded by `$ != k` or `k != $` clauses in
    /// `rule` (and transitively referenced `limit<...>` rules).
    fn collect_excluded_points(
        &self,
        rule: &str,
        visited: &mut BTreeSet<String>,
        out: &mut Vec<i128>,
    ) {
        if !visited.insert(rule.to_owned()) {
            return;
        }
        let Some(clauses) = self.known_clauses.get(rule) else {
            return;
        };
        for clause in clauses {
            let compact = compact(clause);
            if let Some(other) = compact
                .strip_prefix("limit<")
                .and_then(|s| s.strip_suffix('>'))
            {
                self.collect_excluded_points(other, visited, out);
            } else if let Some(rhs) = compact.strip_prefix("$!=") {
                if let Some(k) = constant(rhs) {
                    out.push(k);
                }
            } else if let Some(lhs) = compact.strip_suffix("!=$") {
                if let Some(k) = constant(lhs) {
                    out.push(k);
                }
            }
        }
    }

    /// Whether `rule` is made of nothing but bounds, excluded points
    /// (`$ != k`) and rules that are so themselves. Such a rule holds every
    /// value of its hull except those points.
    fn only_bounds_and_points(&self, rule: &str, seen: &mut BTreeMap<String, bool>) -> bool {
        // A rule already looked at is not walked again. One still open here
        // pulls itself in and is never evaluated to an answer.
        if let Some(&only) = seen.get(rule) {
            return only;
        }
        seen.insert(rule.to_owned(), false);
        let only = self.known_clauses.get(rule).is_some_and(|clauses| {
            clauses.iter().all(|clause| {
                if let Some(other) = clause_limit_ref(clause) {
                    return self.only_bounds_and_points(&other, seen);
                }
                let compact = compact(clause);
                is_interval_clause(clause)
                    || compact
                        .strip_prefix("$!=")
                        .or_else(|| compact.strip_suffix("!=$"))
                        .is_some_and(|k| constant(k).is_some())
            })
        });
        seen.insert(rule.to_owned(), only);
        only
    }

    /// Synchronous rule/loop/limit analysis shared with `nitpick-lsp`.
    pub fn analyze_rules_sync(
        &self,
        cst: &LosslessCstHandle,
        _bundle: &NpkcAnalysisBundle,
    ) -> ProtoResult<LimitWorkspaceReport> {
        let source = &cst.lossless_text;
        let lines = LineIndex::new(source);
        let root = parse_syntax_tree(source);
        let (rules, _intervals) = extract_rules(&root);
        let excludes_zero: BTreeSet<&str> = rules
            .iter()
            .filter(|r| r.includes_vacant_zero == Some(false))
            .map(|r| r.rule_name.as_str())
            .collect();

        let mut vacant_zero_struct_violations = Vec::new();
        let mut struct_limit_fields: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut all_limit_fields: BTreeSet<String> = BTreeSet::new();
        let mut call_graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut fn_names: Vec<String> = Vec::new();
        let mut fn_nodes: Vec<(String, nitpick_syntax::SyntaxNode)> = Vec::new();

        for node in root.children() {
            if node.kind() == SyntaxKind::StructDecl {
                let base = u32::from(node.text_range().start());
                let st_text = node.text().to_string();
                let st_tokens = code_tokens(&st_text);
                // Extract declared struct name: `struct:Name`.
                let struct_name = st_tokens
                    .windows(3)
                    .find_map(|w| {
                        (w[0].text == "struct" && w[1].kind == SyntaxKind::Colon && is_name(&w[2]))
                            .then(|| w[2].text.to_owned())
                    })
                    .unwrap_or_default();
                if !struct_name.is_empty() {
                    struct_limit_fields.entry(struct_name.clone()).or_default();
                }

                let mut at = 0usize;
                while at < st_tokens.len() {
                    if st_tokens[at].text == "limit"
                        && st_tokens
                            .get(at + 1)
                            .is_some_and(|t| t.kind == SyntaxKind::LAngle)
                    {
                        // Parse rule name inside `limit<rule>` or `limit<mod.rule>`.
                        let mut j = at + 2;
                        let mut full_rule = String::new();
                        let mut valid_rule = false;
                        while let Some(t) = st_tokens.get(j) {
                            if t.kind == SyntaxKind::RAngle {
                                valid_rule = !full_rule.is_empty();
                                break;
                            }
                            if is_name(t) || t.kind == SyntaxKind::Dot {
                                full_rule.push_str(t.text);
                                j += 1;
                            } else {
                                break;
                            }
                        }
                        if valid_rule {
                            let field = st_tokens[j + 1..]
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
                            if let Some(field) = field {
                                all_limit_fields.insert(field.text.to_owned());
                                if !struct_name.is_empty() {
                                    struct_limit_fields
                                        .entry(struct_name.clone())
                                        .or_default()
                                        .insert(field.text.to_owned());
                                }
                                let short_rule = full_rule.rsplit('.').next().unwrap_or(&full_rule);
                                if excludes_zero.contains(full_rule.as_str())
                                    || excludes_zero.contains(short_rule)
                                {
                                    vacant_zero_struct_violations.push(CompilerDiagnostic {
                                        code: "NITPICK-TYPE-077".to_owned(),
                                        severity: "error".to_owned(),
                                        message: format!(
                                            "struct field rule `{full_rule}` excludes vacant zero (0)"
                                        ),
                                        rel_path: String::new(),
                                        range: span(
                                            &lines,
                                            base + st_tokens[at].start,
                                            base + field.end,
                                        ),
                                    });
                                }
                            }
                            at = j + 1;
                            continue;
                        }
                    }
                    at += 1;
                }
            } else if node.kind() == SyntaxKind::FuncDecl {
                let text = node.text().to_string();
                if let Some(name) = declared_func_name(&text) {
                    fn_names.push(name.clone());
                    fn_nodes.push((name, node));
                }
            }
        }

        let known: BTreeSet<&str> = fn_names.iter().map(String::as_str).collect();
        let mut address_taken_violations = Vec::new();
        for (caller, node) in &fn_nodes {
            let base = u32::from(node.text_range().start());
            let text = node.text().to_string();
            let ftoks = code_tokens(&text);
            let entry = call_graph.entry(caller.clone()).or_default();
            for callee in called_names(&ftoks) {
                if known.contains(callee) {
                    entry.insert(callee.to_owned());
                }
            }

            // Collect per-function typed bindings (`S->:s`, `S:s`) and `limit<...>` locals/params.
            let mut var_struct_type: BTreeMap<String, String> = BTreeMap::new();
            let mut limit_locals: BTreeSet<String> = BTreeSet::new();
            for i in 0..ftoks.len() {
                if ftoks[i].text == "limit"
                    && ftoks
                        .get(i + 1)
                        .is_some_and(|t| t.kind == SyntaxKind::LAngle)
                {
                    let mut j = i + 2;
                    let mut depth = 1usize;
                    while let Some(t) = ftoks.get(j) {
                        match t.kind {
                            SyntaxKind::LAngle => depth += 1,
                            SyntaxKind::RAngle => depth = depth.saturating_sub(1),
                            SyntaxKind::Shr => depth = depth.saturating_sub(2),
                            SyntaxKind::Semi | SyntaxKind::LBrace | SyntaxKind::RBrace => break,
                            _ => {}
                        }
                        j += 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    if let Some(var) = ftoks[j..]
                        .iter()
                        .take_while(|t| {
                            !matches!(
                                t.kind,
                                SyntaxKind::Semi
                                    | SyntaxKind::Comma
                                    | SyntaxKind::LParen
                                    | SyntaxKind::RParen
                                    | SyntaxKind::Eq
                                    | SyntaxKind::LBrace
                            )
                        })
                        .skip_while(|t| t.kind != SyntaxKind::Colon)
                        .nth(1)
                        .filter(|t| is_name(t))
                    {
                        limit_locals.insert(var.text.to_owned());
                    }
                }
                // Match `<StructName> [->] [?] : <var>` (for struct-isolated field checks).
                if is_name(&ftoks[i]) && struct_limit_fields.contains_key(ftoks[i].text) {
                    let mut k = i + 1;
                    while ftoks.get(k).is_some_and(|t| {
                        matches!(
                            t.kind,
                            SyntaxKind::FatPtr | SyntaxKind::Question | SyntaxKind::Star
                        )
                    }) {
                        k += 1;
                    }
                    if ftoks.get(k).is_some_and(|t| t.kind == SyntaxKind::Colon) {
                        let name_idx = if ftoks
                            .get(k + 1)
                            .is_some_and(|t| t.kind == SyntaxKind::DiscardOp)
                        {
                            k + 2
                        } else {
                            k + 1
                        };
                        if let Some(var) = ftoks.get(name_idx).filter(|t| is_name(t)) {
                            var_struct_type.insert(var.text.to_owned(), ftoks[i].text.to_owned());
                        }
                    }
                }
            }

            // Check `@`, `$$m`, `$$i` operands inside this function.
            for (i, tok) in ftoks.iter().enumerate() {
                if !matches!(
                    tok.kind,
                    SyntaxKind::BorrowMut | SyntaxKind::BorrowImm | SyntaxKind::At
                ) {
                    continue;
                }
                let mut depth = 0usize;
                let mut receiver_ident: Option<&str> = None;
                let mut saw_dot = false;
                let mut flagged = false;
                for (j, t) in ftoks.iter().enumerate().skip(i + 1) {
                    match t.kind {
                        SyntaxKind::LParen | SyntaxKind::LBracket => depth += 1,
                        SyntaxKind::RParen | SyntaxKind::RBracket if depth > 0 => depth -= 1,
                        SyntaxKind::Ident | SyntaxKind::Keyword => {
                            if receiver_ident.is_none() && !saw_dot {
                                receiver_ident = Some(t.text);
                                // Check direct address/borrow of a `limit<...>` local/param (D-251)
                                // unless followed by `.` (field access handled below).
                                let next_is_dot =
                                    ftoks.get(j + 1).is_some_and(|n| n.kind == SyntaxKind::Dot);
                                if !next_is_dot && limit_locals.contains(t.text) {
                                    address_taken_violations.push(CompilerDiagnostic {
                                        code: "NITPICK-TYPE-063".to_owned(),
                                        severity: "error".to_owned(),
                                        message: format!(
                                            "cannot take address/borrow of `limit`-guarded binding `{}`",
                                            t.text
                                        ),
                                        rel_path: String::new(),
                                        range: span(&lines, base + tok.start, base + t.end),
                                    });
                                    flagged = true;
                                    break;
                                }
                            }
                        }
                        SyntaxKind::DerefOp => {}
                        SyntaxKind::IntLit if depth > 0 => {}
                        SyntaxKind::Dot => {
                            saw_dot = true;
                            let field = ftoks.get(j + 1).filter(|f| is_name(f));
                            if let Some(field) = field {
                                let is_guarded =
                                    match receiver_ident.and_then(|r| var_struct_type.get(r)) {
                                        Some(st_name) => struct_limit_fields
                                            .get(st_name)
                                            .is_some_and(|fs| fs.contains(field.text)),
                                        None => all_limit_fields.contains(field.text),
                                    };
                                if is_guarded {
                                    address_taken_violations.push(CompilerDiagnostic {
                                        code: "NITPICK-TYPE-063".to_owned(),
                                        severity: "error".to_owned(),
                                        message: format!(
                                            "cannot take address/borrow of `limit`-guarded field `{}`",
                                            field.text
                                        ),
                                        rel_path: String::new(),
                                        range: span(&lines, base + tok.start, base + field.end),
                                    });
                                    flagged = true;
                                    break;
                                }
                            }
                        }
                        _ => break,
                    }
                }
                let _ = flagged;
            }
        }

        let tokens = code_tokens(source);
        let mut unbounded_or_missing_decreases = Vec::new();
        for (i, tok) in tokens.iter().enumerate() {
            // A loop header runs from the keyword to its body's `{`, over as
            // many lines as the author used. Allow statement boundaries,
            // labelled loops (`outer: while`), and attributed loops (`#[...] while`).
            let after_boundary = |at: usize| {
                at.checked_sub(1).is_none_or(|p| {
                    matches!(
                        tokens[p].kind,
                        SyntaxKind::Semi
                            | SyntaxKind::LBrace
                            | SyntaxKind::RBrace
                            | SyntaxKind::RBracket
                    )
                })
            };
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
}

#[async_trait]
impl LimitRulePort for LimitRuleAnalyzer {
    async fn analyze_rules(
        &self,
        cst: &LosslessCstHandle,
        bundle: &NpkcAnalysisBundle,
    ) -> ProtoResult<LimitWorkspaceReport> {
        self.analyze_rules_sync(cst, bundle)
    }

    async fn check_rule_subsumption(
        &self,
        sub_rule: &str,
        super_rule: &str,
    ) -> ProtoResult<Option<String>> {
        let Some(&sub) = self.known_intervals.get(sub_rule) else {
            return Err(NitpickProtoError::StorageOrIo {
                detail: format!("unknown rule: {sub_rule}"),
            });
        };
        let Some(&sup) = self.known_intervals.get(super_rule) else {
            return Err(NitpickProtoError::StorageOrIo {
                detail: format!("unknown rule: {super_rule}"),
            });
        };
        // Each rule holds only values of its type, so both hulls stop at
        // their type's range and a counterexample is always valid for sub.
        let open = IntInterval {
            min: None,
            max: None,
        };
        let sub_type = self
            .known_target_types
            .get(sub_rule)
            .map_or(open, |t| type_range(t));
        let sup_type = self
            .known_target_types
            .get(super_rule)
            .map_or(open, |t| type_range(t));
        let sub = sub.intersect(sub_type);
        let sup = sup.intersect(sup_type);
        let cannot_decide = |why: &str| NitpickProtoError::StorageOrIo {
            detail: format!("cannot decide whether {sub_rule} is subsumed by {super_rule}: {why}"),
        };
        // The hulls and the search below step through whole numbers. They
        // prove nothing for a type that has values between them.
        let whole = [sub_rule, super_rule].iter().all(|rule| {
            self.known_target_types
                .get(*rule)
                .is_some_and(|t| holds_whole_numbers(t))
        });
        let proven = || {
            if whole {
                Ok(None)
            } else {
                Err(cannot_decide(
                    "their type has values between the whole numbers",
                ))
            }
        };
        // Vacuously empty interval subsumes everything.
        if let (Some(lo), Some(hi)) = (sub.min, sub.max) {
            if lo > hi {
                return proven();
            }
        }
        let value_type = self
            .known_target_types
            .get(sub_rule)
            .or_else(|| self.known_target_types.get(super_rule))
            .map_or("int32", String::as_str);
        let shown = |value: i128| written(value, value_type);

        // A counterexample is only ever a value verified against both
        // rules. The interval hulls alone cannot name one: a clause of
        // `sub` (`$ != k`, `$ % m == r`) may exclude the hull witness, and
        // reporting it anyway would accuse `super_rule` with a value that
        // is not in `sub_rule` at all.
        //
        // `classify` answers Some(true) for such a verified counterexample,
        // Some(false) for a value that is not one, and None when a clause
        // could not be evaluated there: then the value proves nothing.
        let classify = |v: i128| -> Option<bool> {
            if !sub_type.contains(v) {
                return Some(false);
            }
            let in_super = if !sup_type.contains(v) {
                Some(false)
            } else {
                eval_rule_value(&self.known_clauses, super_rule, v)
            };
            if in_super == Some(true) {
                return Some(false);
            }
            match (eval_rule_value(&self.known_clauses, sub_rule, v), in_super) {
                (Some(false), _) => Some(false),
                (Some(true), Some(false)) => Some(true),
                _ => None,
            }
        };
        let mut candidates: Vec<i128> = vec![0, -1, 1];
        for bound in [sub.min, sub.max, sup.min, sup.max].into_iter().flatten() {
            candidates.push(bound);
            candidates.push(bound.saturating_sub(1));
            candidates.push(bound.saturating_add(1));
        }
        self.collect_excluded_points(super_rule, &mut BTreeSet::new(), &mut candidates);
        // Every value satisfying `sub_rule` lies in its interval hull, so a
        // hull narrow enough to search whole decides the question. A wider
        // or open hull is searched at its start, as before.
        let hull_decided = match (sub.min, sub.max) {
            (Some(lo), Some(hi)) if hi.checked_sub(lo).is_some_and(|n| n <= 100_000) => {
                candidates.extend(lo..=hi);
                true
            }
            _ => {
                let sweep_start = sub.min.unwrap_or(-32).max(-1000);
                let sweep_end = sub.max.map_or(sweep_start.saturating_add(64), |hi| {
                    hi.min(sweep_start.saturating_add(64))
                });
                candidates.extend(sweep_start..=sweep_end);
                false
            }
        };

        if let Err(cex) = sub.subsumed_by(sup) {
            // The hulls disagree. Confirm the hull witness itself, probe
            // nearby values, then the shared candidates. When the hull was
            // searched whole, finding nothing proves subsumption; when it
            // was not, the honest answer is that it cannot be decided.
            if classify(cex) == Some(true) {
                return Ok(Some(shown(cex)));
            }
            self.collect_excluded_points(sub_rule, &mut BTreeSet::new(), &mut candidates);
            for delta in 1..=32i128 {
                candidates.push(cex.saturating_sub(delta));
                candidates.push(cex.saturating_add(delta));
            }
            if !hull_decided {
                if let Some(lo) = sub.min {
                    candidates.extend(lo..=lo.saturating_add(8192));
                }
                if let Some(hi) = sub.max {
                    candidates.extend(hi.saturating_sub(8192)..=hi);
                }
                candidates.extend(cex.saturating_sub(8192)..=cex.saturating_add(8192));
            }
            let mut unknown = false;
            for v in candidates {
                match classify(v) {
                    Some(true) => return Ok(Some(shown(v))),
                    Some(false) => {}
                    None => unknown = true,
                }
            }
            if hull_decided && !unknown {
                return proven();
            }
            return Err(cannot_decide(if unknown {
                "a clause could not be evaluated"
            } else {
                "no verified counterexample in the searched values"
            }));
        }

        // The hulls nest. When `super_rule` is nothing but bounds, its
        // hull is exactly its set of values, and that proves subsumption.
        if self
            .known_clauses
            .get(super_rule)
            .is_some_and(|clauses| clauses.iter().all(|c| is_interval_clause(c)))
        {
            return proven();
        }
        // Otherwise its other clauses (`$ != k`, `$ % m == r`, transitive
        // `limit<...>`) are checked on the candidates. Finding no
        // counterexample proves subsumption only when every clause could be
        // evaluated and either the hull of `sub_rule` was searched whole or
        // `super_rule` leaves out nothing of its own hull but single points,
        // which are all among the candidates.
        let points_only = self.only_bounds_and_points(super_rule, &mut BTreeMap::new());
        let mut unknown = false;
        for v in candidates {
            match classify(v) {
                Some(true) => return Ok(Some(shown(v))),
                Some(false) => {}
                None => unknown = true,
            }
        }
        if (hull_decided || points_only) && !unknown {
            return proven();
        }
        Err(cannot_decide(if unknown {
            "a clause could not be evaluated"
        } else {
            "the values are too many to search and no counterexample was found"
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_proto::ports::SyntaxEnginePort;
    use nitpick_syntax::SyntaxEngine;
    use nitpick_testkit::load_golden_fixtures;

    fn empty_bundle() -> NpkcAnalysisBundle {
        NpkcAnalysisBundle::default()
    }

    /// Which rules a struct field may have was read off npkc, one program each.
    #[test]
    fn says_whether_a_field_may_start_as_zero_only_when_it_knows() -> ProtoResult<()> {
        let zero = |ty: &str, body: &str| -> ProtoResult<Option<bool>> {
            let src = format!("Rules<{ty}>:r = {{ {body} }};\n");
            let report = LimitRuleAnalyzer::from_source(&src)
                .analyze_rules_sync(&SyntaxEngine::new().parse_cst(&src), &empty_bundle())?;
            Ok(report.rules[0].includes_vacant_zero)
        };
        for (ty, body, answer) in [
            ("int32", "$ > 0i32", Some(false)),
            ("int32", "($ > 0i32)", Some(false)),
            ("int32", "($ >= 0i32), ($ <= 9i32)", Some(true)),
            ("int32", "$ <= 9i32 && ($ >= 0i32)", Some(true)),
            ("int32", "$ > 0i32 && $ < 9i32", Some(false)),
            ("char8", "$ >= 'a'", Some(false)),
            ("char8", "$ <= 'z'", Some(true)),
            ("char8", "$ != '\\0'", Some(false)),
            ("bool", "$ == true", Some(false)),
            // The compiler never accepts a field of these types.
            ("string", "$.len >= 0i64", Some(false)),
            ("flt64", "$ >= 0.0f64", Some(false)),
            ("trit", "$ >= 0", Some(false)),
            // Not read by this analyser, so not answered.
            ("int32", "$ == 0i32 || $ == 5i32", None),
            ("int32", "$ + 1i32 > 1i32", None),
        ] {
            assert_eq!(zero(ty, body)?, answer, "Rules<{ty}> {{ {body} }}");
        }
        // Only a known answer is reported as the compiler's error.
        let src = "Rules<int32>:r = { $ + 1i32 > 1i32 };\nRules<char8>:low = { $ >= 'a' };\nstruct:S = { limit<r> int32:v; limit<low> char8:c; };\n";
        let report = LimitRuleAnalyzer::from_source(src)
            .analyze_rules_sync(&SyntaxEngine::new().parse_cst(src), &empty_bundle())?;
        let lines: Vec<_> = report
            .vacant_zero_struct_violations
            .iter()
            .map(|d| d.message.as_str())
            .collect();
        assert_eq!(lines, ["struct field rule `low` excludes vacant zero (0)"]);
        Ok(())
    }

    #[tokio::test]
    async fn compares_rules_of_wide_types_and_characters() -> ProtoResult<()> {
        let src = "Rules<int128>:not_zero = { $ != 0i128 };\nRules<int128>:above = { $ > 0i128 };\nRules<char8>:lower = { $ >= 'a' && $ <= 'z' };\nRules<char8>:word = { ($ >= 'A'), $ <= 'z' };\nRules<char8>:any = { $ >= '\\0' };\n";
        let analyzer = LimitRuleAnalyzer::from_source(src);
        let compare =
            |sub: &'static str, sup: &'static str| analyzer.check_rule_subsumption(sub, sup);
        // The distance between the bounds of `int128` is not an `int128`.
        assert_eq!(
            compare("not_zero", "above").await?.as_deref(),
            Some("-1i128")
        );
        assert_eq!(compare("above", "not_zero").await?, None);
        assert_eq!(compare("lower", "word").await?, None);
        assert_eq!(compare("word", "lower").await?.as_deref(), Some("'`'"));
        assert_eq!(compare("lower", "any").await?, None);
        assert_eq!(compare("any", "lower").await?.as_deref(), Some("'`'"));
        let samples = ["'m'", "'M'", "109u8"].map(str::to_owned);
        let fits: Vec<bool> = analyzer
            .evaluate_samples("lower", &samples)
            .into_iter()
            .map(|(_, ok)| ok)
            .collect();
        assert_eq!(fits, [true, false, true]);
        Ok(())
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

    #[tokio::test]
    async fn d147_literals_reversed_ops_subsumption_and_isolated_type063() -> ProtoResult<()> {
        let src = r#"
Rules<int32>:r_tri = { $ >= 0Tt, $ <= 10tri };
Rules<int32>:r_non = { 0Bnon <= $, $ <= 2non };
Rules<int32>:r_eq0 = { $ == 0i32 };
Rules<uint16>:r_u16_sub = { $ >= 0u16, $ <= 10u16 };
Rules<uint16>:r_u16_sup = { $ >= 0u16, $ <= 10u16, $ != 5u16 };
struct:Guarded = { limit<r_eq0> int32:val; };
struct:Plain = { int32:val; };
func:main = int32() {
    Plain:p = Plain{ val: 1i32 };
    int32->:ok_ptr = @p.val;
    limit<r_eq0> int32:loc = 0i32;
    int32->:bad_ptr = @loc;
    outer: while (true) {
        break;
    }
    discard(ok_ptr);
    discard(bad_ptr);
    exit 0i32;
};
"#;
        let syntax = SyntaxEngine::new();
        let analyzer = LimitRuleAnalyzer::from_source(src);
        let rep = analyzer
            .analyze_rules(&syntax.parse_cst(src), &empty_bundle())
            .await?;
        let r_tri = rep.rules.iter().find(|r| r.rule_name == "r_tri");
        assert_eq!(r_tri.map(|r| r.interval_summary.as_str()), Some("[-1, 3]"));
        let r_non = rep.rules.iter().find(|r| r.rule_name == "r_non");
        assert_eq!(r_non.map(|r| r.interval_summary.as_str()), Some("[-2, 2]"));
        let r_eq0 = rep.rules.iter().find(|r| r.rule_name == "r_eq0");
        assert_eq!(r_eq0.and_then(|r| r.includes_vacant_zero), Some(true));

        // Subsumption catches `$ != 5u16` and formats with actual `u16` suffix.
        let cex = analyzer
            .check_rule_subsumption("r_u16_sub", "r_u16_sup")
            .await?;
        assert_eq!(cex.as_deref(), Some("5u16"));

        // Plain.val is NOT guarded, while `limit<r_eq0> int32:loc` IS guarded.
        assert_eq!(
            rep.address_taken_violations.len(),
            1,
            "{:?}",
            rep.address_taken_violations
        );
        assert!(rep.address_taken_violations[0].message.contains("loc"));

        // Labelled loop `outer: while (true)` without decreases/unbounded triggers TYPE-072.
        assert_eq!(rep.unbounded_or_missing_decreases.len(), 1);
        assert_eq!(
            rep.unbounded_or_missing_decreases[0].code,
            "NITPICK-TYPE-072"
        );
        Ok(())
    }
    #[tokio::test]
    async fn subsumption_is_never_claimed_without_proof() -> ProtoResult<()> {
        let check = |src: &str| {
            let analyzer = LimitRuleAnalyzer::from_source(src);
            async move { analyzer.check_rule_subsumption("r_sub", "r_sup").await }
        };
        // A clause the checker cannot evaluate proves nothing: 50 to 100
        // break `$ * 2i32 < 100i32`, so the answer is not SUBSUMED.
        let unevaluable = check("Rules<int32>:r_sub = { $ >= 0i32, $ <= 100i32 };\nRules<int32>:r_sup = { $ >= 0i32, $ <= 100i32, $ * 2i32 < 100i32 };\n").await;
        assert!(!matches!(unevaluable, Ok(None)), "{unevaluable:?}");
        // A hull too wide to search whole, against a rule with a point
        // clause: 250000 is in `sub` and not in `sup`.
        let sparse = check("Rules<int32>:r_sub = { $ >= 0i32, $ <= 1000000i32 };\nRules<int32>:r_sup = { $ >= 0i32, $ <= 1000000i32, $ % 500000i32 != 250000i32 };\n").await;
        assert!(
            sparse.is_err() || matches!(&sparse, Ok(Some(v)) if v == "250000i32"),
            "{sparse:?}"
        );
        // Interval rules still decide by their hulls, however wide.
        let wide = check("Rules<int32>:r_sub = { $ >= 0i32, $ <= 1000000i32 };\nRules<int32>:r_sup = { $ >= -5i32, $ <= 2000000i32 };\n").await;
        assert!(matches!(wide, Ok(None)), "{wide:?}");
        let narrowed = check("Rules<int32>:r_sub = { $ >= 0i32, $ <= 1000000i32, $ % 2i32 == 0i32 };\nRules<int32>:r_sup = { $ >= 0i32, $ <= 1000000i32 };\n").await;
        assert!(matches!(narrowed, Ok(None)), "{narrowed:?}");
        Ok(())
    }

    #[tokio::test]
    async fn subsumption_reports_only_verified_counterexamples() -> ProtoResult<()> {
        // `sub` is exactly {5}: it is subsumed by [0, 5], and the hull
        // witness 6 (excluded by `$ != 6i32`) must never be reported.
        let src = "Rules<int32>:r_sub = { $ >= 5i32, $ <= 6i32, $ != 6i32 };\nRules<int32>:r_sup = { $ >= 0i32, $ <= 5i32 };\n";
        let analyzer = LimitRuleAnalyzer::from_source(src);
        assert_eq!(
            analyzer.check_rule_subsumption("r_sub", "r_sup").await?,
            None
        );
        // The reported witness must satisfy `sub`: against [0, 5] the
        // multiples of 100 in [0, 1000] refute subsumption (the bound
        // 1000 is found first), never the hull witness 6, which `sub`
        // excludes (`6 % 100 != 0`).
        let src = "Rules<int32>:r_sub = { $ >= 0i32, $ <= 1000i32, $ % 100i32 == 0i32 };\nRules<int32>:r_sup = { $ >= 0i32, $ <= 5i32 };\n";
        let analyzer = LimitRuleAnalyzer::from_source(src);
        assert_eq!(
            analyzer
                .check_rule_subsumption("r_sub", "r_sup")
                .await?
                .as_deref(),
            Some("1000i32")
        );
        // A sparse witness far from every bound is found as well: 99991 is
        // the only multiple of 99991 in [5, 100000], and `super` excludes it.
        let src = "Rules<int32>:r_sub = { $ >= 5i32, $ <= 100000i32 };\nRules<int32>:r_sup = { $ >= 0i32, $ <= 100000i32, $ % 99991i32 != 0i32 };\n";
        let analyzer = LimitRuleAnalyzer::from_source(src);
        assert_eq!(
            analyzer
                .check_rule_subsumption("r_sub", "r_sup")
                .await?
                .as_deref(),
            Some("99991i32")
        );
        // An unknown rule is an error, never a fabricated counterexample.
        let missing = analyzer.check_rule_subsumption("r_missing", "r_sup").await;
        assert!(
            matches!(&missing, Err(e) if e.to_string().contains("r_missing")),
            "{missing:?}"
        );
        Ok(())
    }

    #[test]
    fn a_rule_pulled_in_twice_is_evaluated_once() {
        // Each rule pulls in the one before it twice, so a walk that
        // evaluates every reference again makes 2^40 visits to `r0`.
        let mut src = String::from("Rules<int32>:r0 = { $ >= 0i32, $ <= 1000i32, $ != 7i32 };\n");
        for i in 1..=40 {
            let prev = i - 1;
            src.push_str(&format!(
                "Rules<int32>:r{i} = {{ limit<r{prev}>, limit<r{prev}> }};\n"
            ));
        }
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let analyzer = LimitRuleAnalyzer::from_source(&src);
            let report = analyzer
                .analyze_rules_sync(&SyntaxEngine::new().parse_cst(&src), &empty_bundle())
                .map(|rep| rep.rules.len());
            let samples = analyzer.evaluate_samples("r40", &["5".to_owned(), "7".to_owned()]);
            let _ = done.send((report, samples));
        });
        let outcome = finished.recv_timeout(std::time::Duration::from_secs(20));
        assert!(
            outcome.is_ok(),
            "analysis of 41 chained rules did not finish in 20 s"
        );
        let Ok((report, samples)) = outcome else {
            return;
        };
        assert_eq!(report.ok(), Some(41));
        assert_eq!(
            samples,
            vec![("5".to_owned(), true), ("7".to_owned(), false)]
        );
    }

    #[tokio::test]
    async fn subsumption_counterexamples_stay_inside_the_rules_type() -> ProtoResult<()> {
        // A `uint8` holds no negative value, so `$ <= 100u8` is [0, 100]
        // and is subsumed by [0, 100]: `-1u8` is no counterexample.
        let src = "Rules<uint8>:r_sub = { $ <= 100u8 };\nRules<uint8>:r_sup = { $ >= 0u8, $ <= 100u8 };\n";
        let analyzer = LimitRuleAnalyzer::from_source(src);
        assert_eq!(
            analyzer.check_rule_subsumption("r_sub", "r_sup").await?,
            None
        );
        // An `int8` stops at 127, so `128i8` is no counterexample either.
        let src =
            "Rules<int8>:r_sub = { $ >= 0i8 };\nRules<int8>:r_sup = { $ >= 0i8, $ <= 127i8 };\n";
        let analyzer = LimitRuleAnalyzer::from_source(src);
        assert_eq!(
            analyzer.check_rule_subsumption("r_sub", "r_sup").await?,
            None
        );
        // A real counterexample is still found, inside the type.
        let src = "Rules<uint8>:r_sub = { $ <= 200u8 };\nRules<uint8>:r_sup = { $ >= 0u8, $ <= 100u8 };\n";
        let analyzer = LimitRuleAnalyzer::from_source(src);
        assert_eq!(
            analyzer
                .check_rule_subsumption("r_sub", "r_sup")
                .await?
                .as_deref(),
            Some("101u8")
        );
        Ok(())
    }

    /// The proofs count whole numbers, and a fraction can lie between two of
    /// them: 0.5 is above 0 and not at least 1.
    #[tokio::test]
    async fn subsumption_is_not_claimed_for_types_with_fractions() {
        for (ty, sub, sup) in [
            ("tfp64", "$ > 0tfp64", "$ >= 1tfp64"),
            ("tfp64", "$ > 0tfp64, $ < 1tfp64", "$ >= 5tfp64"),
            (
                "tfp64",
                "$ >= 0tfp64, $ <= 10tfp64",
                "$ >= 0tfp64, $ <= 10tfp64, $ != 0.5tfp64",
            ),
            (
                "flt64",
                "$ >= 0i32, $ <= 10i32",
                "$ >= 0i32, $ <= 10i32, $ != 0.5flt64",
            ),
            ("flt64", "$ > 0i32", "$ >= 1i32"),
        ] {
            let src =
                format!("Rules<{ty}>:r_sub = {{ {sub} }};\nRules<{ty}>:r_sup = {{ {sup} }};\n");
            let answer = LimitRuleAnalyzer::from_source(&src)
                .check_rule_subsumption("r_sub", "r_sup")
                .await;
            assert!(
                matches!(&answer, Err(e) if e.to_string().contains("cannot decide")),
                "{src}{answer:?}"
            );
        }
        // A value checked against both rules still refutes it.
        let src = "Rules<tfp64>:r_sub = { $ >= 0tfp64 };\nRules<tfp64>:r_sup = { $ >= 5tfp64 };\n";
        let answer = LimitRuleAnalyzer::from_source(src)
            .check_rule_subsumption("r_sub", "r_sup")
            .await;
        assert!(matches!(answer, Ok(Some(_))), "{answer:?}");
    }

    /// A rule made of bounds and excluded points is decided by its hull and
    /// those points, however many values there are.
    #[tokio::test]
    async fn bounds_and_excluded_points_are_decided_at_any_width() -> ProtoResult<()> {
        for (sub, sup, answer) in [
            ("$ != 0i32", "$ != 0i32", None),
            ("$ > 0i32", "$ != 0i32", None),
            ("$ >= 10i32", "$ >= 0i32, $ != 5i32", None),
            (
                "$ >= 0i32, $ <= 1000000i32, $ != 5i32",
                "$ >= 0i32, $ <= 1000000i32, 5i32 != $",
                None,
            ),
            ("$ >= 10i32", "limit<r_base>", None),
            ("$ >= 0i32", "$ >= 0i32, $ != 700000i32", Some("700000i32")),
            ("$ >= 0i32", "limit<r_base>", Some("5i32")),
        ] {
            let src = format!("Rules<int32>:r_base = {{ $ >= 0i32, $ != 5i32 }};\nRules<int32>:r_sub = {{ {sub} }};\nRules<int32>:r_sup = {{ {sup} }};\n");
            let got = LimitRuleAnalyzer::from_source(&src)
                .check_rule_subsumption("r_sub", "r_sup")
                .await?;
            assert_eq!(got.as_deref(), answer, "{src}");
        }
        // Each rule pulls in the one before it twice: walked every time, that
        // would be 2^40 visits.
        let mut src = String::from("Rules<int32>:r0 = { $ >= 0i32, $ != 5i32 };\n");
        for i in 1..=40 {
            let prev = i - 1;
            src.push_str(&format!(
                "Rules<int32>:r{i} = {{ limit<r{prev}>, limit<r{prev}> }};\n"
            ));
        }
        src.push_str("Rules<int32>:r_sub = { $ >= 10i32 };\n");
        let chained = LimitRuleAnalyzer::from_source(&src)
            .check_rule_subsumption("r_sub", "r40")
            .await?;
        assert_eq!(chained, None);
        // Another kind of clause, a rule that is not there and a rule that
        // pulls itself in still prove nothing.
        for sup in [
            "$ >= 0i32, $ % 500000i32 != 250000i32",
            "limit<r_missing>",
            "limit<r_sup>",
        ] {
            let src = format!("Rules<int32>:r_sub = {{ $ >= 0i32, $ <= 1000000i32 }};\nRules<int32>:r_sup = {{ {sup} }};\n");
            let got = LimitRuleAnalyzer::from_source(&src)
                .check_rule_subsumption("r_sub", "r_sup")
                .await;
            assert!(!matches!(got, Ok(None)), "{src}{got:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn float_parser_rejects_compound_and_disjunctive_clauses() {
        let int_src = "Rules<int32>:r_sub = { $ >= 5i32, $ <= 100i32 };\n\
            Rules<int32>:r_sup = { $ >= 5i32 && $ <= 10i32 || $ == mod.ZERO };\n";
        let got = LimitRuleAnalyzer::from_source(int_src)
            .check_rule_subsumption("r_sub", "r_sup")
            .await;
        assert!(
            !matches!(got, Ok(None)),
            "disjunctive clause with dot must not be proved subsumed: {got:?}"
        );

        let flt_src = "Rules<flt64>:r_sub = { $ >= 0.0f64, $ <= 5.0f64 };\n\
            Rules<flt64>:r_sup = { $ >= 10.0f64 || $ >= 0.0f64 };\n";
        let got = LimitRuleAnalyzer::from_source(flt_src)
            .check_rule_subsumption("r_sub", "r_sup")
            .await;
        assert!(
            !matches!(got, Ok(Some(_))),
            "disjunctive float clause must not produce false counterexample: {got:?}"
        );
    }

    #[tokio::test]
    async fn subsumption_respects_super_rule_target_type_bounds() -> ProtoResult<()> {
        let src = "Rules<int32>:r_sub = { $ >= -5i32, $ <= 5i32 };\n\
            Rules<uint8>:r_sup = { $ <= 10u8 };\n";
        let got = LimitRuleAnalyzer::from_source(src)
            .check_rule_subsumption("r_sub", "r_sup")
            .await?;
        assert!(
            got.is_some(),
            "negative int32 values are outside uint8 bounds: {got:?}"
        );

        let src2 = "Rules<int32>:r_sub = { $ >= 0i32, $ <= 1000i32 };\n\
            Rules<uint8>:r_sup = { $ >= 0u8, $ != 3u8 };\n";
        let got2 = LimitRuleAnalyzer::from_source(src2)
            .check_rule_subsumption("r_sub", "r_sup")
            .await?;
        assert!(got2.is_some(), "values > 255 are outside uint8: {got2:?}");
        Ok(())
    }

    #[test]
    fn rules_with_generic_target_types_and_limit_return_types() -> ProtoResult<()> {
        let src = "Rules<List<int32>>:non_empty = { $.len > 0i64 };\n\
            Rules<int32>:r_pos = { $ > 0i32 };\n\
            func:make = limit<r_pos> int32(int32:x) {\n\
                int32->:p = @x;\n\
                pass <-p;\n\
            };\n";
        let analyzer = LimitRuleAnalyzer::from_source(src);
        let report =
            analyzer.analyze_rules_sync(&SyntaxEngine::new().parse_cst(src), &empty_bundle())?;
        assert!(
            report
                .rules
                .iter()
                .any(|r| r.rule_name == "non_empty" && r.target_type == "List<int32>"),
            "missing generic target rule: {:?}",
            report.rules
        );
        assert!(
            report.address_taken_violations.is_empty(),
            "limit return type must not taint ordinary parameter x: {:?}",
            report.address_taken_violations
        );
        Ok(())
    }
}
