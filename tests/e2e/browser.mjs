// Run against the production assets and the real local daemon.
import assert from "node:assert/strict";
import { copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { agent, openBrowser, parts, project, serve, skipped } from "./workbench.mjs";

const work = await project();
const { root } = work;
const hello = join(root, "hello.npk");
await copyFile("fixtures/npk/01_hello.npk", hello);
await copyFile("fixtures/npk/12_divz_literal.npk", join(root, "divz_literal.npk"));
await copyFile("packaging/onboarding/trapdemo.npk", join(root, "trapdemo.npk"));
await writeFile(join(root, "note.md"), "# Notes\n");
// This suite exercises explicit Analyze and Verify Z3 clicks; automatic
// checks and verification are covered by checks.mjs and the other suites.
await mkdir(join(root, ".nitpick"), { recursive: true });
await writeFile(
  join(root, ".nitpick/ide.toml"),
  '[toolchain]\nshadow_debounce_ms = 0\n\n[verify]\ntrigger = "manual"\n',
);
let daemon, browser, page;
try {
  daemon = await serve(work);
  const { link, url, token } = daemon;
  const opened = await openBrowser();
  ({ browser, page } = opened);
  // One intentional stale save below logs a 409; it is allowed only during
  // that step, so an unexpected conflict anywhere else still fails the run.
  const { errors, allowed } = opened;
  // Opened without the link, the page asks for it and shows no workbench.
  const bare = await browser.newPage();
  await bare.goto(url);
  await bare.getByRole("alert").getByText("Open Anvil from its link").waitFor();
  assert.equal(await bare.getByLabel("Workspace file").count(), 0);
  assert.ok(!(await bare.content()).includes(token));
  await bare.close();
  // Opened with it, the page keeps the token for the tab and clears the address.
  await page.goto(link);
  await page.waitForFunction(() => location.hash === "");
  assert.equal(await page.evaluate(() => sessionStorage.getItem("nitpick-ui-token")), token);
  const { file, button, status, tab, text, waitForText, filesListed } = parts(page);
  // Choose the file explicitly; which one opens first is not under test.
  await filesListed();
  await file.selectOption("divz_literal.npk");
  await waitForText("divz_literal");
  assert.equal(await file.inputValue(), "divz_literal.npk");
  await button("Verify Z3").click();
  await page.getByText("Discharged: 19", { exact: true }).waitFor({ timeout: 30000 });
  await page.getByText("Open: 1", { exact: true }).waitFor();
  await page.getByText("Checker: 1", { exact: true }).waitFor();
  await page.getByLabel("State", { exact: true }).selectOption("open");
  assert.equal(await page.locator(".npk-pane:has(#z3-state-filter) tbody tr").count(), 1);
  await button("Run tier 2").click();
  await status.filter({ hasText: "Z3 tier 2 · 19/21 discharged" }).waitFor({ timeout: 30000 });
  // A scratch module in another tab blocks native runs until it is saved
  // or explicitly discarded. Cancelling must keep the draft intact.
  await button("New").click();
  await page.getByLabel("Path relative to this workspace").fill("scratch.npk");
  await button("Create draft").click();
  await waitForText("mod:scratch");
  await file.selectOption("trapdemo.npk");
  await waitForText("mod:trapdemo");
  await tab("Traps & Bases").click();
  await page.getByText("Balanced Nonary", { exact: false }).waitFor();
  await button("Trace first trap").click();
  await status.filter({ hasText: "Save or discard all Nitpick drafts before tracing" }).waitFor();
  await file.selectOption("scratch.npk");
  await waitForText("mod:scratch");
  page.once("dialog", (d) => d.dismiss());
  await button("Discard draft").click();
  assert.equal(await file.inputValue(), "scratch.npk");
  assert.match(await text(), /mod:scratch/);
  page.once("dialog", (d) => d.accept());
  await button("Discard draft").click();
  await waitForText("mod:trapdemo");
  assert.equal(await file.inputValue(), "trapdemo.npk");
  assert.equal(await file.locator('option[value="scratch.npk"]').count(), 0);
  assert.equal(await page.getByText("1 unsaved", { exact: true }).count(), 0);
  await assert.rejects(readFile(join(root, "scratch.npk")), { code: "ENOENT" });

  // A declined trace does not start a native run. With LLDB installed,
  // confirm the first trap, go to the line that raised its error and from
  // there to the caller's declaration.
  page.once("dialog", (d) => d.dismiss());
  await button("Trace first trap").click();
  assert.ok(await button("Trace first trap").isEnabled());
  const doctor = await page.evaluate(async () => {
    const token = sessionStorage.getItem("nitpick-ui-token");
    return (await fetch("/api/workbench/doctor", { headers: { "x-nitpick-ui-token": token } })).json();
  });
  if (["lldb", "npkrt.o", "llc", "ld_lld"].every((tool) => doctor[tool].ok)) {
    page.once("dialog", (d) => d.accept());
    await button("Trace first trap").click();
    await button("trapdemo.third:3").waitFor({ timeout: 30000 });
    await page.getByText("Trapped with DivByZero", { exact: false }).waitFor();
    await button("trapdemo.npk:4").click();
    await page.getByText("Ln 4, Col 1", { exact: true }).waitFor();
    await button("trapdemo.second:7").click();
    await page.getByText("Ln 7, Col 1", { exact: true }).waitFor();
  } else skipped("the trace of a trap (no LLDB, LLVM or npkrt.o)");
  await file.selectOption("hello.npk");
  await waitForText("mod:hello");
  assert.equal(await page.getByText("Discharged: 19").count(), 0);
  await button("Analyze").click();
  await page.getByText("No compiler diagnostics").waitFor({ timeout: 30000 });
  if (process.env.ANVIL_SCREENSHOT) await page.screenshot({ path: process.env.ANVIL_SCREENSHOT });
  await page.locator(".monaco-editor .view-lines").click();
  await page.keyboard.press("Control+Home");
  await page.keyboard.insertText("// retained draft\n");
  await page.getByText("1 unsaved", { exact: true }).waitFor();
  // Discarding a second draft restores the first one's live model.
  await button("New").click();
  await page.getByLabel("Path relative to this workspace").fill("another.npk");
  await button("Create draft").click();
  await page.getByText("2 unsaved", { exact: true }).waitFor();
  page.once("dialog", (d) => d.accept());
  await button("Discard draft").click();
  await waitForText("retained");
  await page.getByText("1 unsaved", { exact: true }).waitFor();
  await file.selectOption("divz_literal.npk");
  await waitForText("mod:divz_literal");
  const analyzing = page.waitForRequest((r) => r.url().endsWith("/api/workbench/analyze"));
  await button("Analyze").click();
  assert.match((await analyzing).postDataJSON().moduleDrafts["hello.npk"], /^\/\/ retained draft/);
  await file.selectOption("note.md");
  await waitForText("Notes");
  assert.ok(await button("Analyze").isDisabled());
  await file.selectOption("hello.npk");
  await waitForText("retained");
  await page.getByLabel("Layout", { exact: true }).selectOption("learner");
  await waitForText("retained");
  await page.getByText("Offline Docs & Specs (SQLite FTS5)").waitFor();
  await page.getByLabel("Theme", { exact: true }).selectOption("anvil-high-contrast");
  await page.getByLabel("Search offline documentation").fill("D-179");
  await button("Search").click();
  await page.getByText("D-179", { exact: true }).first().waitFor();
  await button("Read whole section").first().click();
  await button("Back to results").waitFor();
  const cards = page.locator(".npk-card");
  const reading = (title) => cards.locator("strong").getByText(title).first().waitFor();
  await reading("D-179 —");
  await button("Next section").click();
  await reading("D-180 —");
  await button("Previous section").click();
  await reading("D-179 —");
  await button("Back to results").click();
  await page.getByText(/^Results \(\d+\)$/).waitFor();
  // A link from one page to another is followed to the heading it names.
  await page.getByLabel("Search offline documentation").fill("declarations and modules");
  await button("Search").click();
  await cards
    .filter({ hasText: "02_CHEAT_SHEET.md" })
    .filter({ has: page.locator("strong", { hasText: "Declarations and modules" }) })
    .getByRole("button", { name: "Read whole section" })
    .click();
  await cards.getByRole("button", { name: "sealed and hidden fields" }).click();
  await reading("Sealed and hidden fields");
  await cards.getByText("10_MODULES.md").waitFor();
  assert.ok((await cards.locator("pre code").count()) > 0, "code stands apart from the text");
  await page.keyboard.press("Control+s");
  await status.filter({ hasText: "Saved hello.npk" }).waitFor();
  assert.match(await readFile(hello, "utf8"), /^\/\/ retained draft/);
  await button("Format").click();
  await status.filter({ hasText: /Formatted|Already formatted/ }).waitFor();
  await writeFile(hello, "mod:external;\n");
  allowed.text = "409 (Conflict)";
  await button("Save").click();
  await status.filter({ hasText: "changed on disk" }).waitFor();
  await page.waitForTimeout(300);
  allowed.text = null;
  assert.equal(await readFile(hello, "utf8"), "mod:external;\n");
  assert.match(await text(), /retained/);
  await button("Save as").click();
  await page.getByLabel("Path relative to this workspace").fill("backup.npk");
  await button("Save copy").click();
  await status.filter({ hasText: "Saved backup.npk" }).waitFor();
  assert.match(await readFile(join(root, "backup.npk"), "utf8"), /retained/);
  await file.selectOption("hello.npk");
  await waitForText("external");
  await tab("Chat & Diffs").click();
  await page.getByPlaceholder("Message connected agents", { exact: false }).fill("browser test");
  await button("Send").click();
  await page.getByText("browser test", { exact: true }).waitFor();

  // Exercise a real MCP client's stream and persistent question in a separate
  // thread.
  const agentTool = await agent(work, daemon);
  const chatTool = (name, args) => agentTool(`ide.chat.${name}`, args);
  const draft = page.getByLabel("Message connected agents");
  const thread = page.getByLabel("Chat thread");
  await draft.fill("default draft");
  const turn = { threadId: "review", correlationId: "browser-stream" };
  const first = await chatTool("post_message", {
    ...turn, markdown: "Review", stream: { chunkIndex: 0, final: false },
  });
  const switched = page.waitForResponse((response) =>
    response.url().endsWith("/api/workbench/context") &&
    response.request().method() === "POST" &&
    response.request().postDataJSON().activeThreadId === "review",
  );
  await thread.selectOption("review");
  assert.ok((await switched).ok());
  await page.getByText("Streaming ·", { exact: false }).waitFor();
  assert.equal(await draft.inputValue(), "");
  assert.equal((await chatTool("list_threads", {})).activeThreadId, "review");
  const last = await chatTool("post_message", {
    ...turn, markdown: " complete", stream: { chunkIndex: 1, final: true },
  });
  assert.equal(last.msgId, first.msgId);
  assert.ok(last.seq > first.seq);
  const question = await chatTool("await_user_reply", {
    threadId: "review", promptMarkdown: "Continue?", quickChoices: ["Proceed", "Wait"], timeoutSec: 0,
  });
  assert.equal(question.status, "input_required");
  await page.getByText("Review complete", { exact: true }).waitFor();
  assert.equal(await page.getByText("Review", { exact: true }).count(), 0);
  await draft.fill("pending draft");
  await button("Proceed").click();
  await page.locator(".npk-chat-user").getByText("Proceed", { exact: true }).waitFor();
  assert.equal(await button("Proceed").count(), 0);
  assert.equal(await draft.inputValue(), "pending draft");
  const answer = await chatTool("await_user_reply", {
    requestState: question.requestState, timeoutSec: 0,
  });
  assert.equal(answer.status, "replied");
  assert.equal(answer.selectedChoice, "Proceed");
  await thread.selectOption("default");
  await page.getByText("browser test", { exact: true }).waitFor();
  assert.equal(await draft.inputValue(), "default draft");
  assert.equal(await page.getByText("Continue?", { exact: true }).count(), 0);

  await tab("Settings").click();
  await button("Re-run Doctor").click();
  // Its message must not come between a later step and what that one says.
  await status.filter({ hasText: "Refreshed toolchain doctor" }).waitFor();
  await button("formal-strict").click();
  await page.getByText("profile: formal-strict", { exact: true }).waitFor();
  await button("New").click();
  await page.getByLabel("Path relative to this workspace").fill("src/new_mod.npk");
  await button("Create draft").click();
  await waitForText("mod:new_mod");
  await page.keyboard.press("Control+s");
  await status.filter({ hasText: "Saved src/new_mod.npk" }).waitFor();
  assert.match(await readFile(join(root, "src/new_mod.npk"), "utf8"), /mod:new_mod;/);
  await page.locator(".monaco-editor .view-lines").click();
  await page.keyboard.press("Control+End");
  await page.keyboard.insertText("int32:bad = 0xFF;");
  await button("Analyze").click();
  await button("Search docs for NITPICK-LEX-003").first().click();
  const docsSearch = page.getByLabel("Search offline documentation");
  await docsSearch.waitFor();
  // The pane takes a new query in an effect after it renders: wait for it.
  for (let i = 0; i < 100 && (await docsSearch.inputValue()) !== "NITPICK-LEX-003"; i++) {
    await page.waitForTimeout(50);
  }
  assert.equal(await docsSearch.inputValue(), "NITPICK-LEX-003");
  // A jump to another file keeps the analysis on screen. Its fixes are for
  // the file that was analyzed and must leave the other one alone.
  const point = (relPath) => agentTool("ide.workbench.open_location", { relPath, line: 1, col: 1 });
  const shows = (relPath) => page.waitForFunction(
    (want) => document.querySelector('select[aria-label="Workspace file"]')?.value === want, relPath,
  );
  await point("divz_literal.npk");
  await shows("divz_literal.npk");
  const untouched = await text();
  await page.locator(".quickfix").first().click();
  await status.filter({ hasText: "These edits are for src/new_mod.npk" }).waitFor();
  assert.equal(await text(), untouched);
  await point("src/new_mod.npk");
  await shows("src/new_mod.npk");
  await waitForText("0xFF");
  await page.locator(".quickfix").first().click();
  await waitForText("int32:bad = 0FFhex;");
  await page.keyboard.press("Control+z");
  await waitForText("0xFF");
  await page.setViewportSize({ width: 960, height: 720 });
  assert.ok(await page.locator("header").evaluate((el) => el.scrollWidth <= el.clientWidth));
  assert.deepEqual(errors, []);
  await page.reload();
  await filesListed();
  await file.selectOption("backup.npk");
  await waitForText("retained");
  assert.equal(await file.inputValue(), "backup.npk");
  assert.equal(await page.getByLabel("Layout", { exact: true }).inputValue(), "learner");
  assert.equal(await page.getByLabel("Theme", { exact: true }).inputValue(), "anvil-high-contrast");
  assert.equal(await page.locator("body").getAttribute("data-theme"), "anvil-high-contrast");
  assert.deepEqual(errors, []);
  // A settings file that cannot be used says why, in place of the settings.
  await writeFile(join(root, ".nitpick/ide.toml"), "[mcp]\nenabled = false\n");
  allowed.text = "500 (Internal Server Error)";
  await page.reload();
  await filesListed();
  await tab("Settings").click();
  await page.getByText(".nitpick/ide.toml: unknown setting mcp").waitFor();
  assert.deepEqual(errors, []);
  console.log("Browser checks passed");
} catch (error) {
  if (page) await parts(page).report("browser");
  throw error;
} finally {
  await browser?.close();
  await daemon?.stop();
  await work.remove();
}
