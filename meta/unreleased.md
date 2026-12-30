# Unreleased

A round of improvements after 0.1.1. Anvil now knows what a name in your program stands for, so it can complete it, find it and rename it, in the browser as in VS Code and Neovim. Compiler runs, proofs and traces answer more exactly, and large projects no longer slow them down.

Who did the work:

- **Claude Opus 5.6 (Anthropic)**: the review, the changes, their tests and this note.
- **Gemini 4 Neon (Google)**: finishing checking while typing and verification triggers (in Anvil and `nitpickd --lsp`), fixing background-buffer catch-up and quick-reconnect recovery, building the File Explorer pane (with Nitpick import-aware file/folder moves and Git status badges), integrated PTY Terminal pane, Git pane with side-by-side diffs and recent commit log, workspace full-text search (`Ctrl/Cmd+Shift+F`), open editor tab bar, CI artifact hash/cache hardening, completing the cross-family review of PR #5, PR #6 and the post-#10 fixes, and their tests and docs.
- **Claude via Duet (Anthropic)**: a review of the panes that Gemini added, and the fixes that came of it.
- **OpenAI Codex (OpenAI)**: cross-family review of PR #5 and PR #6 (proof-cache row mapping, compiler staging of extensionless imports, rename freshness/hash checks, `$$m`/`$$i` Docs search, long-line Compare excerpts, and draft move/delete/undo safety) and their tests.

## Read this before you update

- **An unknown table in a settings file is an error.** `[mcp]` with `enabled = false` was read as nothing at all, and the MCP server stayed on. A name at the top of `.nitpick/ide.toml` or of your own `config.toml` that is none of `profile`, `toolchain`, `formatter`, `verify` and `mcp_server` now stops `nitpickd` and `npkfmt`, as an unknown key inside those tables already did. The message names the file.
- **`npkfmt` leaves a flat chain of `} else { if (...) {` flat.** It used to indent each further step. Chains that 0.1.1 indented that way are flattened again.
- **Saving a file in Anvil formats it.** `formatter.format_on_save` was read and did nothing; it is on unless your settings say otherwise. A file that was laid out in another way when you opened it keeps its layout until you press **Format**, so a small change to it stays a small change.
- **Programs are checked while you type and verified when you save.** `toolchain.shadow_debounce_ms` (default 350 ms; `0` turns live checks off) and `verify.trigger` (default `"on_save"`; also `"on_type"` and `"manual"`) now take effect. Programs that take more than 10 seconds to compile wait for a save. Both can be changed in **Settings**.
- **The results of MCP tools are always objects.** A search with `nitpick.docs.lookup` returns its matches in `results`, and the `diagnostics` pane its list in `diagnostics`; both were bare lists. An error code that the reference has no section about gives `"found": false` instead of an unrelated section.
- **The language server's colour modifiers have new names**: `wildMemory`, `fixedBinding`, `limitGuarded`, `neverFails` and `trappingSite`. They began with `nitpick.`, and VS Code ignores a modifier with a dot in its name.
- **The Tree-sitter grammar was written anew.** Queries of your own need its new node names.

## Names

- **Every name is followed to its declaration**, through scopes and shadowing, `use` in all its forms, `mod:name;` files, inline modules, generics, traits and `impl` blocks, and members by the type of the value. Before, names were matched by their spelling, so two things with the same name were mixed up. A name that cannot be followed is reported as such and never guessed at.
- **Rename** changes a name in the whole project, or nothing. The change is tried out first, and refused with the reason when a name would then mean something else, when the compiler does not take two such names beside each other, or when a file that has to change is not the project's own. Text you type while the rename is worked out is not passed over: it changes nothing then and asks you to try again. The cross-family review closed remaining rename gaps: refreshing the file listing before rename, computing line offsets from the exact resolved text with SHA-256 verification on disk files, refusing non-local renames when an unreadable or oversized imported file is encountered, preserving macro parameter scopes on struct literals (`T{ … }`) and empty struct literals (`Empty{}`), checking `./mod.npk` sibling importers, and detecting rivals across macro-emitted methods, bridge trait `impl`s, and trait default methods.
- **Completion** offers what fits the place: members after a dot, the remaining fields of a struct literal, the variants or errors of a `pick`, labels, import paths, and otherwise the names in reach. A name of another file brings its `use` line with it.
- **The signature of the function being called** is shown between its parentheses, with the current parameter marked. A hover says where a name is declared and shows the comment above it.
- **All open folders are served**, also ones added while the language server runs. Only the first one counted before. The outline has fields, variants and methods below their type.
- **`target`, `build` and `dist` are passed over only at the top of a project**, beside `nitpick.toml`, `.git` and the like. A source folder of such a name further down, `src/build` for one, was missing everywhere: from the file list, from the search and from go to definition.

## Workbench

- **File explorer.** A collapsible **Files** tree on the left lists all regular workspace files and empty folders, with path filtering, unsaved dots, Git status badges (`M`, `A`, `D`, `?`, `!`) rolled up onto collapsed folders, rolled-up diagnostic counts, keyboard navigation (`Arrow*`, `Enter`, `F2`, `Delete`), drag-and-drop moves, and create/rename/move/delete actions (guarded by the workbench token and never exposed to MCP clients). Renaming or moving a `.npk` file or folder updates `mod:` headers and `use`/`mod:` import paths, and the `[build] entry` of `nitpick.toml`, across clean files on disk and open unsaved drafts alike. Binary files and files larger than 4 MiB refuse safely with a clear status message.
- **Open editor tabs.** A compact horizontal tab strip above the editor lists open files in stable order with dirty dots, duplicate-basename path disambiguation, click-to-switch, and close (`×` or middle-click, confirming before discarding unsaved edits).
- **Workspace full-text search (`Ctrl/Cmd+Shift+F`).** The **Find** pane now switches between **Names & Files** (`Ctrl/Cmd+P`) and **Text in Files** (`Ctrl/Cmd+Shift+F`), searching regular workspace files and unsaved drafts alike with match-case (`Aa`) and whole-word (`ab`) toggles, UTF-16 jump-to-match highlights, and binary-file skipping behind the workbench token.
- **Integrated terminal.** A **Terminal** pane in the bottom dock (toggle focus with ``Ctrl+` ``) runs real interactive PTY shells in the workspace folder via `@xterm/xterm`, supporting multiple shells, resize, scrollback replay across layout resets or reloads, clear/restart/kill controls, and automatic theme syncing. Sessions are created lazily behind the workbench token and connect over single-use loopback WebSocket tickets (never accessible to MCP agents), and all shells terminate cleanly when `nitpickd` stops.
- **Git support.** A **Git** pane beside **Files** (plus a clickable branch & ahead/behind indicator in the status bar) shows staged, unstaged, untracked, and conflicted files, a collapsible **Recent Commits** log, opens a side-by-side (or inline) Monaco diff viewer tab with Nitpick highlighting, and supports stage, unstage, discard, commit, branch creation/switching, pull, and push. All Git routes require the workbench token, run non-interactively, exclude `.nitpick/mcp-endpoint.json` from staging, and are never exposed to MCP clients.
- **Anvil's own editor has all of the above**, for your unsaved drafts too: suggestions, signatures, go to definition and back, every use of a name in the new **Find** pane, a search for files and declarations by a part of their name, and rename as one undo step in each file. Names are coloured by what they are.
- **Shells keep running and lose no output.** A shell that was not the one in view ended five minutes later, with whatever ran in it; it now runs until it ends, you kill it or `nitpickd` stops. Output that came faster than the page could take it was missing in the middle. A reload typed codes such as `2;1R` into the shell. **Kill** and stopping `nitpickd` also end a program in front that ignores the hangup. The end of a shell is shown although a job of it goes on in the background, and a click on the tab of a disconnected shell connects it again.
- **Files and search leave no program out.** More than 4,000 pictures or other files in a folder took the place of `src/main.npk` in the file list, and the text search passed it over without a word. They are counted apart from `.npk`, `.toml` and `.md` files now, and a search says when it did not look everywhere. A match far to the right in a long line is shown. A move names the files that it could not change, and leaves alone what you type while it is under way.
- **The Git pane does what it shows.** Discard, stage and unstage act on the named file only: Git read `data[1].txt` as a pattern, and discarding it threw away the changes of `data1.txt` as well. When a folder inside a repository is served, staged files outside it are named before a commit takes them. A pull that stops on a conflict lists it, each file can be marked resolved, and the merge can be committed. Renamed files are compared with what they were and unstaged under both names. Commit, pull and push have five minutes, enough for hooks; `ssh` no longer asks for a passphrase on the terminal that `nitpickd` was started from; and reading the status does not take the index from a command that you run in a terminal.
- **Live checks and verification triggers.** Anvil checks the open `.npk` file on open and after `toolchain.shadow_debounce_ms` while typing (without stealing focus or switching panes), tracks diagnostic positions through edits until newer results arrive, watches imported files on disk for external changes, and runs Z3 automatically according to `verify.trigger` (`on_save`, `on_type`, or `manual`). Editing, cancelling, or closing the page stops in-flight Z3 jobs, and `nitpickd` reaps abandoned proof jobs if no client polls them.
- **Unsaved changes are there again when the page is.** Closing it asked whether to give them up, and a crash of the browser did not even ask. They are stored as you type, in your own state folder and never in the project, and come back as changes that undo can take back, also when the file has changed or is gone by then. Two windows do not write over each other's, and what could not be stored is counted in the status line.
- **Files that another program changes are noticed.** A tab without edits takes the new text over; one with edits says **changed on disk** and offers both ways out. A save that would write over such a change asks first. A file that is away for a moment, as during a change of branch, is as before when it is back.
- **A restart of `nitpickd` no longer costs you the open tab.** Start it on the same port, open its new address in the tab, and go on with your drafts. A page also keeps to its project: one that was left open used to go on with the files of whichever project was served next at its address.
- **Formatting keeps your place.** Format and an agent's change replaced the whole text, which moved the cursor and took more than one undo to take back. Ctrl/Cmd+K Ctrl/Cmd+F formats only the selected lines, and Shift+Alt+F, which the README promised, works on Linux.
- **Keywords are explained.** Resting the pointer on any of the 170 keywords shows what it does, and **Read on in the Docs pane** opens the section. For about two thirds of them the hover used to show the record of how a design came about.
- Suggestions and hovers on the last visible lines were hidden behind the pane below. A pointer that an agent sets while you type is offered, not jumped to. A new file has the keyboard at once.
- **Cross-family hardening of drafts, moves, terminal, Git, and live checks.** Moving a folder never overwrites another window's stored draft, deleting a file drops only the draft version this window confirmed, scratch moves persist the destination draft before dropping the old one, and Undo while a draft write is in flight keeps the close warning accurate. Moving a file or `nitpick.toml` now handles unsaved `nitpick.toml` drafts, backslash entry paths, moved manifests, and TOML control-character escaping; file listing continues collecting folders and other files after the primary quota fills. Terminal `Kill` gives the shell its 400 ms `SIGHUP` grace period and filters out exited PGIDs before `SIGKILL`, while the frontend serializes resets and replay suppression inside xterm's async write queue. Git commits verify the exact confirmed list of outside-folder staged files and use `:0:` for index diffs of files starting with `0:`..`3:`. Live checks only trigger reconnect retries when contact actually recovers (preventing 4-second retry loops on permanent errors), external disk checks re-validate staleness across awaits, and Redo restores explicit format-on-save opt-in.

## Analysis

- **A compile reads only the program.** The whole workspace was copied into a temporary folder for each run. A file outside `src` broke relative imports, a second folder with the same names gave false errors, and a large checkout was copied again each time. Now the files that the entry reaches through `use` and `mod` (including extensionless quoted modules with a `mod:` header and `<name>/mod.npk` directory modules) are copied, at their own paths, and proof obligations map cleanly back to directory modules and generic-receiver methods.
- **A compile ends when nobody waits for it**: when the page goes away, when the daemon or the language server stops, and when a newer save replaces it.
- **Failsafe asks only for arms a program needs.** A file without `main` was shown with all of its errors missing, and the offered fix added a second `failsafe` that every program using the file refuses. `!!! EBoom;` is reported as `EBoom` and no longer as `Unreachable`. Failure paths and `defer` hazards for errors that cannot happen are gone.
- **Borrows follows the compiler's rules.** `$$m pr.a` no longer conflicts with `pr.b`, two `$$m x` in a row are reported, and a `wild` pointer that is returned is not a leak. After a compile the compiler's own reports take over. Functions in `impl` blocks, traits and inline modules can be chosen and have their parameters extracted for escape analysis.
- **Limits claims only what it can read.** It showed "VACANT-ZERO SAFE" for rules with clauses it had skipped, on which the compiler then refused a struct field. It reads more kinds of clauses now (including generic target types such as `Rules<List<int32>>`), respects both rules' target-type bounds during subsumption, rejects truncated float parses on compound clauses, avoids tainting ordinary parameters after `limit<...>` return types, and says **NOT CHECKED** for the rest.
- **Quick fixes offer only what the compiler takes.** A call whose result is left over was offered `discard(helper());`, which the compiler refuses with the same error. The fix now looks up how the function is declared and offers `drop f();`, `discard(raw f());`, `relay f();` or `f() ?| NIL;`.

## Proofs

- **Each check has its own time.** One limit held for all the checks of a function, so a few long ones took it from those behind them, which then counted as over budget without having been asked. The time is now counted for each check, and as the solver's own work, so a busy machine does not change the verdicts.
- **Functions are checked side by side**, on half of the machine's threads and at most eight. `NITPICK_Z3_JOBS` sets another number.
- A program with recursion no longer fails with "unknown tier `d`".
- A check over its budget is tried in the compiler's own second form. "Unknown" is remembered too, the cache key includes the second form's check-row mapping, SMT-LIB string escapes (`""`) and UTF-8 symbols parse intact in counterexamples, and the cache has a size limit.
- Every row names its file and opens it there. Unresolved rows stand first, a long table is drawn in parts, and the page asks only for the rows that changed.

## Trace, Compare and `npkdb`

- **Trace names the error and the line that raised it**, then each `relay` and `?!` the failure went through. For an error raised by `?!`, the call chain alone was only `main`. A machine fault comes with its signal and address; it was "lldb could not run the program".
- **Leaving a trace ends the program.** Ctrl+C in `npkdb` left it running at full speed. The time limit and closing the page end it too.
- **Compare looks at whole outputs.** A difference after the first 256 KiB, or in bytes that are not text, was reported as a match. Each run starts in an empty folder at the same path; the second one used to find the files the first had written. The pane shows the first line and differing columns where two outputs part, even far along a long line.
- **Trace and Compare process cleanup and paths.** Both drain child stdout/stderr before reaping the child PID so grandchildren holding pipes cannot cause PID-reuse hazards on timeout. Trace normalises `..` paths in compiler error sites, and `npkdb --format-value` rejects underscore-only hex inputs with exit status 2.
- Both take their arguments as a shell would, with quotes to keep blanks.
- `npkdb --format-value` reads a value in the width of its type, shows `ERR`, and knows the float, `tbb` and `bool` types.

## Formatter

- **`npkfmt` takes files and folders**, works on several files at once, and lists the ones that need formatting with `--check`. A file that cannot be read no longer stops the others.
- **A selection can be formatted** in Anvil, VS Code and Neovim, and only the spaces that change are sent, so the cursor, marks and breakpoints stay with their code.
- **More of what people write is left alone**: brackets opened together on one line indent once, literals keep their fields where they were put, statement blocks with code on the opening `{` line stay idempotent, files with CR LF line ends keep them, and `npkfmt` verifies actual write permission before replacing a file. A changed or lost comment refuses the file, as a changed token already did.

## Reference

- **The search finds what is asked for.** What teaches or specifies the language comes before the record of decisions. Operators such as `?!`, `$$m`, `$$i`, and `|` (without matching Markdown table column separators) can be searched for, which found nothing or noisy hits before, and so can error codes in their short form, `REACH-002`. Excerpts close any open fenced code blocks.
- **The Docs pane shows formatted text**, with tables, lists and code, and a link to another document opens it there. It showed the Markdown source. Markdown rendering guards entity lookup against `Object.prototype` keys, preserves `<ol start="0">`, avoids nested links on linked images, blocks whitespace/control-prefixed URL schemes, and allows top-level `file.ext:line` references.
- The bundled reference follows the documentation and the compiler of December 2026: 1,573 sections instead of 1,463.

## Chat and agents

- **What agents write is shown formatted**, and a link such as `[parse](src/parse.npk#L12)` opens that line. HTML stays text and pictures are not loaded, so a message cannot make the page fetch anything.
- **`nitpick-mcp-stdio` survives a restart of `nitpickd`.** It reads the new session and goes on. A compile, a proof or a question to the person runs beside the client's other requests, and a cancelled request stops its work.
- `initialize` settles on a version instead of failing for one it does not know, and 2025-06-18 is spoken too.
- Agents can read the last trace with `ide.pane.get_snapshot` and the pane `trap`.
- **A streamed answer keeps its place in the thread** (including across legacy SQLite schema migrations). Each new part used to move it below everything written meanwhile. Waiting for a user reply registers its Tokio waiter before querying SQLite so concurrent replies never lose wakeups.
- The message box takes several lines, does not send while an input method composes, and keeps what you typed when you switch threads. A new thread stays in the list as long as it has an unsent message.
- A proposed diff without carriage returns fits a file with CR LF line ends.
- An unchanged chat is not sent again. A page that only looked at 100 messages of 45 KB received about 1 MB each second.
- A missing Ollama is an answer and no longer an error in the browser's console.

## Settings

- **Settings** now lets you configure **Format on save**, **Check while typing** (`toolchain.shadow_debounce_ms`, `0` or `50`–`5000` ms), and **Verify with Z3** (`verify.trigger`).
- Saving a width over `formatter = { indent_spaces = 2 }` deleted `indent_spaces`. A saved setting now joins its table however that is written.
- The **Settings** pane shows what is wrong with a file it cannot read.

## VS Code and Neovim

- **Live compiler diagnostics while typing.** `nitpickd --lsp` now respects `toolchain.shadow_debounce_ms` (default 350 ms; `0` for open and save only), compiling unsaved edits after a pause and skipping live runs for files that take over 10 seconds. Closing a document prevents queued debounced or retry runs from compiling or leaking diagnostics for it, and imported files opened and edited mid-compile drop stale disk diagnostics.
- **The inspection commands show what the server says.** They read fields it never sends, so a program with nine reachable errors had "Reachable errors (0)", and borrows and rules came out empty.
- **Errors in an imported file no longer outlive the text they are about.** They stayed, on lines that had moved, until the program that imports it was saved. They go now when you edit the file, and when you save it, the open programs that import it and had problems are compiled again.
- A rename or a quick fix says which version of each text it is for, so an editor does not apply it to a text that you have typed in since.
- VS Code: a corrected `nitpick.serverPath` is taken up at once.
- Neovim: options given to `setup()` through lazy.nvim count. They were dropped, because the plugin had started a server with the defaults before. It also sets comments and indentation, and colours files without the server once the Tree-sitter parser is built.

## Tree-sitter grammar

- It reads every program of this repository and of the compiler's, 5,213 files, except those written to be refused for their syntax. The one before read 12 of the 31 samples here. The generated parser is part of the repository, with queries for highlights, folds, indents and text objects.

## Tests and CI

- **CI now also runs everything that needs the compiler**: a second run of all tests has `npkc`, LLVM 20, Z3 and LLDB, and adds the workbench in Chrome, the plugin in two Neovim versions and the extension in VS Code. `NITPICK_REQUIRE_TOOLS=1` counts in the end-to-end suites as it does in the Rust tests.
- **CI artifact verification and caching hardened**: `.github/actions/nitpick/action.yml` pins and verifies the `nitpick` commit, the SHA-256 of both `build/npkc.ll` and the unpacked `z3` binary, and LLVM 20.1.8 versions on every run including SHA-pinned `actions/cache` hits, while `.github/workflows/ci.yml` caches npm and Cargo registries cleanly.
- Time limits in tests count the time a test works, so they hold on a busy machine.

## Measurements

Old and new on the same machine, which was busy with other work at the time.

| What | 0.1.1 | Now |
| --- | --- | --- |
| Verify `hir_literal.npk` of nitpick-regex, 1,055 checks | 19 to 20 s | under 2 s |
| Verify `wp18_fse_huf.npk` of npkcompress, 1,475 checks | 82 to 89 s, with 37 to 96 over budget | 14 to 16 s, with the same 7 over budget each time |
| A page that looks at a long chat for 12 s | 13.7 MB received | under 0.01 MB |

- The language server was asked in the compiler repository (5,177 files), in a file of 6,227 lines, with a letter typed before each question. A hover, a definition and a completion take 15 to 30 ms, all 431 uses of a function 90 ms, and renaming them 270 ms, with the trial.
- `npkfmt --check` goes through that repository in 1.5 s with eight threads.
- For 56 files of 8 projects, Anvil's compile gave the diagnostics that plain `npkc` gives.
- All names of 2,355 programs from the compiler's repository were renamed, and each program was compiled again. The generated code was the same, but for 6 programs in which the compiler makes constants from the names themselves.
- Of 1,197 renames to a name that the program already uses, 503 were accepted, and the program stayed the same each time. Each of the 694 that were refused would have broken or changed it.
- Of 9,205 files in 12 projects, the formatter leaves 8,566 as they are, 94 more than before. It lost no token and no comment, and refused none.
