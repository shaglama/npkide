// End-to-end checks for the File Explorer pane: tree navigation, all project
// files, binary file handling, create/rename/move/drag-and-drop/delete, and
// automatic Nitpick mod:/use import updates verified with real npkc.
import assert from "node:assert/strict";
import { mkdir, readFile, stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { openBrowser, parts, project, serve } from "./workbench.mjs";

const work = await project();
const { root } = work;

await mkdir(join(root, "src"), { recursive: true });
await mkdir(join(root, "empty_dir"), { recursive: true });
await mkdir(join(root, ".nitpick"), { recursive: true });
await writeFile(
  join(root, ".nitpick/ide.toml"),
  '[toolchain]\nshadow_debounce_ms = 0\n\n[verify]\ntrigger = "manual"\n',
);
await writeFile(
  join(root, "nitpick.toml"),
  '[project]\nname = "explorer_demo"\n\n[build]\nentry = "src/main.npk" # starts here\n',
);
await writeFile(join(root, "README.md"), "# Explorer Demo\n");
await writeFile(join(root, "notes.txt"), "hello notes from plain text\n");
await writeFile(join(root, "blob.bin"), Buffer.from([0x00, 0xff, 0xfe, 0x80, 0x01]));
await writeFile(
  join(root, "src/util.npk"),
  [
    "mod:util;",
    "",
    "pub func:twice = int32(int32:n) never fails {",
    "    pass n +% n;",
    "};",
    "",
  ].join("\n"),
);
await writeFile(
  join(root, "src/helper.npk"),
  [
    "mod:helper;",
    "",
    'use "./util.npk" as util;',
    "",
    "pub func:quad = int32(int32:n) never fails {",
    "    pass raw util.twice(raw util.twice(n));",
    "};",
    "",
  ].join("\n"),
);
await writeFile(
  join(root, "src/main.npk"),
  [
    "mod:main;",
    "",
    'use "./util.npk" as util;',
    'use "./helper.npk" as helper;',
    "",
    "func:main = int32(cstring[]:_~argv) {",
    "    int32:a = raw helper.quad(2i32);",
    "    int32:b = raw util.twice(3i32);",
    "    exit a +% b;",
    "};",
    "",
    "func:failsafe = int32(Error:e) {",
    "    pick (e) {",
    "        (StackExhausted) { exit 97i32; },",
    "        (MachineFault) { exit 98i32; },",
    "        (Unreachable) { exit 95i32; },",
    "        (HeapOom) { exit 92i32; },",
    "        (HeapBadRequest) { exit 91i32; },",
    "        (WildLeak) { exit 96i32; },",
    "        (*) { exit 99i32; }",
    "    }",
    "    exit 99i32;",
    "};",
    "",
  ].join("\n"),
);

let daemon, browser, page;
try {
  daemon = await serve(work);
  const opened = await openBrowser();
  ({ browser, page } = opened);
  const { errors, allowed } = opened;

  await page.goto(daemon.link);
  const { button, status, text, waitForText, filesListed } = parts(page);
  await filesListed();

  const tree = page.getByRole("tree", { name: "File explorer" });
  const row = (p) => tree.locator(`[data-tree-row][data-path="${p}"]`);

  // Tree renders folders (including empty_dir) and all project files.
  await row("src").waitFor();
  await row("empty_dir").waitFor();
  await row("src/main.npk").waitFor();
  await row("src/util.npk").waitFor();
  await row("src/helper.npk").waitFor();
  await row("notes.txt").waitFor();
  await row("blob.bin").waitFor();

  // Clicking a non-.npk text file opens it in the editor.
  await row("notes.txt").click();
  await waitForText("hello notes from plain text");

  // Clicking a binary file refuses safely with a friendly status message and
  // keeps the current editor intact.
  allowed.text = "400 (Bad Request)";
  await row("blob.bin").click();
  await status.filter({ hasText: "blob.bin is binary (not UTF-8 text)" }).waitFor();
  allowed.text = null;
  assert.match(await text(), /hello notes from plain text/);

  // Filter narrows the tree and clearing restores it.
  const filter = page.getByLabel("Filter explorer");
  await filter.fill("helper");
  await row("src/helper.npk").waitFor();
  assert.equal(await row("notes.txt").count(), 0);
  await filter.fill("");
  await row("notes.txt").waitFor();

  // Create a folder from the explorer header button.
  await page.getByRole("button", { name: "New folder", exact: true }).click();
  await page.getByLabel("Folder path relative to this workspace").fill("src/core");
  await button("Create folder").click();
  await status.filter({ hasText: "Created folder src/core" }).waitFor();
  await row("src/core").waitFor();
  assert.ok((await stat(join(root, "src/core"))).isDirectory());

  // Create a new Nitpick file inside src/core from the folder's row action.
  await row("src/core").hover();
  await page.getByRole("button", { name: "New file in src/core", exact: true }).click();
  await page.getByLabel("Path relative to this workspace").fill("src/core/extra.npk");
  await button("Create draft").click();
  await waitForText("mod:extra;");
  await row("src/core/extra.npk").locator(".npk-tree-dirty").waitFor();
  await page.keyboard.press("Control+s");
  await status.filter({ hasText: "Saved src/core/extra.npk" }).waitFor();
  assert.match(await readFile(join(root, "src/core/extra.npk"), "utf8"), /mod:extra;/);

  // Make src/helper.npk an unsaved dirty draft to test in-memory draft updates
  // alongside clean disk updates during a rename.
  await row("src/helper.npk").click();
  await waitForText("pub func:quad");
  await page.locator(".monaco-editor .view-lines").click();
  await page.keyboard.press("Control+End");
  await page.keyboard.insertText("// dirty helper note\n");
  await page.getByText("1 unsaved", { exact: true }).waitFor();

  // Switch to clean src/util.npk and rename it to src/math.npk.
  await row("src/util.npk").click();
  await waitForText("mod:util;");
  await row("src/util.npk").hover();
  await page.getByRole("button", { name: "Rename or move src/util.npk", exact: true }).click();
  const updateRefs = page.getByLabel("Update mod: and use lines in Nitpick files");
  assert.equal(await updateRefs.isChecked(), true);
  await page.getByLabel("New path relative to this workspace").fill("src/math.npk");
  await button("Rename / Move").click();
  await status.filter({ hasText: "Renamed src/util.npk to src/math.npk · updated 3 files" }).waitFor();

  // Active editor followed the rename and shows updated mod:math;.
  await waitForText("mod:math;");
  await row("src/math.npk").waitFor();
  assert.equal(await row("src/util.npk").count(), 0);
  await assert.rejects(stat(join(root, "src/util.npk")), { code: "ENOENT" });
  assert.match(await readFile(join(root, "src/math.npk"), "utf8"), /^mod:math;/);
  assert.match(await readFile(join(root, "src/main.npk"), "utf8"), /use "\.\/math\.npk" as util;/);

  // The dirty draft src/helper.npk was updated in-memory without overwriting disk.
  assert.match(await readFile(join(root, "src/helper.npk"), "utf8"), /use "\.\/util\.npk" as util;/);
  await row("src/helper.npk").click();
  await waitForText('use "./math.npk" as util;');
  assert.match(await text(), /\/\/ dirty helper note/);
  // Undo rolls back just the import edit, then redo + save writes it to disk.
  await page.locator(".monaco-editor .view-lines").click();
  await page.keyboard.press("Control+z");
  await waitForText('use "./util.npk" as util;');
  await page.keyboard.press("Control+Shift+z");
  await waitForText('use "./math.npk" as util;');
  await page.keyboard.press("Control+s");
  await status.filter({ hasText: "Saved src/helper.npk" }).waitFor();
  assert.match(await readFile(join(root, "src/helper.npk"), "utf8"), /use "\.\/math\.npk" as util;/);

  // Compile src/main.npk with real npkc to verify zero regressions after rename.
  await row("src/main.npk").click();
  await waitForText('use "./math.npk" as util;');
  await button("Analyze").click();
  await page.getByText("No compiler diagnostics").waitFor({ timeout: 30000 });

  // Drag-and-drop move src/math.npk into src/core/.
  await row("src/math.npk").dragTo(row("src/core"));
  await status.filter({ hasText: "Moved src/math.npk to src/core/math.npk · updated 2 files" }).waitFor();
  await row("src/core/math.npk").waitFor();
  assert.equal(await row("src/math.npk").count(), 0);
  await waitForText('use "./core/math.npk" as util;');
  assert.match(await readFile(join(root, "src/helper.npk"), "utf8"), /use "\.\/core\/math\.npk" as util;/);
  await button("Analyze").click();
  await page.getByText("No compiler diagnostics").waitFor({ timeout: 30000 });

  // Rename folder src/core -> src/lib and verify imports update and still compile.
  await row("src/core").hover();
  await page.getByRole("button", { name: "Rename or move src/core", exact: true }).click();
  await page.getByLabel("New path relative to this workspace").fill("src/lib");
  await button("Rename / Move").click();
  await status.filter({ hasText: "Renamed src/core to src/lib · updated 2 files" }).waitFor();
  await row("src/lib").waitFor();
  assert.equal(await row("src/core").count(), 0);
  await waitForText('use "./lib/math.npk" as util;');
  await button("Analyze").click();
  await page.getByText("No compiler diagnostics").waitFor({ timeout: 30000 });

  // Delete a file: cancelling keeps it, accepting deletes it.
  await row("src/lib").click(); // expand src/lib
  await row("src/lib/extra.npk").waitFor();
  await row("src/lib/extra.npk").hover();
  page.once("dialog", (d) => d.dismiss());
  await page.getByRole("button", { name: "Delete src/lib/extra.npk", exact: true }).click();
  assert.ok((await stat(join(root, "src/lib/extra.npk"))).isFile());
  page.once("dialog", (d) => d.accept());
  await page.getByRole("button", { name: "Delete src/lib/extra.npk", exact: true }).click();
  await status.filter({ hasText: "Deleted src/lib/extra.npk" }).waitFor();
  assert.equal(await row("src/lib/extra.npk").count(), 0);
  await assert.rejects(stat(join(root, "src/lib/extra.npk")), { code: "ENOENT" });

  // Delete empty folder empty_dir.
  await row("empty_dir").hover();
  page.once("dialog", (d) => d.accept());
  await page.getByRole("button", { name: "Delete empty_dir", exact: true }).click();
  await status.filter({ hasText: "Deleted empty_dir" }).waitFor();
  assert.equal(await row("empty_dir").count(), 0);
  await assert.rejects(stat(join(root, "empty_dir")), { code: "ENOENT" });

  // What is typed while a move is under way stays as typed: the changes of the
  // imports were worked out for the text before it.
  await row("src/main.npk").click();
  await waitForText('use "./lib/math.npk" as util;');
  const typeAtTop = async (words) => {
    await page.locator(".monaco-editor .view-lines").click();
    await page.keyboard.press("Control+Home");
    await page.keyboard.insertText(words);
  };
  await typeAtTop("// one\n");
  let goOn;
  const typed = new Promise((next) => (goOn = next));
  await page.route("**/api/workbench/fs/rename", async (route) => {
    const response = await route.fetch();
    await typed;
    await route.fulfill({ response });
  });
  await row("src/lib").hover();
  await page.getByRole("button", { name: "Rename or move src/lib", exact: true }).click();
  await page.getByLabel("New path relative to this workspace").fill("src/moved");
  await button("Rename / Move").click();
  await typeAtTop("// two, and a longer line\n");
  goOn();
  await status.filter({ hasText: "change the old path in src/main.npk yourself" }).waitFor();
  await page.unroute("**/api/workbench/fs/rename");
  assert.match(await text(), /^\/\/ two, and a longer line\s*\/\/ one\s*mod:main;/);
  await waitForText('use "./lib/math.npk" as util;');

  // The entry in nitpick.toml follows the main file, here in unsaved text.
  await row("nitpick.toml").click();
  await waitForText('entry = "src/main.npk"');
  await typeAtTop("# mine\n");
  await row("src/main.npk").hover();
  await page.getByRole("button", { name: "Rename or move src/main.npk", exact: true }).click();
  await page.getByLabel("New path relative to this workspace").fill("src/app.npk");
  await button("Rename / Move").click();
  await status.filter({ hasText: "Renamed src/main.npk to src/app.npk" }).waitFor();
  await waitForText('entry = "src/app.npk" # starts here');
  assert.match(await text(), /# mine/);
  assert.match(await readFile(join(root, "nitpick.toml"), "utf8"), /"src\/main\.npk"/);

  // Delete non-empty folder src/moved (confirmation names contents).
  let deletePrompt = "";
  await row("src/moved").hover();
  page.once("dialog", (d) => {
    deletePrompt = d.message();
    return d.accept();
  });
  await page.getByRole("button", { name: "Delete src/moved", exact: true }).click();
  await status.filter({ hasText: "Deleted src/moved" }).waitFor();
  assert.match(deletePrompt, /all of its contents/);
  assert.equal(await row("src/moved").count(), 0);
  await assert.rejects(stat(join(root, "src/moved")), { code: "ENOENT" });

  assert.deepEqual(errors, []);
  console.log("Explorer checks passed");
} catch (error) {
  if (page) await parts(page).report("explorer");
  throw error;
} finally {
  await browser?.close();
  await daemon?.stop();
  await work.remove();
}
