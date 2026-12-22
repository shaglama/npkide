//! nitpickd refuses to serve a folder that holds the user's home folder.
//!
//! The workbench API and an MCP client with the bearer can read any file
//! under the folder it serves, so the file system root or the home folder
//! would expose files such as `~/.ssh`.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Starts `nitpickd --mcp` on `folder` with `home` as HOME and returns its
/// exit status and stderr, or `None` if it was still serving after 10 s.
fn start(folder: &Path, home: &Path, scratch: &Path) -> std::io::Result<Option<(i32, String)>> {
    let runtime = scratch.join("runtime");
    std::fs::create_dir_all(&runtime)?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_nitpickd"))
        .args(["--mcp", "--port", "0", "--workspace"])
        .arg(folder)
        .env("HOME", home)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("XDG_CONFIG_HOME", scratch.join("config"))
        .env("XDG_STATE_HOME", scratch.join("state"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        if let Some(status) = child.try_wait()? {
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                std::io::Read::read_to_string(&mut pipe, &mut stderr)?;
            }
            return Ok(Some((status.code().unwrap_or(-1), stderr)));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    child.kill()?;
    child.wait()?;
    Ok(None)
}

#[test]
fn refuses_the_home_folder_and_its_parents() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let home = scratch.path().join("home").join("someone");
    std::fs::create_dir_all(&home)?;
    for folder in [home.clone(), scratch.path().join("home")] {
        let Some((code, stderr)) = start(&folder, &home, scratch.path())? else {
            return Err(std::io::Error::other(format!(
                "nitpickd served {}, which holds HOME",
                folder.display()
            )));
        };
        assert_ne!(code, 0, "{stderr}");
        assert!(stderr.contains("home folder"), "{stderr}");
    }
    Ok(())
}

#[test]
fn refuses_the_home_folder_however_home_is_spelled() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let data = scratch.path().join("data");
    let home = data.join("someone");
    std::fs::create_dir_all(&home)?;
    let link = scratch.path().join("link");
    std::os::unix::fs::symlink(&data, &link)?;
    // `missing` does not exist, so the system cannot resolve these.
    for spelled in ["data/missing/../someone", "link/missing/../someone"] {
        let spelled = scratch.path().join(spelled);
        let Some((code, stderr)) = start(&home, &spelled, scratch.path())? else {
            return Err(std::io::Error::other(format!(
                "nitpickd served {} with HOME={}",
                home.display(),
                spelled.display()
            )));
        };
        assert_ne!(code, 0, "{stderr}");
        assert!(stderr.contains("home folder"), "{stderr}");
    }
    Ok(())
}

#[test]
fn refuses_the_file_system_root() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home)?;
    let Some((code, stderr)) = start(Path::new("/"), &home, scratch.path())? else {
        return Err(std::io::Error::other("nitpickd served /"));
    };
    assert_ne!(code, 0, "{stderr}");
    assert!(stderr.contains("file system root"), "{stderr}");
    Ok(())
}

#[test]
fn serves_a_project_folder_inside_home() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let home = scratch.path().join("home");
    let project = home.join("project");
    std::fs::create_dir_all(&project)?;
    // Still serving after 10 s means it started.
    let outcome = start(&project, &home, scratch.path())?;
    assert!(outcome.is_none(), "{outcome:?}");
    Ok(())
}
