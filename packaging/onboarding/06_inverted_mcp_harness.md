# Lesson 6: Connecting Your External AI Harness (Inverted MCP Control Plane)

Start Anvil (`nitpick-ide`) or run headless `nitpickd --mcp --workspace .`, then register the stdio bridge with your official CLI harness (zero OAuth token extraction):

```sh
agy mcp add nitpick-ide --command nitpick-mcp-stdio --args '--workspace .'
codex mcp add nitpick-ide -- nitpick-mcp-stdio --workspace .
muse mcp register nitpick-ide --stdio 'nitpick-mcp-stdio --workspace .'
claude mcp add nitpick-ide -- nitpick-mcp-stdio --workspace .
grok mcp add nitpick-ide --command 'nitpick-mcp-stdio --workspace .'
```

External agents can inspect `ide.workbench.get_context`, query `nitpick.graph.failsafe` / `nitpick.verify.z3`, post markdown updates to the Chat Pane via `ide.chat.post_message`, and propose human-gated diffs via `ide.chat.propose_diff` (never modifying disk until you click **Accept & Apply**).
