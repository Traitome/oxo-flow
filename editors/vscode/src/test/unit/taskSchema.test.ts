import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const extRoot = join(__dirname, "..", "..", "..");

interface JsonSchemaProp {
  type?: string;
  enum?: string[];
  description?: string;
  items?: { type?: string };
}

interface TaskDefinitionSchema {
  type: string;
  required?: string[];
  properties: Record<string, JsonSchemaProp>;
}

const pkg = JSON.parse(readFileSync(join(extRoot, "package.json"), "utf8")) as {
  contributes: {
    taskDefinitions: TaskDefinitionSchema[];
    commands: { command: string; title: string }[];
    menus: { commandPalette: { command: string; when?: string }[] };
    configuration: { properties: Record<string, { type?: string; default?: unknown }> };
  };
};
const taskDef = pkg.contributes.taskDefinitions[0];

test("taskDefinitions covers every documented kind and definition field", () => {
  const core = readFileSync(join(extRoot, "src", "core", "taskDefinition.ts"), "utf8");
  const kindsMatch = core.match(/TASK_KINDS\s*=\s*\[([^\]]+)\]/);
  assert.ok(kindsMatch, "TASK_KINDS literal not found");
  const kinds = [...kindsMatch![1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  assert.deepEqual([...kinds].sort(), [...(taskDef.properties.kind.enum ?? [])].sort());
  assert.ok(kinds.includes("apply-repair"), "apply-repair must be a documented kind");
  assert.ok(!kinds.includes("clean"), "clean is an internal task kind, never advertised");

  const ifaceMatch = core.match(/export interface OxoflowTaskDefinition \{([\s\S]*?)\n\}/);
  assert.ok(ifaceMatch, "OxoflowTaskDefinition not found");
  // `type` is the task type discriminator supplied by `taskDefinitions[0].type`,
  // not a property of the contributed schema.
  const fields = [...ifaceMatch![1].matchAll(/^\s{2}([A-Za-z][A-Za-z0-9]*)\??:/gm)]
    .map((m) => m[1])
    .filter((field) => field !== "type");
  assert.ok(fields.length >= 8, `expected the full definition fields, got ${fields.join(", ")}`);
  for (const field of fields) {
    assert.ok(
      Object.prototype.hasOwnProperty.call(taskDef.properties, field),
      `package.json taskDefinitions is missing field "${field}"`
    );
  }
  assert.deepEqual(taskDef.required, ["workflow"]);
  assert.equal(taskDef.properties.workflow.type, "string");
  assert.equal(taskDef.properties.jobs.type, "number");
  assert.equal(taskDef.properties.keepGoing.type, "boolean");
  assert.equal(taskDef.properties.extraArgs.type, "array");
  assert.equal(taskDef.properties.extraArgs.items?.type, "string");
  assert.equal(taskDef.properties.format.type, "string");
  assert.equal(taskDef.properties.patch.type, "string");
  assert.equal(taskDef.properties.workdir.type, "string");
});

test("taskDefinitions format enum matches the generated graph formats", () => {
  const generated = readFileSync(join(extRoot, "src", "generated", "graph-formats.ts"), "utf8");
  const formats = [...generated.matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  assert.ok(formats.length >= 6, formats.join(", "));
  assert.deepEqual([...(taskDef.properties.format.enum ?? [])].sort(), [...formats].sort());
});

/** Minimal JSON-Schema-subset checker for task definitions (no dependencies). */
function checkTask(def: unknown): string[] {
  const errors: string[] = [];
  if (typeof def !== "object" || def === null) return ["task definition must be an object"];
  const record = def as Record<string, unknown>;
  if (record.type !== taskDef.type) errors.push(`type must be "${taskDef.type}"`);
  for (const key of taskDef.required ?? []) {
    if (!(key in record)) errors.push(`missing required field ${key}`);
  }
  for (const [key, value] of Object.entries(record)) {
    if (key === "type") continue;
    const prop = taskDef.properties[key];
    if (!prop) {
      errors.push(`unknown field ${key}`);
      continue;
    }
    if (prop.enum && !prop.enum.includes(String(value))) errors.push(`${key}: ${String(value)} not in enum`);
    if (prop.type === "string" && typeof value !== "string") errors.push(`${key} must be a string`);
    if (prop.type === "number" && typeof value !== "number") errors.push(`${key} must be a number`);
    if (prop.type === "boolean" && typeof value !== "boolean") errors.push(`${key} must be a boolean`);
    if (prop.type === "array" && (!Array.isArray(value) || value.some((v) => typeof v !== "string"))) {
      errors.push(`${key} must be an array of strings`);
    }
  }
  return errors;
}

test("the README tasks.json example validates against the contributed schema", () => {
  const readme = readFileSync(join(extRoot, "README.md"), "utf8");
  const block = readme.match(/```json\s*(\{[\s\S]*?"type":\s*"oxo-flow"[\s\S]*?\})\s*```/);
  assert.ok(block, "README tasks.json example not found");
  const example = JSON.parse(block![1]) as Record<string, unknown>;
  assert.deepEqual(checkTask(example), []);
});

test("documented apply-repair and graph task objects validate", () => {
  assert.deepEqual(
    checkTask({
      type: "oxo-flow",
      workflow: "pipeline.oxoflow",
      kind: "apply-repair",
      patch: "repair.oxoflow",
      workdir: ".oxo-flow/runs/run-1",
    }),
    []
  );
  assert.deepEqual(checkTask({ type: "oxo-flow", workflow: "pipeline.oxoflow", kind: "graph", format: "mermaid" }), []);
  assert.deepEqual(
    checkTask({ type: "oxo-flow", workflow: "pipeline.oxoflow", kind: "graph", format: "svg" }),
    ["format: svg not in enum"]
  );
  assert.ok(checkTask({ type: "oxo-flow", kind: "run" }).includes("missing required field workflow"));
});
