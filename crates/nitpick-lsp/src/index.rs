//! A per-connection index of declarations in unopened Nitpick source files.
//! File watcher events and saves force a refresh. Clients without file
//! watchers still see external edits on the next lookup after one second.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use lsp_types::Range;

use super::symbols::{declarations, DeclKind};
use super::workspace::path_to_file_uri;
use super::{scan_workspace, short_signature};

#[derive(Debug, Clone)]
pub(super) struct Symbol {
    pub uri: Arc<str>,
    pub range: Range,
    pub kind: DeclKind,
    pub signature: Arc<str>,
}

#[derive(Debug, Default)]
pub(super) struct WorkspaceIndex {
    last_scan: Option<Instant>,
    stamps: BTreeMap<Arc<str>, (SystemTime, u64)>,
    pub by_name: BTreeMap<String, Vec<Symbol>>,
}

impl WorkspaceIndex {
    pub(super) fn invalidate(&mut self, uri: &str) {
        // Even if a watcher reports a same-size edit on a filesystem with a
        // coarse timestamp, make sure the file is read on the next lookup.
        self.stamps.remove(uri);
        self.last_scan = None;
    }

    pub(super) fn refresh(&mut self, root: &Path) {
        if self
            .last_scan
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        let mut fresh = BTreeMap::new();
        let mut changed = Vec::new();
        // Bound both the work of visiting entries and the amount of source
        // indexed in one workspace. Never read device nodes or named pipes.
        let mut remaining = 32 * 1024 * 1024u64;
        scan_workspace(root, &mut 4000, &mut |path| {
            let Ok(meta) = std::fs::symlink_metadata(path) else {
                return;
            };
            if !meta.is_file() || meta.len() > remaining.min(1_048_576) {
                return;
            }
            let Ok(modified) = meta.modified() else {
                return;
            };
            remaining -= meta.len();
            let stamp = (modified, meta.len());
            let uri: Arc<str> = path_to_file_uri(path).into();
            if self.stamps.get(&uri) != Some(&stamp) {
                changed.push((uri.clone(), path.to_owned()));
            }
            fresh.insert(uri, stamp);
        });
        if self.last_scan.is_some() && self.stamps == fresh {
            self.last_scan = Some(Instant::now());
            return;
        }
        // Keep only symbols for files that still exist and haven't changed.
        self.by_name.retain(|_, symbols| {
            symbols.retain(|s| {
                fresh
                    .get(&s.uri)
                    .is_some_and(|stamp| self.stamps.get(&s.uri) == Some(stamp))
            });
            !symbols.is_empty()
        });
        for (uri, path) in changed {
            let Ok(source) = std::fs::read_to_string(path) else {
                fresh.remove(&uri);
                continue;
            };
            // The declarations are in source order. Read each signature once
            // even if many declarations share a single long line.
            let mut lines = source.lines().enumerate();
            let mut signature: Arc<str> = "".into();
            let mut current = None;
            for decl in declarations(&source)
                .into_iter()
                .filter(|d| d.kind.is_item())
            {
                let line = decl.range.start.line as usize;
                if current != Some(line) {
                    let text = lines.find(|(n, _)| *n == line).map_or("", |(_, text)| text);
                    signature = short_signature(text).into();
                    current = Some(line);
                }
                self.by_name.entry(decl.name).or_default().push(Symbol {
                    uri: uri.clone(),
                    range: decl.range,
                    kind: decl.kind,
                    signature: signature.clone(),
                });
            }
        }
        // Keep the same hover target when only a different file changed.
        for symbols in self.by_name.values_mut() {
            symbols.sort_by(|a, b| a.uri.cmp(&b.uri));
        }
        self.stamps = fresh;
        self.last_scan = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn updates_changed_files_and_reuses_unchanged_entries() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let a = root.join("a.npk");
        let b = root.join("b.npk");
        let write =
            |path: &Path, name| fs::write(path, format!("func:{name} = int32() {{ pass 1i32; }};"));
        write(&a, "twice")?;
        write(&b, "twice")?;
        fs::create_dir(root.join("target"))?;
        write(&root.join("target/ignored.npk"), "ignored")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(root, root.join("link"))?;

        let mut index = WorkspaceIndex::default();
        index.refresh(root);
        assert_eq!(index.by_name.len(), 1);
        assert_eq!(index.by_name["twice"].len(), 2);
        let signature = index.by_name["twice"][1].signature.clone();
        // A same-size edit with an explicit event is visible immediately.
        write(&a, "three")?;
        index.invalidate(&path_to_file_uri(&a));
        index.refresh(root);
        assert_eq!(index.by_name["three"].len(), 1);
        assert_eq!(index.by_name["twice"].len(), 1);
        assert!(Arc::ptr_eq(
            &signature,
            &index.by_name["twice"][0].signature
        ));

        // Simulate expiration without requiring a watcher or a real sleep.
        fs::remove_file(&b)?;
        write(&a, "different")?;
        index.last_scan = Some(Instant::now() - Duration::from_secs(2));
        index.refresh(root);
        assert_eq!(index.by_name.len(), 1);
        assert_eq!(index.by_name["different"].len(), 1);
        Ok(())
    }
}
