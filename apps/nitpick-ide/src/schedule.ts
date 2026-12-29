/** What the compiler can be asked for: to check a program, or to check it and
 *  have its proof obligations solved, which takes several times as long. */
export type Work = "check" | "verify";

/** When it is asked without the person asking. */
export interface Rules {
  /** Milliseconds from the last key to a check. 0: there are no checks. */
  readonly pause: number;
  /** After which checks the proofs are solved as well. */
  readonly verify: "on_type" | "on_save" | "manual";
}

/** A program that takes longer than this to compile is not checked while
 *  someone types, only when it is saved. */
export const LONG_MS = 10_000;

/** One turn of the compiler, for the text as it is at that time. */
export interface Turn {
  readonly what: Work;
  /** Aborted as soon as the text is another one. */
  readonly signal: AbortSignal;
  /** The compiler is done, though its proofs may be solved yet. `clean`: it
   *  took the program. */
  compiled(clean: boolean): void;
}

interface Running {
  readonly what: Work;
  readonly abort: AbortController;
}

/**
 * Decides when the program in front is checked and verified. The text counts
 * as another one after each change, whoever made it. Each text is checked once
 * and verified once, and what is under way for one that is gone ends at once.
 */
export class Schedule {
  private rules: Rules | null = null;
  /** Goes up with every change. */
  private text = 0;
  private checked = -1;
  /** The compiler took the text that was checked. */
  private clean = false;
  private verified = -1;
  /** The person stopped the proofs of this one. */
  private unwanted = -1;
  private saved = -1;
  private running: Running | null = null;
  private timer: ReturnType<typeof setTimeout> | undefined;
  /** How long a check of a file takes. */
  private readonly took = new Map<string, number>();

  /** `front` names the program in front, or `null` when there is none to
   *  check. `turn` does the work. */
  constructor(
    private readonly front: () => string | null,
    private readonly turn: (turn: Turn) => Promise<void>,
  ) {}

  /** The settings, or `null` where there is no compiler. */
  adopt(rules: Rules | null): void {
    const { pause, verify } = rules ?? {};
    if (pause === this.rules?.pause && verify === this.rules?.verify) return;
    this.rules = rules;
    this.look(0);
  }

  /** Another program is in front, or what it is checked with is different. */
  opened(): void {
    this.renew();
    this.look(0);
  }

  /** The text changed. */
  changed(): void {
    this.renew();
    this.look(Math.max(this.rules?.pause ?? 0, this.time()));
  }

  /** Whether a text is checked before it is saved or anyone asks. */
  get follows(): boolean {
    return !!this.rules?.pause && this.time() <= LONG_MS && this.front() !== null;
  }

  /** The text as it is now was saved. */
  wasSaved(): void {
    this.saved = this.text;
    this.look(0);
  }

  /** The person asks, for the text as it is. All that is known of it is found
   *  out anew. */
  ask(what: Work): void {
    this.stop();
    this.verified = -1;
    if (what === "verify") this.unwanted = -1;
    void this.start(what);
  }

  /** The person does not want the proofs of this text. */
  cancel(): void {
    this.unwanted = this.text;
    this.stop();
    this.look(0);
  }

  /** What could not be done before may be possible now. */
  retry(what: Work): void {
    if (what === "check") this.checked = -1;
    this.verified = -1;
    this.look(0);
  }

  /** The page is gone. */
  close(): void {
    this.stop();
    this.rules = null;
  }

  private time(): number {
    return this.took.get(this.front() ?? "") ?? 0;
  }

  private renew(): void {
    ++this.text;
    this.stop();
  }

  private stop(): void {
    clearTimeout(this.timer);
    this.timer = undefined;
    this.running?.abort.abort();
    this.running = null;
  }

  /** What there is to do for the text as it is. */
  private due(): Work | null {
    if (!this.rules || this.front() === null) return null;
    const saved = this.saved === this.text;
    const proofs =
      this.unwanted !== this.text &&
      (saved ? this.rules.verify !== "manual" : this.rules.verify === "on_type" && this.follows);
    if (this.checked !== this.text) {
      if (this.follows || (saved && this.rules.pause)) return "check";
      return proofs ? "verify" : null;
    }
    return proofs && this.clean && this.verified !== this.text ? "verify" : null;
  }

  private look(wait: number): void {
    if (this.running) return;
    clearTimeout(this.timer);
    this.timer = undefined;
    if (!this.due()) return;
    this.timer = setTimeout(() => {
      this.timer = undefined;
      const what = this.due();
      if (what) void this.start(what);
    }, wait);
  }

  private async start(what: Work): Promise<void> {
    const running: Running = { what, abort: new AbortController() };
    this.running = running;
    const { signal } = running.abort;
    const [front, text, begun] = [this.front() ?? "", this.text, performance.now()];
    let done = false;
    /** The first of them counts. */
    const compiled = (clean: boolean) => {
      if (done) return;
      done = true;
      const time = performance.now() - begun;
      const before = this.took.get(front) ?? 0;
      // One that was stopped would have taken longer than that.
      if (what === "check") this.took.set(front, signal.aborted ? Math.max(time, before) : time);
      if (this.running !== running) return;
      this.checked = text;
      this.clean = clean;
    };
    try {
      await this.turn({ what, signal, compiled });
    } finally {
      compiled(false);
      if (this.running === running) {
        this.running = null;
        if (what === "verify") this.verified = text;
        this.look(0);
      }
    }
  }
}
