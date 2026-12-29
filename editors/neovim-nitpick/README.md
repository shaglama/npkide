# Nitpick for Neovim

Neovim 0.10+ filetype detection, LSP integration (`nitpickd --lsp`), and inspection commands for Nitpick (`.npk`).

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

Ensure `nitpickd` (from `npkide-<version>-linux-x86_64.tar.gz`) is on `PATH`, or pass its absolute path in `cmd`.

## Commands

| Command | Description |
| --- | --- |
| `:NitpickFailsafe` | Show reachable failsafe errors, missing/dead arms, and defer hazards in a floating preview. |
| `:NitpickSyncFailsafe` | Insert missing `func:failsafe` arms (with distinct exit codes) into the current buffer. |
| `:NitpickBorrows` | Show borrow swimlanes and `wild` allocation checks for the function at the cursor. |
| `:NitpickLimits` | Show `Rules<T>` intervals and vacant-zero checks for the current buffer. |
| `:NitpickDocs` | Show the bundled offline documentation card for the token under the cursor. |
| `:NitpickFormat` | Format the current buffer asynchronously using `npkfmt`. |
| `:NitpickRestart` | Stop and re-attach `nitpickd` on open Nitpick buffers. |

Standard Neovim LSP actions are provided by `nitpickd --lsp`: `vim.lsp.buf.definition`, `references`, `document_highlight`, `rename`, `hover`, `signature_help`, `code_action`, `document_symbol` and `workspace_symbol`, completion, semantic tokens, and folding.

Names are followed through imports, scopes and types. A rename covers every file of the project, and is refused with the reason when it would change what a name means somewhere. Completion of a name from another file adds the `use` line it needs.
