# Q1 — Desktop IDE Shell Feasibility Spike (`WP-04`)

> Historical feasibility study. The candidate versions and estimates below predate the release. See section 4 for the shipped stack.

- **Date**: 2026-12-20
- **Host**: Linux x86_64, `DISPLAY=:0`, `NVIDIA GeForce RTX 3090` (driver `620.73.04`, 24576 MiB VRAM), `157Gi` RAM (`128Gi` available), `2.0T` free disk.
- **Runtime Toolchain**: Node `v26.15.1`, npm `11.21.3`, `code` (VS Code) installed at `/usr/bin/code`, `xvfb-run` installed.
- **System Libraries**: `xkbfile` dev pkg present; `libsecret-1-0:amd64` runtime installed, **`libsecret-1` dev headers (`pkg-config --exists libsecret-1`) MISSING** (`gnome-keyring` present).

## 1. Live npm Registry Probes (2026-12-20)

| Package | Latest Version | Engine / Peer Notes |
|---|---|---|
| `@theia/core` | `1.78.0` | `peerDependencies`: `react: ^19.0.0`, `react-dom: ^19.0.0`, `@theia/electron: *`. Deps include native addons `keytar@7.9.0`, `drivelist@^12.0.2`, `@parcel/watcher@^2.6.0`, plus `@lumino/*`, `inversify@^6.2.2`, `express@^5.3.0`, `socket.io@^4.8.4`. |
| `@theia/electron` | `1.78.0` | `peerDependencies`: `electron: 45.4.1`; deps include `native-keymap@^2.5.0`, `electron-store@^12.0.0`. |
| `@theia/monaco`, `@theia/debug`, `@theia/ai-chat`, `@theia/cli` | `1.78.0` | All aligned at `1.78.0`. |
| `electron` | `45.8.2` | `engines: { node: ">= 22.12.0" }`. |
| `monaco-editor` | `0.58.0` | Zero native addons; pure browser bundle. |
| `dockview` / `dockview-react` | `8.11.1` | `peerDependencies`: `react: ^16.8.0 \|\| ^17.0.0 \|\| ^18.0.0 \|\| ^19.0.0`. Zero native addons. |
| `vite` | `8.4.4` | `engines: { node: "^20.19.0 \|\| >=22.12.0" }`. |
| `react` | `19.3.1` | Compatible with both Theia `1.78.0` and `dockview-react@8.11.1`. |
| `cytoscape` | `3.35.1` | Pure JS graph/DAG renderer. |
| `@xterm/xterm` | `6.0.0` | Pure JS terminal emulator (PTY still needs optional backend or `nitpickd` PTY pipe). |
| `vscode-languageserver-protocol` | `3.18.7` | Pure TS LSP 3.17/3.18 types. |
| `@vscode/vsce` | `4.1.1` | `engines: { node: ">= 22" }`. |

## 2. Candidate Shell Comparison on This Host

| Dimension | Option B: Eclipse Theia (`1.78.0`) | Option D2: Electron (`45.x`) + Vite (`8`) + React (`19`) + Monaco (`0.58`) + `dockview-react` (`8.11`) | Option A: VSCodium / VS Code `.vsix` (`@vscode/vsce@4.1.1`) |
|---|---|---|---|
| **Native Addon Risk (Node 26 / Linux)** | **Medium-High**: `keytar@7.9.0` (N-API v3 prebuild or node-gyp rebuild requiring `libsecret-1-dev`), `native-keymap`, `drivelist`, `@parcel/watcher`. No `libsecret-1` dev headers installed; npm v11 also gates postinstall scripts (`allowScripts`). | **Very Low**: Only `electron` binary download (`esbuild` postinstall); zero `keytar`/`drivelist`/`node-gyp` dependencies in frontend. Chromium runs natively on X11 + RTX 3090 (avoids Tauri/WebKitGTK `DMABuf` bugs). | **Low**: Reuses already-installed `/usr/bin/code` (or VSCodium) with pure JS `.vsix` + `nitpickd` binary. |
| **Build Time & Dependency Weight** | Heavy (`theia build` webpack + inversify DI + 100s of transitive deps + native rebuilds). | Fast (`vite build` in seconds, minimal dependency graph, exact React 19 + Monaco + Dockview control). | Fastest for MVP (zero desktop shell build), but Webview iframe sandbox around custom panes. |
| **Custom Nitpick Panes (Non-iframe)** | First-class Lumino DOM widgets (zero iframe). | First-class Dockview React panels with splits, tabs, drag-and-drop, JSON layout persistence (zero iframe). | Sandboxed `iframe` Webviews (`postMessage`). |
| **Built-in DAP UI / Explorer / Terminal** | Built-in (`@theia/debug`, `@theia/navigator`, `@theia/terminal`, `@theia/ai-chat`). | Must build lightweight file tree, Problems, Run/Debug Trap Inspector, and terminal panels (backed by `nitpickd` APIs) — higher UI code ownership, lower upstream bloat. | Best-in-class built-in DAP UI, file tree, git, terminal. |
| **Reusability of `packages/nitpick-ui-views/`** | 100% shared React 19 components. | 100% shared React 19 components. | 100% shared React 19 components inside Webviews. |

## 3. Preliminary Observation for Planning Decision

Because `nitpickd` and `packages/nitpick-ui-views/` are decoupled behind frozen `@nitpick/protocol` contracts, **Option D2 (Electron + Vite + React 19 + Monaco + `dockview-react`)** gives a turnkey, zero-iframe, zero-`node-gyp`, fast-building desktop IDE (*Anvil*) directly in this repo without fighting `keytar`/`libsecret-1-dev` or Theia's heavy webpack/DI scaffolding on Node 26 — **while** `packages/nitpick-vscode/` (Option A `.vsix`) can also ship cleanly for `/usr/bin/code` / VSCodium / `agy` users. Alternatively, **Option B (Theia `1.78.0`)** remains viable if we verify `keytar@7.9.0` prebuild installs cleanly under Node 26 without `libsecret-1-dev` and accept Theia's heavier build/bundle footprint.

## 4. Architecture shipped in 0.0.2

Anvil uses React 19, Monaco and Dockview, built with Vite 6. The browser and optional Electron shell load the same UI over loopback HTTP from `nitpickd`. This keeps the build independent of Theia's desktop dependencies and allows testing the production UI in Chromium. The Linux archive includes a browser launcher. Electron is a separate installation.

The VS Code extension ships as a VSIX with a bundled language client. Both it and the Neovim integration launch `nitpickd --lsp`. See the [release decisions](../../meta/0.0.2.md) for the limits of each interface.

## 5. Shell and editor checks in 0.0.8

The browser and Electron load the same production assets. The workbench reuses a single Monaco editor instance across Dockview layout resets and theme switches, preserving cursor and undo state. The Electron launcher resolves a relative workspace and `NITPICKD_BIN` from the directory where npm was invoked, surfaces native error dialogs on missing assets or unexpected daemon crashes, and closes the local daemon on exit. Electron stays optional and outside the Linux archive.

The browser suite exercises a live daemon with Playwright. The VS Code test builds the VSIX, installs it with `code --install-extension`, verifies the installed package via `--list-extensions`, and runs its bundled client in an isolated extension host. See [Verify a checkout](../../README.md#verify-a-checkout) for commands.
