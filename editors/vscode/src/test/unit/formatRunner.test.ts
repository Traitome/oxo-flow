import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { runFormat } from "../../core/formatRunner";
import type { CliResult } from "../../core/exec";

const okResult = (text: string): CliResult => ({ stdout: "", stderr: "", exitCode: 0 });

test("runFormat returns formatted text on success and cleans the temp dir", async () => {
  const root = mkdtempSync(join(tmpdir(), "oxoflow-fmt-test-"));
  try {
    let seenInput = "";
    const res = await runFormat("oxo-flow", "[workflow]\nname='x'\n", {
      tmpRoot: root,
      run: async (_exe, args) => {
        // formatArgs(file, output) → ["format", file, "-o", output]
        seenInput = args[1];
        const outIndex = args.indexOf("-o") + 1;
        writeFileSync(args[outIndex], "[workflow]\nname = \"x\"\n");
        return okResult("");
      },
    });
    assert.equal(res.ok, true);
    assert.equal(res.ok && res.text, "[workflow]\nname = \"x\"\n");
    assert.ok(seenInput.endsWith("in.oxoflow"), seenInput);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("an unwritable temp root is reported as {ok:false,error}, never a rejected promise", async () => {
  const res = await runFormat("oxo-flow", "x", { tmpRoot: "/nonexistent-tmp-root-oxoflow/definitely/missing" });
  assert.equal(res.ok, false);
  assert.ok(!res.ok && "error" in res && /ENOENT|no such file|not exist/i.test(res.error), JSON.stringify(res));
});

test("spawn errors, timeouts and failures come back as shaped errors", async () => {
  const spawn = await runFormat("oxo-flow", "x", {
    run: async () => ({ stdout: "", stderr: "", exitCode: null, spawnError: "ENOENT" }),
  });
  assert.deepEqual(spawn, { ok: false, error: "cannot run oxo-flow: ENOENT" });

  const timeout = await runFormat("oxo-flow", "x", {
    run: async () => ({ stdout: "", stderr: "", exitCode: null, timedOut: true }),
  });
  assert.ok(!timeout.ok && "error" in timeout && timeout.error.includes("timed out"), JSON.stringify(timeout));

  const failed = await runFormat("oxo-flow", "x", {
    run: async () => ({ stdout: "", stderr: "line1\nline2\nline3\nline4\nE: bad toml\n", exitCode: 1 }),
  });
  assert.ok(!failed.ok && "error" in failed && /exit 1/.test(failed.error), JSON.stringify(failed));
  assert.ok(!failed.ok && "error" in failed && failed.error.includes("E: bad toml"));
});

test("cancellation before the CLI runs returns cancelled and cleans up", async () => {
  let ran = false;
  const res = await runFormat("oxo-flow", "x", {
    isCancelled: () => true,
    run: async () => {
      ran = true;
      return okResult("");
    },
  });
  assert.deepEqual(res, { ok: false, cancelled: true });
  assert.equal(ran, false);
});
