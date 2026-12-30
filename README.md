# Anvil · Nitpick IDE

Anvil is a local editor for the [Nitpick programming language](https://github.com/alternative-intelligence-cp/nitpick). Write a `.npk` program, inspect the errors that can reach its `failsafe` handler, and check compiler-generated obligations with Z3. The same Rust daemon, `nitpickd`, serves the browser workbench and provides a language server for VS Code and Neovim.

[Download 0.1.1](https://github.com/shaglama/npkide/releases/tag/0.1.1) · [Editor integrations](#editor-integrations) · [Command-line tools](#command-line-tools) · [Build from source](#build-from-source) · [What changed in 0.1.1](meta/0.1.1.md) and [since then](meta/unreleased.md)

![Anvil showing the Files and Git sidebar, open editor tabs for src/hello.npk, the compiler diagnostics and Terminal dock, and reachable failsafe errors](docs/anvil.png)

## Quick start on Linux

If the 0.1.1 downloads are not yet published, [build this checkout](#build-from-source) or use the [latest published release](https://github.com/shaglama/npkide/releases/latest) with its own instructions.

The prebuilt archive targets **Linux x86-64 with glibc 2.39 or newer**. Download the [Linux archive](https://github.com/shaglama/npkide/releases/download/0.1.1/npkide-0.1.1-linux-x86_64.tar.gz) and [SHA-256 checksums](https://github.com/shaglama/npkide/releases/download/0.1.1/SHA256SUMS.txt) into the same directory. Run these commands there.

```sh
grep '  npkide-0.1.1-linux-x86_64.tar.gz$' SHA256SUMS.txt | sha256sum --check -
tar -xzf npkide-0.1.1-linux-x86_64.tar.gz
cd npkide-0.1.1-linux-x86_64
mkdir -p demo
cp share/nitpick-ide/onboarding/lesson_01.npk demo/
./bin/anvil --workspace "$PWD/demo" --port 4317
```

Open the address `nitpickd` prints after **Open Anvil**. It ends in `#token=` and a key made for this run, and the page asks for that address if you open the port without it. The first lesson shows how to handle an error returned by a function. With `npkc` installed, click **Analyze** and look for `lesson_01.EBadInput` in **Failsafe**. Use **Docs** to search for `D-179`, then **Read whole section** to read it with its subsections, or load another example. Stop the daemon with Ctrl+C, which also removes its endpoint and token files. If the port is busy, use `--port 0` and `nitpickd` picks a free one. It refuses to serve `/`, your home folder or a folder that holds it.

**Use a trusted local workspace.** Anvil listens on IPv4 loopback. Saving, approving diffs and running code need a workbench token made at each start. `nitpickd` prints it as part of the **Open Anvil** address, the browser tab keeps it until you close the tab, and the page served on the port does not contain it. An MCP bearer alone cannot authorize these operations. That is not a wall against programs running as you: one that can read `nitpickd`'s output, its memory or your browser's data can take the token. The page refuses to be shown inside another site's frame, so a web page cannot lay it under your pointer to collect a click. Keep the port private, review your client's own permissions and avoid untrusted shared hosts. Compilers and native programs run with your account's permissions.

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
npkg_path    = "/opt/nitpick/bin/npkg"
```

These keys are read from your user file only. A `[toolchain]` table in a workspace's `.nitpick/ide.toml` does not choose which programs run, so opening someone else's project cannot point Anvil at a program inside it.

Z3 4.16 is the tested solver. Older solvers that do not know the `lp.dio` option, such as 4.8.12, are detected and used without it. A compiler run is stopped after 120 seconds. Set `NITPICK_NPKC_TIMEOUT_SECS` to change the limit.

## Working in Anvil

- **Explore and organize files.** The **Files** pane on the left shows your workspace as a collapsible folder tree, listing all project files and empty folders (excluding `.git`, `.nitpick`, `node_modules`, and top-level build outputs). Filter by path, click to open any text file (binary and >4 MiB files report a clear message instead of garbling the editor), and see unsaved dots, Git status badges (`M`, `A`, `D`, `?`, `!`), and per-file error or warning counts rolled up onto collapsed folders. Create new files or folders at the root or inside any folder, rename or move entries with **F2** or drag-and-drop, and delete files or folders with confirmation. When you rename or move a `.npk` file (or a folder containing `.npk` files), Anvil offers to update `mod:` headers, `use`/`mod:` import lines and the `[build] entry` of `nitpick.toml` across the project—applying edits cleanly to saved files and as undoable edits to open drafts.
- **Run commands in an integrated terminal.** Switch to the **Terminal** pane in the bottom dock (or press ``Ctrl+` `` to toggle focus between the editor and terminal) to open an interactive shell in the workspace folder. Start multiple shells with **+ Shell**, clear, restart, or kill them, and resize or reset the layout without losing running shells or scrollback. Terminal sessions require the workbench token and single-use loopback WebSocket tickets, never expose the workbench token to the shell environment, and are never accessible to connected MCP agents. A shell runs until it ends, you kill it or `nitpickd` stops, also while another one is in view or the page is closed. One window at a time has a shell; click its tab to take it over. **Kill** and stopping `nitpickd` end the shell and the program in front; what you sent to the background with `nohup` goes on.
- **Review and commit with Git.** When the workspace is inside a Git repository, the status bar displays the current branch (with ahead/behind and changed-file counts) and opens the **Git** pane beside **Files**. Inspect staged, unstaged, untracked, and conflicted files plus a collapsible **Recent Commits** log, click any file to compare it side by side (or inline) in Monaco's diff viewer with Nitpick highlighting, stage or unstage individual files or all changes, discard working-tree changes after confirmation, commit (Ctrl/Cmd+Enter), create or switch branches, and pull or push with configured remotes. When a subfolder of a repository is served, staged files outside it are named for confirmation before committing, and the daemon verifies that no new outside files were staged meanwhile. A pull that stops on conflicts lists the files; edit and save each, mark it resolved with **+**, and commit to finish the merge. All Git actions require the workbench token, run non-interactively (`GIT_TERMINAL_PROMPT=0`, and `ssh` in batch mode unless you set `core.sshCommand` or `GIT_SSH_COMMAND`, so keys with a passphrase have to be in your `ssh-agent`), exclude `.nitpick/mcp-endpoint.json` from staging, and are never exposed to MCP agents.
- **Edit and save.** Open files appear in a compact tab bar above the editor (with dirty dots, duplicate-name disambiguation, and one-click or middle-click close) so you can switch between buffers without losing drafts, the cursor or the undo history. What you have not saved is there again when you open the project the next time, and undo still leads back to the text on disk. Ctrl/Cmd+S saves, Ctrl/Cmd+Alt+S saves every changed file, and Ctrl/Cmd+Shift+S saves a copy. Saving a Nitpick file formats it, as one step that undo takes back. A file that was laid out in another way when you opened it stays so, until you press **Format** once; **Format on save** in **Settings** turns all of it off. When another program, such as an agent, writes a file you have open, Anvil shows its new text, and undo brings the old one back. If you had changed the file yourself, your edits stay, the status line says **changed on disk**, and saving asks before it writes over the other text; **Reload** takes the disk version. A file deleted on disk stays open as a draft, and is an ordinary file again when it comes back, as after a change of branch and back. Use **Discard draft** to drop a never-saved scratch file after confirmation. For a Nitpick file, match its `mod:` declaration to its filename.
- **Write with suggestions.** Completion offers what fits the place: members after a dot, the remaining fields of a struct literal, the variants of a `pick`, and otherwise the names in reach. A name of another file brings its `use` line with it. Between the parentheses of a call you see the function's signature with the current parameter marked. Each name is coloured by what it is. Ctrl/Cmd+/ turns lines into comments and back, F1 lists every editor command, and Ctrl+M (Ctrl+Shift+M on a Mac) lets the Tab key leave the editor.
- **Follow a name or search text.** F12 or Ctrl/Cmd+click goes to its declaration, in any file of the project. **←** and **→** go back and forward, as do Alt+Left and Alt+Right (Ctrl+- and Ctrl+Shift+- on a Mac). Shift+F12 lists every use in the **Find** pane. Ctrl/Cmd+P finds files and declarations by a part of their name, Ctrl/Cmd+Shift+F searches literal text across all workspace files and unsaved drafts (with match-case `Aa` and whole-word `ab` toggles), Ctrl/Cmd+Shift+O lists the declarations of the open file, and Ctrl+G goes to a line.
- **Rename.** F2 changes a name everywhere in the project, or nothing at all. The change is tried out first. It is refused, with the reason, when a name in one of the places would then mean something else, when two declarations would be called alike that may not be, or when a file that has to change lies outside the project or is only half written. The changed files are not saved yet, so you can look at them, undo each, or save them together.
- **Inspect a program.** With `npkc` available, Anvil checks the active file automatically when you open it and after a brief pause while you type (`toolchain.shadow_debounce_ms`, default 350 ms; `0` turns live checks off), including every unsaved Nitpick module in this window. If a program takes more than 10 seconds to compile, it waits for a save instead. The compiler sees a temporary copy, so drafts stay out of your project's files and out of the MCP buffer store. Diagnostics and squiggles move along with your edits until newer results arrive, and the status bar shows the count without stealing focus or switching panes. **Analyze** checks immediately and opens **Problems** and **Failsafe**. The compiler's warnings and notes are shown as such, beside its errors; when it refuses a program without calling anything an error, the first line says that nothing was built. Click a diagnostic to open the affected file at the reported line, or use its **Docs** button to look up the error code. Shift+Alt+F formats the file, Ctrl/Cmd+K Ctrl/Cmd+F the selected lines, and Ctrl+. shows fixes. All of them can be undone.
- **Read a sigil, a keyword or a number.** Rest the pointer on an operator such as `?!`, `?|`, `_^`, `=>!` or `+%` for its row of the Operator Reference and its precedence level, and on any of the 170 keywords for what it does, often with an example. Your `main` and `failsafe` show how you declared them and what the language does with them. **Read on in the Docs pane** below such a card opens the section it comes from. Rest the pointer on an integer literal for its value in decimal, hexadecimal, binary, octal, balanced ternary and balanced nonary, and which of `trit`, `nit`, `tryte` and `nyte` can hold it. Comments and strings show nothing, while code inside a template's `&{ ... }` is read as code.
- **Review errors, borrows and rules.** **Failsafe** shows the errors that can reach your handler, the arms that nothing reaches, the calls that lead to each failure, and the traps that would skip a `defer`. It adds the missing branches to the `pick` in your `failsafe`, each with an exit status that is not in use yet, or writes the whole `func:failsafe` when there is none. A file without `main` needs no `failsafe`; for it the pane lists the errors that a program using the file has to name. **Borrows** follows the function around the cursor, or shows the one you pick, with its claims, its moves, `wild` memory that is never freed and `wildx` violations. While you edit, that is read from the text; after **Analyze** the compiler's own reports take over. **Limits** shows the range each rule allows, tries a value of yours on it and checks `sub ⊆ super` for two rules. It says whether a struct field can have the rule, or that it could not read a clause.
- **Verify obligations.** By default (`verify.trigger = "on_save"`), Anvil verifies proof obligations with Z3 automatically after each save once the program compiles; set `"on_type"` to verify with every check, or `"manual"` to verify only when you press **Verify Z3** or **Run Z3**. Z3 checks several functions at a time and shows each verdict as it comes. Unresolved rows stand first, and each opens its line in its own file. Filter by kind or state: **Unresolved** includes open, over-budget and unencoded obligations as well as pending work. An open row shows the values Z3 found against it, and its **Repro** button writes a small `.npk` program that declares them and compiles as it is. The call to your function is yours to add. The compiler handles **Checker** rows itself. **Unencoded** means there was no solver query. In **Failsafe**, the divisions that Z3 has shown can never fail are marked **Proven safe**. **Cancel verification** stops a pending or running solver job, and editing the text or closing the page stops it as well. **Run tier 2** repeats the checks with the second budget. Verdicts are remembered across restarts, in your own state folder and never in the project, so that asking again is quick.
- **Compare builds.** Save all Nitpick drafts first. After confirmation, **-O0/-O2** builds the program twice, runs both and compares exit status, stdout and stderr in full. It says what differs, shows the first line where two outputs part, and below them how the LLVM IR of the two builds differs. Each run starts in an empty folder of its own with nothing on stdin, so neither sees what the other wrote; what they do elsewhere is real. A negative exit status denotes a signal. A unique literal exit code can identify a named `failsafe` arm or the `(*)` catch-all; a status that an `exit` outside the arms could also have written names no arm.
- **Trace a trap.** Load **Trace a division trap (LLDB)** from **Docs**, save it as `trapdemo.npk`, then choose **Traps & Bases → Trace first trap**. Confirm to run the saved program in the project's folder. The pane names the error and the exact line that raised it, then each `relay` or `?!` the failure went through, and then the chain of calls. Each is a link; those of the call chain lead to where the function is declared. A machine fault, such as a bad pointer, comes with its signal and address. A runaway recursion shows the innermost 128 frames, a count, and the outermost 16. See [npkdb](#npkdb) for the same on the command line.
- **Give a program arguments.** Both panes that run your program take its arguments as a shell would: blanks separate them, and quotes keep blanks. LLDB would evaluate text between backticks, so Trace refuses an argument that holds one; **-O0/-O2** takes it as it is.
- **Convert a number.** **Traps & Bases** also takes a literal in any base (`19`, `-6`, `0FFhex`, `1T01t`, `0D4n`) and writes it in decimal, hexadecimal, binary, octal, balanced ternary and balanced nonary.
- **Search offline.** The **Docs** pane takes what you would ask: a keyword, an operator such as `?!`, a few words such as `borrow a string`, an error code in full or as `REACH-002`, or a decision such as `D-179`. The tutorial, the references and the safety architecture come before the record of design decisions. Choose **Read whole section** to see the text and all subsections; a link to another document opens it in the pane. The bundled reference contains 1,573 sections and four examples.
- **Review proposals.** Connect an external client using the [MCP walkthrough](packaging/onboarding/06_inverted_mcp_harness.md). In **Chat & Diffs**, switch or create threads, follow streamed messages, answer a question with a quick choice and approve or reject edits (with optional feedback). What agents write is shown formatted, and a link such as `[parse](src/parse.npk#L12)` opens that line. Pictures are not loaded. A proposed diff applies only where its hunk headers say, never joining two lines, and up to 32 proposals can wait at once. Enter sends your message and Shift+Enter starts a new line; what you typed stays when you switch threads or reset the layout. A client can ask which file and line you're viewing or reveal a location. While you are typing, the status line offers that location and your cursor stays where it is. Anvil does not generate replies itself.

Unsaved changes outlive the page. They are stored a moment after you type, so you can close the tab or the window, reload it or restart `nitpickd`, and go on where you were. A file that another program changed or deleted meanwhile opens with your changes and says so. When changes could not be stored, because `nitpickd` does not answer or because another window has other changes to the same file, the status line says how many are **only in this window**, and closing it asks first.

An open tab survives a stop of `nitpickd` as well: start it again on the same port and open its new address in the same tab. If that address serves another project by then, a page with unsaved changes keeps them and says which project it is; a page without any goes over to it.

The browser remembers your theme and layout. **Reset layout** restores the selected arrangement and keeps drafts. Chat history, unsaved changes and the proof cache live in `$XDG_STATE_HOME/nitpick-ide/` (normally `~/.local/state/nitpick-ide/`), in one private folder per project. Anvil 0.0.8 and earlier kept the history and the cache in the project's `.nitpick/state/`; that folder is no longer read, and you can delete it. Keep `.nitpick/mcp-endpoint.json` out of version control. The MCP bridge finds the daemon through a session file in your runtime directory, which only you can write, and never through the copy in the workspace.

### Configure a workspace

Use **Settings** for profile presets and the effective verification budgets. Profiles are `learner`, `standard`, `formal-strict` and `compiler-hacker`. The workspace file is `.nitpick/ide.toml`. It can override user defaults, subject to the restrictions below on executables, MCP access and the `wildx` refusal. These are the standard defaults.

```toml
profile = "standard"

[toolchain]
shadow_debounce_ms = 350

[formatter]
format_on_save = true
max_width = 100
indent_spaces = 4

[verify]
trigger = "on_save"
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

The solver limits apply to each check on its own: `tier1_rlimit` counts Z3's own steps, and `tier1_timeout_ms` the time that the solver works on the check, not the time it waits for a processor. A check that uses up either counts as over budget, and the rest go on. After ten checks of one function that ran out of time, the ones behind them are left too. Several functions are checked at once, on half of your machine's threads and at most eight; the environment variable `NITPICK_Z3_JOBS` sets another number. `format_on_save` is about saving in Anvil; other editors have [an option of their own](#editor-integrations). `toolchain.shadow_debounce_ms` sets how long (50 to 5000 ms, or `0` to disable live checking) Anvil and `nitpickd --lsp` wait after the last key before running the compiler; programs that take more than 10 seconds to compile wait for a save. `verify.trigger` chooses when Anvil runs Z3 (`"on_save"`, `"on_type"`, or `"manual"`). All three can be changed in **Settings**. An unknown profile, trigger or transport, a budget out of range, and a misspelled key or table such as `[mcp]` are errors that name the file: Anvil does not start with them, and does not guess. Only the user settings file can specify tool paths. A workspace can switch `toolchain.extra_picky_no_wildx` on. It cannot switch it off when your own settings file has it on, or chooses a profile that has it on, whether by setting the key or by choosing a laxer profile. Settings are not saved through a `.nitpick` folder or an `ide.toml` that is a link, and an `ide.toml` marked read-only is left as it is. Run `nitpickd --print-config --workspace PATH` to see the settings that apply to a folder, as JSON.

Restart the daemon after changing MCP access. Set `enabled = false` to run Anvil without an MCP endpoint, or `transport = "uds_only"` for MCP over a Unix socket only. In socket-only mode the browser still uses loopback HTTP for Anvil, while `nitpickd --mcp` needs no TCP listener. A workspace cannot re-enable MCP or add HTTP access if your user settings prohibit it. Approval is mandatory. The limit for waiting on a reply is configurable from 5 to 55 seconds.

## Editor integrations

Both integrations start `nitpickd --lsp` over stdio. Make the extracted `bin` directory available on the editor's `PATH` or configure the absolute daemon path.

| Feature | What it does |
| --- | --- |
| Compiler diagnostics | With `npkc` available, the file is compiled on open, on save, and after a pause while you type (`toolchain.shadow_debounce_ms`, default 350 ms; `0` checks only on open and save), and the compiler's errors, warnings and notes appear in the editor, each on the file it belongs to. One run per file is in flight at a time (saving again queues one more), bounded across files by a 2-slot permit pool. An open program with problems is compiled again when you save a file it imports. When the compiler fails without calling anything an error, a line at the top of the file says that nothing was built. |
| Go to definition & references | Jumps to declarations (**F12**), lists every use in the project (**Shift+F12**) and marks the uses in the file. Names are followed through imports, scopes and types, as the compiler does, so two things with the same name are kept apart. Comments and strings stay quiet; names inside a template's `&{ ... }` are read as code. |
| Rename | Changes a name everywhere in the open folders (**F2**). The change is tried out first, and refused with the reason when a name would then mean something else, when it cannot be told whether a use belongs to the name, or when a file that has to change lies outside the open folders. |
| Completion | What fits the place: members after a dot, the remaining fields of a struct literal, the variants or errors of a `pick`, labels after `break`, files in a `use "./…"`, and otherwise the names in reach, the prelude and built-in functions, and all 170 keywords. A name of another file brings its `use` line with it. |
| Signature help | The signature of the function being called, with the current parameter marked. |
| Hover | An operator shows its row of the Operator Reference with its precedence level. An integer literal shows its value in every base Nitpick has a literal for, and the ternary types that hold it. A name shows its declaration, where that is, and the comment above it. Each of the 170 keywords shows what it does, often with an example, and the section to read on in; `main` and `failsafe` show the same below their declaration. Comments, strings, and undeclared names show nothing, while code inside `&{ ... }` gets full cards. |
| Formatting & folding | Formats the document, or only the selected lines, as `npkfmt` does. Both guides show how to have it done on each save. Only the space that is wrong is replaced, so the cursor, marks and breakpoints stay with their code. Braced blocks and block comments can be folded. |
| Semantic tokens | Each name coloured by what it is (function, method, struct, variant, field, parameter and so on), and the modifiers `wildMemory`, `fixedBinding`, `limitGuarded`, `neverFails` and `trappingSite` for themes to style. |
| Lexical diagnostics & quick fixes | All nine compiler lexer codes (`NITPICK-LEX-001` to `-009`), plus quick fixes for unsupported numeric prefixes, compound `Result` guards, `?!` precedence, calls whose result is left over (`drop`, `discard(raw …)`, `relay` or `?\| NIL`, as the function's declaration asks) and missing `func:failsafe` arms. |
| Document & workspace symbols | File outline with fields, variants and methods below their type, and a search of the workspace by part of a name or by the letters its words begin with (Ctrl+T in VS Code or `:lua vim.lsp.buf.workspace_symbol("name")` in Neovim, up to 250 matches). |

All open folders are searched together. A file outside them belongs to the nearest folder with a `nitpick.toml`, or else to its own folder, so a file opened on its own is compiled and searched as well. The file system root and your home folder are not searched; the server says so when one of them is opened. The compiler runs on open, save, and after a pause while typing (`toolchain.shadow_debounce_ms`), and respects `toolchain.extra_picky_no_wildx`. Files changed outside the editor are seen on save, on watched changes or at the next question after one second. Up to 20,000 source files are read, without hidden folders, links, `node_modules`, and the folders `target`, `build` and `dist` at the top of a project. **Inspect Failsafe Source** uses the compiler's latest finished run for the file; before one exists it says so instead of reporting full coverage. Use Anvil for Z3 verification and build comparison.

### VS Code

Install the [VSIX](https://github.com/shaglama/npkide/releases/download/0.1.1/nitpick-vscode-0.1.1.vsix) in VS Code 1.90 or later.

```sh
code --install-extension nitpick-vscode-0.1.1.vsix
```

Set `nitpick.serverPath` if needed, open a `.npk` file and check the `Nitpick` status bar indicator. Available commands include **Nitpick: Inspect Failsafe Source**, **Nitpick: Sync Missing Failsafe Arms**, **Nitpick: Inspect Borrows at Cursor**, **Nitpick: Inspect Limit Rules**, **Nitpick: Lookup Bundled Docs at Cursor**, **Nitpick: Format with npkfmt**, and **Nitpick: Restart Language Server**. Set `nitpick.compilerDiagnostics` to `false` to keep the compiler out of the editor. See the [extension guide](packages/nitpick-vscode/README.md).

### Neovim

Extract the [Neovim plugin](https://github.com/shaglama/npkide/releases/download/0.1.1/neovim-nitpick-0.1.1.tar.gz) into a directory on your package path, such as `~/.local/share/nvim/site/pack/nitpick/start/` (or load with `lazy.nvim` — `setup()` attaches already-open `nitpick` buffers automatically). In Neovim 0.10 or later, open a `.npk` file and use `:NitpickDocs`, `:NitpickFailsafe`, `:NitpickSyncFailsafe`, `:NitpickBorrows`, `:NitpickLimits`, `:NitpickFormat`, or `:NitpickRestart`. `K` shows hover cards, and a folder with `nitpick.toml`, `.nitpick` or `.git` marks the project root. The [Neovim guide](editors/neovim-nitpick/README.md) also has the one command that builds the Tree-sitter parser, for colours without the server. To override the default command, add this to `init.lua`.

```lua
require("nitpick").setup({
  cmd = { "/absolute/path/to/nitpickd", "--lsp" },
  compiler_diagnostics = true, -- false keeps the compiler out of the editor
})
```

### Other editors

Any editor with a language client can run `nitpickd --lsp`. Two grammars colour the text without it, both in the archive's `share/nitpick-ide/grammars`: [TextMate](https://github.com/shaglama/npkide/tree/main/grammars/textmate) and [Tree-sitter](https://github.com/shaglama/npkide/tree/main/grammars/tree-sitter-nitpick), which has its generated parser and queries for highlights, folds, indents and text objects, and reads every program of the compiler's own repository.

## Command-line tools

### npkfmt

From the extracted archive, run `./bin/npkfmt --check --diff demo/lesson_01.npk` to preview formatting. Omit both flags to write the file in place. Name as many files and folders as you like: a folder stands for every `.npk` file under it, without links, hidden folders, `node_modules`, and the folders `target`, `build` and `dist` at the top of a project (beside `nitpick.toml`, `.git`, `Cargo.toml`, `package.json`, `CMakeLists.txt` or `Makefile`). `npkfmt --check .` lists the files of a project that need formatting, which is all a CI step needs. The exit status is 0 when nothing is left to do, 1 when `--check` found something to change and 2 when a file could not be read or formatted; the other files are done all the same. Use `--stdin` for pipelines.

It takes `indent_spaces` and `max_width` from the `[formatter]` table of the nearest `.nitpick/ide.toml` at or above each file, then from your user file, as the editor does. `--max-width` wins over both.

The formatter tidies and does not rewrite. It fixes indentation, the spacing around operators, commas and brackets, trailing spaces and runs of blank lines. It keeps your line breaks, your line ends (LF or CR LF), comments, columns you aligned by hand, `} else { if (...) {` chains you wrote without a step to the right for each, and anything between `// npkfmt: off` and `// npkfmt: on`. Before writing, it checks that the program's tokens and comments are unchanged and refuses the file otherwise.

Those tokens are the compiler's. The formatter's lexer follows `npkc`'s rule for rule: raw strings `r"..."`, block strings `"""..."""`, templates, character literals, every base and type suffix, and all the compound operators. [`scripts/check_lexer_parity.py`](#verify-a-checkout) holds it to that by running the compiler's own lexer beside it. Run over the 5,177 `.npk` files in the Nitpick compiler repository at commit `2ab8d2c4`, the formatter leaves 4,652 untouched, changes spacing in 525 and refuses none, and the compiler's lexer reads the same tokens from every one of them before and after.

### npkdb

`npkdb --trap program.npk` builds the program without optimisation, runs it under LLDB and names the first trap: the error, the line that raised it, and the chain of Nitpick functions that led there, innermost first. Add `--json` for a machine-readable report and pass the program's own arguments after `--`. A stack deeper than 144 frames, as runaway recursion leaves, is printed as its innermost 128 frames, the number left out and its outermost 16.

Try the included example from the extracted archive.

```sh
cp share/nitpick-ide/onboarding/trapdemo.npk demo/
./bin/npkdb --trap demo/trapdemo.npk
```

```text
demo/trapdemo.npk trapped with DivByZero.
Raised at demo/trapdemo.npk:4: pass 100i32 / d;
The call chain, innermost first, with the line each function is declared on:
  third   demo/trapdemo.npk:3
  second  demo/trapdemo.npk:7
  main    demo/trapdemo.npk:12
```

With no arguments the divisor is zero. Run `./bin/npkdb --trap demo/trapdemo.npk -- one` to see it run to the end with status 101.

An error that was passed on before it stopped the program has left its functions by then, so the call chain alone would not show where it began. The program itself keeps the lines it went through, up to eight, and `npkdb` prints them from first to last:

```text
The lines the failure went through, first to last:
  demo/steps.npk:7   fail EBadInput;
  demo/steps.npk:13  int32:v = relay parse(x);
  demo/steps.npk:18  int32:v = load(21i32) ?! EBadInput;
```

These lines are exact. Those of the call chain name the function's declaration, because the compiler does not write debug information yet. Tracing executes the code noninteractively, in the folder you start it from, and needs `npkc`, `npkrt.o`, `llc`, `ld.lld` and `lldb-20` or `lldb`. Ctrl+C ends the program and LLDB with it.

`npkdb --format-value 0x05 tryte` shows what a bit pattern means in a type: `1TTtri (5)`. It knows the integers, `trit`, `nit`, `tryte`, `nyte`, `tbb8` to `tbb64`, `flt32`, `flt64`, `bool` and `CompactHandle`, and shows `ERR` for the value that stands for it. `--check-lldb-dap` looks for the debug adapter, and `--map-ir file.ll` prints the line of an LLVM IR file at which each function starts, as JSON. The archive includes an LLDB Python formatter in `share/nitpick-ide/lldb/`. Stepping through source lines and setting breakpoints in an editor wait on debug information from the compiler.

## Build from source

Use a recent stable Rust toolchain with Cargo, a C compiler, Node.js 24 or newer, npm 10 or newer and Python 3.11 or newer. Run from the repository root on Linux. The offline documentation bundle is checked in.

```sh
cargo build --locked --workspace
npm ci
npm run build
./target/debug/nitpickd --serve-ui --workspace "$PWD/packaging/onboarding" --port 4317
```

Without `--ui-dist`, `nitpickd --serve-ui` serves the bundle that belongs to it: `apps/nitpick-ide/dist` of the checkout whose `target/` holds the program, or `share/nitpick-ide/ui-dist` beside an installed `bin/`. It never takes one from the current directory, since the page it serves is handed the workbench token.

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
python3 -B -m unittest discover -s tests/packaging
```

A Rust test that needs a tool this host lacks prints a line starting with `SKIPPED` and passes; the end-to-end suites print `skipped:` and what they left out. Set `NITPICK_REQUIRE_TOOLS=1` to make all of them fail instead, which is how to know that nothing was skipped. CI runs the list both ways: on a machine without the compiler, and with the compiler commit named in `.github/actions/nitpick/action.yml`.

To hold the editor's lexer and the formatter to the compiler's own lexer, place a checkout of `nitpick` alongside this repository (or pass `--nitpick`) and run the following. It needs `npkc`, `npkrt.o` and LLVM 20's `llc` and `ld.lld`, and writes nothing into the checkout.

```sh
cargo build --locked -p nitpick-syntax --example lexdump
python3 scripts/check_lexer_parity.py --formatter
python3 scripts/check_lexer_parity.py --fuzz 20000
```

The first run compares every `.npk` file of the compiler repository, this repository's fixtures and lessons and the written cases in `tools/lexer-parity/cases.json`, token by token and diagnostic by diagnostic, then formats each file and checks that the compiler still reads the same tokens. It works on up to eight files at a time (`--jobs` changes that) and takes about half a minute that way. The second damages snippets of those files at random, which is where the nine lexical diagnostics get exercised.

After a change to `grammars/tree-sitter-nitpick/grammar.js`, write its parser anew and check it against the corpus tests and every `.npk` file of both repositories. This needs the [`tree-sitter`](https://github.com/tree-sitter/tree-sitter/releases) command, 0.27.3, and a C compiler.

```sh
python3 scripts/check_tree_sitter.py --write
```

The contract check compares protocol declarations across Rust, TypeScript and JSON Schema. `npm test` also runs Monaco's Nitpick tokenizer. Run `nitpickd --doctor` to check available tools. Browser verification needs `npkc` and Z3.

To exercise installed editors and the optional desktop shell, run the following on Linux. The last two commands use a virtual display. Set `CODE_BIN` or `ELECTRON_BIN` if those programs are outside `PATH`.

```sh
nvim --headless -u NONE -i NONE -n -l tests/e2e/neovim.lua
xvfb-run -a python3 -B tests/e2e/vscode.py
xvfb-run -a node tests/e2e/electron.mjs
```

### Package a release

Build the UI and extension with `npm run build`, then run the following on Linux x86-64. Commit first: the packager refuses a tree with changed or untracked files.

```sh
cargo build --locked --workspace --release
python3 scripts/package_release.py
(cd release/v0.1.1 && sha256sum --check SHA256SUMS.txt)
```

To refresh the bundled reference material, place read-only checkouts of `nitpick-docs` and `nitpick` alongside this repository and run `python3 scripts/build_docs_bundle.py`, or pass their paths with `--docs` and `--nitpick`. The bundle keeps every section whole and records the commit of each checkout. The script also writes `prelude.npk`, the declarations of the prelude and the built-in functions, which completion, hover and rename read. Rebuild the Rust binaries after changing either file.

## License

[Apache License, Version 2.0](LICENSE), from 0.1.0 on. Releases 0.0.1 to 0.0.8 keep the license they were published under.
