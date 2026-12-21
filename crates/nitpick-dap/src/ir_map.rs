use std::collections::BTreeMap;

/// Stage-2A pre-DWARF mapper: maps emitted LLVM IR `define ... @<fn>` lines back to labels
/// and identifies the `npk_failsafe` trap-entry symbol for automatic first-chance breakpoints.
///
/// Keys are IR line numbers. The second tuple element is the `.npk` source
/// line, which is `0` (unknown) until the compiler emits debug information:
/// reporting the IR line there again only looked like a source location.
pub fn map_ll_functions(ll_text: &str) -> BTreeMap<u32, (String, u32)> {
    let mut map = BTreeMap::new();
    for (idx, line) in ll_text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("define ") {
            if let Some(at_pos) = trimmed.find('@') {
                // Module-qualified names are quoted: `@"npk.app.main"`.
                let fn_name: String = trimmed[at_pos + 1..]
                    .trim_start_matches('"')
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
                    .collect();
                let line_no = u32::try_from(idx + 1).unwrap_or(1);
                map.insert(line_no, (fn_name, 0));
            }
        }
    }
    map
}

pub fn failsafe_trap_breakpoint_symbol() -> &'static str {
    "npk_failsafe"
}
