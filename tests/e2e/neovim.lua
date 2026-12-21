-- Load with nvim --headless -u NONE -i NONE -l tests/e2e/neovim.lua
local plugin = vim.env.NITPICK_NVIM or "editors/neovim-nitpick"
vim.opt.runtimepath:prepend(vim.fn.fnamemodify(plugin, ":p"))
dofile(plugin .. "/ftdetect/nitpick.lua")
dofile(plugin .. "/plugin/nitpick.lua")
require("nitpick").setup({ cmd = { vim.env.NITPICKD_BIN or "target/debug/nitpickd", "--lsp" } })
vim.cmd("filetype on")
vim.cmd("edit fixtures/npk/16_err_lex_003_hex_prefix.npk")
assert(vim.bo.filetype == "nitpick", "file type detection failed")
assert(vim.wait(6000, function()
  return #vim.diagnostic.get(0) > 0
end), "no lexical diagnostics from nitpickd")
assert(vim.diagnostic.get(0)[1].code == "NITPICK-LEX-003")
local clients = vim.lsp.get_clients({ bufnr = 0, name = "nitpickd" })
assert(#clients == 1, "expected a single attached client")
local result = clients[1]:request_sync("textDocument/documentSymbol", {
  textDocument = vim.lsp.util.make_text_document_params(),
}, 3000, 0)
assert(result.result[1].name == "main", "expected main in document outline")
vim.api.nvim_buf_set_lines(0, 0, -1, false, {"mod:a;int32:x=1i32+2i32;"})
vim.cmd("NitpickFormat")
assert(vim.wait(6000, function()
  return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), "\n"):find("1i32 + 2i32", 1, true) ~= nil
end), "NitpickFormat never applied the edit")
-- Hover on an operator shows its row of the Operator Reference.
local row, col
for i, line in ipairs(vim.api.nvim_buf_get_lines(0, 0, -1, false)) do
  local at = line:find("+", 1, true)
  if at then
    row, col = i - 1, at - 1
  end
end
assert(row, "the formatted buffer lost its +")
-- The buffer's own number, not 0: Neovim sends a pending change ahead of a
-- request only when it is told which buffer the request is about.
local hover = clients[1]:request_sync("textDocument/hover", {
  textDocument = vim.lsp.util.make_text_document_params(),
  position = { line = row, character = col },
}, 3000, vim.api.nvim_get_current_buf())
assert(hover.result and hover.result.contents.value:find("** — Add", 1, true), "no operator card on hover")
-- :NitpickDocs goes through the plugin's own request path and opens a float.
vim.api.nvim_win_set_cursor(0, { 1, 0 })
vim.cmd("NitpickDocs")
assert(vim.wait(6000, function()
  for _, win in ipairs(vim.api.nvim_list_wins()) do
    if vim.api.nvim_win_get_config(win).relative ~= "" then
      return true
    end
  end
  return false
end), "NitpickDocs never opened its window")
clients[1]:stop()
print("Neovim checks passed")
