# Nitpick for VS Code

Edit `.npk` files with syntax highlighting, keyword completion, documentation on hover, document symbols, formatting and quick fixes for unsupported numeric prefixes.

## Setup

1. Download the VSIX and Linux x86-64 archive from the [Anvil releases](https://github.com/shaglama/npkide/releases).
2. Extract the archive and install the VSIX with **Extensions: Install from VSIX...** in VS Code 1.90 or later.
3. Put the extracted `bin` directory on the editor's `PATH` or set `nitpick.serverPath` in user settings to the absolute path of `bin/nitpickd`. A local build of `nitpickd` also works.
4. Open a `.npk` file. If you changed the daemon path after activation, reload the window.

The extension starts `nitpickd --lsp` over stdio. Try **Nitpick: Format with npkfmt** and **Nitpick: Inspect Failsafe Source** from the command palette. Failsafe inspection uses the source in the current document. For compiler reachability, full diagnostics and Z3 verification, open the project in [Anvil](https://github.com/shaglama/npkide#quick-start-on-linux).
