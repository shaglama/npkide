use nitpick_proto::domain::CodeFix;
use nitpick_proto::ports::SyntaxEnginePort;
use nitpick_syntax::SyntaxEngine;

pub fn collect_quickfixes(source: &str) -> Vec<CodeFix> {
    let syntax = SyntaxEngine::new();
    let cst = syntax.parse_cst(source);
    syntax.syntax_quickfixes(&cst)
}
