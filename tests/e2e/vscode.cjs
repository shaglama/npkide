// Loaded by the VS Code extension test host in tests/e2e/vscode.py.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const vscode = require("vscode");

async function waitFor(predicate, description) {
  const end = Date.now() + 10000;
  while (Date.now() < end) {
    if (await predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`Timed out waiting for ${description}`);
}

exports.run = async function run() {
  const project = vscode.workspace.workspaceFolders[0].uri;
  const uri = vscode.Uri.joinPath(project, "main.npk");
  const document = await vscode.workspace.openTextDocument(uri);
  await vscode.window.showTextDocument(document);
  assert.equal(document.languageId, "nitpick");
  const execute = vscode.commands.executeCommand;
  const hasDiagnostic = () => vscode.languages.getDiagnostics(uri)
    .some((d) => d.code === "NITPICK-LEX-003");
  await waitFor(hasDiagnostic, "lexical diagnostics");

  const registered = new Set(await vscode.commands.getCommands(true));
  for (const cmd of [
    "nitpick.format",
    "nitpick.showFailsafe",
    "nitpick.syncFailsafe",
    "nitpick.showBorrows",
    "nitpick.showLimits",
    "nitpick.lookupDocs",
    "nitpick.restartServer",
  ]) {
    assert(registered.has(cmd), `Expected command ${cmd} to be registered`);
  }

  const hits = await execute("vscode.executeDefinitionProvider", uri, new vscode.Position(4, 15));
  assert.equal(hits[0].uri.fsPath, path.join(project.fsPath, "helper.npk"));
  assert.equal(hits[0].range.start.line, 1);

  const refs = await execute("vscode.executeReferenceProvider", uri, new vscode.Position(4, 15));
  assert(refs.length >= 2, `Expected >=2 references to twice, got ${refs.length}`);

  const folds = await execute("vscode.executeFoldingRangeProvider", uri);
  assert(Array.isArray(folds) && folds.length >= 1, "Expected folding ranges");

  const symbols = await execute("vscode.executeWorkspaceSymbolProvider", "twice");
  assert(symbols.some((s) => s.name === "twice" && s.location.uri.fsPath === hits[0].uri.fsPath));
  await execute("nitpick.restartServer");
  await waitFor(hasDiagnostic, "lexical diagnostics after a restart");
  await execute("nitpick.format");
  await waitFor(() => document.getText().includes("int32:x = 0xFF"), "the formatter edit");
  await execute("workbench.action.revertAndCloseActiveEditor");
  await fs.writeFile(path.join(project.fsPath, "..", "passed"), vscode.version);
};
