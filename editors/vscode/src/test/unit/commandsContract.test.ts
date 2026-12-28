import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { buildReportSettings, maskHomeDirs } from "../../core/reportIssue";

const extRoot = join(__dirname, "..", "..", "..");
const extensionSource = readFileSync(join(extRoot, "src", "extension.ts"), "utf8");
const pkg = JSON.parse(readFileSync(join(extRoot, "package.json"), "utf8")) as {
  contributes: {
    commands: { command: string; title: string; category?: string }[];
    menus: { commandPalette: { command: string; when?: string }[] };
    configuration: { properties: Record<string, { type?: string; default?: unknown }> };
  };
};

/** Commands the picker deliberately omits: the picker itself and an internal URI entry point. */
const INTERNAL_COMMANDS = new Set(["oxo-flow.pickCommand", "oxo-flow.jumpToRule"]);

const registeredCommands = [...extensionSource.matchAll(/register\("(oxo-flow\.[A-Za-z0-9]+)"/g)].map((m) => m[1]);
const contributedCommands = pkg.contributes.commands.map((c) => c.command);

test("every registered command is contributed in package.json", () => {
  assert.ok(registeredCommands.length >= 18, `found only ${registeredCommands.length} registered commands`);
  const contributed = new Set(contributedCommands);
  const missing = registeredCommands.filter((id) => !contributed.has(id));
  assert.deepEqual(missing, []);
});

test("every contributed command is registered", () => {
  const registered = new Set(registeredCommands);
  const orphans = contributedCommands.filter((id) => !registered.has(id));
  assert.deepEqual(orphans, []);
});

test("pickCommand and jumpToRule are contributed with the documented palette behaviour", () => {
  const pickCommand = pkg.contributes.commands.find((c) => c.command === "oxo-flow.pickCommand");
  const jumpToRule = pkg.contributes.commands.find((c) => c.command === "oxo-flow.jumpToRule");
  assert.ok(pickCommand, "oxo-flow.pickCommand must be contributed (status bar and palette entry point)");
  assert.ok(jumpToRule, "oxo-flow.jumpToRule must be contributed (registered command without contribution is unreachable)");
  assert.equal(pickCommand!.category, "oxo-flow");
  assert.equal(jumpToRule!.category, "oxo-flow");
  // pickCommand is always available in the palette: no palette `when` clause.
  const pickPalette = pkg.contributes.menus.commandPalette.find((m) => m.command === "oxo-flow.pickCommand");
  assert.equal(pickPalette, undefined);
  // jumpToRule is an internal entry point (CodeLens / URI handler): hidden from the palette.
  const jumpPalette = pkg.contributes.menus.commandPalette.find((m) => m.command === "oxo-flow.jumpToRule");
  assert.ok(jumpPalette, "jumpToRule needs an explicit commandPalette when clause to stay hidden");
  assert.equal(jumpPalette!.when, "false");
});

test("every command is prefixed oxo-flow: in the palette", () => {
  for (const cmd of pkg.contributes.commands) {
    assert.equal(cmd.category, "oxo-flow", `${cmd.command} must carry category "oxo-flow"`);
  }
});

test("COMMAND_PICKS covers every contributed command except the internal ones", () => {
  const block = extensionSource.match(/const COMMAND_PICKS[^=]*=\s*\[([\s\S]*?)\];/);
  assert.ok(block, "COMMAND_PICKS literal not found");
  const picks = [...block![1].matchAll(/command:\s*"(oxo-flow\.[A-Za-z0-9]+)"/g)].map((m) => m[1]);
  const pickSet = new Set(picks);
  const expected = contributedCommands.filter((id) => !INTERNAL_COMMANDS.has(id));
  assert.deepEqual([...expected].filter((id) => !pickSet.has(id)), []);
  assert.deepEqual(picks.filter((id) => !contributedCommands.includes(id)), []);
  assert.ok(pickSet.has("oxo-flow.runTargets"), "Run Rule Targets must be reachable from the picker");
  for (const internal of INTERNAL_COMMANDS) {
    assert.ok(!pickSet.has(internal), `${internal} is internal and must not be in the picker`);
  }
});

test("Report Issue settings include every contributed oxo-flow.* setting (issue #1865)", () => {
  const keys = Object.keys(pkg.contributes.configuration.properties).filter((k) => k.startsWith("oxo-flow."));
  assert.ok(keys.includes("oxo-flow.trace"));
  assert.ok(keys.includes("oxo-flow.ai.backend"));
  const values: Record<string, unknown> = {
    "oxo-flow.executablePath": "/Users/someone/bin/oxo-flow",
    "oxo-flow.runArgs": ["--profile", "slurm"],
  };
  const settings = buildReportSettings(keys, (k) => values[k] ?? pkg.contributes.configuration.properties[k].default);
  assert.deepEqual(Object.keys(settings), [...keys].sort());
  assert.equal(settings["oxo-flow.executablePath"], "/Users/someone/bin/oxo-flow");
  assert.deepEqual(settings["oxo-flow.runArgs"], ["--profile", "slurm"]);
  assert.equal(settings["oxo-flow.trace"], false);
  assert.equal(settings["oxo-flow.ai.backend"], "auto");
  // Unset settings are reported as null, never dropped.
  const withUnset = buildReportSettings(["oxo-flow.trace"], () => undefined);
  assert.deepEqual(withUnset, { "oxo-flow.trace": null });
  // Home directory paths are masked (the same transform buildIssueBody applies).
  assert.equal(maskHomeDirs(String(settings["oxo-flow.executablePath"]), "/Users/someone"), "~/bin/oxo-flow");
});

test("reportIssue derives setting keys from packageJSON, not a hard-coded list", () => {
  assert.match(extensionSource, /contributes\?\.configuration\?\.properties/);
  assert.match(extensionSource, /buildReportSettings\(contributedSettingKeys\(/);
});
