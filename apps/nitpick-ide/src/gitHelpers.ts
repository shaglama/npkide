import type { GitStatus } from "./apiClient.js";

export function gitStatusLabel(code: string): string {
  switch (code) {
    case "M":
      return "Modified";
    case "A":
      return "Added";
    case "D":
      return "Deleted";
    case "R":
      return "Renamed";
    case "C":
      return "Copied";
    case "?":
      return "Untracked";
    default:
      return code.length === 2 ? "Conflict" : code;
  }
}

export function gitStatusBadgeClass(code: string): string {
  if (code === "A" || code === "?") return "npk-git-badge-add";
  if (code === "D") return "npk-git-badge-del";
  if (code === "M" || code === "R" || code === "C") return "npk-git-badge-mod";
  return "npk-git-badge-conflict";
}

export function totalGitChanges(status: GitStatus | null): number {
  if (!status || !status.isRepo) return 0;
  const paths = new Set<string>();
  for (const list of [status.staged, status.unstaged, status.untracked, status.conflicts]) {
    for (const item of list) paths.add(item.relPath);
  }
  return paths.size;
}

export function branchDisplayName(status: GitStatus): string {
  if (status.detached) {
    return status.headOid ? `detached @ ${status.headOid}` : "detached HEAD";
  }
  return status.branch ?? "HEAD";
}

export function splitFilePath(relPath: string): { readonly name: string; readonly dir: string } {
  const cut = relPath.lastIndexOf("/");
  if (cut < 0) return { name: relPath, dir: "" };
  return { name: relPath.slice(cut + 1), dir: relPath.slice(0, cut) };
}

/** Highest-priority single-character Git status badge per file for the Explorer tree. */
export function gitFileStatusMap(status: GitStatus | null): Readonly<Record<string, string>> {
  if (!status || !status.isRepo) return {};
  const map: Record<string, string> = {};
  for (const item of status.untracked) map[item.relPath] = "?";
  for (const item of status.staged) map[item.relPath] = item.status.slice(0, 1) || "M";
  for (const item of status.unstaged) map[item.relPath] = item.status.slice(0, 1) || "M";
  for (const item of status.conflicts) map[item.relPath] = "!";
  return map;
}
