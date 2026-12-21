local M = {}
local saved_opts = {}

local function resolve_root(bufnr)
  local path = vim.api.nvim_buf_get_name(bufnr)
  local markers = { "nitpick.toml", ".nitpick", ".git" }
  if path ~= "" then
    return vim.fs.root(path, markers) or vim.fs.dirname(path)
  end
  local cwd = vim.uv.cwd()
  return vim.fs.root(cwd, markers) or cwd
end

local function attach_buffer(bufnr, opts)
  if not vim.api.nvim_buf_is_valid(bufnr) then
    return
  end
  if vim.bo[bufnr].filetype ~= "nitpick" then
    return
  end
  vim.lsp.start({
    name = "nitpickd",
    cmd = opts.cmd or { "nitpickd", "--lsp" },
    root_dir = resolve_root(bufnr),
    -- Compiler diagnostics on open and save; `compiler_diagnostics = false` keeps
    -- the server to lexical checks.
    init_options = { compilerDiagnostics = opts.compiler_diagnostics ~= false },
  }, { bufnr = bufnr })
end

function M.setup(opts)
  if vim.fn.has("nvim-0.10") ~= 1 then
    vim.notify("Nitpick needs Neovim 0.10 or newer (vim.fs.root, vim.lsp.start)", vim.log.levels.ERROR)
    return
  end
  saved_opts = opts or {}
  vim.api.nvim_create_autocmd("FileType", {
    group = vim.api.nvim_create_augroup("NitpickLanguageServer", { clear = true }),
    pattern = "nitpick",
    callback = function(ev)
      attach_buffer(ev.buf, saved_opts)
    end,
  })
  -- Attach any Nitpick buffers that were already opened before setup() ran
  -- (for example when loaded lazily by lazy.nvim).
  for _, bufnr in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(bufnr) and vim.bo[bufnr].filetype == "nitpick" then
      attach_buffer(bufnr, saved_opts)
    end
  end
  M.configured = true
end

local function get_client()
  local client = vim.lsp.get_clients({ bufnr = 0, name = "nitpickd" })[1]
  if not client then
    vim.notify("No nitpickd client attached", vim.log.levels.WARN)
    return nil
  end
  return client
end

local function request(method, params, render, empty_msg)
  local client = get_client()
  if not client then
    return
  end
  local function handler(err, result)
    if err then
      vim.notify(err.message or tostring(err), vim.log.levels.ERROR)
    elseif result ~= nil and result ~= vim.NIL then
      local lines = render(result)
      if lines and #lines > 0 then
        vim.lsp.util.open_floating_preview(lines, "markdown", { border = "single" })
      end
    else
      vim.notify(empty_msg or "No result from nitpickd", vim.log.levels.INFO)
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
    local lines = { "# Nitpick Failsafe Report", "" }
    local reachable = result.reachableErrors or {}
    table.insert(lines, string.format("**Reachable errors (%d):**", #reachable))
    for _, r in ipairs(reachable) do
      table.insert(
        lines,
        string.format("- `%s` at `%s:%d`", r.error or "?", r.originFile or "?", r.originLine or 0)
      )
    end
    local missing = result.missingArms or {}
    table.insert(lines, "")
    table.insert(
      lines,
      "**Missing arms:** " .. (#missing > 0 and table.concat(missing, ", ") or "_none_")
    )
    local dead = result.deadArms or {}
    if #dead > 0 then
      table.insert(lines, "**Dead arms:** " .. table.concat(dead, ", "))
    end
    local hazards = result.deferHazards or {}
    if #hazards > 0 then
      table.insert(lines, "")
      table.insert(lines, "**Defer hazards:**")
      for _, h in ipairs(hazards) do
        table.insert(lines, string.format("- line %d: %s", h.deferLine or 0, h.reason or ""))
      end
    end
    return lines
  end, "No failsafe data available (save file with npkc on PATH)")
end

function M.sync_failsafe()
  local client = get_client()
  if not client then
    return
  end
  local bufnr = vim.api.nvim_get_current_buf()
  local params = {
    textDocument = vim.lsp.util.make_text_document_params(bufnr),
    defaultExitCode = 65,
  }
  local function handler(err, result)
    if err then
      vim.notify(err.message or tostring(err), vim.log.levels.ERROR)
      return
    end
    if result == nil or result == vim.NIL or not result.edits or #result.edits == 0 then
      vim.notify("Nitpick: failsafe handler already covers all reachable errors", vim.log.levels.INFO)
      return
    end
    vim.lsp.util.apply_text_edits(result.edits, bufnr, client.offset_encoding or "utf-16")
    local count = result.missingArms and #result.missingArms or #result.edits
    vim.notify(string.format("Nitpick: inserted failsafe handling for %d missing error(s)", count))
  end
  if vim.fn.has("nvim-0.11") == 1 then
    client:request("nitpick/syncFailsafeArms", params, handler, bufnr)
  else
    client.request("nitpick/syncFailsafeArms", params, handler, bufnr)
  end
end

function M.show_borrows()
  local params = vim.lsp.util.make_position_params(0, "utf-16")
  request("nitpick/borrowRanges", params, function(result)
    local lines = { string.format("# Borrows (`%s`)", result.functionName or "function"), "" }
    local vars = result.variables or {}
    if #vars == 0 then
      table.insert(lines, "_No tracked bindings in enclosing function._")
    else
      for _, v in ipairs(vars) do
        local moved = v.movedAtLine and string.format(", moved@L%d", v.movedAtLine) or ""
        table.insert(
          lines,
          string.format("- `%s` [%s] init@L%d%s", v.name or "?", v.qualifier or "mut", v.initLine or 0, moved)
        )
      end
    end
    local unpaired = result.wildUnpairedAllocLines or {}
    if #unpaired > 0 then
      table.insert(lines, "")
      table.insert(lines, "**Unpaired wild alloc lines:** " .. table.concat(unpaired, ", "))
    end
    return lines
  end, "No borrow analysis available")
end

function M.show_limits()
  request("nitpick/limitInference", { textDocument = vim.lsp.util.make_text_document_params() }, function(result)
    local lines = { "# Limit Rules", "" }
    local rules = result.rules or {}
    if #rules == 0 then
      table.insert(lines, "_No `Rules<T>` declarations in this buffer._")
    else
      for _, r in ipairs(rules) do
        local vacant = r.includesVacantZero and " *(includes vacant zero)*" or ""
        table.insert(
          lines,
          string.format(
            "- `%s` (`%s`): `%s`%s",
            r.ruleName or "?",
            r.targetType or "?",
            r.inferredInterval or "unbounded",
            vacant
          )
        )
      end
    end
    return lines
  end, "No limit rules found")
end

function M.open_docs()
  request("nitpick/docAtNode", vim.lsp.util.make_position_params(0, "utf-16"), function(card)
    if type(card) ~= "table" or type(card.markdownExcerpt) ~= "string" then
      return { "_No matching Nitpick documentation._" }
    end
    return vim.split(card.markdownExcerpt, "\n")
  end, "No matching Nitpick documentation")
end

function M.format_buffer()
  -- Asynchronous, so a large buffer is not abandoned at the synchronous
  -- default of one second: the edit is applied when the server answers.
  -- (`timeout_ms` only applies to a synchronous request, so none is given.)
  vim.lsp.buf.format({ async = true, name = "nitpickd" })
end

function M.restart()
  local clients = vim.lsp.get_clients({ name = "nitpickd" })
  for _, c in ipairs(clients) do
    c:stop(true)
  end
  vim.defer_fn(function()
    for _, bufnr in ipairs(vim.api.nvim_list_bufs()) do
      if vim.api.nvim_buf_is_loaded(bufnr) and vim.bo[bufnr].filetype == "nitpick" then
        attach_buffer(bufnr, saved_opts)
      end
    end
    vim.notify("Nitpick language server restarted", vim.log.levels.INFO)
  end, 150)
end

return M
