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
clients[1]:stop()
print("Neovim checks passed")
