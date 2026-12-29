//! Plans `mod:` header and `use`/`mod:` import updates when Nitpick files or
//! folders are renamed or moved inside a project.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use nitpick_syntax::{is_keyword, lex, SyntaxKind};

use crate::file::{FileNames, Import, Source, Span, Taken};
use crate::project::{normalise, Files, Project, Target};

/// One byte-span replacement inside a file's pre-move source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEdit {
    pub span: Span,
    pub new_text: String,
}

/// Applies non-overlapping edits (sorted or unsorted) to `source`.
pub fn apply_edits(source: &str, edits: &[FileEdit]) -> String {
    if edits.is_empty() {
        return source.to_owned();
    }
    let mut ordered: Vec<&FileEdit> = edits.iter().collect();
    ordered.sort_by_key(|e| (e.span.start, e.span.end));
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    for edit in ordered {
        if edit.span.start < cursor
            || edit.span.end > source.len()
            || edit.span.start > edit.span.end
        {
            continue;
        }
        out.push_str(&source[cursor..edit.span.start]);
        out.push_str(&edit.new_text);
        cursor = edit.span.end;
    }
    out.push_str(&source[cursor..]);
    out
}

/// Plans `mod:` header and `use`/`mod:` import edits across `workspace_files`
/// for the batch of `.npk` path moves in `moved` (`old_path -> new_path`).
///
/// The returned map is keyed by **post-move** paths so callers can apply edits
/// directly after renaming files on disk (or map them back to open drafts).
/// Edits within each file are sorted by byte offset and non-overlapping.
pub fn plan_file_moves(
    files: &dyn Files,
    workspace_files: &[PathBuf],
    moved: &BTreeMap<PathBuf, PathBuf>,
) -> BTreeMap<PathBuf, Vec<FileEdit>> {
    let moved: BTreeMap<PathBuf, PathBuf> = moved
        .iter()
        .map(|(from, to)| (normalise(from), normalise(to)))
        .filter(|(from, to)| from != to)
        .collect();
    if moved.is_empty() {
        return BTreeMap::new();
    }

    let mut all_files: BTreeSet<PathBuf> = workspace_files.iter().map(|p| normalise(p)).collect();
    all_files.extend(moved.keys().cloned());
    let all_list: Vec<PathBuf> = all_files.iter().cloned().collect();

    let project = Project::new(files);
    let mut planned: BTreeMap<PathBuf, Vec<FileEdit>> = BTreeMap::new();

    for old_path in &all_list {
        let Some(file) = project.file(old_path) else {
            continue;
        };
        let new_path = moved.get(old_path).unwrap_or(old_path);
        let mut edits = Vec::new();

        // 1. Update the moved file's own `mod:name;` header when its module
        //    name changes.
        if new_path != old_path {
            if let Some(edit) = header_edit(&file, old_path, new_path) {
                edits.push(edit);
            }
        }

        // 2. Update every relative `use "./..."` and sibling `mod:name;`
        //    import affected by either this file or its target moving.
        for import in &file.imports {
            if let Some(edit) = import_edit(
                &project, &all_list, old_path, new_path, &file, import, &moved,
            ) {
                edits.push(edit);
            }
        }

        if !edits.is_empty() {
            edits.sort_by_key(|e| (e.span.start, e.span.end));
            let mut deduped: Vec<FileEdit> = Vec::with_capacity(edits.len());
            for edit in edits {
                let overlaps = deduped
                    .last()
                    .is_some_and(|prev| edit.span.start < prev.span.end);
                if !overlaps {
                    deduped.push(edit);
                }
            }
            if !deduped.is_empty() {
                planned.insert(new_path.clone(), deduped);
            }
        }
    }

    planned
}

/// The Nitpick module name a file path corresponds to: `shapes` for
/// `shapes.npk` and for `shapes/mod.npk`.
fn module_name_of(path: &Path) -> Option<&str> {
    if path.file_name().and_then(|n| n.to_str()) == Some("mod.npk") {
        path.parent()?.file_name()?.to_str()
    } else {
        path.file_stem()?.to_str()
    }
}

fn is_valid_module_ident(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !is_keyword(name)
}

fn header_edit(file: &FileNames, old_path: &Path, new_path: &Path) -> Option<FileEdit> {
    let old_name = module_name_of(old_path)?;
    let new_name = module_name_of(new_path)?;
    if old_name == new_name || !is_valid_module_ident(new_name) {
        return None;
    }
    let (header_name, span) = file.header.as_ref()?;
    if header_name != old_name {
        return None;
    }
    Some(FileEdit {
        span: span.clone(),
        new_text: new_name.to_owned(),
    })
}

fn import_edit(
    project: &Project<'_>,
    all_files: &[PathBuf],
    old_file: &Path,
    new_file: &Path,
    file: &FileNames,
    import: &Import,
    moved: &BTreeMap<PathBuf, PathBuf>,
) -> Option<FileEdit> {
    match &import.source {
        Source::File(written) => {
            if !(written.starts_with("./") || written.starts_with("../")) {
                return None;
            }
            let old_target = project.imported_file(old_file, import)?;
            let new_target = moved.get(&old_target).unwrap_or(&old_target);
            if new_file == old_file && new_target == &old_target {
                return None;
            }
            let new_written = relative_import_path(new_file.parent()?, new_target)?;
            if new_written == *written {
                return None;
            }
            let raw = file.source.get(import.source_span.clone())?;
            if !raw.ends_with('"') {
                return None;
            }
            Some(FileEdit {
                span: import.source_span.clone(),
                new_text: format!("\"{}\"", escape_nitpick_string(&new_written)),
            })
        }
        Source::Sibling(name) => {
            let old_folder = old_file.parent()?;
            let old_target = project.imported_file(old_file, import).or_else(|| {
                [
                    normalise(&old_folder.join(format!("{name}.npk"))),
                    normalise(&old_folder.join(name).join("mod.npk")),
                ]
                .into_iter()
                .find(|candidate| moved.contains_key(candidate))
            })?;
            let new_target = moved.get(&old_target).unwrap_or(&old_target);
            if new_file == old_file && new_target == &old_target {
                return None;
            }
            let new_dir = new_file.parent()?;
            let new_sibling = direct_sibling_name(new_dir, new_target);
            if new_sibling == Some(name.as_str()) {
                return None;
            }
            if let (Some(new_sib), false, Taken::Whole(decl)) =
                (new_sibling, import.is_pub, &import.taken)
            {
                if is_valid_module_ident(new_sib) {
                    let target = Target {
                        path: old_file.to_path_buf(),
                        decl: *decl,
                    };
                    let refs = project.references(all_files, &[target], false);
                    if refs.is_empty() {
                        return Some(FileEdit {
                            span: import.source_span.clone(),
                            new_text: new_sib.to_owned(),
                        });
                    }
                }
            }
            // Rewrite `[pub ]mod:<name>;` to `[pub ]use "<rel>" as <name>;` so
            // existing `<name>.foo` calls and `pub` re-exports keep compiling.
            let rel = relative_import_path(new_dir, new_target)?;
            let stmt_start = mod_statement_start(&file.source, import)?;
            let prefix = if import.is_pub { "pub " } else { "" };
            Some(FileEdit {
                span: stmt_start..import.span.end,
                new_text: format!("{prefix}use \"{}\" as {name};", escape_nitpick_string(&rel)),
            })
        }
        Source::Module(_) => None,
    }
}

/// If `target` can be loaded from `dir` by a sibling `mod:<name>;`, returns
/// `<name>`.
fn direct_sibling_name<'a>(dir: &Path, target: &'a Path) -> Option<&'a str> {
    let file_name = target.file_name()?.to_str()?;
    if file_name == "mod.npk" {
        let parent = target.parent()?;
        (parent.parent() == Some(dir))
            .then(|| parent.file_name()?.to_str())
            .flatten()
    } else if target.parent() == Some(dir) && file_name.ends_with(".npk") {
        target.file_stem()?.to_str()
    } else {
        None
    }
}

/// Byte offset where `[pub ]mod:` starts inside `import.span`, leaving any
/// preceding `#[...]` attributes intact.
fn mod_statement_start(source: &str, import: &Import) -> Option<usize> {
    let prefix = source.get(import.span.start..import.source_span.start)?;
    let (toks, _) = lex(prefix);
    let words: Vec<(SyntaxKind, usize, &str)> = toks
        .into_iter()
        .filter(|t| {
            !matches!(
                t.kind,
                SyntaxKind::Whitespace | SyntaxKind::LineComment | SyntaxKind::BlockComment
            )
        })
        .map(|t| (t.kind, usize::try_from(t.start).unwrap_or(0), t.text))
        .collect();
    // Expect trailing `mod` `:` right before `import.source_span`.
    let mod_pos = words.len().checked_sub(2)?;
    if words.get(mod_pos).map(|w| w.2) != Some("mod")
        || words.get(mod_pos + 1).map(|w| w.0) != Some(SyntaxKind::Colon)
    {
        return None;
    }
    let start_in_prefix =
        if import.is_pub && mod_pos > 0 && words.get(mod_pos - 1).map(|w| w.2) == Some("pub") {
            words[mod_pos - 1].1
        } else {
            words[mod_pos].1
        };
    Some(import.span.start + start_in_prefix)
}

/// Relative POSIX path from `from_dir` to `to_file`, always starting with
/// `./` or `../`.
pub(crate) fn relative_import_path(from_dir: &Path, to_file: &Path) -> Option<String> {
    let from_parts: Vec<Component<'_>> = from_dir.components().collect();
    let to_parts: Vec<Component<'_>> = to_file.components().collect();
    if from_parts.first() != to_parts.first() {
        return None;
    }
    let shared = from_parts
        .iter()
        .zip(&to_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut segments: Vec<String> = Vec::new();
    for _ in shared..from_parts.len() {
        segments.push("..".to_owned());
    }
    for comp in &to_parts[shared..] {
        let Component::Normal(part) = comp else {
            return None;
        };
        segments.push(part.to_str()?.to_owned());
    }
    let joined = segments.join("/");
    if joined.starts_with("../") {
        Some(joined)
    } else {
        Some(format!("./{joined}"))
    }
}

fn escape_nitpick_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    struct MemFiles(BTreeMap<PathBuf, Arc<FileNames>>);

    impl MemFiles {
        fn new(entries: &[(&str, &str)]) -> (Self, Vec<PathBuf>) {
            let mut map = BTreeMap::new();
            let mut list = Vec::new();
            for (path, text) in entries {
                let p = normalise(Path::new(path));
                map.insert(p.clone(), Arc::new(FileNames::read(*text)));
                list.push(p);
            }
            (Self(map), list)
        }

        fn apply(&self, moved: &BTreeMap<PathBuf, PathBuf>) -> BTreeMap<PathBuf, String> {
            let list: Vec<PathBuf> = self.0.keys().cloned().collect();
            let edits = plan_file_moves(self, &list, moved);
            let mut out = BTreeMap::new();
            for (old, file) in &self.0 {
                let new_path = moved.get(old).unwrap_or(old).clone();
                let next = edits
                    .get(&new_path)
                    .map_or_else(|| file.source.clone(), |e| apply_edits(&file.source, e));
                out.insert(new_path, next);
            }
            out
        }
    }

    impl Files for MemFiles {
        fn file(&self, path: &Path) -> Option<Arc<FileNames>> {
            self.0.get(&normalise(path)).cloned()
        }

        fn mentions(&self, path: &Path, word: &str) -> bool {
            self.0
                .get(&normalise(path))
                .is_some_and(|f| f.source.contains(word))
        }
    }

    #[test]
    fn renames_single_file_header_and_use_paths() {
        let (files, _) = MemFiles::new(&[
            (
                "/p/src/util.npk",
                "mod:util;\npub func:twice = int32(int32:n) never fails { pass n + n; };\n",
            ),
            (
                "/p/src/main.npk",
                "mod:main;\nuse \"./util.npk\".{twice};\nfunc:main = int32() { exit raw twice(2i32); };\n",
            ),
            (
                "/p/src/sub/deep.npk",
                "mod:deep;\nuse \"../util.npk\".*;\npub func:four = int32() never fails { pass raw twice(2i32); };\n",
            ),
        ]);
        let moved = BTreeMap::from([(
            PathBuf::from("/p/src/util.npk"),
            PathBuf::from("/p/src/math.npk"),
        )]);
        let after = files.apply(&moved);
        assert!(after[Path::new("/p/src/math.npk")].starts_with("mod:math;\n"));
        assert!(after[Path::new("/p/src/main.npk")].contains("use \"./math.npk\".{twice};"));
        assert!(after[Path::new("/p/src/sub/deep.npk")].contains("use \"../math.npk\".*;"));
    }

    #[test]
    fn moves_file_across_folders_and_rewrites_its_own_imports() {
        let (files, _) = MemFiles::new(&[
            (
                "/p/src/helper.npk",
                "mod:helper;\npub func:one = int32() never fails { pass 1i32; };\n",
            ),
            (
                "/p/src/util.npk",
                "mod:util;\nuse \"./helper.npk\".*;\npub func:two = int32() never fails { pass raw one() + 1i32; };\n",
            ),
            (
                "/p/src/main.npk",
                "mod:main;\nuse \"./util.npk\".{two};\nfunc:main = int32() { exit raw two(); };\n",
            ),
        ]);
        let moved = BTreeMap::from([(
            PathBuf::from("/p/src/util.npk"),
            PathBuf::from("/p/src/core/calc.npk"),
        )]);
        let after = files.apply(&moved);
        assert_eq!(
            after[Path::new("/p/src/core/calc.npk")],
            "mod:calc;\nuse \"../helper.npk\".*;\npub func:two = int32() never fails { pass raw one() + 1i32; };\n"
        );
        assert!(after[Path::new("/p/src/main.npk")].contains("use \"./core/calc.npk\".{two};"));
        // Unrelated file stays untouched.
        assert_eq!(
            after[Path::new("/p/src/helper.npk")],
            files.0[Path::new("/p/src/helper.npk")].source
        );
    }

    #[test]
    fn updates_sibling_mod_imports_safely() {
        let (files, _) = MemFiles::new(&[
            (
                "/p/src/shapes.npk",
                "mod:shapes;\npub func:area = int32() never fails { pass 7i32; };\n",
            ),
            (
                "/p/src/used.npk",
                "mod:used;\nmod:shapes;\nfunc:f = int32() never fails { pass raw shapes.area(); };\n",
            ),
            (
                "/p/src/unused.npk",
                "mod:unused;\nmod:shapes;\n",
            ),
            (
                "/p/src/reexport.npk",
                "mod:reexport;\npub mod:shapes;\n",
            ),
        ]);

        // Same-folder rename: unused non-pub stays `mod:geometry;`, used and
        // `pub` rewrite to `use "./geometry.npk" as shapes;` so callers stay valid.
        let renamed = BTreeMap::from([(
            PathBuf::from("/p/src/shapes.npk"),
            PathBuf::from("/p/src/geometry.npk"),
        )]);
        let after = files.apply(&renamed);
        assert_eq!(
            after[Path::new("/p/src/unused.npk")],
            "mod:unused;\nmod:geometry;\n"
        );
        assert_eq!(
            after[Path::new("/p/src/used.npk")],
            "mod:used;\nuse \"./geometry.npk\" as shapes;\nfunc:f = int32() never fails { pass raw shapes.area(); };\n"
        );
        assert_eq!(
            after[Path::new("/p/src/reexport.npk")],
            "mod:reexport;\npub use \"./geometry.npk\" as shapes;\n"
        );

        // Moving to a subfolder rewrites even unused `mod:shapes;` because
        // `mod:` only loads direct siblings.
        let moved = BTreeMap::from([(
            PathBuf::from("/p/src/shapes.npk"),
            PathBuf::from("/p/src/sub/shapes.npk"),
        )]);
        let after_move = files.apply(&moved);
        assert_eq!(
            after_move[Path::new("/p/src/unused.npk")],
            "mod:unused;\nuse \"./sub/shapes.npk\" as shapes;\n"
        );
    }

    #[test]
    fn moves_folder_with_mod_npk_and_internal_imports() {
        let (files, _) = MemFiles::new(&[
            (
                "/p/src/root.npk",
                "mod:root;\npub func:base = int32() never fails { pass 1i32; };\n",
            ),
            (
                "/p/src/shapes/mod.npk",
                "mod:shapes;\nuse \"./circle.npk\".*;\nuse \"../root.npk\".*;\npub func:total = int32() never fails { pass raw r() + raw base(); };\n",
            ),
            (
                "/p/src/shapes/circle.npk",
                "mod:circle;\npub func:r = int32() never fails { pass 5i32; };\n",
            ),
            (
                "/p/src/main.npk",
                "mod:main;\nmod:shapes;\nfunc:main = int32() { exit raw shapes.total(); };\n",
            ),
        ]);
        let moved = BTreeMap::from([
            (
                PathBuf::from("/p/src/shapes/mod.npk"),
                PathBuf::from("/p/src/lib/geom/mod.npk"),
            ),
            (
                PathBuf::from("/p/src/shapes/circle.npk"),
                PathBuf::from("/p/src/lib/geom/circle.npk"),
            ),
        ]);
        let after = files.apply(&moved);
        let geom = &after[Path::new("/p/src/lib/geom/mod.npk")];
        assert!(geom.starts_with("mod:geom;\n"), "{geom}");
        assert!(geom.contains("use \"./circle.npk\".*;"), "{geom}");
        assert!(geom.contains("use \"../../root.npk\".*;"), "{geom}");
        assert!(
            after[Path::new("/p/src/main.npk")].contains("use \"./lib/geom/mod.npk\" as shapes;"),
            "{}",
            after[Path::new("/p/src/main.npk")]
        );
    }

    #[test]
    fn moved_program_still_compiles_with_real_npkc() -> Result<(), Box<dyn std::error::Error>> {
        let Some(npkc) = std::env::var_os("NPKC")
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .or_else(|| {
                std::env::split_paths(&std::env::var_os("PATH")?)
                    .map(|d| d.join("npkc"))
                    .find(|p| p.is_file())
            })
        else {
            return Ok(());
        };
        let failsafe = "func:failsafe = int32(Error:e) {\n\
            pick (e) {\n\
                (DivByZero) { exit 21i32; },\n\
                (DivOverflow) { exit 22i32; },\n\
                (HeapBadRequest) { exit 9i32; },\n\
                (HeapOom) { exit 9i32; },\n\
                (IntOverflow) { exit 23i32; },\n\
                (OutOfBounds) { exit 24i32; },\n\
                (Unreachable) { exit 9i32; },\n\
                (WildLeak) { exit 9i32; },\n\
                (StackExhausted) { exit 9i32; },\n\
                (MachineFault) { exit 9i32; },\n\
                (DecreasesViolated) { exit 9i32; },\n\
                (*) { exit 9i32; }\n\
            }\n\
            exit 9i32;\n\
        };\n";
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let helper = root.join("src/helper.npk");
        let util = root.join("src/util.npk");
        let main = root.join("src/main.npk");
        let helper_src = "mod:helper;\npub func:one = int32() never fails { pass 1i32; };\n";
        let util_src = "mod:util;\nuse \"./helper.npk\".*;\npub func:two = int32() never fails { pass raw one() + 1i32; };\n";
        let main_src = format!(
            "mod:main;\nmod:util;\nfunc:main = int32(cstring[]:_~argv) {{\n    exit raw util.two();\n}};\n{failsafe}"
        );
        let (mem, _) = MemFiles::new(&[
            (helper.to_str().ok_or("utf8")?, helper_src),
            (util.to_str().ok_or("utf8")?, util_src),
            (main.to_str().ok_or("utf8")?, &main_src),
        ]);
        let moved = BTreeMap::from([(util, root.join("src/core/calc.npk"))]);
        let after = mem.apply(&moved);
        for (path, text) in &after {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, text)?;
        }
        let out = root.join("out.ll");
        let status = std::process::Command::new(&npkc)
            .arg(&main)
            .arg("-o")
            .arg(&out)
            .output()?;
        assert!(
            status.status.success(),
            "npkc failed after move:\n{}\n{}",
            String::from_utf8_lossy(&status.stdout),
            String::from_utf8_lossy(&status.stderr)
        );
        Ok(())
    }
}
