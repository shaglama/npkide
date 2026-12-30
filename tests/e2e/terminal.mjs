// End-to-end checks for the integrated Terminal pane: lazy startup, workbench-
// only auth isolation from MCP bearer, real interactive shell in workspace cwd,
// scrollback survival across Reset layout, multiple shells, exit status, restart,
// kill, and Ctrl+` shortcut.
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { copyFile, readFile, stat } from "node:fs/promises";
import { connect } from "node:net";
import { join } from "node:path";
import { openBrowser, parts, project, serve } from "./workbench.mjs";

const work = await project();
const { root } = work;
await copyFile("fixtures/npk/01_hello.npk", join(root, "hello.npk"));

let daemon, browser, page;
try {
  daemon = await serve(work);
  const { url, link, token } = daemon;

  // MCP bearer must never be able to open or list terminal sessions.
  const sessionInfo = JSON.parse(
    await readFile(join(root, ".nitpick", "mcp-endpoint.json"), "utf8"),
  );
  const mcpBearer = (await readFile(sessionInfo.bearerTokenFile, "utf8")).trim();
  const mcpAttempt = await fetch(`${url}/api/workbench/terminal/sessions`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      authorization: `Bearer ${mcpBearer}`,
      "x-nitpick-ui-token": mcpBearer,
    },
    body: "{}",
  });
  assert.equal(mcpAttempt.status, 401);

  const opened = await openBrowser();
  ({ browser, page } = opened);
  const { errors } = opened;

  await page.goto(link);
  const { button, tab, filesListed } = parts(page);
  await filesListed();

  const listSessions = () =>
    fetch(`${url}/api/workbench/terminal/sessions`, {
      headers: { "x-nitpick-ui-token": token },
    }).then((r) => r.json());

  // Lazy startup: no shell process is spawned before opening Terminal.
  assert.equal((await listSessions()).sessions.length, 0);

  const termPane = page.locator(".npk-terminal-pane");
  const termText = () =>
    page.evaluate(() => {
      const rows = document.querySelector(".npk-terminal-host .xterm-rows");
      return rows ? rows.textContent ?? "" : "";
    });
  const waitForTermText = (needle) =>
    page.waitForFunction(
      (want) => {
        const rows = document.querySelector(".npk-terminal-host .xterm-rows");
        return !!rows && (rows.textContent ?? "").includes(want);
      },
      needle,
      { timeout: 15000 },
    );

  // Open Terminal via tab click; a real shell starts in workspace root.
  await tab("Terminal").click();
  await termPane.getByText("Running", { exact: true }).waitFor({ timeout: 15000 });
  assert.equal((await listSessions()).sessions.length, 1);

  // Run commands in the real PTY: check cwd, echo marker, create a file, verify no UI token leak.
  await page.locator(".npk-terminal-host").click();
  await page.keyboard.type(
    'pwd; echo "__ANVIL_TERM_1__:${NITPICKD_UI_TOKEN:-NO_TOKEN}"; echo "hi" > created_from_term.txt\n',
  );
  await waitForTermText("__ANVIL_TERM_1__:NO_TOKEN");
  assert.match(await termText(), new RegExp(root.split("/").at(-1)));
  assert.equal((await readFile(join(root, "created_from_term.txt"), "utf8")).trim(), "hi");

  // A program asks the terminal where the cursor is. xterm answers it, and must
  // not answer again when the same output is shown to a page that comes back.
  await page.keyboard.type("printf '\\033[6n'; read -rs -d R; clear; echo ASK''ED\n");
  await waitForTermText("ASKED");
  await page.reload();
  await filesListed();
  await tab("Terminal").click();
  await termPane.getByText("Running", { exact: true }).waitFor();
  await waitForTermText("ASKED");
  await page.waitForTimeout(500);
  await page.keyboard.type("echo __ANVIL_TERM_1__:NO_TOKEN; echo CLE''AN\n");
  await waitForTermText("CLEAN");
  assert.doesNotMatch(await termText(), /\d+;\d+R|not found/);

  // File created in the terminal appears in the File Explorer tree.
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await page
    .getByRole("tree", { name: "File explorer" })
    .locator('[data-tree-row][data-path="created_from_term.txt"]')
    .waitFor({ timeout: 10000 });

  // Reset layout preserves the running terminal and replays scrollback on reattach.
  await button("Reset layout").click();
  await tab("Terminal").click();
  await termPane.getByText("Running", { exact: true }).waitFor({ timeout: 15000 });
  await waitForTermText("__ANVIL_TERM_1__:NO_TOKEN");
  assert.equal((await listSessions()).sessions.length, 1);

  // Another window takes the shell over, and a click on its tab takes it back.
  const { sessionId } = (await listSessions()).sessions[0];
  const ticketFor = async (id) => {
    const answer = await fetch(`${url}/api/workbench/terminal/sessions/${id}/attach`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-nitpick-ui-token": token },
      body: "{}",
    });
    return (await answer.json()).ticket;
  };
  const at = async (id) => `/api/workbench/terminal/ws/${id}?ticket=${await ticketFor(id)}`;
  const other = new WebSocket(`${url.replace("http", "ws")}${await at(sessionId)}`);
  await termPane.getByText("Disconnected", { exact: true }).waitFor();
  other.close();
  await page.locator(".npk-terminal-tabs button").first().click();
  await termPane.getByText("Running", { exact: true }).waitFor();

  // A page that cannot keep up loses nothing from the middle of the output: it
  // gets what is kept of it once more.
  const { hostname, port } = new URL(url);
  const slow = connect(Number(port), hostname);
  const received = [];
  slow.on("data", (bytes) => received.push(bytes));
  slow.write(
    `GET ${await at(sessionId)} HTTP/1.1\r\nHost: ${hostname}:${port}\r\nConnection: Upgrade\r\n` +
      "Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n" +
      `Sec-WebSocket-Key: ${randomBytes(16).toString("base64")}\r\n\r\n`,
  );
  const until = async (done) => {
    for (let i = 0; !done(Buffer.concat(received)); i += 1) {
      assert.ok(i < 200, "the output did not come");
      await new Promise((next) => setTimeout(next, 100));
    }
  };
  await until((all) => all.includes('"replay"'));
  received.length = 0;
  slow.pause();
  const typed = Buffer.from(
    JSON.stringify({ type: "input", data: "seq 1000000 2500000; echo; echo LA''ST; touch counted\n" }),
  );
  // One masked text frame, with a mask that changes nothing.
  slow.write(Buffer.concat([Buffer.from([0x81, 0x80 | typed.length, 0, 0, 0, 0]), typed]));
  for (let i = 0; !(await stat(join(root, "counted")).catch(() => null)); i += 1) {
    assert.ok(i < 200, "the numbers were not printed");
    await new Promise((next) => setTimeout(next, 100));
  }
  slow.resume();
  await until((all) => all.includes("LAST\r\n"));
  slow.destroy();
  let output = "";
  const frames = Buffer.concat(received);
  for (let i = 0; i + 4 <= frames.length; ) {
    let [length, head] = [frames[i + 1], 2];
    if (length === 126) [length, head] = [frames.readUInt16BE(i + 2), 4];
    else if (length === 127) [length, head] = [Number(frames.readBigUInt64BE(i + 2)), 10];
    const body = frames.toString("latin1", i + head, i + head + length);
    if ((frames[i] & 15) === 2) output += body;
    else if (body.includes("replay")) output = "";
    i += head + length;
  }
  const numbers = output.match(/^\d{7}(?=\r$)/gm).map(Number);
  assert.equal(numbers.at(-1), 2500000);
  assert.deepEqual(numbers.filter((n, i) => i > 0 && n !== numbers[i - 1] + 1), []);
  await page.locator(".npk-terminal-tabs button").first().click();
  await termPane.getByText("Running", { exact: true }).waitFor();

  // Spawn a second shell, exit it with a non-zero code, verify badge, then Restart and Kill both.
  await termPane.getByRole("button", { name: "+ Shell", exact: true }).click();
  await page.waitForFunction(
    () => document.querySelectorAll(".npk-terminal-tabs button").length === 2,
  );
  await termPane.getByText("Running", { exact: true }).waitFor({ timeout: 15000 });
  await page.locator(".npk-terminal-host").click();
  await page.keyboard.type("echo __SHELL_TWO__; exit 7\n");
  await waitForTermText("__SHELL_TWO__");
  await termPane.getByText("Exited (7)", { exact: true }).waitFor({ timeout: 15000 });

  // Restart replaces the exited shell with a fresh running one.
  await termPane.getByRole("button", { name: "Restart", exact: true }).click();
  await termPane.getByText("Running", { exact: true }).waitFor({ timeout: 15000 });

  // Kill both shells and verify daemon has 0 remaining sessions.
  await termPane.getByRole("button", { name: "Kill shell", exact: true }).click();
  await page.waitForFunction(
    () => document.querySelectorAll(".npk-terminal-tabs button").length === 1,
  );
  await termPane.getByRole("button", { name: "Kill shell", exact: true }).click();
  await page.waitForFunction(
    () => document.querySelectorAll(".npk-terminal-tabs button").length === 0,
  );
  assert.equal((await listSessions()).sessions.length, 0);

  // Ctrl+` opens/focuses the Terminal pane even from Problems tab.
  await tab("Problems").click();
  await page.getByText("Diagnostics (", { exact: false }).waitFor();
  await page.keyboard.press("Control+`");
  await termPane.getByRole("button", { name: "+ Shell", exact: true }).waitFor();
  assert.ok((await stat(join(root, "created_from_term.txt"))).isFile());

  assert.deepEqual(errors, []);
  console.log("Terminal checks passed");
} catch (error) {
  if (page) await parts(page).report("terminal");
  throw error;
} finally {
  await browser?.close();
  await daemon?.stop();
  await work.remove();
}
