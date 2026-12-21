# Lesson 6 · Connect an MCP client

Anvil can share a local Nitpick workspace with a client that supports the Model Context Protocol (MCP). The client starts a stdio bridge. The bridge discovers the running daemon for that workspace and authenticates over its Unix socket. With an older daemon that publishes only a loopback HTTP endpoint, the bridge uses that endpoint. The client controls which model, if any, receives the data.

Use a trusted project and client. An MCP client can read workspace files and request analysis. Review the client's own filesystem access separately from Anvil's proposal controls.

## Connect

1. Start Anvil and open **Chat & Diffs**. Keep the daemon running.
2. In the client's stdio server configuration, set the command to the absolute path of `bin/nitpick-mcp-stdio`. Pass `--workspace` and the absolute path of the same project as two arguments. (You can inspect the merged 4-layer config for a workspace with `bin/nitpickd --print-config --workspace /absolute/path/to/project`.)
3. Start the client under the same user account and runtime environment as the daemon. Request `tools/list` and look for `nitpick.docs.lookup`. The bridge expects one JSON-RPC message per line and handles concurrent requests cleanly.

**Settings** shows which MCP transports were enabled at startup. Restart Anvil after changing `[mcp_server]`. Use `transport = "uds_only"` to disable MCP over HTTP and keep the bridge working. Use `enabled = false` to run the editor without MCP. A workspace cannot loosen these user settings.

For a quick check without a client, run the following from the extracted Linux archive while the README demo is running.

```sh
./bin/nitpick-mcp-stdio --workspace "$PWD/demo" <<'JSON'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"lesson","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"nitpick.docs.lookup","arguments":{"query":"D-179"}}}
JSON
```

Expect an initialization reply and a documentation result. The bridge finds the daemon through a session file in the runtime directory (`$XDG_RUNTIME_DIR/nitpick`, or `nitpick-<uid>` in the temporary directory), which only you can write. If discovery fails, check that the daemon is running for the same workspace path and that both processes share `XDG_RUNTIME_DIR` or the same temporary directory. The workspace's own `.nitpick/mcp-endpoint.json` is a copy for you to look at; the bridge does not go by it, so a file of that name that arrives with a checkout cannot decide where your token is sent. Restart the bridge after restarting the daemon. The daemon removes its endpoint and token files when it is stopped with Ctrl+C or a terminate signal, so check for a stale session if a daemon was interrupted. Keep session files and tokens private.

## Tools (16)

| Tool | Arguments and behavior |
| --- | --- |
| `ide.workbench.get_context` | No arguments. Returns the file, line and selection the person has in front of them in Anvil, plus the open tabs and panes. Anvil reports this every few seconds. |
| `ide.workbench.read_buffer` | Supply `relPath`, such as `lesson_01.npk`. Add `startLine` and `endLine` to read part of a long file. `content` is the text and `numberedContent` is the same text with line numbers. Quote the returned `sha256` when proposing changes. Save browser drafts first. |
| `ide.workbench.open_location` | Supply `relPath` and optionally `line` and `col`. Anvil opens the file and moves the cursor there. |
| `ide.pane.get_snapshot` | Supply `pane`: `diagnostics`, `failsafe`, `borrows`, `limits`, `z3` or `diffopt`. Returns what that pane showed after its last run. |
| `nitpick.graph.failsafe` | Supply `entryRelPath` to inspect the entry point with `npkc`. |
| `nitpick.verify.z3` | Supply `entryRelPath` to check the compiler's proof obligations with Z3. |
| `nitpick.verify.nikos` | Supply `entryRelPath` to run the NIKOS / IKOS abstract-interpretation pass (when `ikos-analyzer` is installed). |
| `nitpick.diffopt.compare` | Supply `entryRelPath` (and optional `args`) to compare `-O0` vs `-O2` exit status, stdout/stderr, and LLVM IR diff. |
| `nitpick.build.run_gated` | Set `action` to `check`, `fmt_check` or `verify`. Set `entryRelPath` if the entry file differs from `src/main.npk`. |
| `ide.chat.post_message` | Supply `markdown` and an optional `agentBadge`. Omit `threadId` to post to `default`. Pass it explicitly for other threads, even if they are selected in the UI. |
| `ide.chat.list_threads` | Get the thread names and `activeThreadId`. The resource `nitpick://chat/active-thread` follows the UI selection. |
| `ide.chat.read_thread` | Supply `threadId` and optionally `afterSeq` and `limit`. Keep the returned `latestSeq` for the next poll. |
| `ide.chat.await_user_reply` | Ask using `promptMarkdown` and optional `quickChoices` or pass `requestState` to resume. |
| `ide.chat.propose_diff` | Supply `title`, `rationaleMarkdown` and `hunks`. Each file needs one entry with `relPath`, `expectedBaseSha256` and `unifiedDiff`. |
| `ide.workbench.get_diff_status` | Supply the returned `proposalId` to check the decision. |
| `nitpick.docs.lookup` | Supply `query`, or `errorCode` for one diagnostic. Each result is the start of a section and carries a `sectionId`. Pass `sectionId` to read that section whole, with its subsections. |

## Resources (6) & Prompts (5)

`resources/list` exposes six live workspace resources, and `resources/templates/list` advertises the `nitpick://docs/spec/{slug}` Markdown reference template:

- `nitpick://workspace/manifest` — parsed `nitpick.toml` (when present), `workspaceRoot`, and workspace `.npk` file list.
- `nitpick://workspace/ide-config` — merged 4-layer `.nitpick/ide.toml` configuration.
- `nitpick://chat/active-thread` — active thread ID and recent messages.
- `nitpick://panes/diagnostics` — latest compiler/static diagnostic snapshot.
- `nitpick://panes/z3-proof-table` — latest Z3 verification obligation table.
- `nitpick://docs/bundle-index` — summary index of the bundled offline Nitpick reference.

`prompts/list` offers five ready-made workflows (`nitpick/discharge-z3-obligation`, `nitpick/audit-o0-o2-divergence`, `nitpick/resolve-failsafe-and-defers`, `nitpick/idiomatic-port-review`, `nitpick/cross-family-handoff`), each taking the entry file as its argument.

## Stream one reply and ask a question

Use these as the `arguments` of two consecutive `ide.chat.post_message` calls. Each chunk carries only the new text.

```json
{"threadId":"review","correlationId":"check-1","markdown":"The compiler ","stream":{"chunkIndex":0,"final":false}}
```

```json
{"threadId":"review","correlationId":"check-1","markdown":"finished.","stream":{"chunkIndex":1,"final":true}}
```

Open `review` in **Chat & Diffs** to see one message. Start indexes at zero and keep the role, badge and correlation ID stable. Retry the same chunk if delivery is uncertain. A stream retains its `msgId` while `seq` advances. Replace the earlier message with the same ID in that thread when polling. Ordinary messages may also use a correlation ID to deduplicate retries within a thread.

Now call `ide.chat.await_user_reply` with these arguments.

```json
{"threadId":"review","promptMarkdown":"Which check should I run?","quickChoices":["Verify","Format"],"timeoutSec":0}
```

Zero polls immediately. If the response says `input_required`, keep its `requestState`. Choose a button or type a reply in Anvil. Call the same tool with `requestState` set to the saved value and `timeoutSec` set to zero to retrieve the answer. The saved state works after a daemon restart. Without an explicit timeout the daemon waits up to `mcp_server.await_reply_max_sec` seconds, normally 50. Each question takes the first subsequent user reply in its thread. Use separate threads for concurrent questions.

## Review changes

Inspect the proposed changes in **Chat & Diffs**. Choose **Accept & Apply** or reject the proposal (with an optional reason). If a file has changed, read it again and regenerate the proposal from the current contents. Save or reload any drafts touched by the proposal before applying it. If a write fails partway through, Anvil attempts to restore the original files and marks the proposal as a conflict. Check the reported files before retrying.

For headless use, start `nitpickd --mcp --workspace /absolute/path/to/project` instead of Anvil. This mode omits the browser workbench and its approval controls. Use Anvil for interactive review.
