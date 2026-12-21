# Lesson 6 · Connect an MCP client

Anvil can share a local Nitpick workspace with a client that supports the Model Context Protocol (MCP). The client starts a stdio bridge. The bridge discovers the running daemon for that workspace and authenticates to its loopback endpoint. The client controls which model, if any, receives the data.

Use a trusted project and client. An MCP client can read workspace files and request analysis. Review the client's own filesystem access separately from Anvil's proposal controls.

## Connect

1. Start Anvil and open **Chat & Diffs**. Keep the daemon running.
2. In the client's stdio server configuration, set the command to the absolute path of `bin/nitpick-mcp-stdio`. Pass `--workspace` and the absolute path of the same project as two arguments.
3. Start the client under the same user account and runtime environment as the daemon. Request `tools/list` and look for `nitpick.docs.lookup`. The bridge expects one JSON-RPC message per line.

For a quick check without a client, run the following from the extracted Linux archive while the README demo is running.

```sh
./bin/nitpick-mcp-stdio --workspace "$PWD/demo" <<'JSON'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"lesson","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"nitpick.docs.lookup","arguments":{"query":"D-179"}}}
JSON
```

Expect an initialization reply and a documentation result. If discovery fails, check that the workspace contains `.nitpick/mcp-endpoint.json` and that both processes share `XDG_RUNTIME_DIR` or the same temporary directory. Restart the bridge after restarting the daemon. The daemon removes its endpoint and token files when it is stopped with Ctrl+C or a terminate signal, so a leftover file means it was killed. Keep session files and tokens private.

## Work with the project

| Tool | Arguments and behavior |
| --- | --- |
| `ide.workbench.get_context` | No arguments. Returns the file, line and selection the person has in front of them in Anvil, plus the open tabs and panes. Anvil reports this every few seconds. |
| `ide.workbench.read_buffer` | Supply `relPath`, such as `lesson_01.npk`. Add `startLine` and `endLine` to read part of a long file. `content` is the text and `numberedContent` is the same text with line numbers. Quote the returned `sha256` when proposing changes. Save browser drafts first. |
| `ide.workbench.open_location` | Supply `relPath` and optionally `line` and `col`. Anvil opens the file and moves the cursor there. |
| `ide.pane.get_snapshot` | Supply `pane`: `diagnostics`, `failsafe`, `borrows`, `limits`, `z3` or `diffopt`. Returns what that pane showed after its last run. |
| `nitpick.graph.failsafe` | Supply `entryRelPath` to inspect the entry point with `npkc`. |
| `nitpick.verify.z3` | Supply `entryRelPath` to check the compiler's proof obligations. |
| `nitpick.build.run_gated` | Set `action` to `check`, `fmt_check` or `verify`. Set `entryRelPath` if the entry file differs from `src/main.npk`. |
| `ide.chat.post_message` | Supply `markdown` and an optional `agentBadge`. Omit `threadId` to post to the default thread shown in Anvil. |
| `ide.chat.propose_diff` | Supply `title`, `rationaleMarkdown` and `hunks`. Each file needs one entry with `relPath`, `expectedBaseSha256` and `unifiedDiff`. |
| `ide.workbench.get_diff_status` | Supply the returned `proposalId` to check the decision. |
| `nitpick.docs.lookup` | Supply `query`, or `errorCode` for one diagnostic. Each result is the start of a section and carries a `sectionId`. Pass `sectionId` to read that section whole, with its subsections. |

Every tool in `tools/list` carries a description and a JSON schema for its arguments, so a client can discover the rest from there. `prompts/list` offers five ready-made workflows, such as `nitpick/discharge-z3-obligation`, each of which takes the entry file as its argument.

Inspect the proposed changes in **Chat & Diffs**. Choose **Accept & Apply** or reject the proposal. If a file has changed, read it again and regenerate the proposal from the current contents. Approved files are replaced individually. A write failure during a multi-file change can leave earlier replacements in place.

For headless use, start `nitpickd --mcp --workspace /absolute/path/to/project` instead of Anvil. This mode omits the browser workbench and its approval controls. Use Anvil for interactive review.
