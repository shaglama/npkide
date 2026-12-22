import "dockview-react/dist/styles/dockview.css";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App.js";
import { adoptUiToken, needsWorkbenchLink } from "./apiClient.js";
import "./styles.css";

adoptUiToken();
const rootEl = document.getElementById("root");
if (rootEl) {
  const root = createRoot(rootEl);
  void needsWorkbenchLink().then((refused) =>
    root.render(
      refused ? (
        <main className="npk-needs-link" role="alert">
          <h1>Open Anvil from its link</h1>
          <p>
            This page needs the address nitpickd printed when it started, on the line that begins
            &ldquo;Open Anvil&rdquo;. That address carries this session&rsquo;s access key. Open
            it in this browser; the key then stays with the tab.
          </p>
        </main>
      ) : (
        <StrictMode>
          <App />
        </StrictMode>
      ),
    ),
  );
}
