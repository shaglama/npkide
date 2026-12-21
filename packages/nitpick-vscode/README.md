# Nitpick for VS Code

Open a `.npk` file for syntax highlighting, semantic tokens, diagnostics, quick fixes, completion, navigation, references, folding, failsafe syncing, and formatting with the Anvil language server.

## Setup

1. Download the VSIX and Linux x86-64 archive for the same version from [Anvil releases](https://github.com/shaglama/npkide/releases).
2. Extract the archive and use **Extensions: Install from VSIX...** in VS Code 1.90 or later.
3. Put the extracted `bin` directory on the editor's `PATH` or set `nitpick.serverPath` in user settings to the absolute path of `bin/nitpickd`. A local build of `nitpickd` also works.
4. Open a project folder, then open a `.npk` file. The status bar shows `Nitpick` server health and can be clicked to restart `nitpickd`. Changing `nitpick.serverPath` or `nitpick.compilerDiagnostics` restarts the server automatically.

The extension starts `nitpickd --lsp` over stdio. If startup fails, the message offers a shortcut to the server path setting.

## Find and edit code

- Press **F12** to go to a declaration, or **Shift+F12** to find workspace references. Hover a name to see its signature, a keyword to see its reference section, an operator such as `?!` or `+%` to see its row of the Operator Reference and its precedence, or an integer literal to see its value in every base (balanced ternary and nonary included).
- Press **Ctrl+T** (**Cmd+T** on macOS) to search for workspace symbols by part of a name. These include functions, modules, types, errors and rule sets, including unsaved changes in open files. Narrow a broad query to see beyond the first 250 results.
- Use **Ctrl+Shift+O** (**Cmd+Shift+O** on macOS) for the current file's outline, and code folding on braced blocks and block comments.
- Completion offers all 170 Nitpick keywords, all 22 `SystemFailsafeError` names, and declarations across open and indexed workspace files.
- Use **Quick Fix** (`Ctrl+.`) to apply suggested edits, including replacing `0x`/`0b`/`0o` prefixes with Nitpick base suffixes and inserting missing `func:failsafe` arms.
- **Nitpick: Format with npkfmt** (and selection range formatting) uses the project's formatter settings.
- Semantic tokens highlight `nitpick.wildMemory`, `nitpick.fixedBinding`, `nitpick.limitGuarded`, `nitpick.neverFails`, and `nitpick.trappingSite` modifiers.

Navigation matches names by spelling. The first project folder supplies the on-disk index. Files above 1 MiB, symbolic links and build folders are skipped. The server scans up to 4,000 entries, 24 directory levels and 32 MiB of source.

## Compiler diagnostics and inspection commands

With a folder open and `npkc` available, the language server runs the compiler when you open or save a Nitpick file, including unsaved text from other open files. Errors in imported modules appear on those modules' files. Set `NPKC`, put the compiler on `PATH`, or configure [Anvil user settings](https://github.com/shaglama/npkide#toolchain).

The compiler reads the current workspace profile and `[toolchain].extra_picky_no_wildx` setting on each run. Edit `.nitpick/ide.toml` and save the source again to check a new setting. Lexical diagnostics update as you type.

Available commands (when editing a `.npk` file):

- **Nitpick: Format with npkfmt** (`nitpick.format`)
- **Nitpick: Inspect Failsafe Source** (`nitpick.showFailsafe`) — shows reachable errors, missing/dead arms, defer hazards, and witness paths in the Nitpick output channel.
- **Nitpick: Sync Missing Failsafe Arms** (`nitpick.syncFailsafe`) — inserts missing `pick (e)` arms with distinct unused exit codes (or scaffolds `func:failsafe` if absent).
- **Nitpick: Inspect Borrows at Cursor** (`nitpick.showBorrows`) — shows borrow swimlanes, moves, and `wild`/`wildx` findings for the enclosing function.
- **Nitpick: Inspect Limit Rules** (`nitpick.showLimits`) — shows `Rules<T>` intervals, vacant-zero warnings, and limit diagnostics.
- **Nitpick: Lookup Bundled Docs at Cursor** (`nitpick.lookupDocs`) — shows the offline reference card for the token under the cursor.
- **Nitpick: Restart Language Server** (`nitpick.restartServer`)

For Z3 verification and build comparison, open the project in [Anvil](https://github.com/shaglama/npkide#quick-start-on-linux).

| Setting | Default | Meaning |
| --- | --- | --- |
| `nitpick.serverPath` | `nitpickd` | Path to the daemon. |
| `nitpick.compilerDiagnostics` | `true` | Compile on open and save and enable failsafe inspection. |
