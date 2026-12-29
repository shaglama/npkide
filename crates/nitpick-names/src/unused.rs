//! Calls whose result is left over. The compiler refuses such a statement with
//! NITPICK-TYPE-039, and how it is written instead depends on the function:
//! whether it can fail, and whether it returns a value.

use std::path::Path;

use nitpick_proto::domain::{CodeFix, LineColRange, TextEditHunk};
use nitpick_syntax::{LineIndex, SyntaxKind};

use crate::editor::{one_line, Editor};
use crate::file::{Decl, DeclKind, FileNames, ScopeKind, Span};
use crate::project::{callee, enclosing_function, opening, Project, Target};
use crate::types::Type;

/// What to write in front of a call and behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Way {
    does: &'static str,
    before: &'static str,
    behind: &'static str,
}

const DROP: Way = Way {
    does: "Call it for its effect",
    before: "drop ",
    behind: "",
};
const DISCARD: Way = Way {
    does: "Throw its value away",
    before: "discard(raw ",
    behind: ")",
};
/// A built-in function that cannot fail returns its value and no `Result`.
const DISCARD_VALUE: Way = Way {
    does: "Throw its value away",
    before: "discard(",
    behind: ")",
};
const RELAY: Way = Way {
    does: "Hand its error on",
    before: "relay ",
    behind: "",
};
const RELAY_AND_DISCARD: Way = Way {
    does: "Hand its error on and throw its value away",
    before: "discard(relay ",
    behind: ")",
};
const GO_ON: Way = Way {
    does: "Go on after an error",
    before: "",
    behind: " ?| NIL",
};

impl Editor<'_> {
    /// The fixes for calls whose result is left over: for each such call the
    /// ways to write it that the compiler takes, the likeliest first.
    pub fn unused_results(&self, path: &Path) -> Vec<CodeFix> {
        let project = Project::new(self.view());
        let Some(file) = project.file(path) else {
            return Vec::new();
        };
        let lines = LineIndex::new(&file.source);
        let mut fixes = Vec::new();
        for (call, ways) in project.unused_results(path, &file) {
            let text = file.text(&call);
            let shown = match one_line(text) {
                long if long.chars().count() > 48 => {
                    let open = long.find('(').unwrap_or(long.len());
                    format!("{}(…)", &long[..open])
                }
                short => short,
            };
            let (start_line, start_col) = lines.line_col(call.start);
            let (end_line, end_col) = lines.line_col(call.end);
            let range = LineColRange {
                start_line,
                start_col,
                end_line,
                end_col,
            };
            // The whole call is replaced, though little of it changes: an
            // editor offers a fix where the text it changes is.
            fixes.extend(ways.iter().map(|way| CodeFix {
                code: "NITPICK-TYPE-039".to_owned(),
                title: format!("{}: `{}{shown}{};`", way.does, way.before, way.behind),
                edits: vec![TextEditHunk {
                    range,
                    new_text: format!("{}{text}{}", way.before, way.behind),
                }],
            }));
        }
        fixes
    }
}

impl Project<'_> {
    /// Every statement that is only a call and leaves something over, without
    /// its semicolon. A function that is not known has no entry.
    fn unused_results(&self, path: &Path, file: &FileNames) -> Vec<(Span, &'static [Way])> {
        let ways_of = |first: usize, last: usize| {
            let name = callee(file, opening(file, last)?)?;
            if start_of_chain(file, name)? != first {
                return None;
            }
            let used = file.uses.binary_search_by_key(&name, |u| u.token).ok()?;
            let relays = may_relay(file, file.uses[used].scope);
            let targets = self.meaning(path, file, used).targets();
            let mut ways = targets.iter().map(|t| self.ways(t, relays));
            let found = ways.next()??;
            // One of several `impl`s is meant: all of them have to agree.
            ways.all(|w| w == Some(found)).then_some(found)
        };
        file.bare_calls()
            .iter()
            .filter_map(|&(first, last)| {
                let ways = ways_of(first, last).filter(|ways| !ways.is_empty())?;
                Some((file.token_start(first)..file.token_end(last), ways))
            })
            .collect()
    }

    /// How a call of `target` can stand as a statement. There is nothing to
    /// offer for what is no function, and for an `async` one, which is
    /// awaited or started.
    fn ways(&self, target: &Target, relays: bool) -> Option<&'static [Way]> {
        let file = self.file(&target.path)?;
        let decl = file.decls.get(target.decl)?;
        let parent = decl.parent.and_then(|p| file.decls.get(p));
        let is_plain = decl.kind == DeclKind::Function
            && parent.is_none_or(|p| p.kind != DeclKind::Extern)
            && !has_words(&file, &(decl.span.start..decl.name_span.start), &["async"]);
        if !is_plain {
            return None;
        }
        let no_value = matches!(&decl.ty, Some(Type::Named { name, .. }) if name == "NIL");
        let after_header = file.token(file.tokens_before(decl.header.end));
        let built_in = target.is_prelude()
            && parent.is_none()
            && !matches!(after_header, Some((SyntaxKind::LBrace, _)));
        Some(match (never_fails(&file, decl), no_value) {
            (true, true) if built_in => &[],
            (true, false) if built_in => &[DISCARD_VALUE],
            (true, true) => &[DROP],
            (true, false) => &[DISCARD],
            (false, true) if relays => &[RELAY, GO_ON],
            (false, true) => &[GO_ON],
            (false, false) if relays => &[RELAY_AND_DISCARD],
            // What to go on with is not for an editor to say.
            (false, false) => &[],
        })
    }
}

fn has_words(file: &FileNames, within: &Span, words: &[&str]) -> bool {
    let range = file.tokens_before(within.start)..file.tokens_before(within.end);
    range.clone().any(|at| {
        words.iter().enumerate().all(|(i, word)| {
            range.contains(&(at + i)) && file.token(at + i).is_some_and(|(_, text)| text == *word)
        })
    })
}

fn never_fails(file: &FileNames, function: &Decl) -> bool {
    let from = function
        .params
        .as_ref()
        .map_or(function.name_span.end, |p| p.end);
    has_words(file, &(from..function.header.end), &["never", "fails"])
}

/// Whether an error can be handed on from a scope: not from `main` and
/// `failsafe`, which have no caller, nor from a function that promises not to
/// fail, nor out of a `defer`.
fn may_relay(file: &FileNames, scope: usize) -> bool {
    let Some(function) = enclosing_function(file, scope).and_then(|f| file.decls.get(f)) else {
        return false;
    };
    let is_entry = function.parent.is_none() && matches!(&*function.name, "main" | "failsafe");
    if is_entry || never_fails(file, function) {
        return false;
    }
    let mut next = file.scopes.get(scope);
    while let Some(block) = next.filter(|s| s.kind == ScopeKind::Block) {
        let before = file.tokens_before(block.span.start).checked_sub(1);
        if before
            .and_then(|i| file.token(i))
            .is_some_and(|(_, text)| text == "defer")
        {
            return false;
        }
        next = block.parent.and_then(|p| file.scopes.get(p));
    }
    true
}

/// The first token of `a.b[0i64].c().name` by its last name. `None` when
/// something else stands in it than names, calls and indexes.
fn start_of_chain(file: &FileNames, name: usize) -> Option<usize> {
    let mut first = name;
    while let Some((SyntaxKind::Dot, _)) = first.checked_sub(1).and_then(|i| file.token(i)) {
        first -= 2;
        loop {
            match file.token(first)?.0 {
                SyntaxKind::Ident | SyntaxKind::Keyword => break,
                SyntaxKind::RParen => {
                    let open = opening(file, first)?;
                    match callee(file, open) {
                        Some(function) => {
                            first = function;
                            break;
                        }
                        // `(@p).touch()`
                        None => return Some(open),
                    }
                }
                SyntaxKind::RBracket => first = opening(file, first)?.checked_sub(1)?,
                _ => return None,
            }
        }
    }
    Some(first)
}
