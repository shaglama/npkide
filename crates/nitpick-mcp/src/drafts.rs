//! The unsaved text of the workbench's editor, kept until it is saved or
//! thrown away, so that closing the page loses none of it.
//!
//! Each draft is a file of its own in the user's private state folder, never
//! in the project. Only the workbench's page can ask for one: an unsaved text
//! is nothing an agent was shown.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_wb_ipc::sha256_hex;
use serde::{Deserialize, Serialize};

/// Far more files than anyone changes at once.
const MAX_DRAFTS: usize = 1_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub rel_path: String,
    /// Of the text on disk that it began with. Empty for a file that was
    /// never saved.
    pub base_sha256: String,
    pub content: String,
}

#[derive(Debug)]
pub struct DraftStore {
    folder: PathBuf,
    /// Held while a draft is compared and replaced.
    turn: Mutex<()>,
}

fn storage(detail: impl ToString) -> NitpickProtoError {
    NitpickProtoError::StorageOrIo {
        detail: detail.to_string(),
    }
}

impl DraftStore {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            folder: state_dir.join("drafts"),
            turn: Mutex::new(()),
        }
    }

    fn file_of(&self, rel_path: &str) -> PathBuf {
        self.folder
            .join(format!("{}.json", &sha256_hex(rel_path)[..32]))
    }

    fn read(path: &Path) -> ProtoResult<Option<Draft>> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|e| storage(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(storage(format!("{}: {e}", path.display()))),
        }
    }

    /// Every draft, the one written last first.
    pub fn all(&self) -> ProtoResult<Vec<Draft>> {
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let entries = match fs::read_dir(&self.folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(storage(e)),
        };
        let mut found: Vec<(SystemTime, Draft)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            match Self::read(&path) {
                Ok(Some(draft)) => {
                    let written = entry.metadata().and_then(|m| m.modified());
                    found.push((written.unwrap_or(SystemTime::UNIX_EPOCH), draft));
                }
                Ok(None) => {}
                // It stays where it is, for whoever wants to look at it.
                Err(e) => tracing::warn!("a stored draft cannot be read: {e}"),
            }
        }
        found.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.rel_path.cmp(&y.rel_path)));
        Ok(found.into_iter().map(|(_, draft)| draft).collect())
    }

    /// Whether the draft of a file is the one whose text has the hash `known`,
    /// with none at all for an empty one. If not, another window has changed
    /// the same file, and its text must not be lost for this one's.
    fn check(&self, rel_path: &str, known: &str, same: Option<&str>) -> ProtoResult<()> {
        let stored = Self::read(&self.file_of(rel_path))?;
        let actual = stored.map_or(String::new(), |draft| sha256_hex(&draft.content));
        if actual == known || Some(actual.as_str()) == same {
            return Ok(());
        }
        Err(NitpickProtoError::DiffBaseShaMismatch {
            rel_path: rel_path.to_owned(),
            expected: known.to_owned(),
            actual,
        })
    }

    /// Stores a draft in place of the one that `known` is the hash of, and
    /// returns its own.
    pub fn keep(&self, draft: &Draft, known: &str) -> ProtoResult<String> {
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let sha256 = sha256_hex(&draft.content);
        self.check(&draft.rel_path, known, Some(&sha256))?;
        let path = self.file_of(&draft.rel_path);
        fs::create_dir_all(&self.folder).map_err(storage)?;
        if !path.exists() && fs::read_dir(&self.folder).map_err(storage)?.count() >= MAX_DRAFTS {
            return Err(storage(format!("{MAX_DRAFTS} drafts are stored already")));
        }
        // Whole or not at all, and only for this user to read.
        let mut file = tempfile::NamedTempFile::new_in(&self.folder).map_err(storage)?;
        serde_json::to_writer(&mut file, draft).map_err(storage)?;
        file.flush().map_err(storage)?;
        file.as_file().sync_data().map_err(storage)?;
        file.persist(&path).map_err(storage)?;
        Ok(sha256)
    }

    /// Forgets the draft that `known` is the hash of: its text was saved or
    /// thrown away.
    pub fn forget(&self, rel_path: &str, known: &str) -> ProtoResult<()> {
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        self.check(rel_path, known, None)?;
        match fs::remove_file(self.file_of(rel_path)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(storage(e)),
            _ => Ok(()),
        }
    }

    /// Removes any stored draft for `rel_path`, used when a file is deleted.
    pub fn remove_any(&self, rel_path: &str) -> ProtoResult<()> {
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        match fs::remove_file(self.file_of(rel_path)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(storage(e)),
            _ => Ok(()),
        }
    }

    /// Moves a stored draft from `from_rel` to `to_rel` when a file is renamed
    /// or moved, keeping its unsaved text and base hash.
    pub fn move_path(&self, from_rel: &str, to_rel: &str) -> ProtoResult<()> {
        if from_rel == to_rel {
            return Ok(());
        }
        self.move_files(&[(from_rel.to_owned(), to_rel.to_owned())], || Ok(()))
    }

    /// Reserve the new names and copy drafts before moving the files. A
    /// concurrent keep must see either the old set of paths or the new one.
    /// Never remove the last copy of a draft, even if the disk move fails.
    pub(crate) fn move_files(
        &self,
        moved: &[(String, String)],
        rename: impl FnOnce() -> std::io::Result<()>,
    ) -> ProtoResult<()> {
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let mut copied = Vec::new();
        let result = (|| {
            for (from, to) in moved {
                self.check(to, "", None)?;
                let old = self.file_of(from);
                let Some(mut draft) = Self::read(&old)? else {
                    continue;
                };
                draft.rel_path.clone_from(to);
                let new = self.file_of(to);
                let mut tmp = tempfile::NamedTempFile::new_in(&self.folder).map_err(storage)?;
                serde_json::to_writer(&mut tmp, &draft).map_err(storage)?;
                tmp.flush().map_err(storage)?;
                tmp.as_file().sync_data().map_err(storage)?;
                tmp.persist_noclobber(&new).map_err(storage)?;
                copied.push((old, new));
            }
            rename().map_err(storage)
        })();
        for (old, new) in copied {
            let obsolete = if result.is_ok() { old } else { new };
            if let Err(e) = fs::remove_file(&obsolete) {
                tracing::warn!("could not remove old draft {}: {e}", obsolete.display());
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(rel_path: &str, content: &str) -> Draft {
        Draft {
            rel_path: rel_path.to_owned(),
            base_sha256: sha256_hex("mod:a;\n"),
            content: content.to_owned(),
        }
    }

    /// The hash of what is stored in place of what a caller took it for.
    fn found_instead<T>(answer: ProtoResult<T>) -> Option<String> {
        match answer {
            Err(NitpickProtoError::DiffBaseShaMismatch { actual, .. }) => Some(actual),
            _ => None,
        }
    }

    #[test]
    fn a_draft_is_there_until_it_is_forgotten() -> ProtoResult<()> {
        let state = tempfile::tempdir().map_err(storage)?;
        let store = DraftStore::new(state.path());
        assert_eq!(store.all()?, []);
        store.forget("src/a.npk", "")?;

        let first = draft("src/a.npk", "mod:a;\n// one\n");
        let one = store.keep(&first, "")?;
        assert_eq!(one, sha256_hex(&first.content));
        // The daemon was started again.
        let store = DraftStore::new(state.path());
        assert_eq!(store.all()?, [first]);

        let second = draft("src/a.npk", "mod:a;\n// two ünï\r\n");
        let two = store.keep(&second, &one)?;
        // The answer did not arrive, and the page asks once more.
        assert_eq!(store.keep(&second, &one)?, two);
        let other = draft("notes.md", "");
        store.keep(&other, "")?;
        assert_eq!(store.all()?.len(), 2);
        assert!(store.all()?.contains(&second));

        store.forget("src/a.npk", &two)?;
        store.forget("src/a.npk", "")?;
        assert_eq!(store.all()?, [other]);
        Ok(())
    }

    /// Two windows can have the same file open, each with its own changes.
    #[test]
    fn a_window_does_not_write_over_the_draft_of_another() -> ProtoResult<()> {
        let state = tempfile::tempdir().map_err(storage)?;
        let store = DraftStore::new(state.path());
        let mine = store.keep(&draft("a.npk", "mine"), "")?;
        // The other window knows of no draft.
        assert_eq!(
            found_instead(store.keep(&draft("a.npk", "theirs"), "")),
            Some(mine.clone())
        );
        assert_eq!(found_instead(store.forget("a.npk", "")), Some(mine.clone()));
        // It was opened later, and goes on from what the first one had.
        let theirs = store.keep(&draft("a.npk", "mine, and more"), &mine)?;
        assert_eq!(
            found_instead(store.keep(&draft("a.npk", "mine too"), &mine)),
            Some(theirs.clone())
        );
        assert_eq!(found_instead(store.forget("a.npk", &mine)), Some(theirs));
        assert_eq!(store.all()?, [draft("a.npk", "mine, and more")]);
        Ok(())
    }

    #[test]
    fn what_cannot_be_read_hides_no_other_draft() -> ProtoResult<()> {
        let state = tempfile::tempdir().map_err(storage)?;
        let store = DraftStore::new(state.path());
        store.keep(&draft("a.npk", "kept"), "")?;
        fs::write(store.file_of("b.npk"), "{ half").map_err(storage)?;
        fs::write(store.folder.join("note.txt"), "not a draft").map_err(storage)?;
        assert_eq!(store.all()?, [draft("a.npk", "kept")]);
        // Nor is it written over.
        assert!(store.keep(&draft("b.npk", "new"), "").is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_draft_is_for_its_user_only() -> ProtoResult<()> {
        use std::os::unix::fs::PermissionsExt;
        let state = tempfile::tempdir().map_err(storage)?;
        let store = DraftStore::new(state.path());
        store.keep(&draft("a.npk", "kept"), "")?;
        let about = fs::metadata(store.file_of("a.npk")).map_err(storage)?;
        assert_eq!(about.permissions().mode() & 0o077, 0);
        Ok(())
    }
}
