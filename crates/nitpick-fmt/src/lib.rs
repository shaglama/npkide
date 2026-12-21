#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

use nitpick_proto::domain::{
    FormatConfig, FormattedOutput, LineColRange, LosslessCstHandle, TextEditHunk,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::FormatterPort;
use nitpick_syntax::{lex, LexToken, SyntaxKind};

/// Wadler-Lindig document IR primitives (`O(n)` strictly-pretty layout).
#[derive(Debug, Clone)]
pub enum Doc {
    Text(String),
    HardLine,
    SoftLineOrSpace,
    Indent(usize, Vec<Doc>),
    Group(Vec<Doc>),
    Verbatim(String),
}

fn non_trivia_signature(source: &str) -> Vec<(SyntaxKind, &str)> {
    let (tokens, _) = lex(source);
    tokens
        .into_iter()
        .filter(|t| !t.kind.is_trivia())
        .map(|t| (t.kind, t.text))
        .collect()
}

pub fn verify_token_stream_equivalence(input: &str, output: &str) -> ProtoResult<usize> {
    let before = non_trivia_signature(input);
    let after = non_trivia_signature(output);
    let min_len = before.len().min(after.len());
    for i in 0..min_len {
        if before[i] != after[i] {
            return Err(NitpickProtoError::FormatTokenDrift {
                token_index: i,
                detail: format!(
                    "expected {:?} {:?}, found {:?} {:?}",
                    before[i].0, before[i].1, after[i].0, after[i].1
                ),
            });
        }
    }
    if before.len() != after.len() {
        return Err(NitpickProtoError::FormatTokenDrift {
            token_index: min_len,
            detail: format!(
                "token count changed from {} to {}",
                before.len(),
                after.len()
            ),
        });
    }
    Ok(before.len())
}

fn count_newlines(text: &str) -> usize {
    text.bytes().filter(|&b| b == b'\n').count()
}

fn is_binary_op_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Eq
            | SyntaxKind::EqEq
            | SyntaxKind::BangEq
            | SyntaxKind::LtEq
            | SyntaxKind::GtEq
            | SyntaxKind::AmpAmp
            | SyntaxKind::PipePipe
            | SyntaxKind::Shl
            | SyntaxKind::Shr
            | SyntaxKind::ShlEq
            | SyntaxKind::ShrEq
            | SyntaxKind::PlusEq
            | SyntaxKind::MinusEq
            | SyntaxKind::StarEq
            | SyntaxKind::SlashEq
            | SyntaxKind::PercentEq
            | SyntaxKind::AmpEq
            | SyntaxKind::PipeEq
            | SyntaxKind::CaretEq
            | SyntaxKind::TrapUnwrap
            | SyntaxKind::DefaultUnwrap
            | SyntaxKind::CastWide
            | SyntaxKind::CastUnchecked
            | SyntaxKind::Plus
            | SyntaxKind::Star
            | SyntaxKind::Slash
            | SyntaxKind::Percent
            | SyntaxKind::Pipe
            | SyntaxKind::Caret
    )
}

fn is_contract_kw(tok: &LexToken<'_>) -> bool {
    tok.kind == SyntaxKind::Keyword
        && matches!(
            tok.text,
            "requires" | "ensures" | "invariant" | "decreases" | "acquires"
        )
}

fn is_space_after_kw(text: &str) -> bool {
    matches!(
        text,
        "if" | "else"
            | "while"
            | "when"
            | "for"
            | "loop"
            | "pick"
            | "defer"
            | "pass"
            | "fail"
            | "relay"
            | "return"
            | "exit"
            | "drop"
            | "raw"
            | "pub"
            | "prot"
            | "hidden"
            | "async"
            | "fixed"
            | "wild"
            | "wildx"
            | "stack"
            | "arena"
            | "shared_arena"
            | "sealed"
            | "opaque"
            | "nodrop"
            | "pure"
            | "never"
            | "inline"
            | "noinline"
            | "use"
            | "requires"
            | "ensures"
            | "invariant"
            | "decreases"
            | "acquires"
            | "unbounded"
            | "where"
            | "with"
            | "as"
            | "in"
            | "is"
            | "on"
            | "derive"
            | "assoc"
            | "macro"
            | "comptime"
            | "const"
            | "give"
            | "gives"
            | "till"
            | "then"
            | "fall"
            | "atomic"
            | "joins"
    )
}

fn is_unary_context(prev: Option<&LexToken<'_>>) -> bool {
    match prev {
        None => true,
        Some(p) => matches!(
            p.kind,
            SyntaxKind::LParen
                | SyntaxKind::LBracket
                | SyntaxKind::LBrace
                | SyntaxKind::Comma
                | SyntaxKind::Semi
                | SyntaxKind::Colon
                | SyntaxKind::Eq
                | SyntaxKind::EqEq
                | SyntaxKind::BangEq
                | SyntaxKind::LAngle
                | SyntaxKind::RAngle
                | SyntaxKind::LtEq
                | SyntaxKind::GtEq
                | SyntaxKind::AmpAmp
                | SyntaxKind::PipePipe
                | SyntaxKind::Plus
                | SyntaxKind::Minus
                | SyntaxKind::Star
                | SyntaxKind::Slash
                | SyntaxKind::Percent
                | SyntaxKind::PlusEq
                | SyntaxKind::MinusEq
                | SyntaxKind::TrapUnwrap
                | SyntaxKind::DefaultUnwrap
                | SyntaxKind::CastWide
                | SyntaxKind::CastUnchecked
                | SyntaxKind::Keyword
        ),
    }
}

fn needs_space_between(
    prev: &LexToken<'_>,
    curr: &LexToken<'_>,
    prev_prev: Option<&LexToken<'_>>,
) -> bool {
    // Keep colon-bound declarations tight: `keyword:name` and `Type:param`
    if prev.kind == SyntaxKind::Colon || curr.kind == SyntaxKind::Colon {
        return false;
    }
    // Keep postfix fat pointer tight: `T->`, `T->?`
    if curr.kind == SyntaxKind::FatPtr || prev.kind == SyntaxKind::FatPtr {
        return false;
    }
    // Keep deref `<-x`, address `@x`, borrows `$$m x`, `$$i x`
    if prev.kind == SyntaxKind::DerefOp || prev.kind == SyntaxKind::At {
        return false;
    }
    if matches!(prev.kind, SyntaxKind::BorrowMut | SyntaxKind::BorrowImm) {
        return true;
    }
    // Keep underscore result ops tight: `_?call()`, `_!call()`, `_~v`, `_^call()`
    if matches!(
        prev.kind,
        SyntaxKind::DropOp | SyntaxKind::RawOp | SyntaxKind::DiscardOp | SyntaxKind::RelayOp
    ) {
        return false;
    }
    // Flush closing punctuation & delimiters
    if matches!(
        curr.kind,
        SyntaxKind::RParen
            | SyntaxKind::RBracket
            | SyntaxKind::Comma
            | SyntaxKind::Semi
            | SyntaxKind::Dot
            | SyntaxKind::DotDot
            | SyntaxKind::DotDotDot
    ) {
        return false;
    }
    if matches!(
        prev.kind,
        SyntaxKind::LParen
            | SyntaxKind::LBracket
            | SyntaxKind::Dot
            | SyntaxKind::DotDot
            | SyntaxKind::DotDotDot
            | SyntaxKind::Bang
            | SyntaxKind::Tilde
    ) {
        return false;
    }
    // Keep generic angle brackets tight around `Rules<int32>`, `Result<T>`, `limit<r>`
    if curr.kind == SyntaxKind::LAngle
        && matches!(prev.kind, SyntaxKind::Keyword | SyntaxKind::Ident)
        && matches!(
            prev.text,
            "Rules"
                | "Result"
                | "Optional"
                | "Handle"
                | "Mutex"
                | "RwLock"
                | "Guard"
                | "RGuard"
                | "Channel"
                | "Future"
                | "limit"
        )
    {
        return false;
    }
    if prev.kind == SyntaxKind::RAngle
        && (curr.kind == SyntaxKind::Colon
            || curr.kind == SyntaxKind::LBracket
            || curr.kind == SyntaxKind::LParen)
    {
        return false;
    }
    // Opening `{` gets a single space after headers unless preceded by `(` or `[`
    if curr.kind == SyntaxKind::LBrace {
        return !matches!(prev.kind, SyntaxKind::LParen | SyntaxKind::LBracket);
    }
    // Spaces after commas & semicolons
    if matches!(prev.kind, SyntaxKind::Comma | SyntaxKind::Semi) {
        return true;
    }
    // Keep `limit<r> Type:x` and `$$m Type:x` separated cleanly
    if prev.kind == SyntaxKind::RAngle
        && matches!(curr.kind, SyntaxKind::Keyword | SyntaxKind::Ident)
    {
        return true;
    }
    // Keep unary `-` tight in unary contexts
    if prev.kind == SyntaxKind::Minus && is_unary_context(prev_prev) {
        return false;
    }
    if curr.kind == SyntaxKind::Minus {
        return !is_unary_context(Some(prev));
    }
    // Keep `func(...)` and `discard(...)` tight
    if curr.kind == SyntaxKind::LParen {
        if prev.kind == SyntaxKind::Keyword && is_space_after_kw(prev.text) {
            return true;
        }
        return matches!(prev.kind, SyntaxKind::TrapPanic);
    }
    // Keep `arr[i]` tight
    if curr.kind == SyntaxKind::LBracket {
        return false;
    }
    // Space around `!!!`
    if curr.kind == SyntaxKind::TrapPanic || prev.kind == SyntaxKind::TrapPanic {
        return true;
    }
    // Space around binary operators
    if is_binary_op_kind(prev.kind) || is_binary_op_kind(curr.kind) {
        return true;
    }
    // Comparisons `<` and `>` inside expressions
    if matches!(prev.kind, SyntaxKind::LAngle | SyntaxKind::RAngle)
        || matches!(curr.kind, SyntaxKind::LAngle | SyntaxKind::RAngle)
    {
        if matches!(
            prev.text,
            "Rules" | "Result" | "Optional" | "Handle" | "Mutex" | "RwLock" | "limit"
        ) || curr.kind == SyntaxKind::RAngle
            || prev.kind == SyntaxKind::LAngle
        {
            return false;
        }
        return true;
    }
    // Keyword spacing
    if prev.kind == SyntaxKind::Keyword && is_space_after_kw(prev.text) {
        return true;
    }
    // Default: separate adjacent words/literals
    matches!(
        (prev.kind, curr.kind),
        (
            SyntaxKind::Ident
                | SyntaxKind::Keyword
                | SyntaxKind::IntLit
                | SyntaxKind::FloatLit
                | SyntaxKind::StringLit
                | SyntaxKind::TemplateString
                | SyntaxKind::CharLit
                | SyntaxKind::RBracket
                | SyntaxKind::RParen,
            SyntaxKind::Ident
                | SyntaxKind::Keyword
                | SyntaxKind::IntLit
                | SyntaxKind::FloatLit
                | SyntaxKind::StringLit
                | SyntaxKind::TemplateString
                | SyntaxKind::CharLit
        )
    )
}

fn format_internal(source: &str, cfg: &FormatConfig) -> String {
    if source.is_empty() {
        return String::new();
    }
    let indent_unit = " ".repeat(cfg.indent_spaces as usize);
    let max_width = cfg.max_width as usize;
    let (tokens, _) = lex(source);

    let mut out = String::with_capacity(source.len() + 64);
    let mut indent_level: usize = 0;
    let mut line_start = true;
    let mut pending_newlines: usize = 0;
    let mut current_col: usize = 0;
    let mut verbatim_off = false;

    let mut prev_non_trivia: Option<LexToken<'_>> = None;
    let mut prev_prev_non_trivia: Option<LexToken<'_>> = None;
    let mut last_was_line_comment = false;
    let mut seen_eq_in_fn_sig = false;

    let push_indent = |buf: &mut String, level: usize| {
        for _ in 0..level {
            buf.push_str(&indent_unit);
        }
    };

    for tok in &tokens {
        // Respect `// npkfmt: off` .. `// npkfmt: on` verbatim regions
        if tok.kind == SyntaxKind::LineComment {
            let directive = tok.text.trim();
            if directive == "// npkfmt: off" {
                if !out.is_empty() && !line_start {
                    out.push('\n');
                }
                out.push_str(tok.text);
                current_col = tok.text.len();
                line_start = false;
                pending_newlines = 0;
                last_was_line_comment = true;
                verbatim_off = true;
                continue;
            } else if directive == "// npkfmt: on" {
                out.push_str(tok.text);
                current_col = tok.text.len();
                line_start = false;
                pending_newlines = 0;
                last_was_line_comment = true;
                verbatim_off = false;
                continue;
            }
        }
        if verbatim_off {
            out.push_str(tok.text);
            if let Some(last_nl) = tok.text.rfind('\n') {
                current_col = tok.text.len() - last_nl - 1;
                line_start = current_col == 0;
            } else {
                current_col += tok.text.len();
                line_start = false;
            }
            if !tok.kind.is_trivia() {
                prev_prev_non_trivia = prev_non_trivia;
                prev_non_trivia = Some(*tok);
            }
            continue;
        }

        if tok.kind == SyntaxKind::Whitespace {
            let nl = count_newlines(tok.text);
            if nl > 0 {
                pending_newlines = pending_newlines.max(nl.min(2));
            }
            continue;
        }

        if tok.kind == SyntaxKind::LineComment {
            if pending_newlines > 0 || line_start {
                if !out.is_empty() {
                    let count = pending_newlines.max(1);
                    for _ in 0..count {
                        out.push('\n');
                    }
                }
                push_indent(&mut out, indent_level);
                current_col = indent_level * indent_unit.len();
                line_start = false;
                pending_newlines = 0;
            } else {
                out.push(' ');
                current_col += 1;
            }
            out.push_str(tok.text.trim_end());
            current_col += tok.text.trim_end().len();
            last_was_line_comment = true;
            continue;
        }

        if tok.kind == SyntaxKind::BlockComment {
            if pending_newlines > 0 || line_start {
                if !out.is_empty() {
                    let count = pending_newlines.max(1);
                    for _ in 0..count {
                        out.push('\n');
                    }
                }
                push_indent(&mut out, indent_level);
                current_col = indent_level * indent_unit.len();
                line_start = false;
                pending_newlines = 0;
            } else {
                out.push(' ');
                current_col += 1;
            }
            out.push_str(tok.text);
            current_col += tok.text.len();
            last_was_line_comment = false;
            continue;
        }

        // Handle closing brace before emitting newlines/indent
        if tok.kind == SyntaxKind::RBrace {
            indent_level = indent_level.saturating_sub(1);
            if !out.is_empty()
                && !line_start
                && (pending_newlines > 0
                    || last_was_line_comment
                    || prev_non_trivia.is_some_and(|p| p.kind != SyntaxKind::LBrace))
            {
                out.push('\n');
                line_start = true;
            }
            pending_newlines = 0;
            last_was_line_comment = false;
        }

        // Force newline after `//` line comment or stacked contract clauses on long signatures
        let force_contract_break = is_contract_kw(tok)
            && seen_eq_in_fn_sig
            && !line_start
            && current_col + tok.text.len() > max_width.saturating_sub(10);

        if last_was_line_comment || pending_newlines > 0 || force_contract_break {
            if !out.is_empty() && !line_start {
                let nl = if pending_newlines >= 2 { 2 } else { 1 };
                for _ in 0..nl {
                    out.push('\n');
                }
            }
            let extra_indent = usize::from(
                force_contract_break
                    || (is_contract_kw(tok) && pending_newlines > 0 && indent_level == 0),
            );
            push_indent(&mut out, indent_level + extra_indent);
            current_col = (indent_level + extra_indent) * indent_unit.len();
            line_start = false;
            pending_newlines = 0;
            last_was_line_comment = false;
        } else if line_start {
            push_indent(&mut out, indent_level);
            current_col = indent_level * indent_unit.len();
            line_start = false;
        } else if let Some(prev) = prev_non_trivia.as_ref() {
            if needs_space_between(prev, tok, prev_prev_non_trivia.as_ref()) {
                out.push(' ');
                current_col += 1;
            }
        }

        out.push_str(tok.text);
        current_col += tok.text.len();

        if tok.kind == SyntaxKind::Keyword && tok.text == "func" {
            seen_eq_in_fn_sig = true;
        } else if tok.kind == SyntaxKind::LBrace {
            indent_level += 1;
            seen_eq_in_fn_sig = false;
        }

        prev_prev_non_trivia = prev_non_trivia;
        prev_non_trivia = Some(*tok);
    }

    // Ensure single trailing newline
    let trimmed = out.trim_end_matches('\n');
    let mut final_out = trimmed.to_owned();
    final_out.push('\n');
    final_out
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NitpickFormatter {
    inject_drift: bool,
}

impl NitpickFormatter {
    pub fn new() -> Self {
        Self {
            inject_drift: false,
        }
    }

    /// Test/audit hook proving AT-08: token drift aborts formatting before buffer mutation.
    pub fn with_injected_drift() -> Self {
        Self { inject_drift: true }
    }

    pub fn format_source(&self, source: &str, cfg: &FormatConfig) -> ProtoResult<FormattedOutput> {
        let mut candidate = format_internal(source, cfg);
        if self.inject_drift {
            candidate = candidate.replacen('(', "", 1).replacen(')', "", 1);
        }
        let token_count = verify_token_stream_equivalence(source, &candidate)?;
        // Safety gate 2: idempotence check
        let second = format_internal(&candidate, cfg);
        if second != candidate {
            return Err(NitpickProtoError::FormatNonIdempotent);
        }
        Ok(FormattedOutput {
            changed: candidate != source,
            formatted_text: candidate,
            verified_token_count: token_count,
        })
    }
}

impl FormatterPort for NitpickFormatter {
    fn format_file(
        &self,
        cst: &LosslessCstHandle,
        cfg: &FormatConfig,
    ) -> ProtoResult<FormattedOutput> {
        self.format_source(&cst.lossless_text, cfg)
    }

    fn format_range(
        &self,
        cst: &LosslessCstHandle,
        range: LineColRange,
        cfg: &FormatConfig,
    ) -> ProtoResult<Vec<TextEditHunk>> {
        let full = self.format_source(&cst.lossless_text, cfg)?;
        if !full.changed {
            return Ok(Vec::new());
        }
        let orig_lines: Vec<&str> = cst.lossless_text.lines().collect();
        let new_lines: Vec<&str> = full.formatted_text.lines().collect();
        let start = range.start_line.saturating_sub(1) as usize;
        let end = (range.end_line as usize)
            .min(orig_lines.len())
            .min(new_lines.len());
        if start >= end {
            return Ok(Vec::new());
        }
        let replacement = new_lines[start..end].join("\n");
        let end_col = orig_lines
            .get(end.saturating_sub(1))
            .map_or(1, |l| u32::try_from(l.len() + 1).unwrap_or(1));
        Ok(vec![TextEditHunk {
            range: LineColRange {
                start_line: u32::try_from(start + 1).unwrap_or(1),
                start_col: 1,
                end_line: u32::try_from(end).unwrap_or(1),
                end_col,
            },
            new_text: replacement,
        }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_testkit::load_golden_fixtures;
    use std::time::Instant;

    fn default_cfg() -> FormatConfig {
        FormatConfig {
            format_on_save: true,
            max_width: 100,
            indent_spaces: 4,
        }
    }

    #[test]
    fn formats_all_25_golden_fixtures_idempotently_and_fast() -> ProtoResult<()> {
        let fmt = NitpickFormatter::new();
        let cfg = default_cfg();
        let fixtures = load_golden_fixtures()?;
        assert_eq!(fixtures.len(), 25);
        for f in &fixtures {
            let start = Instant::now();
            let out = fmt.format_source(&f.content, &cfg)?;
            assert!(
                start.elapsed().as_millis() < 30,
                "formatting {} took too long",
                f.name
            );
            let out2 = fmt.format_source(&out.formatted_text, &cfg)?;
            assert_eq!(out2.formatted_text, out.formatted_text);
            assert!(!out2.changed);
        }
        Ok(())
    }

    #[test]
    fn injected_token_drift_triggers_refusal() {
        let fmt = NitpickFormatter::with_injected_drift();
        let src = "func:main = int32() {\n    pass (read_byte(buf, pos) ?! EBadHdr) + 1i64;\n};\n";
        let res = fmt.format_source(src, &default_cfg());
        assert!(matches!(
            res,
            Err(NitpickProtoError::FormatTokenDrift { .. })
        ));
    }

    #[test]
    fn preserves_comments_and_npkfmt_off_region() -> ProtoResult<()> {
        let fmt = NitpickFormatter::new();
        let src = "mod:a;\n// keep me\n// npkfmt: off\nint32:x=1i32+2i32;\n// npkfmt: on\nint32:y=3i32+4i32;\n";
        let out = fmt.format_source(src, &default_cfg())?;
        assert!(out.formatted_text.contains("// keep me"));
        assert!(out.formatted_text.contains("int32:x=1i32+2i32;"));
        assert!(out.formatted_text.contains("int32:y = 3i32 + 4i32;"));
        Ok(())
    }

    #[test]
    fn preserves_precedence_parens_from_worked_example() -> ProtoResult<()> {
        let fmt = NitpickFormatter::new();
        let src = "pass (read_byte(buf,pos)?!EBadHdr)+1i64;\n";
        let out = fmt.format_source(src, &default_cfg())?;
        assert_eq!(
            out.formatted_text,
            "pass (read_byte(buf, pos) ?! EBadHdr) + 1i64;\n"
        );
        Ok(())
    }
}
