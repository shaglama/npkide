// Run against the production assets and the real local daemon.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdir, mkdtemp, readFile, writeFile, rm, copyFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { chromium } from "playwright-core";

const target = resolve("target");
await mkdir(target, { recursive: true });
const root = await mkdtemp(join(target, "anvil-browser-"));
const runtimeDir = await mkdtemp(join(tmpdir(), "npk-rt-"));
const hello = join(root, "hello.npk");
await copyFile("fixtures/npk/01_hello.npk", hello);
await copyFile("fixtures/npk/12_divz_literal.npk", join(root, "divz_literal.npk"));
await copyFile("packaging/onboarding/trapdemo.npk", join(root, "trapdemo.npk"));
await writeFile(join(root, "note.md"), "# Notes\n");
const daemon = spawn(
  process.env.NITPICKD_BIN ?? "target/debug/nitpickd",
  [
    "--serve-ui",
    "--workspace",
    root,
    "--port",
    "0",
    "--ui-dist",
    process.env.ANVIL_DIST ?? "apps/nitpick-ide/dist",
  ],
  { stdio: ["ignore", "pipe", "inherit"], env: { ...process.env, XDG_RUNTIME_DIR: runtimeDir, XDG_CONFIG_HOME: root, XDG_STATE_HOME: runtimeDir } },
);
let browser, page;
try {
  // The workbench token comes only in the fragment of the address nitpickd
  // prints; the page served at / holds none.
  const link = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("No Open Anvil link")), 15000);
    createInterface({ input: daemon.stdout }).on("line", (line) => {
      const found = line.match(/Open Anvil\s*:\s*(http:\/\/127\.0\.0\.1:\d+\/#token=[0-9a-f]{64})$/);
      if (found) {
        clearTimeout(timer);
        resolve(found[1]);
      }
    });
  });
  const url = new URL(link).origin;
  const token = new URL(link).hash.slice("#token=".length);
  browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN ?? "/usr/bin/google-chrome",
  });
  page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(12000);
  const errors = [];
  // One intentional stale save below logs a 409; allow it only during that
  // step so an unexpected conflict anywhere else still fails the run.
  let expectConflict = false;
  page.on("pageerror", (error) => {
    errors.push(error.message);
    console.error(error);
  });
  page.on("console", (msg) => {
    if (msg.type() === "error" && !(expectConflict && msg.text().includes("409 (Conflict)")))
      errors.push(msg.text());
  });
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
  const file = page.getByLabel("Workspace file");
  const button = (name) => page.getByRole("button", { name, exact: true });
  const status = page.getByRole("status").filter({ visible: true });
  const tab = (title) => page.locator(".dv-tab").getByText(title, { exact: true });
  const text = () => page.locator(".monaco-editor .view-lines").innerText();
  const waitForText = async (value) =>
    page.waitForFunction(
      (v) => document.querySelector(".monaco-editor .view-lines")?.textContent?.includes(v),
      value,
    );
  // Choose the file explicitly; which one opens first is not under test.
  await page.waitForFunction(
    () =>
      (document.querySelector('select[aria-label="Workspace file"]')?.options.length ?? 0) > 1,
  );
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
  // confirm the first trap and jump to the caller's declaration.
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
    await button("trapdemo.second:7").click();
    await page.getByText("Ln 7, Col 1", { exact: true }).waitFor();
  } else console.log("SKIP: trace requires LLDB, LLVM and npkrt.o");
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
  await page.getByPlaceholder("Search NITPICK-", { exact: false }).fill("D-179");
  await button("Search").click();
  await page.getByText("D-179", { exact: true }).first().waitFor();
  await button("Read whole section").first().click();
  await button("Back to results").waitFor();
  await page.locator(".npk-doc-section").filter({ hasText: "D-179 —" }).waitFor();
  await button("Next section").click();
  await page.locator(".npk-doc-section").filter({ hasText: "D-180 —" }).waitFor();
  await button("Previous section").click();
  await page.locator(".npk-doc-section").filter({ hasText: "D-179 —" }).waitFor();
  await button("Back to results").click();
  await page.getByText(/^Results \(\d+\)$/).waitFor();
  await page.keyboard.press("Control+s");
  await status.filter({ hasText: "Saved hello.npk" }).waitFor();
  assert.match(await readFile(hello, "utf8"), /^\/\/ retained draft/);
  await button("Format").click();
  await status.filter({ hasText: /Formatted|Already formatted/ }).waitFor();
  await writeFile(hello, "mod:external;\n");
  expectConflict = true;
  await button("Save").click();
  await status.filter({ hasText: "changed on disk" }).waitFor();
  await page.waitForTimeout(300);
  expectConflict = false;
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
  // thread. Keep the MCP bearer in this Node process, out of the page.
  const session = JSON.parse(await readFile(join(root, ".nitpick", "mcp-endpoint.json"), "utf8"));
  const bearer = (await readFile(session.bearerTokenFile, "utf8")).trim();
  let requestId = 0;
  async function agentTool(name, args) {
    const response = await fetch(`${url}/mcp`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${bearer}` },
      body: JSON.stringify({
        jsonrpc: "2.0", id: ++requestId, method: "tools/call",
        params: { name, arguments: args },
      }),
    });
    assert.equal(response.status, 200);
    const body = await response.json();
    assert.ok(body.result, JSON.stringify(body.error));
    return body.result.structuredContent;
  }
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
  const opened = (relPath) => page.waitForFunction(
    (want) => document.querySelector('select[aria-label="Workspace file"]')?.value === want, relPath,
  );
  await point("divz_literal.npk");
  await opened("divz_literal.npk");
  const editorText = () => page.locator(".monaco-editor .view-lines").innerText();
  const untouched = await editorText();
  await page.locator(".quickfix").first().click();
  await status.filter({ hasText: "These edits are for src/new_mod.npk" }).waitFor();
  assert.equal(await editorText(), untouched);
  await point("src/new_mod.npk");
  await opened("src/new_mod.npk");
  await waitForText("0xFF");
  await page.locator(".quickfix").first().click();
  await waitForText("0FFhexu8");
  await page.keyboard.press("Control+z");
  await waitForText("0xFF");
  await page.setViewportSize({ width: 960, height: 720 });
  assert.ok(await page.locator("header").evaluate((el) => el.scrollWidth <= el.clientWidth));
  assert.deepEqual(errors, []);
  await page.reload();
  await page.waitForFunction(
    () =>
      (document.querySelector('select[aria-label="Workspace file"]')?.options.length ?? 0) > 1,
  );
  await file.selectOption("backup.npk");
  await waitForText("retained");
  assert.equal(await file.inputValue(), "backup.npk");
  assert.equal(await page.getByLabel("Layout", { exact: true }).inputValue(), "learner");
  assert.equal(await page.getByLabel("Theme", { exact: true }).inputValue(), "anvil-high-contrast");
  assert.equal(await page.locator("body").getAttribute("data-theme"), "anvil-high-contrast");
  assert.deepEqual(errors, []);
  console.log("Browser checks passed");
} catch (error) {
  if (page) {
    console.error((await page.locator("body").innerText()).slice(0, 1800));
    await page.screenshot({ path: join(target, "browser-error.png") });
  }
  throw error;
} finally {
  await browser?.close();
  daemon.kill();
  await rm(root, { recursive: true, force: true });
  await rm(runtimeDir, { recursive: true, force: true });
}
