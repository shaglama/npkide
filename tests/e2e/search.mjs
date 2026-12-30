// End-to-end checks for Workspace Full-Text Search (Ctrl+Shift+F) and the
// Open Editor Tab Strip: MCP auth isolation, case-sensitive and whole-word
// matching, unsaved draft search, jump-to-match, mode switching, tab switching,
// dirty indicators, and clean/dirty tab closing.
import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { openBrowser, parts, project, serve } from "./workbench.mjs";

const work = await project();
const { root } = work;

await mkdir(join(root, "src"), { recursive: true });
await mkdir(join(root, ".nitpick"), { recursive: true });
await writeFile(
  join(root, ".nitpick/ide.toml"),
  '[toolchain]\nshadow_debounce_ms = 0\n\n[verify]\ntrigger = "manual"\n',
);
await writeFile(
  join(root, "src/main.npk"),
  [
    "mod:main;",
    "",
    "// Target needle here and needle_extra too",
    "func:main = int32(cstring[]:_~argv) {",
    "    exit 0i32;",
    "};",
    "",
  ].join("\n"),
);
await writeFile(
  join(root, "src/util.npk"),
  [
    "mod:util;",
    "",
    "// Uppercase NEEDLE in util",
    "pub func:id = int32(int32:x) never fails {",
    "    pass x;",
    "};",
    "",
  ].join("\n"),
);
await writeFile(
  join(root, "README.md"),
  "# Demo\n\nLine three mentions needle right here.\n",
);
await writeFile(join(root, "blob.bin"), Buffer.from([0x6e, 0x65, 0x65, 0x64, 0x6c, 0x65, 0x00, 0xff]));

let daemon, browser, page;
try {
  daemon = await serve(work);
  const { url, link } = daemon;

  // MCP bearer must never access workspace text search.
  const sessionInfo = JSON.parse(
    await readFile(join(root, ".nitpick", "mcp-endpoint.json"), "utf8"),
  );
  const mcpBearer = (await readFile(sessionInfo.bearerTokenFile, "utf8")).trim();
  const mcpSearch = await fetch(`${url}/api/workbench/search`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      authorization: `Bearer ${mcpBearer}`,
      "x-nitpick-ui-token": mcpBearer,
    },
    body: JSON.stringify({ query: "needle" }),
  });
  assert.equal(mcpSearch.status, 401);

  const opened = await openBrowser();
  ({ browser, page } = opened);
  const { errors } = opened;

  await page.goto(link);
  const { filesListed, waitForText } = parts(page);
  await filesListed();
  await waitForText("mod:main;");

  // Open two additional files via the explorer so multiple editor tabs appear.
  const tree = page.getByRole("tree", { name: "File explorer" });
  await tree.locator('[data-tree-row][data-path="src/util.npk"]').click();
  await waitForText("mod:util;");
  await tree.locator('[data-tree-row][data-path="README.md"]').click();
  await waitForText("Line three mentions needle");

  const editorTabs = page.locator(".npk-editor-tabs");
  const editorTab = (p) => editorTabs.locator(`[data-editor-tab="${p}"]`);
  await editorTab("src/main.npk").waitFor();
  await editorTab("src/util.npk").waitFor();
  await editorTab("README.md").waitFor();

  // Clicking a tab switches the active editor without duplicating tabs.
  await editorTab("src/util.npk").click();
  await waitForText("mod:util;");
  assert.equal(await editorTab("src/util.npk").getAttribute("aria-selected"), "true");

  // Type an unsaved edit in src/util.npk -> tab shows dirty indicator.
  await page.locator(".monaco-editor .view-lines").click();
  await page.keyboard.press("Control+End");
  await page.keyboard.insertText("\n// live_unsaved_token\n");
  await editorTab("src/util.npk").locator(".npk-editor-tab-dirty").waitFor();

  // Ctrl+Shift+F opens Find in Text in Files mode and focuses the search input.
  await page.keyboard.press("Control+Shift+f");
  const textInput = page.getByLabel("Search text in files");
  await textInput.waitFor();
  await page.waitForFunction(() => document.activeElement?.classList.contains("npk-find-query"));

  // Case-insensitive search finds matches across README.md, src/main.npk, src/util.npk
  // (4 matches total: 1 in README.md, 2 in src/main.npk, 1 in src/util.npk; blob.bin skipped).
  await textInput.fill("needle");
  const findSummary = page.locator(".npk-find-query ~ [role='status']");
  await findSummary.filter({ hasText: "4 matches in 3 files." }).waitFor();

  // Toggle Match case (Aa): excludes UPPERCASE NEEDLE in src/util.npk -> 3 matches in 2 files.
  const caseBtn = page.getByRole("button", { name: "Match case", exact: true });
  await caseBtn.click();
  await findSummary.filter({ hasText: "3 matches in 2 files." }).waitFor();

  // Toggle Match whole word (ab): excludes needle_extra -> 2 matches in 2 files.
  const wordBtn = page.getByRole("button", { name: "Match whole word", exact: true });
  await wordBtn.click();
  await findSummary.filter({ hasText: "2 matches in 2 files." }).waitFor();

  // Clicking the match row for README.md jumps to line 3 in README.md.
  const readmeSection = page.getByRole("region", { name: "README.md" });
  await readmeSection.locator(".npk-find-row").first().click();
  await waitForText("Line three mentions needle right here.");
  await page.locator(".anvil-statusbar").getByText(/Ln 3, Col 21/).waitFor();

  // Turn off case/word filters and verify unsaved draft text is searchable live.
  await caseBtn.click();
  await wordBtn.click();
  await textInput.fill("live_unsaved_token");
  await findSummary.filter({ hasText: "1 match in 1 file." }).waitFor();
  await page.getByRole("region", { name: "src/util.npk" }).locator(".npk-find-row").first().waitFor();

  // Switching back to Names & Files mode restores the file/name search input.
  await page.getByRole("button", { name: "Names & Files", exact: true }).click();
  await page.getByLabel("Find a file or a name").waitFor();

  // Close a clean tab (README.md) -> removes tab and switches cleanly to a neighbor.
  await editorTab("README.md").getByRole("button", { name: "Close README.md", exact: true }).click();
  assert.equal(await editorTab("README.md").count(), 0);
  await waitForText("mod:util;");

  // Closing a dirty tab asks for confirmation: dismiss keeps it, accept closes & discards it.
  page.once("dialog", (d) => d.dismiss());
  await editorTab("src/util.npk").getByRole("button", { name: "Close src/util.npk", exact: true }).click();
  assert.equal(await editorTab("src/util.npk").count(), 1);

  page.once("dialog", (d) => d.accept());
  await editorTab("src/util.npk").getByRole("button", { name: "Close src/util.npk", exact: true }).click();
  assert.equal(await editorTab("src/util.npk").count(), 0);
  await waitForText("mod:main;");

  assert.deepEqual(errors, []);
  console.log("Search and editor tab checks passed");
} catch (error) {
  if (page) await parts(page).report("search");
  throw error;
} finally {
  await browser?.close();
  await daemon?.stop();
  await work.remove();
}
