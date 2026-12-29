import type {
  BorrowRangesResponse,
  DocCard,
  FailsafePathsResponse,
  LimitInferenceResponse,
  NitpickLspMethod,
  SyncFailsafeArmsResponse,
} from "@nitpick/protocol";
import { NITPICK_LSP_METHODS } from "@nitpick/protocol";
import * as vscode from "vscode";
import { LanguageClient, State, TransportKind } from "vscode-languageclient/node";
import { borrowsReport, docReport, failsafeReport, limitsReport } from "./reports.js";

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
      middleware: {
        // The answer holds the names for the word that was being typed. When
        // the next one has begun, VS Code would look among them for that one
        // too; told nothing, it asks again.
        async provideCompletionItem(document, at, context, token, next) {
          const line = () => (at.line < document.lineCount ? document.lineAt(at.line).text : "");
          const behind = line().length - at.character;
          const answer = await next(document, at, context, token);
          const typed = line().slice(at.character, Math.max(0, line().length - behind));
          return /\W/.test(typed) ? null : answer;
        },
      },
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
    // Not awaited: the message stays until the person closes it, and a
    // corrected setting or a restart would wait behind it.
    void vscode.window
      .showErrorMessage(
        `Nitpick could not start the language server "${command}": ${detail}. ` +
          "Set nitpick.serverPath to the nitpickd executable.",
        "Open Settings",
      )
      .then((choice) => {
        if (choice === "Open Settings") {
          void vscode.commands.executeCommand("workbench.action.openSettings", "nitpick.serverPath");
        }
      });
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

/** A place as the output panel links it. */
function placeOf(uri: string, line: number): string {
  return `${vscode.Uri.parse(uri).fsPath}:${line}`;
}

export async function activate(context: vscode.ExtensionContext) {
  const output = vscode.window.createOutputChannel("Nitpick");
  const show = (text: string) => {
    output.replace(`${text}\n`);
    output.show(true);
  };
  /** A command that shows what the server says about the active file, or
   *  about the cursor in it. */
  const inspection = <Answer>(
    command: string,
    label: string,
    method: NitpickLspMethod,
    report: (answer: Answer, document: vscode.TextDocument) => string,
    nothing = "the server had no answer",
  ) =>
    vscode.commands.registerCommand(command, async () => {
      const editor = activeNitpickEditor(label);
      const running = editor && requireRunningClient();
      if (!running) return;
      const { document, selection } = editor;
      try {
        const answer = await running.sendRequest<Answer | null>(method, {
          textDocument: { uri: document.uri.toString() },
          position: { line: selection.active.line, character: selection.active.character },
        });
        if (answer) show(report(answer, document));
        else void vscode.window.showInformationMessage(`Nitpick: ${nothing}.`);
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        show(`${label} failed: ${detail}`);
        void vscode.window.showWarningMessage(`Nitpick: ${label} failed: ${detail}`);
      }
    });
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
    inspection<FailsafePathsResponse>(
      "nitpick.showFailsafe",
      "Inspect Failsafe Source",
      NITPICK_LSP_METHODS.FAILSAFE_PATHS,
      (dag, document) => failsafeReport(dag, vscode.workspace.asRelativePath(document.uri), placeOf),
    ),
    vscode.commands.registerCommand("nitpick.syncFailsafe", async () => {
      const label = "Sync Missing Failsafe Arms";
      const editor = activeNitpickEditor(label);
      const running = editor && requireRunningClient();
      if (!running) return;
      const { document } = editor;
      const { version } = document;
      try {
        const { edits, missingArms } = await running.sendRequest<SyncFailsafeArmsResponse>(
          NITPICK_LSP_METHODS.SYNC_FAILSAFE_ARMS,
          { textDocument: { uri: document.uri.toString() }, defaultExitCode: 65 },
        );
        if (edits.length === 0) {
          void vscode.window.showInformationMessage("Nitpick: no failsafe arm is missing.");
          return;
        }
        if (document.version !== version) throw new Error("the file changed meanwhile, try again");
        const wsEdit = new vscode.WorkspaceEdit();
        for (const { range, newText } of edits) {
          const { start, end } = range;
          wsEdit.replace(
            document.uri,
            new vscode.Range(start.line, start.character, end.line, end.character),
            newText,
          );
        }
        if (await vscode.workspace.applyEdit(wsEdit)) {
          void vscode.window.showInformationMessage(
            `Nitpick: inserted failsafe handling for ${missingArms.length} missing error(s).`,
          );
        }
      } catch (error) {
        const detail = error instanceof Error ? error.message : String(error);
        void vscode.window.showWarningMessage(`Nitpick: ${label} failed: ${detail}`);
      }
    }),
    inspection<BorrowRangesResponse>(
      "nitpick.showBorrows",
      "Inspect Borrows",
      NITPICK_LSP_METHODS.BORROW_RANGES,
      (model, document) => borrowsReport(model, document.uri.toString(), placeOf),
    ),
    inspection<LimitInferenceResponse>(
      "nitpick.showLimits",
      "Inspect Limit Rules",
      NITPICK_LSP_METHODS.LIMIT_INFERENCE,
      (report, document) => limitsReport(report, document.uri.toString(), placeOf),
    ),
    inspection<DocCard>(
      "nitpick.lookupDocs",
      "Lookup Bundled Docs",
      NITPICK_LSP_METHODS.DOC_AT_NODE,
      docReport,
      "no bundled documentation matched the token under the cursor",
    ),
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
