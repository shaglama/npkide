// A program is checked while someone types and verified when they save it,
// without a word in the status line: against the real daemon and compiler.
import assert from "node:assert/strict";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { openBrowser, parts, project, serve } from "./workbench.mjs";

/** An arm for every error that a program here can reach. */
const FAILSAFE = (await readFile("fixtures/npk/12_divz_literal.npk", "utf8")).replace(
  /^[^]*?(?=func:failsafe)/,
  "",
);
const LIB = `mod:lib;

pub func:half = int32(int32:n) {
    pass n / 2i32;
};
`;
const MAIN = `mod:main;
use "./lib.npk".*;

func:main = int32(cstring[]:_~argv) {
    int32:four = half(8i32) ?| 0i32;
    exit four;
};

${FAILSAFE}`;
// Z3 needs its whole time for each of these divisors, which is longer than
// anything here waits.
const SLOW = `mod:slow;

func:hard = int64(int64:a, int64:b, int64:c) {
    int64:x = 1000i64 / (a * a * a - b * b * b * b - 7i64);
    int64:y = 1000i64 / (a * b * c - b * b - c * c * c - 11i64);
    int64:z = 1000i64 / (c * c * c * c - a * a - b * a * c - 13i64);
    pass x + y + z;
};

func:main = int32(cstring[]:_~argv) {
    int64:n = hard(3i64, 4i64, 5i64) ?| 0i64;
    discard(n);
    exit 0i32;
};

${FAILSAFE}`;

const work = await project();
const on = (name) => join(work.root, name);
for (const [name, text] of Object.entries({
  "lib.npk": LIB,
  "main.npk": MAIN,
  "slow.npk": SLOW,
  "notes.md": "# Notes\n",
}))
  await writeFile(on(name), text);
let daemon, browser, page;
try {
  daemon = await serve(work);
  const opened = await openBrowser();
  ({ browser, page } = opened);
  const { errors, allowed } = opened;
  // Every question to the compiler, which can be held up on its way.
  const asked = [];
  let held = Promise.resolve();
  await page.route("**/api/workbench/analyze", async (route) => {
    asked.push(route.request().postDataJSON());
    await held;
    // The page may have taken it back meanwhile.
    await route.continue().catch(() => {});
  });
  await page.goto(daemon.link);
  const { file, button, status, tab, text, waitForText, filesListed } = parts(page);
  const keys = page.keyboard;
  const says = (what) => status.filter({ hasText: what }).waitFor();
  const cursorAt = (line, col) => page.getByText(`Ln ${line}, Col ${col}`, { exact: true }).waitFor();
  const counter = page.locator(".anvil-verdict");
  const counts = (what) => counter.getByText(what, { exact: true }).waitFor({ timeout: 30000 });
  const problems = page.locator(".npk-pane", { hasText: "Diagnostics (" });
  const marks = page.locator(".monaco-editor .squiggly-error");
  const shows = (name) =>
    page.waitForFunction(
      (want) => document.querySelector('select[aria-label="Workspace file"]')?.value === want,
      name,
    );
  const goTo = async (line, col) => {
    await page.locator(".monaco-editor .view-lines").first().click();
    await keys.press("Control+g");
    await keys.type(`${line}:${col}`);
    await keys.press("Enter");
    await cursorAt(line, col);
    await page.locator(".quick-input-widget").waitFor({ state: "hidden" });
    await page.evaluate(() => new Promise((done) => setTimeout(done)));
  };
  // The daemon is asked at once about files that other programs changed.
  const look = async () => {
    const answer = page.waitForResponse((r) => r.url().endsWith("/api/workbench/files"));
    await page.evaluate(() => void window.dispatchEvent(new Event("focus")));
    await answer;
  };
  /** Whether nitpickd still has a proof job. */
  const lives = async (job) => {
    const answer = await fetch(`${daemon.url}/api/workbench/proof/${job}`, {
      headers: { "x-nitpick-ui-token": daemon.token },
    });
    return answer.ok;
  };
  const ends = async (job) => {
    for (let left = 100; left && (await lives(job)); left--)
      await new Promise((done) => setTimeout(done, 100));
    assert.equal(await lives(job), false, `${job} goes on`);
  };
  /** The next answer that begins a proof job. */
  const nextJob = async () => {
    const answer = await page.waitForResponse(
      async (r) => r.url().endsWith("/analyze") && !!(await r.json().catch(() => null))?.proofJobId,
      { timeout: 40000 },
    );
    return (await answer.json()).proofJobId;
  };

  // --- A file that is opened is checked ---------------------------------------
  await filesListed();
  await file.selectOption("main.npk");
  await waitForText("mod:main");
  await counts("No problems");
  await problems.getByText("No compiler diagnostics").waitFor();
  assert.match(await problems.innerText(), /main\.npk/);
  assert.equal(await status.innerText(), "Ready");
  assert.ok(asked.every(({ runObligations }) => !runObligations));

  // --- And while someone types -------------------------------------------------
  await tab("Docs").click();
  await goTo(5, 37);
  await keys.type("\nint32:bad = nowhere;");
  await counts("1 error");
  assert.equal(await marks.count(), 1);
  // The keys still go to the editor, and the panes are where they were.
  await keys.type(" // it");
  await waitForText("// it");
  await page.getByLabel("Search offline documentation").waitFor();
  assert.equal(await status.innerText(), "Unsaved changes");

  // What was found moves with the text, until there is something newer.
  let release;
  held = new Promise((resolve) => (release = resolve));
  const before = asked.length;
  await keys.press("Control+Home");
  await keys.type("// one\n// two\n// three\n");
  for (let left = 100; left && asked.length === before; left--) await page.waitForTimeout(50);
  assert.equal(await counter.innerText(), "1 error");
  await problems.locator(".diagnostic").click();
  await page.getByText(/^Ln 9, Col \d+$/).waitFor();
  assert.equal(await marks.count(), 1);
  release();
  await problems.getByText("main.npk:9:").waitFor();
  await page.waitForTimeout(200);
  await counts("1 error");
  await keys.press("Home");
  await keys.press("Shift+End");
  await keys.press("Delete");
  await counts("No problems");
  assert.equal(await marks.count(), 0);

  // --- What is saved is verified ----------------------------------------------
  await keys.press("Control+s");
  await says("Saved main.npk");
  await page.locator(".anvil-statusbar").getByText(/^Z3 · \d+\/\d+ discharged$/).waitFor({ timeout: 40000 });
  await tab("Z3").click();
  await page.getByText(/^Discharged: \d+$/).waitFor();
  assert.equal(await status.innerText(), "Saved main.npk");
  assert.equal(asked.at(-1).runObligations, true);

  // --- A module that another program changes -----------------------------------
  // How it was before is known from the last look at it.
  await look();
  await writeFile(on("lib.npk"), LIB.replace("2i32", "2i64"));
  await look();
  await counts("1 error");
  await tab("Problems").click();
  await problems.locator(".diagnostic").click();
  await shows("lib.npk");
  await cursorAt(4, 12);
  // It is still the problem of the program that was checked, but the file in
  // front is the one that is checked once it changes.
  assert.match(await problems.innerText(), /^Diagnostics \(1\)\s+main\.npk/);
  await goTo(4, 18);
  await keys.type(" ");
  await problems.getByText("lib.npk", { exact: true }).waitFor({ timeout: 30000 });
  await counts("1 error");
  await writeFile(on("lib.npk"), LIB);
  page.once("dialog", (dialog) => dialog.accept());
  await button("Reload").click();
  await counts("No problems");

  // --- Proofs end with the text they are of -----------------------------------
  await file.selectOption("slow.npk");
  await waitForText("mod:slow");
  await counts("No problems");
  let job = nextJob();
  await page.locator(".monaco-editor .view-lines").first().click();
  await keys.press("Control+s");
  job = await job;
  assert.ok(await lives(job));
  await keys.press("Control+Home");
  await keys.type("//\n");
  await ends(job);
  await tab("Z3").click();
  await page.getByText("Proof obligations are verified after each save.").waitFor();
  // Or when the person stops them.
  job = nextJob();
  await keys.press("Control+s");
  job = await job;
  await button("Cancel verification").click();
  await says("Verification cancelled");
  await ends(job);
  // Or when the page is closed.
  job = nextJob();
  await button("Run Z3").click();
  job = await job;
  assert.ok(await lives(job));
  await page.goto("about:blank");
  await ends(job);

  // --- As the settings want it ------------------------------------------------
  await page.goto(daemon.link);
  await filesListed();
  await file.selectOption("lib.npk");
  await counts("No problems");
  await tab("Settings").click();
  await page.getByLabel("Pause before a check in ms").fill("0");
  await page.getByRole("row", { name: "Check while typing" }).getByRole("button").click();
  await says("Updated .nitpick/ide.toml");
  await counts("Not checked");
  await page.getByLabel("Verify with Z3").selectOption("manual");
  await page.waitForFunction(() => document.querySelector('[aria-label="Verify with Z3"]').value === "manual");
  assert.match(
    await readFile(on(".nitpick/ide.toml"), "utf8"),
    /shadow_debounce_ms = 0[^]*trigger = "manual"/,
  );
  const quiet = asked.length;
  await goTo(1, 1);
  await keys.type("//\n");
  await keys.press("Control+s");
  await says("Saved lib.npk");
  await page.waitForTimeout(1500);
  assert.equal(asked.length, quiet);
  assert.equal(await counter.innerText(), "Not checked");
  await button("Analyze").click();
  await says("npkc OK · 0 diagnostics");
  await counts("No problems");
  await goTo(1, 1);
  await keys.type("//\n");
  await counts("Not checked");
  await tab("Settings").click();
  await page.getByLabel("Pause before a check in ms").fill("250");
  await page.getByRole("row", { name: "Check while typing" }).getByRole("button").click();
  await counts("No problems");

  // --- The daemon goes away and comes back ------------------------------------
  const port = Number(new URL(daemon.url).port);
  allowed.text = "Failed to load resource";
  await daemon.stop();
  await goTo(1, 1);
  await keys.type("//\n");
  await counts("Not checked");
  assert.match(await counter.getAttribute("title"), /connection to nitpickd/);
  daemon = await serve(work, port);
  await page.evaluate((link) => void location.assign(link), daemon.link);
  await says("Connected to nitpickd");
  await counts("No problems");
  allowed.text = null;

  // A text that is no program is not checked.
  await file.selectOption("notes.md");
  await waitForText("Notes");
  assert.equal(await counter.count(), 0);
  assert.match(await text(), /Notes/);

  assert.deepEqual(errors, []);
  console.log("Checks while typing passed");
} catch (error) {
  if (page) await parts(page).report("checks");
  throw error;
} finally {
  await browser?.close();
  await daemon?.stop();
  await work.remove();
}
