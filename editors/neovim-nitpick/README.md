# Nitpick for Neovim

Filetype detection, indentation, comments, a Tree-sitter grammar, LSP integration (`nitpickd --lsp`), and inspection commands for Nitpick (`.npk`), for Neovim 0.10 or newer.

## Installation

Extract `neovim-nitpick-<version>.tar.gz` into your Neovim plugin path or load it with `lazy.nvim`:

```lua
{
  dir = "/path/to/neovim-nitpick",
  ft = "nitpick",
  config = function()
    require("nitpick").setup({
      cmd = { "nitpickd", "--lsp" },
      compiler_diagnostics = true,
    })
  end,
}
```

Ensure `nitpickd` (from `npkide-<version>-linux-x86_64.tar.gz`) is on `PATH`, or pass its absolute path in `cmd`. Without a call of `setup()`, the options shown here apply.

## Colours

The language server colours every name by what it is (semantic tokens). For colours without it, and for folds, indents and text objects, build the Tree-sitter parser once. It needs a C compiler:

```sh
cd /path/to/neovim-nitpick
mkdir -p parser
cc -shared -fPIC -O2 -I tree-sitter tree-sitter/parser.c tree-sitter/scanner.c -o parser/nitpick.so
```

Nitpick buffers then use it by themselves. In a checkout of the repository, the grammar and its queries are in `grammars/tree-sitter-nitpick`, for this and for other editors that read Tree-sitter grammars.

A Nitpick buffer is indented by four spaces, as `npkfmt` does it by default. Put other options into `after/ftplugin/nitpick.lua` of your configuration.

To format each Nitpick file when you save it, add this to `init.lua`:

```lua
vim.api.nvim_create_autocmd("BufWritePre", {
  pattern = "*.npk",
  callback = function(event)
    vim.lsp.buf.format({ bufnr = event.buf, name = "nitpickd" })
  end,
})
```

## Commands

| Command | Description |
| --- | --- |
| `:NitpickFailsafe` | Show the reachable errors and what `failsafe` does with each, missing/dead arms, defer hazards, and witness paths in a floating preview. |
| `:NitpickSyncFailsafe` | Insert missing `func:failsafe` arms (with distinct exit codes) into the current buffer. |
| `:NitpickBorrows` | Show the borrows and how long they last, moves, and `wild`/`wildx` findings of the function at the cursor. |
| `:NitpickLimits` | Show each `Rules<T>` with its interval, whether it allows zero as a struct field needs, and limit diagnostics for the current buffer. |
| `:NitpickDocs` | Show the section of the bundled reference about the keyword, operator or word under the cursor. |
| `:NitpickFormat` | Format the current buffer asynchronously using `npkfmt`. |
| `:NitpickRestart` | Stop and re-attach `nitpickd` on open Nitpick buffers. |

Standard Neovim LSP actions are provided by `nitpickd --lsp`: `vim.lsp.buf.definition`, `references`, `document_highlight`, `rename`, `hover`, `signature_help`, `code_action`, `document_symbol` and `workspace_symbol`, completion, semantic tokens, and folding. With `npkc` available and `compiler_diagnostics = true`, the server compiles on open, on save, and after a pause while typing (`toolchain.shadow_debounce_ms`, default 350 ms; `0` checks only on open and save).

Names are followed through imports, scopes and types. A rename covers every file of the project. It is tried out first, and refused with the reason when a name would then mean something else somewhere. Completion of a name from another file adds the `use` line it needs.
