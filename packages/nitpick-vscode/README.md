# Nitpick for VS Code

Open a `.npk` file for syntax highlighting, diagnostics, quick fixes, completion, navigation and formatting with the Anvil language server.

## Setup

1. Download the VSIX and Linux x86-64 archive for the same version from [Anvil releases](https://github.com/shaglama/npkide/releases).
2. Extract the archive and use **Extensions: Install from VSIX...** in VS Code 1.90 or later.
3. Put the extracted `bin` directory on the editor's `PATH` or set `nitpick.serverPath` in user settings to the absolute path of `bin/nitpickd`. A local build of `nitpickd` also works.
4. Open a project folder, then open a `.npk` file. If you change the daemon path, the server restarts automatically. **Nitpick: Restart Language Server** does the same on demand.

The extension starts `nitpickd --lsp` over stdio. If startup fails, the message offers a shortcut to the server path setting.

## Find and edit code

- Press **F12** to go to a declaration. Hover a name to see its signature, a keyword to see its reference section, an operator such as `?!` or `+%` to see its row of the Operator Reference and its precedence, or an integer literal to see its value in every base, balanced ternary and nonary included.
- Press **Ctrl+T** (**Cmd+T** on macOS) to search for workspace symbols by part of a name. These include functions, modules, types, errors and rule sets. Results include unsaved changes in open files. Search matches spelling and ignores case. Narrow a broad query to see beyond the first 250 results.
- Use **Ctrl+Shift+O** (**Cmd+Shift+O** on macOS) for the current file's outline. Completion offers keywords and names declared in that file.
- Use **Quick Fix** to review suggested changes, including replacing a numeric prefix such as `0xFF` with `0FFhexu8`. **Nitpick: Format with npkfmt** uses the project's formatter settings.

Navigation matches names by spelling. The first project folder supplies the on-disk index. Files above 1 MiB, symbolic links and build folders are skipped. The server scans up to 4,000 entries, 24 directory levels and 32 MiB of source.

## Compiler diagnostics

With a folder open and `npkc` available, the language server runs the compiler when you open or save a Nitpick file. This includes unsaved text from other open files. An error in an imported module appears on that module's file. Set `NPKC`, put the compiler on `PATH`, or use the [Anvil user settings](https://github.com/shaglama/npkide#toolchain).

The compiler reads the current workspace profile and `[toolchain].extra_picky_no_wildx` setting on each run. Edit `.nitpick/ide.toml` and save the source again to check a new setting. Lexical diagnostics update as you type. A single file opened without a folder gets only the features independent of the compiler.

**Nitpick: Inspect Failsafe Source** shows reachability in the Nitpick Failsafe output channel. After editing the entry file, save it and wait for compiler diagnostics to refresh before requesting a new inspection. For Z3 verification and build comparison, open the project in [Anvil](https://github.com/shaglama/npkide#quick-start-on-linux).

| Setting | Default | Meaning |
| --- | --- | --- |
| `nitpick.serverPath` | `nitpickd` | Path to the daemon. |
| `nitpick.compilerDiagnostics` | `true` | Compile on open and save and enable failsafe inspection. |
