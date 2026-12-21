# Anvil · Nitpick IDE

Anvil is a local editor for the [Nitpick programming language](https://github.com/alternative-intelligence-cp/nitpick). Write a `.npk` program, inspect the errors that can reach its `failsafe` handler, and check compiler-generated obligations with Z3. The same Rust daemon, `nitpickd`, serves the browser workbench and provides a language server for VS Code and Neovim.

[Download 0.0.6](https://github.com/shaglama/npkide/releases/tag/0.0.6) · [Editor integrations](#editor-integrations) · [Command-line tools](#command-line-tools) · [Build from source](#build-from-source) · [What changed in 0.0.6](meta/0.0.6.md)

![Anvil showing hello.npk, the compiler diagnostics panel and the reachable failsafe errors](docs/anvil.png)

## Quick start on Linux

The prebuilt archive targets **Linux x86-64 with glibc 2.39 or newer**. Download the [Linux archive](https://github.com/shaglama/npkide/releases/download/0.0.6/npkide-0.0.6-linux-x86_64.tar.gz) and [SHA-256 checksums](https://github.com/shaglama/npkide/releases/download/0.0.6/SHA256SUMS.txt) into the same directory. Run these commands there.

```sh
grep '  npkide-0.0.6-linux-x86_64.tar.gz$' SHA256SUMS.txt | sha256sum --check -
tar -xzf npkide-0.0.6-linux-x86_64.tar.gz
cd npkide-0.0.6-linux-x86_64
mkdir -p demo
cp share/nitpick-ide/onboarding/lesson_01.npk demo/
./bin/anvil --workspace "$PWD/demo" --port 4317
```

Open [127.0.0.1:4317](http://127.0.0.1:4317). The first lesson shows how to handle an error returned by a function. With `npkc` installed, click **Analyze** and look for `lesson_01.EBadInput` in **Failsafe**. Use **Docs** to search for `D-179`, then **Read whole section** to read it with its subsections, or load another example. Stop the daemon with Ctrl+C, which also removes its endpoint and token files. If the port is busy, use `--port 0` and open the address printed in the terminal.

**Use a trusted local workspace.** Anvil binds to IPv4 loopback. The workbench API can write files and run native code, so every call needs a per-start token that only the page Anvil serves carries. A website open in your browser and a connected MCP agent therefore cannot write files or approve diffs; an MCP client approving its own proposal is refused. Other software running on this computer can still fetch that page and read the token, so keep the port private and avoid running Anvil on an untrusted shared host. The compiler and programs run with your account's permissions.

### Toolchain

The archive includes the UI, daemon, formatter, MCP bridge, debugger helpers, grammars and lessons. Editing, formatting and offline documentation work independently of the compiler. Install the [Nitpick toolchain](https://github.com/alternative-intelligence-cp/nitpick/blob/main/INSTALL.md) separately for compiler features.

| Action | Host requirements |
| --- | --- |
| **Analyze** | `npkc` on `PATH` or an absolute executable path in `NPKC` |
| **Verify Z3** | `npkc` and `z3` on `PATH` or the solver path in `Z3` |
| **-O0/-O2** | `npkc`, `npkrt.o` beside the compiler or at `NPKRT_O`, and LLVM 20 tools `llc`, `opt` and `ld.lld` on `PATH` |
| LLDB discovery | `lldb-dap-20` or `lldb-dap` |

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

- **Edit and save.** Switch between `.npk`, `.toml` and `.md` files without losing drafts. Ctrl/Cmd+S saves. Ctrl/Cmd+Shift+S saves a copy under a new name. If a file changed on disk, use **Save as** to preserve your draft or **Reload** to read the disk version. When renaming a Nitpick file, update its `mod:` declaration to match the new filename.
- **Inspect a program.** **Analyze** checks the active buffer in a temporary workspace. Save changes in other modules first. Click a diagnostic to jump to its source. A diagnostic in another workspace file, including one in a subfolder, opens that file at the reported line. Formatting and suggested edits are undoable; Shift+Alt+F formats in the editor and Ctrl+. offers the same fixes there. The **Borrows** pane follows the function around the cursor, and the file list picks up files created outside Anvil. Review generated `failsafe` branches and choose appropriate exit codes before saving.
- **Verify obligations.** **Verify Z3** runs the compiler and solver on demand. Review open obligations separately from discharged ones. The results apply to the current input and solver limits. Editing or switching files clears previous results.
- **Compare builds.** Save first. After confirmation, Anvil builds and executes the program at `-O0` and `-O2`, then compares output and exit status and displays an LLVM IR diff. The pane says which of the two differ and shows what each run wrote to standard error. A signal death is shown as a negative signal number. When a run ends in a `failsafe` arm, the pane names the error that arm handles, such as `lesson_01.EBadInput`. It reads this from the source by exit status, so it names an arm only when nothing else in the program exits with the same status. Both runs can have side effects.
- **Search the docs.** Select **Read whole section** in **Docs** to open the full text and its subsections. Hover in VS Code or Neovim shows a short excerpt.
- **Review proposals.** Connect an external client using the [MCP walkthrough](packaging/onboarding/06_inverted_mcp_harness.md). **Chat & Diffs** shows the default thread with the time of each message and lets you review proposed edits. A connected client can ask which file and line you are looking at, and can point the editor at a location. Anvil does not generate replies itself.

Drafts live in the current window. Save before closing. The selected theme and layout are remembered in this browser; **Reset layout** restores the selected arrangement without discarding drafts. The workspace profile is stored in `.nitpick/ide.toml`, with optional user defaults in `$XDG_CONFIG_HOME/nitpick-ide/config.toml` (normally `~/.config/nitpick-ide/config.toml`). Keep `.nitpick/state/` and `.nitpick/mcp-endpoint.json` out of version control.

## Editor integrations

Both integrations start `nitpickd --lsp` over stdio. Make the extracted `bin` directory available on the editor's `PATH` or configure the absolute daemon path.

| Feature | What it does |
| --- | --- |
| Compiler diagnostics | With a project folder open and `npkc` available, the file is compiled when you open or save it and the compiler's errors appear in the editor, each on the file it belongs to. |
| Go to definition | Jumps to the declaration of a function, struct, enum, trait, error, rules set, parameter, local or field. Items are found in open files and anywhere in the project folder. Names are matched by spelling, not by type. |
| Completion | Keywords plus the names the current file declares. |
| Hover | Your own declaration first. The offline documentation card for language keywords and diagnostic codes otherwise. |
| Formatting | The same formatter as `npkfmt`, with the project's formatter settings. |
| Lexical diagnostics | Immediate, including unterminated literals, with quick fixes for unsupported numeric prefixes, compound `Result` guards, `?!` precedence and discarded call results. Every quick fix is tested by applying it. |
| Document symbols | The outline of the current file. |

Compiler diagnostics need a folder: a single loose file, or a folder that is `/` or your home directory, gets the other features only. They refresh on open and on save, never while you type. **Inspect Failsafe Source** uses the compiler's latest finished run for the file; before one exists it says so instead of reporting full coverage. Use Anvil for Z3 verification and build comparison.

### VS Code

Install the [VSIX](https://github.com/shaglama/npkide/releases/download/0.0.6/nitpick-vscode-0.0.6.vsix) in VS Code 1.90 or later.

```sh
code --install-extension nitpick-vscode-0.0.6.vsix
```

Set `nitpick.serverPath` if needed, open a `.npk` file and try **Nitpick: Inspect Failsafe Source** from the command palette. Set `nitpick.compilerDiagnostics` to `false` to keep the compiler out of the editor. If the server cannot start, the extension says so and offers the setting. **Nitpick: Restart Language Server** picks up a new path without reloading the window. See the [extension guide](packages/nitpick-vscode/README.md).

### Neovim

Extract the [Neovim plugin](https://github.com/shaglama/npkide/releases/download/0.0.6/neovim-nitpick-0.0.6.tar.gz) into a directory on your package path, such as `~/.local/share/nvim/site/pack/nitpick/start/`. In Neovim 0.10 or later, open a `.npk` file and use `:NitpickDocs`, `:NitpickFailsafe` or `:NitpickFormat`. To override the default command, add this to `init.lua`.

```lua
require("nitpick").setup({
  cmd = { "/absolute/path/to/nitpickd", "--lsp" },
  compiler_diagnostics = true, -- false keeps the compiler out of the editor
})
```

## Command-line tools

### npkfmt

From the extracted archive, run `./bin/npkfmt --check --diff demo/lesson_01.npk` to preview formatting. The check exits with 0 for clean input, 1 for a proposed change or 2 for an error. Omit both flags to write the file in place. Use `--stdin` for pipelines.

The formatter tidies and does not rewrite. It fixes indentation, the spacing around operators, commas and brackets, trailing spaces and runs of blank lines. It keeps your line breaks, comments, columns you aligned by hand and anything between `// npkfmt: off` and `// npkfmt: on`. Before writing, it checks that the program's tokens are unchanged and refuses the file otherwise. Run over the 4,563 `.npk` files in the Nitpick compiler repository, it leaves 4,025 untouched and refuses none.

### npkdb

`npkdb --trap program.npk` builds the program without optimisation, runs it under LLDB and prints the chain of Nitpick functions at the first trap, innermost first. Add `--json` for a machine-readable report and pass the program's own arguments after `--`.

```text
$ npkdb --trap demo/trap.npk
demo/trap.npk trapped. The call chain, innermost first:
  third   demo/trap.npk:5
  second  demo/trap.npk:9
  main    demo/trap.npk:14
```

The compiler emits no debug information yet, so each line is where the function is declared, not the statement that trapped. The command runs the program, so use it on code you trust. It needs `npkc`, `npkrt.o`, `llc`, `ld.lld` and `lldb`.

`npkdb` also offers `--check-lldb-dap`, `--map-ir file.ll` and `--format-value 0x05 tryte`. The archive includes an LLDB Python formatter in `share/nitpick-ide/lldb/`. Stepping through source lines and setting breakpoints in an editor wait on debug information from the compiler.

## Build from source

Use a recent stable Rust toolchain with Cargo, a C compiler, Node.js 24 or newer, npm 10 or newer and Python 3.11 or newer. Run from the repository root on Linux. The offline documentation bundle is checked in.

```sh
cargo build --locked --workspace
npm ci
npm run build
./target/debug/nitpickd --serve-ui --workspace "$PWD/packaging/onboarding" --port 4317
```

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

With Neovim installed, run `nvim --headless -u NONE -i NONE -n -l tests/e2e/neovim.lua`. The contract check compares protocol declarations across Rust, TypeScript and JSON Schema. The live tests exercise implemented operations. `npm test` includes a check that runs the editor's Nitpick grammar through Monaco's own tokenizer. Tests that need `npkc`, Z3, LLVM or LLDB skip themselves when the tool is missing, and `run_e2e.py` prints each group of checks it skipped. Run `nitpickd --doctor` first to know what a green run covered.

### Package a release

Build the UI and extension with `npm run build`, then run the following on Linux x86-64.

```sh
cargo build --locked --workspace --release
python3 scripts/package_release.py
(cd release/v0.0.6 && sha256sum --check SHA256SUMS.txt)
```

To refresh the bundled reference material, place read-only checkouts of `nitpick-docs` and `nitpick` alongside this repository and run `python3 scripts/build_docs_bundle.py`, or pass their paths with `--docs` and `--nitpick`. The bundle keeps every section whole and records the commit of each checkout. Rebuild the Rust binaries after changing the bundle.

## License

[GNU Affero General Public License, version 3](LICENSE).
