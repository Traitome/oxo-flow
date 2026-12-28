import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync, type SpawnSyncReturns } from "node:child_process";
import { accessSync, constants, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const extRoot = join(__dirname, "..", "..", "..");
const repoRoot = join(extRoot, "..", "..");

/** Snippets whose out-of-the-box failure is an external-path requirement. */
const EXPECTED_CODES: Record<string, string[]> = {
  "Rule (conda environment)": ["E019"],
};

/**
 * Expand a VS Code snippet body: `${N:default}` → default, `${N|a,b|}` →
 * first choice, bare `$N` / `${N}` placeholders dropped.
 */
function expandSnippet(body: string[]): string {
  return body
    .join("\n")
    .replace(/\$\{\d+:([^}]*)\}/g, (_m, value: string) => value)
    .replace(/\$\{\d+\|([^,|}]*)[^|}]*\|\}/g, (_m, first: string) => first)
    .replace(/\$\{\d+\}/g, "")
    .replace(/\$\d+/g, "");
}

function cliBinary(): string | undefined {
  const candidates = [
    process.env.OXOFLOW_TEST_BIN,
    join(repoRoot, "target", "debug", "oxo-flow"),
  ].filter((p): p is string => Boolean(p));
  for (const candidate of candidates) {
    try {
      accessSync(candidate, constants.X_OK);
      return candidate;
    } catch {
      // try the next candidate
    }
  }
  return undefined;
}

interface ValidateReport {
  valid: boolean;
  errors: { code: string; message: string }[];
  warnings: { code: string; message: string }[];
}

test("every snippet expands to a valid pipeline out of the box", (t) => {
  const binary = cliBinary();
  if (!binary) {
    t.skip("oxo-flow CLI binary not built — skipping snippet validation");
    return;
  }
  const snippets = JSON.parse(
    readFileSync(join(extRoot, "snippets", "oxoflow.json"), "utf8")
  ) as Record<string, { body: string[] }>;
  const workdir = mkdtempSync(join(tmpdir(), "oxoflow-snippets-"));
  const home = mkdtempSync(join(tmpdir(), "oxoflow-snippets-home-"));
  try {
    for (const [name, snippet] of Object.entries(snippets)) {
      let expanded = expandSnippet(snippet.body);
      if (!expanded.trimStart().startsWith("[workflow]")) {
        expanded = `[workflow]\nname = "snip"\nversion = "0.1.0"\n\n${expanded}`;
      }
      const file = join(workdir, "snip.oxoflow");
      writeFileSync(file, `${expanded}\n`);
      const res: SpawnSyncReturns<string> = spawnSync(binary, ["validate", file, "--json"], {
        encoding: "utf8",
        cwd: workdir,
        env: { ...process.env, HOME: home, NO_COLOR: "1" },
      });
      let report: ValidateReport;
      try {
        report = JSON.parse(res.stdout) as ValidateReport;
      } catch (e) {
        assert.fail(`${name}: validate --json did not return JSON (${String(e)}): ${res.stdout}\n${res.stderr}`);
      }
      const codes = [...report.errors, ...report.warnings].map((f) => f.code);
      assert.ok(!codes.includes("PARSE"), `${name}: snippet does not parse: ${JSON.stringify(report.errors)}`);
      const expected: string[] | undefined = EXPECTED_CODES[name];
      if (expected) {
        assert.deepEqual(codes, expected, `${name}: unexpected findings ${JSON.stringify(report.errors)}`);
        continue;
      }
      assert.equal(report.valid, true, `${name}: snippet is invalid: ${JSON.stringify(report.errors)}`);
    }
  } finally {
    rmSync(workdir, { recursive: true, force: true });
    rmSync(home, { recursive: true, force: true });
  }
});
