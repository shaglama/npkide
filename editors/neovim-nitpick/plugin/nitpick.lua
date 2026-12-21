if vim.g.loaded_nitpick_nvim then
  return
end
vim.g.loaded_nitpick_nvim = true

local nitpick = require("nitpick")
if not nitpick.configured then
  nitpick.setup()
end
vim.api.nvim_create_user_command("NitpickFailsafe", nitpick.show_failsafe, {})
vim.api.nvim_create_user_command("NitpickSyncFailsafe", nitpick.sync_failsafe, {})
vim.api.nvim_create_user_command("NitpickBorrows", nitpick.show_borrows, {})
vim.api.nvim_create_user_command("NitpickLimits", nitpick.show_limits, {})
vim.api.nvim_create_user_command("NitpickDocs", nitpick.open_docs, {})
vim.api.nvim_create_user_command("NitpickFormat", nitpick.format_buffer, {})
vim.api.nvim_create_user_command("NitpickRestart", nitpick.restart, {})
