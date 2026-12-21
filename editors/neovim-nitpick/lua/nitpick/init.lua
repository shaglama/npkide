local M = {}

function M.setup(opts)
  opts = opts or {}
  vim.api.nvim_create_autocmd("FileType", {
    pattern = "nitpick",
    callback = function(ev)
      vim.lsp.start({
        name = "nitpickd",
        cmd = opts.cmd or { "nitpickd", "--lsp" },
        root_dir = vim.fs.dirname(vim.fs.find({ "nitpick.toml", ".git" }, { upward = true })[1]),
        bufnr = ev.buf,
      })
    end,
  })
end

function M.show_failsafe()
  vim.lsp.buf_request(0, "nitpick/failsafePaths", { textDocument = vim.lsp.util.make_text_document_params() })
end

function M.verify_z3()
  vim.lsp.buf_request(0, "nitpick/verifyAction", { uri = vim.uri_from_bufnr(0), action = "verify_fn" })
end

function M.open_docs()
  vim.lsp.buf_request(0, "nitpick/docAtNode", vim.lsp.util.make_position_params())
end

function M.run_dual_opt()
  vim.lsp.buf_request(0, "nitpick/dualOptDiff", { targetPath = vim.api.nvim_buf_get_name(0) })
end

function M.format_buffer()
  vim.lsp.buf.format({ async = false })
end

return M
