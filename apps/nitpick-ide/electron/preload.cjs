const { contextBridge } = require("electron");

contextBridge.exposeInMainWorld("anvilDesktop", {
  isElectron: true,
  platform: process.platform,
});
