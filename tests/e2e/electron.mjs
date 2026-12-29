// Run with ELECTRON_BIN=/path/to/electron xvfb-run -a node tests/e2e/electron.mjs
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { copyFile, mkdir, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, relative, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { _electron } from "playwright-core";
import { parts } from "./workbench.mjs";

const root = await mkdtemp(join(tmpdir(), "anvil-electron-"));
const workspace = join(root, "project with spaces");
const source = join(workspace, "hello.npk");
const endpoint = join(workspace, ".nitpick", "mcp-endpoint.json");
const binary = process.env.ELECTRON_BIN;
let desktop;
/** Starts the shell and waits until its window shows the file. */
async function start() {
  // npm starts the shell in apps/nitpick-ide, but the user's paths are
  // relative to the directory they ran npm from.
  desktop = await _electron.launch({
    executablePath: binary?.includes("/") ? resolve(binary) : binary || "electron",
    cwd: resolve("apps/nitpick-ide"),
    args: ["electron/main.cjs", "--workspace", relative(process.cwd(), workspace)],
    env: {
      ...process.env,
      INIT_CWD: process.cwd(),
      NITPICKD_BIN: process.env.NITPICKD_BIN ?? "target/debug/nitpickd",
      XDG_CONFIG_HOME: root,
      XDG_RUNTIME_DIR: root,
      XDG_STATE_HOME: root,
      XDG_CACHE_HOME: root,
    },
    timeout: 15000,
  });
  const page = await desktop.firstWindow({ timeout: 15000 });
  page.setDefaultTimeout(15000);
  await page.waitForFunction(() =>
    document.querySelector(".monaco-editor .view-lines")?.textContent.includes("mod:hello"),
  );
  return page;
}
try {
  await mkdir(workspace);
  await copyFile("fixtures/npk/01_hello.npk", source);
  let page = await start();
  assert.match(page.url(), /^http:\/\/127\.0\.0\.1:\d+\/$/);
  assert.equal(await page.getByLabel("Workspace file").inputValue(), "hello.npk");
  assert.equal(await page.evaluate(() => window.anvilDesktop?.isElectron), true);
  assert.equal(await page.evaluate(() => typeof window.require), "undefined");
  // A link to the web opens in the system's browser, anything else nowhere.
  await desktop.evaluate(({ shell }) => {
    globalThis.opened = [];
    shell.openExternal = async (target) => void globalThis.opened.push(target);
  });
  for (const target of ["about:blank", "file:///etc/hosts", "https://example.invalid/page"]) {
    assert.equal(await page.evaluate((url) => window.open(url) === null, target), true, target);
  }
  assert.deepEqual(await desktop.evaluate(() => globalThis.opened), ["https://example.invalid/page"]);
  const session = JSON.parse(await readFile(endpoint, "utf8"));
  assert.ok(existsSync(session.bearerTokenFile));

  // Changes that nitpickd does not take are only here, and closing says so.
  const drafts = "**/api/workbench/drafts";
  await page.route(drafts, (route) => route.abort());
  await page.locator(".monaco-editor .view-lines").click();
  await page.keyboard.press("Control+Home");
  await page.keyboard.insertText("// desktop draft\n");
  await page.getByText("1 unsaved · 1 only in this window", { exact: true }).waitFor();
  // Answer the native dialog with its safe default.
  const prompt = await desktop.evaluate(({ BrowserWindow, dialog }) => new Promise((resolve) => {
    const timer = setTimeout(() => resolve(null), 5000);
    dialog.showMessageBoxSync = (_window, options) => {
      clearTimeout(timer);
      resolve({ message: options.message, choice: options.buttons[options.defaultId] });
      return options.defaultId;
    };
    BrowserWindow.getAllWindows()[0].close();
  }));
  assert.deepEqual(prompt, { message: "Discard unsaved changes?", choice: "Keep editing" });
  // Once they are stored it closes without a question, and the next start has them.
  await page.unroute(drafts);
  await page.keyboard.insertText("// and more\n");
  await page.getByText("1 unsaved", { exact: true }).waitFor();
  await parts(page).kept();
  await desktop.close();
  page = await start();
  await page.getByRole("status").filter({ hasText: "Restored your unsaved changes" }).waitFor();
  assert.doesNotMatch(await readFile(source, "utf8"), /desktop draft/);
  await page.keyboard.press("Control+s");
  await page.getByRole("status").filter({ hasText: "Saved hello.npk" }).waitFor();
  assert.match(await readFile(source, "utf8"), /^\/\/ desktop draft\n\/\/ and more\n/);
  const last = JSON.parse(await readFile(endpoint, "utf8"));
  await desktop.close();
  desktop = undefined;
  for (let i = 0; i < 50 && (existsSync(endpoint) || existsSync(last.bearerTokenFile)); i++) {
    await delay(100);
  }
  assert.ok(!existsSync(endpoint), "session pointer survived desktop shutdown");
  for (const { bearerTokenFile } of [session, last])
    assert.ok(!existsSync(bearerTokenFile), "bearer file survived desktop shutdown");
  console.log("Electron checks passed");
} finally {
  if (desktop) {
    // A failed check may have left a dirty buffer. Close the isolated window
    // without waiting on a native confirmation nobody can click under Xvfb.
    await desktop.evaluate(({ BrowserWindow }) => {
      for (const window of BrowserWindow.getAllWindows()) window.destroy();
    }).catch(() => {});
    await desktop.close().catch(() => {});
  }
  await rm(root, { recursive: true, force: true });
}
