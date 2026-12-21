import * as vscode from "vscode";
import { LanguageClient, State, TransportKind } from "vscode-languageclient/node";

interface LspPosition {
  line: number;
  character: number;
}

interface LspRange {
  start: LspPosition;
  end: LspPosition;
}

interface LspTextEdit {
  range: LspRange;
  newText: string;
}

interface FailsafeDagResult {
  entryFile?: string;
  reachableErrors?: Array<{ error?: string; originFile?: string; originLine?: number; via?: string }>;
  missingArms?: string[];
  deadArms?: string[];
  deferHazards?: Array<{ deferLine?: number; reason?: string }>;
  witnessPaths?: Array<{ error?: string; steps?: string[] }>;
}

interface SyncFailsafeResult {
  uri?: string;
  missingArms?: string[];
  edits?: LspTextEdit[];
}

interface BorrowModelResult {
  functionName?: string;
  variables?: Array<{
    name?: string;
    qualifier?: string;
    initLine?: number;
    movedAtLine?: number;
    borrowSpans?: Array<{ kind?: string; startLine?: number; endLine?: number }>;
  }>;
  wildUnpairedAllocLines?: number[];
  wildxViolations?: Array<{ line?: number; message?: string }>;
}

interface LimitReportResult {
  rules?: Array<{
    ruleName?: string;
    targetType?: string;
    inferredInterval?: string;
    includesVacantZero?: boolean;
    clauses?: string[];
  }>;
  diagnostics?: Array<{ code?: string; message?: string }>;
}

interface DocCardResult {
  title?: string;
  relPath?: string;
  markdownExcerpt?: string;
  decisionIds?: string[];
}

let client: LanguageClient | undefined;
let sources: vscode.FileSystemWatcher;
let statusBar: vscode.StatusBarItem | undefined;

function setStatus(state: "starting" | "running" | "stopped" | "error", detail?: string): void {
  if (!statusBar) return;
  switch (state) {
    case "starting":
      statusBar.text = "$(sync~spin) Nitpick";
      statusBar.tooltip = "Nitpick language server (nitpickd) is starting…";
      break;
    case "running":
      statusBar.text = "$(check) Nitpick";
      statusBar.tooltip = "Nitpick language server (nitpickd) is running. Click to restart.";
      break;
    case "error":
      statusBar.text = "$(error) Nitpick";
      statusBar.tooltip = detail
        ? `Nitpick language server failed: ${detail}. Click to restart.`
        : "Nitpick language server failed. Click to restart.";
      break;
    default:
      statusBar.text = "$(circle-slash) Nitpick";
      statusBar.tooltip = "Nitpick language server is stopped. Click to restart.";
      break;
  }
  statusBar.show();
}

function settings() {
  const config = vscode.workspace.getConfiguration("nitpick");
  return {
    command: config.get<string>("serverPath", "nitpickd"),
    compilerDiagnostics: config.get<boolean>("compilerDiagnostics", true),
  };
}

async function startServer(): Promise<void> {
  const { command, compilerDiagnostics } = settings();
  setStatus("starting");
  const server = new LanguageClient(
    "nitpickd",
    "Nitpick",
    { command, args: ["--lsp"], transport: TransportKind.stdio },
    {
      documentSelector: [{ scheme: "file", language: "nitpick" }],
      initializationOptions: { compilerDiagnostics },
      synchronize: { fileEvents: sources },
    },
  );
  server.onDidChangeState((ev) => {
    if (client !== server) return;
    if (ev.newState === State.Running) setStatus("running");
    else if (ev.newState === State.Starting) setStatus("starting");
    else setStatus("stopped");
  });
  client = server;
  try {
    await server.start();
    if (client === server) {
      setStatus("running");
    }
  } catch (error) {
    if (client === server) {
      client = undefined;
    }
    // Highlighting comes from the grammar and keeps working without the server.
    const detail = error instanceof Error ? error.message : String(error);
    setStatus("error", detail);
    const choice = await vscode.window.showErrorMessage(
      `Nitpick could not start the language server "${command}": ${detail}. ` +
        "Set nitpick.serverPath to the nitpickd executable, then run Nitpick: Restart Language Server.",
      "Open Settings",
    );
    if (choice === "Open Settings") {
      await vscode.commands.executeCommand("workbench.action.openSettings", "nitpick.serverPath");
    }
  }
}

async function stopServer(): Promise<void> {
  const running = client;
  client = undefined;
  if (running && running.state !== State.Stopped) {
    try {
      await running.stop();
    } catch {
      // Ignore shutdown errors if the server was still starting or already exited.
    }
  }
  setStatus("stopped");
}

// Lifecycle transitions run one at a time so activate, deactivate, settings
// changes, and manual restarts never race or leak a second daemon process.
let restartChain: Promise<void> = Promise.resolve();
function enqueueLifecycle(task: () => Promise<void>): Promise<void> {
  const run = restartChain.then(task);
  restartChain = run.catch(() => undefined);
  return run;
}

function restartServer(): Promise<void> {
  return enqueueLifecycle(async () => {
    await stopServer();
    await startServer();
  });
}

function requireRunningClient(): LanguageClient | undefined {
  if (!client || !client.isRunning()) {
    void vscode.window.showWarningMessage(
      "The Nitpick language server is not running. Check nitpick.serverPath or run Nitpick: Restart Language Server.",
    );
    return undefined;
  }
  return client;
}

function activeNitpickEditor(commandLabel: string): vscode.TextEditor | undefined {
  const editor = vscode.window.activeTextEditor;
  if (editor?.document.languageId !== "nitpick") {
    void vscode.window.showInformationMessage(
      `Nitpick: ${commandLabel} applies to the active Nitpick (.npk) editor.`,
    );
    return undefined;
  }
  return editor;
}

function formatFailsafeReport(result: FailsafeDagResult): string {
  const lines: string[] = [];
  lines.push(`=== Nitpick Failsafe Report (${result.entryFile ?? "active file"}) ===`);
  const reachable = result.reachableErrors ?? [];
  const missing = result.missingArms ?? [];
  const dead = result.deadArms ?? [];
  const hazards = result.deferHazards ?? [];
  const witnesses = result.witnessPaths ?? [];

  lines.push(`Reachable errors (${reachable.length}):`);
  if (reachable.length === 0) {
    lines.push("  (none)");
  } else {
    for (const r of reachable) {
      const loc = r.originFile ? `${r.originFile}:${r.originLine ?? 0}` : `line ${r.originLine ?? 0}`;
      lines.push(`  - ${r.error ?? "?"} @ ${loc}${r.via ? ` via ${r.via}` : ""}`);
    }
  }
  lines.push(`Missing failsafe arms (${missing.length}): ${missing.length ? missing.join(", ") : "(none)"}`);
  if (dead.length > 0) {
    lines.push(`Dead failsafe arms (${dead.length}): ${dead.join(", ")}`);
  }
  if (hazards.length > 0) {
    lines.push(`Defer hazards (${hazards.length}):`);
    for (const h of hazards) {
      lines.push(`  - line ${h.deferLine ?? 0}: ${h.reason ?? ""}`);
    }
  }
  if (witnesses.length > 0) {
    lines.push(`Witness paths (${witnesses.length}):`);
    for (const w of witnesses) {
      lines.push(`  - ${w.error ?? "?"}: ${(w.steps ?? []).join(" -> ")}`);
    }
  }
  return lines.join("\n");
}

function formatBorrowsReport(result: BorrowModelResult): string {
  const lines: string[] = [];
  lines.push(`=== Nitpick Borrows (${result.functionName ?? "function"}) ===`);
  const vars = result.variables ?? [];
  if (vars.length === 0) {
    lines.push("  No tracked bindings in enclosing function.");
  } else {
    for (const v of vars) {
      const moved = v.movedAtLine ? `, moved@L${v.movedAtLine}` : "";
      const spans = (v.borrowSpans ?? [])
        .map((s) => `${s.kind ?? "borrow"} L${s.startLine ?? 0}..L${s.endLine ?? 0}`)
        .join(", ");
      lines.push(
        `  - ${v.name ?? "?"} [${v.qualifier ?? "mut"}] init@L${v.initLine ?? 0}${moved}${spans ? ` | ${spans}` : ""}`,
      );
    }
  }
  const unpaired = result.wildUnpairedAllocLines ?? [];
  if (unpaired.length > 0) {
    lines.push(`Unpaired wild allocations at lines: ${unpaired.join(", ")}`);
  }
  const wildx = result.wildxViolations ?? [];
  if (wildx.length > 0) {
    lines.push(`wildx violations (${wildx.length}):`);
    for (const w of wildx) {
      lines.push(`  - line ${w.line ?? 0}: ${w.message ?? ""}`);
    }
  }
  return lines.join("\n");
}

function formatLimitsReport(result: LimitReportResult): string {
  const lines: string[] = [];
  lines.push("=== Nitpick Limit Rules ===");
  const rules = result.rules ?? [];
  if (rules.length === 0) {
    lines.push("  No Rules<T> declarations in this file.");
  } else {
    for (const r of rules) {
      const vacant = r.includesVacantZero ? " [includes vacant zero]" : "";
      lines.push(
        `  - ${r.ruleName ?? "?"} <${r.targetType ?? "?"}>: ${r.inferredInterval ?? "(unbounded)"}${vacant}`,
      );
      if (r.clauses && r.clauses.length > 0) {
        lines.push(`      clauses: ${r.clauses.join(", ")}`);
      }
    }
  }
  const diags = result.diagnostics ?? [];
  if (diags.length > 0) {
    lines.push(`Diagnostics (${diags.length}):`);
    for (const d of diags) {
      lines.push(`  - [${d.code ?? "LIMIT"}] ${d.message ?? ""}`);
    }
  }
  return lines.join("\n");
}

export async function activate(context: vscode.ExtensionContext) {
  const output = vscode.window.createOutputChannel("Nitpick");
  sources = vscode.workspace.createFileSystemWatcher("**/*.npk");
  statusBar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 100);
  statusBar.command = "nitpick.restartServer";
  setStatus("stopped");

  // Commands are registered first so they exist even when the server is missing.
  context.subscriptions.push(
    sources,
    output,
    statusBar,
    vscode.commands.registerCommand("nitpick.format", async () => {
      if (!activeNitpickEditor("Format")) return;
      await vscode.commands.executeCommand("editor.action.formatDocument");
    }),
    vscode.commands.registerCommand("nitpick.showFailsafe", async () => {
      const editor = activeNitpickEditor("Inspect Failsafe Source");
      if (!editor) return;
      const running = requireRunningClient();
      if (!running) return;
      try {
        const result = await running.sendRequest<FailsafeDagResult>("nitpick/failsafePaths", {
          textDocument: { uri: editor.document.uri.toString() },
        });
        output.clear();
        output.appendLine(formatFailsafeReport(result ?? {}));
        output.show(true);
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        output.clear();
        output.appendLine(`Failsafe inspection failed: ${detail}`);
        output.show(true);
        await vscode.window.showWarningMessage(`Nitpick: failsafe inspection failed — ${detail}`);
      }
    }),
    vscode.commands.registerCommand("nitpick.syncFailsafe", async () => {
      const editor = activeNitpickEditor("Sync Missing Failsafe Arms");
      if (!editor) return;
      const running = requireRunningClient();
      if (!running) return;
      try {
        const result = await running.sendRequest<SyncFailsafeResult>("nitpick/syncFailsafeArms", {
          textDocument: { uri: editor.document.uri.toString() },
          defaultExitCode: 65,
        });
        const edits = result?.edits ?? [];
        if (edits.length === 0) {
          await vscode.window.showInformationMessage(
            "Nitpick: failsafe handler already covers all reachable errors.",
          );
          return;
        }
        const wsEdit = new vscode.WorkspaceEdit();
        for (const edit of edits) {
          const range = new vscode.Range(
            new vscode.Position(edit.range.start.line, edit.range.start.character),
            new vscode.Position(edit.range.end.line, edit.range.end.character),
          );
          wsEdit.replace(editor.document.uri, range, edit.newText);
        }
        const applied = await vscode.workspace.applyEdit(wsEdit);
        if (applied) {
          const count = result?.missingArms?.length ?? edits.length;
          await vscode.window.showInformationMessage(
            `Nitpick: inserted failsafe handling for ${count} missing error(s).`,
          );
        }
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        await vscode.window.showWarningMessage(`Nitpick: sync failsafe failed — ${detail}`);
      }
    }),
    vscode.commands.registerCommand("nitpick.showBorrows", async () => {
      const editor = activeNitpickEditor("Inspect Borrows");
      if (!editor) return;
      const running = requireRunningClient();
      if (!running) return;
      const pos = editor.selection.active;
      try {
        const result = await running.sendRequest<BorrowModelResult>("nitpick/borrowRanges", {
          textDocument: { uri: editor.document.uri.toString() },
          position: { line: pos.line, character: pos.character },
        });
        output.clear();
        output.appendLine(formatBorrowsReport(result ?? {}));
        output.show(true);
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        await vscode.window.showWarningMessage(`Nitpick: borrow inspection failed — ${detail}`);
      }
    }),
    vscode.commands.registerCommand("nitpick.showLimits", async () => {
      const editor = activeNitpickEditor("Inspect Limit Rules");
      if (!editor) return;
      const running = requireRunningClient();
      if (!running) return;
      try {
        const result = await running.sendRequest<LimitReportResult>("nitpick/limitInference", {
          textDocument: { uri: editor.document.uri.toString() },
        });
        output.clear();
        output.appendLine(formatLimitsReport(result ?? {}));
        output.show(true);
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        await vscode.window.showWarningMessage(`Nitpick: limit inspection failed — ${detail}`);
      }
    }),
    vscode.commands.registerCommand("nitpick.lookupDocs", async () => {
      const editor = activeNitpickEditor("Lookup Bundled Docs");
      if (!editor) return;
      const running = requireRunningClient();
      if (!running) return;
      const pos = editor.selection.active;
      try {
        const card = await running.sendRequest<DocCardResult | null>("nitpick/docAtNode", {
          textDocument: { uri: editor.document.uri.toString() },
          position: { line: pos.line, character: pos.character },
        });
        if (!card || !card.markdownExcerpt) {
          await vscode.window.showInformationMessage(
            "Nitpick: no bundled documentation matched the token under the cursor.",
          );
          return;
        }
        output.clear();
        output.appendLine(`=== ${card.title ?? "Nitpick Docs"} (${card.relPath ?? ""}) ===`);
        if (card.decisionIds && card.decisionIds.length > 0) {
          output.appendLine(`Decisions: ${card.decisionIds.join(", ")}`);
        }
        output.appendLine("");
        output.appendLine(card.markdownExcerpt);
        output.show(true);
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        await vscode.window.showWarningMessage(`Nitpick: docs lookup failed — ${detail}`);
      }
    }),
    vscode.commands.registerCommand("nitpick.restartServer", async () => {
      await restartServer();
    }),
    vscode.workspace.onDidChangeConfiguration(async (event) => {
      if (
        event.affectsConfiguration("nitpick.serverPath") ||
        event.affectsConfiguration("nitpick.compilerDiagnostics")
      ) {
        await restartServer();
      }
    }),
  );
  await enqueueLifecycle(startServer);
}

export async function deactivate() {
  await enqueueLifecycle(stopServer);
}
