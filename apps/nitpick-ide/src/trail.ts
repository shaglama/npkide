/** Where the cursor was. */
export interface Spot {
  readonly path: string;
  readonly line: number;
  readonly column: number;
}

const MAX_SPOTS = 100;

/** The places that jumps left, to go back to, as a browser has its pages. */
export class Trail {
  private past: Spot[] = [];
  private future: Spot[] = [];

  /** The cursor jumps away from `from`. */
  leave(from: Spot): void {
    const last = this.past.at(-1);
    if (last?.path !== from.path || last.line !== from.line) this.past.push(from);
    if (this.past.length > MAX_SPOTS) this.past.shift();
    this.future = [];
  }

  /** The place before `now`, if there is one. */
  back(now: Spot): Spot | null {
    const to = this.past.pop();
    if (!to) return null;
    this.future.push(now);
    return to;
  }

  /** The place that the last step back came from. */
  forward(now: Spot): Spot | null {
    const to = this.future.pop();
    if (!to) return null;
    this.past.push(now);
    return to;
  }
}
