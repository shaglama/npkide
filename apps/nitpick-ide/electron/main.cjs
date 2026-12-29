const { app, BrowserWindow, dialog, shell } = require("electron");
const { spawn } = require("node:child_process");
const { createInterface } = require("node:readline");
const fs = require("node:fs");
const path = require("node:path");

let daemon;
let window;
let rl;
let closing = false;

function startDaemonAndOpen() {
  const repo = path.resolve(__dirname, "../../..");
  const local = ["release", "debug"].map((profile) =>
    path.join(repo, "target", profile, "nitpickd"),
  );
  const binary = process.env.NITPICKD_BIN || local.find((p) => fs.existsSync(p)) || "nitpickd";
  const index = process.argv.indexOf("--workspace");
  const cwd = process.env.INIT_CWD || process.cwd();
  if (index !== -1 && (!process.argv[index + 1] || process.argv[index + 1].startsWith("--"))) {
    console.error("Missing path after --workspace");
    app.exit(2);
    return;
  }
  const workspace = index === -1 ? cwd : path.resolve(cwd, process.argv[index + 1]);
  const dist = path.join(__dirname, "../dist");
  if (!fs.existsSync(path.join(dist, "index.html"))) {
    dialog.showErrorBox(
      "Anvil UI bundle missing",
      `Could not find ${path.join(dist, "index.html")}.\nRun "npm run build" before launching Electron.`,
    );
    app.exit(1);
    return;
  }

  daemon = spawn(binary, ["--serve-ui", "--workspace", workspace, "--ui-dist", dist], {
    // npm runs this file in apps/nitpick-ide. Resolve a relative
    // NITPICKD_BIN from the caller's directory, just like --workspace.
    cwd,
    stdio: ["ignore", "pipe", "inherit"],
  });
  daemon.on("error", (error) => {
    const msg = `Could not start ${binary}: ${error.message}`;
    console.error(msg);
    dialog.showErrorBox("Failed to start nitpickd", msg);
    app.exit(1);
  });
  daemon.on("exit", (code, signal) => {
    rl?.close();
    rl = undefined;
    if (closing) return;
    const detail = signal ? `signal ${signal}` : `exit ${code}`;
    console.error(`nitpickd stopped (${detail}).`);
    dialog.showErrorBox(
      "nitpickd stopped unexpectedly",
      `The Nitpick daemon exited (${detail}). Start Anvil again: the unsaved changes from before ` +
        "come back with it. Copy what you type from now on.",
    );
    if (!window) app.exit(1);
  });
  rl = createInterface({ input: daemon.stdout });
  rl.on("line", (line) => {
    // The page holds no token; it comes in this address's fragment.
    const link = line.match(/Open Anvil\s*:\s*(http:\/\/127\.0\.0\.1:\d+\/#token=\S+)/)?.[1];
    if (!link || window) return;
    const url = new URL(link).origin;
    window = new BrowserWindow({
      width: 1440,
      height: 900,
      title: "Anvil — Nitpick IDE",
      webPreferences: {
        preload: path.join(__dirname, "preload.cjs"),
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true,
      },
    });
    window.on("closed", () => {
      window = null;
    });
    // The page asks to stay only with changes that it could not store.
    window.webContents.on("will-prevent-unload", (event) => {
      const choice = dialog.showMessageBoxSync(window, {
        type: "warning",
        message: "Discard unsaved changes?",
        detail: "Some of them are only in this window and are lost with it.",
        buttons: ["Keep editing", "Discard"],
        defaultId: 0,
        cancelId: 0,
      });
      if (choice === 1) event.preventDefault();
    });
    // A link to the web, as an agent may write one, opens in the browser.
    window.webContents.setWindowOpenHandler(({ url: target }) => {
      if (/^https?:\/\//i.test(target)) void shell.openExternal(target);
      return { action: "deny" };
    });
    window.webContents.on("will-navigate", (event, target) => {
      if (new URL(target).origin !== url) event.preventDefault();
    });
    void window.loadURL(link);
  });
}

app.whenReady().then(startDaemonAndOpen);
app.on("window-all-closed", () => app.quit());
app.on("will-quit", () => {
  closing = true;
  rl?.close();
  rl = undefined;
  daemon?.kill("SIGTERM");
});
