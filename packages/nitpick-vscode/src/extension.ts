import * as vscode from "vscode";
import { LanguageClient, State, TransportKind } from "vscode-languageclient/node";

let client: LanguageClient | undefined;
let sources: vscode.FileSystemWatcher;

function settings() {
  const config = vscode.workspace.getConfiguration("nitpick");
  return {
    command: config.get<string>("serverPath", "nitpickd"),
    compilerDiagnostics: config.get<boolean>("compilerDiagnostics", true),
  };
}

async function startServer(): Promise<void> {
  const { command, compilerDiagnostics } = settings();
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
  client = server;
  try {
    await server.start();
  } catch (error) {
    client = undefined;
    // Highlighting comes from the grammar and keeps working without the server.
    const detail = error instanceof Error ? error.message : String(error);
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
    await running.stop();
  }
}

// Restarts run one at a time: a settings change during a manual restart
// used to start a second client and leak the first.
let restartChain: Promise<void> = Promise.resolve();
function restartServer(): Promise<void> {
  const run = restartChain.then(async () => {
    await stopServer();
    await startServer();
  });
  restartChain = run.catch(() => undefined);
  return run;
}

export async function activate(context: vscode.ExtensionContext) {
  const output = vscode.window.createOutputChannel("Nitpick Failsafe");
  sources = vscode.workspace.createFileSystemWatcher("**/*.npk");
  // Commands are registered first so they exist even when the server is missing.
  context.subscriptions.push(
    sources,
    output,
    vscode.commands.registerCommand("nitpick.format", async () => {
      if (vscode.window.activeTextEditor?.document.languageId !== "nitpick") {
        await vscode.window.showInformationMessage(
          "Nitpick: Format applies to the active Nitpick (.npk) editor.",
        );
        return;
      }
      await vscode.commands.executeCommand("editor.action.formatDocument");
    }),
    vscode.commands.registerCommand("nitpick.showFailsafe", async () => {
      const document = vscode.window.activeTextEditor?.document;
      if (document?.languageId !== "nitpick") {
        await vscode.window.showInformationMessage(
          "Nitpick: Inspect Failsafe Source applies to the active Nitpick (.npk) editor.",
        );
        return;
      }
      if (!client) {
        await vscode.window.showWarningMessage(
          "The Nitpick language server is not running. Check nitpick.serverPath.",
        );
        return;
      }
      try {
        const result = await client.sendRequest("nitpick/failsafePaths", {
          textDocument: { uri: document.uri.toString() },
        });
        output.clear();
        output.appendLine(JSON.stringify(result, null, 2));
        output.show(true);
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        output.clear();
        output.appendLine(`Failsafe inspection failed: ${detail}`);
        output.show(true);
        await vscode.window.showWarningMessage(`Nitpick: failsafe inspection failed — ${detail}`);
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
  await startServer();
}

export async function deactivate() {
  await stopServer();
}
