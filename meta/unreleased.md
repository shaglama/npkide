# After 0.0.7 · not yet released

These are the changes on `main` since the [0.0.7 release](0.0.7.md). No version number was taken and no archive was built for them: the next release folds this record into its own notes. The [README](../README.md) already describes the checkout as it stands.

The round started the way the 0.0.3 round did: build 0.0.7, and run everything it ships against a real compiler (commit `934cb5c2`), Z3 4.16, LLVM 20 and Neovim. Three independent read-throughs of the code followed, one each for the daemon, the analyzers and the editor side. Every finding was reproduced, against `npkc` wherever the compiler has a say, before anything was changed, and every change came with a test that fails without it.

When the work was done, two more readers who had seen none of it were given the round's own changes, one after the other, and asked what was wrong with them. The first found twelve defects, from a diff that could still join two lines to a hover that went quiet inside template text. The second read the fixes for those and found seven smaller ones, among them that the editor and the compiler disagreed about which `pick` is `failsafe`'s. All were fixed the same way before anything was merged, and are folded into the lists below.

## The lexer is the compiler's

The formatter, the quick fixes, the highlighting and the analyzers all stand on one lexer, and each is right only while that lexer cuts a file into the tokens the compiler does. It did not.

- **A formatter that changed a program.** 0.0.7 did not know block strings. It read `"""a""b"""` as five strings and wrote it back as `"" "a" "b" ""`, a different program, without refusing: its own before-and-after check used the same lexer and saw nothing. One file of the compiler repository, `tests/backend/programs/block_string_quotes.npk`, was rewritten that way.
- **What else was missing.** Raw strings `r"..."`; templates as the compiler reads them, with no backslash escapes; sixteen compound operators (`+% -% *% +%= -%= *%= <=> ?. ?? ??! |> <| ..* ..^ ++ --`), which the formatter spaced as their parts (`a +%2i32`, `x??! E1`); the compiler's rule for floats (`2e+10` is three tokens); any check of an integer literal's digits, separators and size beyond the C-style prefixes; and five of the nine lexical diagnostics (`NITPICK-LEX-001`, `-002`, `-004`, `-007` and `-009`).

`crates/nitpick-syntax/src/lexer.rs` now follows `src/frontend/lexer.npk` rule for rule, down to what a NUL byte does inside a comment and which diagnostics an unterminated literal gets. The Monaco tokenizer and the TextMate grammar were brought to the same rules. The tree-sitter seed grammar was left alone: it has no generated parser and nothing loads it.

### Held there by the compiler itself

`scripts/check_lexer_parity.py` builds a small Nitpick program around the compiler's own `lex_all` (`tools/lexer-parity/lexdump.npk`) and compares it with the editor's lexer, token by token and diagnostic by diagnostic. With `--formatter` it also formats each file and checks that the compiler reads the same tokens from the result, which is the formatter's promise checked by something other than the formatter. `--fuzz N` damages snippets of the corpus at random, which is where the diagnostics get exercised.

| Run | Files | Result |
| --- | --- | --- |
| Compiler repository, fixtures, lessons and 224 written cases, with `--formatter` | 4,819 files, 13,350,236 tokens, 73 lexical diagnostics | 0 differ; the compiler reads the same tokens from all 4,594 formatted files |
| `--fuzz`, five seeds | 100,000 damaged snippets, over 68,000 lexical diagnostics | 0 differ |

Over the compiler repository's 4,563 files the formatter now leaves 4,026 untouched, changes spacing in 537 and refuses none.

## Fixed

- **An approved diff could land on another line.** A hunk whose lines were not at the line its header named was placed at the nearest place where they did occur, as GNU patch does. In a file with repeated statements that can be a different statement from the one a person approved. Hunks now apply exactly where they say or the proposal is refused, when it is proposed if the file is still the base the agent read, with the line the text is really at. A diff is refused too where it would join two lines into one: text added after a last line that has no line ending, or a "no newline" marker in the middle of a file. A hunk that only adds lines has nothing but its header to place it, so its two sides must name the same place: `@@ -1,0 +1 @@` says both "after line 1" and "at line 1" and is sent back. A proposal that cannot apply to its own base is closed, not left waiting for a review that can only fail.
- **Compiler warnings and notes were dropped.** Only unmarked lines of `npkc`'s output were read. A `warning` or `note` line, and any diagnostic with `<no span>`, vanished. When the compiler refused a program with only a warning and a note (an import shadowed by a local declaration, `NITPICK-RESOLVE-008`), the editor showed "npkc exited with 1" and nothing else. All three are kept now, with their severity, in Anvil and over LSP. Since the compiler calls nothing an error in that case, a first line (`NPKC-NO-ERROR-LINE`) says what the two remarks alone would not: that nothing was built.
- **A failsafe arm covered errors it does not cover.** `(EBoom)` in a file was taken to cover every reachable `EBoom`, including another module's, while the compiler refused the program for the missing `(util.EBoom)`. The compiler's own list of missing arms now wins.
- **Generated arms could land outside the `pick`.** With no `(*)` arm they were inserted after the pick's closing brace, and with a one-line pick before the whole statement. They are now written in front of an arm that is inside the pick, at its column, and each gets an exit status nothing else in the file writes, the lines of `failsafe` after the pick included.
- **Every `pick` in `failsafe` was taken for the error's.** Every arm of every `pick` inside `failsafe` counted, so an arm that sorted a retry count listed `1i32` as an error nobody raises, and a new arm could be written into the inner pick. The compiler reads exactly one: the last `pick` written directly in the body, not one inside an arm, a conditional, a loop or a `defer` (`failsafe_pick_in` in its reach analysis). The editor follows that rule now, and three programs put to `npkc` hold it there.
- **An exit status could name an arm it did not come from.** A status written by one arm was taken to mean that arm, whatever else in `failsafe` wrote it. An `exit` in front of the pick runs for every error, and the `exit` after the pick runs for every arm that does not exit. A status one of those shares with a named arm now names nothing; the usual closing `exit` that repeats the `(*)` arm's status still means the catch-all.
- **The editor outline broke on a generic `impl`.** `impl:<T: Ord>:Box<T>:Ord` got an empty name, which editors refuse. Names were found by searching the text, so `func:x` in a comment above a declaration could name it, and `pub` behind a comment was not seen. Names are read from tokens now, and selecting an entry puts the cursor on the name.
- **Remainder rules had the wrong sign.** A `$ % k == r` clause was evaluated with a remainder that is never negative. Nitpick's `%` keeps the dividend's sign, so `-7 % 2` is `-1`; a program built for the purpose confirmed it. Fixed in the analyzer and in the Limits scratchpad.
- **Numbers in other bases were not numbers.** Each crate had its own reader of integer literals, none complete: a rule's bound written `0FFhex`, or an `exit 10t;`, was not understood. There is one reader now, on each side of the wire (`nitpick_syntax::int_literal`, `literals.ts`), held to a table of values a program built with `npkc` confirmed.
- **A labelled loop was not checked for a bound.** `outer: while (...)` without `decreases` or `unbounded` was not flagged, though the compiler refuses it (`NITPICK-TYPE-072`).
- **The base converter wrote names, not literals.** A negative number came out as `T10tri`, which the compiler reads as an identifier. It now writes `0T10t`, has a balanced nonary row, and takes its input in any base. Whatever it shows is read back before it is shown: the last few values of the 64-bit range have no balanced literal, and their rows say so.
- **Neovim 0.10.** The plugin called `client:request`, which is the 0.11 form; in 0.10 that passes the client where the method name goes. It also asked about buffer `0`, for which Neovim does not send a pending edit first, so `:NitpickDocs` right after an edit could answer about the old text. A folder with `.nitpick` now counts as a project.
- **`<` and `>` were bracket pairs** in Monaco and VS Code, where they are comparisons and halves of `->`, `<-`, `=>` and `<=>` far more often than they enclose a type argument.
- **A test that could not fail as root** (`apply_staging_failure_writes_nothing`) now fails for the right reason under any user.
- **Tests that failed by chance.** Three tests write a shell script and run it. Tests share one process, and a child that another test forks while the script is being written holds it open until it execs; running the script in that moment fails with "text file busy". It showed once during this round, in the doctor's tests. The scripts are now made by `cp` from a draft, so the test process never has them open for writing.

## Harder to misuse

- **The page cannot be framed.** Every response carries `X-Frame-Options: DENY`, `frame-ancestors 'none'` and `nosniff`. The workbench token was never readable across origins, but the page could be laid invisibly under a pointer to collect a click on **Approve**.
- **The UI bundle is not taken from the current directory.** `nitpickd --serve-ui` without `--ui-dist` served `apps/nitpick-ide/dist` relative to wherever it was started. Started inside a cloned project that ships such a folder, it would have served that project's page with the workbench token in it. It now uses the bundle beside the program.
- **The session folder must be the user's own.** Without `XDG_RUNTIME_DIR` the token and socket live in `/tmp/nitpick-<uid>`, which another user of the machine could create first. The daemon refuses a folder it does not own or that others can write, checks whose it is before it tightens its mode, and trusts none when it cannot tell which user it runs as. The stdio bridge refuses to read a session or a token from one.
- **The bridge does not go by a file in the checkout.** `nitpick-mcp-stdio --workspace` took its session from the workspace's `.nitpick/mcp-endpoint.json`, and the session says where the bearer token is sent. A checkout can ship a file of that name. The bridge now reads the session the daemon wrote in the runtime folder; the copy in the workspace stays, for people to look at. A session is taken only with its own workspace's token, and only from files this user made, in case the folder was open to others before it was tightened.
- **A checkout cannot switch off the `wildx` refusal** that your own settings, or the profile you chose there, switched on.
- **Settings are not saved through a link.** A checkout could ship `.nitpick/ide.toml` as a link to a file elsewhere, and changing a setting would have rewritten that file. The file is also written atomically now, and one marked read-only, or not this user's to write, is left as it is.
- **`.git` and `.nitpick` are refused in any letter case**, for file systems that ignore case.
- **Bounded lists.** At most 32 proposals wait for review and 128 are kept; the open-tab list an agent can grow stops at 64.

## Faster where it was wasteful

- **One compiler run per file at a time** in the language server. Every save used to start its own compiler, each copying the workspace and running for up to two minutes, with all but the last result thrown away. A save during a run now queues exactly one more, a run that is lost (its thread does not start, or it panics) frees the file and starts the one that was waiting, and closing the document cancels the one that was waiting.
- **A runaway recursion's trap report** was every frame: megabytes of one name. It is now the innermost 128 frames, a count and the outermost 16, in `npkdb`, the pane and the JSON.

## New: cards for sigils and numbers

Most of Nitpick's meaning sits in its sigils, and a search box cannot be asked about punctuation. Resting the pointer on an operator now shows its row of the bundled Operator Reference (its name, what it does, an example) and its precedence level. On an integer literal it shows the value in decimal, hexadecimal, binary, octal, balanced ternary and balanced nonary, each written as a literal that can be pasted back, and which of `trit`, `nit`, `tryte` and `nyte` can hold it.

The cards are read from the reference's own tables at start-up, so they change with the bundle and say nothing the reference does not. They work over LSP (VS Code, Neovim) and in Anvil, which had no hover at all before. A comment, a string and a name nobody declared now show nothing, where the language server used to show whichever section mentioned the word.

A template literal is one token to the compiler's lexer, interpolations included. A reader pointing at a name inside `&{ ... }` means the name, so the editor reads that stretch as code again: it has cards and definitions, and the template's own words stay text.

## Verification

- Rust formatting and Clippy with warnings denied are clean. 195 Rust tests pass (131 at 0.0.7). The npm build, typecheck, 24 tests and the protocol contract check pass.
- The HTTP suite, the stdio suite and the Neovim suite pass with `npkc`, Z3 4.16, LLVM 20 and Neovim 0.11.5. Each gained checks for this round's changes: hover, the response headers, a misplaced hunk, a warning-only refusal and its added line, a session pointer in the workspace that the bridge must not go by, and the plugin's own request path.
- The lexer check passed as tabled above.

**Not run here.** The machine this round ran on has no Chrome, VS Code or Electron, so `npm run test:browser`, `tests/e2e/vscode.py` and `tests/e2e/electron.mjs` were not run. The changes that reach a browser are the Monaco tokenizer rules, the hover provider, the bracket list, the base converter and the deep-stack rows of the trap pane; they are covered by unit tests and by the daemon's HTTP tests, and have not been seen in a browser. Neovim 0.10 was not available either: the 0.10 branch of the plugin follows the 0.10 API as documented and was not executed.

## For the compiler team

Two things `npkc` at `934cb5c2` did while this was tested. Neither is this repository's to fix.

- **Exit status 3 and no output** for a character or string literal with sixteen or more hexadecimal digits in a `\u{...}` escape, such as `'\u{FFFFFFFFFFFFFFFF}'`. Fifteen digits give `NITPICK-LEX-007` as expected. In `src/frontend/escapes.npk`, `escape_decode` multiplies its accumulator by sixteen before comparing it with the largest code point, so the sixteenth digit overflows.
- **A warning alone fails the build.** The shadowed-import program above prints one `warning` and one `note`, no error, and exits 1 without writing output. `diaglist_has_errors` exists in `diagnostics.npk` and nothing calls it. This may be intended; the editor now shows the two lines either way, under a line of its own that says nothing was built.

## Still open

- A limit rule with a clause the analyzer cannot evaluate is listed as admitting zero. Saying "unknown" needs a third state in the protocol.
- Compiler diagnostics in VS Code and Neovim are cleared at the first keystroke and return at the next save.
- The language server ends on a malformed frame or a request after `shutdown`, and `codeAction` ignores `context.only`.
- In Anvil, the toolbar's actions share one busy flag and one revision counter, so starting one can cancel another.
- Anvil's hover shows operators, numbers and reference sections; a hover for your own declarations, as the language server has, needs the project index in the daemon.
- The light theme's badge and link colours were reported as below AA contrast and have not been measured.
- Statement locations, breakpoints and stepping still wait on [compiler debug information](../docs/compiler-handoffs/DWARF-V5-SPEC.md).
