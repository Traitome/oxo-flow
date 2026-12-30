# VS Code Extension

oxo-flow ships a first-party VS Code extension (publisher
[`traitome`](https://marketplace.visualstudio.com/publishers/traitome),
extension id `traitome.oxo-flow`) that turns VS Code into a full editor for
`.oxoflow` pipelines: smart syntax, schema-driven completion, background
diagnostics, canonical formatting, and one-click access to the CLI lifecycle.

The extension lives in [`editors/vscode/`](https://github.com/Traitome/oxo-flow/tree/main/editors/vscode)
and is released in lockstep with the engine: every oxo-flow release attaches
the same version as a VSIX (with a `.sha256` checksum) to the GitHub release
and publishes it to [Open VSX](https://open-vsx.org/).

!!! note "About the VS Code Marketplace"

    CI publishes the extension to both marketplaces — the [VS Code
    Marketplace](https://marketplace.visualstudio.com/items?itemName=traitome.oxo-flow)
    (`VSCE_PAT`, live since v0.23.0, 2026-10-03) and
    [Open VSX](https://open-vsx.org/) (`OVSX_PAT`) — so every VS Code
    variant is covered:

    1. **VS Code Marketplace** — stock VS Code searches it by default.
    2. **Open VSX** — VSCodium, Cursor, Windsurf and most forks search it by
       default; the same `traitome.oxo-flow` id is there.
    3. **Offline VSIX** — download the release artifact and install it with
       one command (below); this works in stock VS Code and any fork.

## Install

=== "Open VSX (recommended for forks)"

    VSCodium / Cursor / Windsurf and most VS Code forks search
    [Open VSX](https://open-vsx.org/extension/traitome/oxo-flow) by default —
    install the extension from the Extensions view like any other, or:

    ```bash
    codium --install-extension traitome.oxo-flow
    ```

=== "Offline VSIX (works in any VS Code)"

    Download `oxo-flow-vscode-v<version>.vsix` (with a `.sha256` checksum)
    from the release page and install it directly:

    ```bash
    code --install-extension oxo-flow-vscode-v0.38.1.vsix
    ```

## Language support

`.oxoflow` files get a dedicated language (`oxoflow`), not a TOML alias:

- **Syntax highlighting** — full TOML grammar plus oxo-flow specifics:
  `[[rules]]` headers, `{sample}`-style wildcards, and `{input[0]}` /
  `{output}` template placeholders inside shell commands; invalid string
  escapes are flagged.
- **Folding** — each `[table]` / `[[rules]]` section folds independently.
- **Snippets** — type `pipeline`, `rule`, `wildcard-rule`, `conda-rule`,
  `when-rule`, `config`, `cluster-slurm`, … (see the snippet suggestions).

## Smart completion and hover docs

Completion data is **generated from the canonical `oxoflow-v1` JSON Schema**
(`docs/schema/oxoflow-v1.schema.json`, the same artifact `oxo-flow schema`
exports) at build time, so the editor can never drift from the engine. It
covers:

- top-level tables and their properties (`[workflow]`, `[ai]`,
  `[wildcard_constraints]`, `[cluster]`, …) — arrays of tables
  (`[[rules]]`, `[[sample_groups]]`, `[[include]]`, `[[pairs]]`, …) insert
  the `[[key]]` header, while scalar arrays insert `key = [ … ]`
- every `[[rules]]` property, with hover documentation for each
- enum values where the schema constrains them (rule `checksum`, cluster
  `backend`, config `type`, …)
- `depends_on` / `extends` complete **rule names defined in the current
  file**
- `env_group` completes `[env_groups.*]` groups from the current file
- environment backend keys (`conda`, `docker`, `singularity`, `modules`,
  `conda_prefix`, …) inside `environment = { … }`

The generated data (`editors/vscode/src/generated/oxoflow-completions.json` and
`editors/vscode/src/generated/graph-formats.ts`) is committed. After changing
`docs/schema/oxoflow-v1.schema.json`, run `cd editors/vscode && npm run generate`
(CI checks for drift with `npm run generate:check`).

## Diagnostics

When the `oxo-flow` CLI is available, the extension runs `validate --json`
(and `lint --json`, optional) in the background and surfaces the findings as
Problems-panel diagnostics:

- findings are **anchored to the failing rule's `name = "..."` line** when
  the CLI reports a rule
- validate errors, lint warnings/best-practice hints, and missing-input
  warnings are deduplicated across the two commands (one missing-input
  finding per path, carrying the rule and wording of the lint copy)
- if the CLI cannot be launched, the Problems panel shows a `CLI_MISSING`
  diagnostic with a **Set CLI executable path** quick fix (one entry per
  document, not one per command); a CLI run whose output cannot be parsed
  surfaces as `CLI_OUTPUT`
- trigger on save by default (`oxo-flow.diagnosticMode: save`); switch to
  `type` for debounced live diagnostics or `off` to disable

**Unsaved buffers are diagnosed as they are shown.** The CLI reads workflows
from a path, so a dirty buffer is staged as a temporary hidden `.oxoflow`
file beside the document before `validate`/`lint` run on it — relative
`[[include]]` and sample-pattern resolution are unchanged, and the snapshot is
always deleted. Diagnostics therefore describe the editor content, never the
stale saved file; the Validate/Lint commands use the same snapshot path when
the buffer is dirty. If the snapshot cannot be created (read-only directory,
disk error), the extension refuses with an `UNSAVED` warning telling you to
save — it does **not** quietly report the saved file's findings.

## AI pipeline generation

`oxo-flow: Generate Pipeline with AI…` picks a backend from
`oxo-flow.ai.backend` (`auto` prefers a configured CLI provider, otherwise an
editor language model). The CLI backend runs
`oxo-flow template "<description>" --ai -o <file>` as a task, where the
engine's own generation loop owns validation.

The editor-model backend is **validate-before-apply**: the model's draft is
staged as a temporary sibling `.oxoflow` snapshot and grounded through
`oxo-flow validate` (the same CLI path diagnostics use). On failure the
CLI's structured findings — code, message, rule and hint, parsed from the
`--json` report — go back to the model for exactly one repair round, and the
repaired draft is validated again. Only a passing pipeline is written to the
chosen destination — an invalid generation (including a failed repair) is
surfaced as an error, the findings and the rejected draft appear in the
*oxo-flow* output channel (the draft is never included in an issue report),
and the destination file is left untouched.

Infrastructure failures are reported as such, not as validation failures: if
`oxo-flow` cannot be launched (check `oxo-flow.executablePath`), the check
times out, or the draft cannot be staged (read-only directory), generation
names that cause, writes nothing, and does not spend the single repair round
on a condition the model cannot fix.

## Formatting

`oxo-flow: Format Document` (and the standard *Format Document* action) runs
the engine's canonical TOML formatter (`oxo-flow format`) on the current
buffer — unsaved changes included.

To format automatically on save, enable `oxo-flow.formatOnSave` (off by
default). It is an independent opt-in: it formats `.oxoflow` documents on
save even when the global *Editor: Format On Save* is off for other
languages, and stays out of the way when that toggle is already on (VS Code
then invokes the same formatter through the standard pathway).

## Run CodeLens

Every `[[rules]]` header shows two CodeLens buttons when you open a
`.oxoflow` file:

- **▶ Run this rule** — runs `oxo-flow run -t <name>`, which the CLI resolves
  to that rule plus its upstream closure.
- **▶ Run to here** — repeats `-t` for every rule at or before this one in
  file order, so the pipeline runs up to (and including) this rule.

Both honor `oxo-flow.runArgs` and reuse the cached run task. Editors who
prefer the keyboard can pass the same targets by hand:
`Run Pipeline` accepts `target` in its task definition, or list several
rules via repeated `-t` in `extraArgs`.

## Onboarding walkthrough

First launch surfaces a **Get Started with oxo-flow** walkthrough
(`Help → Welcome` → *Walkthroughs*, or "Walkthroughs…" from the
command palette): four checklist steps that light up as you go —

1. **Welcome to oxo-flow** — what a `.oxoflow` pipeline is and what the
   editor adds.
2. **Connect the extension to the CLI** — install the binary or set
   `oxo-flow.executablePath`; completes when the setting changes or
   settings open.
3. **Open or create a pipeline** — open a `.oxoflow`, scaffold with
   `oxo-flow init`, or generate with AI.
4. **Validate, then run** — the static-gates-first habit; completes on
   the first Validate or Run.

## CLI lifecycle commands

All commands are prefixed `oxo-flow:` in the command palette; the status bar
item shows the detected CLI version and opens a quick pick of all of them
(the same picker as `oxo-flow: Show Commands…`).
`.oxoflow` editors also get **Run** and **Validate** buttons in the editor
title bar.

| Command | CLI equivalent |
| --- | --- |
| Run Pipeline (<kbd>Cmd/Ctrl+Alt+R</kbd>) | `oxo-flow run <file>` + `oxo-flow.runArgs` |
| Run Rule Targets… (CodeLens) | `oxo-flow run <file> -t <name>…` (▶ Run this rule / ▶ Run to here above each `[[rules]]`) |
| Dry Run (plan only) | `oxo-flow dry-run <file>` |
| Validate Pipeline (<kbd>Cmd/Ctrl+Alt+V</kbd>) | `oxo-flow validate <file> --json` |
| Lint Pipeline (<kbd>Cmd/Ctrl+Alt+L</kbd>) | `oxo-flow lint <file> --json` |
| Format Document | `oxo-flow format <file>` |
| Show DAG Graph (<kbd>Cmd/Ctrl+Alt+G</kbd>) | `oxo-flow graph <file> [-f <format>]` — quick pick over `ascii`, `mermaid`, `dot`, `dot-clustered`, `tree`, `metro` (last choice remembered) |
| Resume from Checkpoint | `oxo-flow resume <checkpoint>` (quick pick over `**/.oxo-flow/checkpoint.json`) |
| Apply Reviewed Repair… | `oxo-flow run <workflow> --apply-patch <patch> --workdir <workdir>` — pick a failed run's checkpoint, then the reviewed patch file (see below) |
| Show Run Status | `oxo-flow status <checkpoint> --timing` (quick pick over checkpoint files, newest first) |
| Clean Outputs… | `oxo-flow clean <file> -n` preview → confirmation → `--force` (optionally `--orphans`) |
| Generate Pipeline with AI… | CLI backend: `oxo-flow template "<description>" --ai -o <file>` as a task; editor-model backend: `oxo-flow validate` gate before writing (see [AI pipeline generation](#ai-pipeline-generation)) |
| Show AI Provider Status | `oxo-flow ai` |
| Export JSON Schema (for Even Better TOML) | `oxo-flow schema > oxo-flow-schema.json` |
| Open Documentation | opens the guide in the system browser |
| Open Settings | jumps to `oxo-flow.executablePath` in VS Code settings |
| Report Issue / Suggest Improvement | opens a pre-filled GitHub issue with sanitized diagnostics (versions, platform, remote, settings, output tail — home paths masked; pipeline content is never attached: pipeline/TOML lines and rejected drafts are dropped from the attached tail before the report is built) |
| Show Commands… | opens the same command quick pick as the status bar item |

The core pipeline commands (Run Pipeline, Run Rule Targets…, Dry Run,
Validate, Lint, Format Document, Show DAG Graph) surface in the command palette only while an
`.oxoflow` editor is active, so the palette stays quiet in other files; the
remaining commands (Resume, Generate with AI, Clean, Status, AI Status,
Export Schema, Open Docs/Settings, Report Issue, Show Commands…) are always
available. (`oxo-flow: Jump to Rule` is an internal entry point used by
CodeLens/URI links and is hidden from the palette.) Long-running operations
(validate, lint, clean preview, status, AI status) show a progress
notification. Error toasts carry a **Report Issue** button that opens the
report with the error pre-attached.

Run / Dry Run / Graph execute as **tasks** (`type: "oxo-flow"`), so they get
a dedicated terminal panel, re-run support, and `tasks.json` customization:

```json
{
  "type": "oxo-flow",
  "workflow": "pipeline.oxoflow",
  "kind": "run",
  "jobs": 8,
  "keepGoing": true,
  "target": "results/all",
  "extraArgs": ["--profile", "slurm"]
}
```

`kind` selects the lifecycle: `run` (default), `dry-run`, `graph`,
`resume`, `generate`, or `apply-repair`. For `resume`, `workflow` holds the checkpoint path
(e.g. `.oxo-flow/checkpoint.json`); for `generate`, the task runs
`oxo-flow template "<description>" --ai -o <file>` with `extraArgs[0]` as
the description; for `apply-repair`, the task runs
`oxo-flow run <workflow> --apply-patch <patch> --workdir <workdir>` with the
`patch` and `workdir` definition fields; for `graph`, `format` selects the
`-f` output format (`ascii`, `dot`, `dot-clustered`, `tree`, `mermaid`,
`metro`; ASCII is the CLI default). A relative `workflow` resolves against
the task's workspace folder (the `tasks.json` scope) in multi-root
workspaces, not always the first folder. `oxo-flow.autoOpenGraph` opens the
graph only after a successful `run` task — never after `dry-run`, `graph`,
`resume`, `generate`, `apply-repair`, or the internal `clean` tasks.

### Apply Reviewed Repair (remediation continuity)

**Apply Reviewed Repair…** closes the third surface of the self-healing loop:
a repair patch a human reviewed — or another surface produced —
is applied through the SAME CLI verified-repair path everywhere, so the
reviewed patch is the thing that actually runs, with the same
`REPAIR_APPLIED` / `REPAIR_RERUN_*` narration and the same checkpoint
`repair_record` on every surface. The command:

1. Quick-picks a failed run's checkpoint (`**/.oxo-flow/checkpoint.json`).
2. Resolves the workflow: the workdir's staged `workflow.oxoflow`
   (web-created runs) when present, else the pipeline picker.
3. Asks for the reviewed patch document — a whole `.oxoflow` workflow in the
   exact shape the CLI's `apply_fix` writes (no diff grammar).
4. Executes `oxo-flow run <workflow> --apply-patch <patch> --workdir
   <workdir>` as a task.

The extension shells the CLI binary, so the extension's apply path IS the
CLI path by construction; the cross-surface parity harness
(`tests/remediation_continuity.rs` in the repository) proves the applied
workflow and the `REPAIR_*` checkpoint outcome converge across the CLI, the
web route (`POST /api/runs/{id}/apply-repair`), and this extension argv.
The patch applies only when a rule fails during the re-attempt, and the CLI
validates it against the workflow it replaces before any write — a patch
that would drop rules or sections is refused, never blind-written.

## Settings

| Setting | Default | Description |
| --- | --- | --- |
| `oxo-flow.executablePath` | `oxo-flow` | Path to the CLI binary (machine-overridable, e.g. for SSH remotes) |
| `oxo-flow.diagnosticMode` | `save` | `off`, `save`, or `type` |
| `oxo-flow.enableLintDiagnostics` | `true` | Merge `lint` findings into the Problems panel |
| `oxo-flow.runArgs` | `[]` | Extra arguments for Run Pipeline |
| `oxo-flow.formatOnSave` | `false` | Format the document with `oxo-flow format` on every save |
| `oxo-flow.autoOpenGraph` | `false` | Open the DAG graph after a successful `run` task only (last picked format, default ASCII) |
| `oxo-flow.ai.backend` | `auto` | Backend for **Generate Pipeline with AI**: `auto` uses the CLI provider when configured, else the editor language model; `cli` / `ide` force one path (the `ide` path validates every draft, re-validates the one repair round, and only then writes the file) |
| `oxo-flow.trace` | `false` | Log every CLI invocation to the *oxo-flow* output channel — each spawned CLI command as `[cli] …` and each task launch as `[task] …` |

## Remote and untrusted workspaces

The extension declares `extensionKind: workspace`, so in SSH / dev-container
sessions it runs **on the remote** where the pipelines and the CLI live. It
refuses to activate in untrusted workspaces because it shells out to the
local binary.

## See also

- [Editor Setup](../how-to/editor-setup.md) — other editors (Zed, Helix,
  Neovim, JetBrains, …) and Even Better TOML schema association
- [Workflow Format](workflow-format.md) — the full `.oxoflow` reference
