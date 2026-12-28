import * as os from "node:os";

/** Everything the report embeds about the running environment. */
export interface ReportEnvironment {
  readonly extensionVersion: string;
  readonly vscodeVersion: string;
  readonly appName: string;
  readonly appHost: string;
  readonly remoteName: string | undefined;
  readonly platform: string;
  readonly arch: string;
  readonly cliExecutable: string;
  /** `undefined` when the CLI probe failed (the binary may be missing). */
  readonly cliVersion: string | undefined;
  readonly settings: Record<string, unknown>;
}

/** Optional failure context captured at the moment the user hit a problem. */
export interface ReportContext {
  readonly lastError?: string;
  readonly outputTail?: string;
}

/**
 * Collect every contributed setting for the issue report, sorted by key.
 * `keys` comes from `package.json` `contributes.configuration.properties`,
 * so a newly added setting is included automatically (issue #1865).
 * `read` returns the effective value (`undefined` when unset).
 */
export function buildReportSettings(
  keys: readonly string[],
  read: (key: string) => unknown
): Record<string, unknown> {
  const settings: Record<string, unknown> = {};
  for (const key of [...keys].sort()) {
    const value = read(key);
    settings[key] = value === undefined ? null : value;
  }
  return settings;
}

const MAX_TAIL_CHARS = 4000;
export const ISSUE_NEW_URL = "https://github.com/Traitome/oxo-flow/issues/new";
/** GitHub silently drops very long query strings; stay well under the limit. */
const MAX_URL_CHARS = 8000;

/** Replace every occurrence of the user's home directory with `~`. */
export function maskHomeDirs(text: string, home: string = os.homedir()): string {
  if (!home) return text;
  return text.split(home).join("~");
}

/** Keep the last `maxChars` characters — log tails matter most at the end. */
export function truncateTail(text: string, maxChars: number = MAX_TAIL_CHARS): string {
  const trimmed = text.trimEnd();
  if (trimmed.length <= maxChars) return trimmed;
  return `…(truncated)\n${trimmed.slice(-maxChars)}`;
}

/**
 * Append `text` to the rolling output-channel tail, bounded to `maxLines`.
 * A non-reportable write (pipeline content: model replies, rejected drafts,
 * validation details that echo source lines) never reaches the tail — it
 * only goes to the visible output channel. Returns a new array (never
 * mutates `tail`).
 */
export function appendLogText(
  tail: readonly string[],
  text: string,
  reportable: boolean,
  maxLines: number
): readonly string[] {
  if (!reportable) return tail;
  const next = [...tail, ...text.split("\n")];
  return next.length > maxLines ? next.slice(next.length - maxLines) : next;
}

const PIPELINE_TABLE_LINE =
  /^\s*\[\[?[A-Za-z0-9_.-]+(?:\.[A-Za-z0-9_.-]+)*\]\]?\s*(?:#.*)?$/;
const PIPELINE_ASSIGNMENT = /^\s*[A-Za-z_][A-Za-z0-9_.-]*\s*=/;
const TOML_ECHO_LINE =
  /(?:^\s*\d+\s*\|.*|^\s*\|(?:\s*\^+)?\s*$|^\s*\^+\s*$|TOML parse error|^\s*"message":\s*"parse error\b)/;
const REPORTABLE_PREFIX =
  /^(?:\[ai:ide(?::|\])|\[diagnostics\]|\$ oxo-flow|Summary:|Cannot run |oxo-flow )/;

function isPipelineContentLine(line: string): boolean {
  const trimmed = line.trim();
  if (!trimmed) return false;
  if (trimmed.startsWith("Rejected draft (NOT written")) return true;
  if (PIPELINE_TABLE_LINE.test(line)) return true;
  if (PIPELINE_ASSIGNMENT.test(line)) return true;
  if (TOML_ECHO_LINE.test(line)) return true;
  return false;
}

/** Track `[`/`]` depth across the lines of a multi-line TOML array value. */
function bracketDepthDelta(line: string, depth: number): number {
  let next = depth;
  for (const ch of line) {
    if (ch === "[") next += 1;
    else if (ch === "]") next = Math.max(0, next - 1);
  }
  return next;
}

/**
 * Structural filter applied to the output-channel tail before it is attached
 * to an issue report: drops `.oxoflow` TOML lines (table headers, key
 * assignments, parse-error source echoes) and everything inside a rejected
 * draft block, rendering each run of dropped lines as one placeholder.
 * Ordinary diagnostic lines (`[diagnostics] ...`, `E005: ...`, `Summary: ...`,
 * `[ai:ide] ...`) pass through untouched. Idempotent.
 */
export function redactPipelineContent(tail: string): string {
  const out: string[] = [];
  let redacted = 0;
  let inDraft = false;
  let arrayDepth = 0;
  const flush = (): void => {
    if (redacted > 0) {
      out.push(`[redacted ${redacted} lines: may contain pipeline content]`);
      redacted = 0;
    }
  };
  for (const line of tail.split("\n")) {
    const trimmed = line.trim();
    if (inDraft && REPORTABLE_PREFIX.test(trimmed)) inDraft = false;
    if (trimmed.startsWith("Rejected draft (NOT written")) inDraft = true;
    const isContent = inDraft || isPipelineContentLine(line) || arrayDepth > 0;
    if (isContent) {
      arrayDepth = bracketDepthDelta(line, arrayDepth);
      redacted += 1;
      continue;
    }
    flush();
    out.push(line);
  }
  flush();
  return out.join("\n");
}

/**
 * Render the markdown issue body. Pure (no VS Code imports) so the masking
 * and section layout stay unit-tested; `home` is injectable for tests.
 */
export function buildIssueBody(
  env: ReportEnvironment,
  context: ReportContext = {},
  home: string = os.homedir()
): string {
  const settings = Object.entries(env.settings)
    .map(([key, value]) => `- \`${key}\`: \`${maskHomeDirs(JSON.stringify(value), home)}\``)
    .join("\n");
  const lines = [
    "### Environment",
    "",
    `- Extension: oxo-flow v${env.extensionVersion}`,
    `- VS Code: ${env.vscodeVersion} — ${env.appName} (host: ${env.appHost})`,
    `- Platform: ${env.platform}/${env.arch}${env.remoteName ? ` — remote: ${env.remoteName}` : ""}`,
    `- CLI: \`${maskHomeDirs(env.cliExecutable, home)}\`${env.cliVersion ? ` — v${env.cliVersion}` : " — not runnable"}`,
    "",
    "### Settings",
    "",
    settings || "- (all defaults)",
  ];
  if (context.lastError) {
    lines.push("", "### Error at report time", "", "```", maskHomeDirs(context.lastError, home), "```");
  }
  if (context.outputTail) {
    const tail = maskHomeDirs(truncateTail(redactPipelineContent(context.outputTail)), home);
    lines.push("", "### Output channel tail", "", "```", tail, "```");
  }
  lines.push(
    "",
    "### Steps to reproduce",
    "",
    "1. ",
    "",
    "**Expected behavior:** ",
    "",
    "**Actual behavior:** ",
    "",
    "<!-- Prefilled by `oxo-flow: Report Issue`. Please review everything above before submitting — it contains machine and path details. -->"
  );
  return lines.join("\n");
}

/**
 * Issue title + body as a ready-to-open GitHub URL. Returns null when the
 * body is too long for a query string (callers fall back to the clipboard).
 *
 * The result must be handed to `env.openExternal` as a plain string — it is
 * already fully encoded, and `Uri.parse` would re-decode the query before the
 * open pipeline re-encodes it (corrupting `###` to `%23%23%23` and cutting
 * the value at the first `&`).
 */
export function buildIssueUrl(body: string, title = "[vscode] "): string | null {
  const url = `${ISSUE_NEW_URL}?title=${encodeURIComponent(title)}&body=${encodeURIComponent(body)}`;
  return url.length > MAX_URL_CHARS ? null : url;
}
