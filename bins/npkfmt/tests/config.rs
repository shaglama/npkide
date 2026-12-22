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
    for bad in [&["--no-such-option"][..], &["--max-width", "0", &path]] {
        let out = npkfmt(bad, scratch.path(), &user)?;
        assert_eq!(out.status.code(), Some(2), "{out:?}");
    }
    Ok(())
}
