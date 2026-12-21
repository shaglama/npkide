import * as vscode from "vscode";
import { LanguageClient, State, TransportKind } from "vscode-languageclient/node";

let client: LanguageClient | undefined;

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

export async function activate(context: vscode.ExtensionContext) {
  const output = vscode.window.createOutputChannel("Nitpick Failsafe");
  // Commands are registered first so they exist even when the server is missing.
  context.subscriptions.push(
    output,
    vscode.commands.registerCommand("nitpick.format", async () => {
      if (vscode.window.activeTextEditor?.document.languageId === "nitpick") {
        await vscode.commands.executeCommand("editor.action.formatDocument");
      }
    }),
    vscode.commands.registerCommand("nitpick.showFailsafe", async () => {
      const document = vscode.window.activeTextEditor?.document;
      if (document?.languageId !== "nitpick") return;
      if (!client) {
        await vscode.window.showWarningMessage(
          "The Nitpick language server is not running. Check nitpick.serverPath.",
        );
        return;
      }
      const result = await client.sendRequest("nitpick/failsafePaths", {
        textDocument: { uri: document.uri.toString() },
      });
      output.clear();
      output.appendLine("Source inspection only. Use Anvil for compiler reachability.");
      output.appendLine(JSON.stringify(result, null, 2));
      output.show(true);
    }),
    vscode.commands.registerCommand("nitpick.restartServer", async () => {
      await stopServer();
      await startServer();
    }),
    vscode.workspace.onDidChangeConfiguration(async (event) => {
      if (
        event.affectsConfiguration("nitpick.serverPath") ||
        event.affectsConfiguration("nitpick.compilerDiagnostics")
      ) {
        await stopServer();
        await startServer();
      }
    }),
  );
  await startServer();
}

export async function deactivate() {
  await stopServer();
}
