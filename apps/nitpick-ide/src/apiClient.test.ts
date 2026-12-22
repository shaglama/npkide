import { afterEach, describe, expect, it, vi } from "vitest";
import { formatCode, saveFile } from "./apiClient.js";

/** Answer every fetch with this status and body text. */
function answerWith(status: number, body: string, contentType: string): void {
  vi.stubGlobal("document", { querySelector: () => null });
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
    vi.stubGlobal("document", { querySelector: () => null });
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
