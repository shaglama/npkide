import type { DraftRefusal, DraftText, StoredDraft } from "./apiClient.js";
import { changed, type Document } from "./documents.js";

/** A text is stored this long after the last key, */
const QUIET_MS = 500;
/** and this often while someone types on. */
const OFTEN_MS = 3_000;
/** What did not work is tried again with the next key, or after this. */
const AGAIN_MS = 15_000;

/** Where unsaved texts are kept. */
export interface DraftStore {
  keep(draft: DraftText, known: string): Promise<{ sha256: string } | DraftRefusal>;
  drop(draft: StoredDraft): Promise<{ sha256: string } | DraftRefusal>;
}

/** Tells the other windows of this project what is stored of a file now. */
export interface DraftNews {
  postMessage(draft: StoredDraft): void;
}

/** One state of a document: its text, and the one on disk it began with. */
interface State {
  readonly version: number;
  readonly base: string;
}

const NONE: State = { version: -1, base: "" };

/** What has to be stored of a document: nothing once it is saved. */
function wanted(doc: Document): State | null {
  if (doc.model.isDisposed() || !changed(doc)) return null;
  return {
    version: doc.model.getAlternativeVersionId(),
    base: doc.away?.sha256 ?? doc.sha256,
  };
}

/** What is known of the draft of one document. */
interface Kept {
  /** The file it is stored for, and the hash of its text. Empty: none is. */
  path: string;
  sha256: string;
  /** What of the document that is. */
  state: State;
  /** The version that was seen last. A later one starts the wait anew. */
  seen: number;
  /** Since when there is something to do. */
  since: number | null;
  timer: ReturnType<typeof setTimeout> | undefined;
  /** What is on its way to the store. */
  busy: Promise<void> | null;
  /** A save is under way, and takes the draft along. */
  saving: boolean;
  /** The person threw the document away. */
  over: boolean;
  /** When the store last refused, or did not answer. */
  failed: number | null;
  /** Whether the last failure was a lost connection (for `back()` retries). */
  unreachable: boolean;
  /** Previous stored path awaiting drop after a local scratch move succeeds. */
  oldStored: StoredDraft | null;
  /** Why the text cannot be kept. */
  why: string | null;
}

/**
 * Keeps every unsaved text outside of the page, so that closing it loses none.
 * A text is stored soon after it changed, and dropped once it is saved, undone
 * or thrown away. Two windows never write over each other's: the store takes a
 * text only in place of the one this page knows.
 */
export class DraftKeeper {
  private readonly all = new Map<Document, Kept>();

  /** `troubled` is told of which file the text cannot be kept and why, and
   *  `null` when it can be again. */
  constructor(
    private readonly store: DraftStore,
    private readonly troubled: (path: string, why: string | null) => void,
    private readonly news?: DraftNews,
  ) {}

  /** These are the documents with unsaved changes now. */
  watch(drafts: readonly Document[]): void {
    for (const doc of new Set([...drafts, ...this.all.keys()])) this.look(doc);
  }

  /** nitpickd answers again: retry what could not reach it without waiting. */
  back(): void {
    for (const [doc, mine] of this.all) {
      if (mine.failed === null || !mine.unreachable) continue;
      mine.failed = null;
      mine.unreachable = false;
      this.look(doc);
    }
  }

  /** The text that a document has was stored before the page was opened. */
  found(doc: Document, sha256: string): void {
    this.now(doc, this.of(doc), sha256, wanted(doc) ?? NONE);
    this.look(doc);
  }

  /** Stores what is not stored yet, now: the page may be about to go. */
  flush(): void {
    for (const [doc, mine] of this.all)
      if (!mine.saving && !this.settled(doc, mine)) void this.settle(doc, mine);
  }

  /** The documents whose text would be lost with this page. */
  unkept(): Document[] {
    return [...this.all]
      .filter(([doc, mine]) => !mine.over && wanted(doc) && !this.settled(doc, mine))
      .map(([doc]) => doc);
  }

  /** Whether the text of a document is the one with this hash. */
  has(doc: Document, sha256: string): boolean {
    const mine = this.all.get(doc);
    return !!mine && mine.sha256 === sha256 && this.settled(doc, mine);
  }

  /** The document is about to be saved. Nothing of it is stored until
   *  `resume`, and the save takes this draft along. */
  async pause(doc: Document): Promise<StoredDraft> {
    const mine = this.of(doc);
    mine.saving = true;
    this.stop(mine);
    await mine.busy;
    return { relPath: mine.path, sha256: mine.sha256 };
  }

  resume(doc: Document, saved: boolean): void {
    const mine = this.of(doc);
    const { path, sha256 } = mine;
    mine.saving = false;
    if (saved) this.now(doc, mine, "", NONE);
    if (saved && sha256) this.news?.postMessage({ relPath: path, sha256: "" });
    this.look(doc);
  }

  /** The person threw the document away. */
  forget(doc: Document): void {
    const mine = this.of(doc);
    mine.saving = false;
    mine.over = true;
    mine.failed = null;
    mine.unreachable = false;
    void this.settle(doc, mine);
  }

  /** The file moved to `toPath`. When `movedInStore` is true, the daemon
   *  already moved any stored draft row along with the file on disk; when
   *  false (a scratch draft renamed locally), the old stored row stays until
   *  the draft is stored under `toPath`. */
  moved(doc: Document, toPath: string, movedInStore: boolean): void {
    const mine = this.all.get(doc);
    if (!mine) return;
    const oldPath = mine.path;
    const oldSha = mine.sha256;
    if (mine.why !== null) {
      mine.why = null;
      this.troubled(oldPath, null);
    }
    mine.saving = false;
    mine.failed = null;
    mine.unreachable = false;
    if (movedInStore) {
      mine.path = toPath;
      if (oldSha) {
        this.news?.postMessage({ relPath: oldPath, sha256: "" });
        this.news?.postMessage({ relPath: toPath, sha256: oldSha });
      }
    } else {
      if (mine.oldStored?.relPath === toPath) {
        mine.path = toPath;
        mine.sha256 = mine.oldStored.sha256;
        mine.oldStored = null;
        mine.state = NONE;
      } else {
        if (oldSha && !mine.oldStored) {
          mine.oldStored = { relPath: oldPath, sha256: oldSha };
        }
        mine.path = toPath;
        mine.sha256 = "";
        mine.state = NONE;
      }
    }
    this.look(doc);
  }

  /** The file and any stored draft for it were already removed by the daemon. */
  discardedOnServer(doc: Document): void {
    const mine = this.all.get(doc);
    if (!mine) return;
    this.stop(mine);
    this.trouble(mine, null);
    const { path, sha256 } = mine;
    mine.over = true;
    mine.saving = false;
    mine.sha256 = "";
    mine.oldStored = null;
    mine.state = NONE;
    this.all.delete(doc);
    if (sha256) this.news?.postMessage({ relPath: path, sha256: "" });
  }

  /** Another window says what is stored of a file now. If that is not this
   *  page's text any more, it is stored again. */
  heard({ relPath, sha256 }: StoredDraft): void {
    for (const [doc, mine] of this.all) {
      const lost = mine.sha256 !== "" && mine.sha256 !== sha256;
      const free = mine.failed !== null && !sha256;
      if (mine.path !== relPath || !(lost || free)) continue;
      mine.state = NONE;
      mine.failed = null;
      this.look(doc);
    }
  }

  /** The page is gone. What is stored stays so. */
  close(): void {
    for (const mine of this.all.values()) this.stop(mine);
    this.all.clear();
  }

  private of(doc: Document): Kept {
    let mine = this.all.get(doc);
    if (!mine) {
      mine = {
        path: doc.path,
        sha256: "",
        state: NONE,
        seen: NONE.version,
        since: null,
        timer: undefined,
        busy: null,
        saving: false,
        over: false,
        failed: null,
        unreachable: false,
        oldStored: null,
        why: null,
      };
      this.all.set(doc, mine);
    }
    return mine;
  }

  private stop(mine: Kept): void {
    clearTimeout(mine.timer);
    mine.timer = undefined;
  }

  /** Whether what is stored is what should be. */
  private settled(doc: Document, mine: Kept): boolean {
    // Undo can return to the last acknowledged version while the store is
    // replacing or removing it. Wait for that answer before trusting the hash.
    if (mine.busy) return false;
    if (mine.oldStored) return false;
    const now = mine.over ? null : wanted(doc);
    if (!now) return !mine.sha256;
    const { version, base } = mine.state;
    return !!mine.sha256 && version === now.version && base === now.base;
  }

  /** This is stored now. */
  private now(doc: Document, mine: Kept, sha256: string, state: State): void {
    this.trouble(mine, null);
    mine.path = doc.path;
    mine.sha256 = sha256;
    mine.state = state;
    mine.since = null;
    mine.failed = null;
    mine.unreachable = false;
  }

  private trouble(mine: Kept, why: string | null): void {
    if (mine.why === why) return;
    mine.why = why;
    this.troubled(mine.path, why);
  }

  /** Something may have happened to a document. */
  private look(doc: Document): void {
    const mine = this.of(doc);
    if (mine.saving || mine.busy) return;
    if (this.settled(doc, mine)) {
      this.stop(mine);
      mine.since = null;
      this.trouble(mine, null);
      if (!mine.sha256 && !mine.oldStored) this.all.delete(doc);
      return;
    }
    const version = wanted(doc)?.version ?? NONE.version;
    const now = Date.now();
    const waits = mine.timer !== undefined;
    const rests = mine.failed !== null && now - mine.failed < AGAIN_MS;
    if (mine.seen === version && (waits || rests)) return;
    mine.seen = version;
    mine.since ??= now;
    this.stop(mine);
    const wait = Math.max(0, Math.min(QUIET_MS, mine.since + OFTEN_MS - now));
    mine.timer = setTimeout(() => void this.settle(doc, mine), wait);
  }

  /** Makes what is stored what it should be. */
  private settle(doc: Document, mine: Kept): Promise<void> {
    this.stop(mine);
    mine.busy ??= this.send(doc, mine).finally(() => {
      mine.busy = null;
      if (this.all.get(doc) === mine) this.look(doc);
    });
    return mine.busy;
  }

  private async send(doc: Document, mine: Kept): Promise<void> {
    const state = mine.over ? null : wanted(doc);
    const { path, sha256: known } = mine;
    mine.seen = state?.version ?? NONE.version;
    if (!state && !known && !mine.oldStored) return;
    let answer: { sha256: string } | DraftRefusal;
    if (state) {
      const draft = { relPath: path, baseSha256: state.base, content: doc.model.getValue() };
      answer = await this.store.keep(draft, known);
      // It was saved or thrown away in another window. In this one it is
      // unsaved still.
      if (typeof answer === "object" && "stored" in answer && !answer.stored && known)
        answer = await this.store.keep(draft, "");
    } else if (known) {
      answer = await this.store.drop({ relPath: path, sha256: known });
      // One that another window put in its place is not this page's to drop.
      if (typeof answer === "object" && "stored" in answer) {
        this.now(doc, mine, "", NONE);
        answer = { sha256: "" };
      }
    } else {
      answer = { sha256: "" };
    }
    if (typeof answer === "object" && "sha256" in answer) {
      if (state || known) {
        this.now(doc, mine, answer.sha256, state ?? NONE);
        this.news?.postMessage({ relPath: path, sha256: answer.sha256 });
      }
      if (mine.oldStored) {
        const old = mine.oldStored;
        const dropped = await this.store.drop(old);
        if (typeof dropped === "object" && ("sha256" in dropped || "stored" in dropped)) {
          mine.oldStored = null;
          if ("sha256" in dropped) this.news?.postMessage({ relPath: old.relPath, sha256: "" });
        } else {
          mine.failed = Date.now();
          mine.unreachable = dropped === "unreachable";
        }
      }
      return;
    }
    mine.failed = Date.now();
    mine.unreachable = answer === "unreachable";
    mine.since = null;
    if (!state) return;
    const why =
      answer === "unreachable"
        ? "nitpickd does not answer"
        : "error" in answer
          ? answer.error
          : "another window has other unsaved changes to it";
    this.trouble(mine, why);
  }
}
