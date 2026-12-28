/**
 * Checkpoint picker ordering (issue #1866): newest first, deterministic tie
 * break on path. Pure so the sort is unit-tested without a VS Code host.
 */
export interface CheckpointEntry {
  readonly path: string;
  readonly mtimeMs: number;
}

/** Sort entries newest-first; equal mtimes fall back to path order. */
export function sortByMtimeDesc<T extends { path: string; mtimeMs: number }>(entries: readonly T[]): T[] {
  return [...entries].sort((a, b) => {
    if (b.mtimeMs !== a.mtimeMs) return b.mtimeMs - a.mtimeMs;
    return a.path < b.path ? -1 : a.path > b.path ? 1 : 0;
  });
}
