/**
 * Parsers for the machine-readable (`--json`) reports of `oxo-flow validate`
 * and `oxo-flow lint`. The shapes mirror the serde_json documents produced by
 * `crates/oxo-flow-cli/src/commands/quality.rs` — keep in sync with that file
 * (the unit tests pin the field names).
 */

export type Severity = "error" | "warning" | "info";

/** {code, message, rule, suggestion} — validate errors and lint diagnostics. */
export interface RawDiagnostic {
  code: string;
  message: string;
  rule: string | null;
  suggestion: string | null;
}

export interface ValidateReport {
  command: "validate";
  workflow: string;
  valid: boolean;
  rules: number;
  dependencies: number;
  errors: RawDiagnostic[];
  missing_inputs: string[];
}

export interface LintReport {
  command: "lint";
  workflow: string;
  strict: boolean;
  diagnostics: (RawDiagnostic & { severity: Severity })[];
  error_count: number;
  warning_count: number;
  info_count: number;
  passed: boolean;
}

export type Report = ValidateReport | LintReport;

/** Thrown when the CLI output is not the expected JSON document. */
export class ReportParseError extends Error {
  constructor(message: string, public override readonly cause?: unknown) {
    super(message);
    this.name = "ReportParseError";
  }
}
export function parseReport(stdout: string): Report {
  const start = stdout.indexOf("{");
  if (start < 0) {
    throw new ReportParseError("CLI produced no JSON document on stdout");
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(stdout.slice(start));
  } catch (e) {
    throw new ReportParseError("CLI output is not valid JSON", e);
  }
  if (typeof parsed !== "object" || parsed === null) {
    throw new ReportParseError("CLI JSON is not an object");
  }
  const command = (parsed as { command?: unknown }).command;
  if (command === "validate") return parsed as ValidateReport;
  if (command === "lint") return parsed as LintReport;
  throw new ReportParseError(`unexpected CLI report command: ${String(command)}`);
}

/** Normalized finding positioned later by the diagnostics provider. */
export interface Finding {
  severity: Severity;
  code: string;
  message: string;
  rule: string | null;
  suggestion: string | null;
  source: "validate" | "lint";
}

export function findingsFromValidate(r: ValidateReport): Finding[] {
  const findings: Finding[] = r.errors.map((e) => ({
    severity: "error" as const,
    code: e.code,
    message: e.message,
    rule: e.rule ?? null,
    suggestion: e.suggestion ?? null,
    source: "validate" as const,
  }));
  for (const input of r.missing_inputs ?? []) {
    findings.push({
      severity: "warning",
      code: "MISSING_INPUT",
      message: `input file does not exist: ${input}`,
      rule: null,
      suggestion: "Create the file or fix the path (paths resolve relative to the pipeline's directory).",
      source: "validate",
    });
  }
  return findings;
}

export function findingsFromLint(r: LintReport): Finding[] {
  return r.diagnostics.map((d) => ({
    severity: d.severity,
    code: d.code,
    message: d.message,
    rule: d.rule ?? null,
    suggestion: d.suggestion ?? null,
    source: "lint" as const,
  }));
}

/**
 * Refusal finding for an unsaved buffer that could not be staged for the CLI.
 * It is deliberately NOT a stale result: nothing is read from the saved file,
 * so the user is told to save instead of being shown disk-based findings.
 */
export function saveFirstFinding(reason: string): Finding {
  return {
    severity: "warning",
    code: "UNSAVED",
    message: `Unsaved changes — oxo-flow could not analyze the in-editor buffer (${reason}) and did NOT fall back to the saved file. Save the document (Cmd/Ctrl+S) to refresh diagnostics against what you see.`,
    rule: null,
    suggestion: "Save the document, then re-run validation.",
    source: "validate",
  };
}

const LINT_MISSING_INPUT = /^input (?:file|directory) '(.*)' does not exist$/;
const E010_QUOTED_PATH = /'(.*)'/;

/** Path from a validate MISSING_INPUT finding, or null when absent. */
function missingInputPath(f: Finding): string | null {
  if (f.code !== "MISSING_INPUT") return null;
  const prefix = "input file does not exist: ";
  return f.message.startsWith(prefix) ? f.message.slice(prefix.length) : null;
}

/** Path from a lint W020 finding, or null when the message is not one. */
function lintMissingInputPath(f: Finding): string | null {
  if (f.code !== "W020") return null;
  return LINT_MISSING_INPUT.exec(f.message)?.[1] ?? null;
}

/**
 * Validate and lint intentionally overlap (lint re-runs the format checks), so
 * running both produces duplicates. Two findings are the same when code,
 * message and rule agree — the marketplace cannot merge them, so we do. The
 * first occurrence wins: the provider pushes validate findings before lint,
 * so the authoritative validate copy survives an overlap.
 *
 * Missing inputs need one extra rule: validate lists every absent path in
 * `missing_inputs` (a separate MISSING_INPUT warning) while lint reports the
 * SAME path as W020 with the rule name, exact CLI wording and CLI suggestion
 * (or, for an absolute path, as the E010 error itself — validate still adds
 * the MISSING_INPUT warning alongside its own E010). After key dedupe:
 *
 * 1. drop MISSING_INPUT(P) when any E010 error names P (the error already
 *    says it, and lint deliberately suppresses W020 for an E010 path);
 * 2. drop MISSING_INPUT(P) when a lint W020 names P (step 3 keeps that one).
 *
 * Then the lint copy is the single surviving finding for W020 paths, and the
 * E010 copy (identical across both commands, first-occurrence) for E010 ones.
 */
export function dedupeFindings(findings: Finding[]): Finding[] {
  const seen = new Set<string>();
  const unique: Finding[] = [];
  for (const f of findings) {
    const key = `${f.code}\u0000${f.message}\u0000${f.rule ?? ""}`;
    if (!seen.has(key)) {
      seen.add(key);
      unique.push(f);
    }
  }
  const e010Paths = new Set<string>();
  for (const f of unique) {
    if (f.code !== "E010") continue;
    const path = E010_QUOTED_PATH.exec(f.message)?.[1];
    if (path) e010Paths.add(path);
  }
  const w020Paths = new Set<string>();
  for (const f of unique) {
    const path = lintMissingInputPath(f);
    if (path) w020Paths.add(path);
  }
  return unique.filter((f) => {
    const path = missingInputPath(f);
    if (path === null) return true;
    return !e010Paths.has(path) && !w020Paths.has(path);
  });
}
