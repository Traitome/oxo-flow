import test from "node:test";
import assert from "node:assert/strict";
import { KillRegistry } from "../../core/killRegistry";

test("begin supersedes the previous generation and kills all its handles", () => {
  const reg = new KillRegistry();
  const killed: string[] = [];
  const t1 = reg.begin("file:///a.oxoflow");
  reg.add("file:///a.oxoflow", t1, () => killed.push("validate"));
  reg.add("file:///a.oxoflow", t1, () => killed.push("lint"));
  assert.equal(reg.size("file:///a.oxoflow"), 2, "both concurrent children must be tracked");

  const t2 = reg.begin("file:///a.oxoflow");
  assert.deepEqual(killed.sort(), ["lint", "validate"]);
  assert.equal(reg.size("file:///a.oxoflow"), 0);
  assert.notEqual(t1, t2);
});

test("a stale token's kill handle is invoked immediately instead of leaking", () => {
  const reg = new KillRegistry();
  const killed: string[] = [];
  const t1 = reg.begin("file:///a.oxoflow");
  const t2 = reg.begin("file:///a.oxoflow");
  reg.add("file:///a.oxoflow", t1, () => killed.push("late-validate"));
  assert.deepEqual(killed, ["late-validate"], "the late child must be killed at once");
  assert.equal(reg.size("file:///a.oxoflow"), 0, "never stored under the new generation");

  reg.add("file:///a.oxoflow", t2, () => killed.push("current-lint"));
  assert.equal(reg.size("file:///a.oxoflow"), 1);
  reg.cancel("file:///a.oxoflow");
  assert.deepEqual(killed, ["late-validate", "current-lint"]);
});

test("documents are isolated from each other", () => {
  const reg = new KillRegistry();
  const killed: string[] = [];
  const a = reg.begin("file:///a.oxoflow");
  const b = reg.begin("file:///b.oxoflow");
  reg.add("file:///a.oxoflow", a, () => killed.push("a"));
  reg.add("file:///b.oxoflow", b, () => killed.push("b"));
  reg.cancel("file:///a.oxoflow");
  assert.deepEqual(killed, ["a"]);
  assert.equal(reg.size("file:///b.oxoflow"), 1);
  reg.dispose();
  assert.deepEqual(killed, ["a", "b"]);
});

test("cancel and dispose are idempotent", () => {
  const reg = new KillRegistry();
  let count = 0;
  const t = reg.begin("file:///a.oxoflow");
  reg.add("file:///a.oxoflow", t, () => {
    count += 1;
  });
  reg.cancel("file:///a.oxoflow");
  reg.cancel("file:///a.oxoflow");
  reg.dispose();
  assert.equal(count, 1);
});

test("finish releases a completed generation without killing its handles", () => {
  const reg = new KillRegistry();
  const killed = [] as string[];
  const t1 = reg.begin("file:///a.oxoflow");
  reg.add("file:///a.oxoflow", t1, () => killed.push("validate"));
  reg.finish("file:///a.oxoflow", t1);
  assert.equal(killed.length, 0);
  assert.equal(reg.size("file:///a.oxoflow"), 0);
  // A stale finish must not evict a newer generation.
  const t2 = reg.begin("file:///a.oxoflow");
  reg.add("file:///a.oxoflow", t2, () => killed.push("validate-2"));
  reg.finish("file:///a.oxoflow", t1);
  assert.equal(reg.size("file:///a.oxoflow"), 1);
  reg.cancel("file:///a.oxoflow");
  assert.deepEqual(killed, ["validate-2"]);
});
