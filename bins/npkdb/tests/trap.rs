//! `npkdb --trap` as a user runs it.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// A program the compiler accepts, so that without the refusal, and with the
/// tools installed, the command in the argument would run.
const PROGRAM: &str = r"mod:main;
func:failsafe = int32(Error:e) {
    pick (e) {
        (Unreachable) { exit 91i32; },
        (HeapOom) { exit 92i32; },
        (HeapBadRequest) { exit 93i32; },
        (WildLeak) { exit 94i32; },
        (StackExhausted) { exit 95i32; },
        (MachineFault) { exit 96i32; },
        (IntOverflow) { exit 97i32; },
        (*) { exit 99i32; }
    }
    exit 99i32;
};
func:main = int32(cstring[]:argv) { exit 0i32; };
";

/// LLDB would run what follows a line break in a program argument, so the
/// argument is refused and the command in it never runs.
#[test]
fn trap_refuses_a_line_break_in_an_argument() -> std::io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let file = scratch.path().join("main.npk");
    std::fs::write(&file, PROGRAM)?;
    let mark = scratch.path().join("ran");
    let arg = format!("a\"\nplatform shell touch {}\nversion", mark.display());
    let out = Command::new(env!("CARGO_BIN_EXE_npkdb"))
        .arg("--trap")
        .arg(&file)
        .args(["--", &arg])
        .env("XDG_CONFIG_HOME", scratch.path().join("config"))
        .output()?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{out:?}");
    assert!(stderr.contains("control character"), "{stderr}");
    assert!(!mark.exists(), "the command in the argument ran");
    Ok(())
}

/// The user's `extra_picky_no_wildx` setting reaches the compiler.
#[test]
fn trap_passes_the_no_wildx_setting_on() -> Result<(), Box<dyn std::error::Error>> {
    let scratch = tempfile::tempdir()?;
    let dir = scratch.path();
    let config = dir.join("config/nitpick-ide");
    std::fs::create_dir_all(&config)?;
    std::fs::write(dir.join("main.npk"), PROGRAM)?;
    std::fs::write(dir.join("npkrt.o"), "")?;
    // An `npkc` that records its arguments and refuses the program, so no
    // later tool is needed. `lldb` is looked for before the build.
    let log = dir.join("argv.txt");
    for (tool, script) in [
        (
            "npkc",
            format!("printf '%s\\n' \"$@\" > '{}'\nexit 1\n", log.display()),
        ),
        ("lldb-20", "exit 1\n".to_owned()),
    ] {
        std::fs::write(dir.join(tool), format!("#!/bin/sh\n{script}"))?;
        std::fs::set_permissions(dir.join(tool), std::fs::Permissions::from_mode(0o755))?;
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&path)),
    )?;
    for on in [false, true] {
        std::fs::write(
            config.join("config.toml"),
            format!("[toolchain]\nextra_picky_no_wildx = {on}\n"),
        )?;
        let _ = std::fs::remove_file(&log);
        let out = Command::new(env!("CARGO_BIN_EXE_npkdb"))
            .arg("--trap")
            .arg(dir.join("main.npk"))
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("NPKC", dir.join("npkc"))
            .env("NPKRT_O", dir.join("npkrt.o"))
            .env("PATH", &path)
            .output()?;
        let argv = std::fs::read_to_string(&log).map_err(|e| format!("{e}: {out:?}"))?;
        assert_eq!(
            argv.lines().any(|a| a == "--extra-picky=no-wildx"),
            on,
            "with the setting {on}: {argv}"
        );
    }
    Ok(())
}
