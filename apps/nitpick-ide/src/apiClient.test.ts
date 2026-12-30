import { afterEach, describe, expect, it, vi } from "vitest";
import {
  adoptUiToken,
  analyzeCode,
  attachTerminalSession,
  createFolder,
  createTerminalSession,
  deletePath,
  deleteTerminalSession,
  dropDraft,
  evalLimitSamples,
  fetchChat,
  fetchDrafts,
  fetchFileResult,
  fetchFiles,
  fetchGitDiff,
  fetchGitStatus,
  fetchOllamaModels,
  formatCode,
  gitCommit,
  gitPull,
  gitPush,
  gitStage,
  gitSwitchBranch,
  gitUnstage,
  keepDraft,
  listTerminalSessions,
  renamePath,
  saveFile,
  terminalWsUrl,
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

describe("an analysis that nobody waits for any more", () => {
  const program = { relPath: "a.npk", content: "", line: 1, moduleDrafts: {} };

  it("ends the compiler, but not an answer that is on its way", async () => {
    stubTab("http://127.0.0.1:4000/");
    let answer!: (res: Response) => void;
    let asked!: AbortSignal;
    vi.stubGlobal(
      "fetch",
      (_: string, { signal }: { signal: AbortSignal }) =>
        new Promise<Response>((resolve, reject) => {
          [asked, answer] = [signal, resolve];
          signal.addEventListener("abort", () => reject(signal.reason));
        }),
    );
    const early = new AbortController();
    const first = analyzeCode(program, true, 1, early.signal);
    early.abort();
    expect(asked.aborted).toBe(true);
    expect(await first).toHaveProperty("error");
    // It may name a proof job that has begun, which has to be stopped then.
    const late = new AbortController();
    const second = analyzeCode(program, true, 1, late.signal);
    let body!: ReadableStreamDefaultController<Uint8Array>;
    answer(new Response(new ReadableStream({ start: (stream) => void (body = stream) })));
    await new Promise((resolve) => setTimeout(resolve, 0));
    late.abort();
    expect(asked.aborted).toBe(false);
    body.enqueue(new TextEncoder().encode('{"proofJobId":"7"}'));
    body.close();
    expect(await second).toEqual({ proofJobId: "7" });
  });
});

describe("files that other programs change", () => {
  it("passes on what is on disk when a save is refused for it", async () => {
    const refused = { error: "a.npk changed on disk.", onDisk: "beef" };
    answerWith(409, JSON.stringify(refused), "application/json");
    expect(await saveFile("a.npk", "x", "")).toEqual(refused);
  });

  it("asks what became of the watched files", async () => {
    const list = { workspaceRoot: "/w", files: ["a.npk"], onDisk: { "a.npk": null } };
    answerWith(200, JSON.stringify(list), "application/json");
    expect(await fetchFiles(["a.npk"])).toEqual(list);
    const init = vi.mocked(fetch).mock.calls[0]?.[1];
    expect(init?.body).toBe('{"watch":["a.npk"]}');
  });

  it("tells a daemon with another key from none", async () => {
    answerWith(401, "", "text/plain");
    expect(await fetchFiles()).toBe("refused");
    answerWith(500, "", "text/plain");
    expect(await fetchFiles()).toBe("unreachable");
    vi.stubGlobal("fetch", vi.fn(async () => Promise.reject(new TypeError("fetch failed"))));
    expect(await fetchFiles()).toBe("unreachable");
  });
});

describe("the project a page is of", () => {
  it("goes with every request, so that a daemon of another one refuses it", async () => {
    vi.resetModules();
    const client = await import("./apiClient.js");
    stubTab("http://127.0.0.1:4000/");
    const sent: (string | null)[] = [];
    let answer: { status: number; body: unknown } = {
      status: 200,
      body: { workspace: "aaaa0001", workspaceRoot: "/p/one", files: [] },
    };
    vi.stubGlobal(
      "fetch",
      vi.fn(async (_url: string, init: RequestInit) => {
        sent.push(new Headers(init.headers).get("x-nitpick-workspace"));
        return new Response(JSON.stringify(answer.body), { status: answer.status });
      }),
    );
    expect(await client.fetchFiles()).toHaveProperty("workspaceRoot", "/p/one");
    await client.fetchFile("a.npk");
    answer = {
      status: 412,
      body: { error: "This page is of another project.", workspaceRoot: "/p/two" },
    };
    expect(await client.fetchFiles()).toEqual({ otherProject: "/p/two" });
    expect(await client.saveFile("a.npk", "x", "")).toEqual({
      error: "This page is of another project.",
    });
    // What it is of does not change by asking again.
    answer = { status: 200, body: { workspace: "bbbb0002", workspaceRoot: "/p/two", files: [] } };
    await client.fetchFiles();
    await client.fetchFiles();
    expect(sent).toEqual([null, ...Array(5).fill("aaaa0001")]);
  });
});

describe("the workbench token comes from the address, not the page", () => {
  it("keeps the token for the tab, clears it from the address, and sends it", async () => {
    const tab = stubTab("http://127.0.0.1:4000/?x=1#token=abc123");
    expect(adoptUiToken()).toBe(true);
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
    expect(adoptUiToken()).toBe(false);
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

describe("unsaved texts", () => {
  const draft = { relPath: "src/a b.npk", baseSha256: "1", content: "text" };
  const json = "application/json";
  const asked = () => vi.mocked(fetch).mock.calls[0]!;

  it("are stored in place of the one the page knows", async () => {
    answerWith(200, '{"sha256":"3"}', json);
    expect(await keepDraft(draft, "2")).toEqual({ sha256: "3" });
    const [path, init] = asked();
    expect(path).toBe("/api/workbench/drafts");
    expect(JSON.parse(String(init?.body))).toEqual({ ...draft, known: "2" });
    // Another window has one.
    answerWith(409, '{"error":"another window","stored":"4"}', json);
    expect(await keepDraft(draft, "2")).toHaveProperty("stored", "4");
    answerWith(500, '{"error":"the disk is full"}', json);
    expect(await keepDraft(draft, "2")).toEqual({ error: "the disk is full" });
  });

  it("are dropped by name and hash", async () => {
    stubTab("http://127.0.0.1:4000/");
    vi.stubGlobal("fetch", vi.fn(async () => new Response(null, { status: 204 })));
    expect(await dropDraft({ relPath: draft.relPath, sha256: "3" })).toEqual({ sha256: "" });
    const [path, init] = asked();
    expect(path).toBe("/api/workbench/drafts?relPath=src%2Fa+b.npk&sha256=3");
    expect(init?.method).toBe("DELETE");
  });

  it("reach nitpickd when the page closes, if they are not too long for that", async () => {
    for (const [length, outlives] of [[100, true], [100_000, false]] as const) {
      answerWith(200, '{"sha256":"3"}', json);
      await keepDraft({ ...draft, content: "x".repeat(length) }, "");
      expect(asked()[1]?.keepalive, `${length}`).toBe(outlives);
    }
  });

  it("wait for the daemon they are for", async () => {
    // Started again with another key, or one of another project.
    for (const status of [401, 412]) {
      answerWith(status, "{}", json);
      expect(await keepDraft(draft, "")).toBe("unreachable");
    }
    answerWith(500, '{"error":"no such folder"}', json);
    expect(await fetchDrafts()).toEqual({ error: "no such folder" });
    answerWith(200, '{"drafts":[]}', json);
    expect(await fetchDrafts()).toEqual([]);
    vi.stubGlobal("fetch", vi.fn(async () => Promise.reject(new TypeError("fetch failed"))));
    expect(await fetchDrafts()).toBe("unreachable");
    expect(await dropDraft({ relPath: "a.npk", sha256: "1" })).toBe("unreachable");
  });
});

describe("the chat", () => {
  const chat = { threadId: "a b", revision: "7-ff", threads: [], messages: [], proposals: [] };
  const asked = () => vi.mocked(fetch).mock.calls[0]?.[0];

  it("is not sent again while it is what the page shows", async () => {
    const same = { threadId: "a b", revision: "7-ff", unchanged: true };
    answerWith(200, JSON.stringify(same), "application/json");
    expect(await fetchChat("a b", chat)).toBe("unchanged");
    expect(asked()).toBe("/api/workbench/chat?threadId=a+b&revision=7-ff");
  });

  it("is sent whole for a thread that is not shown yet", async () => {
    answerWith(200, JSON.stringify(chat), "application/json");
    expect(await fetchChat("a b", { ...chat, threadId: "other" })).toEqual(chat);
    expect(asked()).toBe("/api/workbench/chat?threadId=a+b");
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

describe("filesystem explorer routes", () => {
  it("creates folders, renames with draft payload, deletes, and surfaces binary read errors", async () => {
    answerWith(200, '{"ok":true,"relPath":"src/sub"}', "application/json");
    expect(await createFolder("src/sub")).toEqual({ ok: true, relPath: "src/sub" });
    expect(vi.mocked(fetch).mock.calls[0]?.[0]).toBe("/api/workbench/fs/mkdir");

    answerWith(
      200,
      JSON.stringify({
        ok: true,
        fromRelPath: "src/a.npk",
        toRelPath: "src/b.npk",
        isDir: false,
        moved: [{ from: "src/a.npk", to: "src/b.npk" }],
        updatedFiles: ["src/main.npk"],
        notUpdated: [],
        draftEdits: {},
      }),
      "application/json",
    );
    const moved = await renamePath({
      fromRelPath: "src/a.npk",
      toRelPath: "src/b.npk",
      updateRefs: true,
      moduleDrafts: { "src/a.npk": "mod:a;\n" },
      manifestDrafts: { "nitpick.toml": "[build]\n" },
    });
    expect(moved).toMatchObject({ ok: true, updatedFiles: ["src/main.npk"] });
    const [url, init] = vi.mocked(fetch).mock.calls[0]!;
    expect(url).toBe("/api/workbench/fs/rename");
    expect(JSON.parse(String(init?.body))).toEqual({
      fromRelPath: "src/a.npk",
      toRelPath: "src/b.npk",
      updateRefs: true,
      moduleDrafts: { "src/a.npk": "mod:a;\n" },
      manifestDrafts: { "nitpick.toml": "[build]\n" },
    });

    answerWith(409, '{"error":"Folder src/sub is not empty"}', "application/json");
    expect(await deletePath("src/sub", false)).toEqual({
      error: "Folder src/sub is not empty",
    });

    answerWith(
      400,
      '{"error":"blob.bin is binary (not UTF-8 text) and cannot be opened in the editor"}',
      "application/json",
    );
    expect(await fetchFileResult("blob.bin")).toEqual({
      error: "blob.bin is binary (not UTF-8 text) and cannot be opened in the editor",
    });
  });
});

describe("terminal routes", () => {
  it("lists, creates, attaches, deletes sessions and builds WebSocket URLs", async () => {
    const info = {
      sessionId: "abc123",
      shell: "/bin/bash",
      cwd: "/ws",
      cols: 100,
      rows: 30,
      exited: false,
      exitCode: null,
    };
    answerWith(200, JSON.stringify({ sessions: [info] }), "application/json");
    expect(await listTerminalSessions()).toEqual([info]);

    answerWith(200, JSON.stringify({ ...info, ticket: "tok99" }), "application/json");
    expect(await createTerminalSession(100, 30)).toEqual({ ...info, ticket: "tok99" });
    const [url, init] = vi.mocked(fetch).mock.calls[0]!;
    expect(url).toBe("/api/workbench/terminal/sessions");
    expect(JSON.parse(String(init?.body))).toEqual({ cols: 100, rows: 30 });

    answerWith(200, JSON.stringify({ ...info, ticket: "tok100" }), "application/json");
    expect(await attachTerminalSession("abc123")).toEqual({ ...info, ticket: "tok100" });

    stubTab("http://127.0.0.1:4317/");
    vi.stubGlobal("location", { protocol: "http:", host: "127.0.0.1:4317" });
    expect(terminalWsUrl("abc123", "tok100")).toBe(
      "ws://127.0.0.1:4317/api/workbench/terminal/ws/abc123?ticket=tok100",
    );

    vi.stubGlobal("fetch", vi.fn(async () => new Response(null, { status: 204 })));
    expect(await deleteTerminalSession("abc123")).toBe(true);
    expect(vi.mocked(fetch).mock.calls[0]?.[1]?.keepalive).toBe(true);
  });
});

describe("git routes", () => {
  it("calls status, diff, stage, unstage, commit, branch switch, pull, and push", async () => {
    const emptyStatus = {
      available: true,
      isRepo: true,
      repoRoot: "/repo",
      branch: "main",
      headOid: "abc1234",
      detached: false,
      unborn: false,
      upstream: "origin/main",
      ahead: 0,
      behind: 0,
      hasRemote: true,
      staged: [],
      unstaged: [],
      untracked: [],
      conflicts: [],
      stagedOutside: [],
      merging: false,
      branches: [],
    };
    answerWith(200, JSON.stringify(emptyStatus), "application/json");
    expect(await fetchGitStatus()).toEqual(emptyStatus);

    answerWith(
      200,
      JSON.stringify({
        relPath: "src/a.npk",
        staged: false,
        originalLabel: "Index (staged)",
        modifiedLabel: "Working tree",
        original: "mod:a;\n",
        modified: "mod:a;\n// hi\n",
        binary: false,
        truncated: false,
      }),
      "application/json",
    );
    const diff = await fetchGitDiff("src/a.npk", false);
    expect(diff).toMatchObject({ relPath: "src/a.npk", binary: false });
    expect(vi.mocked(fetch).mock.calls[0]?.[0]).toBe(
      "/api/workbench/git/diff?relPath=src%2Fa.npk&staged=false",
    );

    answerWith(200, JSON.stringify({ ok: true, status: emptyStatus }), "application/json");
    expect(await gitStage({ relPaths: ["src/a.npk"] })).toEqual({ ok: true, status: emptyStatus });
    expect(await gitUnstage({ all: true })).toEqual({ ok: true, status: emptyStatus });

    answerWith(
      200,
      JSON.stringify({ ok: true, oid: "def5678", summary: "ok", status: emptyStatus }),
      "application/json",
    );
    expect(await gitCommit("Fix bug")).toMatchObject({ ok: true, oid: "def5678" });

    answerWith(
      200,
      JSON.stringify({ ok: true, branch: "dev", status: emptyStatus }),
      "application/json",
    );
    expect(await gitSwitchBranch("dev", true)).toMatchObject({ ok: true, branch: "dev" });

    answerWith(
      200,
      JSON.stringify({ ok: true, output: "Already up to date.", status: emptyStatus }),
      "application/json",
    );
    expect(await gitPull()).toMatchObject({ ok: true, output: "Already up to date." });
    expect(await gitPush()).toMatchObject({ ok: true });
  });
});
