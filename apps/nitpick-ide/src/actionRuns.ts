/** The workbench actions that ask the daemon for something and wait. */
export type WorkbenchAction = "format" | "compare";

/** One run of an action, as started. */
export interface ActionRun {
  readonly action: WorkbenchAction;
  readonly id: number;
  /** The document revision the run started at. */
  readonly document: number;
}

/** Which actions are waiting for an answer. */
export type Busy = Readonly<Record<WorkbenchAction, boolean>>;

export const IDLE_ACTIONS: Busy = { format: false, compare: false };

/** `busy` with one action marked as waiting or done, the others unchanged. */
export function withBusy(busy: Busy, action: WorkbenchAction, on: boolean): Busy {
  return busy[action] === on ? busy : { ...busy, [action]: on };
}

/**
 * Run numbers for Format and Compare. Each action has its own, so starting
 * one never retires the other. A change to the document (an edit, another
 * file, a reload) retires every run at once.
 */
export class ActionRuns {
  private document = 0;
  private readonly latest: Record<WorkbenchAction, number> = { format: 0, compare: 0 };

  /** Starts a run of `action`, retiring that action's earlier run only. */
  start(action: WorkbenchAction): ActionRun {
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
  }

  /** Changes whenever the document changes, and only then. */
  get documentRevision(): number {
    return this.document;
  }
}
