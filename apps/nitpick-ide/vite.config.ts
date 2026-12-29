import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react()],
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2022",
    rollupOptions: {
      output: {
        // Monaco alone was a 4 MB single chunk; splitting the big vendors
        // out lets the browser cache and parse them independently.
        manualChunks(id) {
          if (id.includes("monaco-editor")) return "monaco";
          if (id.includes("@xterm")) return "xterm";
          if (id.includes("dockview")) return "dockview";
          if (id.includes("/react/") || id.includes("/react-dom/")) return "react";
          return undefined;
        },
      },
    },
  },
  server: {
    host: "127.0.0.1",
    port: 5173,
    proxy: {
      // The daemon requires a workbench token. For dev, start nitpickd with
      // NITPICKD_UI_TOKEN set and export the same value here; production
      // pages get a random token injected by the daemon itself.
      "/api": {
        target: "http://127.0.0.1:43917",
        ws: true,
        headers: { "x-nitpick-ui-token": process.env["NITPICKD_UI_TOKEN"] ?? "" },
      },
      "/mcp": "http://127.0.0.1:43917",
    },
  },
});
