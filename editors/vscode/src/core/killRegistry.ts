/**
 * Per-document registry of in-flight CLI child kill handles.
 *
 * Diagnostics run `validate` and `lint` concurrently for the same document
 * (issue #1857), so a single slot per document leaked the first child when
 * the second registered — a superseding run then only killed one of them.
 * A generation token makes registration and supersession atomic: handles
 * registered under a stale token are killed immediately instead of being
 * stored or lost.
 */
export class KillRegistry {
  private readonly current = new Map<string, { token: number; kills: Set<() => void> }>();
  private nextToken = 1;

  /** Start a new generation for `key`, killing every handle of the previous one. */
  begin(key: string): number {
    const previous = this.current.get(key);
    if (previous) for (const kill of previous.kills) kill();
    const token = this.nextToken++;
    this.current.set(key, { token, kills: new Set() });
    return token;
  }

  /**
   * Register a child's kill handle under `token`. When `token` is no longer
   * the current generation for `key` the child already spawned, so it is
   * killed right away (never stored, never leaked).
   */
  add(key: string, token: number, kill: () => void): void {
    const entry = this.current.get(key);
    if (!entry || entry.token !== token) {
      kill();
      return;
    }
    entry.kills.add(kill);
  }

  /** Kill and forget the current generation for `key` (cancel / close). */
  cancel(key: string): void {
    const entry = this.current.get(key);
    if (!entry) return;
    this.current.delete(key);
    for (const kill of entry.kills) kill();
  }

  /**
   * Whether `token` is still the live generation for `key` — true until a
   * newer `begin` supersedes it or `cancel`/`dispose` removes it.
   */
  isCurrent(key: string, token: number): boolean {
    return this.current.get(key)?.token === token;
  }

  /**
   * Release the handles of a completed generation without killing them (the
   * children already exited). A stale token is ignored — a newer generation
   * owns the slot.
   */
  finish(key: string, token: number): void {
    if (this.isCurrent(key, token)) this.current.delete(key);
  }

  /** Kill every handle of every generation (dispose). */
  dispose(): void {
    for (const key of [...this.current.keys()]) this.cancel(key);
  }

  /** Number of tracked handles for `key` — test seam. */
  size(key: string): number {
    return this.current.get(key)?.kills.size ?? 0;
  }
}
