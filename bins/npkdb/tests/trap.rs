//! `npkdb --trap` as a user runs it.

#![cfg(unix)]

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
