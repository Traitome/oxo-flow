/**
 * Pure finding extraction for background diagnostics (issue #1859): turns
 * the settled `validate` / `lint` CLI results into normalized findings.
 *
 * vscode-free so the spawn-failure and unparseable-output paths stay
 * unit-testable. A CLI that cannot be launched produces ONE `CLI_MISSING`
 * finding (severity error — nothing was validated) instead of leaving the
 * Problems panel silently empty; the lint copy is dropped by
 * `dedupeFindings` (same code/message/rule).
 */
import type { CliResult } from "./exec";
import {
  findingsFromLint,
  findingsFromValidate,
  parseReport,
  type Finding,
} from "./jsonReport";

export const CLI_MISSING_CODE = "CLI_MISSING";
export const CLI_OUTPUT_CODE = "CLI_OUTPUT";

/** Result slice `collectFindings` needs (a resolved `CliResult` or null). */
export type SettledLike = { ok: true; value: CliResult | null } | { ok: false; reason: unknown };

function missingCliFinding(executable: string, spawnError: string): Finding {
  return {
    severity: "error",
    code: CLI_MISSING_CODE,
    message: `could not run oxo-flow: ${spawnError}`,
    rule: null,
    suggestion:
      "Set oxo-flow.executablePath to a working oxo-flow binary, or install it on your PATH.",
    source: "validate",
  };
}

/** Human-output fallback when the JSON document cannot be recovered. */
export function unparseableFinding(
  command: string,
  res: { stderr: string; exitCode: number | null } | null
): Finding {
  const detail = res?.stderr.split("\n").filter(Boolean).slice(-3).join(" ") ?? "CLI invocation failed";
  return {
    severity: "error",
    code: CLI_OUTPUT_CODE,
    message: `could not parse oxo-flow ${command} output (exit ${res?.exitCode ?? "?"}): ${detail}`,
    rule: null,
    suggestion: `Run \`oxo-flow ${command} --json\` in a terminal to see the raw output; also check oxo-flow.executablePath.`,
    source: "validate",
  };
}

/**
 * Turn the two CLI results into findings (shared by file and snapshot runs).
 * `log` receives trace lines only; findings are the contract with the user.
 */
export function collectFindings(
  validateRes: SettledLike,
  lintRes: SettledLike,
  executable: string,
  log: (msg: string) => void
): Finding[] {
  const findings: Finding[] = [];
  const handle = (command: "validate" | "lint", res: CliResult): void => {
    if (res.spawnError) {
      log(`[diagnostics] cannot run ${executable}: ${res.spawnError}`);
      // One CLI_MISSING entry is enough: both commands fail with the same
      // spawn error, so the second copy would only duplicate the Problems
      // panel entry (dedupeFindings collapses it anyway).
      if (!findings.some((f) => f.code === CLI_MISSING_CODE)) {
        findings.push(missingCliFinding(executable, res.spawnError));
      }
      return;
    }
    try {
      const report = parseReport(res.stdout);
      if (command === "validate" && report.command === "validate") {
        findings.push(...findingsFromValidate(report));
      } else if (command === "lint" && report.command === "lint") {
        findings.push(...findingsFromLint(report));
      } else {
        log(`[diagnostics] ${command} returned an unexpected report command: ${report.command}`);
        findings.push(unparseableFinding(command, res));
      }
    } catch (e) {
      log(`[diagnostics] ${command} parse failure: ${e instanceof Error ? e.message : String(e)}`);
      findings.push(unparseableFinding(command, res));
    }
  };

  if (validateRes.ok) handle("validate", validateRes.value ?? { stdout: "", stderr: "", exitCode: null });
  else {
    log(`[diagnostics] validate failed: ${String(validateRes.reason)}`);
    findings.push(unparseableFinding("validate", null));
  }
  if (lintRes.ok && lintRes.value) handle("lint", lintRes.value);
  return findings;
}

/** VS Code `Diagnostic.code` is `string | number | {value}`. */
export interface DiagnosticLike {
  readonly code?: unknown;
  readonly message: string;
}

/** Code as a plain string (handles `{value}` objects from VS Code). */
export function diagnosticCodeString(code: unknown): string {
  if (typeof code === "string") return code;
  if (typeof code === "number") return String(code);
  if (code && typeof code === "object" && "value" in code) {
    const value = (code as { value?: unknown }).value;
    return value === undefined ? "" : String(value);
  }
  return "";
}

/**
 * Whether a diagnostic should offer the "Set CLI executable path" quick fix:
 * either the CLI output could not be parsed, or the CLI could not be run at
 * all (`CLI_MISSING`, or the legacy message match).
 */
export function offersExecutablePathFix(diag: DiagnosticLike): boolean {
  if (diagnosticCodeString(diag.code) === CLI_MISSING_CODE) return true;
  return diag.message.includes("could not parse") || diag.message.includes("could not run oxo-flow");
}
