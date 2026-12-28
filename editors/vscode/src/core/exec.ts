/**
 * Thin, promise-based wrapper around the `oxo-flow` executable. vscode-free
 * so it can be exercised without an editor host.
 */
import { execFile } from "node:child_process";

/** Default CLI binary name — mirrors the `oxo-flow.executablePath` default in package.json. */
export const DEFAULT_EXECUTABLE = "oxo-flow";

export interface CliResult {
  stdout: string;
  stderr: string;
  exitCode: number | null;
  /** Set when the binary could not be launched at all (ENOENT, EACCES, …). */
  spawnError?: string;
  /**
   * Set when the child was killed before exiting — the exec timeout fired
   * (the CLI hung or the machine is overloaded) or an `onSpawn` kill was
   * requested. Distinct from a clean non-zero exit (L-14): the extension
   * must be able to say "the CLI hung" instead of reporting a generic
   * failure.
   */
  timedOut?: boolean;
}

export interface RunCliOptions {
  cwd?: string;
  timeoutMs?: number;
  onSpawn?: (kill: () => void) => void;
  /**
   * Called with the shell-quoted command line before the child spawns —
   * the single hook `oxo-flow.trace` logs every CLI invocation through.
   */
  onInvocation?: (commandLine: string) => void;
}

/** Minimal quoting for the trace line: bare words stay bare, others quoted. */
function quoteArg(arg: string): string {
  return /^[A-Za-z0-9_@%+=:,./-]+$/.test(arg) ? arg : `'${arg.replaceAll("'", "'\\''")}'`;
}

/**
 * Deterministic, copy-pasteable command line for trace logs: the executable
 * followed by each argument, quoting only what needs it.
 */
export function formatCommandLine(executable: string, args: readonly string[]): string {
  return [executable, ...args].map(quoteArg).join(" ");
}

/** Origin of a traced invocation: a spawned child or a VS Code task. */
export type InvocationKind = "cli" | "task";
type InvocationSink = (kind: InvocationKind, line: string) => void;
let invocationSink: InvocationSink | undefined;

/**
 * Install the single trace sink behind `oxo-flow.trace`. `runCli` reports
 * every spawned CLI child through it; task launches report via
 * `traceInvocation("task", …)`. No sink installed means no logging.
 */
export function setInvocationSink(sink: InvocationSink | undefined): void {
  invocationSink = sink;
}

/** Report an invocation to the trace sink (no-op when none is installed). */
export function traceInvocation(kind: InvocationKind, executable: string, args: readonly string[]): void {
  invocationSink?.(kind, formatCommandLine(executable, args));
}

export async function runCli(
  executable: string,
  args: string[],
  opts: RunCliOptions = {}
): Promise<CliResult> {
  traceInvocation("cli", executable, args);
  opts.onInvocation?.(formatCommandLine(executable, args));
  return new Promise((resolve) => {
    const child = execFile(
      executable,
      args,
      {
        cwd: opts.cwd,
        timeout: opts.timeoutMs ?? 60_000,
        maxBuffer: 16 * 1024 * 1024,
        // JSON lands on stdout uncolored anyway, but be explicit: the CLI
        // strips ANSI when NO_COLOR is set.
        env: { ...process.env, NO_COLOR: "1" },
        windowsHide: true,
      },
      (error, stdout, stderr) => {
        const err = error as (NodeJS.ErrnoException & {
          code?: number | string;
          killed?: boolean;
        }) | null;
        if (err && typeof err.code === "string") {
          resolve({ stdout: stdout.toString(), stderr: stderr.toString(), exitCode: null, spawnError: err.code });
          return;
        }
        const timedOut = Boolean(err?.killed);
        resolve({
          stdout: stdout.toString(),
          stderr: stderr.toString(),
          exitCode: typeof err?.code === "number" ? err.code : err ? 1 : 0,
          timedOut,
        });
      }
    );
    opts.onSpawn?.(() => child.kill());
  });
}

/** Last whitespace-separated token of CLI output — how `--version` reports. */
export function parseCliVersion(stdout: string): string | undefined {
  return stdout.trim().split(/\s+/).pop() || undefined;
}
