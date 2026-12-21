if vim.g.loaded_nitpick_nvim then
  return
end
vim.g.loaded_nitpick_nvim = true

local nitpick = require("nitpick")
vim.api.nvim_create_user_command("NitpickFailsafe", nitpick.show_failsafe, {})
vim.api.nvim_create_user_command("NitpickVerify", nitpick.verify_z3, {})
vim.api.nvim_create_user_command("NitpickDocs", nitpick.open_docs, {})
vim.api.nvim_create_user_command("NitpickDualOpt", nitpick.run_dual_opt, {})
vim.api.nvim_create_user_command("NitpickFormat", nitpick.format_buffer, {})
