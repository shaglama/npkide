// Run against the production assets and the real local daemon.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdir, mkdtemp, readFile, writeFile, rm, copyFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { chromium } from "playwright-core";

const target = resolve("target");
await mkdir(target, { recursive: true });
const root = await mkdtemp(join(target, "anvil-browser-"));
const hello = join(root, "hello.npk");
await copyFile("fixtures/npk/01_hello.npk", hello);
await copyFile("fixtures/npk/12_divz_literal.npk", join(root, "divz_literal.npk"));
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
  { stdio: ["ignore", "pipe", "inherit"], env: { ...process.env, XDG_RUNTIME_DIR: root } },
);
let browser, page;
try {
  const [line] = await once(createInterface({ input: daemon.stdout }), "line", {
    signal: AbortSignal.timeout(15000),
  });
  const url = line.match(/http:\/\/127\.0\.0\.1:\d+/)?.[0];
  assert.ok(url, "No workbench URL");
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
  await page.goto(url);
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
  await tab("Settings").click();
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
}
