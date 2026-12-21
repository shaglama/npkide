local M = {}

function M.setup(opts)
  if vim.fn.has("nvim-0.10") ~= 1 then
    vim.notify("Nitpick needs Neovim 0.10 or newer (vim.fs.root, vim.lsp.start)", vim.log.levels.ERROR)
    return
  end
  opts = opts or {}
  vim.api.nvim_create_autocmd("FileType", {
    group = vim.api.nvim_create_augroup("NitpickLanguageServer", { clear = true }),
    pattern = "nitpick",
    callback = function(ev)
      local path = vim.api.nvim_buf_get_name(ev.buf)
      vim.lsp.start({
        name = "nitpickd",
        cmd = opts.cmd or { "nitpickd", "--lsp" },
        root_dir = vim.fs.root(path, { "nitpick.toml", ".git" }) or vim.fs.dirname(path),
        -- Compiler diagnostics on open and save; `compiler_diagnostics = false` keeps
        -- the server to lexical checks.
        init_options = { compilerDiagnostics = opts.compiler_diagnostics ~= false },
      }, { bufnr = ev.buf })
    end,
  })
  M.configured = true
end

local function request(method, params, render)
  local client = vim.lsp.get_clients({ bufnr = 0, name = "nitpickd" })[1]
  if not client then
    vim.notify("No nitpickd client attached", vim.log.levels.WARN)
    return
  end
  client:request(method, params, function(err, result)
    if err then
      vim.notify(err.message, vim.log.levels.ERROR)
    elseif result then
      vim.lsp.util.open_floating_preview(render(result), "markdown", { border = "single" })
    else
      vim.notify("No matching Nitpick documentation")
    end
  end, 0)
end

function M.show_failsafe()
  request("nitpick/failsafePaths", { textDocument = vim.lsp.util.make_text_document_params() }, function(result)
    local lines = { "**Failsafe inspection**", "```" }
    for _, line in ipairs(vim.split(vim.inspect(result), "\n")) do
      table.insert(lines, line)
    end
    table.insert(lines, "```")
    return lines
  end)
end

function M.open_docs()
  request("nitpick/docAtNode", vim.lsp.util.make_position_params(0, "utf-16"), function(card)
    return vim.split(card.markdownExcerpt, "\n")
  end)
end

function M.format_buffer()
  -- Async with a real timeout: the synchronous default (1s) could abandon
  -- formatting on a larger buffer with nothing to show for it.
  vim.lsp.buf.format({ async = true, name = "nitpickd", timeout_ms = 10000 })
end

return M
