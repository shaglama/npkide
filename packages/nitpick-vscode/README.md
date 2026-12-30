# Nitpick for VS Code

Open a `.npk` file for syntax highlighting, semantic tokens, diagnostics, quick fixes, completion, navigation, references, rename, folding, failsafe syncing, and formatting with the Anvil language server.

## Setup

1. Download the VSIX and Linux x86-64 archive for the same version from [Anvil releases](https://github.com/shaglama/npkide/releases).
2. Extract the archive and use **Extensions: Install from VSIX...** in VS Code 1.90 or later.
3. Put the extracted `bin` directory on the editor's `PATH` or set `nitpick.serverPath` in user settings to the absolute path of `bin/nitpickd`. A local build of `nitpickd` also works.
4. Open a project folder, then open a `.npk` file. The status bar shows `Nitpick` server health and can be clicked to restart `nitpickd`. Changing `nitpick.serverPath` or `nitpick.compilerDiagnostics` restarts the server automatically.

The extension starts `nitpickd --lsp` over stdio. If startup fails, the message offers a shortcut to the server path setting; correcting it starts the server.

## Find and edit code

- Press **F12** to go to a declaration, or **Shift+F12** to list every use of a name in the project. Placing the cursor on a name marks its uses in the file. Hover a name to see its declaration, where that is and the comment above it, a keyword to see what it does and which section tells more, an operator such as `?!` or `+%` to see its row of the Operator Reference and its precedence, or an integer literal to see its value in every base (balanced ternary and nonary included).
- Press **F2** to rename. The change covers every file of the open folders. It is tried out first, and refused with the reason when a name would then mean something else, when it cannot be told whether a use belongs to the name, or when a file that has to change lies outside the open folders.
- Press **Ctrl+T** (**Cmd+T** on macOS) to search for workspace symbols by part of a name or by the letters its words begin with (`twr` finds `TextWriter`). These include functions, methods, modules, types, variants, errors, constants and rule sets, including unsaved changes in open files. Narrow a broad query to see beyond the first 250 results.
- Use **Ctrl+Shift+O** (**Cmd+Shift+O** on macOS) for the current file's outline, with fields, variants and methods below their type, and code folding on braced blocks and block comments.
- Completion offers what fits the place: the members of a value after a dot, the remaining fields of a struct literal, the variants or errors of a `pick`, labels after `break`, and otherwise every name in reach, the prelude and built-in functions, and the keywords. A name of another file is offered from its third letter and brings its `use` line with it. In a `use "./…"` path, the files and folders there are offered.
- Inside the brackets of a call, the signature shows with the current parameter marked.
- Use **Quick Fix** (`Ctrl+.`) to apply suggested edits, including replacing `0x`/`0b`/`0o` prefixes with Nitpick base suffixes, writing a call whose result is left over the way its function needs, and inserting missing `func:failsafe` arms.
- **Nitpick: Format with npkfmt** (and selection range formatting) uses the project's formatter settings. To have it done on each save, set `"[nitpick]": { "editor.formatOnSave": true }`.
- Semantic tokens colour each name by what it is, and mark `wildMemory`, `fixedBinding`, `limitGuarded`, `neverFails` and `trappingSite` as modifiers that a theme can style.

Names are followed through imports, scopes and types, as the compiler does. All open folders are searched together, and a file outside them with the project it is in: the nearest folder with a `nitpick.toml`, or its own. Symbolic links, hidden folders, `node_modules`, and the folders `target`, `build` and `dist` at the top of a project are skipped, and at most 20,000 source files are read. The file system root and the home folder are never searched; the server says so when one is opened.

## Compiler diagnostics and inspection commands

With `npkc` available, the language server runs the compiler when you open a Nitpick file, when you save it, and after a pause while you type (`toolchain.shadow_debounce_ms` in `.nitpick/ide.toml` or user settings, default 350 ms; set `0` to check only on open and save), including unsaved text from other open files. This works in every open folder, and for a file opened on its own. Errors in imported modules appear on those modules' files. They go when you edit such a file, and when you save it, the open programs that import it and had problems are compiled again. Set `NPKC`, put the compiler on `PATH`, or configure [Anvil user settings](https://github.com/shaglama/npkide#toolchain).

The compiler reads the current workspace profile, `[toolchain].shadow_debounce_ms`, and `[toolchain].extra_picky_no_wildx` setting on each run. Edit `.nitpick/ide.toml` and edit or save the source again to check a new setting. Lexical diagnostics update immediately as you type.

Available commands (when editing a `.npk` file). The reports open in the Nitpick output channel, with the places in the code as links:

- **Nitpick: Format with npkfmt** (`nitpick.format`)
- **Nitpick: Inspect Failsafe Source** (`nitpick.showFailsafe`) — shows the reachable errors and what `failsafe` does with each, missing/dead arms, defer hazards, and witness paths.
- **Nitpick: Sync Missing Failsafe Arms** (`nitpick.syncFailsafe`) — inserts missing `pick (e)` arms with distinct unused exit codes (or scaffolds `func:failsafe` if absent).
- **Nitpick: Inspect Borrows at Cursor** (`nitpick.showBorrows`) — shows the borrows and how long they last, moves, and `wild`/`wildx` findings of the enclosing function.
- **Nitpick: Inspect Limit Rules** (`nitpick.showLimits`) — shows each `Rules<T>` with its interval, whether it allows zero as a struct field needs, and limit diagnostics.
- **Nitpick: Lookup Bundled Docs at Cursor** (`nitpick.lookupDocs`) — shows the section of the bundled reference about the keyword, operator or word under the cursor.
- **Nitpick: Restart Language Server** (`nitpick.restartServer`)

For Z3 verification and build comparison, open the project in [Anvil](https://github.com/shaglama/npkide#quick-start-on-linux).

| Setting | Default | Meaning |
| --- | --- | --- |
| `nitpick.serverPath` | `nitpickd` | Path to the daemon. |
| `nitpick.compilerDiagnostics` | `true` | Compile on open, on save, and after a pause while typing (`toolchain.shadow_debounce_ms`), and enable failsafe inspection. |
