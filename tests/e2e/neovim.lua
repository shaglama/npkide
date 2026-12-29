-- Run with nvim --headless -u NONE -i NONE -n -l tests/e2e/neovim.lua
local plugin = vim.fn.fnamemodify(vim.env.NITPICK_NVIM or "editors/neovim-nitpick", ":p")
local server = vim.fn.fnamemodify(vim.env.NITPICKD_BIN or "target/debug/nitpickd", ":p")
local have_npkc = vim.fn.executable(vim.env.NPKC or "npkc") == 1

-- A copy of the small project that both editor suites use, and a second one.
local folder = vim.uv.fs_realpath(vim.fs.dirname(vim.fn.tempname())) .. "/nitpick-e2e"
vim.fn.mkdir(folder .. "/project", "p")
vim.fn.mkdir(folder .. "/other", "p")
-- Neovim's log of what the server says, and the server's settings, are not
-- the ones of whoever runs this.
vim.env.XDG_STATE_HOME = folder .. "/state"
vim.env.XDG_CONFIG_HOME = folder .. "/config"
for name in vim.fs.dir("tests/e2e/editors") do
  assert(vim.uv.fs_copyfile("tests/e2e/editors/" .. name, folder .. "/project/" .. name))
end
vim.fn.writefile({}, folder .. "/project/nitpick.toml")
vim.fn.writefile({}, folder .. "/other/nitpick.toml")
vim.fn.writefile({ "mod:half;", "func:half = int32(int32:n) { pass 0xFF; };" }, folder .. "/other/half.npk")

--- Waits until a test has something to answer, and answers it. A test may ask
--- the server, which itself waits: that is not possible inside vim.wait().
local function wait_for(what, test)
  local deadline = vim.uv.hrtime() + 8e9
  repeat
    local answer = test()
    if answer then
      return answer
    end
    vim.wait(20)
  until vim.uv.hrtime() > deadline
  error("timed out waiting for " .. what)
end

--- The zero-based place where a text starts in the current buffer.
local function place(text)
  for i, line in ipairs(vim.api.nvim_buf_get_lines(0, 0, -1, false)) do
    local at = line:find(text, 1, true)
    if at then
      return { line = i - 1, character = at - 1 }
    end
  end
  error("the buffer has no " .. text)
end

local function go_to(text)
  local at = place(text)
  vim.api.nvim_win_set_cursor(0, { at.line + 1, at.character })
end

local function client()
  local clients = vim.lsp.get_clients({ bufnr = 0, name = "nitpickd" })
  assert(#clients == 1, "expected a single attached client, found " .. #clients)
  return clients[1]
end

--- Asks about the current buffer by its own number, not 0: Neovim sends a
--- pending change ahead of a request only when it knows the buffer.
local function ask(method, params)
  params = vim.tbl_extend("keep", params or {}, { textDocument = vim.lsp.util.make_text_document_params() })
  local c, bufnr = client(), vim.api.nvim_get_current_buf()
  local answer
  if vim.fn.has("nvim-0.11") == 1 then
    answer = c:request_sync(method, params, 5000, bufnr)
  else
    answer = c.request_sync(method, params, 5000, bufnr)
  end
  return assert(answer, method .. " was not answered").result, answer.err
end

local function floating_window()
  for _, win in ipairs(vim.api.nvim_list_wins()) do
    if vim.api.nvim_win_get_config(win).relative ~= "" then
      return win
    end
  end
end

--- Runs a command and answers the text of the window it opens.
local function shown_by(command)
  vim.cmd(command)
  local win = wait_for(command .. " to open its window", floating_window)
  local text = table.concat(vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(win), 0, -1, false), "\n")
  vim.api.nvim_win_close(win, true)
  return text
end

local function has(text, ...)
  for _, part in ipairs({ ... }) do
    assert(text:find(part, 1, true), string.format("expected %q in:\n%s", part, text))
  end
end

-- The parser needs a C compiler and nothing else. It goes where Neovim finds
-- it, with the queries that the packed plugin brings along.
local have_cc = vim.fn.executable("cc") == 1
if have_cc then
  local grammar = "grammars/tree-sitter-nitpick/"
  vim.fn.mkdir(folder .. "/site/parser", "p")
  vim.fn.mkdir(folder .. "/site/queries/nitpick", "p")
  vim.fn.system({
    "cc", "-shared", "-fPIC", "-O2", "-I", grammar .. "src", grammar .. "src/parser.c", grammar .. "src/scanner.c",
    "-o", folder .. "/site/parser/nitpick.so",
  })
  assert(vim.v.shell_error == 0, "the parser does not compile")
  for name in vim.fs.dir(grammar .. "queries") do
    assert(vim.uv.fs_copyfile(grammar .. "queries/" .. name, folder .. "/site/queries/nitpick/" .. name))
  end
  vim.opt.runtimepath:prepend(folder .. "/site")
end

-- As lazy.nvim does it on `ft = "nitpick"`: the buffer is there first, then
-- the plugin's files are sourced, then the user's setup() runs. The server it
-- names is the one that must be started, with its options.
vim.opt.runtimepath:prepend(plugin)
dofile(plugin .. "ftdetect/nitpick.lua")
vim.cmd("filetype plugin indent on")
vim.cmd.edit(folder .. "/project/broken.npk")
assert(vim.bo.filetype == "nitpick", "file type detection failed")
dofile(plugin .. "plugin/nitpick.lua")
require("nitpick").setup({ cmd = { server, "--lsp" }, compiler_diagnostics = have_npkc })
wait_for("lexical diagnostics from nitpickd", function()
  return #vim.diagnostic.get(0) > 0
end)
assert(vim.diagnostic.get(0)[1].code == "NITPICK-LEX-003")
assert(client().config.cmd[1] == server, "setup()'s command was not used")
assert(client().config.init_options.compilerDiagnostics == have_npkc, "setup()'s options were not used")

assert(ask("textDocument/documentSymbol")[1].name == "main", "expected main in document outline")

-- Names are followed into files nobody opened.
local call = place("twice(x)")
local definition = ask("textDocument/definition", { position = call })
definition = definition[1] or definition
assert(vim.fs.basename(vim.uri_to_fname(definition.uri)) == "helper.npk")
assert(definition.range.start.line == 3)
local uses = ask("textDocument/references", { position = call, context = { includeDeclaration = true } })
assert(#uses == 3, "expected the declaration and two uses, found " .. #uses)
local edit = ask("textDocument/rename", { position = call, newName = "doubled" })
vim.lsp.util.apply_workspace_edit(edit, "utf-16")
vim.cmd("silent wall")
has(table.concat(vim.fn.readfile(folder .. "/project/broken.npk"), "\n"), "exit raw doubled(x);")
has(table.concat(vim.fn.readfile(folder .. "/project/helper.npk"), "\n"), "pub func:doubled = int32(int32:n)")
has(table.concat(vim.fn.readfile(folder .. "/project/flow.npk"), "\n"), "exit raw doubled(v);")
-- Neovim tells of a change in another buffer a moment later.
wait_for("the renamed declaration", function()
  local found = ask("textDocument/definition", { position = place("doubled(x)") })
  return found and (found[1] or found.uri)
end)
local _, refused = ask("textDocument/rename", { position = place("doubled(x)"), newName = "pass" })
has(refused.message, "`pass` cannot be a name in Nitpick")

-- Every name is coloured by what it is.
local legend = client().server_capabilities.semanticTokensProvider.legend
local tokens = ask("textDocument/semanticTokens/full")
local kinds, row, col = {}, 0, 0
for i = 1, #tokens.data, 5 do
  col = tokens.data[i] == 0 and col + tokens.data[i + 1] or tokens.data[i + 1]
  row = row + tokens.data[i]
  kinds[row .. ":" .. col] = legend.tokenTypes[tokens.data[i + 3] + 1]
end
local call_at = place("doubled(x)")
assert(kinds[call_at.line .. ":" .. call_at.character] == "function", vim.inspect(kinds))

-- Lines are indented as they are typed, and comments known as such.
assert(vim.bo.commentstring == "// %s" and vim.bo.expandtab)
go_to("int32:x")
vim.cmd("normal! oif (x > 0i32) { // positive\x0ddiscard(x);\x0d}\x0dpass x;")
has(
  table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), "\n"),
  "\n    if (x > 0i32) { // positive\n        discard(x);\n    }\n    pass x;\n"
)
vim.cmd("undo")
if have_cc then
  assert(vim.treesitter.highlighter.active[vim.api.nvim_get_current_buf()], "no colours from the grammar")
  local at = place("func:main")
  local captures = vim.treesitter.get_captures_at_pos(0, at.line, at.character + 5)
  assert(captures[1] and captures[1].capture == "function", vim.inspect(captures))
end

-- The inspection commands, on a program that compiles.
vim.cmd.edit(folder .. "/project/flow.npk")
if have_npkc then
  -- The compiler's results come a moment after the file was opened.
  wait_for("the compiler's results", function()
    return ask("nitpick/failsafePaths")
  end)
  local pass = place("pass 100i32")
  has(
    shown_by("NitpickFailsafe"),
    "**Reachable errors (9):**",
    "- `DivByZero`: handled, exit 98",
    "- `flow.EBad`: handled, exit 9",
    "**Missing arms:** _none_",
    "**Dead arms:** ENever",
    string.format("flow.npk:%d` in `step`: `pass 100i32 / x;`", pass.line + 1),
    "in `main`: `int32:v = step(1i32) ?! EBad;`"
  )
end
go_to("int32[3]:a")
has(
  shown_by("NitpickBorrows"),
  "# Borrows (`step`)",
  string.format("flow.npk:%d` `$$i a`, held to line %d", place("$$i a").line + 1, place("func:main").line - 1),
  string.format("- `a: int32[3]` declared on line %d", place("int32[3]:a").line + 1),
  "**Unpaired wild allocations (1):**"
)
has(shown_by("NitpickLimits"), "- `Small` (`int32`): `[1, 9]`, does not allow zero", "  - `$ >= 1i32, $ <= 9i32`")
go_to("defer")
has(shown_by("NitpickDocs"), "defer")

if have_npkc then
  vim.cmd.edit(folder .. "/project/missing.npk")
  wait_for("the compiler's results", function()
    return ask("nitpick/failsafePaths")
  end)
  has(shown_by("NitpickFailsafe"), "- `DivByZero`: **MISSING**", "**Missing arms:** DivByZero, DivOverflow")
  vim.cmd("NitpickSyncFailsafe")
  wait_for("the missing arms", function()
    local text = table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), "\n")
    return text:find("(DivByZero) { exit 65i32; },\n        (DivOverflow) { exit 66i32; },\n        (*)", 1, true)
  end)
end

-- A file of another project gets a server for that project.
vim.cmd.edit(folder .. "/other/half.npk")
wait_for("diagnostics in the second project", function()
  return #vim.diagnostic.get(0) > 0
end)

-- The guide says how to have a file formatted on each save.
local guide = table.concat(vim.fn.readfile(plugin .. "/README.md"), "\n")
local on_save = guide:match('```lua\n(vim%.api%.nvim_create_autocmd%("BufWritePre".-)\n```')
assert(load(assert(on_save, "the guide has nothing about saving")))()
vim.fn.writefile({ "mod:loose;", "int32:x=1i32;" }, folder .. "/other/loose.npk")
vim.cmd.edit(folder .. "/other/loose.npk")
wait_for("a server for the file", function()
  return #vim.lsp.get_clients({ bufnr = 0, name = "nitpickd" }) == 1
end)
vim.cmd.write()
assert(vim.deep_equal(vim.fn.readfile(folder .. "/other/loose.npk"), { "mod:loose;", "int32:x = 1i32;" }), "saving did not format")

vim.cmd("enew")
vim.bo.filetype = "nitpick"
vim.api.nvim_buf_set_lines(0, 0, -1, false, { "mod:a;int32:x=1i32+2i32;", "", "", "", "int32:y=x;", "int32:z=y;" })
wait_for("a server for the unnamed buffer", function()
  return #vim.lsp.get_clients({ bufnr = 0, name = "nitpickd" }) == 1
end)
-- A selection changes on its own, and the marks stay with what they mark.
local marks = vim.api.nvim_create_namespace("nitpick-e2e")
local mark = vim.api.nvim_buf_set_extmark(0, marks, 5, 8, {})
local function formatted(what, ...)
  local lines = { ... }
  wait_for(what .. " to apply its edits", function()
    return vim.deep_equal(vim.api.nvim_buf_get_lines(0, 0, -1, false), lines)
  end)
end
vim.lsp.buf.format({ range = { start = { 5, 0 }, ["end"] = { 5, 9 } } })
formatted("formatting a line", "mod:a;int32:x=1i32+2i32;", "", "", "", "int32:y = x;", "int32:z=y;")
vim.cmd("NitpickFormat")
formatted("NitpickFormat", "mod:a; int32:x = 1i32 + 2i32;", "", "int32:y = x;", "int32:z = y;")
assert(vim.deep_equal(vim.api.nvim_buf_get_extmark_by_id(0, marks, mark, {}), { 3, 10 }), "the mark is elsewhere")
-- Hover on an operator shows its row of the Operator Reference.
local hover = ask("textDocument/hover", { position = place("+") })
assert(hover and hover.contents.value:find("** — Add", 1, true), "no operator card on hover")

for _, c in ipairs(vim.lsp.get_clients()) do
  c:stop()
end
vim.fn.delete(folder, "rf")
--- Says what a machine without some tool leaves unchecked. With
--- NITPICK_REQUIRE_TOOLS=1 that is a failure.
local function skipped(what)
  local required = not vim.list_contains({ "", "0" }, vim.env.NITPICK_REQUIRE_TOOLS or "")
  assert(not required, "NITPICK_REQUIRE_TOOLS is set, but not checked: " .. what)
  print("skipped: " .. what)
end
if not have_npkc then
  skipped("compiler diagnostics and the failsafe report (no npkc)")
end
if not have_cc then
  skipped("colours from the Tree-sitter grammar (no cc)")
end
print("Neovim checks passed")
