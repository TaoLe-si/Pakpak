import type { EntryInfo } from "./types";

function includesPath(paths: ReadonlySet<string>, path: string): boolean {
  while (!paths.has(path)) {
    const slash = path.lastIndexOf("/");
    if (slash < 0) return false;
    path = path.slice(0, slash);
  }
  return true;
}

// Match the engine's extraction scope, including descendants hidden by a
// search filter. Selecting both a directory and a child counts the file once.
export function summarizeSelection(
  entries: readonly EntryInfo[],
  paths: ReadonlySet<string>,
  innerPrefix = "",
) {
  let bytes = 0;
  let files = 0;
  let encrypted = false;
  const prefix = innerPrefix ? innerPrefix + "/" : "";
  for (const entry of entries) {
    if (entry.isDir) continue;
    if (paths.size ? !includesPath(paths, entry.path) : !entry.path.startsWith(prefix)) continue;
    bytes += entry.size;
    files++;
    encrypted ||= entry.encrypted;
  }
  return { bytes, files, encrypted };
}
