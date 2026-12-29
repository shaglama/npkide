-- Options of a Nitpick buffer. A file after/ftplugin/nitpick.lua in your own
-- configuration can change them.
if vim.b.did_ftplugin then
  return
end
vim.b.did_ftplugin = true

vim.bo.commentstring = "// %s"
vim.bo.comments = "s1:/*,mb:*,ex:*/,:///,://"
vim.bo.suffixesadd = ".npk"
-- As npkfmt indents when the project does not say otherwise.
vim.bo.expandtab = true
vim.bo.shiftwidth = 4
vim.bo.softtabstop = 4
vim.b.undo_ftplugin = "setlocal commentstring< comments< suffixesadd< expandtab< shiftwidth< softtabstop<"

-- Colours that need no language server, once the parser is built. How to do
-- that is in the README.
if #vim.api.nvim_get_runtime_file("parser/nitpick.*", false) > 0 then
  pcall(vim.treesitter.start)
  vim.b.undo_ftplugin = vim.b.undo_ftplugin .. " | lua pcall(vim.treesitter.stop)"
end
