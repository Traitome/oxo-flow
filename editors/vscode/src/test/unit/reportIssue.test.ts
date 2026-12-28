import test from "node:test";
import assert from "node:assert/strict";
import {
  appendLogText,
  buildIssueBody,
  buildIssueUrl,
  maskHomeDirs,
  redactPipelineContent,
  truncateTail,
} from "../../core/reportIssue";

const HOME = "/Users/demo";

const ENV = {
  extensionVersion: "0.22.0",
  vscodeVersion: "1.99.0",
  appName: "Visual Studio Code",
  appHost: "desktop",
  remoteName: "ssh-remote",
  platform: "darwin",
  arch: "arm64",
  cliExecutable: "/Users/demo/.cargo/bin/oxo-flow",
  cliVersion: "0.22.0",
  settings: { "oxo-flow.executablePath": "/Users/demo/.cargo/bin/oxo-flow" },
};

test("maskHomeDirs replaces every home occurrence with ~", () => {
  assert.equal(maskHomeDirs("see /Users/demo/x and /Users/demo/y", HOME), "see ~/x and ~/y");
  assert.equal(maskHomeDirs("no match here", HOME), "no match here");
});

test("truncateTail keeps the tail and marks the cut", () => {
  const short = "line1\nline2";
  assert.equal(truncateTail(short, 100), short);
  const long = "a".repeat(50) + "TAIL";
  const cut = truncateTail(long, 10);
  assert.ok(cut.startsWith("…(truncated)"), cut);
  assert.ok(cut.endsWith("TAIL"));
});

test("buildIssueBody embeds environment, masks paths, and marks the tail", () => {
  const body = buildIssueBody(
    ENV,
    {
      lastError: "Cannot run /Users/demo/.cargo/bin/oxo-flow (ENOENT).",
      outputTail: "$ oxo-flow validate\nE007: boom\n" + "x".repeat(5000),
    },
    HOME
  );
  assert.ok(body.includes("oxo-flow v0.22.0"), body);
  assert.ok(body.includes("ssh-remote"));
  assert.ok(body.includes("`~/.cargo/bin/oxo-flow`"), "home must be masked");
  assert.ok(!body.includes("/Users/demo"), "raw home path must never survive");
  assert.ok(body.includes("### Error at report time"));
  assert.ok(body.includes("…(truncated)"));
  assert.ok(body.includes("### Steps to reproduce"));
});

test("buildIssueBody omits empty sections and lists settings", () => {
  const body = buildIssueBody({ ...ENV, remoteName: undefined }, {}, HOME);
  assert.ok(body.includes("`oxo-flow.executablePath`"), body);
  assert.ok(body.includes('"~/.cargo/bin/oxo-flow"'), "setting values must be masked too");
  assert.ok(!body.includes("Error at report time"));
  assert.ok(!body.includes("Output channel tail"));
});

test("buildIssueUrl encodes newlines and signals oversize with null", () => {
  const url = buildIssueUrl("line1\nline2");
  assert.ok(url!.startsWith("https://github.com/Traitome/oxo-flow/issues/new?title="));
  assert.ok(url!.includes("line1%0Aline2"));
  assert.equal(buildIssueUrl("x".repeat(9000)), null);
});

test("buildIssueUrl survives one server-side decode byte-for-byte", () => {
  // Regression guard for the Report Issue mangling (%23%23%23 instead of ###):
  // GitHub decodes each query param exactly once, so one decode of the body
  // param must reproduce the markdown body exactly — headings, ampersands,
  // equals signs and all. openExternal must receive this string VERBATIM
  // (never round-tripped through vscode.Uri.parse, which re-decodes the query
  // and re-encodes it — %23 double-encodes and the value truncates at &).
  const body = "### Environment\n\n- `path` — em-dash & ampersand = equals\n\n### Error\n```x```";
  const url = buildIssueUrl(body, "[vscode] t")!;
  const query = url.slice(url.indexOf("?") + 1);
  const params = new Map(query.split("&").map((pair) => {
    const eq = pair.indexOf("=");
    return [pair.slice(0, eq), decodeURIComponent(pair.slice(eq + 1))];
  }));
  assert.equal(params.get("title"), "[vscode] t");
  assert.equal(params.get("body"), body);
  // The wire format must carry escapes, never raw structure characters.
  assert.ok(url.includes("%23%23%23"), "headings must be percent-encoded on the wire");
  assert.ok(url.includes("%26"), "ampersands inside the body must be percent-encoded");
  assert.ok(!/\s/.test(url), "the URL must not contain raw whitespace");
});

test("appendLogText keeps non-reportable output out of the tail", () => {
  const start = ["[diagnostics] one"];
  assert.deepEqual(appendLogText(start, "[ai:ide] draft toml...", false, 60), start);
  const next = appendLogText(start, "line1\nline2", true, 60);
  assert.deepEqual([...next], [...start, "line1", "line2"]);
  const capped = appendLogText(["a", "b"], "c\nd", true, 3);
  assert.deepEqual([...capped], ["b", "c", "d"]);
});

test("redactPipelineContent strips TOML drafts, parse-error echoes, and rejected drafts", () => {
  const tail = [
    "[diagnostics] could not run oxo-flow",
    "[ai:ide] draft NOT written — validation failed:",
    "E005: when condition references undefined config variable 'mode' (rule: conditional_step)",
    "Rejected draft (NOT written to pipeline.oxoflow):",
    "[workflow]",
    'name = "generated"',
    "[[rules]]",
    'name = "step"',
    'shell = "rm -rf /tmp/out > {output[0]}"',
    "output = [",
    '  "out.txt",',
    "]",
    "TOML parse error at line 8, column 7",
    "  |",
    '8 | shell = "echo hi"',
    "  |       ^",
    "unexpected `=` in array, expected value, `]`",
    "[ai:ide] next message",
  ].join("\n");
  const redacted = redactPipelineContent(tail);
  assert.ok(!redacted.includes("[workflow]"), redacted);
  assert.ok(!redacted.includes("[[rules]]"), redacted);
  assert.ok(!redacted.includes("shell ="), redacted);
  assert.ok(!redacted.includes("output ="), redacted);
  assert.ok(!redacted.includes("name = "), redacted);
  assert.ok(redacted.includes("[diagnostics] could not run oxo-flow"), "benign diagnostic line survives");
  assert.ok(redacted.includes("E005:"), "finding line survives");
  assert.match(redacted, /\[redacted \d+ lines: may contain pipeline content\]/);
  assert.ok(redacted.includes("[ai:ide] next message"), "log after the draft survives");
});

test("redactPipelineContent strips a JSON-escaped parse-error echo and is idempotent", () => {
  const line =
    '      "message": "parse error in bad.oxoflow: TOML parse error at line 8, column 7\\n  |\\n8 | shell = \\"echo hi\\"\\n  |       ^"';
  const benign = "Summary: 1 error, 0 warnings";
  const once = redactPipelineContent(`${benign}\n${line}`);
  assert.ok(!once.includes("shell ="), once);
  assert.ok(once.includes(benign), once);
  assert.equal(redactPipelineContent(once), once, "redaction must be idempotent");
});

test("buildIssueBody and buildIssueUrl never carry pipeline content", () => {
  const tail = [
    "[diagnostics] could not run oxo-flow",
    "Rejected draft (NOT written to pipeline.oxoflow):",
    "[workflow]",
    'name = "generated"',
    "[[rules]]",
    'shell = "echo hello > {output[0]}"',
    'output = ["out.txt"]',
  ].join("\n");
  const body = buildIssueBody(ENV, { outputTail: tail }, HOME);
  for (const needle of ["[workflow]", "[[rules]]", "shell =", "output = "]) {
    assert.ok(!body.includes(needle), `body leaked ${needle}: ${body}`);
  }
  assert.ok(body.includes("[diagnostics] could not run oxo-flow"));
  assert.ok(body.includes("may contain pipeline content"));
  const url = buildIssueUrl(body);
  assert.ok(url, "small report must still fit the URL");
  const decoded = decodeURIComponent(url!);
  for (const needle of ["[workflow]", "[[rules]]", "shell =", "output = "]) {
    assert.ok(!decoded.includes(needle), `url leaked ${needle}`);
  }
});
