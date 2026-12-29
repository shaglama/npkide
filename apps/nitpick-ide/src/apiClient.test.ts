import { afterEach, describe, expect, it, vi } from "vitest";
import {
  adoptUiToken,
  evalLimitSamples,
  fetchOllamaModels,
  formatCode,
  saveFile,
} from "./apiClient.js";

/** A tab's sessionStorage, address and history, as far as the client uses them. */
function stubTab(href: string): { replaced: string[]; stored: Map<string, string> } {
  const stored = new Map<string, string>();
  const replaced: string[] = [];
  const url = new URL(href);
  vi.stubGlobal("sessionStorage", {
    getItem: (k: string) => stored.get(k) ?? null,
    setItem: (k: string, v: string) => void stored.set(k, v),
  });
  vi.stubGlobal("location", { pathname: url.pathname, search: url.search, hash: url.hash });
  vi.stubGlobal("history", {
    state: null,
    replaceState: (_state: unknown, _title: string, to: string) => void replaced.push(to),
  });
  return { replaced, stored };
}

/** Answer every fetch with this status and body text. */
function answerWith(status: number, body: string, contentType: string): void {
  stubTab("http://127.0.0.1:4000/");
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => new Response(body, { status, headers: { "content-type": contentType } })),
  );
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("a refused request is not reported as a lost connection", () => {
  it("says a save was too large when the daemon answers 413 in plain text", async () => {
    answerWith(413, "length limit exceeded", "text/plain");
    const result = await saveFile("big.npk", "x", "");
    expect(result).toHaveProperty("error");
    const why = (result as { error: string }).error;
    expect(why).toContain("413");
    expect(why).not.toMatch(/connection/i);
  });

  it("says the same for Format", async () => {
    answerWith(413, "length limit exceeded", "text/plain");
    const result = await formatCode("x");
    const why = (result as { error: string }).error;
    expect(why).toContain("413");
    expect(why).not.toMatch(/unreachable|connection/i);
  });

  it("still shows the daemon's own error", async () => {
    answerWith(409, JSON.stringify({ error: "File changed on disk." }), "application/json");
    expect(await saveFile("a.npk", "x", "")).toEqual({ error: "File changed on disk." });
  });

  it("still reports a lost connection as one", async () => {
    stubTab("http://127.0.0.1:4000/");
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => {
        throw new TypeError("fetch failed");
      }),
    );
    const result = await saveFile("a.npk", "x", "");
    expect((result as { error: string }).error).toMatch(/connection/i);
  });
});

describe("the workbench token comes from the address, not the page", () => {
  it("keeps the token for the tab, clears it from the address, and sends it", async () => {
    const tab = stubTab("http://127.0.0.1:4000/?x=1#token=abc123");
    adoptUiToken();
    expect(tab.stored.get("nitpick-ui-token")).toBe("abc123");
    expect(tab.replaced).toEqual(["/?x=1"]);
    const fetch = vi.fn(
      async (_path: string, _init?: RequestInit) => new Response("{}", { status: 200 }),
    );
    vi.stubGlobal("fetch", fetch);
    await saveFile("a.npk", "x", "");
    const init = fetch.mock.calls[0]?.[1];
    expect(new Headers(init?.headers).get("x-nitpick-ui-token")).toBe("abc123");
  });

  it("keeps the stored token when the address has none, as after a reload", () => {
    const tab = stubTab("http://127.0.0.1:4000/");
    tab.stored.set("nitpick-ui-token", "kept");
    adoptUiToken();
    expect(tab.stored.get("nitpick-ui-token")).toBe("kept");
    expect(tab.replaced).toEqual([]);
  });

  it("takes a new token over the stored one, as after a restart", () => {
    const tab = stubTab("http://127.0.0.1:4000/#token=new&pane=z3");
    tab.stored.set("nitpick-ui-token", "old");
    adoptUiToken();
    expect(tab.stored.get("nitpick-ui-token")).toBe("new");
    expect(tab.replaced).toEqual(["/#pane=z3"]);
  });
});

describe("a subsumption check that has no answer", () => {
  it("passes on the reason the daemon gives", async () => {
    const why = "cannot decide whether a is subsumed by b: a clause could not be evaluated";
    answerWith(400, JSON.stringify({ error: why }), "application/json");
    expect(await evalLimitSamples("x", { subRule: "a", superRule: "b" })).toEqual({ error: why });
  });

  it("says so when the daemon cannot be reached", async () => {
    stubTab("http://127.0.0.1:4000/");
    vi.stubGlobal("fetch", vi.fn(async () => Promise.reject(new TypeError("fetch failed"))));
    expect(await evalLimitSamples("x", {})).toHaveProperty("error");
  });
});

describe("local models", () => {
  it("tells an Ollama with no models from no Ollama", async () => {
    const answer = (body: object) => answerWith(200, JSON.stringify(body), "application/json");
    answer({ models: [], reachable: true });
    expect(await fetchOllamaModels()).toEqual([]);
    answer({ models: [], reachable: false, detail: "Ollama unreachable: refused" });
    expect(await fetchOllamaModels()).toBeNull();
  });
});
