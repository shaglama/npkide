// The chat pane against the real daemon: what is typed stays, the newest
// message is in sight, and an answer that is being written is followed.
import assert from "node:assert/strict";
import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import { agent, openBrowser, parts, project, serve } from "./workbench.mjs";

const work = await project();
await writeFile(join(work.root, "main.npk"), "mod:main;\n\n// one\n// two\n// three\n");
let daemon, browser, page;
try {
  daemon = await serve(work);
  const tool = await agent(work, daemon);
  const post = (correlationId, markdown, chunkIndex = 0, final = true) =>
    tool("ide.chat.post_message", {
      agentBadge: "Agent",
      markdown,
      correlationId,
      stream: { chunkIndex, final },
    });
  for (let i = 1; i <= 40; i++) await post(`turn-${i}`, `Message ${i}\nof the history`);

  const opened = await openBrowser();
  ({ browser, page } = opened);
  await page.goto(daemon.link);
  const { button, tab, filesListed } = parts(page);
  await filesListed();
  const messages = page.locator(".npk-chat-body");
  const field = page.getByLabel("Message connected agents");
  const said = (text) => messages.getByText(text, { exact: true });
  const inSight = (text) =>
    page.waitForFunction((wanted) => {
      const box = document.querySelector(".npk-chat-scroll")?.getBoundingClientRect();
      const message = [...document.querySelectorAll(".npk-chat-body")].find((m) => m.textContent === wanted);
      const place = message?.getBoundingClientRect();
      return !!box && !!place && place.top >= box.top && place.bottom <= box.bottom + 1;
    }, text);

  // --- The newest message is in sight, whenever the pane is -----------------
  await tab("Chat & Diffs").click();
  await inSight("Message 40\nof the history");
  await tab("Docs").click();
  await post("later", "While the pane was hidden");
  await tab("Chat & Diffs").click();
  await inSight("While the pane was hidden");
  // Someone who reads further up is left there.
  await said("Message 10\nof the history").scrollIntoViewIfNeeded();
  await page.waitForTimeout(100);
  await tab("Docs").click();
  await tab("Chat & Diffs").click();
  await inSight("Message 10\nof the history");
  await post("meanwhile", "Further down");
  await said("Further down").waitFor();
  await inSight("Message 10\nof the history");

  // --- What is typed is kept, with its lines ---------------------------------
  await field.click();
  await page.keyboard.type("one");
  await page.keyboard.press("Shift+Enter");
  await page.keyboard.insertText("two\n  three");
  assert.equal(await field.inputValue(), "one\ntwo\n  three");
  await button("Reset layout").click();
  await tab("Chat & Diffs").click();
  assert.equal(await field.inputValue(), "one\ntwo\n  three");
  await field.press("Enter");
  await said("one\ntwo\n  three").waitFor();
  await page.waitForFunction(() => document.querySelector(".npk-chat-composer textarea")?.value === "");
  await inSight("one\ntwo\n  three");

  // --- An answer grows where it began ------------------------------------------
  await post("answer", "An ", 0, false);
  await said("An ").waitFor();
  await field.fill("And another thing");
  await field.press("Enter");
  await said("And another thing").waitFor();
  await post("answer", "answer", 1, true);
  await said("An answer").waitFor({ timeout: 2500 });
  const last = await messages.allTextContents();
  assert.deepEqual(last.slice(-3), ["one\ntwo\n  three", "An answer", "And another thing"]);

  // --- An agent's marks are read, and its links open the place they name ----------
  await post(
    "marks",
    `See [the note](main.npk#L4), [this one](${work.root}/main.npk:5) and \`relay\`:\n\n- **first**\n- <b>second</b>`,
  );
  const marks = messages.filter({ hasText: "See the note" });
  await marks.locator("li strong").getByText("first", { exact: true }).waitFor();
  assert.equal(await marks.locator("li").nth(1).textContent(), "<b>second</b>");
  await marks.getByRole("button", { name: "the note" }).click();
  await page.getByText("Ln 4, Col 1").waitFor();
  await marks.getByRole("button", { name: "this one" }).click();
  await page.getByText("Ln 5, Col 1").waitFor();

  // --- A chat without news costs next to nothing ----------------------------------
  const answers = [];
  page.on("response", async (r) => {
    if (r.url().includes("/api/workbench/chat")) answers.push((await r.body()).length);
  });
  await page.waitForTimeout(2500);
  assert.ok(answers.length >= 2, `${answers.length} polls`);
  assert.ok(Math.max(...answers) < 200, `a poll of ${Math.max(...answers)} bytes`);

  assert.deepEqual(opened.errors, []);
  console.log("Chat checks passed");
} catch (error) {
  if (page) await parts(page).report("chat");
  throw error;
} finally {
  await browser?.close();
  await daemon?.stop();
  await work.remove();
}
