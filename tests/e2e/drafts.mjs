// What is unsaved is there again when the page was closed, reloaded or opened
// twice, or when the daemon was started again: against the real daemon.
import assert from "node:assert/strict";
import { mkdir, readdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { openBrowser, parts, project, serve } from "./workbench.mjs";

const work = await project();
const on = (name) => join(work.root, "src", name);
const disk = (name) => readFile(on(name), "utf8");
await mkdir(join(work.root, "src"));
const FILES = {
  "a.npk": "mod:a;\n",
  "b.npk": "mod:b;\n",
  "gone.npk": "mod:gone;\n",
  "notes.md": "# Notes\n",
};
for (const [name, text] of Object.entries(FILES)) await writeFile(on(name), text);

let daemon, browser;
// The window a check failed in.
let here;
try {
  daemon = await serve(work);
  const { page, newPage, errors, allowed, ...opened } = await openBrowser();
  browser = opened.browser;

  /** What the daemon has stored, by file. */
  const stored = async () => {
    const answer = await fetch(`${daemon.url}/api/workbench/drafts`, {
      headers: { "x-nitpick-ui-token": daemon.token },
    });
    const { drafts } = await answer.json();
    return Object.fromEntries(drafts.map((draft) => [draft.relPath, draft.content]));
  };
  const untilStored = async (wanted) => {
    let now;
    for (let left = 60; left; left--) {
      now = await stored();
      if (wanted(now)) return;
      await new Promise((done) => setTimeout(done, 100));
    }
    assert.fail(`stored: ${JSON.stringify(now)}`);
  };

  /** Everything a check does in one window. */
  const windowOf = (page) => {
    const all = parts(page);
    const says = (what) => all.status.filter({ hasText: what }).waitFor();
    return {
      ...all,
      page,
      says,
      keys: page.keyboard,
      counts: (what) => page.getByText(what, { exact: true }).waitFor(),
      allSaved: () =>
        page.waitForFunction(
          () => !/\d unsaved/.test(document.querySelector(".anvil-statusbar")?.textContent ?? ""),
        ),
      look: () => page.evaluate(() => void window.dispatchEvent(new Event("focus"))),
      openFile: async (name) => {
        await all.file.selectOption(`src/${name}`);
        await all.waitForText(name.endsWith(".npk") ? `mod:${name.slice(0, -4)}` : "Notes");
      },
      /** Types at the end of the file. */
      type: async (text) => {
        await page.locator(".monaco-editor .view-lines").first().click();
        await page.keyboard.press("Control+End");
        await page.keyboard.type(text);
      },
      /** Closes the window as a person does, and answers whether it asked. */
      close: async () => {
        let asked = false;
        page.on("dialog", (dialog) => {
          asked = dialog.type() === "beforeunload";
          void dialog.accept();
        });
        const gone = page.waitForEvent("close");
        await page.close({ runBeforeUnload: true });
        await gone;
        return asked;
      },
    };
  };
  const open = async (page) => {
    page ??= await newPage();
    await page.goto(daemon.link);
    await parts(page).filesListed();
    return windowOf(page);
  };

  // --- A closed window -------------------------------------------------------
  here = await open(page);
  await here.openFile("a.npk");
  await here.type("// typed\n");
  await here.counts("1 unsaved");
  await untilStored((now) => now["src/a.npk"] === "mod:a;\n// typed\n");
  await here.kept();
  assert.equal(await here.close(), false, "closing asks though the text is stored");
  assert.equal(await disk("a.npk"), FILES["a.npk"]);

  here = await open();
  await here.says("Restored your unsaved changes to src/a.npk");
  await here.waitForText("// typed");
  assert.equal(await here.file.inputValue(), "src/a.npk");
  await here.counts("1 unsaved");
  // Undo brings back what is on disk, and then there is nothing to keep.
  await here.page.locator(".monaco-editor .view-lines").first().click();
  await here.keys.press("Control+z");
  await here.allSaved();
  assert.equal((await here.text()).trimEnd(), "mod:a;");
  await untilStored((now) => !Object.keys(now).length);
  await here.keys.press("Control+y");
  await here.counts("1 unsaved");
  await untilStored((now) => now["src/a.npk"]);
  await here.kept();

  // --- A reload, and a window closed right behind the last key ---------------
  here.page.once("dialog", () => assert.fail("a reload asks though the text is stored"));
  await here.page.reload();
  await here.waitForText("// typed");
  here.page.removeAllListeners("dialog");
  await here.type("// last");
  const asked = await here.close();
  here = await open();
  await here.waitForText("// typed");
  // It was stored in time, or closing asked first. Here it was both.
  assert.ok(asked, "a text that is not stored yet is given up without a word");
  await here.waitForText("// last");
  await here.keys.press("Control+s");
  await here.says("Saved src/a.npk");
  // A save formats, and so ends the last line.
  assert.equal(await disk("a.npk"), "mod:a;\n// typed\n// last\n");
  await untilStored((now) => !Object.keys(now).length);

  // --- Files that changed meanwhile, and one that never was on disk -----------
  await here.type("// mine");
  await here.openFile("gone.npk");
  await here.type("// kept");
  await here.openFile("notes.md");
  await here.type("one more");
  await here.button("New").click();
  await here.page.locator("dialog input").fill("src/fresh.npk");
  await here.keys.press("Enter");
  await here.waitForText("mod:fresh");
  await here.keys.type("// new");
  await here.counts("4 unsaved");
  await untilStored((now) => Object.keys(now).length === 4 && now["src/fresh.npk"].endsWith("new"));
  await here.kept();
  // The daemon goes as well, and comes back at another address.
  assert.equal(await here.close(), false);
  await daemon.stop();
  await writeFile(on("a.npk"), "mod:a;\n// by another program\n");
  await rm(on("gone.npk"));
  daemon = await serve(work);
  here = await open();
  await here.says("Restored your unsaved changes to 4 files");
  // The one changed last is in front.
  assert.equal(await here.file.inputValue(), "src/fresh.npk");
  await here.waitForText("// new");
  await here.openFile("a.npk");
  await here.waitForText("// mine");
  await here.counts("changed on disk");
  // Saving asks, for the other program's text would be lost.
  allowed.text = "409 (Conflict)";
  here.page.once("dialog", (dialog) => dialog.dismiss());
  await here.keys.press("Control+s");
  await here.says("Copy your edits");
  assert.match(await disk("a.npk"), /by another program/);
  allowed.text = null;
  // Reload takes the text on disk instead, and the draft is gone.
  here.page.once("dialog", (dialog) => dialog.accept());
  await here.button("Reload").click();
  await here.waitForText("// by another program");
  await untilStored((now) => !("src/a.npk" in now));
  // The file that is gone can be written again, and the new one thrown away.
  await here.openFile("gone.npk");
  await here.waitForText("// kept");
  await here.keys.press("Control+s");
  await here.says("Saved src/gone.npk");
  // How it was laid out went with it. The save leaves that alone.
  assert.equal(await disk("gone.npk"), "mod:gone;\n// kept");
  await here.openFile("fresh.npk");
  here.page.once("dialog", (dialog) => dialog.accept());
  await here.button("Discard draft").click();
  await untilStored((now) => Object.keys(now).join() === "src/notes.md");
  await here.openFile("notes.md");
  await here.keys.press("Control+s");
  await here.says("Saved src/notes.md");
  await untilStored((now) => !Object.keys(now).length);

  // --- Two windows --------------------------------------------------------------
  await here.openFile("b.npk");
  await here.type("// one");
  await untilStored((now) => now["src/b.npk"]?.endsWith("// one"));
  const other = await open();
  await other.says("Restored your unsaved changes to src/b.npk");
  await other.waitForText("// one");
  // It goes on with the text. The first window says that its own is not kept.
  allowed.text = "409 (Conflict)";
  await other.type(" two");
  await here.counts("1 unsaved · 1 only in this window");
  await untilStored((now) => now["src/b.npk"].endsWith("// one two"));
  await other.keys.press("Control+z");
  await other.keys.press("Control+z");
  await other.allSaved();
  // Undone there, it is this window's text again that is kept.
  await here.counts("1 unsaved");
  await untilStored((now) => now["src/b.npk"]?.endsWith("// one"));
  await other.keys.press("Control+y");
  await other.waitForText("// one");
  await other.keys.press("Control+s");
  await other.says("Saved src/b.npk");
  await here.look();
  await here.says("src/b.npk was saved in another window");
  await here.allSaved();
  assert.equal(await disk("b.npk"), "mod:b;\n// one\n");
  await untilStored((now) => !Object.keys(now).length);
  assert.equal(await other.close(), false);
  allowed.text = null;

  // --- Without the daemon ---------------------------------------------------------
  allowed.text = "Failed to load resource";
  const port = Number(new URL(daemon.url).port);
  await daemon.stop();
  await here.type(" three");
  await here.counts("1 unsaved · 1 only in this window");
  await here.look();
  await here.says("Lost contact with nitpickd");
  daemon = await serve(work, port);
  await here.page.evaluate((link) => void location.assign(link), daemon.link);
  await here.says("Connected to nitpickd");
  await here.type(" four");
  await here.counts("1 unsaved");
  await untilStored((now) => now["src/b.npk"]?.endsWith("// one\n three four"));
  await here.kept();
  assert.equal(await here.close(), false);

  // --- A folder that cannot be read ----------------------------------------------
  const states = join(work.state, "nitpick-ide");
  const drafts = join(states, (await readdir(states))[0], "drafts");
  await rename(drafts, `${drafts}.away`);
  await writeFile(drafts, "");
  here = await open();
  await here.says("Unsaved changes from before could not be read");
  // Nothing typed now is taken for safe either.
  await here.type("// new");
  await here.counts("1 unsaved · 1 only in this window");
  await rm(drafts);
  await rename(`${drafts}.away`, drafts);
  allowed.text = null;

  assert.deepEqual(errors, []);
  console.log("Draft checks passed");
} catch (error) {
  if (here && !here.page.isClosed()) await here.report("drafts");
  throw error;
} finally {
  await browser?.close();
  await daemon?.stop();
  await work.remove();
}
