# Anvil · Nitpick IDE

Anvil is a local editor for the [Nitpick programming language](https://github.com/alternative-intelligence-cp/nitpick). Write a `.npk` program, inspect the errors that can reach its `failsafe` handler, and check compiler-generated obligations with Z3. The same Rust daemon, `nitpickd`, serves the browser workbench and provides a language server for VS Code and Neovim.

[Download 0.0.2](https://github.com/shaglama/npkide/releases/tag/0.0.2) · [Editor integrations](#editor-integrations) · [Build from source](#build-from-source) · [Design decisions and limitations](meta/0.0.2.md)

![Anvil showing hello.npk, the compiler diagnostics panel and the reachable failsafe errors](docs/anvil.png)

## Quick start on Linux

The prebuilt archive targets **Linux x86-64 with glibc 2.39 or newer**. Download the [Linux archive](https://github.com/shaglama/npkide/releases/download/0.0.2/npkide-0.0.2-linux-x86_64.tar.gz) and [SHA-256 checksums](https://github.com/shaglama/npkide/releases/download/0.0.2/SHA256SUMS.txt) into the same directory. Run these commands there.

```sh
grep '  npkide-0.0.2-linux-x86_64.tar.gz$' SHA256SUMS.txt | sha256sum --check -
tar -xzf npkide-0.0.2-linux-x86_64.tar.gz
cd npkide-0.0.2-linux-x86_64
mkdir -p demo
cp share/nitpick-ide/onboarding/lesson_01.npk demo/
./bin/anvil --workspace "$PWD/demo" --port 4317
```

Open [127.0.0.1:4317](http://127.0.0.1:4317). The first lesson shows how to handle an error returned by a function. With `npkc` installed, click **Analyze** and look for `lesson_01.EBadInput` in **Failsafe**. Use **Docs** to search for `D-179` or load another example. Stop the daemon with Ctrl+C. If the port is busy, use `--port 0` and open the address printed in the terminal.

**Use a trusted local workspace.** Anvil binds to IPv4 loopback. The workbench API can write files and run native code, and does not require an MCP token. Keep the port private and avoid running it on an untrusted shared host. The compiler and programs run with your account's permissions.

### Toolchain

The archive includes the UI, daemon, formatter, MCP bridge, debugger helpers, grammars and lessons. Editing, formatting and offline documentation work independently of the compiler. Install the [Nitpick toolchain](https://github.com/alternative-intelligence-cp/nitpick/blob/main/INSTALL.md) separately for compiler features.

| Action | Host requirements |
| --- | --- |
| **Analyze** | `npkc` on `PATH` or an absolute executable path in `NPKC` |
| **Verify Z3** | `npkc` and `z3` on `PATH` or the solver path in `Z3` |
| **-O0/-O2** | `npkc`, `npkrt.o` beside the compiler or at `NPKRT_O`, and LLVM 20 tools `llc`, `opt` and `ld.lld` on `PATH` |
| LLDB discovery | `lldb-dap-20` or `lldb-dap` |

Run `./bin/nitpickd --doctor` to check the host, or add `--json` for a machine-readable report. The exit status covers the compiler, runtime object and LLVM tools. Check the individual Z3 result before verifying. The probes for IKOS, Ollama, the package builder and LLDB are optional.

## Working in Anvil

- **Edit and save.** Switch between `.npk`, `.toml` and `.md` files without losing drafts. Ctrl/Cmd+S saves. Ctrl/Cmd+Shift+S saves a copy under a new name. If a file changed on disk, use **Save as** to preserve your draft or **Reload** to read the disk version. When renaming a Nitpick file, update its `mod:` declaration to match the new filename.
- **Inspect a program.** **Analyze** checks the active buffer in a temporary workspace. Save changes in other modules first. Click a diagnostic to jump to its source. Formatting and suggested edits are undoable. Review generated `failsafe` branches and choose appropriate exit codes before saving.
- **Verify obligations.** **Verify Z3** runs the compiler and solver on demand. Review open obligations separately from discharged ones. The results apply to the current input and solver limits. Editing or switching files clears previous results.
- **Compare builds.** Save first. After confirmation, Anvil builds and executes the program at `-O0` and `-O2`, then compares output and exit status and displays an LLVM IR diff. Both runs can have side effects.
- **Review proposals.** Connect an external client using the [MCP walkthrough](packaging/onboarding/06_inverted_mcp_harness.md). **Chat & Diffs** shows the default thread and lets you review proposed edits. Anvil does not generate replies itself.

Drafts live in the current window. Save before closing. **Reset layout** restores the selected arrangement without discarding drafts. The workspace profile is stored in `.nitpick/ide.toml`, with optional user defaults in `$XDG_CONFIG_HOME/nitpick-ide/config.toml` (normally `~/.config/nitpick-ide/config.toml`). Keep `.nitpick/state/` and `.nitpick/mcp-endpoint.json` out of version control.

## Editor integrations

Both integrations start `nitpickd --lsp` over stdio. Make the extracted `bin` directory available on the editor's `PATH` or configure the absolute daemon path. Language features include keyword completion, document symbols, documentation hover, formatting and lexical diagnostics with quick fixes. Use Anvil for compiler diagnostics and Z3 verification.

### VS Code

Install the [VSIX](https://github.com/shaglama/npkide/releases/download/0.0.2/nitpick-vscode-0.0.2.vsix) in VS Code 1.90 or later.

```sh
code --install-extension nitpick-vscode-0.0.2.vsix
```

Set `nitpick.serverPath` if needed, open a `.npk` file and try **Nitpick: Inspect Failsafe Source** from the command palette. See the [extension guide](packages/nitpick-vscode/README.md).

### Neovim

Extract the [Neovim plugin](https://github.com/shaglama/npkide/releases/download/0.0.2/neovim-nitpick-0.0.2.tar.gz) into a directory on your package path, such as `~/.local/share/nvim/site/pack/nitpick/start/`. In Neovim 0.11 or later, open a `.npk` file and use `:NitpickDocs`, `:NitpickFailsafe` or `:NitpickFormat`. To override the default command, add this to `init.lua`.

```lua
require("nitpick").setup({ cmd = { "/absolute/path/to/nitpickd", "--lsp" } })
```

## Command-line tools

From the extracted archive, run `./bin/npkfmt --check --diff demo/lesson_01.npk` to preview formatting. The check exits with 0 for clean input, 1 for a proposed change or 2 for an error. Omit both flags to write the file in place. Use `--stdin` for pipelines.

`npkdb` offers `--check-lldb-dap`, `--map-ir file.ll` and `--format-value 0x05 tryte`. The archive includes an LLDB Python formatter in `share/nitpick-ide/lldb/`. Interactive debugging is outside the scope of this release.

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

With Neovim installed, run `nvim --headless -u NONE -i NONE -n -l tests/e2e/neovim.lua`. The contract check compares protocol declarations across Rust, TypeScript and JSON Schema. The live tests exercise implemented operations.

### Package a release

Build the UI and extension with `npm run build`, then run the following on Linux x86-64.

```sh
cargo build --locked --workspace --release
python3 scripts/package_release.py
(cd release/v0.0.2 && sha256sum --check SHA256SUMS.txt)
```

To refresh the bundled reference material, place read-only checkouts of `nitpick-docs` and `nitpick` alongside this repository and run `python3 scripts/build_docs_bundle.py`. Rebuild the Rust binaries after changing the bundle.

## License

[GNU Affero General Public License, version 3](LICENSE).
