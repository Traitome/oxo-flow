# oxo-flow export-cwl

> **Archival interop, not a migration lane.** The CWL export is the third
> exporter (with [`export-dsl`](export-dsl.md) and container
> [`export`](export.md)). Its value is archiving and clinical review: a
> frozen CWL v1.2 document that captures what a concrete oxo-flow workflow
> declared. Import is a different story: `.oxoflow` → CWL export exists,
> CWL → `.oxoflow` import does not (see
> [LIMITATIONS.md](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md)).

Export a **concrete** `.oxoflow` workflow to one **CWL v1.2** document: a
`Workflow` skeleton plus one `CommandLineTool` per rule, packaged in a
single `$graph`. Every construct the export cannot carry faithfully is a
hard error naming it — the exporter never silently drops a directive and
never guesses.

## Usage

```
oxo-flow export-cwl [OPTIONS] <WORKFLOW>
```

## Scope: concrete workflows only

Per-instance fan-out is beyond a static export, so the exporter targets
CONCRETE, non-fanned workflows. Any engine wildcard (`{sample}`, `{chr}`,
`{meta.<column>}`, …) in an input/output pattern refuses, as do
`sample_pattern`, `[[pairs]]`, `[[values]]`, `[[sample_groups]]`,
`[[include]]`, `output_pattern` discovery, `when`-gates, `scatter`, and
`transform`. A plain DAG of concrete rules exports.

The export is also an **archival projection, not an execution contract**:
the emitted document carries the declared commands, I/O shapes,
environments, and resources — it does not carry the engine's runtime
semantics (the environment-variable allowlist, the scratch working
directory, `set -euo pipefail`). Treat the output as a record of what the
workflow declared, not as a drop-in replacement engine.

## Description

`export-cwl` reads the engine's parsed workflow model (`WorkflowConfig`
plus its DAG) and emits one deterministic document:

- the `$graph`'s first node is the `Workflow` skeleton (id `main`) — the
  root an executor picks for a `$graph` document;
- one `CommandLineTool` per rule follows, in declaration order, each with
  id = rule name;
- a rule consuming another rule's output is wired through the workflow's
  step `in`/`source` links (`run` references use the `#id` fragment form
  that resolves inside the same `$graph`).

Before rendering, `[defaults]` is folded onto the rules with the engine's
own `apply_defaults` (the documented `env_group` → inline → `[defaults]`
precedence the run path executes), so what the export maps — or refuses —
is the effective per-rule declaration.

The same honesty policy as [`import`](import.md) and
[`export-dsl`](export-dsl.md) applies:

- **Hard error, never silent loss.** Every refusal names the construct and,
  when the authored document can anchor it, its source line. The gate is
  exhaustive by construction: each rule and the whole document are checked
  against the handled field allowlists, so a model field with no CWL
  equivalent can never be dropped silently.
- **Deterministic.** Output is a pure function of the parsed workflow:
  tools emit in declaration order, ids and maps are sorted, requirement
  order is fixed, no timestamps. Two exports are byte-identical.
- **No second representation.** Memory sizes go through the scheduler's
  own `parse_memory_mb`, threads through the engine's `effective_threads`,
  `[defaults]` through `apply_defaults`.

## What is exported

### Per-rule mapping

| `.oxoflow` construct | Emitted CWL v1.2 |
|---|---|
| `[[rules]] name` (a CWL identifier) | one `CommandLineTool` node (`id` = rule name) + one workflow step |
| `resources.threads` (effective, when ≠ 1) | `ResourceRequirement.coresMin` |
| `resources.memory` (effective) | `ResourceRequirement.ramMin` (MiB — the engine's `M` values are 1024-based MB, so the mapping is exact) |
| `environment.docker` | `requirements` entry `DockerRequirement` with `dockerPull` |
| `envvars` | `EnvVarRequirement.envDef` (sorted by name) |
| `description` | `doc` |
| `input = ["…"]` (concrete paths) | tool inputs `in0`, `in1`, … of `type: File` |
| `output = ["…"]` | tool outputs `out0`, `out1`, … of `type: File` with `outputBinding.glob` |
| `shell` | `arguments` with one `valueFrom` binding carrying the command as one shell string under `ShellCommandRequirement`, with explicit `shellQuote: false` — a bare string argument is shell-quoted into a single word (the CWL default), which would reach `sh -c` as one command name |
| workflow-level source inputs (patterns no rule produces) | skeleton `inputs` of `type: File`; the declared pattern travels in each input's `doc` |
| sink outputs (patterns no rule consumes) | skeleton `outputs` with `outputSource: <step>/out<N>` |
| output paths with a parent directory | an `InitialWorkDirRequirement` entry pre-creating that directory (the engine pre-creates output parents via `create_rule_dir`; the empty-Directory entry uses the exporter's own inline expression under `InlineJavascriptRequirement`) |

Glob syntax in an output pattern (`out/*.txt`) is literal CWL glob syntax
and passes through to `outputBinding`. Engine wildcards in any pattern are
fan-out and refuse. The command body is emitted under
`ShellCommandRequirement` (`sh -c`) as a `valueFrom` binding with explicit
`shellQuote: false` — the same execution model an oxo-flow rule shell has —
so `>` redirects and uppercase environment references (`$PATH`) stay
faithful. (A bare `arguments` string would be shell-quoted into one word:
the reviewer-visible failure that motivated the explicit binding. The
end-to-end probe runs an exported two-step document under `cwltool` and
asserts the produced artifact for exactly this bug class.)

### Placeholder mapping

| Engine placeholder | Emitted CWL |
|---|---|
| `{input}` (single-input rule) | `$(inputs.in0.path)` |
| `{input[N]}` | `$(inputs.inN.path)` |
| `{output}` / `{output[N]}` (single-output rule for the bare form) | the declared literal path — the same path the output binding globs |
| `{threads}` / `{effective_threads}` | `$(runtime.cores)` |
| `{effective_memory_mb}` | `$(runtime.ram)` |
| `{config.key}` | the declared `[config]` value, baked in as a literal |

`[config]` keys no placeholder consumes refuse: the emitted document has no
parameter surface to carry them (engine-injected keys are exempt — they are
not authoring surface).

## Hard errors (nothing is written)

- **Environment backends other than docker.** Only a docker image spec maps
  faithfully (`DockerRequirement.dockerPull`). conda/mamba/pixi have no CWL
  requirement that pins an environment, and singularity/venv/modules have
  no faithful carrier — all are refused, never approximated with a hint.
- **Directives with no CWL counterpart.** Rule `log`, `benchmark`,
  `when`, `params`, `retries`, `retry_delay`, hooks (`pre_exec`,
  `on_success`, `on_failure`), `group`, `priority`, `target`, `localrule`,
  `optional`, `required = false`, `temporary`/`temp_output`/
  `protected_output`, `scratch`, `ancient`, `tags`, `report`, `script`
  (script files are not inlined), `output_pattern`, `scatter`,
  `transform`, `input_groups`, `expand_inputs`, `checkpoint`, `extends` —
  each error names the field.
- **Resources beyond cores and ram.** `gpu`/`gpu_spec`, `disk`,
  `time_limit`, `partition`, `groups`, and the NUMA options have no core
  CWL v1.2 requirement and refuse rather than approximating.
- **Workflow-level sections.** `[engine]`, `[metadata]` (inline rows),
  `metadata_schema`, `sample_pattern`, `wildcard_constraints`,
  `[[values]]`, `[[pairs]]`, `[[sample_groups]]`, `[[include]]`,
  `[[references]]`, `reference_dir`, `[resource_groups]`, `[citation]`,
  `[webhook]`, `[cluster]`, `[resource_budget]`, `[report]`, `[plugins]`,
  `[[reference_db]]`, and every `[workflow]` key other than
  `name`/`version`/`description` — each error names the section.
- **`[defaults] shell_prelude`.** The engine's defaults fold does not
  carry a prelude onto the rules, so allowing it would drop every rule's
  prelude silently; it refuses even though the serialized `[defaults]`
  table hides it.
- **Fan-out constructs.** Engine wildcards in patterns, `sample_pattern`,
  `scatter`, `transform`, pairs/values/sample-group tables — per-instance
  expansion is beyond a static export.
- **Shell constructs beyond one single-invocation command.** Pipes (`|`),
  `&&`, `||`, `;`, command substitution (`$(…)`, backticks), shell
  parameter expansion (`${…}` — it collides with CWL expression syntax),
  and input redirects/heredocs (`<`) all refuse. The scan is textual, not
  quote-aware: a metacharacter inside a quoted string refuses too, which
  is the fail-closed direction.
- **Wiring that cannot carry.** Ordering-only `depends_on` (CWL steps are
  connected by data links only), two rules producing one output pattern
  (the wiring would be ambiguous), non-list `input`/`output` forms, glob
  inputs, rule names that are not `[A-Za-z_][A-Za-z0-9_]*` identifiers or
  that collide with the skeleton's `main` id.
- **Unrenderable config values.** A `{config.key}` whose declared value is
  a table or array has no command-text rendering; a `{config.key}` with no
  declared value refuses.
- **Sensitive config values.** A consumed `[config]` key declared with the
  inline `sensitive = true` form refuses: the export bakes consumed values
  into the document as plaintext, and a sensitive key exists precisely so
  its value never lands in a stored artifact. The refusal never echoes the
  value.

`[types.*]` catalogs and per-rule `types` contracts are **not** errors but
loud warnings: CWL has no BioTypes counterpart, and guessing EDAM format
IRIs would be a guess.

## Validation

The emitted document parses under `cwltool --validate` — verified for real
when `cwltool` (a `pip install`) is available: the probe test
`tests/cwl_export_cwltool.rs` runs it and records the result, and skips
with a recorded reason when `cwltool` is absent (the same absent-engine
convention as the import execution-equivalence harness). Validation pins
the document shape; it does not execute the tools.

## Determinism

Two exports of the same workflow are byte-identical (pinned by tests at
both the library and CLI level). The emitted YAML quotes anything that is
not a plain identifier-shaped scalar — the conservative direction for
generated YAML.

## Options

| Option | Description |
|--------|-------------|
| `<WORKFLOW>` | Path to the `.oxoflow` workflow file |
| `-o, --output <FILE>` | Write the CWL document to a file (prints to stdout if omitted). Refuses to overwrite an existing file — same "generators never clobber" convention as `export-dsl` |
| `-v, --verbose` | Enable verbose (debug-level) logging |
| `--quiet` | Suppress non-essential output |
| `--no-color` | Disable colored output |
| `--json` | Output machine-readable JSON to stdout |

## JSON output

With `--json`, one machine-readable document is emitted on stdout (the
`export-dsl --json` precedent):

```json
{
  "tool": "oxo-flow export-cwl",
  "workflow": "pipeline.oxoflow",
  "format": "cwl",
  "accepted": true,
  "warnings": [],
  "cwl": "### Exported from oxo-flow by `oxo-flow export-cwl`.\n..."
}
```

- `accepted` — `true` when the warnings list is empty (a warning means a
  survivable nuance, e.g. dropped `types` contracts); hard
  incompatibilities abort the command with a named-construct error instead.
- The document is byte-stable: two exports of the same workflow emit
  identical JSON.
- With `-o`, the file is written exactly as in the human path and the
  document is still emitted.

## Examples

```bash
# Export a concrete workflow to CWL on stdout
oxo-flow export-cwl workflow.oxoflow

# Write a .cwl file for an archive
oxo-flow export-cwl workflow.oxoflow -o archive/workflow.cwl

# Validate the emitted document (cwltool via pip)
cwltool --validate archive/workflow.cwl

# Machine-readable export report
oxo-flow export-cwl workflow.oxoflow --json
```

## Notes

- The exporter is deliberately narrow, one direction (`.oxoflow` → CWL
  v1.2) over the concrete subset documented here. CWL import does not
  exist, and WDL import/export do not exist — asking for them is a hard
  error, not a best-effort translation.
- Why per rule? A CWL `CommandLineTool` is the honest unit for one oxo-flow
  rule: one command, declared inputs/outputs, one environment. Anything the
  rule-level document cannot say about the workflow lives in the skeleton —
  and anything neither can say refuses at export time.

## See Also

- [oxo-flow export-dsl](export-dsl.md) — the Nextflow DSL2 export lane
  (round-trip subset)
- [oxo-flow import](import.md) — the Nextflow/Snakemake import subset; the
  same fail-closed discipline
- [oxo-flow export](export.md) — container packaging
- [LIMITATIONS.md](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md)
