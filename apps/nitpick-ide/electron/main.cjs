const { app, BrowserWindow, dialog } = require("electron");
const { spawn } = require("node:child_process");
const { createInterface } = require("node:readline");
const fs = require("node:fs");
const path = require("node:path");

let daemon;
let window;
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

  daemon = spawn(binary, ["--serve-ui", "--workspace", workspace, "--ui-dist", dist], {
    // npm runs this file in apps/nitpick-ide. Resolve a relative
    // NITPICKD_BIN from the caller's directory, just like --workspace.
    cwd,
    stdio: ["ignore", "pipe", "inherit"],
  });
  daemon.on("error", (error) => {
    console.error(`Could not start ${binary}: ${error.message}`);
    app.exit(1);
  });
  daemon.on("exit", (code) => {
    if (closing) return;
    console.error(`nitpickd stopped (exit ${code}).`);
    if (!window) app.exit(1);
  });
  createInterface({ input: daemon.stdout }).on("line", (line) => {
    const url = line.match(/listening on (http:\/\/127\.0\.0\.1:\d+)/)?.[1];
    if (!url || window) return;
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
    window.webContents.on("will-prevent-unload", (event) => {
      const choice = dialog.showMessageBoxSync(window, {
        type: "warning",
        message: "Discard unsaved changes?",
        buttons: ["Keep editing", "Discard"],
        defaultId: 0,
        cancelId: 0,
      });
      if (choice === 1) event.preventDefault();
    });
    window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
    window.webContents.on("will-navigate", (event, target) => {
      if (new URL(target).origin !== url) event.preventDefault();
    });
    void window.loadURL(url);
  });
}

app.whenReady().then(startDaemonAndOpen);
app.on("window-all-closed", () => app.quit());
app.on("will-quit", () => {
  closing = true;
  daemon?.kill("SIGTERM");
});
