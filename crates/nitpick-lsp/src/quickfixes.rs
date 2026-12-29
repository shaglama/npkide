use nitpick_proto::domain::CodeFix;
use nitpick_proto::ports::SyntaxEnginePort;
use nitpick_syntax::SyntaxEngine;

use crate::{document_path, LspState};

/// The quick fixes for an open document: what its text alone shows, and what
/// depends on how the functions it calls are declared.
pub(crate) fn collect_quickfixes(state: &LspState, uri: &str) -> Vec<CodeFix> {
    let syntax = SyntaxEngine::new();
    let mut fixes = syntax.syntax_quickfixes(&syntax.parse_cst(state.text(uri)));
    let path = document_path(uri);
    let folders = state.folders_around(&path);
    fixes.extend(state.editor(&folders).unused_results(&path));
    fixes
}
