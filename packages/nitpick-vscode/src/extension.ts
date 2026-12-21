import * as vscode from "vscode";
import { LanguageClient, TransportKind } from "vscode-languageclient/node";

let client: LanguageClient | undefined;

export async function activate(context: vscode.ExtensionContext) {
  const command = vscode.workspace
    .getConfiguration("nitpick")
    .get<string>("serverPath", "nitpickd");
  const server = new LanguageClient(
    "nitpickd",
    "Nitpick",
    { command, args: ["--lsp"], transport: TransportKind.stdio },
    { documentSelector: [{ scheme: "file", language: "nitpick" }] },
  );
  client = server;
  await server.start();
  const output = vscode.window.createOutputChannel("Nitpick Failsafe");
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
      const result = await server.sendRequest("nitpick/failsafePaths", {
        textDocument: { uri: document.uri.toString() },
      });
      output.clear();
      output.appendLine("Source inspection only. Use Anvil for compiler reachability.");
      output.appendLine(JSON.stringify(result, null, 2));
      output.show(true);
    }),
  );
}

export async function deactivate() {
  await client?.stop();
  client = undefined;
}
