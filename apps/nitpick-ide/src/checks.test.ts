import type {
  BorrowRangesResponse,
  CompilerDiagnostic,
  ProofObligationRow,
  ProofProgress,
} from "@nitpick/protocol";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AnalyzePayload } from "./apiClient.js";
import { Checks, verdict, type Daemon, type Known, type Program } from "./checks.js";
import type { Rules } from "./schedule.js";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms + 5);

const borrowsOf = (fnName: string): BorrowRangesResponse => ({
  fnName,
  claims: [],
  bindings: [],
  escapeViolations: [],
  wildUnpairedAllocLines: [],
  wildxViolations: [],
});

const problem = (code: string, severity: CompilerDiagnostic["severity"] = "error") => ({
  code,
  severity,
  message: code,
  relPath: "main.npk",
  range: { startLine: 3, startCol: 5, endLine: 3, endCol: 9 },
});

const row = (id: string, state: ProofObligationRow["state"]): ProofObligationRow => ({
  id,
  symbol: "@main",
  kind: "bounds",
  state,
  tier: 1,
  smtSha256: "a",
  relPath: "main.npk",
  line: 1,
  rlimitUsed: null,
  wallMs: null,
  candidateCounterexample: null,
});

const summaryOf = (rows: readonly ProofObligationRow[]) => ({
  total: rows.length,
  discharged: rows.filter(({ state }) => state === "discharged").length,
  open: rows.filter(({ state }) => state === "open").length,
  budget: 0,
});

function analysis(news: Partial<AnalyzePayload> = {}): AnalyzePayload {
  return {
    cleanExit: !news.diagnostics?.length,
    armEdits: [],
    diagnostics: [],
    quickfixes: [],
    borrows: borrowsOf("main"),
    functions: [{ name: "main", startLine: 1, endLine: 3 }],
    files: ["lib.npk", "main.npk"],
    ...news,
  };
}

/** The answer to a verification that has these rows to solve. */
function proving(job: string, ...rows: ProofObligationRow[]): AnalyzePayload {
  return analysis({
    proofJobId: job,
    proofStatus: { obligations: rows, elisionSummary: summaryOf(rows) },
  });
}

interface Request {
  readonly program: Program;
  readonly verify: boolean;
  readonly tier: number;
  readonly signal: AbortSignal;
  readonly answer: (answer: AnalyzePayload | { error: string }) => Promise<void>;
}

/** The checks of a page, a daemon that answers when it is told to, and a
 *  person that is told things. */
function setup(rules: Partial<Rules> | null = {}) {
  const page = { front: "main.npk" as string | null, text: "text 1", line: 2 };
  const asked: Request[] = [];
  const log: string[] = [];
  const progress = new Map<string, ProofProgress | { error: string }>();
  const borrows: { fn: string; answer: () => Promise<void> }[] = [];
  const daemon: Daemon = {
    analyze: (program, verify, tier, signal) =>
      new Promise((resolve) => {
        const answer = async (value: AnalyzePayload | { error: string }) => {
          resolve(value);
          await pass(0);
        };
        asked.push({ program, verify, tier, signal, answer });
      }),
    progress: async (job) =>
      progress.get(job) ?? { revision: 0, changed: [], elisionSummary: summaryOf([]) },
    cancel: async (job) => {
      log.push(`cancel ${job}`);
      return true;
    },
    borrows: (_, fn) =>
      new Promise((resolve) => {
        const answer = async () => {
          resolve({ borrows: borrowsOf(fn), functions: [] });
          await pass(0);
        };
        borrows.push({ fn, answer });
      }),
  };
  const checks = new Checks(
    () => page.front,
    (relPath = page.front ?? "") =>
      relPath ? { relPath, content: page.text, line: page.line, moduleDrafts: {} } : null,
    daemon,
    { say: (message) => log.push(message), answer: (what) => log.push(`show ${what}`) },
  );
  let drawn = 0;
  checks.subscribe(() => ++drawn);
  if (rules) checks.adopt({ pause: 300, verify: "manual", ...rules });
  return {
    page,
    checks,
    progress,
    borrows,
    known: () => checks.get(),
    /** The request that was made since the last question. */
    next: () => {
      expect(asked).toHaveLength(1);
      return asked.pop()!;
    },
    quiet: () => expect(asked).toEqual([]),
    news: () => log.splice(0),
    drawn: () => {
      const now = drawn;
      drawn = 0;
      return now;
    },
    /** Someone types: a letter in the first line. */
    type: () => {
      page.text += "x";
      const at = { startLineNumber: 1, endLineNumber: 1, startColumn: 1, endColumn: 1 };
      checks.changed(page.front ?? "", [{ range: at, text: "x\n" }]);
    },
  };
}

/** A page with a program that was checked. */
async function checked(rules: Partial<Rules> | null = {}, result = analysis()) {
  const all = setup(rules);
  all.checks.opened();
  if (!rules) all.checks.ask("check");
  await pass(0);
  await all.next().answer(result);
  all.news();
  all.drawn();
  return all;
}

describe("a check that comes by itself", () => {
  it("shows what it found, and says nothing", async () => {
    const { page, checks, known, next, news } = setup();
    checks.opened();
    expect(known()).toMatchObject({ result: null, stale: true, doing: null });
    await pass(0);
    expect(known()).toMatchObject({ doing: "check", awaited: false });
    const request = next();
    expect(request.program).toMatchObject({ relPath: "main.npk", content: page.text, line: 2 });
    expect(request.verify).toBe(false);
    const found = analysis({ diagnostics: [problem("E1")] });
    await request.answer(found);
    expect(known()).toMatchObject({ path: "main.npk", stale: false, doing: null, failed: null });
    expect(known().result).toBe(found);
    expect(news()).toEqual([]);
  });

  it("leaves what is known in sight until there is something newer", async () => {
    const { checks, known, next, type, drawn, news } = await checked({}, analysis({ diagnostics: [problem("E1")] }));
    const { result } = known();
    type();
    expect(known()).toMatchObject({ stale: true, doing: null });
    expect(known().result).toBe(result);
    // The page is not drawn again for every letter.
    expect(drawn()).toBe(1);
    type();
    type();
    expect(drawn()).toBe(0);
    // Where the text went meanwhile that the compiler spoke of.
    expect(checks.now("main.npk", 3, 5)).toEqual({ line: 6, column: 5 });
    expect(checks.now("lib.npk", 3, 5)).toEqual({ line: 3, column: 5 });
    await pass(300);
    const request = next();
    expect(known()).toMatchObject({ stale: true, doing: "check" });
    type();
    expect(request.signal.aborted).toBe(true);
    expect(known()).toMatchObject({ stale: true, doing: null });
    await request.answer(analysis());
    expect(known().result).toBe(result);
    await pass(300);
    const newer = analysis();
    await next().answer(newer);
    expect(known().result).toBe(newer);
    expect(known().stale).toBe(false);
    expect(checks.now("main.npk", 3, 5)).toEqual({ line: 3, column: 5 });
    expect(news()).toEqual([]);
  });

  it("is told of when it failed, and is made again when nitpickd is back", async () => {
    const { checks, known, next, type, quiet, news } = await checked();
    type();
    await pass(300);
    await next().answer({ error: "no answer" });
    expect(known()).toMatchObject({ result: null, stale: false, doing: null, failed: "no answer" });
    await pass(60_000);
    quiet();
    checks.back();
    await pass(0);
    expect(known()).toMatchObject({ doing: "check", failed: null });
    await next().answer(analysis());
    expect(known().result).not.toBeNull();
    checks.back();
    await pass(1_000);
    quiet();
    expect(news()).toEqual([]);
  });

  it("does not come where the settings do not want it", async () => {
    const { checks, known, type, quiet } = await checked(null);
    expect(known().result).not.toBeNull();
    type();
    expect(known()).toMatchObject({ result: null, stale: false, doing: null });
    checks.opened();
    checks.saved("main.npk", "1");
    await pass(60_000);
    quiet();
    // Nor when they are changed while one is on its way.
    const other = await checked();
    other.type();
    other.checks.adopt({ pause: 0, verify: "manual" });
    expect(other.known()).toMatchObject({ result: null, stale: false });
    await pass(60_000);
    other.quiet();
  });

  it("is of the file in front, but for a jump within the program", async () => {
    const { page, checks, known, next, quiet } = await checked();
    const { result } = known();
    page.front = "lib.npk";
    checks.opened(true);
    expect(known().result).toBe(result);
    expect(known().path).toBe("main.npk");
    // To a file that is no program.
    page.front = null;
    checks.opened(true);
    expect(known().result).toBe(result);
    await pass(60_000);
    quiet();
    page.front = "other.npk";
    checks.opened(true);
    expect(known()).toMatchObject({ result: null, stale: true });
    await pass(0);
    expect(next().program.relPath).toBe("other.npk");
    page.front = null;
    checks.opened();
    expect(known()).toMatchObject({ result: null, stale: false });
    // Where nothing is checked by itself, it stays after every jump.
    const manual = await checked(null);
    manual.page.front = "other.npk";
    manual.checks.opened(true);
    expect(manual.known().result).not.toBeNull();
    manual.checks.opened();
    expect(manual.known().result).toBeNull();
  });
});

describe("proofs that come by themselves", () => {
  it("are added to what is known of the text", async () => {
    const { checks, known, next, progress, borrows, news } = await checked({ verify: "on_save" });
    checks.saved("other.npk", "1");
    await pass(0);
    expect(known().doing).toBeNull();
    checks.saved("main.npk", "1");
    await pass(0);
    expect(known()).toMatchObject({ doing: "verify", awaited: false });
    const { result } = known();
    expect(result).not.toBeNull();
    // A function that is chosen meanwhile stays.
    void checks.showBorrows("helper");
    await borrows.pop()!.answer();
    const request = next();
    expect(request).toMatchObject({ verify: true, tier: 1 });
    await request.answer(proving("job-1", row("a", "queued"), row("b", "queued")));
    expect(known()).toMatchObject({ doing: "verify" });
    expect(known().result?.borrows?.fnName).toBe("helper");
    expect(known().result?.proofStatus?.obligations).toHaveLength(2);
    progress.set("job-1", {
      revision: 1,
      changed: [row("a", "discharged")],
      elisionSummary: { total: 2, discharged: 1, open: 0, budget: 0 },
    });
    await pass(250);
    expect(known().result?.proofStatus?.obligations.map(({ state }) => state)).toEqual([
      "discharged",
      "queued",
    ]);
    expect(known().result?.proofStatus?.elisionSummary.discharged).toBe(1);
    progress.set("job-1", {
      revision: 2,
      changed: [row("b", "open")],
      elisionSummary: { total: 2, discharged: 1, open: 1, budget: 0 },
    });
    await pass(250);
    expect(known()).toMatchObject({ doing: null, unproven: null });
    expect(news()).toEqual([]);
  });

  it("end when the text is another one", async () => {
    const { checks, known, next, type, news } = await checked({ verify: "on_save" });
    checks.saved("main.npk", "1");
    await pass(0);
    // While it is being compiled, the answer brings a job that nobody wants.
    const early = next();
    type();
    expect(early.signal.aborted).toBe(true);
    expect(news()).toEqual([]);
    await early.answer(proving("job-1", row("a", "queued")));
    expect(news()).toEqual(["cancel job-1"]);
    checks.saved("main.npk", "2");
    await pass(0);
    await next().answer(analysis());
    await pass(0);
    await next().answer(proving("job-2", row("a", "queued")));
    expect(known().result?.proofStatus).not.toBeNull();
    type();
    expect(news()).toEqual(["cancel job-2"]);
    expect(known().result).toMatchObject({ proofStatus: null, proofJobId: null });
    expect(known()).toMatchObject({ stale: true, doing: null });
  });

  it("leave the rest alone when they fail", async () => {
    const { checks, known, next, progress, quiet, news } = await checked({ verify: "on_save" });
    for (const answer of [{ error: "gone" }, analysis({ cleanExit: false, analysisError: "gone" })]) {
      checks.saved("main.npk", "1");
      await pass(0);
      const { result } = known();
      await next().answer(answer);
      expect(known()).toMatchObject({ doing: null, failed: null, unproven: "gone" });
      expect(known().result).toBe(result);
      await pass(60_000);
      quiet();
      checks.back();
      await pass(0);
      const again = next();
      expect(again.verify).toBe(true);
      expect(known().unproven).toBeNull();
      await again.answer(proving("job", row("a", "queued")));
      progress.set("job", { error: "the solver is gone" });
      await pass(250);
      expect(known()).toMatchObject({ doing: null, unproven: "the solver is gone" });
      expect(known().result?.proofStatus).toBeNull();
      expect(news()).toEqual(["cancel job"]);
      // Another text, to begin from the start.
      checks.changed("main.npk", []);
      await pass(300);
      await next().answer(analysis());
    }
  });

  it("show what else is new when the program does not compile any more", async () => {
    const { checks, known, next } = await checked({ verify: "on_save" });
    checks.saved("main.npk", "1");
    await pass(0);
    const broken = analysis({ diagnostics: [problem("E1")] });
    await next().answer(broken);
    expect(known().result).toBe(broken);
    expect(known()).toMatchObject({ doing: null, unproven: null });
  });
});

describe("a person who asks", () => {
  it("is told what comes of it", async () => {
    const { checks, known, next, progress, news } = await checked();
    checks.ask("check");
    expect(known()).toMatchObject({ doing: "check", awaited: true });
    expect(news()).toEqual(["Analyzing…"]);
    // Once is enough.
    checks.ask("check");
    checks.ask("verify");
    await next().answer(analysis({ diagnostics: [problem("E1")] }));
    expect(known()).toMatchObject({ doing: null, awaited: false });
    expect(news()).toEqual(["npkc failed · 1 diagnostics", "show check"]);
    checks.ask("verify", 2);
    expect(news()).toEqual(["Checking proof obligations…"]);
    const request = next();
    expect(request).toMatchObject({ verify: true, tier: 2 });
    const answer = proving("job", row("a", "queued"));
    await request.answer(answer);
    expect(known().result).toBe(answer);
    expect(known()).toMatchObject({ doing: "verify", awaited: false });
    expect(news()).toEqual([
      "npkc OK · 0 diagnostics",
      "show verify",
      "Verifying with Z3 · tier 2…",
    ]);
    progress.set("job", {
      revision: 1,
      changed: [row("a", "discharged")],
      elisionSummary: { total: 1, discharged: 1, open: 0, budget: 0 },
    });
    await pass(250);
    expect(news()).toEqual(["Z3 tier 2 · 1/1 discharged · 0 open"]);
    checks.ask("check");
    await next().answer({ error: "no answer" });
    expect(news()).toEqual(["Analyzing…", "no answer"]);
    expect(known()).toMatchObject({ result: null, failed: "no answer", awaited: false });
  });

  it("gets the answer to what is under way already", async () => {
    const { checks, known, next, quiet, news } = await checked({ verify: "on_save" });
    checks.saved("main.npk", "1");
    await pass(0);
    const request = next();
    checks.ask("verify");
    quiet();
    expect(known().awaited).toBe(true);
    expect(news()).toEqual(["Checking proof obligations…"]);
    await request.answer(proving("job", row("a", "queued")));
    expect(known().awaited).toBe(false);
    expect(news()).toEqual([
      "npkc OK · 0 diagnostics",
      "show verify",
      "Verifying with Z3 · tier 1…",
    ]);
    // Also when it is only being solved yet. The other tier is other work.
    checks.changed("main.npk", []);
    checks.saved("main.npk", "2");
    await pass(0);
    await next().answer(analysis());
    await pass(0);
    await next().answer(proving("job-2", row("a", "queued")));
    expect(news()).toEqual(["cancel job"]);
    checks.ask("verify");
    quiet();
    expect(news()).toEqual(["show verify"]);
    await pass(250);
    expect(new Set(news())).toEqual(new Set(["Verifying with Z3 · tier 1…"]));
    checks.ask("verify", 2);
    expect(news()).toEqual(["cancel job-2", "Checking proof obligations…"]);
    expect(next().tier).toBe(2);
  });

  it("can stop the proofs", async () => {
    const { checks, known, next, type, quiet, news } = await checked({ verify: "on_save" });
    void checks.cancel();
    checks.ask("verify");
    await next().answer(proving("job", row("a", "queued")));
    news();
    void checks.cancel();
    await pass(0);
    expect(news()).toEqual(["cancel job", "Verification cancelled"]);
    expect(known()).toMatchObject({ doing: null, unproven: null });
    expect(known().result).toMatchObject({ proofStatus: null, proofJobId: null });
    checks.saved("main.npk", "1");
    await pass(60_000);
    quiet();
    // Nothing is said of it when there are other things to say.
    checks.ask("verify");
    await next().answer(proving("job", row("a", "queued")));
    news();
    void checks.cancel();
    type();
    await pass(0);
    expect(news()).toEqual(["cancel job"]);
  });

  it("is not told of what they did not wait for", async () => {
    const { checks, next, type, news } = await checked();
    checks.ask("check");
    const request = next();
    type();
    news();
    await request.answer(analysis());
    await pass(300);
    await next().answer(analysis());
    expect(news()).toEqual([]);
  });

  it("asks in vain without a program", async () => {
    const { page, checks, known, quiet, news } = await checked();
    page.front = null;
    checks.opened();
    checks.ask("check");
    await pass(0);
    quiet();
    expect(news()).toEqual([]);
    expect(known().doing).toBeNull();
  });
});

describe("the borrows of another function", () => {
  it("are those of the text that was checked", async () => {
    const { checks, known, borrows, type, next } = await checked();
    void checks.showBorrows("one");
    void checks.showBorrows("two");
    const [one, two] = borrows.splice(0);
    await two!.answer();
    expect(known().result?.borrows?.fnName).toBe("two");
    await one!.answer();
    expect(known().result?.borrows?.fnName).toBe("two");
    // The text changes before the answer is there.
    void checks.showBorrows("three");
    type();
    await borrows.pop()!.answer();
    expect(known().result?.borrows?.fnName).toBe("two");
    void checks.showBorrows("four");
    expect(borrows).toEqual([]);
    checks.changed("main.npk", []);
    await pass(300);
    void next().answer(analysis());
    await pass(0);
    void checks.showBorrows("five");
    const late = borrows.pop()!;
    type();
    await pass(300);
    await next().answer(analysis());
    await late.answer();
    expect(known().result?.borrows?.fnName).toBe("main");
  });
});

describe("the borrows at the cursor", () => {
  const functions = [
    { name: "main", startLine: 1, endLine: 3 },
    { name: "helper", startLine: 5, endLine: 9 },
  ];

  it("follow it into another function, where it stays for a moment", async () => {
    const { page, checks, known, borrows, type } = await checked({}, analysis({ functions }));
    checks.cursor(6);
    await pass(100);
    // Only on its way through.
    checks.cursor(2);
    await pass(1_000);
    expect(borrows).toEqual([]);
    checks.cursor(4);
    checks.cursor(7);
    await pass(200);
    expect(borrows).toMatchObject([{ fn: "helper" }]);
    await borrows.pop()!.answer();
    expect(known().result?.borrows?.fnName).toBe("helper");
    // Of a text that is gone, the lines are not known.
    type();
    checks.cursor(2);
    await pass(200);
    expect(borrows).toEqual([]);
    // Nor do the lines of one file say anything of another one.
    const other = await checked({}, analysis({ functions }));
    page.front = "lib.npk";
    other.page.front = "lib.npk";
    other.checks.opened(true);
    other.checks.cursor(7);
    await pass(1_000);
    expect(other.borrows).toEqual([]);
  });

  it("follow it to where it went while the compiler was at work", async () => {
    const { page, checks, borrows, next } = await checked();
    checks.ask("check");
    page.line = 7;
    await next().answer(analysis({ functions }));
    await pass(200);
    expect(borrows).toMatchObject([{ fn: "helper" }]);
  });
});

describe("the program's other files", () => {
  it("lead to another check when they change on disk", async () => {
    const { checks, known, next, quiet } = await checked({}, analysis({ files: ["/abs/x.npk", "a.npk", "b.npk", "lib.npk", "main.npk"] }));
    const look = (onDisk: Record<string, string | null>, open: string[] = ["main.npk", "b.npk"]) => {
      const watch = checks.watch(open);
      expect(watch?.paths).toEqual(["a.npk", "b.npk", "lib.npk"].filter((p) => !open.includes(p)));
      watch?.found(onDisk);
    };
    look({ "a.npk": "1", "lib.npk": "1" });
    look({ "a.npk": "1", "lib.npk": "1" });
    expect(known().stale).toBe(false);
    look({ "a.npk": "1", "lib.npk": "2" });
    expect(known().stale).toBe(true);
    await pass(300);
    await next().answer(analysis({ files: ["a.npk", "b.npk", "lib.npk", "main.npk"] }));
    look({ "a.npk": "1", "lib.npk": "2" });
    look({ "a.npk": null, "lib.npk": "2" });
    expect(known().stale).toBe(true);
    await pass(300);
    await next().answer(analysis({ files: ["a.npk", "b.npk", "lib.npk", "main.npk"] }));
    // One that this page saved is no news, whenever the answer comes.
    const asked = checks.watch(["main.npk"]);
    checks.saved("lib.npk", "3");
    asked?.found({ "a.npk": null, "b.npk": "1", "lib.npk": "2" });
    look({ "a.npk": null, "b.npk": "1", "lib.npk": "3" }, ["main.npk"]);
    expect(known().stale).toBe(false);
    await pass(60_000);
    quiet();
    checks.opened();
    expect(checks.watch([])).toBeNull();
  });

  it("do not take an answer from a person who waits for it", async () => {
    const { checks, next, news } = await checked();
    checks.watch(["main.npk"])?.found({ "lib.npk": "1" });
    checks.ask("verify", 2);
    const early = next();
    news();
    checks.watch(["main.npk"])?.found({ "lib.npk": "2" });
    expect(early.signal.aborted).toBe(true);
    expect(news()).toEqual(["Checking proof obligations…"]);
    expect(next()).toMatchObject({ verify: true, tier: 2 });
  });

  it("are not looked at where nothing would follow", async () => {
    const { checks } = await checked(null);
    expect(checks.watch([])).toBeNull();
  });
});

describe("the counter", () => {
  const none: Known = {
    path: "main.npk",
    result: null,
    stale: false,
    doing: null,
    awaited: false,
    failed: null,
    unproven: null,
  };
  const of = (...severities: CompilerDiagnostic["severity"][]) =>
    analysis({ diagnostics: severities.map((severity, i) => problem(`E${i}`, severity)) });

  it("counts what the compiler found", () => {
    const text = (known: Partial<Known>) => verdict({ ...none, ...known }).text;
    expect(text({ result: of() })).toBe("No problems");
    expect(text({ result: of("error") })).toBe("1 error");
    expect(text({ result: of("error", "warning", "error", "hint") })).toBe("2 errors, 1 warning");
    expect(text({ result: of("hint", "info") })).toBe("2 hints");
    expect(verdict({ ...none, result: of("warning", "error") }).worst).toBe("error");
    expect(verdict({ ...none, result: of("warning") }).worst).toBe("warning");
    expect(verdict({ ...none, result: of("hint") }).worst).toBeNull();
    // The last count stays until there is another one.
    expect(text({ result: of("error"), stale: true, doing: "check" })).toBe("1 error");
  });

  it("says when there is nothing to count", () => {
    const { text, title } = verdict(none);
    expect(text).toBe("Not checked");
    expect(title).toContain("Analyze");
    expect(verdict({ ...none, stale: true }).text).toBe("Checking…");
    expect(verdict({ ...none, doing: "verify" }).text).toBe("Checking…");
    expect(verdict({ ...none, failed: "no answer" })).toMatchObject({
      text: "Not checked",
      title: "no answer",
      worst: "warning",
    });
    // Without a compiler, there can still be errors in the text.
    const missing = { cleanExit: false, analysisError: "npkc not found" };
    expect(verdict({ ...none, result: analysis(missing) })).toMatchObject({
      text: "Not checked",
      title: "npkc not found",
    });
    const some = { ...of("error"), ...missing };
    expect(verdict({ ...none, result: some })).toMatchObject({ text: "1 error", title: "npkc not found" });
  });
});
