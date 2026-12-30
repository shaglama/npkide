// End-to-end checks for the integrated Git pane and side-by-side Monaco diff
// viewer: MCP bearer isolation, status bar branch button, working & staged
// side-by-side diffs, stage/unstage/discard, commit, create & switch branches,
// push to and pull from a local bare remote.
import assert from "node:assert/strict";
import { execFile as execFileCb } from "node:child_process";
import { copyFile, mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { openBrowser, parts, project, serve } from "./workbench.mjs";

const execFile = promisify(execFileCb);

async function git(cwd, ...args) {
  const { stdout } = await execFile("git", args, {
    cwd,
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Test User",
      GIT_AUTHOR_EMAIL: "test@example.invalid",
      GIT_COMMITTER_NAME: "Test User",
      GIT_COMMITTER_EMAIL: "test@example.invalid",
    },
  });
  return stdout;
}

const work = await project();
const { root } = work;
const remoteDir = await mkdtemp(join(tmpdir(), "npk-git-remote-"));
const peerDir = await mkdtemp(join(tmpdir(), "npk-git-peer-"));
const toolsDir = await mkdtemp(join(tmpdir(), "npk-git-tools-"));

let daemon, browser, page;
try {
  await mkdir(join(root, "src"), { recursive: true });
  await copyFile("fixtures/npk/01_hello.npk", join(root, "src/hello.npk"));
  await writeFile(join(root, "README.md"), "# Git Demo\n");

  await git(remoteDir, "init", "--bare", "-b", "main");
  await git(root, "init", "-b", "main");
  await git(root, "config", "user.name", "Test User");
  await git(root, "config", "user.email", "test@example.invalid");
  await git(root, "config", "commit.gpgsign", "false");
  await git(root, "remote", "add", "origin", remoteDir);
  await git(root, "add", "src/hello.npk", "README.md");
  await git(root, "commit", "-m", "Initial commit");
  await git(root, "push", "-u", "origin", "main");

  // Says how it was called, in place of asking a server.
  await writeFile(
    join(toolsDir, "ssh"),
    `#!/bin/sh\necho "$@" > "${toolsDir}/ssh-args"\necho "ssh was called" >&2\nexit 255\n`,
    { mode: 0o755 },
  );
  for (const name of ["GIT_SSH_COMMAND", "GIT_SSH"]) delete process.env[name];
  process.env.PATH = `${toolsDir}:${process.env.PATH}`;
  daemon = await serve(work);
  const { url, link } = daemon;

  // MCP bearer must never access Git routes.
  const sessionInfo = JSON.parse(
    await readFile(join(root, ".nitpick", "mcp-endpoint.json"), "utf8"),
  );
  const mcpBearer = (await readFile(sessionInfo.bearerTokenFile, "utf8")).trim();
  const mcpStatus = await fetch(`${url}/api/workbench/git/status`, {
    headers: {
      authorization: `Bearer ${mcpBearer}`,
      "x-nitpick-ui-token": mcpBearer,
    },
  });
  assert.equal(mcpStatus.status, 401);

  const opened = await openBrowser();
  ({ browser, page } = opened);
  const { errors } = opened;

  await page.goto(link);
  const { status, filesListed, tab } = parts(page);
  await filesListed();

  // Status bar shows the current Git branch and opens the Git pane on click.
  const branchBtn = page.getByRole("button", { name: "Current Git branch", exact: true });
  await branchBtn.filter({ hasText: "main" }).waitFor();
  await branchBtn.click();

  const gitPane = page.locator(".npk-git-pane");
  await gitPane.getByText("Working tree clean.", { exact: true }).waitFor();

  // Modify a tracked file and add an untracked file.
  const origHello = await readFile(join(root, "src/hello.npk"), "utf8");
  await writeFile(join(root, "src/hello.npk"), `// updated in test\n${origHello}`);
  await writeFile(join(root, "notes.txt"), "brand new notes\n");
  await gitPane.getByRole("button", { name: "Refresh Git status", exact: true }).click();
  await gitPane.getByText("Changes (2)", { exact: true }).waitFor();

  const gitRow = (p, section) =>
    gitPane.locator(`[data-git-row][data-path="${p}"][data-section="${section}"]`);
  await gitRow("src/hello.npk", "unstaged").waitFor();
  await gitRow("notes.txt", "untracked").waitFor();

  // File Explorer tree displays matching Git status badges (M and ?).
  await tab("Files").click();
  const tree = page.getByRole("tree", { name: "File explorer" });
  await tree
    .locator('[data-tree-row][data-path="src/hello.npk"] .npk-tree-git')
    .filter({ hasText: "M" })
    .waitFor();
  await tree
    .locator('[data-tree-row][data-path="notes.txt"] .npk-tree-git')
    .filter({ hasText: "?" })
    .waitFor();
  await tab("Git").click();
  await gitRow("src/hello.npk", "unstaged").waitFor();

  // Clicking a changed file opens a side-by-side Monaco DiffEditor tab.
  await gitRow("src/hello.npk", "unstaged").click();
  const diffPane = page.locator(".npk-git-diff-pane");
  await diffPane.getByText("Index (staged) → Working tree").waitFor();
  await diffPane.locator(".monaco-diff-editor").waitFor({ timeout: 15000 });
  await page.waitForFunction(() => {
    const orig = document.querySelector(".npk-git-diff-host .editor.original");
    const mod = document.querySelector(".npk-git-diff-host .editor.modified");
    if (!orig || !mod) return false;
    const oRect = orig.getBoundingClientRect();
    const mRect = mod.getBoundingClientRect();
    return oRect.width > 50 && mRect.width > 50 && mRect.left >= oRect.right - 2;
  });
  await page.waitForFunction(() => {
    const mod = document.querySelector(".npk-git-diff-host .editor.modified .view-lines");
    return !!mod && (mod.textContent ?? "").replaceAll("\u00a0", " ").includes("updated in test");
  });

  // Toggle Inline and back to Side by side.
  await diffPane.getByRole("button", { name: "Inline", exact: true }).click();
  await diffPane.getByRole("button", { name: "Side by side", exact: true }).waitFor();
  await diffPane.getByRole("button", { name: "Side by side", exact: true }).click();
  await page.waitForFunction(() => {
    const orig = document.querySelector(".npk-git-diff-host .editor.original");
    const mod = document.querySelector(".npk-git-diff-host .editor.modified");
    if (!orig || !mod) return false;
    return mod.getBoundingClientRect().left >= orig.getBoundingClientRect().right - 2;
  });

  // Stage directly from the Diff pane header and confirm staged diff updates.
  await diffPane.getByRole("button", { name: "Stage", exact: true }).click();
  await gitPane.getByText("Staged Changes (1)", { exact: true }).waitFor();
  await gitRow("src/hello.npk", "staged").waitFor();
  await diffPane.getByText("HEAD → Index (staged)").waitFor();

  // Unstage from the Git pane row action.
  await gitRow("src/hello.npk", "staged").hover();
  await gitPane.getByRole("button", { name: "Unstage src/hello.npk", exact: true }).click();
  await gitPane.getByText("Staged Changes (0)", { exact: true }).waitFor();
  await gitPane.getByText("Changes (2)", { exact: true }).waitFor();

  // Stage all and commit.
  await gitPane.getByRole("button", { name: "Stage all", exact: true }).click();
  await gitPane.getByText("Staged Changes (2)", { exact: true }).waitFor();
  await gitPane.getByLabel("Commit message").fill("Update hello and add notes");
  await gitPane.getByRole("button", { name: "Commit (2)", exact: true }).click();
  await status.filter({ hasText: /^Committed / }).waitFor();
  await gitPane.getByText("Working tree clean.", { exact: true }).waitFor();

  // Recent Commits lists both the new commit and the initial commit, and can collapse.
  const commitsList = gitPane.getByRole("list", { name: "Recent commits" });
  await commitsList.getByText("Update hello and add notes", { exact: true }).waitFor();
  await commitsList.getByText("Initial commit", { exact: true }).waitFor();
  const commitsToggle = gitPane.getByRole("button", { name: /Recent Commits \(2\)/ });
  await commitsToggle.click();
  assert.equal(await commitsList.count(), 0);
  await commitsToggle.click();
  await commitsList.waitFor();

  // Push the new commit to the local bare remote.
  await gitPane.getByRole("button", { name: "Push ↑1", exact: true }).waitFor();
  await gitPane.getByRole("button", { name: "Push ↑1", exact: true }).click();
  await status.filter({ hasText: /^Pushed/ }).waitFor();
  await gitPane.getByRole("button", { name: "Push", exact: true }).waitFor();

  // Push a commit from a peer clone, then Pull it in Anvil.
  await git(peerDir, "clone", remoteDir, ".");
  await git(peerDir, "config", "user.name", "Peer");
  await git(peerDir, "config", "user.email", "peer@example.invalid");
  await git(peerDir, "config", "commit.gpgsign", "false");
  await writeFile(join(peerDir, "from_peer.txt"), "pulled from remote\n");
  await git(peerDir, "add", "from_peer.txt");
  await git(peerDir, "commit", "-m", "Peer commit");
  await git(peerDir, "push", "origin", "main");

  await gitPane.getByRole("button", { name: /^Pull/ }).click();
  await status.filter({ hasText: /^Pulled/ }).waitFor();
  assert.equal((await readFile(join(root, "from_peer.txt"), "utf8")).trim(), "pulled from remote");

  // Create a new branch, commit a branch-only file, and switch back & forth.
  await gitPane.getByRole("button", { name: "New branch", exact: true }).click();
  await gitPane.getByLabel("New branch name").fill("feature/demo");
  await gitPane.getByRole("button", { name: "Create", exact: true }).click();
  await branchBtn.filter({ hasText: "feature/demo" }).waitFor();
  assert.equal(await gitPane.getByLabel("Git branch").inputValue(), "feature/demo");

  await writeFile(join(root, "branch_only.txt"), "only on feature\n");
  await gitPane.getByRole("button", { name: "Refresh Git status", exact: true }).click();
  await gitPane.getByRole("button", { name: "Stage all", exact: true }).click();
  await gitPane.getByLabel("Commit message").fill("Branch only file");
  await gitPane.getByRole("button", { name: "Commit (1)", exact: true }).click();
  await gitPane.getByText("Working tree clean.", { exact: true }).waitFor();

  await gitPane.getByLabel("Git branch").selectOption("main");
  await branchBtn.filter({ hasText: "main" }).waitFor();
  await assert.rejects(stat(join(root, "branch_only.txt")), { code: "ENOENT" });

  await gitPane.getByLabel("Git branch").selectOption("feature/demo");
  await branchBtn.filter({ hasText: "feature/demo" }).waitFor();
  assert.ok((await stat(join(root, "branch_only.txt"))).isFile());

  // Discard unstaged modification reverts the file on disk.
  await writeFile(join(root, "README.md"), "# Throwaway edit\n");
  await gitPane.getByRole("button", { name: "Refresh Git status", exact: true }).click();
  await gitRow("README.md", "unstaged").waitFor();
  await gitRow("README.md", "unstaged").hover();
  page.once("dialog", (d) => d.accept());
  await gitPane.getByRole("button", { name: "Discard README.md", exact: true }).click();
  await gitPane.getByText("Working tree clean.", { exact: true }).waitFor();
  assert.equal(await readFile(join(root, "README.md"), "utf8"), "# Git Demo\n");

  // A pull that stops on a conflict shows it, and the merge is finished here.
  await gitPane.getByLabel("Git branch").selectOption("main");
  await branchBtn.filter({ hasText: "main" }).waitFor();
  await writeFile(join(peerDir, "README.md"), "# Theirs\n");
  await git(peerDir, "commit", "-am", "Their title");
  await git(peerDir, "push", "origin", "main");
  await writeFile(join(root, "README.md"), "# Ours\n");
  await git(root, "commit", "-am", "Our title");
  await git(root, "config", "pull.rebase", "false");
  opened.allowed.text = "409 (Conflict)";
  await gitPane.getByRole("button", { name: /^Pull/ }).click();
  await gitPane.getByText("Merge conflict in README.md").waitFor();
  opened.allowed.text = null;
  await gitRow("README.md", "conflict").waitFor();
  await gitPane.getByLabel("Commit message").fill("Merge their title");
  const commit = gitPane.getByRole("button", { name: /^Commit/ });
  assert.equal(await commit.isDisabled(), true);
  await writeFile(join(root, "README.md"), "# Ours\n");
  await gitRow("README.md", "conflict").hover();
  await gitPane.getByRole("button", { name: "Mark README.md resolved", exact: true }).click();
  await gitPane.getByText("Commit to finish the merge.", { exact: true }).waitFor();
  await commit.click();
  await gitPane.getByText("Working tree clean.", { exact: true }).waitFor();
  assert.equal((await git(root, "rev-list", "--count", "HEAD^2..HEAD")).trim(), "2");

  // ssh may not ask anything on the terminal that nitpickd was started from.
  await git(root, "remote", "set-url", "origin", "ssh://git.example.invalid/demo.git");
  opened.allowed.text = "400 (Bad Request)";
  await gitPane.getByRole("button", { name: /^Pull/ }).click();
  await gitPane.getByText("ssh was called").waitFor();
  opened.allowed.text = null;
  assert.match(await readFile(join(toolsDir, "ssh-args"), "utf8"), /^-o BatchMode=yes /);

  assert.deepEqual(errors, []);
  console.log("Git checks passed");
} catch (error) {
  if (page) await parts(page).report("git");
  throw error;
} finally {
  await browser?.close();
  await daemon?.stop();
  await work.remove();
  await rm(remoteDir, { recursive: true, force: true });
  await rm(peerDir, { recursive: true, force: true });
  await rm(toolsDir, { recursive: true, force: true });
}
