// Loaded by the VS Code extension test host in tests/e2e/vscode.py.
const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const vscode = require("vscode");

const haveNpkc = Boolean(process.env.NITPICK_E2E_NPKC);
const execute = vscode.commands.executeCommand;

async function waitFor(predicate, description) {
  const end = Date.now() + 10000;
  while (Date.now() < end) {
    if (await predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  throw new Error(`Timed out waiting for ${description}`);
}

/** Opens a file and answers its document and where a text in it starts. */
async function open(folder, name) {
  const uri = vscode.Uri.joinPath(folder.uri, name);
  const document = await vscode.workspace.openTextDocument(uri);
  const editor = await vscode.window.showTextDocument(document);
  const place = (text) => {
    const at = document.getText().indexOf(text);
    assert(at >= 0, `${name} has no ${JSON.stringify(text)}`);
    return document.positionAt(at);
  };
  return { uri, document, editor, place };
}

/** Runs an inspection command and answers what the output panel then says,
 *  once it begins as it should. */
async function report(command, beginning) {
  await execute(command);
  const shown = () =>
    vscode.workspace.textDocuments
      .filter((d) => d.uri.scheme === "output")
      .map((d) => d.getText())
      .find((text) => beginning.test(text));
  await waitFor(shown, `${command} to show ${beginning}`);
  return shown();
}

function has(text, ...lines) {
  for (const line of lines) assert(text.includes(line), `Expected ${JSON.stringify(line)} in:\n${text}`);
}

async function navigation(broken, project) {
  const { uri, place } = broken;
  const at = place("twice(x)");
  const hits = await execute("vscode.executeDefinitionProvider", uri, at);
  const helper = path.join(project.uri.fsPath, "helper.npk");
  assert.equal(hits[0].uri.fsPath, helper);
  assert.equal(hits[0].range.start.line, 3);

  const refs = await execute("vscode.executeReferenceProvider", uri, at);
  assert.equal(refs.length, 3, "the declaration and a use in each of two files");

  const folds = await execute("vscode.executeFoldingRangeProvider", uri);
  assert(Array.isArray(folds) && folds.length >= 1, "Expected folding ranges");

  const symbols = await execute("vscode.executeWorkspaceSymbolProvider", "twice");
  assert(symbols.some((s) => s.name === "twice" && s.location.uri.fsPath === helper));

  // A rename covers the files of the project that nobody opened, and says
  // why when it is not possible.
  const edit = await execute("vscode.executeDocumentRenameProvider", uri, at, "doubled");
  assert.deepEqual(
    edit.entries().map(([file, edits]) => [path.basename(file.fsPath), edits.length]).sort(),
    [["broken.npk", 1], ["flow.npk", 1], ["helper.npk", 1]],
  );
  await assert.rejects(
    execute("vscode.executeDocumentRenameProvider", uri, at, "pass"),
    /`pass` cannot be a name in Nitpick/,
  );
}

/** Every type and modifier the server uses must be one VS Code has or the
 *  extension declares: the others are ignored without a word. */
async function colours(broken) {
  const { uri, document, place } = broken;
  const legend = await execute("vscode.provideDocumentSemanticTokensLegend", uri);
  const { contributes } = vscode.extensions.getExtension(
    "alternative-intelligence-cp.nitpick-vscode",
  ).packageJSON;
  const types = new Set([
    ..."namespace type class enum interface struct typeParameter parameter variable property enumMember".split(" "),
    ..."event function method macro label comment string keyword number regexp operator decorator".split(" "),
    ...contributes.semanticTokenTypes.map((t) => t.id),
  ]);
  const modifiers = new Set([
    ..."declaration definition readonly static deprecated abstract async modification documentation".split(" "),
    "defaultLibrary",
    ...contributes.semanticTokenModifiers.map((m) => m.id),
  ]);
  assert.deepEqual(legend.tokenTypes.filter((t) => !types.has(t)), []);
  assert.deepEqual(legend.tokenModifiers.filter((m) => !modifiers.has(m)), []);

  const { data } = await execute("vscode.provideDocumentSemanticTokens", uri);
  const found = new Map();
  let line = 0;
  let start = 0;
  for (let i = 0; i < data.length; i += 5) {
    start = data[i] === 0 ? start + data[i + 1] : data[i + 1];
    line += data[i];
    const text = document.getText(new vscode.Range(line, start, line, start + data[i + 2]));
    found.set(`${line}:${text}`, legend.tokenTypes[data[i + 3]]);
  }
  const call = place("twice(x)");
  assert.equal(found.get(`${call.line}:twice`), "function", JSON.stringify([...found]));
}

async function reports(project) {
  const { document, editor, place } = await open(project, "flow.npk");
  const at = (text) => `${document.uri.fsPath}:${place(text).line + 1}`;

  if (haveNpkc) {
    // The compiler's results come a moment after the file was opened.
    let text = "";
    await waitFor(async () => {
      text = await report("nitpick.showFailsafe", /^(=== Nitpick Failsafe|Inspect Failsafe)/);
      return text.startsWith("===");
    }, "the failsafe report");
    has(
      text,
      "=== Nitpick Failsafe Report (project/flow.npk) ===",
      "Reachable errors (9):",
      "  - DivByZero: handled, exit 98",
      "  - flow.EBad: handled, exit 9",
      "Missing failsafe arms (0): (none)",
      "Dead failsafe arms (1): ENever",
      `  - ${at("pass 100i32")} in step: pass 100i32 / x;`,
      `      ${at("int32:v = step")} in main: int32:v = step(1i32) ?! EBad;`,
    );
  }

  editor.selection = new vscode.Selection(place("int32[3]:a"), place("int32[3]:a"));
  has(
    await report("nitpick.showBorrows", /^=== Nitpick Borrows \(step\) ===/),
    `  - ${at("$$i a")} $$i a, held to line ${place("func:main").line - 1}`,
    `  - a: int32[3], declared on line ${place("int32[3]:a").line + 1}`,
    `Unpaired wild allocations (1):\n  - ${at("wild int8")}`,
  );
  has(
    await report("nitpick.showLimits", /^=== Nitpick Limit Rules ===/),
    "  - Small <int32>: [1, 9]; does not allow zero",
    "      clauses: $ >= 1i32, $ <= 9i32",
  );
  editor.selection = new vscode.Selection(place("defer"), place("defer"));
  assert.match(await report("nitpick.lookupDocs", /^=== (?!Nitpick ).+ \(.+\.md\) ===\n/), /defer/);
}

async function checks(project, other) {
  const broken = await open(project, "broken.npk");
  const { uri, document } = broken;
  assert.equal(document.languageId, "nitpick");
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

  await navigation(broken, project);
  await colours(broken);
  await reports(project);
  if (haveNpkc) await missingArms(project);

  // The second folder is served as well.
  const uses = await open(other, "uses.npk");
  const [half] = await execute("vscode.executeDefinitionProvider", uses.uri, uses.place("half(raw"));
  assert.equal(half.uri.fsPath, path.join(other.uri.fsPath, "half.npk"));

  await vscode.window.showTextDocument(document);
  await execute("nitpick.restartServer");
  await waitFor(hasDiagnostic, "lexical diagnostics after a restart");

  // A server that cannot be started, and the setting put right while its
  // message is still open.
  const config = vscode.workspace.getConfiguration("nitpick");
  const slowServer = path.join(project.uri.fsPath, "../slow-nitpickd");
  await config.update("serverPath", "/missing/nitpickd", vscode.ConfigurationTarget.Global);
  await waitFor(() => !hasDiagnostic(), "the diagnostics of the stopped server to go");
  await config.update("serverPath", slowServer, vscode.ConfigurationTarget.Global);
  await waitFor(hasDiagnostic, "diagnostics from the corrected server path");

  // Names that come when the next word has begun are not taken for that one's.
  const editor = await vscode.window.showTextDocument(document);
  const lineEnd = document.lineAt(broken.place("int32:x").line).range.end;
  editor.selection = new vscode.Selection(lineEnd, lineEnd);
  await execute("type", { text: "\nraw" });
  await execute("editor.action.triggerSuggest");
  await execute("type", { text: " twi" });
  await waitFor(async () => {
    await execute("acceptSelectedSuggestion");
    return /raw twice\n/.test(document.getText());
  }, "the names that begin with `twi`");
  await execute("workbench.action.files.revert");

  // Formatting a selection leaves the other lines alone, and touches nothing
  // but the space in its own.
  const options = { tabSize: 4, insertSpaces: true };
  const lineOf = (text) => document.lineAt(broken.place(text).line).range;
  const inLine = await execute("vscode.executeFormatRangeProvider", uri, lineOf("int32:x"), options);
  assert.deepEqual(inLine.map((e) => [document.getText(e.range), e.newText]), [["", " "], ["", " "]]);
  assert.deepEqual(
    await execute("vscode.executeFormatRangeProvider", uri, lineOf("func:main"), options) ?? [],
    [],
  );
  await execute("nitpick.format");
  await waitFor(() => document.getText().includes("int32:x = 0xFF"), "the formatter edit");
  await execute("workbench.action.revertAndCloseActiveEditor");

  // On each save too, where VS Code's own setting says so.
  const loose = path.join(other.uri.fsPath, "loose.npk");
  await fs.writeFile(loose, "mod:loose;\n");
  const saves = vscode.workspace.getConfiguration("editor", { languageId: "nitpick" });
  await saves.update("formatOnSave", true, vscode.ConfigurationTarget.Global, true);
  const { document: saved, editor: typing } = await open(other, "loose.npk");
  await typing.edit((edit) => edit.insert(new vscode.Position(1, 0), "int32:x=1i32;\n"));
  await saved.save();
  assert.equal(await fs.readFile(loose, "utf8"), "mod:loose;\nint32:x = 1i32;\n");
  await saves.update("formatOnSave", undefined, vscode.ConfigurationTarget.Global, true);
  await execute("workbench.action.closeActiveEditor");
}

async function missingArms(project) {
  const { document } = await open(project, "missing.npk");
  let text = "";
  await waitFor(async () => {
    text = await report("nitpick.showFailsafe", /^(=== Nitpick Failsafe|Inspect Failsafe)/);
    return text.includes("missing.npk");
  }, "the failsafe report of missing.npk");
  has(text, "  - DivByZero: MISSING", "Missing failsafe arms (2): DivByZero, DivOverflow");
  await execute("nitpick.syncFailsafe");
  has(
    document.getText(),
    "(DivByZero) { exit 65i32; },\n        (DivOverflow) { exit 66i32; },\n        (*)",
  );
  await execute("workbench.action.revertAndCloseActiveEditor");
}

// VS Code's own exit status and output say nothing about a failed test.
exports.run = async function run() {
  const [project, other] = vscode.workspace.workspaceFolders;
  const results = path.join(project.uri.fsPath, "..");
  try {
    await checks(project, other);
    await fs.writeFile(path.join(results, "passed"), vscode.version);
  } catch (error) {
    await fs.writeFile(path.join(results, "failed"), String(error.stack ?? error));
    throw error;
  }
};
