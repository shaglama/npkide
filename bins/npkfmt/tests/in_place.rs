//! npkfmt rewrites a file in place without ever leaving it cut short.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A fresh folder under the temporary directory, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("npkfmt-{name}-{}", std::process::id()));
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// About 6 KB that the formatter changes on every line.
fn cramped_source() -> String {
    let mut src = String::from("mod:big;\n\nfunc:main = int32() {\n");
    for i in 0..300 {
        src.push_str(&format!("int32:a{i}=1i32;\n"));
    }
    src.push_str("pass 0i32;\n};\n");
    src
}

fn npkfmt(path: &Path) -> std::io::Result<std::process::Output> {
    Command::new(env!("CARGO_BIN_EXE_npkfmt"))
        .arg(path)
        .env(
            "XDG_CONFIG_HOME",
            std::env::temp_dir().join("no-such-config"),
        )
        .output()
}

#[test]
fn a_failed_write_leaves_the_file_whole() -> std::io::Result<()> {
    let scratch = Scratch::new("limit")?;
    let file = scratch.0.join("big.npk");
    let original = cramped_source();
    fs::write(&file, &original)?;
    // A file-size limit of one block stops the write partway, as a full
    // disk or a kill would.
    let status = Command::new("sh")
        .arg("-c")
        .arg("ulimit -f 1; exec \"$0\" \"$1\"")
        .arg(env!("CARGO_BIN_EXE_npkfmt"))
        .arg(&file)
        .env("XDG_CONFIG_HOME", scratch.0.join("config"))
        .status()?;
    assert!(
        !status.success(),
        "the write was expected to fail: {status}"
    );
    assert_eq!(fs::read_to_string(&file)?, original);
    Ok(())
}

#[test]
fn rewriting_keeps_the_mode_and_the_link() -> std::io::Result<()> {
    let scratch = Scratch::new("link")?;
    let real = scratch.0.join("real.npk");
    fs::write(&real, cramped_source())?;
    fs::set_permissions(&real, fs::Permissions::from_mode(0o640))?;
    let link = scratch.0.join("link.npk");
    symlink(&real, &link)?;
    let out = npkfmt(&link)?;
    assert!(out.status.success(), "{out:?}");
    assert!(fs::symlink_metadata(&link)?.file_type().is_symlink());
    assert_eq!(fs::metadata(&real)?.permissions().mode() & 0o777, 0o640);
    let formatted = fs::read_to_string(&real)?;
    assert!(formatted.contains("    int32:a0 = 1i32;"), "{formatted}");
    // Nothing is left beside the file.
    let names: Vec<_> = fs::read_dir(&scratch.0)?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<Result<_, _>>()?;
    assert_eq!(names.len(), 2, "{names:?}");
    Ok(())
}

/// A write stopped partway leaves the temporary file behind, which shows the
/// mode it had while it was filled: a private file's text must not be
/// readable by other users there.
#[test]
fn a_private_files_text_is_never_readable_by_others() -> std::io::Result<()> {
    let scratch = Scratch::new("private")?;
    let file = scratch.0.join("secret.npk");
    fs::write(&file, cramped_source())?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    let status = Command::new("sh")
        .arg("-c")
        .arg("umask 022; ulimit -f 1; exec \"$0\" \"$1\"")
        .arg(env!("CARGO_BIN_EXE_npkfmt"))
        .arg(&file)
        .env("XDG_CONFIG_HOME", scratch.0.join("config"))
        .status()?;
    assert!(
        !status.success(),
        "the write was expected to fail: {status}"
    );
    let mut left = 0;
    for entry in fs::read_dir(&scratch.0)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().contains(".npkfmt-") {
            left += 1;
            let mode = entry.metadata()?.permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{mode:o}");
        }
    }
    assert_eq!(
        left, 1,
        "the stopped write left no temporary file to look at"
    );
    Ok(())
}

/// Replacing a file needs only write permission on its folder, so npkfmt has
/// to look at the file's own mode to leave a read-only one alone.
#[test]
fn a_read_only_file_is_refused_and_kept() -> std::io::Result<()> {
    let scratch = Scratch::new("read-only")?;
    let file = scratch.0.join("kept.npk");
    let original = cramped_source();
    fs::write(&file, &original)?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444))?;
    let out = npkfmt(&file)?;
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(fs::read_to_string(&file)?, original);
    assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o444);
    assert_eq!(fs::read_dir(&scratch.0)?.count(), 1);
    Ok(())
}
