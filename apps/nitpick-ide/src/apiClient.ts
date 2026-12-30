import type {
  BorrowRangesResponse,
  CompilerDiagnostic,
  DocCard,
  DocSection,
  DualOptDiffResponse,
  FailsafePathsResponse,
  LimitInferenceResponse,
  LineColRange,
  NitpickIdeConfigV1,
  PackageGraphResponse,
  ProofProgress,
  ProofStatusResponse,
  TextEditHunk,
  TrapReport,
} from "@nitpick/protocol";
import type {
  DoctorEntry,
  OfflineDocsExample,
  UiChatMessage,
  UiDiffProposal,
} from "@nitpick/ui-views";
import type { Program, Tier } from "./checks.js";
import type { OnDisk } from "./documents.js";
import type { Texts } from "./names.js";

/**
 * Every `/api/workbench/*` call must present the daemon's per-start
 * workbench token; the MCP bearer token is a different secret. The page
 * nitpickd serves holds no token: anything that can reach the port can
 * fetch it. The token comes in the address nitpickd prints when it starts
 * (`/#token=...`), and a browser never sends that part to a server.
 */
const UI_TOKEN_KEY = "nitpick-ui-token";

/** Take the token from the address, keep it for this tab (a reload keeps
 *  working), and clear it from the address bar and the history entry.
 *  Returns whether there was one. */
export function adoptUiToken(): boolean {
  const params = new URLSearchParams(location.hash.slice(1));
  const token = params.get("token");
  if (token === null) return false;
  sessionStorage.setItem(UI_TOKEN_KEY, token);
  params.delete("token");
  const rest = params.toString();
  history.replaceState(
    history.state,
    "",
    `${location.pathname}${location.search}${rest ? `#${rest}` : ""}`,
  );
  return true;
}

function uiToken(): string {
  try {
    return sessionStorage.getItem(UI_TOKEN_KEY) ?? "";
  } catch {
    return "";
  }
}

/** True when this tab has no token and the daemon refuses it: the page was
 *  opened without the address nitpickd printed. (The development server
 *  adds the token itself, so there a missing one is fine.) */
export async function needsWorkbenchLink(): Promise<boolean> {
  if (uiToken()) return false;
  try {
    return (await apiFetch("/api/workbench/doctor")).status === 401;
  } catch {
    return false;
  }
}

/** The project this page is of, as its daemon names it. It goes with every
 *  request once it is known: the daemon can stop and that of another project
 *  take its address, and that one then refuses what is meant for the first. */
let workspace: string | null = null;

/** `fetch` with the workbench token and a deadline, so one hung request
 *  cannot wedge the toolbar until the next keystroke. */
export async function apiFetch(
  path: string,
  init: RequestInit = {},
  timeoutMs = 30_000,
): Promise<Response> {
  const headers = new Headers(init.headers);
  headers.set("x-nitpick-ui-token", uiToken());
  if (workspace !== null) headers.set("x-nitpick-workspace", workspace);
  const late = AbortSignal.timeout(timeoutMs);
  const signal = init.signal ? AbortSignal.any([init.signal, late]) : late;
  return fetch(path, { ...init, headers, signal });
}

export interface AnalyzePayload {
  readonly cleanExit: boolean;
  readonly analysisError?: string | null;
  readonly sectionErrors?: Readonly<Record<string, string>>;
  readonly armEdits: readonly TextEditHunk[];
  readonly diagnostics: readonly CompilerDiagnostic[];
  readonly quickfixes: readonly {
    readonly code: string;
    readonly title: string;
    readonly edits: readonly TextEditHunk[];
  }[];
  readonly failsafe?: FailsafePathsResponse | null;
  readonly borrows?: BorrowRangesResponse | null;
  readonly functions?: readonly FunctionLines[];
  readonly limits?: LimitInferenceResponse | null;
  readonly proofStatus?: ProofStatusResponse | null;
  readonly proofJobId?: string | null;
  readonly packageGraph?: PackageGraphResponse | null;
  /** The files of the program: the one that was analyzed and those it
   *  imports. One outside the workspace has its full path. */
  readonly files?: readonly string[];
}

/** A function of the analyzed file and the lines it is declared on. */
export interface FunctionLines {
  readonly name: string;
  readonly startLine: number;
  readonly endLine: number;
}

/** The borrows of one function, with what `analysis` says of the same text. */
export async function fetchBorrows(
  { relPath, content }: Program,
  fnName: string,
  { cleanExit, diagnostics }: AnalyzePayload,
): Promise<{ borrows: BorrowRangesResponse; functions: FunctionLines[] } | null> {
  try {
    const res = await apiFetch("/api/workbench/borrows", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ relPath, content, fnName, cleanExit, diagnostics }),
    });
    if (!res.ok) return null;
    return (await res.json()) as { borrows: BorrowRangesResponse; functions: FunctionLines[] };
  } catch {
    return null;
  }
}

export async function evalLimitSamples(
  content: string,
  opts: {
    ruleName?: string;
    samples?: readonly string[];
    subRule?: string;
    superRule?: string;
  },
): Promise<{
  samples: { literal: string; ok: boolean }[] | null;
  subsumption: {
    subRule: string;
    superRule: string;
    subsumed: boolean;
    counterexample: string | null;
  } | null;
} | { error: string }> {
  try {
    const res = await apiFetch("/api/workbench/limits/eval", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ content, ...opts }),
    });
    if (!res.ok) return { error: await refusal(res, "Could not check the rules") };
    return await res.json();
  } catch {
    return { error: "Could not check the rules. Check your connection to nitpickd." };
  }
}

export async function fetchProofRepro(opts: {
  obligationId: string;
  symbol?: string;
  kind?: string;
  line?: number;
  relPath?: string | null;
  counterexample?: Readonly<Record<string, string>> | null;
}): Promise<{ obligationId: string; code: string } | null> {
  try {
    const res = await apiFetch("/api/workbench/proof/repro", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(opts),
    });
    if (!res.ok) return null;
    return await res.json();
  } catch {
    return null;
  }
}

export async function fetchDoctor(): Promise<Record<string, DoctorEntry> | null> {
  try {
    const res = await apiFetch("/api/workbench/doctor");
    if (!res.ok) return null;
    return (await res.json()) as Record<string, DoctorEntry>;
  } catch {
    return null;
  }
}

export interface FileList {
  readonly workspaceRoot: string;
  readonly workspace: string;
  readonly files: string[];
  /** All workspace folders (including empty ones). */
  readonly dirs?: string[];
  /** The project has more files than the daemon lists. */
  readonly truncated?: boolean;
  /** The hash each watched file has on disk now; `null` for one that is gone. */
  readonly onDisk?: Readonly<Record<string, string | null>>;
}

/** The project's files, and what became of the ones being watched. Or the
 *  other project, by its folder, that is served at this address now. */
export async function fetchFiles(
  watch: readonly string[] = [],
): Promise<FileList | { readonly otherProject: string } | "refused" | "unreachable"> {
  try {
    const res = await apiFetch("/api/workbench/files", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ watch }),
    });
    if (res.status === 401) return "refused";
    if (res.status === 412)
      return { otherProject: ((await res.json()) as FileList).workspaceRoot };
    if (!res.ok) return "unreachable";
    const list = (await res.json()) as FileList;
    workspace ??= list.workspace;
    return list;
  } catch {
    return "unreachable";
  }
}

export async function fetchFileResult(relPath: string): Promise<OnDisk | { readonly error: string }> {
  try {
    const res = await apiFetch(`/api/workbench/file?relPath=${encodeURIComponent(relPath)}`);
    if (!res.ok) return { error: await refusal(res, `Could not open ${relPath}`) };
    return (await res.json()) as OnDisk;
  } catch {
    return { error: `Could not open ${relPath}. Check your connection to nitpickd.` };
  }
}

export async function fetchFile(relPath: string): Promise<OnDisk | null> {
  const res = await fetchFileResult(relPath);
  return "error" in res ? null : res;
}

export interface RenameResult {
  readonly ok: true;
  readonly fromRelPath: string;
  readonly toRelPath: string;
  readonly isDir: boolean;
  readonly moved: readonly { readonly from: string; readonly to: string }[];
  readonly updatedFiles: readonly string[];
  /** Files that name a moved one and could not be changed. */
  readonly notUpdated: readonly string[];
  readonly draftEdits: Readonly<Record<string, readonly TextEditHunk[]>>;
}

export interface DeleteResult {
  readonly ok: true;
  readonly deleted: string;
  readonly files: readonly string[];
}

export async function createFolder(
  relPath: string,
): Promise<{ readonly ok: true; readonly relPath: string } | { readonly error: string }> {
  try {
    const res = await apiFetch("/api/workbench/fs/mkdir", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ relPath }),
    });
    if (!res.ok) return { error: await refusal(res, `Could not create folder ${relPath}`) };
    return (await res.json()) as { ok: true; relPath: string };
  } catch {
    return { error: "Could not create folder. Check your connection to nitpickd." };
  }
}

export async function deletePath(
  relPath: string,
  recursive = false,
  knownDrafts: Readonly<Record<string, string>> = {},
): Promise<DeleteResult | { readonly error: string }> {
  try {
    const res = await apiFetch("/api/workbench/fs/delete", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ relPath, recursive, knownDrafts }),
    });
    if (!res.ok) return { error: await refusal(res, `Could not delete ${relPath}`) };
    return (await res.json()) as DeleteResult;
  } catch {
    return { error: "Could not delete entry. Check your connection to nitpickd." };
  }
}

export async function renamePath(opts: {
  readonly fromRelPath: string;
  readonly toRelPath: string;
  readonly updateRefs?: boolean;
  readonly moduleDrafts?: Readonly<Record<string, string>>;
  readonly manifestDrafts?: Readonly<Record<string, string>>;
}): Promise<RenameResult | { readonly error: string }> {
  try {
    const res = await apiFetch("/api/workbench/fs/rename", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        fromRelPath: opts.fromRelPath,
        toRelPath: opts.toRelPath,
        updateRefs: opts.updateRefs ?? true,
        moduleDrafts: opts.moduleDrafts ?? {},
        manifestDrafts: opts.manifestDrafts ?? {},
      }),
    });
    if (!res.ok) return { error: await refusal(res, `Could not rename ${opts.fromRelPath}`) };
    return (await res.json()) as RenameResult;
  } catch {
    return { error: "Could not rename entry. Check your connection to nitpickd." };
  }
}

/** The error a refused call states. When the body is not the daemon's
 *  JSON (a body over its size limit is refused in plain text), name the
 *  HTTP status: the daemon did answer, so this is not a lost connection. */
async function refusal(res: Response, what: string): Promise<string> {
  try {
    const body = (await res.json()) as { error?: unknown };
    if (typeof body.error === "string" && body.error) return body.error;
  } catch {
    // Not JSON; describe it by its status below.
  }
  return res.status === 413
    ? `${what}: the file is too large for nitpickd (HTTP 413).`
    : `${what} (HTTP ${res.status}).`;
}

/** An unsaved text that the daemon keeps, by the file it is of and the hash
 *  of the text. */
export interface StoredDraft {
  readonly relPath: string;
  readonly sha256: string;
}

/** What to keep: a text, and the hash of the one on disk it began with,
 *  empty for a file that was never saved. */
export interface DraftText {
  readonly relPath: string;
  readonly baseSha256: string;
  readonly content: string;
}

/** Why a draft was not stored or dropped. `stored` is the hash of the one the
 *  daemon has instead, from another window; empty when it has none. */
export type DraftRefusal =
  | { readonly stored: string }
  | { readonly error: string }
  | "unreachable";

/** The texts that no page has saved or thrown away, the newest first. */
export async function fetchDrafts(): Promise<
  readonly (StoredDraft & DraftText)[] | { readonly error: string } | "unreachable"
> {
  try {
    const res = await apiFetch("/api/workbench/drafts");
    if (!res.ok) return { error: await refusal(res, "nitpickd did not list them") };
    return ((await res.json()) as { drafts: (StoredDraft & DraftText)[] }).drafts;
  } catch {
    return "unreachable";
  }
}

/** How many characters a request can have to go on when its page is closed.
 *  Browsers let 64 KB do so, and a character has up to three bytes. */
const OUTLIVES_PAGE = 20_000;

async function changeDraft(
  query: string,
  init: RequestInit,
): Promise<{ sha256: string } | DraftRefusal> {
  try {
    const keepalive = String(init.body ?? "").length < OUTLIVES_PAGE;
    const res = await apiFetch(`/api/workbench/drafts${query}`, { ...init, keepalive });
    // Refused as a whole: this page is not of that daemon, or not any more.
    if (res.status === 401 || res.status === 412) return "unreachable";
    if (res.status === 204) return { sha256: "" };
    if (res.status === 409) return (await res.json()) as { stored: string };
    if (!res.ok) return { error: await refusal(res, "nitpickd did not store it") };
    return (await res.json()) as { sha256: string };
  } catch {
    return "unreachable";
  }
}

/** Has the daemon keep an unsaved text in place of the one with the hash
 *  `known` (empty for none). Answers with the hash of the new one. */
export function keepDraft(
  draft: DraftText,
  known: string,
): Promise<{ sha256: string } | DraftRefusal> {
  return changeDraft("", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ ...draft, known }),
  });
}

/** Has the daemon forget an unsaved text. */
export function dropDraft({ relPath, sha256 }: StoredDraft): Promise<{ sha256: string } | DraftRefusal> {
  const query = new URLSearchParams({ relPath, sha256 });
  return changeDraft(`?${query}`, { method: "DELETE" });
}

/** Saves a text that started from the one with this hash (empty for a new
 *  file). When another is on disk nothing is written, and `onDisk` is its
 *  hash, or empty when the file is gone. The daemon forgets `draft`, the
 *  unsaved text it kept of this one, when the save is done. */
export async function saveFile(
  relPath: string,
  content: string,
  expectedBaseSha256: string,
  draft?: StoredDraft,
): Promise<{ sha256: string } | { error: string; onDisk?: string }> {
  try {
    const res = await apiFetch("/api/workbench/file", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ relPath, content, saveToDisk: true, expectedBaseSha256, draft }),
    });
    if (res.status === 409) return (await res.json()) as { error: string; onDisk?: string };
    if (!res.ok) return { error: await refusal(res, "Save failed") };
    return await res.json();
  } catch {
    return { error: "Save failed. Check your connection to nitpickd." };
  }
}

async function askFormatter<T>(body: {
  content: string;
  range?: LineColRange;
  onSave?: boolean;
}): Promise<T | { error: string }> {
  try {
    const res = await apiFetch("/api/workbench/format", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    if (!res.ok) return { error: await refusal(res, "Format failed") };
    return (await res.json()) as T;
  } catch {
    return { error: "nitpickd backend unreachable" };
  }
}

export function formatCode(
  content: string,
): Promise<{ formattedText: string; changed: boolean } | { error: string }> {
  return askFormatter({ content });
}

/** The same for a text that is about to be saved. There is no text in the
 *  answer when the settings do not want files formatted then. */
export function formatForSave(
  content: string,
): Promise<{ formattedText?: string; changed: boolean } | { error: string }> {
  return askFormatter({ content, onSave: true });
}

/** What formatting would change in the lines of `range`, and only there. */
export function formatLines(
  content: string,
  range: LineColRange,
): Promise<{ edits: readonly TextEditHunk[] } | { error: string }> {
  return askFormatter({ content, range });
}

/** What the daemon has to say about the token at a place: an operator's
 *  reference row, a number in every base, how a name is declared, or what a
 *  keyword does. */
export interface HoverCard {
  readonly markdown: string;
  readonly range: {
    readonly startLine: number;
    readonly startCol: number;
    readonly endLine: number;
    readonly endCol: number;
  };
  /** The section of the reference to read on in. */
  readonly sectionId?: number | null;
}

/** `null` when there is nothing to show (a comment, a string) or the daemon
 *  cannot be asked. A hover that fails stays silent. */
export async function fetchHover(
  texts: Texts,
  line: number,
  col: number,
): Promise<HoverCard | null> {
  try {
    const res = await apiFetch(
      "/api/workbench/hover",
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ ...texts, line, col }),
      },
      5_000,
    );
    if (!res.ok) return null;
    const card = (await res.json()) as HoverCard | null;
    return card && typeof card.markdown === "string" && card.range ? card : null;
  } catch {
    return null;
  }
}

/** The rows of a proof job that changed after revision `since`. */
export async function proofProgress(
  job: string,
  since: number,
): Promise<ProofProgress | { error: string }> {
  try {
    const response = await apiFetch(
      `/api/workbench/proof/${encodeURIComponent(job)}?since=${since}`,
    );
    return await response.json();
  } catch {
    return { error: "Lost contact with the verifier" };
  }
}

/** Ends a proof job, also when the page that wanted it is being closed. */
export async function cancelProof(job: string): Promise<boolean> {
  try {
    const route = `/api/workbench/proof/${encodeURIComponent(job)}`;
    return (await apiFetch(route, { method: "DELETE", keepalive: true })).ok;
  } catch {
    return false;
  }
}

/** Compiles a program, and with `runObligations` begins to prove it. The
 *  compiler stops when `signal` says so. Once the answer is on its way it is
 *  read to the end: it may name a proof job that has to be stopped too. */
export async function analyzeCode(
  program: Program,
  runObligations: boolean,
  proofTier: Tier,
  signal: AbortSignal,
): Promise<AnalyzePayload | { error: string }> {
  const compiling = new AbortController();
  const stop = () => compiling.abort();
  signal.addEventListener("abort", stop);
  try {
    const res = await apiFetch(
      "/api/workbench/analyze",
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          ...program,
          runObligations,
          ...(runObligations ? { proofTier } : {}),
          includeSemanticTokens: false,
        }),
        signal: compiling.signal,
      },
      // Compiler runs cap at 120s server-side; Z3 batches add their own.
      runObligations ? 900_000 : 300_000,
    );
    signal.removeEventListener("abort", stop);
    if (res.status === 413)
      return { error: "Analysis request exceeds 16 MiB. Save some module drafts and try again." };
    if (!res.ok) {
      const detail = await res.json().catch(() => null);
      return { error: detail?.error ?? `Analysis failed (HTTP ${res.status})` };
    }
    return (await res.json()) as AnalyzePayload;
  } catch {
    return { error: "Analysis failed · check the connection to nitpickd" };
  } finally {
    signal.removeEventListener("abort", stop);
  }
}

export async function searchDocs(query: string): Promise<{
  hits: DocCard[];
  examples: OfflineDocsExample[];
} | null> {
  try {
    const res = await apiFetch(`/api/workbench/docs?q=${encodeURIComponent(query)}`);
    if (!res.ok) return null;
    return (await res.json()) as { hits: DocCard[]; examples: OfflineDocsExample[] };
  } catch {
    return null;
  }
}

/** One section of the offline reference, whole, or the one that a link in it
 *  leads to; `null` when it cannot be read. */
export async function fetchDocSection(id: number, link?: string): Promise<DocSection | null> {
  try {
    const followed = link === undefined ? "" : `&link=${encodeURIComponent(link)}`;
    const res = await apiFetch(`/api/workbench/docs/section?id=${id}${followed}`);
    if (!res.ok) return null;
    return (await res.json()) as DocSection;
  } catch {
    return null;
  }
}

async function runSaved<T>(
  action: "diffopt" | "trap",
  relPath: string,
  expectedBaseSha256: string,
  args: readonly string[] = [],
): Promise<T | { error: string }> {
  try {
    const res = await apiFetch(
      `/api/workbench/${action}`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ relPath, expectedBaseSha256, args }),
      },
      900_000,
    );
    if (!res.ok) return { error: (await res.json()).error ?? "Could not run the program" };
    return (await res.json()) as T;
  } catch {
    return { error: "Could not run the program. Check nitpickd and the saved file." };
  }
}

export const runDualOpt = (path: string, hash: string, args: readonly string[] = []) =>
  runSaved<DualOptDiffResponse>("diffopt", path, hash, args);

export const runTrap = (path: string, hash: string, args: readonly string[] = []) =>
  runSaved<TrapReport>("trap", path, hash, args);

export interface ChatSnapshot {
  threadId: string;
  /** Of everything in the chat. Asked with it, the daemon sends only news. */
  revision: string;
  threads: string[];
  messages: UiChatMessage[];
  proposals: UiDiffProposal[];
}

/** A thread as it is now, or "unchanged" when that is `shown`. */
export async function fetchChat(
  threadId: string,
  shown?: ChatSnapshot | null,
): Promise<ChatSnapshot | "unchanged" | null> {
  const query = new URLSearchParams({ threadId });
  if (shown?.threadId === threadId) query.set("revision", shown.revision);
  try {
    const res = await apiFetch(`/api/workbench/chat?${query}`);
    if (!res.ok) return null;
    const answer = (await res.json()) as ChatSnapshot | { unchanged: true };
    return "unchanged" in answer ? "unchanged" : answer;
  } catch {
    return null;
  }
}

export async function postChat(markdown: string, threadId = "default"): Promise<boolean> {
  try {
    const res = await apiFetch("/api/workbench/chat", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ threadId, markdown }),
    });
    return res.ok;
  } catch {
    return false;
  }
}

export async function decideProposal(
  proposalId: string,
  approve: boolean,
  feedback?: string,
): Promise<{ ok: true } | { ok: false; error: string }> {
  try {
    const action = approve ? "approve" : "reject";
    const res = await apiFetch(
      `/api/workbench/proposals/${encodeURIComponent(proposalId)}/${action}`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(feedback ? { feedback } : {}),
      },
    );
    if (!res.ok) {
      const detail = await res.json().catch(() => null);
      return {
        ok: false,
        error: detail?.error ?? `Proposal ${action} failed (HTTP ${res.status})`,
      };
    }
    return { ok: true };
  } catch {
    return { ok: false, error: "Could not reach nitpickd to decide proposal" };
  }
}

/** The settings in effect, or why there are none. */
export type ConfigAnswer = { config: NitpickIdeConfigV1 } | { error: string };

async function askConfig(init?: RequestInit): Promise<ConfigAnswer> {
  try {
    const res = await apiFetch("/api/workbench/config", init);
    if (res.ok) return { config: (await res.json()) as NitpickIdeConfigV1 };
    const detail = await res.json().catch(() => null);
    return { error: detail?.error ?? `nitpickd answered with HTTP ${res.status}` };
  } catch {
    return { error: "Could not reach nitpickd" };
  }
}

export const fetchConfig = (): Promise<ConfigAnswer> => askConfig();

export const patchConfig = (tomlPatch: string): Promise<ConfigAnswer> =>
  askConfig({
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ toml_patch: tomlPatch }),
  });

/** Local Ollama models, or `null` when Ollama (or nitpickd) is unreachable. */
export async function fetchOllamaModels(): Promise<string[] | null> {
  try {
    const res = await apiFetch("/api/workbench/ollama");
    if (!res.ok) return null;
    const data = (await res.json()) as { models: string[]; reachable: boolean };
    return data.reachable ? data.models : null;
  } catch {
    return null;
  }
}

/** What the editor is showing, reported so connected agents see the real state. */
export interface ViewReport {
  readonly activeThreadId: string;
  readonly activeFileRelPath: string | null;
  readonly cursorLine: number;
  readonly cursorCol: number;
  readonly selectionText: string | null;
  readonly openTabs: readonly string[];
}

/** A place an agent asked the editor to show; `seq` grows with each request. */
export interface RevealRequest {
  readonly seq: number;
  readonly relPath: string;
  readonly line: number;
  readonly col: number;
}

export async function reportView(view: ViewReport): Promise<boolean> {
  try {
    const res = await apiFetch("/api/workbench/context", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(view),
    });
    return res.ok;
  } catch {
    return false;
  }
}

export async function fetchReveal(): Promise<RevealRequest | null | undefined> {
  try {
    const res = await apiFetch("/api/workbench/context");
    if (!res.ok) return undefined;
    return ((await res.json()) as { reveal: RevealRequest | null }).reveal;
  } catch {
    return undefined;
  }
}

export interface TerminalSessionInfo {
  readonly sessionId: string;
  readonly shell: string;
  readonly cwd: string;
  readonly cols: number;
  readonly rows: number;
  readonly exited: boolean;
  readonly exitCode: number | null;
}

export interface TerminalTicket extends TerminalSessionInfo {
  readonly ticket: string;
}

export async function listTerminalSessions(): Promise<
  readonly TerminalSessionInfo[] | { readonly error: string }
> {
  try {
    const res = await apiFetch("/api/workbench/terminal/sessions");
    if (!res.ok) return { error: await refusal(res, "Could not list terminals") };
    return ((await res.json()) as { sessions: TerminalSessionInfo[] }).sessions;
  } catch {
    return { error: "Could not reach nitpickd" };
  }
}

export async function createTerminalSession(
  cols?: number,
  rows?: number,
): Promise<TerminalTicket | { readonly error: string }> {
  try {
    const res = await apiFetch("/api/workbench/terminal/sessions", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        ...(cols !== undefined ? { cols } : {}),
        ...(rows !== undefined ? { rows } : {}),
      }),
    });
    if (!res.ok) return { error: await refusal(res, "Could not start terminal") };
    return (await res.json()) as TerminalTicket;
  } catch {
    return { error: "Could not start terminal. Check your connection to nitpickd." };
  }
}

export async function attachTerminalSession(
  sessionId: string,
): Promise<TerminalTicket | { readonly error: string }> {
  try {
    const res = await apiFetch(
      `/api/workbench/terminal/sessions/${encodeURIComponent(sessionId)}/attach`,
      { method: "POST" },
    );
    if (!res.ok) return { error: await refusal(res, "Could not attach to terminal") };
    return (await res.json()) as TerminalTicket;
  } catch {
    return { error: "Could not reach nitpickd" };
  }
}

export async function deleteTerminalSession(sessionId: string): Promise<boolean> {
  try {
    const res = await apiFetch(
      `/api/workbench/terminal/sessions/${encodeURIComponent(sessionId)}`,
      { method: "DELETE", keepalive: true },
    );
    return res.ok;
  } catch {
    return false;
  }
}

export function terminalWsUrl(sessionId: string, ticket: string): string {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  const id = encodeURIComponent(sessionId);
  const q = encodeURIComponent(ticket);
  return `${proto}//${location.host}/api/workbench/terminal/ws/${id}?ticket=${q}`;
}

export interface TextSearchMatch {
  readonly relPath: string;
  readonly line: number;
  readonly col: number;
  readonly endCol: number;
  /** The line, or the part of a long one that has the match. */
  readonly lineText: string;
  /** Where the match is in `lineText`. */
  readonly mark: readonly [number, number];
}

export interface TextSearchResponse {
  readonly matches: readonly TextSearchMatch[];
  readonly truncated: boolean;
  readonly searchedFiles: number;
  /** Files were left out: there are too many, or they are too large. */
  readonly incomplete: boolean;
}

export async function searchWorkspaceText(opts: {
  readonly query: string;
  readonly caseSensitive?: boolean;
  readonly wholeWord?: boolean;
  readonly drafts?: Readonly<Record<string, string>>;
}): Promise<TextSearchResponse | { readonly error: string }> {
  try {
    const res = await apiFetch("/api/workbench/search", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        query: opts.query,
        caseSensitive: opts.caseSensitive ?? false,
        wholeWord: opts.wholeWord ?? false,
        drafts: opts.drafts ?? {},
      }),
    });
    if (!res.ok) return { error: await refusal(res, "Text search failed") };
    return (await res.json()) as TextSearchResponse;
  } catch {
    return { error: "Text search failed. Check your connection to nitpickd." };
  }
}

export interface GitFileChange {
  readonly relPath: string;
  readonly status: string;
  readonly origPath: string | null;
}

export interface GitBranchInfo {
  readonly name: string;
  readonly current: boolean;
  readonly upstream: string | null;
  readonly ahead: number;
  readonly behind: number;
}

export interface GitCommitSummary {
  readonly oid: string;
  readonly subject: string;
  readonly author: string;
  readonly relativeTime: string;
}

export interface GitStatus {
  readonly available: boolean;
  readonly isRepo: boolean;
  readonly repoRoot: string | null;
  readonly branch: string | null;
  readonly headOid: string | null;
  readonly detached: boolean;
  readonly unborn: boolean;
  readonly upstream: string | null;
  readonly ahead: number;
  readonly behind: number;
  readonly hasRemote: boolean;
  readonly staged: readonly GitFileChange[];
  readonly unstaged: readonly GitFileChange[];
  readonly untracked: readonly GitFileChange[];
  readonly conflicts: readonly GitFileChange[];
  /** Staged files outside the folder that is served. A commit takes them too. */
  readonly stagedOutside: readonly string[];
  /** A merge waits to be committed. */
  readonly merging: boolean;
  readonly branches: readonly GitBranchInfo[];
  readonly recentCommits: readonly GitCommitSummary[];
}

export interface GitDiffPayload {
  readonly relPath: string;
  readonly staged: boolean;
  readonly originalLabel: string;
  readonly modifiedLabel: string;
  readonly original: string;
  readonly modified: string;
  readonly binary: boolean;
  readonly truncated: boolean;
}

export async function fetchGitStatus(): Promise<GitStatus | { readonly error: string }> {
  try {
    const res = await apiFetch("/api/workbench/git/status");
    if (!res.ok) return { error: await refusal(res, "Could not read Git status") };
    return (await res.json()) as GitStatus;
  } catch {
    return { error: "Could not reach nitpickd" };
  }
}

export async function fetchGitDiff(
  relPath: string,
  staged: boolean,
): Promise<GitDiffPayload | { readonly error: string }> {
  try {
    const q = new URLSearchParams({ relPath, staged: String(staged) });
    const res = await apiFetch(`/api/workbench/git/diff?${q}`);
    if (!res.ok) return { error: await refusal(res, `Could not load diff for ${relPath}`) };
    return (await res.json()) as GitDiffPayload;
  } catch {
    return { error: "Could not load diff. Check your connection to nitpickd." };
  }
}

async function postGit<T>(
  subpath: string,
  body: object,
  what: string,
  timeoutMs = 30_000,
): Promise<T | { readonly error: string }> {
  try {
    const res = await apiFetch(
      `/api/workbench/git/${subpath}`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      },
      timeoutMs,
    );
    if (!res.ok) return { error: await refusal(res, what) };
    return (await res.json()) as T;
  } catch {
    return { error: `${what}. Check your connection to nitpickd.` };
  }
}

export const gitStage = (opts: { readonly relPaths?: readonly string[]; readonly all?: boolean }) =>
  postGit<{ readonly ok: true; readonly status: GitStatus }>("stage", opts, "Stage failed");

export const gitUnstage = (opts: {
  readonly relPaths?: readonly string[];
  readonly all?: boolean;
}) => postGit<{ readonly ok: true; readonly status: GitStatus }>("unstage", opts, "Unstage failed");

export const gitDiscard = (relPath: string, untracked: boolean) =>
  postGit<{ readonly ok: true; readonly status: GitStatus }>(
    "discard",
    { relPath, untracked },
    `Discard ${relPath} failed`,
  );

/** As long as nitpickd gives Git: hooks can run the project's checks. */
const LONG_GIT_MS = 310_000;

export const gitCommit = (message: string, confirmedOutside: readonly string[] = []) =>
  postGit<{
    readonly ok: true;
    readonly oid: string | null;
    readonly summary: string;
    readonly status: GitStatus;
  }>("commit", { message, confirmedOutside }, "Commit failed", LONG_GIT_MS);

export const gitSwitchBranch = (branch: string, create = false) =>
  postGit<{ readonly ok: true; readonly branch: string; readonly status: GitStatus }>(
    "branch/switch",
    { branch, create },
    create ? `Create branch ${branch} failed` : `Switch to ${branch} failed`,
  );

export const gitPull = () =>
  postGit<{ readonly ok: true; readonly output: string; readonly status: GitStatus }>(
    "pull",
    {},
    "Git pull failed",
    LONG_GIT_MS,
  );

export const gitPush = (setUpstream = false) =>
  postGit<{ readonly ok: true; readonly output: string; readonly status: GitStatus }>(
    "push",
    { setUpstream },
    "Git push failed",
    LONG_GIT_MS,
  );
