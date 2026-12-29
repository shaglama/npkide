//! What an agent reads before it calls anything: a description and an input
//! schema for each tool, a name and description for each resource, and the
//! text of each workflow prompt. The handlers in `tools.rs` are the truth; this
//! file says the same thing in the form MCP clients show to a model.

use serde_json::{json, Value};

fn text(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn integer(description: &str, minimum: u64) -> Value {
    json!({ "type": "integer", "minimum": minimum, "description": description })
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

const REL_PATH: &str = "Path relative to the workspace root, with `/` separators.";
const ENTRY: &str = "Entry file relative to the workspace root. Defaults to `src/main.npk`.";
const THREAD: &str = "Chat thread id. Omit for the default thread.";
const BADGE: &str = "Short name shown beside your messages, such as `Reviewer`.";

/// Description and JSON Schema for one tool, or `None` for a name this server
/// does not serve.
pub fn tool_spec(name: &str) -> Option<(&'static str, Value)> {
    let spec = match name {
        "ide.chat.list_threads" => (
            "List the chat threads in the Anvil chat dock and name the active one.",
            object(json!({}), &[]),
        ),
        "ide.chat.read_thread" => (
            "Read messages from a chat thread, oldest first. Pass the last `latestSeq` as `afterSeq` to read updates. Replace a streaming message by `msgId` when its sequence advances.",
            object(
                json!({
                    "threadId": text(THREAD),
                    "afterSeq": integer("Return only messages with a higher sequence number. Defaults to 0.", 0),
                    "limit": integer("Most messages to return. Defaults to 50.", 1),
                }),
                &[],
            ),
        ),
        "ide.chat.post_message" => (
            "Post a Markdown message to the person in the Anvil chat dock. This only speaks; it changes no file.",
            object(
                json!({
                    "markdown": text("The message, in Markdown. A link such as [parse](src/parse.npk#L12) opens that line in Anvil. HTML shows as text and pictures are not loaded."),
                    "agentBadge": text(BADGE),
                    "threadId": text(THREAD),
                    "role": { "type": "string", "enum": ["assistant", "auditor", "system"], "description": "Who is speaking. Defaults to `assistant`." },
                    "correlationId": text("Idempotency key unique within this thread. Required for streams. Reuse it for all chunks and retries."),
                    "stream": object(
                        json!({
                            "chunkIndex": integer("Consecutive position from 0. Send only new text, keeping role and badge unchanged.", 0),
                            "final": { "type": "boolean", "description": "True on the last chunk." },
                        }),
                        &["chunkIndex", "final"],
                    ),
                }),
                &["markdown"],
            ),
        ),
        "ide.chat.await_user_reply" => (
            "Ask a question in the chat dock or resume waiting for its first user reply. Pass the returned requestState to resume without posting a duplicate.",
            {
                let mut schema = object(
                    json!({
                        "promptMarkdown": text("The question, in Markdown."),
                        "quickChoices": { "type": "array", "items": { "type": "string" }, "description": "Short answers offered as buttons." },
                        "timeoutSec": integer("Wait up to the configured limit (default 50 seconds). Set 0 to poll immediately.", 0),
                        "threadId": text(THREAD),
                        "requestState": text("Resume a previous question using its returned state. The original question and choices are reused."),
                    }),
                    &[],
                );
                schema["anyOf"] = json!([{ "required": ["promptMarkdown"] }, { "required": ["requestState"] }]);
                schema
            },
        ),
        "ide.chat.propose_diff" => (
            "Propose an edit for the person to accept or reject in Anvil. Nothing is written until they accept. Read the file with `ide.workbench.read_buffer` first: each hunk must carry the `sha256` it returned, and a proposal against stale text is refused.",
            object(
                json!({
                    "title": text("One line naming the change."),
                    "rationaleMarkdown": text("Why the change is right, in Markdown."),
                    "agentBadge": text(BADGE),
                    "threadId": text(THREAD),
                    "hunks": {
                        "type": "array",
                        "minItems": 1,
                        "description": "One entry per file.",
                        "items": object(
                            json!({
                                "relPath": text(REL_PATH),
                                "expectedBaseSha256": text("The `sha256` that `ide.workbench.read_buffer` returned for the text this diff was made against."),
                                "unifiedDiff": text("A unified diff of the file, with `@@ -a,b +c,d @@` hunk headers."),
                            }),
                            &["relPath", "expectedBaseSha256", "unifiedDiff"],
                        ),
                    },
                }),
                &["title", "hunks"],
            ),
        ),
        "ide.workbench.get_context" => (
            "What the person is looking at in Anvil: the workspace root, the active file and cursor, open tabs and open panes.",
            object(json!({}), &[]),
        ),
        "ide.workbench.read_buffer" => (
            "Read a file of the open project. Returns its text exactly as stored, the same text with line numbers, the `sha256` a diff proposal must quote, `lineEnding` (`lf`, `crlf`, `mixed` or `none`) and `finalNewline`; keep the file's line endings in a diff. Edits the person has typed in Anvil but not saved are not included, so ask them to save first when it matters.",
            object(
                json!({
                    "relPath": text(REL_PATH),
                    "startLine": integer("First line to return, from 1. Defaults to the first line.", 1),
                    "endLine": integer("Last line to return, inclusive. Defaults to the last line.", 1),
                    "preferUnsavedBuffer": { "type": "boolean", "description": "Read a draft that a client staged through the workbench API, when there is one. Defaults to true; false always reads the file on disk." },
                }),
                &["relPath"],
            ),
        ),
        "ide.workbench.open_location" => (
            "Point the person at a place in a file: Anvil opens it and moves the cursor there.",
            object(
                json!({
                    "relPath": text(REL_PATH),
                    "line": integer("Line, from 1. Defaults to 1.", 1),
                    "col": integer("Column, from 1. Defaults to 1.", 1),
                }),
                &["relPath"],
            ),
        ),
        "ide.workbench.get_diff_status" => (
            "Whether a diff proposal is still waiting, was applied, was rejected, or no longer fits the file.",
            object(
                json!({ "proposalId": text("The `proposalId` that `ide.chat.propose_diff` returned.") }),
                &["proposalId"],
            ),
        ),
        "ide.pane.get_snapshot" => (
            "The data behind one Anvil pane as of its last run. A pane that has not run yet returns `status: empty`.",
            object(
                json!({
                    "pane": { "type": "string", "enum": ["diagnostics", "failsafe", "borrows", "limits", "z3", "diffopt", "trap"], "description": "Which pane. Defaults to `failsafe`. `diffopt` holds the last O0/O2 comparison the person ran, and `trap` the last program they traced to its first trap: the error, the lines it went through and the call chain." },
                }),
                &[],
            ),
        ),
        "nitpick.graph.failsafe" => (
            "Compile the entry file and report which errors can reach `failsafe`, which arms are missing or dead, and where a `defer` would be skipped by a trap. Needs `npkc`.",
            object(
                json!({
                    "entryRelPath": text(ENTRY),
                    "errorFilter": text("Only report errors whose name contains this text."),
                }),
                &[],
            ),
        ),
        "nitpick.graph.borrows" => (
            "Borrows, moves and unpaired allocations in one function, read from the source text. A source-level view, not the compiler's borrow check.",
            object(
                json!({
                    "relPath": text("File to read, relative to the workspace root. Defaults to `src/main.npk`."),
                    "fnName": text("Function to inspect. Defaults to `main`."),
                }),
                &[],
            ),
        ),
        "nitpick.limits.evaluate" => (
            "The `Rules` in a file with the integer range each allows, struct fields whose rule excludes zero, borrows of `limit` fields, loops with no `decreases` or `unbounded`, and recursive call cycles. Read from the source text.",
            object(
                json!({ "relPath": text("File to read, relative to the workspace root. Defaults to `src/main.npk`.") }),
                &[],
            ),
        ),
        "nitpick.verify.z3" => (
            "Compile the entry file, then run its proof obligations through Z3. Returns each obligation as discharged, open or over budget. Needs `npkc` and `z3`. Compiler errors come back instead when the file does not compile.",
            object(json!({ "entryRelPath": text(ENTRY) }), &[]),
        ),
        "nitpick.docs.lookup" => (
            "Search the offline Nitpick reference, or fetch the page for one diagnostic code. A search returns its best matches in `results`. Each is the start of a section and carries its `sectionId`; pass that id back to read the section whole, with its subsections. Works with no network.",
            object(
                json!({
                    "query": text("Words to search for, such as `failsafe` or `limit rules`."),
                    "errorCode": text("A diagnostic code, such as `NITPICK-REACH-002`. When given, `query` is ignored."),
                    "sectionId": { "type": "integer", "minimum": 0, "description": "The `sectionId` of an earlier result. When given, the whole section comes back and the other arguments are ignored." },
                }),
                &[],
            ),
        ),
        "nitpick.build.run_gated" => (
            "Run one read-only check on the entry file: `check` compiles it, `fmt_check` reports whether the formatter would change it, `verify` compiles and runs Z3. Nothing is built or written.",
            object(
                json!({
                    "action": { "type": "string", "enum": ["check", "fmt_check", "verify"], "description": "Which check to run." },
                    "entryRelPath": text(ENTRY),
                }),
                &["action"],
            ),
        ),
        _ => return None,
    };
    Some(spec)
}

/// A short name and a description for one resource URI.
pub fn resource_spec(uri: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match uri {
        "nitpick://workspace/manifest" => (
            "Workspace",
            "The folder this server was started on.",
            "application/json",
        ),
        "nitpick://workspace/diagnostics" => (
            "Compiler diagnostics",
            "Diagnostics from the last compiler run in Anvil or through a tool.",
            "application/json",
        ),
        "nitpick://workspace/failsafe-ledger" => (
            "Failsafe ledger",
            "The failsafe pane's last result: required, missing and dead arms.",
            "application/json",
        ),
        "nitpick://workspace/obligations" => (
            "Proof obligations",
            "The last Z3 run: every obligation and whether it was discharged.",
            "application/json",
        ),
        "nitpick://chat/active-thread" => (
            "Active chat thread",
            "The latest messages in the thread selected in the chat dock.",
            "application/json",
        ),
        "nitpick://docs/spec/{doc_slug}" => (
            "Reference page",
            "The section of the offline Nitpick reference that best matches `{doc_slug}`, a topic or diagnostic code, whole and with its subsections.",
            "text/markdown",
        ),
        _ => return None,
    })
}

/// Description, arguments and text of one workflow prompt.
pub fn prompt_spec(name: &str) -> Option<(&'static str, Value, &'static str)> {
    let entry_arg = json!([{ "name": "entryRelPath", "description": ENTRY, "required": false }]);
    Some(match name {
        "nitpick/discharge-z3-obligation" => (
            "Work an open proof obligation down to a contract or code change the person can accept.",
            entry_arg,
            "Help discharge the open proof obligations in {entry}.\n\n\
             1. Call `nitpick.verify.z3` for {entry}. If it returns compiler diagnostics, stop and report them: nothing can be proved until the file compiles.\n\
             2. For each obligation that is open or over budget, call `ide.workbench.read_buffer` and read the code at its location. Say in one sentence what the solver could not show.\n\
             3. Decide which is true: the code can really go wrong there, or a `requires`, `ensures`, `invariant` or `limit` rule is missing that would let the solver see it cannot. Use `nitpick.docs.lookup` for the exact form of a clause.\n\
             4. Propose the smallest change with `ide.chat.propose_diff`, quoting the `sha256` you read. Do not weaken a contract to make a proof pass, and do not remove the check.\n\
             5. After the person accepts, run `nitpick.verify.z3` again and report what is discharged and what is still open.",
        ),
        "nitpick/audit-o0-o2-divergence" => (
            "Find out why a program behaves differently with and without optimisation.",
            entry_arg,
            "Audit {entry} for behaviour that changes under optimisation.\n\n\
             1. Call `ide.pane.get_snapshot` with pane `diffopt`. If it is empty or is about another file, ask the person to run the O0/O2 comparison in Anvil for {entry} and call it again. It holds the exit code and output of both builds and the IR diff.\n\
             2. If the two builds agree, say so and stop.\n\
             3. If they differ, look for the usual causes in the source with `ide.workbench.read_buffer`: a value read before it is set, arithmetic whose wrap or trap behaviour the code relies on, and code that depends on evaluation order.\n\
             4. Run `nitpick.build.run_gated` with `check` and `nitpick.verify.z3` to see whether the compiler or the solver already objects to that code.\n\
             5. Report the line you suspect and why. If the source is well defined and the builds still differ, say plainly that this looks like a compiler fault and give the smallest program that shows it.",
        ),
        "nitpick/resolve-failsafe-and-defers" => (
            "Bring `failsafe` in line with the errors that can reach it, and check `defer` blocks against traps.",
            entry_arg,
            "Bring the `failsafe` of {entry} in line with the errors that can reach it.\n\n\
             1. Call `nitpick.graph.failsafe` for {entry}.\n\
             2. For each missing arm, say where the error comes from, then propose the arm with `ide.chat.propose_diff`. Give each arm its own exit code between 1 and 255 and ask the person which code they want when the file shows no convention. `(*)` does not count as naming an error.\n\
             3. For each dead arm, say that no path reaches it and ask before removing it.\n\
             4. For each defer hazard, explain that a trap goes straight to `failsafe` and skips the `defer`, and say what would be left undone. Suggest handling the failure as a value where the cleanup matters.\n\
             5. Run `nitpick.build.run_gated` with `check` after the person accepts, and report the result.",
        ),
        "nitpick/idiomatic-port-review" => (
            "Review code ported from another language for places where it fights Nitpick.",
            json!([{ "name": "relPath", "description": REL_PATH, "required": false }]),
            "Review {entry} as code ported to Nitpick from another language.\n\n\
             1. Read it with `ide.workbench.read_buffer`, then run `nitpick.build.run_gated` with `check` and with `fmt_check`.\n\
             2. Call `nitpick.limits.evaluate` and `nitpick.graph.borrows` for the file.\n\
             3. Look for habits carried over from the source language: sentinel values where a `Result` or an `Optional` belongs, ranges checked by hand where a `limit` rule would state them once, loops with no `decreases`, errors swallowed instead of named in `failsafe`, and borrows held longer than their use.\n\
             4. Check each point against the reference with `nitpick.docs.lookup` before you raise it. Report only what the reference supports.\n\
             5. List the findings most important first, each with its line and the idiomatic form. Propose diffs only for the ones the person picks.",
        ),
        "nitpick/cross-family-handoff" => (
            "Write a handoff note another agent can pick the work up from.",
            entry_arg,
            "Write a handoff for another agent taking over work on {entry}.\n\n\
             1. Call `ide.workbench.get_context` and read the chat with `ide.chat.read_thread`.\n\
             2. Run `nitpick.build.run_gated` with `check`, and `nitpick.verify.z3` if it compiles, so the note states the current result and not a remembered one.\n\
             3. Post one message with `ide.chat.post_message` that gives: what the person asked for, in their words; what is done and how it was checked; what is still open, with the diagnostic or obligation for each; decisions the person made and their reasons; and anything you tried that did not work.\n\
             4. Keep claims you did not check apart from the ones you did, and say which is which.",
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nitpick_proto::constants::{ALL_MCP_PROMPTS, ALL_MCP_RESOURCES, ALL_MCP_TOOLS};

    #[test]
    fn every_tool_resource_and_prompt_is_described() {
        for name in ALL_MCP_TOOLS {
            let (description, schema) = tool_spec(name).unwrap_or(("", json!(null)));
            assert!(description.len() > 40, "{name} needs a real description");
            assert_eq!(schema["type"], "object", "{name}");
            assert!(schema["properties"].is_object(), "{name}");
            // Every required argument is a declared property.
            for required in schema["required"].as_array().into_iter().flatten() {
                let key = required.as_str().unwrap_or("");
                assert!(schema["properties"][key].is_object(), "{name}: {key}");
            }
        }
        for uri in ALL_MCP_RESOURCES {
            assert!(resource_spec(uri).is_some(), "{uri}");
        }
        for name in ALL_MCP_PROMPTS {
            let (description, arguments, body) = prompt_spec(name).unwrap_or(("", json!(null), ""));
            assert!(!description.is_empty() && arguments.is_array(), "{name}");
            assert!(body.contains("{entry}") && body.contains("1."), "{name}");
        }
        assert!(tool_spec("ide.unknown").is_none());
    }
}
