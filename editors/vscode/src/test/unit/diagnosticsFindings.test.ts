import test from "node:test";
import assert from "node:assert/strict";
import {
  CLI_MISSING_CODE,
  CLI_OUTPUT_CODE,
  collectFindings,
  diagnosticCodeString,
  offersExecutablePathFix,
  type DiagnosticLike,
  type SettledLike,
} from "../../core/diagnosticsFindings";
import { dedupeFindings } from "../../core/jsonReport";

const VALIDATE_OK = JSON.stringify({
  command: "validate",
  workflow: "p.oxoflow",
  valid: false,
  rules: 1,
  dependencies: 0,
  errors: [{ code: "E005", message: "undefined config variable 'mode'", rule: "step", suggestion: "declare it" }],
  missing_inputs: [],
});
const LINT_OK = JSON.stringify({
  command: "lint",
  workflow: "p.oxoflow",
  strict: false,
  diagnostics: [{ severity: "warning", code: "W001", message: "workflow has no description", rule: null, suggestion: null }],
  error_count: 0,
  warning_count: 1,
  info_count: 0,
  passed: true,
});

const fulfilled = (value: { stdout: string; stderr: string; exitCode: number | null; spawnError?: string } | null): SettledLike => ({
  ok: true,
  value,
});

test("a validate spawn failure surfaces exactly one CLI_MISSING finding", () => {
  const logs: string[] = [];
  const res = collectFindings(
    fulfilled({ stdout: "", stderr: "", exitCode: null, spawnError: "ENOENT" }),
    fulfilled({ stdout: "", stderr: "", exitCode: null, spawnError: "ENOENT" }),
    "oxo-flow",
    (l) => logs.push(l)
  );
  assert.equal(res.length, 1, JSON.stringify(res));
  assert.equal(res[0].code, CLI_MISSING_CODE);
  assert.equal(res[0].severity, "error");
  assert.match(res[0].message, /could not run oxo-flow: ENOENT/);
  assert.match(res[0].suggestion ?? "", /oxo-flow\.executablePath/);
  assert.equal(res[0].rule, null);
  assert.ok(logs.some((l) => l.includes("cannot run oxo-flow")), "trace line still logged");
});

test("validate and lint spawn failures collapse to one CLI_MISSING", () => {
  const spawn = { stdout: "", stderr: "", exitCode: null, spawnError: "EACCES" };
  const findings = collectFindings(fulfilled(spawn), fulfilled(spawn), "oxo-flow", () => undefined);
  assert.equal(findings.length, 1, JSON.stringify(findings));
  const merged = dedupeFindings(findings);
  assert.equal(merged.length, 1);
  assert.equal(merged[0].code, CLI_MISSING_CODE);
});

test("normal validate + lint output is unchanged", () => {
  const findings = collectFindings(
    fulfilled({ stdout: VALIDATE_OK, stderr: "", exitCode: 1 }),
    fulfilled({ stdout: LINT_OK, stderr: "", exitCode: 0 }),
    "oxo-flow",
    () => undefined
  );
  assert.deepEqual(
    findings.map((f) => f.code),
    ["E005", "W001"]
  );
});

test("unparseable output still yields CLI_OUTPUT", () => {
  const findings = collectFindings(
    fulfilled({ stdout: "not json", stderr: "boom", exitCode: 2 }),
    fulfilled(null),
    "oxo-flow",
    () => undefined
  );
  assert.equal(findings.length, 1);
  assert.equal(findings[0].code, CLI_OUTPUT_CODE);
  assert.match(findings[0].message, /could not parse oxo-flow validate output \(exit 2\)/);
});

test("a rejected promise still yields CLI_OUTPUT", () => {
  const findings = collectFindings(
    { ok: false, reason: new Error("boom") },
    fulfilled(null),
    "oxo-flow",
    () => undefined
  );
  assert.equal(findings.length, 1);
  assert.equal(findings[0].code, CLI_OUTPUT_CODE);
});

test("offersExecutablePathFix matches CLI_MISSING, unparseable output, and legacy text", () => {
  const diag = (code: unknown, message: string): DiagnosticLike => ({ code, message });
  assert.equal(offersExecutablePathFix(diag(CLI_MISSING_CODE, "CLI_MISSING: could not run oxo-flow: ENOENT")), true);
  assert.equal(offersExecutablePathFix(diag({ value: CLI_MISSING_CODE }, "x")), true, "{value} code form");
  assert.equal(offersExecutablePathFix(diag(CLI_OUTPUT_CODE, "CLI_OUTPUT: could not parse oxo-flow lint output")), true);
  assert.equal(offersExecutablePathFix(diag("E005", "E005: when condition references undefined config variable 'mode'")), false);
  assert.equal(offersExecutablePathFix(diag(undefined, "suggestion: could not run oxo-flow on this host")), true);
});

test("diagnosticCodeString handles string, number and {value} codes", () => {
  assert.equal(diagnosticCodeString("E005"), "E005");
  assert.equal(diagnosticCodeString(7), "7");
  assert.equal(diagnosticCodeString({ value: "CLI_MISSING" }), "CLI_MISSING");
  assert.equal(diagnosticCodeString(undefined), "");
});
