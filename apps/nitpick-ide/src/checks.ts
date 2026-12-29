import type { BorrowRangesResponse, ProofProgress, ProofStatusResponse } from "@nitpick/protocol";
import type { AnalyzePayload, FunctionLines } from "./apiClient.js";
import { Moves, type Change, type Place } from "./moves.js";
import type { Texts } from "./names.js";
import { mergeProgress } from "./proofUpdate.js";
import { Schedule, type Rules, type Turn, type Work } from "./schedule.js";

/** The text to compile. */
export interface Program extends Texts {
  /** Where the cursor is. The borrows are those of the function around it. */
  readonly line: number;
}

export type Tier = 1 | 2;

/** What nitpickd is asked for. */
export interface Daemon {
  /** Ends early when `signal` says so, but not without the proof job that it
   *  may have begun. */
  analyze(
    program: Program,
    verify: boolean,
    tier: Tier,
    signal: AbortSignal,
  ): Promise<AnalyzePayload | { readonly error: string }>;
  progress(job: string, since: number): Promise<ProofProgress | { readonly error: string }>;
  cancel(job: string): Promise<boolean>;
  borrows(
    program: Program,
    fnName: string,
    result: AnalyzePayload,
  ): Promise<{ borrows: BorrowRangesResponse; functions: readonly FunctionLines[] } | null>;
}

/** The one at the keyboard, who hears only of what they asked for. */
export interface Person {
  say(message: string): void;
  /** It is there to look at. */
  answer(what: Work): void;
}

/** What is known of the program in front. */
export interface Known {
  /** The file that was compiled. */
  readonly path: string;
  readonly result: AnalyzePayload | null;
  /** The text is another one by now, and is checked next. */
  readonly stale: boolean;
  /** What is under way. */
  readonly doing: Work | null;
  /** The person asked for it, and the compiler is not done. */
  readonly awaited: boolean;
  /** Why the program could not be checked. */
  readonly failed: string | null;
  /** Why a program that was checked could not be verified. */
  readonly unproven: string | null;
}

const NOTHING: Known = {
  path: "",
  result: null,
  stale: false,
  doing: null,
  awaited: false,
  failed: null,
  unproven: null,
};

/** How often a proof job is asked for news, in milliseconds. */
const NEWS_MS = 250;

/** How long the cursor stays in a function before its borrows are shown. */
const REST_MS = 200;

/** The result for a text whose proofs are gone, or not there yet. */
function withoutProofs(result: AnalyzePayload | null): AnalyzePayload | null {
  return result?.proofStatus || result?.proofJobId
    ? { ...result, proofStatus: null, proofJobId: null }
    : result;
}

/**
 * Has the program in front checked and verified, when the settings say so and
 * when the person asks, and holds what came of it. Work that comes by itself
 * changes only what there is to see: it says nothing and opens no pane.
 */
export class Checks {
  private known = NOTHING;
  private readonly listeners = new Set<() => void>();
  private readonly schedule: Schedule;
  /** What was typed since the result on hand. */
  private readonly moves = new Moves();
  /** The hash that other files of the program had on disk. */
  private readonly disk = new Map<string, string | null>();
  /** The tier a person asks for, until the work begins. */
  private question: Tier | null = null;
  /** The work under way is for the person. */
  private personal = false;
  private tier: Tier = 1;
  /** The proofs that are being solved. */
  private job: string | null = null;
  /** Goes up with every result. */
  private results = 0;
  private borrowRequests = 0;
  private resting: ReturnType<typeof setTimeout> | undefined;

  /** `front` names the Nitpick file in front. `program` is that one, or
   *  another one that is open, with its text as it is now. */
  constructor(
    private readonly front: () => string | null,
    private readonly program: (path?: string) => Program | null,
    private readonly daemon: Daemon,
    private readonly person: Person,
  ) {
    this.schedule = new Schedule(front, (turn) => this.work(turn));
  }

  readonly get = (): Known => this.known;

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  private set(news: Partial<Known>): void {
    const keys = Object.keys(news) as (keyof Known)[];
    if (keys.every((key) => this.known[key] === news[key])) return;
    this.known = { ...this.known, ...news };
    for (const listener of this.listeners) listener();
  }

  /** The settings, or `null` while there are none. */
  adopt(rules: Rules | null): void {
    this.schedule.adopt(rules);
    if (this.known.stale && !this.known.doing && !this.schedule.follows) this.forget();
  }

  /** Another file is in front, or the settings are different. After a jump
   *  from one place to another the result stays, unless that place is in a
   *  program that will be checked. */
  opened(jumped = false): void {
    const front = this.front();
    const { result } = this.known;
    if (jumped && result) {
      const same = front !== null && result.files?.includes(front);
      if (same || !this.schedule.follows) return;
    }
    this.schedule.opened();
    this.disk.clear();
    this.forget();
    this.set({ stale: this.schedule.follows });
  }

  /** The text of a file changed. */
  changed(path: string, changes: readonly Change[]): void {
    this.schedule.changed();
    if (!this.schedule.follows) return this.forget();
    this.personal = false;
    const result = withoutProofs(this.known.result);
    if (result) this.moves.record(path, changes);
    this.set({ ...NOTHING, path: this.known.path, result, stale: true });
  }

  /** The text of a file, as it is now, was saved. */
  saved(path: string, sha256: string): void {
    this.disk.set(path, sha256);
    if (path === this.front() || this.known.result?.files?.includes(path)) this.schedule.wasSaved();
  }

  /** nitpickd answers again. */
  back(): void {
    if (this.known.failed) this.schedule.retry("check");
    else if (this.known.unproven) this.schedule.retry("verify");
  }

  /** The person asks. */
  ask(what: Work, tier: Tier = 1): void {
    if (this.known.awaited || this.front() === null) return;
    if (this.known.doing !== what || this.tier !== tier) {
      this.question = tier;
      return this.schedule.ask(what);
    }
    // It has begun without them.
    this.personal = true;
    if (this.job) this.person.answer(what);
    else this.awaited(what);
  }

  /** The person does not want the proofs that are under way. */
  async cancel(): Promise<void> {
    const { job } = this;
    if (!job) return;
    this.job = null;
    this.schedule.cancel();
    this.set({ result: withoutProofs(this.known.result), doing: null });
    const { known } = this;
    const stopped = await this.daemon.cancel(job);
    if (this.known === known)
      this.person.say(stopped ? "Verification cancelled" : "Could not confirm cancellation");
  }

  /** The page is gone. */
  close(): void {
    clearTimeout(this.resting);
    this.schedule.close();
  }

  /** Where a place of the result is in the text as it is now. */
  now(path: string, line: number, column = 1): Place {
    return this.moves.now(path, line, column);
  }

  /** The cursor is in this line now. The borrows follow it into another
   *  function. */
  cursor(line: number): void {
    clearTimeout(this.resting);
    const { path, result, stale } = this.known;
    if (stale || !result?.borrows || path !== this.front()) return;
    const here = result.functions?.find((f) => f.startLine <= line && line <= f.endLine);
    if (!here || here.name === result.borrows.fnName) return;
    this.resting = setTimeout(() => void this.showBorrows(here.name), REST_MS);
  }

  /** Shows the borrows of another function of the file that was checked. */
  async showBorrows(fnName: string): Promise<void> {
    const { path, result, stale } = this.known;
    const program = result && !stale ? this.program(path) : null;
    if (!result || !program) return;
    const [request, of] = [++this.borrowRequests, this.results];
    const answer = await this.daemon.borrows(program, fnName, result);
    const now = this.known;
    if (!answer || request !== this.borrowRequests || of !== this.results) return;
    if (now.result && !now.stale) this.set({ result: { ...now.result, ...answer } });
  }

  /** The program's files that another program may change on disk, but for
   *  those whose text is in the page. `found` takes the hashes they have. */
  watch(open: readonly string[]): {
    readonly paths: readonly string[];
    readonly found: (onDisk: Readonly<Record<string, string | null>>) => void;
  } | null {
    const files = this.known.result?.files;
    if (!files || !this.schedule.follows) return null;
    const paths = files.filter((path) => !path.startsWith("/") && !open.includes(path));
    const before = paths.map((path) => [path, this.disk.get(path)] as const);
    return { paths, found: (onDisk) => this.found(before, onDisk) };
  }

  private found(
    before: readonly (readonly [string, string | null | undefined])[],
    onDisk: Readonly<Record<string, string | null>>,
  ): void {
    let different = false;
    for (const [path, was] of before) {
      const now = onDisk[path];
      // Saved here since the question was asked, or of another program.
      if (now === undefined || this.disk.get(path) !== was) continue;
      this.disk.set(path, now);
      different ||= was !== undefined && was !== now;
    }
    if (!different) return;
    const { doing } = this.known;
    const wanted = this.personal && doing;
    this.changed("", []);
    if (wanted) this.ask(wanted, this.tier);
  }

  private forget(): void {
    this.personal = false;
    this.moves.clear();
    this.set(NOTHING);
  }

  private awaited(what: Work): void {
    this.set({ awaited: true });
    this.person.say(what === "verify" ? "Checking proof obligations…" : "Analyzing…");
  }

  private async work({ what, signal, compiled }: Turn): Promise<void> {
    const program = this.program();
    if (!program) return;
    this.tier = this.question ?? 1;
    this.personal = this.question !== null;
    this.question = null;
    const { path, result, stale } = this.known;
    // What a check found in this very text stays, whatever the proofs do.
    const known = what === "verify" && !!result && !stale && path === program.relPath;
    this.set({ result: withoutProofs(result), doing: what, failed: null, unproven: null });
    if (this.personal) this.awaited(what);

    const answer = await this.daemon.analyze(program, what === "verify", this.tier, signal);
    const job = ("error" in answer ? null : answer.proofJobId) ?? null;
    if (signal.aborted) {
      if (job) void this.daemon.cancel(job);
      return;
    }
    const why = "error" in answer ? answer.error : known ? (answer.analysisError ?? null) : null;
    if ("error" in answer || why !== null) {
      compiled(known && result.cleanExit);
      if (known) this.set({ doing: null, awaited: false, unproven: why });
      else this.set({ ...NOTHING, failed: why });
      if (this.personal) this.person.say(why ?? "");
      return;
    }
    compiled(answer.cleanExit);
    const { proofStatus } = answer;
    const proofsOnly = known && answer.cleanExit && !this.personal && this.known.result;
    if (!proofsOnly) {
      this.moves.clear();
      ++this.results;
    }
    this.set({
      path: program.relPath,
      result: proofsOnly
        ? { ...proofsOnly, proofStatus: proofStatus ?? null, proofJobId: job }
        : answer,
      stale: false,
      doing: job ? what : null,
      awaited: false,
    });
    if (this.personal) {
      const { analysisError, cleanExit, diagnostics } = answer;
      this.person.say(
        analysisError ?? `npkc ${cleanExit ? "OK" : "failed"} · ${diagnostics.length} diagnostics`,
      );
      this.person.answer(what);
    }
    // It can be in another function than it was when the work began.
    if (!proofsOnly) this.cursor(this.program()?.line ?? 1);
    if (job && proofStatus) await this.prove(job, proofStatus, signal);
  }

  /** Follows a proof job to its end, or stops it when the text changes. */
  private async prove(job: string, table: ProofStatusResponse, signal: AbortSignal): Promise<void> {
    this.job = job;
    const stop = () => {
      if (this.job !== job) return;
      this.job = null;
      void this.daemon.cancel(job);
    };
    signal.addEventListener("abort", stop);
    let revision = 0;
    while (table.obligations.some(({ state }) => state === "queued" || state === "verifying")) {
      if (this.personal) this.person.say(`Verifying with Z3 · tier ${this.tier}…`);
      await new Promise((resolve) => setTimeout(resolve, NEWS_MS));
      if (signal.aborted) return;
      const news = await this.daemon.progress(job, revision);
      if (signal.aborted) return;
      if ("error" in news) {
        stop();
        this.set({ result: withoutProofs(this.known.result), doing: null, unproven: news.error });
        if (this.personal) this.person.say(news.error);
        return;
      }
      revision = news.revision;
      if (!news.changed.length || !this.known.result) continue;
      table = mergeProgress(table, news);
      this.set({ result: { ...this.known.result, proofStatus: table } });
    }
    this.job = null;
    this.set({ doing: null });
    const { discharged, total, open } = table.elisionSummary;
    if (this.personal)
      this.person.say(`Z3 tier ${this.tier} · ${discharged}/${total} discharged · ${open} open`);
  }
}

/** What the status bar says of the program in front, in short and in full. */
export function verdict({ path, result, stale, doing, failed }: Known): {
  readonly text: string;
  readonly title: string;
  readonly worst: "error" | "warning" | null;
} {
  const count = (severity: string) =>
    result?.diagnostics.filter((found) => found.severity === severity).length ?? 0;
  const [errors, warnings] = [count("error"), count("warning")];
  const hints = (result?.diagnostics.length ?? 0) - errors - warnings;
  const many = (n: number, one: string) => (n ? [`${n} ${one}${n === 1 ? "" : "s"}`] : []);
  const all = [...many(errors, "error"), ...many(warnings, "warning")];
  const found = all.length ? all : many(hints, "hint");
  const trouble = failed ?? result?.analysisError ?? null;
  if (!found.length && trouble) return { text: "Not checked", title: trouble, worst: "warning" };
  if (!result) {
    return doing || stale
      ? { text: "Checking…", title: "npkc is checking this program", worst: null }
      : { text: "Not checked", title: "Analyze has npkc check this program", worst: null };
  }
  return {
    text: found.join(", ") || "No problems",
    title:
      trouble ?? `What npkc says of ${path}${stale ? ", before the last change" : ""} · opens Problems`,
    worst: errors ? "error" : warnings ? "warning" : null,
  };
}
