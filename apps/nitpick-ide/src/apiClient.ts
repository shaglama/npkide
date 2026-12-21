import type {
  BorrowRangesResponse,
  CompilerDiagnostic,
  DocCard,
  DualOptDiffResponse,
  FailsafePathsResponse,
  LimitInferenceResponse,
  NitpickIdeConfigV1,
  PackageGraphResponse,
  ProofStatusResponse,
} from "@nitpick/protocol";
import type {
  DoctorEntry,
  OfflineDocsExample,
  UiChatMessage,
  UiDiffProposal,
} from "@nitpick/ui-views";

export interface AnalyzePayload {
  readonly cleanExit: boolean;
  readonly diagnostics: readonly CompilerDiagnostic[];
  readonly quickfixes: readonly {
    readonly code: string;
    readonly title: string;
    readonly edits: readonly {
      readonly range: {
        readonly startLine: number;
        readonly startCol: number;
        readonly endLine: number;
        readonly endCol: number;
      };
      readonly newText: string;
    }[];
  }[];
  readonly failsafe?: FailsafePathsResponse | null;
  readonly borrows?: BorrowRangesResponse | null;
  readonly limits?: LimitInferenceResponse | null;
  readonly proofStatus?: ProofStatusResponse | null;
  readonly packageGraph?: PackageGraphResponse | null;
}

export async function fetchDoctor(): Promise<Record<string, DoctorEntry> | null> {
  try {
    const res = await fetch("/api/workbench/doctor");
    if (!res.ok) return null;
    return (await res.json()) as Record<string, DoctorEntry>;
  } catch {
    return null;
  }
}

export async function fetchFiles(): Promise<{
  workspaceRoot: string;
  files: string[];
} | null> {
  try {
    const res = await fetch("/api/workbench/files");
    if (!res.ok) return null;
    return (await res.json()) as { workspaceRoot: string; files: string[] };
  } catch {
    return null;
  }
}

export async function fetchFile(relPath: string): Promise<string | null> {
  try {
    const res = await fetch(
      `/api/workbench/file?relPath=${encodeURIComponent(relPath)}`,
    );
    if (!res.ok) return null;
    const data = (await res.json()) as { content: string };
    return data.content;
  } catch {
    return null;
  }
}

export async function saveFile(
  relPath: string,
  content: string,
  saveToDisk: boolean,
): Promise<boolean> {
  try {
    const res = await fetch("/api/workbench/file", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ relPath, content, saveToDisk }),
    });
    return res.ok;
  } catch {
    return false;
  }
}

export async function formatCode(
  content: string,
): Promise<{ formattedText: string; changed: boolean } | { error: string }> {
  try {
    const res = await fetch("/api/workbench/format", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ content }),
    });
    if (!res.ok) {
      const err = (await res.json()) as { error?: string };
      return { error: err.error ?? "format failed" };
    }
    return (await res.json()) as { formattedText: string; changed: boolean };
  } catch {
    return { error: "nitpickd backend unreachable" };
  }
}

export async function analyzeCode(
  relPath: string,
  content: string,
  runObligations = false,
): Promise<AnalyzePayload | null> {
  try {
    const res = await fetch("/api/workbench/analyze", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ relPath, content, runObligations }),
    });
    if (!res.ok) return null;
    return (await res.json()) as AnalyzePayload;
  } catch {
    return null;
  }
}

export async function searchDocs(query: string): Promise<{
  hits: DocCard[];
  examples: OfflineDocsExample[];
} | null> {
  try {
    const res = await fetch(`/api/workbench/docs?q=${encodeURIComponent(query)}`);
    if (!res.ok) return null;
    return (await res.json()) as { hits: DocCard[]; examples: OfflineDocsExample[] };
  } catch {
    return null;
  }
}

export async function runDualOpt(relPath: string): Promise<DualOptDiffResponse | null> {
  try {
    const res = await fetch("/api/workbench/diffopt", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ relPath }),
    });
    if (!res.ok) return null;
    return (await res.json()) as DualOptDiffResponse;
  } catch {
    return null;
  }
}

export async function fetchChat(threadId = "default"): Promise<{
  messages: UiChatMessage[];
  proposals: UiDiffProposal[];
} | null> {
  try {
    const res = await fetch(`/api/workbench/chat?threadId=${encodeURIComponent(threadId)}`);
    if (!res.ok) return null;
    return (await res.json()) as {
      messages: UiChatMessage[];
      proposals: UiDiffProposal[];
    };
  } catch {
    return null;
  }
}

export async function postChat(markdown: string, threadId = "default"): Promise<boolean> {
  try {
    const res = await fetch("/api/workbench/chat", {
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
): Promise<boolean> {
  try {
    const action = approve ? "approve" : "reject";
    const res = await fetch(
      `/api/workbench/proposals/${encodeURIComponent(proposalId)}/${action}`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({}),
      },
    );
    return res.ok;
  } catch {
    return false;
  }
}

export async function fetchConfig(): Promise<NitpickIdeConfigV1 | null> {
  try {
    const res = await fetch("/api/workbench/config");
    if (!res.ok) return null;
    return (await res.json()) as NitpickIdeConfigV1;
  } catch {
    return null;
  }
}

export async function patchConfig(tomlPatch: string): Promise<NitpickIdeConfigV1 | null> {
  try {
    const res = await fetch("/api/workbench/config", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ toml_patch: tomlPatch }),
    });
    if (!res.ok) return null;
    return (await res.json()) as NitpickIdeConfigV1;
  } catch {
    return null;
  }
}

export async function fetchOllamaModels(): Promise<string[]> {
  try {
    const res = await fetch("/api/workbench/ollama");
    if (!res.ok) return [];
    const data = (await res.json()) as { models: string[] };
    return data.models;
  } catch {
    return [];
  }
}
