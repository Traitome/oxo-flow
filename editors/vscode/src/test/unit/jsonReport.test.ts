import test from "node:test";
import assert from "node:assert/strict";
import {
  dedupeFindings,
  findingsFromLint,
  findingsFromValidate,
  parseReport,
  ReportParseError,
  saveFirstFinding,
  type Finding,
  type LintReport,
  type ValidateReport,
} from "../../core/jsonReport";

// Shapes mirror crates/oxo-flow-cli/src/commands/quality.rs — if the CLI
// changes these documents, the unit test failure names the drift.
const VALIDATE_JSON = JSON.stringify({
  command: "validate",
  workflow: "p.oxoflow",
  valid: false,
  rules: 3,
  dependencies: 2,
  errors: [
    { code: "E001", message: "unknown key 'environmen'", rule: "align", suggestion: "did you mean 'environment'?" },
    { code: "PARSE", message: "TOML parse error at line 4", rule: null, suggestion: null },
  ],
  missing_inputs: ["data/missing.fastq.gz"],
} satisfies ValidateReport);

const LINT_JSON = JSON.stringify({
  command: "lint",
  workflow: "p.oxoflow",
  strict: false,
  diagnostics: [
    { severity: "error", code: "E002", message: "rule has no output", rule: "qc", suggestion: null },
    { severity: "warning", code: "W001", message: "rule without threads", rule: "qc", suggestion: "set threads" },
    { severity: "info", code: "S001", message: "consider a description", rule: null, suggestion: null },
    // Real lint output for the same missing relative input validate reports
    // in `missing_inputs` — see the CLI probes in jsonReport.ts.
    {
      severity: "warning",
      code: "W020",
      message: "input file 'data/missing.fastq.gz' does not exist",
      rule: "qc",
      suggestion: "verify the file path relative to the workflow directory or ensure it is generated upstream",
    },
  ],
  error_count: 1,
  warning_count: 2,
  info_count: 1,
  passed: false,
} satisfies LintReport);

function validateFixture(): ValidateReport {
  const r = parseReport(VALIDATE_JSON);
  if (r.command !== "validate") throw new Error("fixture changed: expected a validate report");
  return r;
}

function lintFixture(): LintReport {
  const r = parseReport(LINT_JSON);
  if (r.command !== "lint") throw new Error("fixture changed: expected a lint report");
  return r;
}

test("parseReport accepts validate documents", () => {
  const r = validateFixture();
  assert.equal(r.valid, false);
  assert.equal(r.errors.length, 2);
});

test("parseReport accepts lint documents", () => {
  const r = lintFixture();
  assert.equal(r.passed, false);
  assert.equal(r.diagnostics.length, 4);
});

test("parseReport tolerates leading non-JSON output (banners, warnings)", () => {
  const r = parseReport(`some banner\nlog line\n${VALIDATE_JSON}`);
  assert.equal(r.command, "validate");
});

test("parseReport rejects garbage and unknown commands", () => {
  assert.throws(() => parseReport("no json here"), ReportParseError);
  assert.throws(() => parseReport('{"command": "mystery"}'), ReportParseError);
  assert.throws(() => parseReport("[1,2,3]"), ReportParseError);
});

test("findingsFromValidate maps errors and missing inputs", () => {
  const findings = findingsFromValidate(validateFixture());
  assert.equal(findings.length, 3);
  assert.deepEqual(
    findings.map((f) => f.severity),
    ["error", "error", "warning"]
  );
  assert.equal(findings[0].source, "validate");
  assert.equal(findings[2].code, "MISSING_INPUT");
});

test("findingsFromLint maps severities 1:1", () => {
  const findings = findingsFromLint(lintFixture());
  assert.deepEqual(
    findings.map((f) => f.severity),
    ["error", "warning", "info", "warning"]
  );
  assert.equal(findings[1].rule, "qc");
});

test("saveFirstFinding is an explicit refusal, not a stale disk result", () => {
  const f = saveFirstFinding("EACCES: permission denied");
  assert.equal(f.code, "UNSAVED");
  assert.equal(f.severity, "warning");
  assert.match(f.message, /did NOT fall back to the saved file/);
  assert.match(f.message, /Save the document/);
  assert.match(f.message, /EACCES/);
  assert.equal(f.rule, null);
});

test("dedupeFindings keeps validate/lint overlap once", () => {
  const validate = findingsFromValidate(validateFixture());
  const lint = findingsFromLint(lintFixture());
  const merged = dedupeFindings([...validate, ...lint, ...lint]);
  // The missing input appears twice legitimately (validate `missing_inputs`
  // + lint W020); it must collapse to ONE logical finding, carrying the lint
  // copy (rule anchor, exact CLI wording, CLI suggestion).
  assert.equal(merged.length, validate.length + lint.length - 1);
  const missing = merged.filter((f) => f.code === "MISSING_INPUT" || f.code === "W020");
  assert.equal(missing.length, 1, JSON.stringify(missing));
  assert.equal(missing[0].code, "W020");
  assert.equal(missing[0].rule, "qc");
  assert.equal(missing[0].source, "lint");
  // validate-only usage still maps the missing input (see findingsFromValidate test);
  // the merged list keeps the lint W020 as the single logical finding.
  assert.ok(!merged.some((f) => f.code === "MISSING_INPUT"));
});

test("dedupeFindings collapses relative and directory missing inputs against W020", () => {
  const validate: Finding[] = [
    {
      severity: "warning",
      code: "MISSING_INPUT",
      message: "input file does not exist: data/dirinput",
      rule: null,
      suggestion: "Create the file or fix the path.",
      source: "validate",
    },
  ];
  const lint: Finding[] = [
    {
      severity: "warning",
      code: "W020",
      message: "input directory 'data/dirinput' does not exist",
      rule: "qc",
      suggestion: "verify the file path",
      source: "lint",
    },
  ];
  const merged = dedupeFindings([...validate, ...lint]);
  assert.equal(merged.length, 1);
  assert.equal(merged[0].code, "W020");
  assert.equal(merged[0].rule, "qc");
});

test("dedupeFindings collapses the absolute-path E010 duplicate and its missing_input", () => {
  // Real CLI output for an absolute path that does not exist: validate emits
  // E010 AND lists the path in `missing_inputs`; lint emits the same E010 plus
  // W017 (absolute path warning). One error + one W017 must survive — never a
  // SECOND E010 nor a MISSING_INPUT warning for the same path.
  const path = "/nonexistent/dir/data/x.fastq.gz";
  const validate = findingsFromValidate({
    command: "validate",
    workflow: "abs.oxoflow",
    valid: false,
    rules: 1,
    dependencies: 0,
    errors: [
      {
        code: "E010",
        message: `input file '${path}' does not exist`,
        rule: "qc",
        suggestion: "verify the absolute file path; this file must exist before workflow execution",
      },
    ],
    missing_inputs: [path],
  });
  const lint = findingsFromLint({
    command: "lint",
    workflow: "abs.oxoflow",
    strict: false,
    diagnostics: [
      {
        severity: "error",
        code: "E010",
        message: `input file '${path}' does not exist`,
        rule: "qc",
        suggestion: "verify the absolute file path; this file must exist before workflow execution",
      },
      {
        severity: "warning",
        code: "W017",
        message: `input path '${path}' is an absolute path`,
        rule: "qc",
        suggestion: "use relative paths within the workflow directory",
      },
    ],
    error_count: 1,
    warning_count: 1,
    info_count: 0,
    passed: false,
  });
  const merged = dedupeFindings([...validate, ...lint]);
  assert.deepEqual(
    merged.map((f) => f.code),
    ["E010", "W017"],
    JSON.stringify(merged.map((f) => [f.code, f.message]))
  );
  assert.equal(merged[0].rule, "qc");
});

test("dedupeFindings merges the same finding across validate and lint", () => {
  // The same code/message/rule emitted by both commands (lint re-runs the
  // format checks) must collapse to one — source is not part of identity.
  const shared: Finding = {
    severity: "error",
    code: "E002",
    message: "rule has no output",
    rule: "qc",
    suggestion: null,
    source: "validate",
  };
  const lintCopy: Finding = { ...shared, source: "lint" };
  const merged = dedupeFindings([shared, lintCopy]);
  assert.equal(merged.length, 1);
  // The provider feeds validate findings first, so the validate copy wins.
  assert.equal(merged[0].source, "validate");
});
