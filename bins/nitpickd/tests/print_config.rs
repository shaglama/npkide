//! `nitpickd --print-config` prints the settings that apply to a folder.

use std::path::Path;
use std::process::{Command, Output};

fn print_config(args: &[&str], config_home: &Path) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_nitpickd"))
        .args(args)
        .env("XDG_CONFIG_HOME", config_home)
        .output()
}

#[test]
fn prints_the_merged_settings_as_json() -> Result<(), Box<dyn std::error::Error>> {
    let scratch = tempfile::tempdir()?;
    let user = scratch.path().join("config");
    std::fs::create_dir_all(user.join("nitpick-ide"))?;
    std::fs::write(
        user.join("nitpick-ide/config.toml"),
        "[formatter]\nmax_width = 120\nindent_spaces = 8\n",
    )?;
    let project = scratch.path().join("project");
    std::fs::create_dir_all(project.join(".nitpick"))?;
    let file = project.join(".nitpick/ide.toml");
    std::fs::write(
        &file,
        "profile = \"learner\"\n[formatter]\nindent_spaces = 2\n",
    )?;
    let folder = project.display().to_string();

    let out = print_config(&["--print-config", "--workspace", &folder], &user)?;
    assert!(out.status.success(), "{out:?}");
    let config: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(config["profile"], "learner");
    assert_eq!(config["formatter"]["max_width"], 120);
    assert_eq!(config["formatter"]["indent_spaces"], 2);

    // A setting the editor would refuse is refused here, with the reason.
    std::fs::write(&file, "[formatter]\nmax_width = 7\n")?;
    let out = print_config(&["--print-config", "--workspace", &folder], &user)?;
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("max_width"));

    // So are a folder that is not there and an option it does not take.
    let missing = scratch.path().join("missing").display().to_string();
    let out = print_config(&["--print-config", "--workspace", &missing], &user)?;
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let out = print_config(&["--print-config", "--port", "1"], &user)?;
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    Ok(())
}
