const { app, BrowserWindow } = require("electron");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

let daemonProc = null;

function startDaemonAndOpen() {
  const repoRoot = path.resolve(__dirname, "..", "..", "..");
  const releaseBin = path.join(repoRoot, "target", "release", "nitpickd");
  const debugBin = path.join(repoRoot, "target", "debug", "nitpickd");
  const nitpickdBin = process.env.NITPICKD_BIN
    ? process.env.NITPICKD_BIN
    : fs.existsSync(releaseBin)
      ? releaseBin
      : fs.existsSync(debugBin)
        ? debugBin
        : "nitpickd";
  const uiDist = path.join(__dirname, "..", "dist");

  daemonProc = spawn(
    nitpickdBin,
    ["--serve-ui", "--port", "0", "--workspace", process.cwd(), "--ui-dist", uiDist],
    { stdio: ["ignore", "pipe", "inherit"] },
  );

  let opened = false;
  daemonProc.stdout.on("data", (chunk) => {
    const text = chunk.toString("utf8");
    const match = /listening on (http:\/\/127\.0\.0\.1:\d+)/.exec(text);
    if (match && !opened) {
      opened = true;
      const win = new BrowserWindow({
        width: 1440,
        height: 900,
        title: "Anvil — Nitpick IDE",
        webPreferences: {
          preload: path.join(__dirname, "preload.cjs"),
          contextIsolation: true,
          nodeIntegration: false,
        },
      });
      void win.loadURL(match[1]);
    }
  });
}

app.whenReady().then(startDaemonAndOpen);
app.on("window-all-closed", () => {
  if (daemonProc) {
    daemonProc.kill("SIGTERM");
  }
  app.quit();
});
