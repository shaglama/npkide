//! npkfmt formats with the settings the editor uses for the same file.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const SOURCE: &str = "mod:a;\n\nfunc:main = int32() {\npass 0i32;\n};\n";

fn indented(spaces: usize) -> String {
    SOURCE.replace("pass", &format!("{}pass", " ".repeat(spaces)))
}

fn npkfmt(args: &[&str], folder: &Path, config_home: &Path) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_npkfmt"))
        .args(args)
        .current_dir(folder)
        .env("XDG_CONFIG_HOME", config_home)
        .output()
}

#[test]
fn a_file_is_formatted_with_its_own_projects_settings() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let user = scratch.path().join("config");
    let project = scratch.path().join("project");
    let source = project.join("src/deep");
    let other = scratch.path().join("other");
    for dir in [&project.join(".nitpick"), &source, &other] {
        std::fs::create_dir_all(dir)?;
    }
    let settings = project.join(".nitpick/ide.toml");
    std::fs::write(&settings, "[formatter]\nindent_spaces = 2\n")?;
    let inside = source.join("a.npk");
    let outside = other.join("a.npk");
    std::fs::write(&inside, SOURCE)?;
    std::fs::write(&outside, SOURCE)?;
    let paths = [inside.display().to_string(), outside.display().to_string()];

    // The settings go by where each file is, not by the current folder.
    let out = npkfmt(&[&paths[0], &paths[1]], scratch.path(), &user)?;
    assert!(out.status.success(), "{out:?}");
    assert_eq!(std::fs::read_to_string(&inside)?, indented(2));
    assert_eq!(std::fs::read_to_string(&outside)?, indented(4));
    let out = npkfmt(&["--check", &paths[0], &paths[1]], &other, &user)?;
    assert!(out.status.success(), "{out:?}");

    // The person's own file counts too, under the project's.
    std::fs::create_dir_all(user.join("nitpick-ide"))?;
    std::fs::write(
        user.join("nitpick-ide/config.toml"),
        "[formatter]\nindent_spaces = 8\n",
    )?;
    let out = npkfmt(&[&paths[0], &paths[1]], scratch.path(), &user)?;
    assert!(out.status.success(), "{out:?}");
    assert_eq!(std::fs::read_to_string(&inside)?, indented(2));
    assert_eq!(std::fs::read_to_string(&outside)?, indented(8));

    // Settings the editor refuses are an error, and the file is left alone.
    std::fs::write(&settings, "[formatter]\nindent_spaces = 99\n")?;
    let out = npkfmt(&[&paths[0]], scratch.path(), &user)?;
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("indent_spaces"));
    assert_eq!(std::fs::read_to_string(&inside)?, indented(2));
    Ok(())
}

#[test]
fn standard_input_uses_the_current_folders_settings() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let source = scratch.path().join("src");
    std::fs::create_dir_all(scratch.path().join(".nitpick"))?;
    std::fs::create_dir_all(&source)?;
    std::fs::write(
        scratch.path().join(".nitpick/ide.toml"),
        "[formatter]\nindent_spaces = 2\n",
    )?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_npkfmt"))
        .arg("--stdin")
        .current_dir(&source)
        .env("XDG_CONFIG_HOME", scratch.path().join("config"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(SOURCE.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), indented(2));
    Ok(())
}

#[test]
fn check_and_diff_report_without_writing() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let user = scratch.path().join("config");
    let file = scratch.path().join("a.npk");
    std::fs::write(&file, SOURCE)?;
    let path = file.display().to_string();
    let out = npkfmt(&["--check", "--diff", &path], scratch.path(), &user)?;
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("+    pass 0i32;"));
    assert_eq!(std::fs::read_to_string(&file)?, SOURCE);
    // Without a diff, a check says which files it is about.
    let clean = scratch.path().join("b.npk");
    std::fs::write(&clean, indented(4))?;
    let clean = clean.display().to_string();
    let out = npkfmt(&["--check", &clean, &path], scratch.path(), &user)?;
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{path}\n"));
    let out = npkfmt(&["--check", &clean], scratch.path(), &user)?;
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    for bad in [&["--no-such-option"][..], &["--max-width", "0", &path]] {
        let out = npkfmt(bad, scratch.path(), &user)?;
        assert_eq!(out.status.code(), Some(2), "{out:?}");
    }
    Ok(())
}

/// A folder stands for the `.npk` files under it, but for those that are not
/// the project's own.
#[test]
fn a_folder_is_formatted_with_all_that_is_in_it() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let user = scratch.path().join("config");
    let write = |name: &str, text: &str| {
        let path = scratch.path().join("project").join(name);
        std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
        std::fs::write(path, text)
    };
    // `build` is the build's folder at the top of a project, and one of the
    // project's own further down.
    let own = ["a.npk", "src/b.npk", "src/build/h.npk", "src/deep/c.npk"];
    let others = [
        "nitpick.toml",
        "notes.txt",
        ".hidden/d.npk",
        "target/e.npk",
        "node_modules/f/g.npk",
        "dist/i.npk",
    ];
    for name in own.iter().chain(&others) {
        write(name, SOURCE)?;
    }
    write("src/tidy.npk", &indented(4))?;
    let out = npkfmt(&["--check", "project"], scratch.path(), &user)?;
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "project/a.npk\nproject/src/b.npk\nproject/src/build/h.npk\nproject/src/deep/c.npk\n"
    );
    let out = npkfmt(&["project"], scratch.path(), &user)?;
    assert!(out.status.success(), "{out:?}");
    let read = |name: &str| std::fs::read_to_string(scratch.path().join("project").join(name));
    for name in own {
        assert_eq!(read(name)?, indented(4), "{name}");
    }
    for name in others {
        assert_eq!(read(name)?, SOURCE, "{name}");
    }
    let out = npkfmt(&["--check", "."], &scratch.path().join("project"), &user)?;
    assert!(out.status.success(), "{out:?}");
    // A folder that is named is the one meant, whatever it is called.
    let out = npkfmt(&["--check", "project/target"], scratch.path(), &user)?;
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    // Checking nothing is a mistake, not a success.
    std::fs::create_dir_all(scratch.path().join("empty"))?;
    let out = npkfmt(&["--check", "empty"], scratch.path(), &user)?;
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("no .npk files"));
    Ok(())
}

#[test]
fn one_bad_file_does_not_stop_the_others() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let user = scratch.path().join("config");
    std::fs::write(scratch.path().join("latin.npk"), b"// caf\xe9\n")?;
    std::fs::write(scratch.path().join("z.npk"), SOURCE)?;
    let files = ["missing.npk", "latin.npk", "z.npk"];
    let out = npkfmt(&files, scratch.path(), &user)?;
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        said.contains("missing.npk") && said.contains("latin.npk"),
        "{said}"
    );
    let read = std::fs::read_to_string(scratch.path().join("z.npk"))?;
    assert_eq!(read, indented(4));
    Ok(())
}

/// `npkfmt --stdin | head -1`: the reader has what it wants and is gone.
#[test]
fn a_reader_that_stops_early_is_no_error() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let long = format!("mod:a;\n{}", "int32:x=1i32;\n".repeat(5_000));
    std::fs::write(scratch.path().join("a.npk"), &long)?;
    for args in [
        &["--diff", "a.npk"][..],
        &["--stdin"],
        &["--stdin", "--diff"],
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_npkfmt"))
            .args(args)
            .current_dir(scratch.path())
            .env("XDG_CONFIG_HOME", scratch.path().join("config"))
            .stdin(std::fs::File::open(scratch.path().join("a.npk"))?)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        drop(child.stdout.take());
        let out = child.wait_with_output()?;
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{args:?}");
        assert!(out.status.success(), "{args:?}: {out:?}");
    }
    Ok(())
}

/// A file as people have them on Windows is not a file to format.
#[test]
fn line_ends_are_the_files_own() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let user = scratch.path().join("config");
    let file = scratch.path().join("a.npk");
    std::fs::write(&file, indented(4).replace('\n', "\r\n"))?;
    let out = npkfmt(&["--check", "a.npk"], scratch.path(), &user)?;
    assert!(out.status.success(), "{out:?}");
    std::fs::write(&file, SOURCE.replace('\n', "\r\n"))?;
    let out = npkfmt(&["a.npk"], scratch.path(), &user)?;
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(&file)?,
        indented(4).replace('\n', "\r\n")
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn refuses_file_without_owner_write_permission() -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let scratch = tempfile::tempdir()?;
    let user = scratch.path().join("config");
    let file = scratch.path().join("a.npk");
    std::fs::write(&file, SOURCE)?;
    // Owner read-only, group writable: permissions().readonly() is false on Unix.
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o464))?;
    let out = npkfmt(&["a.npk"], scratch.path(), &user)?;
    let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644));
    // Root bypasses owner write checks.
    if std::fs::OpenOptions::new()
        .write(true)
        .open("/etc/passwd")
        .is_ok()
    {
        return Ok(());
    }
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(std::fs::read_to_string(&file)?, SOURCE);
    Ok(())
}
