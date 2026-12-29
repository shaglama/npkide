/** Folders the file list leaves out wherever they are, and those it leaves out
 *  where a project begins. The daemon decides the second by what is beside
 *  them; here a file that is listed shows that such a folder is a usual one. */
const NEVER_LISTED = [".git", ".nitpick", "node_modules"];
const FILLED_BY_BUILDS = ["target", "build", "dist"];

/** Why a new file of the project cannot be called `name`, or null. `files` are
 *  those there are. */
export function whyNotNamed(name: string, files: readonly string[]): string | null {
  const folders = name.split("/");
  const file = folders.pop() ?? "";
  if (files.includes(name)) return `${name} exists already.`;
  if (!file || folders.some((part) => ["", ".", ".."].includes(part)))
    return "Enter a path in this project, e.g. src/main.npk.";
  if (!/\.(npk|toml|md)$/.test(file))
    return "The name ends in .npk, .toml or .md, e.g. src/main.npk.";
  if (file.endsWith(".npk") && !/^[a-zA-Z_]\w*\.npk$/.test(file))
    return "A Nitpick file is named after its module: letters, digits and _, e.g. src/main.npk.";
  const [top = ""] = folders;
  const hidden =
    folders.find((part) => NEVER_LISTED.includes(part)) ??
    (FILLED_BY_BUILDS.includes(top) && !files.some((f) => f.startsWith(`${top}/`)) ? top : null);
  return hidden ? `Files in ${hidden} are not listed here. Choose another folder.` : null;
}
