/**
 * vscode-free formatter driver (issue #1861): stages the buffer in a temp
 * directory, runs `oxo-flow format`, and returns the formatted text. Every
 * failure — including a temp-dir creation failure that used to throw outside
 * the provider's try/catch — comes back as `{ ok: false, error }`, so callers
 * can always report it through the standard error path.
 */
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { formatArgs } from "./cliArgs";
import { runCli, type CliResult } from "./exec";

export interface FormatRunOptions {
  /** Directory under which the temp workspace is created (default: os tmpdir). */
  readonly tmpRoot?: string;
  /** Test seam; defaults to the real `runCli`. */
  readonly run?: (executable: string, args: string[], opts: { cwd?: string; timeoutMs?: number }) => Promise<CliResult>;
  readonly timeoutMs?: number;
  /** Checked after temp-dir creation; a cancelled format cleans up and returns cancelled. */
  readonly isCancelled?: () => boolean;
}

export type FormatRunResult =
  | { readonly ok: true; readonly text: string }
  | { readonly ok: false; readonly error: string }
  | { readonly ok: false; readonly cancelled: true };

function tail(text: string, lines = 3): string {
  const parts = text.split("\n").filter(Boolean);
  return parts.slice(-lines).join(" ");
}

export async function runFormat(
  executable: string,
  documentText: string,
  opts: FormatRunOptions = {}
): Promise<FormatRunResult> {
  let dir: string | undefined;
  try {
    dir = await mkdtemp(join(opts.tmpRoot ?? tmpdir(), "oxoflow-format-"));
    const input = join(dir, "in.oxoflow");
    const output = join(dir, "out.oxoflow");
    await writeFile(input, documentText, "utf8");
    if (opts.isCancelled?.()) return { ok: false, cancelled: true };
    const run = opts.run ?? runCli;
    const res = await run(executable, formatArgs(input, output), {
      cwd: dir,
      timeoutMs: opts.timeoutMs ?? 30_000,
    });
    if (res.spawnError) {
      return { ok: false, error: `cannot run ${executable}: ${res.spawnError}` };
    }
    if (res.timedOut) {
      return { ok: false, error: "oxo-flow format timed out after 30s — the CLI hung or the machine is overloaded" };
    }
    if (res.exitCode !== 0) {
      return { ok: false, error: `oxo-flow format failed (exit ${res.exitCode}): ${tail(res.stderr)}` };
    }
    const text = await readFile(output, "utf8");
    return { ok: true, text };
  } catch (e) {
    return { ok: false, error: e instanceof Error ? e.message : String(e) };
  } finally {
    if (dir) await rm(dir, { recursive: true, force: true }).catch(() => undefined);
  }
}
