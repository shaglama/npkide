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
    -- Compiler diagnostics on open, save, and while typing (shadow_debounce_ms);
    -- `compiler_diagnostics = false` keeps the server to lexical checks.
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

-- What the server answers is described in packages/nitpick-protocol-ts:
-- FailsafePathsResponse, BorrowRangesResponse, LimitInferenceResponse, DocCard.

--- A place in a file, from the folder Neovim is in.
local function place(uri, line)
  return string.format("`%s:%d`", vim.fn.fnamemodify(vim.uri_to_fname(uri), ":."), line)
end

--- Adds a heading with its count and the rows, or nothing when there are none.
local function add_some(lines, title, rows)
  if #rows > 0 then
    vim.list_extend(lines, { "", string.format("**%s (%d):**", title, #rows) })
    vim.list_extend(lines, rows)
  end
end

local function findings(uri, found)
  return vim.tbl_map(function(d)
    return string.format("- %s %s: %s", place(uri, d.range.startLine), d.code, d.message)
  end, found)
end

--- JSON's null, which Neovim hands over as vim.NIL.
local function present(value)
  return value ~= nil and value ~= vim.NIL
end

function M.show_failsafe()
  request("nitpick/failsafePaths", { textDocument = vim.lsp.util.make_text_document_params() }, function(dag)
    local missing = {}
    for _, id in ipairs(dag.missingArms) do
      missing[id] = true
    end
    -- A module without `main` leaves its errors to the programs that use it.
    local is_module = true
    for _, arm in ipairs(dag.requiredArms) do
      if arm.coveredInPick or missing[arm.errorId] then
        is_module = false
      end
    end
    local lines = { "# Nitpick Failsafe Report" }
    add_some(lines, "Reachable errors", vim.tbl_map(function(arm)
      local state = is_module and "" or ": **MISSING**"
      if arm.coveredInPick then
        state = ": handled" .. (present(arm.exitCode) and string.format(", exit %d", arm.exitCode) or "")
      end
      return string.format("- `%s`%s", arm.errorId, state)
    end, dag.requiredArms))
    table.insert(lines, "")
    if is_module then
      table.insert(lines, "This file has no `main`, so it needs no `failsafe`. A program that uses it must name these errors in its own.")
    else
      table.insert(lines, "**Missing arms:** " .. (#dag.missingArms > 0 and table.concat(dag.missingArms, ", ") or "_none_"))
    end
    if #dag.deadArms > 0 then
      table.insert(lines, "**Dead arms:** " .. table.concat(dag.deadArms, ", "))
    end
    add_some(lines, "Defer hazards", vim.tbl_map(function(h)
      return string.format(
        "- %s in `%s`: `%s` — %s (defer on line %d)",
        place(h.uri, h.trapLine), h.fnName, h.trapExpr, h.warning, h.deferLine
      )
    end, dag.deferHazards))
    if #dag.witnessPaths > 0 then
      vim.list_extend(lines, { "", string.format("**Witness paths (%d):**", #dag.witnessPaths) })
      for _, path in ipairs(dag.witnessPaths) do
        table.insert(lines, string.format("- `%s`", path.errorId))
        for _, hop in ipairs(path.hops) do
          table.insert(lines, string.format("  - %s in `%s`: `%s`", place(hop.uri, hop.line), hop.fnName, hop.expr))
        end
      end
    end
    return lines
  end)
end

function M.sync_failsafe()
  local client = get_client()
  if not client then
    return
  end
  local bufnr = vim.api.nvim_get_current_buf()
  local asked_at = vim.api.nvim_buf_get_changedtick(bufnr)
  local params = {
    textDocument = vim.lsp.util.make_text_document_params(bufnr),
    defaultExitCode = 65,
  }
  local function handler(err, result)
    if err then
      vim.notify(err.message or tostring(err), vim.log.levels.ERROR)
      return
    end
    if #result.edits == 0 then
      vim.notify("Nitpick: no failsafe arm is missing", vim.log.levels.INFO)
      return
    end
    if vim.api.nvim_buf_get_changedtick(bufnr) ~= asked_at then
      vim.notify("Nitpick: the buffer changed meanwhile, try again", vim.log.levels.WARN)
      return
    end
    vim.lsp.util.apply_text_edits(result.edits, bufnr, client.offset_encoding or "utf-16")
    vim.notify(string.format("Nitpick: inserted failsafe handling for %d missing error(s)", #result.missingArms))
  end
  if vim.fn.has("nvim-0.11") == 1 then
    client:request("nitpick/syncFailsafeArms", params, handler, bufnr)
  else
    client.request("nitpick/syncFailsafeArms", params, handler, bufnr)
  end
end

function M.show_borrows()
  local uri = vim.uri_from_bufnr(0)
  request("nitpick/borrowRanges", vim.lsp.util.make_position_params(0, "utf-16"), function(model)
    local lines = { string.format("# Borrows (`%s`)", model.fnName) }
    add_some(lines, "Borrows", vim.tbl_map(function(claim)
      local conflicts = #claim.conflictsWith > 0 and ", conflicts with " .. table.concat(claim.conflictsWith, ", ") or ""
      return string.format(
        "- %s `%s %s`, held to line %d%s",
        place(uri, claim.declLine), claim.sigil, claim.binding, claim.lexicalEndLine, conflicts
      )
    end, model.claims))
    add_some(lines, "Bindings", vim.tbl_map(function(binding)
      local notes = {}
      if binding.isFixed then table.insert(notes, "fixed") end
      if binding.isOwning then table.insert(notes, "owning") end
      if present(binding.initLine) then table.insert(notes, string.format("declared on line %d", binding.initLine)) end
      if present(binding.movedAtLine) then table.insert(notes, string.format("moved on line %d", binding.movedAtLine)) end
      return string.format("- `%s: %s` %s", binding.name, binding.typeName, table.concat(notes, ", "))
    end, model.bindings))
    if #model.claims == 0 and #model.bindings == 0 then
      vim.list_extend(lines, { "", "_No borrows and no bindings in this function._" })
    end
    add_some(lines, "Borrow and escape violations", findings(uri, model.escapeViolations))
    add_some(lines, "Unpaired wild allocations", vim.tbl_map(function(line)
      return "- " .. place(uri, line)
    end, model.wildUnpairedAllocLines))
    add_some(lines, "wildx violations", findings(uri, model.wildxViolations))
    return lines
  end)
end

function M.show_limits()
  local uri = vim.uri_from_bufnr(0)
  request("nitpick/limitInference", { textDocument = vim.lsp.util.make_text_document_params() }, function(report)
    local lines = { "# Limit Rules", "" }
    for _, rule in ipairs(report.rules) do
      -- A struct field starts as zero, so the rule of one must allow it.
      local zero = "zero not checked"
      if present(rule.includesVacantZero) then
        zero = rule.includesVacantZero and "allows zero" or "does not allow zero, so not for a struct field"
      end
      table.insert(lines, string.format("- `%s` (`%s`): `%s`, %s", rule.ruleName, rule.targetType, rule.intervalSummary, zero))
      table.insert(lines, string.format("  - `%s`", table.concat(rule.clauses, ", ")))
    end
    if #report.rules == 0 then
      table.insert(lines, "_No `Rules<T>` declarations in this buffer._")
    end
    add_some(lines, "Fields that start outside their rule", findings(uri, report.vacantZeroStructViolations))
    add_some(lines, "Addresses taken of limited bindings", findings(uri, report.addressTakenViolations))
    add_some(lines, "Recursion without a measure", findings(uri, report.unboundedOrMissingDecreases))
    add_some(lines, "Functions that call each other", vim.tbl_map(function(group)
      return "- " .. table.concat(group, ", ")
    end, report.recursiveSccs))
    return lines
  end)
end

function M.open_docs()
  request("nitpick/docAtNode", vim.lsp.util.make_position_params(0, "utf-16"), function(card)
    return vim.split(card.markdownExcerpt, "\n")
  end, "No matching Nitpick documentation")
end

--- 'indentexpr': a step deeper after an opening bracket at the end of the line
--- above, and a step back for a line that begins with a closing one.
function M.indent()
  local above = vim.fn.prevnonblank(vim.v.lnum - 1)
  local code = vim.fn.getline(above):gsub("//.*$", "")
  local indent = vim.fn.indent(above)
  if above == 0 then
    return 0
  end
  if code:match("[{(%[]%s*$") then
    indent = indent + vim.fn.shiftwidth()
  end
  if vim.fn.getline(vim.v.lnum):match("^%s*[})%]]") then
    indent = indent - vim.fn.shiftwidth()
  end
  return math.max(indent, 0)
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
