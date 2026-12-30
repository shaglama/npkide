/** Folders the file list leaves out wherever they are, and those it leaves out
 *  where a project begins. The daemon decides the second by what is beside
 *  them; here a file or folder that is listed shows that such a folder is a usual one. */
const NEVER_LISTED = [".git", ".nitpick", "node_modules"];
const FILLED_BY_BUILDS = ["target", "build", "dist"];
const CONTROL_CHAR = /[\0-\x1f\x7f]/;

function hiddenFolder(
  folders: readonly string[],
  files: readonly string[],
  dirs: readonly string[],
): string | null {
  const forbidden = folders.find((part) => NEVER_LISTED.includes(part));
  if (forbidden) return forbidden;
  const [top = ""] = folders;
  if (
    FILLED_BY_BUILDS.includes(top) &&
    !files.some((f) => f.startsWith(`${top}/`)) &&
    !dirs.some((d) => d === top || d.startsWith(`${top}/`))
  ) {
    return top;
  }
  return null;
}

/** A folder may exist only in the editor, through a never-saved child. */
function occupied(
  name: string,
  files: readonly string[],
  dirs: readonly string[],
  ignore?: string,
): boolean {
  return (
    dirs.includes(name) ||
    files.some((file) => file !== ignore && (file === name || file.startsWith(`${name}/`)))
  );
}

function badSegments(parts: readonly string[]): boolean {
  return parts.some(
    (part) => part === "" || part === "." || part === ".." || part.includes("\\") || CONTROL_CHAR.test(part),
  );
}

/** Why a new or renamed file cannot be called `name`, or null. */
export function whyNotNamed(
  name: string,
  files: readonly string[],
  dirs: readonly string[] = [],
  opts?: { readonly ignorePath?: string },
): string | null {
  const ignore = opts?.ignorePath;
  const parts = name.split("/");
  if (badSegments(parts)) return "Enter a path in this project, e.g. src/main.npk.";
  const file = parts.at(-1) ?? "";
  if (name !== ignore && occupied(name, files, dirs, ignore)) {
    return `${name} exists already.`;
  }
  // Cannot place a file beneath an existing regular file.
  for (let i = 1; i < parts.length; i += 1) {
    const ancestor = parts.slice(0, i).join("/");
    if (ancestor !== ignore && files.includes(ancestor)) {
      return `${ancestor} is a file, not a folder.`;
    }
  }
  if (file.endsWith(".npk") && !/^[a-zA-Z_]\w*\.npk$/.test(file)) {
    return "A Nitpick file is named after its module: letters, digits and _, e.g. src/main.npk.";
  }
  const hidden = hiddenFolder(parts, files, dirs);
  return hidden ? `Files in ${hidden} are not listed here. Choose another folder.` : null;
}

/** Why a new or renamed folder cannot be called `name`, or null. */
export function whyNotFolder(
  name: string,
  files: readonly string[],
  dirs: readonly string[] = [],
  opts?: { readonly ignorePath?: string },
): string | null {
  const ignore = opts?.ignorePath;
  const parts = name.split("/");
  if (badSegments(parts)) return "Enter a folder path in this project, e.g. src/math.";
  if (ignore && name.startsWith(`${ignore}/`)) {
    return `Cannot move ${ignore} inside itself.`;
  }
  if (name !== ignore && occupied(name, files, dirs, ignore)) {
    return `${name} exists already.`;
  }
  for (let i = 1; i < parts.length; i += 1) {
    const ancestor = parts.slice(0, i).join("/");
    if (ancestor !== ignore && files.includes(ancestor)) {
      return `${ancestor} is a file, not a folder.`;
    }
  }
  const hidden = hiddenFolder(parts, files, dirs);
  return hidden ? `Folders in ${hidden} are not listed here. Choose another name.` : null;
}
