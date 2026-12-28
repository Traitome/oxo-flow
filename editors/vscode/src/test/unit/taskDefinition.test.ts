import test from "node:test";
import assert from "node:assert/strict";
import {
  resolveTaskFolder,
  scopeFolder,
  shouldOpenGraphAfterTask,
  TASK_KINDS,
  TASK_TYPE,
  taskArgs,
  type OxoflowTaskDefinition,
} from "../../core/taskDefinition";

const folder = (fsPath: string) => ({ uri: { fsPath } });

test("shouldOpenGraphAfterTask fires only for a successful pipeline run", () => {
  const run: OxoflowTaskDefinition = { type: TASK_TYPE, workflow: "p.oxoflow", kind: "run" };
  assert.equal(shouldOpenGraphAfterTask(run, 0), true);
  assert.equal(shouldOpenGraphAfterTask({ type: TASK_TYPE, workflow: "p.oxoflow" }, 0), true, "legacy default kind is run");
  assert.equal(shouldOpenGraphAfterTask(run, 1), false);
  // Clean tasks carry the internal `clean` kind (issue #1862) — never a graph.
  assert.equal(shouldOpenGraphAfterTask({ type: TASK_TYPE, workflow: "p.oxoflow", kind: "clean" }, 0), false);
  for (const kind of ["dry-run", "graph", "resume", "generate", "apply-repair"] as const) {
    assert.equal(shouldOpenGraphAfterTask({ type: TASK_TYPE, workflow: "p.oxoflow", kind }, 0), false, kind);
  }
  assert.equal(shouldOpenGraphAfterTask({ type: "other", workflow: "p.oxoflow", kind: "run" }, 0), false);
  assert.equal(shouldOpenGraphAfterTask(undefined, 0), false);
});

test("the contributed task kinds are the six documented ones (clean is internal)", () => {
  assert.deepEqual([...TASK_KINDS], ["run", "dry-run", "graph", "resume", "generate", "apply-repair"]);
});

test("taskArgs builds the documented argument vectors", () => {
  const def: OxoflowTaskDefinition = {
    type: TASK_TYPE,
    workflow: "pipeline.oxoflow",
    target: "results/all",
    jobs: 8,
    keepGoing: true,
  };
  assert.deepEqual(taskArgs(def, "run"), ["run", "pipeline.oxoflow", "-j", "8", "-k", "-t", "results/all"]);
  assert.deepEqual(taskArgs(def, "dry-run"), ["dry-run", "pipeline.oxoflow", "-t", "results/all"]);
  assert.deepEqual(taskArgs(def, "graph"), ["graph", "pipeline.oxoflow"]);
  assert.deepEqual(taskArgs({ ...def, format: "mermaid" }, "graph"), ["graph", "pipeline.oxoflow", "-f", "mermaid"]);
  assert.deepEqual(
    taskArgs({ type: TASK_TYPE, workflow: "p.oxoflow", kind: "apply-repair", patch: "fix.oxoflow", workdir: "run" }, "apply-repair"),
    ["run", "p.oxoflow", "--apply-patch", "fix.oxoflow", "--workdir", "run"]
  );
  assert.deepEqual(
    taskArgs({ type: TASK_TYPE, workflow: "p.oxoflow", extraArgs: ["rna-seq pipeline"] }, "generate"),
    ["template", "rna-seq pipeline", "--ai", "-o", "p.oxoflow"]
  );
  // clean is internal but re-runnable with its default destructive-free args.
  assert.deepEqual(taskArgs({ type: TASK_TYPE, workflow: "p.oxoflow" }, "clean"), ["clean", "p.oxoflow", "--force"]);
  assert.deepEqual(taskArgs({ type: TASK_TYPE, workflow: "p.oxoflow" }, "clean", ["clean", "x", "--orphans"]), ["clean", "x", "--orphans"]);
});

test("resolveTaskFolder honors a folder-scoped task in a multi-root workspace", () => {
  const folders = [folder("/ws/a"), folder("/ws/b")];
  const resolved = resolveTaskFolder("pipeline.oxoflow", folders[1], folders, () => false);
  assert.equal(resolved?.folder.uri.fsPath, "/ws/b");
  assert.equal(resolved?.workflowPath, "/ws/b/pipeline.oxoflow");
});

test("resolveTaskFolder finds the folder containing a relative workflow when scope is workspace", () => {
  const folders = [folder("/ws/a"), folder("/ws/b")];
  const exists = (p: string) => p === "/ws/b/pipeline.oxoflow";
  const resolved = resolveTaskFolder("pipeline.oxoflow", undefined, folders, exists);
  assert.equal(resolved?.folder.uri.fsPath, "/ws/b");
  assert.equal(resolved?.workflowPath, "/ws/b/pipeline.oxoflow");
  // Only folder 1 gets it when the file exists nowhere (legacy fallback).
  const fallback = resolveTaskFolder("pipeline.oxoflow", undefined, folders, () => false);
  assert.equal(fallback?.folder.uri.fsPath, "/ws/a");
  assert.equal(fallback?.workflowPath, "/ws/a/pipeline.oxoflow");
});

test("resolveTaskFolder resolves an absolute workflow to its containing folder", () => {
  const folders = [folder("/ws/a"), folder("/ws/b")];
  const resolved = resolveTaskFolder("/ws/b/sub/p.oxoflow", folders[0], folders, () => false);
  assert.equal(resolved?.folder.uri.fsPath, "/ws/b");
  assert.equal(resolved?.workflowPath, "/ws/b/sub/p.oxoflow");
  // Outside every workspace folder: the scope folder still hosts the task.
  const outside = resolveTaskFolder("/elsewhere/p.oxoflow", folders[1], folders, () => false);
  assert.equal(outside?.folder.uri.fsPath, "/ws/b");
  // No folders at all → undefined.
  assert.equal(resolveTaskFolder("p.oxoflow", undefined, [], () => false), undefined);
});

test("scopeFolder accepts WorkspaceFolder-like objects and ignores TaskScope numbers", () => {
  const f = folder("/ws/b");
  assert.equal(scopeFolder(f), f);
  assert.equal(scopeFolder(1), undefined, "TaskScope.Workspace is a number");
  assert.equal(scopeFolder(2), undefined, "TaskScope.Global is a number");
  assert.equal(scopeFolder(undefined), undefined);
});
