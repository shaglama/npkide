export interface FileDiagnosticCount {
  readonly errors: number;
  readonly warnings: number;
}

export interface TreeNode {
  readonly kind: "dir" | "file";
  readonly name: string;
  readonly path: string;
  readonly depth: number;
  readonly children: readonly TreeNode[];
  /** True for an unsaved file, or a folder containing an unsaved file. */
  readonly dirty: boolean;
  /** True for an unsaved draft that has not been written to disk yet. */
  readonly scratch: boolean;
  readonly errors: number;
  readonly warnings: number;
  /** Single-character Git status badge (`M`, `A`, `D`, `R`, `?`, `!`) for changed files. */
  readonly gitStatus?: string;
  /** True for a Git-changed file, or a folder containing Git changes. */
  readonly gitChanged: boolean;
}

export interface BuildTreeInput {
  readonly files: readonly string[];
  readonly dirs: readonly string[];
  readonly drafts?: readonly string[];
  readonly scratchPaths?: readonly string[];
  readonly diagnostics?: Readonly<Record<string, FileDiagnosticCount>>;
  readonly gitStatuses?: Readonly<Record<string, string>>;
}

interface MutableDir {
  readonly name: string;
  readonly path: string;
  readonly dirs: Map<string, MutableDir>;
  readonly files: Map<string, string>;
}

function makeDir(name: string, path: string): MutableDir {
  return { name, path, dirs: new Map(), files: new Map() };
}

function ensureDir(root: MutableDir, parts: readonly string[]): MutableDir {
  let cur = root;
  let prefix = "";
  for (const part of parts) {
    if (!part) continue;
    prefix = prefix ? `${prefix}/${part}` : part;
    let next = cur.dirs.get(part);
    if (!next) {
      next = makeDir(part, prefix);
      cur.dirs.set(part, next);
    }
    cur = next;
  }
  return cur;
}

function compareNames(a: string, b: string): number {
  const lowerA = a.toLowerCase();
  const lowerB = b.toLowerCase();
  if (lowerA !== lowerB) return lowerA < lowerB ? -1 : 1;
  return a < b ? -1 : a > b ? 1 : 0;
}

/** Ancestor directory paths for `relPath`, outermost first (`src/a/b.npk` -> `["src", "src/a"]`). */
export function ancestorDirs(relPath: string): string[] {
  const parts = relPath.split("/").filter(Boolean);
  parts.pop();
  const out: string[] = [];
  let cur = "";
  for (const part of parts) {
    cur = cur ? `${cur}/${part}` : part;
    out.push(cur);
  }
  return out;
}

/** Builds a sorted hierarchical tree from flat workspace file/folder lists. */
export function buildFileTree({
  files,
  dirs,
  drafts = [],
  scratchPaths = [],
  diagnostics = {},
  gitStatuses = {},
}: BuildTreeInput): readonly TreeNode[] {
  const root = makeDir("", "");
  const draftSet = new Set(drafts);
  const scratchSet = new Set(scratchPaths);

  for (const dir of dirs) {
    ensureDir(root, dir.split("/").filter(Boolean));
  }
  for (const rel of new Set([...files, ...drafts, ...scratchPaths])) {
    const parts = rel.split("/").filter(Boolean);
    const name = parts.pop();
    if (!name) continue;
    const parent = ensureDir(root, parts);
    parent.files.set(name, rel);
  }

  function finalize(dir: MutableDir, depth: number): TreeNode[] {
    const dirNodes: TreeNode[] = [...dir.dirs.values()]
      .sort((a, b) => compareNames(a.name, b.name))
      .map((child) => {
        const children = finalize(child, depth + 1);
        const dirty = children.some((c) => c.dirty);
        const gitChanged = children.some((c) => c.gitChanged);
        const errors = children.reduce((sum, c) => sum + c.errors, 0);
        const warnings = children.reduce((sum, c) => sum + c.warnings, 0);
        return {
          kind: "dir" as const,
          name: child.name,
          path: child.path,
          depth,
          children,
          dirty,
          scratch: false,
          errors,
          warnings,
          gitChanged,
        };
      });

    const fileNodes: TreeNode[] = [...dir.files.entries()]
      .sort(([a], [b]) => compareNames(a, b))
      .map(([name, path]) => {
        const diag = diagnostics[path];
        const gitStatus = gitStatuses[path];
        return {
          kind: "file" as const,
          name,
          path,
          depth,
          children: [],
          dirty: draftSet.has(path),
          scratch: scratchSet.has(path),
          errors: diag?.errors ?? 0,
          warnings: diag?.warnings ?? 0,
          ...(gitStatus ? { gitStatus } : {}),
          gitChanged: Boolean(gitStatus),
        };
      });

    return [...dirNodes, ...fileNodes];
  }

  return finalize(root, 0);
}

/** Filters a tree by case-insensitive substring match on path/name. */
export function filterFileTree(
  nodes: readonly TreeNode[],
  query: string,
): readonly TreeNode[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return nodes;
  const out: TreeNode[] = [];
  for (const node of nodes) {
    const selfMatches =
      node.name.toLowerCase().includes(needle) || node.path.toLowerCase().includes(needle);
    if (node.kind === "file") {
      if (selfMatches) out.push(node);
      continue;
    }
    if (selfMatches) {
      out.push(node);
    } else {
      const kept = filterFileTree(node.children, needle);
      if (kept.length) out.push({ ...node, children: kept });
    }
  }
  return out;
}

/** Flattens visible rows in display order, respecting `expanded` unless `forceExpand`. */
export function flattenVisibleTree(
  nodes: readonly TreeNode[],
  expanded: ReadonlySet<string>,
  forceExpand = false,
): readonly TreeNode[] {
  const out: TreeNode[] = [];
  function walk(list: readonly TreeNode[]) {
    for (const node of list) {
      out.push(node);
      if (node.kind === "dir" && (forceExpand || expanded.has(node.path))) {
        walk(node.children);
      }
    }
  }
  walk(nodes);
  return out;
}

/** Computes the destination path when dropping `fromPath` into `targetDir`
 *  (`""` for the workspace root), or `null` when the drop is a no-op or invalid. */
export function dropDestination(
  fromPath: string,
  fromKind: "file" | "dir",
  targetDir: string,
): string | null {
  const parts = fromPath.split("/").filter(Boolean);
  const name = parts.pop();
  if (!name) return null;
  const currentParent = parts.join("/");
  if (currentParent === targetDir) return null;
  if (fromKind === "dir" && (targetDir === fromPath || targetDir.startsWith(`${fromPath}/`))) {
    return null;
  }
  return targetDir ? `${targetDir}/${name}` : name;
}
