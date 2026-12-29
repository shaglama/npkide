// A real daemon serving the built page of a fresh project, and a browser on it.
import { spawn } from "node:child_process";
import { mkdir, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { chromium } from "playwright-core";

const target = resolve("target");

/** A project folder under `target/`, and a folder for the daemon's own state. */
export async function project() {
  await mkdir(target, { recursive: true });
  const root = await mkdtemp(join(target, "anvil-browser-"));
  const state = await mkdtemp(join(tmpdir(), "npk-rt-"));
  return {
    root,
    state,
    async remove() {
      await rm(root, { recursive: true, force: true });
      await rm(state, { recursive: true, force: true });
    },
  };
}

/** Starts nitpickd and waits for the address it prints. The workbench token
 *  comes only in the fragment of that address; the page at / holds none. */
export async function serve({ root, state }, port = 0) {
  const daemon = spawn(
    process.env.NITPICKD_BIN ?? "target/debug/nitpickd",
    [
      "--serve-ui",
      "--workspace",
      root,
      "--port",
      String(port),
      "--ui-dist",
      process.env.ANVIL_DIST ?? "apps/nitpick-ide/dist",
    ],
    {
      stdio: ["ignore", "pipe", "inherit"],
      env: { ...process.env, XDG_RUNTIME_DIR: state, XDG_CONFIG_HOME: root, XDG_STATE_HOME: state },
    },
  );
  const link = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("No Open Anvil link")), 15000);
    daemon.on("exit", (code) => reject(new Error(`nitpickd stopped with ${code}`)));
    createInterface({ input: daemon.stdout }).on("line", (line) => {
      const found = line.match(/Open Anvil\s*:\s*(http:\/\/127\.0\.0\.1:\d+\/#token=[0-9a-f]{64})$/);
      if (found) {
        clearTimeout(timer);
        resolve(found[1]);
      }
    });
  });
  return {
    link,
    url: new URL(link).origin,
    token: new URL(link).hash.slice("#token=".length),
    async stop() {
      if (daemon.exitCode !== null) return;
      const gone = new Promise((done) => daemon.once("exit", done));
      daemon.kill();
      await gone;
    },
  };
}

/** Says what a machine without some tool leaves unchecked. With
 *  NITPICK_REQUIRE_TOOLS=1 that is a failure. */
export function skipped(what) {
  const required = !["", "0"].includes(process.env.NITPICK_REQUIRE_TOOLS ?? "");
  if (required) throw new Error(`NITPICK_REQUIRE_TOOLS is set, but not checked: ${what}`);
  console.log(`skipped: ${what}`);
}

/** Calls tools as a connected MCP client. The bearer stays in this process,
 *  out of the page. */
export async function agent({ root }, { url }) {
  const session = JSON.parse(await readFile(join(root, ".nitpick", "mcp-endpoint.json"), "utf8"));
  const bearer = (await readFile(session.bearerTokenFile, "utf8")).trim();
  let id = 0;
  return async (name, args) => {
    const response = await fetch(`${url}/mcp`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${bearer}` },
      body: JSON.stringify({
        jsonrpc: "2.0", id: ++id, method: "tools/call", params: { name, arguments: args },
      }),
    });
    const body = await response.json();
    if (response.status !== 200 || !body.result) throw new Error(JSON.stringify(body.error ?? body));
    return body.result.structuredContent;
  };
}

/** A browser with a page, and `newPage` for another window of it. What they
 *  report as an error is kept in `errors`, but for the text that
 *  `allowed.text` names while it is set. */
export async function openBrowser() {
  const browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN ?? "/usr/bin/google-chrome",
  });
  const windows = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  windows.setDefaultTimeout(12000);
  const errors = [];
  const allowed = { text: null };
  const newPage = async () => {
    const page = await windows.newPage();
    page.on("pageerror", (error) => {
      errors.push(error.message);
      console.error(error);
    });
    page.on("console", (msg) => {
      if (msg.type() === "error" && !(allowed.text && msg.text().includes(allowed.text)))
        errors.push(msg.text());
    });
    return page;
  };
  return { browser, page: await newPage(), newPage, errors, allowed };
}

/** The parts of the workbench that the checks use. */
export function parts(page) {
  return {
    file: page.getByLabel("Workspace file"),
    button: (name) => page.getByRole("button", { name, exact: true }),
    status: page.locator(".anvil-statusbar").getByRole("status"),
    tab: (title) => page.locator(".dv-tab").getByText(title, { exact: true }),
    // The editor draws a change with the next frame, its lines in any order
    // and its spaces as non-breaking ones.
    text: async () => {
      await page.evaluate(
        () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
      );
      const lines = page.locator(".monaco-editor .view-lines").first();
      return lines.evaluate((view) =>
        [...view.querySelectorAll(".view-line")]
          .sort((a, b) => a.getBoundingClientRect().top - b.getBoundingClientRect().top)
          .map((line) => line.textContent.replaceAll("\u00a0", " "))
          .join("\n"),
      );
    },
    waitForText: (value) =>
      page.waitForFunction(
        (v) =>
          document
            .querySelector(".monaco-editor .view-lines")
            ?.textContent?.replaceAll("\u00a0", " ")
            .includes(v),
        value,
      ),
    filesListed: () =>
      page.waitForFunction(() => {
        const select = document.querySelector('select[aria-label="Workspace file"]');
        return !!select && [...select.options].some((o) => o.value && !o.disabled);
      }),
    /** Waits until everything unsaved is stored, so that closing the page
     *  would not ask. */
    kept: () =>
      page.waitForFunction(() =>
        window.dispatchEvent(new Event("beforeunload", { cancelable: true })),
      ),
    /** The page's state for a run that failed. */
    async report(name) {
      console.error((await page.locator("body").innerText()).slice(0, 1800));
      await page.screenshot({ path: join(target, `${name}-error.png`) });
    },
  };
}
