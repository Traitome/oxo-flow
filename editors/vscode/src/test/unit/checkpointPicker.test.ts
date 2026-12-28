import test from "node:test";
import assert from "node:assert/strict";
import { sortByMtimeDesc } from "../../core/checkpointPicker";

test("sortByMtimeDesc orders newest first", () => {
  const sorted = sortByMtimeDesc([
    { path: "a", mtimeMs: 100 },
    { path: "b", mtimeMs: 300 },
    { path: "c", mtimeMs: 200 },
  ]);
  assert.deepEqual(
    sorted.map((e) => e.path),
    ["b", "c", "a"]
  );
});

test("sortByMtimeDesc breaks ties by path for determinism", () => {
  const sorted = sortByMtimeDesc([
    { path: "z", mtimeMs: 5 },
    { path: "a", mtimeMs: 5 },
    { path: "m", mtimeMs: 5 },
  ]);
  assert.deepEqual(
    sorted.map((e) => e.path),
    ["a", "m", "z"]
  );
});

test("sortByMtimeDesc does not mutate its input", () => {
  const input = [
    { path: "a", mtimeMs: 1 },
    { path: "b", mtimeMs: 2 },
  ];
  sortByMtimeDesc(input);
  assert.deepEqual(
    input.map((e) => e.path),
    ["a", "b"]
  );
});
