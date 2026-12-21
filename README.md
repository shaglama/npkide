# Anvil · Nitpick IDE

Anvil is a local editor for the [Nitpick programming language](https://github.com/alternative-intelligence-cp/nitpick). Write a `.npk` program, inspect the errors that can reach its `failsafe` handler, and check compiler-generated obligations with Z3. The same Rust daemon, `nitpickd`, serves the browser workbench and provides a language server for VS Code and Neovim.

[Download 0.0.7](https://github.com/shaglama/npkide/releases/tag/0.0.7) · [Editor integrations](#editor-integrations) · [Command-line tools](#command-line-tools) · [Build from source](#build-from-source) · [What changed in 0.0.7](meta/0.0.7.md) · [Changes since 0.0.7](meta/unreleased.md)

![Anvil showing hello.npk, the compiler diagnostics panel and the reachable failsafe errors](docs/anvil.png)

## Quick start on Linux

If the 0.0.7 downloads are not yet published, [build this checkout](#build-from-source) or use the [latest published release](https://github.com/shaglama/npkide/releases/latest) with its own instructions. This page describes the checkout, which is ahead of 0.0.7: [changes since 0.0.7](meta/unreleased.md) lists what the 0.0.7 archive does not have yet.

The prebuilt archive targets **Linux x86-64 with glibc 2.39 or newer**. Download the [Linux archive](https://github.com/shaglama/npkide/releases/download/0.0.7/npkide-0.0.7-linux-x86_64.tar.gz) and [SHA-256 checksums](https://github.com/shaglama/npkide/releases/download/0.0.7/SHA256SUMS.txt) into the same directory. Run these commands there.

```sh
grep '  npkide-0.0.7-linux-x86_64.tar.gz$' SHA256SUMS.txt | sha256sum --check -
tar -xzf npkide-0.0.7-linux-x86_64.tar.gz
cd npkide-0.0.7-linux-x86_64
mkdir -p demo
cp share/nitpick-ide/onboarding/lesson_01.npk demo/
./bin/anvil --workspace "$PWD/demo" --port 4317
```

Open [127.0.0.1:4317](http://127.0.0.1:4317). The first lesson shows how to handle an error returned by a function. With `npkc` installed, click **Analyze** and look for `lesson_01.EBadInput` in **Failsafe**. Use **Docs** to search for `D-179`, then **Read whole section** to read it with its subsections, or load another example. Stop the daemon with Ctrl+C, which also removes its endpoint and token files. If the port is busy, use `--port 0` and open the address printed in the terminal.

**Use a trusted local workspace.** Anvil listens on IPv4 loopback. Its browser page carries a per-start workbench token for saving, approving diffs and running code. An MCP bearer alone cannot authorize these operations. Local software that can fetch the page can also read the workbench token. The page refuses to be shown inside another site's frame, so a web page cannot lay it under your pointer to collect a click. Keep the port private, review your client's own permissions and avoid untrusted shared hosts. Compilers and native programs run with your account's permissions.

### Toolchain

The archive includes the UI, daemon, formatter, MCP bridge, debugger helpers, grammars and lessons. Editing, formatting and offline documentation work independently of the compiler. Install the [Nitpick toolchain](https://github.com/alternative-intelligence-cp/nitpick/blob/main/INSTALL.md) separately for compiler features.

| Action | Host requirements |
| --- | --- |
| **Analyze** | `npkc` on `PATH` or an absolute executable path in `NPKC` |
| **Verify Z3** | `npkc` and `z3` on `PATH` or the solver path in `Z3` |
| **-O0/-O2** | `npkc`, `npkrt.o` beside the compiler or at `NPKRT_O`, and LLVM 20 tools `llc`, `opt` and `ld.lld` on `PATH` |
| **Trace first trap** | `npkc`, `npkrt.o`, LLVM 20 `llc` and `ld.lld`, plus `lldb-20` or `lldb` with permission to launch a process |
| LLDB adapter discovery | `lldb-dap-20` or `lldb-dap` |

Run `./bin/nitpickd --doctor` to check the host, or add `--json` for a machine-readable report. The exit status covers the compiler, runtime object and LLVM tools. An `llc` or `opt` older than LLVM 20 is found but reported as not usable, since it cannot be relied on to read the compiler's IR. Check the individual Z3 result before verifying. The probes for IKOS, Ollama, the package builder and LLDB are optional.

Tool paths can also live in your own settings file, `$XDG_CONFIG_HOME/nitpick-ide/config.toml` (normally `~/.config/nitpick-ide/config.toml`). An environment variable wins over the file, and a path that does not exist is reported and skipped.

```toml
[toolchain]
npkc_path    = "/opt/nitpick/bin/npkc"
z3_path      = "/opt/z3/bin/z3"
llvm_bin_dir = "/usr/lib/llvm-20/bin"
```

These keys are read from your user file only. A `[toolchain]` table in a workspace's `.nitpick/ide.toml` does not choose which programs run, so opening someone else's project cannot point Anvil at a program inside it.

Z3 4.16 is the tested solver. Older solvers that do not know the `lp.dio` option, such as 4.8.12, are detected and used without it. A compiler run is stopped after 120 seconds. Set `NITPICK_NPKC_TIMEOUT_SECS` to change the limit.

## Working in Anvil

- **Edit and save.** Switch between `.npk`, `.toml` and `.md` files without losing drafts. Ctrl/Cmd+S saves and Ctrl/Cmd+Shift+S saves a copy. If the disk version changed, choose **Save as** to keep a copy or **Reload** to take the disk version. Use **Discard draft** to drop a never-saved scratch file after confirmation. For a Nitpick file, match its `mod:` declaration to its filename.
- **Inspect a program.** **Analyze** checks the active file together with every unsaved Nitpick module in this window. The compiler sees a temporary copy. The drafts stay off disk in your project and out of the MCP buffer store. The compiler's warnings and notes are shown as such, beside its errors. When it refuses a program without calling anything an error, the first line says that nothing was built. Click a diagnostic to open the affected file at the reported line, or use its **Docs** button to look up the error code. Shift+Alt+F formats the file and Ctrl+. shows fixes. Both can be undone.
- **Read a sigil or a number.** Rest the pointer on an operator such as `?!`, `?|`, `_^`, `=>!` or `+%` for its row of the Operator Reference and its precedence level. Rest it on an integer literal for its value in decimal, hexadecimal, binary, octal, balanced ternary and balanced nonary, and which of `trit`, `nit`, `tryte` and `nyte` can hold it. A keyword shows the start of its reference section. Comments and strings show nothing, but code inside a template's `&{ ... }` is read as code.
- **Review errors and borrows.** The **Borrows** pane follows the function around the cursor. **Failsafe** shows reachable errors and can generate missing branches, each inside the `pick` the compiler reads as `failsafe`'s (the last one written directly in its body, not one inside an arm or a conditional) and each with an exit status nothing else in the file writes, so that a run ending with that status names one arm. Review the exit codes before saving. An arm covers the error the compiler says it covers: `(EBoom)` in a file names that file's `EBoom`, and another module's `EBoom` stays listed as missing until it has its own `(module.EBoom)` arm. If compilation stops before it can determine reachability, fix the diagnostics and rerun **Analyze**.
- **Verify obligations.** **Verify Z3** compiles first, then shows solver progress. Filter by kind or state. **Unresolved** includes open, over-budget and unencoded obligations as well as pending work. The compiler handles **Checker** rows itself. **Unencoded** means there was no solver query. **Cancel verification** stops a pending or running solver job. **Run tier 2** repeats the checks with the second budget. Editing or switching files clears results.
- **Compare builds.** Save all Nitpick drafts first. After confirmation, **-O0/-O2** runs the program twice and compares exit status, stdout, stderr and LLVM IR. A negative exit status denotes a signal. A unique literal exit code can identify a named `failsafe` arm or the `(*)` catch-all. A status that an `exit` outside the arms could also have written names no arm. Both runs can have side effects.
- **Trace a trap.** Load **Trace a division trap (LLDB)** from **Docs**, save it as `trapdemo.npk`, then choose **Traps & Bases → Trace first trap**. Confirm to run the saved program without arguments. Select a frame to jump to its declaration in the entry file. A runaway recursion shows the innermost 128 frames, a count, and the outermost 16. As with build comparison, save all Nitpick drafts first. Anvil checks the saved entry file against the editor revision before running it. See [npkdb](#npkdb) for a command-line example. The same pane converts a number between bases: type a literal in any base (`19`, `-6`, `0FFhex`, `1T01t`, `0D4n`) and copy it back out in another. Every literal it shows is one the compiler reads back as the same value; the last few values of the 64-bit range have none in the balanced bases, and the row says so.
- **Search offline.** Search for a decision such as `D-179` or an exact error code. Choose **Read whole section** to see the text and all subsections. The bundled reference contains 1,564 sections and four examples.
- **Review proposals.** Connect an external client using the [MCP walkthrough](packaging/onboarding/06_inverted_mcp_harness.md). In **Chat & Diffs**, switch threads, follow streamed messages, answer a question with a quick choice and approve or reject edits. A client can ask which file and line you're viewing or reveal a location. Anvil does not generate replies itself. A proposed diff is applied exactly where its hunk headers say: one whose lines are not at the stated line is refused when it is proposed, with the line they are really at, instead of being placed at the nearest match. One that would join two lines into one, by adding text after a last line that has no line ending, is refused as well, and so is a hunk that only adds lines and whose header names two different places for them. Up to 32 proposals can wait for you at once.

Drafts live in this window. Save before closing. The browser remembers your theme and layout. **Reset layout** restores the selected arrangement and keeps drafts. Keep `.nitpick/state/` and `.nitpick/mcp-endpoint.json` out of version control. The MCP bridge finds the daemon through a session file in your runtime directory, which only you can write, and never through the copy in the workspace.

### Configure a workspace

Use **Settings** for profile presets and the effective verification budgets. Profiles are `learner`, `standard`, `formal-strict` and `compiler-hacker`. The workspace file is `.nitpick/ide.toml`. It can override user defaults, subject to the restrictions below on executables, MCP access and the `wildx` refusal. These are the standard defaults.

```toml
profile = "standard"

[verify]
tier1_rlimit = 2000000
tier1_timeout_ms = 5000
tier2_rlimit = 20000000
tier2_timeout_ms = 30000

[mcp_server]
enabled = true
transport = "uds_and_loopback_http"
require_diff_approval = true
await_reply_max_sec = 50
```

The solver limits apply per batch. In this release the workbench runs verification manually even when a profile sets `verify.trigger`. Invalid profile names, triggers, budgets and transports produce errors. Only the user settings file can specify tool paths. A workspace can switch `toolchain.extra_picky_no_wildx` on. It cannot switch it off when your own settings file has it on, or chooses a profile that has it on, whether by setting the key or by choosing a laxer profile. Settings are not saved through a `.nitpick` folder or an `ide.toml` that is a link, and an `ide.toml` marked read-only is left as it is.

Restart the daemon after changing MCP access. Set `enabled = false` to run Anvil without an MCP endpoint, or `transport = "uds_only"` for MCP over a Unix socket only. In socket-only mode the browser still uses loopback HTTP for Anvil, while `nitpickd --mcp` needs no TCP listener. A workspace cannot re-enable MCP or add HTTP access if your user settings prohibit it. Approval is mandatory. The limit for waiting on a reply is configurable from 5 to 55 seconds.

## Editor integrations

Both integrations start `nitpickd --lsp` over stdio. Make the extracted `bin` directory available on the editor's `PATH` or configure the absolute daemon path.

| Feature | What it does |
| --- | --- |
| Compiler diagnostics | With a project folder open and `npkc` available, the file is compiled when you open or save it and the compiler's errors, warnings and notes appear in the editor, each on the file it belongs to. One run per file is in flight at a time. Saving again meanwhile queues one more. When the compiler fails without calling anything an error, a line at the top of the file says that nothing was built. |
| Go to definition | Jumps to the declaration of a function, struct, enum, trait, error, rules set, parameter, local or field. Items are found in open files and anywhere in the project folder. Names are matched by spelling, not by type. A word inside a comment or a string goes nowhere; a name inside a template's `&{ ... }` is code and is found. |
| Completion | Keywords plus the names the current file declares. |
| Hover | An operator shows its row of the Operator Reference with its precedence level. An integer literal shows its value in every base Nitpick has a literal for, and the ternary types that hold it. A name shows your own declaration. A keyword, or a word the reference has a section about, shows the start of that section. A comment, a string and a name nobody declared show nothing. Code inside a template's `&{ ... }` gets the same cards as code anywhere else. |
| Formatting | The same formatter as `npkfmt`, with the project's formatter settings. |
| Lexical diagnostics | Immediate, and the compiler's own: all nine lexer codes, `NITPICK-LEX-001` to `-009`, at the places `npkc` reports them. With quick fixes for unsupported numeric prefixes, compound `Result` guards, `?!` precedence and discarded call results. Every quick fix is tested by applying it. |
| Document symbols | The outline of the current file. Selecting an entry puts the cursor on its name. An `impl` is listed by what it implements, such as `<T: Ord>:Box<T>:Ord`. |
| Workspace symbols | Search declarations across the project, including open drafts, with Ctrl+T in VS Code or `:lua vim.lsp.buf.workspace_symbol("name")` in Neovim. Search ignores case and returns up to 250 matches. |

Compiler diagnostics need a project folder. A loose file, `/` or your home directory gets only the editor features that work without a project. The compiler runs on open and save and respects `toolchain.extra_picky_no_wildx`. Symbol lookup reuses a project index, refreshed on save, on watched changes or at the next lookup after one second. **Inspect Failsafe Source** uses the compiler's latest finished run for the file; before one exists it says so instead of reporting full coverage. Use Anvil for Z3 verification and build comparison.

### VS Code

Install the [VSIX](https://github.com/shaglama/npkide/releases/download/0.0.7/nitpick-vscode-0.0.7.vsix) in VS Code 1.90 or later.

```sh
code --install-extension nitpick-vscode-0.0.7.vsix
```

Set `nitpick.serverPath` if needed, open a `.npk` file and try **Nitpick: Inspect Failsafe Source** from the command palette. Set `nitpick.compilerDiagnostics` to `false` to keep the compiler out of the editor. If the server cannot start, the extension says so and offers the setting. **Nitpick: Restart Language Server** picks up a new path without reloading the window. See the [extension guide](packages/nitpick-vscode/README.md).

### Neovim

Extract the [Neovim plugin](https://github.com/shaglama/npkide/releases/download/0.0.7/neovim-nitpick-0.0.7.tar.gz) into a directory on your package path, such as `~/.local/share/nvim/site/pack/nitpick/start/`. In Neovim 0.10 or later, open a `.npk` file and use `:NitpickDocs`, `:NitpickFailsafe` or `:NitpickFormat`. `K` shows the hover card. A folder with `nitpick.toml`, `.nitpick` or `.git` is taken as the project. To override the default command, add this to `init.lua`.

```lua
require("nitpick").setup({
  cmd = { "/absolute/path/to/nitpickd", "--lsp" },
  compiler_diagnostics = true, -- false keeps the compiler out of the editor
})
```

## Command-line tools

### npkfmt

From the extracted archive, run `./bin/npkfmt --check --diff demo/lesson_01.npk` to preview formatting. The check exits with 0 for clean input, 1 for a proposed change or 2 for an error. Omit both flags to write the file in place. Use `--stdin` for pipelines.

The formatter tidies and does not rewrite. It fixes indentation, the spacing around operators, commas and brackets, trailing spaces and runs of blank lines. It keeps your line breaks, comments, columns you aligned by hand and anything between `// npkfmt: off` and `// npkfmt: on`. Before writing, it checks that the program's tokens are unchanged and refuses the file otherwise.

Those tokens are the compiler's. The formatter's lexer follows `npkc`'s rule for rule: raw strings `r"..."`, block strings `"""..."""`, templates, character literals, every base and type suffix, and all the compound operators. [`scripts/check_lexer_parity.py`](#verify-a-checkout) holds it to that by running the compiler's own lexer beside it. Run over the 4,563 `.npk` files in the Nitpick compiler repository at commit `934cb5c2`, the formatter leaves 4,026 untouched, changes spacing in 537 and refuses none, and the compiler's lexer reads the same tokens from every one of them before and after.

### npkdb

`npkdb --trap program.npk` builds the program without optimisation, runs it under LLDB and prints the chain of Nitpick functions at the first trap, innermost first. Add `--json` for a machine-readable report and pass the program's own arguments after `--`. A stack deeper than 144 frames, as runaway recursion leaves, is printed as its innermost 128 frames, the number left out and its outermost 16.

Try the included example from the extracted archive.

```sh
cp share/nitpick-ide/onboarding/trapdemo.npk demo/
./bin/npkdb --trap demo/trapdemo.npk
```

```text
demo/trapdemo.npk trapped. The call chain, innermost first:
  third   demo/trapdemo.npk:3
  second  demo/trapdemo.npk:7
  main    demo/trapdemo.npk:12
```

With no arguments the divisor is zero. Run `./bin/npkdb --trap demo/trapdemo.npk -- one` to see a normal exit with status 101. Frame lines point to function declarations because the compiler does not yet emit statement locations. Tracing executes the code noninteractively and needs `npkc`, `npkrt.o`, `llc`, `ld.lld` and `lldb-20` or `lldb`.

`npkdb` also offers `--check-lldb-dap`, `--map-ir file.ll` and `--format-value 0x05 tryte`. The archive includes an LLDB Python formatter in `share/nitpick-ide/lldb/`. Stepping through source lines and setting breakpoints in an editor wait on debug information from the compiler.

## Build from source

Use a recent stable Rust toolchain with Cargo, a C compiler, Node.js 24 or newer, npm 10 or newer and Python 3.11 or newer. Run from the repository root on Linux. The offline documentation bundle is checked in.

```sh
cargo build --locked --workspace
npm ci
npm run build
./target/debug/nitpickd --serve-ui --workspace "$PWD/packaging/onboarding" --port 4317
```

Without `--ui-dist`, `nitpickd --serve-ui` serves the bundle that belongs to it: `apps/nitpick-ide/dist` of the checkout whose `target/` holds the program, or `share/nitpick-ide/ui-dist` beside an installed `bin/`. It never takes one from the current directory, since the page it serves carries the workbench token.

For the optional desktop shell, install Electron separately and make `electron` available on `PATH`. Run `npm run start:electron -w @nitpick/ide -- --workspace "$PWD/packaging/onboarding"` after building the UI. The shell looks for `NITPICKD_BIN`, then the local release and debug builds, then `nitpickd` on `PATH`.

### Verify a checkout

Build first. The live integration and browser tests use the compiler, runtime, LLVM tools and Z3. The browser suite uses Chrome at `/usr/bin/google-chrome` by default. Set `CHROME_BIN` to select another Chromium executable.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
npm run typecheck
npm test
npm run verify:contracts
python3 tests/e2e/run_e2e.py
python3 tests/e2e/stdio.py
npm run test:browser
```

To hold the editor's lexer and the formatter to the compiler's own lexer, place a checkout of `nitpick` alongside this repository (or pass `--nitpick`) and run the following. It needs `npkc`, `npkrt.o` and LLVM 20's `llc` and `ld.lld`, and writes nothing into the checkout.

```sh
cargo build --locked -p nitpick-syntax --example lexdump
python3 scripts/check_lexer_parity.py --formatter
python3 scripts/check_lexer_parity.py --fuzz 20000
```

The first run compares every `.npk` file of the compiler repository, this repository's fixtures and lessons and the written cases in `tools/lexer-parity/cases.json`, token by token and diagnostic by diagnostic, then formats each file and checks that the compiler still reads the same tokens. It takes about six minutes. The second damages snippets of those files at random, which is where the nine lexical diagnostics get exercised.

The contract check compares protocol declarations across Rust, TypeScript and JSON Schema. `npm test` also runs Monaco's Nitpick tokenizer. Run `nitpickd --doctor` to check available tools. The API suite reports skipped compiler, solver and native checks. Browser verification needs `npkc` and Z3 and skips the trace when its optional tools are missing.

To exercise installed editors and the optional desktop shell, run the following on Linux. The last two commands use a virtual display. Set `CODE_BIN` or `ELECTRON_BIN` if those programs are outside `PATH`.

```sh
nvim --headless -u NONE -i NONE -n -l tests/e2e/neovim.lua
xvfb-run -a python3 -B tests/e2e/vscode.py
xvfb-run -a node tests/e2e/electron.mjs
```

### Package a release

Build the UI and extension with `npm run build`, then run the following on Linux x86-64.

```sh
cargo build --locked --workspace --release
python3 scripts/package_release.py
(cd release/v0.0.7 && sha256sum --check SHA256SUMS.txt)
```

To refresh the bundled reference material, place read-only checkouts of `nitpick-docs` and `nitpick` alongside this repository and run `python3 scripts/build_docs_bundle.py`, or pass their paths with `--docs` and `--nitpick`. The bundle keeps every section whole and records the commit of each checkout. Rebuild the Rust binaries after changing the bundle.

## License

[GNU Affero General Public License, version 3](LICENSE).
