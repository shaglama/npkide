if vim.g.loaded_nitpick_nvim then
  return
end
vim.g.loaded_nitpick_nvim = true

local nitpick = require("nitpick")
-- A plugin manager runs the user's setup() right after this file. The
-- defaults wait for it: a server they had started would be kept, and the
-- user's `cmd` and `compiler_diagnostics` with it ignored.
vim.schedule(function()
  if not nitpick.configured then
    nitpick.setup()
  end
end)
vim.api.nvim_create_user_command("NitpickFailsafe", nitpick.show_failsafe, {})
vim.api.nvim_create_user_command("NitpickSyncFailsafe", nitpick.sync_failsafe, {})
vim.api.nvim_create_user_command("NitpickBorrows", nitpick.show_borrows, {})
vim.api.nvim_create_user_command("NitpickLimits", nitpick.show_limits, {})
vim.api.nvim_create_user_command("NitpickDocs", nitpick.open_docs, {})
vim.api.nvim_create_user_command("NitpickFormat", nitpick.format_buffer, {})
vim.api.nvim_create_user_command("NitpickRestart", nitpick.restart, {})
