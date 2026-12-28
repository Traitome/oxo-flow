import test from "node:test";
import assert from "node:assert/strict";
import {
  formatCommandLine,
  parseCliVersion,
  runCli,
  setInvocationSink,
  traceInvocation,
} from "../../core/exec";

test("formatCommandLine quotes only arguments that need it", () => {
  assert.equal(formatCommandLine("oxo-flow", ["validate", "pipeline.oxoflow", "--json"]), "oxo-flow validate pipeline.oxoflow --json");
  assert.equal(formatCommandLine("/usr/local/bin/oxo-flow", ["run", "my pipeline.oxoflow"]), "/usr/local/bin/oxo-flow run 'my pipeline.oxoflow'");
  assert.equal(formatCommandLine("oxo-flow", ["clean", "/a/b/c", "-n"]), "oxo-flow clean /a/b/c -n");
  assert.equal(formatCommandLine("oxo-flow", ["x", "it's"]), "oxo-flow x 'it'\\''s'");
});

test("runCli calls onInvocation with the command line before running", async () => {
  const seen: string[] = [];
  // `/usr/bin/env` exists everywhere and prints nothing with `true` as arg —
  // just exercise the hook; the process result itself is unimportant.
  await runCli("/usr/bin/env", ["true"], { onInvocation: (line) => seen.push(line), timeoutMs: 5000 });
  assert.deepEqual(seen, ["/usr/bin/env true"]);
});

test("onInvocation is called even when the binary cannot be spawned", async () => {
  const seen: string[] = [];
  const res = await runCli("/nonexistent/oxo-flow-does-not-exist", ["--version"], {
    onInvocation: (line) => seen.push(line),
    timeoutMs: 5000,
  });
  assert.ok(res.spawnError, "expected a spawn error");
  assert.deepEqual(seen, ["/nonexistent/oxo-flow-does-not-exist --version"]);
});

test("parseCliVersion takes the last whitespace token", () => {
  assert.equal(parseCliVersion("oxo-flow 0.38.1\n"), "0.38.1");
  assert.equal(parseCliVersion(""), undefined);
});

test("the invocation sink receives every spawned CLI call as kind cli", async () => {
  const seen: string[] = [];
  setInvocationSink((kind, line) => seen.push(`${kind}:${line}`));
  try {
    await runCli("/usr/bin/env", ["true"], { timeoutMs: 5000 });
    await runCli("/nonexistent/oxo-flow-does-not-exist", ["--version"], { timeoutMs: 5000 });
    traceInvocation("task", "oxo-flow", ["run", "a b.oxoflow", "--target", "qc"]);
  } finally {
    setInvocationSink(undefined);
  }
  assert.deepEqual(seen, [
    "cli:/usr/bin/env true",
    "cli:/nonexistent/oxo-flow-does-not-exist --version",
    "task:oxo-flow run 'a b.oxoflow' --target qc",
  ]);
});

test("no sink installed means no trace side effects", async () => {
  setInvocationSink(undefined);
  const res = await runCli("/usr/bin/env", ["true"], { timeoutMs: 5000 });
  assert.equal(res.spawnError, undefined);
});
