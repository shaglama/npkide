// The editor against the real daemon: following names between files, and what
// becomes of open files when they, or the daemon, change.
import assert from "node:assert/strict";
import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { agent, openBrowser, parts, project, serve } from "./workbench.mjs";

const UTIL = `mod:util;

// Twice a number.
pub func:twice = int32(int32:n) {
    pass n + n;
};

pub func:thrice = int32(int32:n) {
    pass n + raw twice(n);
};
`;
const MAIN = `mod:main;
use "./util.npk".{twice};

func:main = int32() {
    int32:four = raw twice(2i32);
    exit four;
};
`;
const OTHER = `mod:other;
use "./util.npk".*;

pub func:six = int32() {
    pass raw twice(3i32);
};
`;

const MESSY = "mod:messy;\n\nfunc:g=int32(){\nint32:a=1i32;\n   pass a;\n};\n";
const FIXES = `mod:fixes;
use "./util.npk".*;

func:f = NIL() {
    thrice(2i32);
    int32:sum = thrice(2i32) ?! E9 + 1i32;
};
`;
const LONG = `mod:long;
use "./util.npk".*;
${"// one more line\n".repeat(60)}
func:last = int32() {
    pass raw thr`;

const work = await project();
const on = (name) => join(work.root, "src", name);
const disk = (name) => readFile(on(name), "utf8");
await mkdir(join(work.root, "src"));
for (const [name, text] of Object.entries({
  "util.npk": UTIL,
  "main.npk": MAIN,
  "other.npk": OTHER,
  "messy.npk": MESSY,
  "fixes.npk": FIXES,
  "long.npk": LONG,
}))
  await writeFile(on(name), text);
// Another project, which has a file of the same name.
const second = await project();
await mkdir(join(second.root, "src"));
await writeFile(join(second.root, "src", "elsewhere.npk"), "mod:elsewhere;\n");
await writeFile(join(second.root, "src", "other.npk"), "mod:other;\n");
let daemon, browser, page;
try {
  daemon = await serve(work);
  const opened = await openBrowser();
  ({ browser, page } = opened);
  const { errors, allowed } = opened;
  await page.goto(daemon.link);
  const { file, button, status, tab, text, waitForText, filesListed } = parts(page);
  const keys = page.keyboard;
  const says = (what) => status.filter({ hasText: what }).waitFor();
  const cursorAt = (line, col) => page.getByText(`Ln ${line}, Col ${col}`, { exact: true }).waitFor();
  const openFile = (name) => file.selectOption(`src/${name}`);
  const shows = (name) =>
    page.waitForFunction(
      (want) => document.querySelector('select[aria-label="Workspace file"]')?.value === want,
      `src/${name}`,
    );
  const goTo = async (line, col) => {
    await page.locator(".monaco-editor .view-lines").first().click();
    await keys.press("Control+g");
    await keys.type(`${line}:${col}`);
    await keys.press("Enter");
    await cursorAt(line, col);
    // The box takes keys for itself until a timer of its own has run, which
    // no person is fast enough to notice.
    await page.locator(".quick-input-widget").waitFor({ state: "hidden" });
    await page.evaluate(() => new Promise((done) => setTimeout(done)));
  };
  // The daemon is asked at once about files that other programs changed.
  const look = () => page.evaluate(() => void window.dispatchEvent(new Event("focus")));
  const suggested = page.locator(".suggest-widget.visible");

  await filesListed();
  await openFile("main.npk");
  await waitForText("mod:main");

  // --- Completion, call signatures and hovers -----------------------------
  await goTo(6, 1);
  await keys.type("    int32:six = raw thri");
  await suggested.getByText("thrice").first().waitFor();
  await keys.press("Tab");
  // The name comes with the import it needs.
  await waitForText("{twice, thrice}");
  await keys.type("(");
  const hints = page.locator(".parameter-hints-widget.visible");
  await hints.getByText("pub func:thrice = int32(int32:n)").waitFor();
  assert.equal(await hints.locator(".parameter.active").innerText(), "int32:n");
  await keys.type("2i32);");
  await keys.press("Enter");
  assert.match(await text(), /int32:six = raw thrice\(2i32\);/);
  // Nothing is offered inside a comment.
  await keys.type("// twi");
  await page.waitForTimeout(700);
  assert.equal(await suggested.count(), 0);
  await page.locator(".mtk1, .view-line span").getByText("twice", { exact: false }).last().hover();
  await page.locator(".monaco-hover").getByText("Twice a number.").waitFor();
  await keys.press("Escape");

  // A keyword says what it does, and links to the section about it.
  await page.locator(".view-line span").getByText("raw", { exact: true }).last().hover();
  const card = page.locator(".monaco-hover:visible");
  await card.getByText("Take the value from a call to a never fails function").waitFor();
  await card.getByText("Read on in the Docs pane").click();
  const section = page.locator(".npk-pane:visible", { hasText: "Offline Docs" });
  await section.locator("strong", { hasText: "Functions and Result" }).waitFor();
  await section.getByText("01_QUICK_START.md").waitFor();
  await card.waitFor({ state: "hidden" });
  await page.locator(".monaco-editor .view-lines").first().click();

  // At the bottom of the editor they reach over the pane below it.
  await openFile("long.npk");
  await waitForText("mod:long");
  await page.locator(".monaco-editor .view-lines").first().click();
  await keys.press("Control+End");
  await keys.press("Control+Space");
  const offered = suggested.getByText("thrice").first();
  await offered.waitFor();
  const inSight = await offered.evaluate((shown) => {
    const { left, top, width, height } = shown.getBoundingClientRect();
    return shown.contains(document.elementFromPoint(left + width / 2, top + height / 2));
  });
  assert.ok(inSight, "suggestions on the last line are covered");
  await keys.press("Escape");
  await openFile("main.npk");
  await waitForText("mod:main");

  // Names that come when the next word has begun are not taken for that one's.
  await goTo(6, 1);
  await keys.press("End");
  await keys.press("Enter");
  let nextTyped;
  const held = new Promise((resolve) => (nextTyped = resolve));
  await page.route("**/api/workbench/names", async (route) => {
    if (route.request().postDataJSON().ask === "completion") await held;
    await route.continue();
  });
  const asked = page.waitForRequest((r) => r.url().endsWith("/names") && r.postDataJSON().ask === "completion");
  await keys.type("raw");
  await asked;
  await keys.type(" thri");
  nextTyped();
  await offered.waitFor();
  await page.unroute("**/api/workbench/names");
  await keys.press("Escape");
  await keys.press("Control+Shift+K");

  // --- Following a name, and the way back ---------------------------------
  await goTo(5, 25);
  await keys.press("F12");
  await shows("util.npk");
  await cursorAt(4, 10);
  await keys.press("Alt+ArrowLeft");
  await shows("main.npk");
  await cursorAt(5, 25);
  await button("Go forward").click();
  await shows("util.npk");
  await cursorAt(4, 10);
  await button("Go back").click();
  await cursorAt(5, 25);

  // --- Every use of a name -------------------------------------------------
  await goTo(5, 25);
  await keys.press("Shift+F12");
  await page.getByText("twice is in 5 places, 3 files.").waitFor();
  await page.getByRole("region", { name: "src/other.npk" }).getByRole("button").click();
  await shows("other.npk");
  await cursorAt(5, 14);

  // --- Finding files and declarations --------------------------------------
  await keys.press("Control+p");
  const query = page.getByLabel("Find a file or a name");
  await page.waitForFunction(() => document.activeElement?.classList.contains("npk-find-query"));
  await keys.type("thri");
  await page.getByRole("region", { name: "Names" }).getByText("function · src/util.npk:8").waitFor();
  await keys.press("Enter");
  await shows("util.npk");
  await cursorAt(8, 10);
  await keys.press("Control+p");
  await query.fill("main");
  await page.getByRole("region", { name: "Files" }).getByText("src/main.npk").waitFor();
  await keys.press("ArrowDown");
  await keys.press("Enter");
  await shows("main.npk");
  await page.locator(".monaco-editor .view-lines").first().click();
  await keys.press("Control+Shift+o");
  await page.locator(".quick-input-widget").getByText("main").first().waitFor();
  await keys.type("four");
  await keys.press("Escape");

  // --- A rename in every file, saved together ------------------------------
  await goTo(5, 25);
  await keys.press("F2");
  const box = page.locator(".rename-box input");
  await box.waitFor();
  assert.equal(await box.inputValue(), "twice");
  await box.fill("pass");
  await keys.press("Enter");
  await says("`pass` cannot be a name in Nitpick");
  assert.doesNotMatch(await text(), /raw pass/);
  await keys.press("F2");
  await box.fill("double");
  await keys.press("Enter");
  await says("Renamed twice to double in 5 places, 3 files");
  await page.getByText("3 unsaved", { exact: true }).waitFor();
  assert.equal(await page.getByText("Successfully renamed").count(), 0);
  assert.equal(await disk("util.npk"), UTIL);
  await openFile("other.npk");
  await waitForText("raw double(3i32)");
  // Each file has its own undo.
  await page.locator(".monaco-editor .view-lines").first().click();
  await keys.press("Control+z");
  await waitForText("raw twice(3i32)");
  await page.getByText("2 unsaved", { exact: true }).waitFor();
  await keys.press("Control+y");
  await waitForText("raw double(3i32)");
  await button("Save all").click();
  await says("Saved 3 files");
  assert.match(await disk("util.npk"), /pub func:double = int32/);
  assert.match(await disk("main.npk"), /\{double, thrice\}/);
  assert.match(await disk("other.npk"), /raw double\(3i32\)/);

  // --- Going back to a file finds its cursor and its undo history ----------
  await goTo(2, 5);
  await keys.type("x");
  await keys.press("Backspace");
  await keys.press("Control+s");
  await says("Saved src/other.npk");
  await openFile("util.npk");
  await waitForText("mod:util");
  await openFile("other.npk");
  await waitForText("mod:other");
  await cursorAt(2, 5);

  // --- Another program changes an open file ---------------------------------
  await goTo(5, 14);
  const written = (await disk("other.npk")).replace("mod:other;\n", "mod:other;\n// one\n// two\n");
  await writeFile(on("other.npk"), written);
  await look();
  await waitForText("// two");
  await says("src/other.npk changed on disk");
  // The cursor is still on its line, and undo has the text from before.
  await cursorAt(7, 14);
  await page.locator(".monaco-editor .view-lines").first().click();
  await keys.press("Control+z");
  await page.getByText("1 unsaved", { exact: true }).waitFor();
  assert.doesNotMatch(await text(), /\/\/ two/);
  // With unsaved changes here, both texts stay until the person decides.
  await writeFile(on("other.npk"), `${written}// three\n`);
  await look();
  await says("Your edits are kept");
  await page.getByText("changed on disk", { exact: true }).waitFor();
  allowed.text = "409 (Conflict)";
  page.once("dialog", (d) => d.dismiss());
  await keys.press("Control+s");
  await says("Copy your edits");
  assert.match(await disk("other.npk"), /three/);
  page.once("dialog", (d) => d.accept());
  await keys.press("Control+s");
  await says("Saved src/other.npk");
  assert.doesNotMatch(await disk("other.npk"), /three/);
  allowed.text = null;
  assert.equal(await page.getByText("changed on disk", { exact: true }).count(), 0);
  // A file that is gone is a draft: it can be written again under its name.
  await rm(on("other.npk"));
  await look();
  await says("src/other.npk was deleted on disk");
  await page.getByText("1 unsaved", { exact: true }).waitFor();
  await keys.press("Control+s");
  await says("Saved src/other.npk");
  assert.match(await disk("other.npk"), /mod:other/);
  // One that was away for a moment, as while a branch is changed, is not.
  const away = await disk("other.npk");
  await rm(on("other.npk"));
  await look();
  await says("src/other.npk was deleted on disk");
  await page.getByText("1 unsaved", { exact: true }).waitFor();
  await writeFile(on("other.npk"), `${away}// from the branch\n`);
  await look();
  await waitForText("// from the branch");
  assert.equal(await page.getByText("1 unsaved", { exact: true }).count(), 0);
  // What was typed meanwhile is still an unsaved change to the file.
  await rm(on("other.npk"));
  await look();
  await says("src/other.npk was deleted on disk");
  await goTo(3, 1);
  await keys.type("// meanwhile\n");
  await writeFile(on("other.npk"), away);
  await look();
  await says("Your edits are kept");
  await page.getByText("changed on disk", { exact: true }).waitFor();
  page.once("dialog", (d) => d.accept());
  await button("Reload").click();
  await page.waitForFunction(
    () => !document.querySelector(".view-lines")?.textContent?.includes("meanwhile"),
  );
  assert.equal(await page.getByText("1 unsaved", { exact: true }).count(), 0);

  // --- Reload takes back what was typed, and undo returns it ----------------
  await goTo(4, 1);
  await keys.type("// typed\n");
  page.once("dialog", (d) => d.accept());
  await button("Reload").click();
  await page.waitForFunction(() => !document.querySelector(".view-lines")?.textContent?.includes("typed"));
  await cursorAt(4, 1);
  await page.locator(".monaco-editor .view-lines").first().click();
  await keys.press("Control+z");
  await waitForText("typed");
  page.once("dialog", (d) => d.accept());
  await button("Reload").click();
  await page.waitForFunction(() => !document.querySelector(".view-lines")?.textContent?.includes("typed"));

  // --- Format leaves the cursor with its text ---------------------------------
  await openFile("messy.npk");
  await waitForText("mod:messy");
  await goTo(5, 9);
  await button("Format").click();
  await says("Formatted");
  assert.match(await text(), /func:g = int32\(\) \{\n {4}int32:a = 1i32;\n {4}pass a;/);
  await cursorAt(5, 10);
  await page.locator(".monaco-editor .view-lines").first().click();
  await keys.press("Shift+Alt+F");
  await says("Already formatted");
  page.once("dialog", (d) => d.accept());
  await button("Reload").click();
  await waitForText("func:g=int32");
  // A selection is formatted on its own.
  await goTo(4, 1);
  await keys.press("Shift+End");
  await keys.press("Control+k");
  await keys.press("Control+f");
  await says("Formatted the selection");
  // The editor puts the edits in a moment after the answer is there.
  await waitForText("int32:a = 1i32;");
  assert.match(await text(), /func:g=int32\(\)\{\n {4}int32:a = 1i32;\n {3}pass a;/);
  page.once("dialog", (d) => d.accept());
  await button("Reload").click();
  await waitForText("int32:a=1i32;");

  // --- A save formats -----------------------------------------------------------
  // Not a file that had a layout of its own when it was opened.
  await goTo(5, 11);
  await keys.type(" // note");
  await keys.press("Control+s");
  await says("Saved src/messy.npk · kept its own layout");
  assert.equal(await disk("messy.npk"), MESSY.replace("pass a;", "pass a; // note"));
  // Formatted once because the person wants it, it stays so.
  await button("Format").click();
  await says("Formatted");
  await goTo(5, 5);
  await keys.type("a=a+1i32;");
  await keys.press("Enter");
  await keys.press("ArrowUp");
  await keys.press("End");
  await cursorAt(5, 14);
  await keys.press("Control+s");
  await waitForText("a = a + 1i32;");
  await says("Saved src/messy.npk");
  assert.ok(!(await status.innerText()).includes("layout"));
  const neat = "mod:messy;\n\nfunc:g = int32() {\n    int32:a = 1i32;\n    ";
  assert.equal(await disk("messy.npk"), `${neat}a = a + 1i32;\n    pass a; // note\n};\n`);
  await cursorAt(5, 18);
  // It is one step back, and saved text is what is on disk.
  assert.equal(await button("Save all").count(), 0);
  await keys.press("Control+z");
  await waitForText("a=a+1i32;");
  await page.getByText("1 unsaved", { exact: true }).waitFor();
  // The settings can do without.
  await tab("Settings").click();
  const formats = page.getByRole("button", { name: "Format on save" });
  assert.equal(await formats.getAttribute("aria-pressed"), "true");
  await formats.click();
  await page.locator('[aria-label="Format on save"][aria-pressed="false"]').waitFor();
  assert.match(await readFile(join(work.root, ".nitpick", "ide.toml"), "utf8"), /format_on_save = false/);
  await keys.press("Control+s");
  await says("Saved src/messy.npk");
  assert.match(await disk("messy.npk"), /^ {4}a=a\+1i32;$/m);
  await formats.click();
  await page.locator('[aria-label="Format on save"][aria-pressed="true"]').waitFor();
  await openFile("other.npk");
  await waitForText("mod:other");

  // --- A quick fix is offered anywhere in what it is about --------------------
  await openFile("fixes.npk");
  await waitForText("mod:fixes");
  await button("Analyze").click();
  await page.locator(".quickfix").first().waitFor({ timeout: 30000 });
  const menu = page.locator(".action-widget");
  await goTo(5, 12);
  await keys.press("Control+.");
  // What `thrice` needs is known from its declaration in the other file.
  const relayed = menu.getByText("discard(relay thrice(2i32));");
  await relayed.waitFor();
  await keys.press("Escape");
  await relayed.waitFor({ state: "hidden" });
  await goTo(6, 29);
  await keys.press("Control+.");
  await menu.getByText("Parenthesize").waitFor();
  await keys.press("Enter");
  await waitForText("int32:sum = (thrice(2i32) ?! E9) + 1i32;");
  page.once("dialog", (d) => d.accept());
  await button("Reload").click();
  await waitForText("int32:sum = thrice(2i32)");
  await openFile("other.npk");
  await waitForText("mod:other");

  // --- A new file takes the keyboard ------------------------------------------
  await button("New").click();
  await page.locator("dialog input").fill("src/fresh.npk");
  await keys.press("Enter");
  await shows("fresh.npk");
  await cursorAt(3, 1);
  await keys.type("func:g");
  await waitForText("func:g");
  page.once("dialog", (d) => d.accept());
  await button("Discard draft").click();
  await shows("other.npk");

  // --- An agent points elsewhere while someone types --------------------------
  const tool = await agent(work, daemon);
  await goTo(3, 1);
  await keys.type("// my ");
  await tool("ide.workbench.open_location", { relPath: "src/util.npk", line: 8, col: 1 });
  const offer = button("An agent points to src/util.npk:8");
  await offer.waitFor();
  await keys.type("words");
  assert.match(await text(), /\/\/ my words/);
  assert.equal(await file.inputValue(), "src/other.npk");
  await offer.click();
  await shows("util.npk");
  await cursorAt(8, 1);
  assert.equal(await offer.count(), 0);

  // --- A closed editor comes back with the next file -------------------------
  await page.locator(".dv-tab", { hasText: "src/util.npk" }).locator(".dv-default-tab-action").click();
  assert.equal(await page.locator(".monaco-editor").count(), 0);
  await openFile("main.npk");
  await waitForText("mod:main");
  await page.locator(".monaco-editor .view-lines").first().click();
  await keys.press("Control+/");
  await says("Unsaved changes");
  assert.match(await text(), /^\s*\/\/ /m);
  await keys.press("Control+z");

  // --- The daemon goes away and comes back with another key -------------------
  await openFile("other.npk");
  await waitForText("my words");
  const port = Number(new URL(daemon.url).port);
  allowed.text = "Failed to load resource";
  await daemon.stop();
  await look();
  await says("Lost contact with nitpickd");
  await page.getByText("Offline", { exact: true }).waitFor();
  daemon = await serve(work, port);
  await look();
  await page.evaluate((link) => void location.assign(link), daemon.link);
  await says("Connected to nitpickd");
  await page.waitForFunction(() => location.hash === "");
  assert.match(await text(), /my words/);
  await page.locator(".monaco-editor .view-lines").first().click();
  await keys.press("Control+s");
  await says("Saved src/other.npk");
  assert.match(await disk("other.npk"), /my words/);

  // --- Another project is served at this address ------------------------------
  await goTo(3, 1);
  await keys.type("// of the first\n");
  await page.getByText("1 unsaved", { exact: true }).waitFor();
  await daemon.stop();
  daemon = await serve(second, port);
  await page.evaluate((link) => void location.assign(link), daemon.link);
  await says("This address now serves another project");
  await page.getByText("Offline", { exact: true }).waitFor();
  // Nothing of the first project gets into it, neither over a file of the
  // same name nor as a new one.
  await keys.press("Control+Alt+s");
  await says("This page is of another project");
  assert.equal(await readFile(join(second.root, "src", "other.npk"), "utf8"), "mod:other;\n");
  assert.match(await text(), /of the first/);
  await daemon.stop();
  daemon = await serve(work, port);
  await page.evaluate((link) => void location.assign(link), daemon.link);
  await says("Connected to nitpickd");
  await keys.press("Control+Alt+s");
  await says("Saved 1 file");
  assert.match(await disk("other.npk"), /of the first/);
  // With nothing unsaved the page goes over to it.
  await daemon.stop();
  daemon = await serve(second, port);
  await page.evaluate((link) => void location.assign(link), daemon.link);
  await waitForText("mod:elsewhere");
  assert.deepEqual(
    await file.locator("option").allInnerTexts(),
    ["src/elsewhere.npk", "src/other.npk"],
  );

  assert.deepEqual(errors, []);
  console.log("Editing checks passed");
} catch (error) {
  if (page) await parts(page).report("editing");
  throw error;
} finally {
  await browser?.close();
  await daemon?.stop();
  await work.remove();
  await second.remove();
}
