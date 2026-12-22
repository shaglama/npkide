/** The workbench actions that ask the daemon for something and wait. */
export type WorkbenchAction = "analyze" | "format" | "compare";

/** One run of an action, as started. */
export interface ActionRun {
  readonly action: WorkbenchAction;
  readonly id: number;
  /** The document revision the run started at. */
  readonly document: number;
}

/** Which actions are waiting for an answer. */
export type Busy = Readonly<Record<WorkbenchAction, boolean>>;

export const IDLE_ACTIONS: Busy = { analyze: false, format: false, compare: false };

/** `busy` with one action marked as waiting or done, the others unchanged. */
export function withBusy(busy: Busy, action: WorkbenchAction, on: boolean): Busy {
  return busy[action] === on ? busy : { ...busy, [action]: on };
}

/**
 * Run numbers for Analyze, Format and Compare. Each action has its own, so
 * starting Format or Compare never retires an Analyze in flight or cancels
 * its Z3 job. A change to the document (an edit, another file, a reload)
 * retires every run at once.
 */
export class ActionRuns {
  private document = 0;
  private events = 0;
  private readonly latest: Record<WorkbenchAction, number> = {
    analyze: 0,
    format: 0,
    compare: 0,
  };

  /** Starts a run of `action`, retiring that action's earlier run only. */
  start(action: WorkbenchAction): ActionRun {
    ++this.events;
    const id = ++this.latest[action];
    return { action, id, document: this.document };
  }

  /** Whether `run` is its action's newest and the document is unchanged since it began. */
  isCurrent(run: ActionRun): boolean {
    return run.document === this.document && run.id === this.latest[run.action];
  }

  /** The document changed: every run in flight is about text that is gone. */
  invalidate(): void {
    ++this.document;
    ++this.events;
  }

  /** Changes whenever the document changes, and only then. */
  get documentRevision(): number {
    return this.document;
  }

  /** Changes whenever a run starts or the document changes. A status line
   * written for an earlier value is out of date. */
  get latestEvent(): number {
    return this.events;
  }
}
