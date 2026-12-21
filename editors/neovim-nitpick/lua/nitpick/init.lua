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
        -- `.nitpick` holds a project's `ide.toml`, so it marks a project
        -- that has neither a manifest nor a repository yet.
        root_dir = vim.fs.root(path, { "nitpick.toml", ".nitpick", ".git" }) or vim.fs.dirname(path),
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
  local function handler(err, result)
    if err then
      vim.notify(err.message, vim.log.levels.ERROR)
    elseif result then
      vim.lsp.util.open_floating_preview(render(result), "markdown", { border = "single" })
    else
      vim.notify("No matching Nitpick documentation")
    end
  end
  -- Neovim 0.11 made `request` a method (`client:request`). In 0.10 it is a
  -- plain function field, and calling it with a colon would pass the client
  -- where the method name belongs.
  -- The buffer goes by its own number, not 0: Neovim sends an edit that is
  -- still waiting ahead of a request only when it knows which buffer the
  -- request is about, and otherwise the server answers about the old text.
  local bufnr = vim.api.nvim_get_current_buf()
  if vim.fn.has("nvim-0.11") == 1 then
    client:request(method, params, handler, bufnr)
  else
    client.request(method, params, handler, bufnr)
  end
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
  -- Asynchronous, so a large buffer is not abandoned at the synchronous
  -- default of one second: the edit is applied when the server answers.
  -- (`timeout_ms` only applies to a synchronous request, so none is given.)
  vim.lsp.buf.format({ async = true, name = "nitpickd" })
end

return M
