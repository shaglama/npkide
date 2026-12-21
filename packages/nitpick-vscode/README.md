# Nitpick for VS Code

Edit `.npk` files with syntax highlighting, compiler diagnostics on open and save, go to definition, completion of keywords and the names your file declares, hover, document symbols, formatting and quick fixes for unsupported numeric prefixes.

## Setup

1. Download the VSIX and Linux x86-64 archive from the [Anvil releases](https://github.com/shaglama/npkide/releases).
2. Extract the archive and install the VSIX with **Extensions: Install from VSIX...** in VS Code 1.90 or later.
3. Put the extracted `bin` directory on the editor's `PATH` or set `nitpick.serverPath` in user settings to the absolute path of `bin/nitpickd`. A local build of `nitpickd` also works.
4. Open a `.npk` file. If you change the daemon path later, the server restarts by itself. **Nitpick: Restart Language Server** does the same on demand.

The extension starts `nitpickd --lsp` over stdio. If the daemon cannot be started, a message says so and offers the setting. Try **Nitpick: Format with npkfmt** and **Nitpick: Inspect Failsafe Source** from the command palette. Failsafe inspection uses the source in the current document.

## Compiler diagnostics

With a folder open and `npkc` on `PATH` (or named in `NPKC`), the file is compiled when you open or save it and the compiler's errors appear in the editor. An error in another module shows on that module's file. Nothing is compiled while you type, and a single file opened without a folder gets the other features only. Set `nitpick.compilerDiagnostics` to `false` to turn this off.

| Setting | Default | Meaning |
| --- | --- | --- |
| `nitpick.serverPath` | `nitpickd` | Path to the daemon. |
| `nitpick.compilerDiagnostics` | `true` | Compile on open and save and show the compiler's diagnostics. |

**Nitpick: Inspect Failsafe Source** reports reachability from the compiler's latest finished run for the file; before one exists it says so. For Z3 verification and build comparison, open the project in [Anvil](https://github.com/shaglama/npkide#quick-start-on-linux).
