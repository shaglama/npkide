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

#[test]
fn format_value_rejects_underscore_only_hex() -> std::io::Result<()> {
    for bad in ["_", "0x___", "0X_"] {
        let out = Command::new(env!("CARGO_BIN_EXE_npkdb"))
            .args(["--format-value", bad, "int8"])
            .output()?;
        assert_eq!(out.status.code(), Some(2), "{bad}: {out:?}");
    }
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

/// Whether everything `--trap` runs is installed.
fn tools() -> bool {
    let found = (on_path("npkc") || std::env::var_os("NPKC").is_some())
        && ["llc", "ld.lld"].iter().all(|tool| on_path(tool))
        && ["lldb-20", "lldb"].iter().any(|tool| on_path(tool))
        && nitpick_diffopt::discover_runtime().is_some();
    if !found {
        nitpick_testkit::skipped("npkc, npkrt.o, llc, ld.lld or lldb");
    }
    found
}

fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|dir| dir.join(tool).is_file()))
}

/// The files are named the way the program was: from the current folder.
#[test]
fn real_trap_says_what_went_wrong_and_where() -> std::io::Result<()> {
    if !tools() {
        return Ok(());
    }
    let scratch = tempfile::tempdir()?;
    std::fs::create_dir(scratch.path().join("demo"))?;
    std::fs::write(
        scratch.path().join("demo/trapdemo.npk"),
        include_str!("../../../packaging/onboarding/trapdemo.npk"),
    )?;
    let trace = |args: &[&str]| -> std::io::Result<String> {
        let out = Command::new(env!("CARGO_BIN_EXE_npkdb"))
            .args(["--trap", "demo/trapdemo.npk"])
            .args(args)
            .current_dir(scratch.path())
            .env("XDG_CONFIG_HOME", scratch.path().join("config"))
            .output()?;
        assert!(out.status.success(), "{out:?}");
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    assert_eq!(
        trace(&[])?,
        "demo/trapdemo.npk trapped with DivByZero.
Raised at demo/trapdemo.npk:4: pass 100i32 / d;
The call chain, innermost first, with the line each function is declared on:
  third   demo/trapdemo.npk:3
  second  demo/trapdemo.npk:7
  main    demo/trapdemo.npk:12
"
    );
    assert_eq!(
        trace(&["--", "one"])?,
        "demo/trapdemo.npk ran to the end without a trap and exited with status 101.\n"
    );
    let json = trace(&["--json"])?;
    for part in [
        "\"file\": \"demo/trapdemo.npk\"",
        "\"errorName\": \"DivByZero\"",
        "\"line\": 4",
        "\"declaredAtLine\": 12",
    ] {
        assert!(json.contains(part), "no {part} in {json}");
    }
    Ok(())
}

/// Ctrl-C reaches `npkdb` alone: LLDB, its server and the program are in
/// process groups of their own. They were left running, the program at full
/// speed.
#[cfg(target_os = "linux")]
#[test]
fn a_stop_signal_ends_the_program_as_well() -> Result<(), Box<dyn std::error::Error>> {
    if !tools() {
        return Ok(());
    }
    let scratch = tempfile::tempdir()?;
    let file = scratch.path().join("main.npk");
    let spin = "func:main = int32(cstring[]:argv) {
    int32:n = 1i32;
    while (n > 0i32) unbounded { n = 1i32; }
    exit 0i32;
};
";
    let head = PROGRAM.split("func:main").next().unwrap_or_default();
    let head = head.replace("        (IntOverflow) { exit 97i32; },\n", "");
    std::fs::write(&file, format!("{head}{spin}"))?;
    let mark = format!("traced-{}", scratch.path().display());
    let running = |what: &str| {
        std::fs::read_dir("/proc").is_ok_and(|processes| {
            processes.flatten().any(|p| {
                std::fs::read(p.path().join("cmdline"))
                    .is_ok_and(|line| String::from_utf8_lossy(&line).contains(what))
            })
        })
    };
    let wait_until = |done: &dyn Fn() -> bool| {
        (0..3_000).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            done()
        })
    };
    for (signal, status) in [("-INT", 130), ("-TERM", 143)] {
        let mut npkdb = Command::new(env!("CARGO_BIN_EXE_npkdb"))
            .arg("--trap")
            .arg(&file)
            .args(["--", &mark])
            .env("XDG_CONFIG_HOME", scratch.path().join("config"))
            .spawn()?;
        // The program itself: `npkdb` was started with a path before the mark.
        let program = format!("prog_-O0\0{mark}\0");
        assert!(wait_until(&|| running(&program)), "the program never ran");
        Command::new("kill")
            .args([signal, &npkdb.id().to_string()])
            .status()?;
        assert_eq!(npkdb.wait()?.code(), Some(status));
        assert!(wait_until(&|| !running(&mark)), "{signal} left a process");
    }
    Ok(())
}
