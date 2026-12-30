# `oxo-flow format`

Reformat a `.oxoflow` file into canonical TOML form (in place by default).
Formatting re-serializes the parsed configuration: sections and map keys are
emitted in sorted order and comments are dropped.

---

## Usage

```
oxo-flow format [OPTIONS] <WORKFLOW>
```

---

## Arguments

| Argument | Description |
|---|---|
| `<WORKFLOW>` | Path to the `.oxoflow` workflow file |

---

## Options

| Option | Short | Default | Description |
|---|---|---|---|
| `--output` | `-o` | in place | Write formatted output to this path instead of rewriting the input file |
| `--check` | — | — | Check if the file is already formatted without writing it (exit 0 if formatted, exit 1 if not) |
| `--verbose` | `-v` | — | Enable verbose (debug-level) logging |
| `--quiet` | — | — | Suppress informational output — the version banner is omitted; the `Formatted workflow written to …` confirmation, errors, and warnings are unaffected (verified: output is byte-identical with `--quiet`) |
| `--no-color` | — | — | Disable colored output |

> The global `--json` flag is **not supported** by this command — passing it fails fast instead of being silently ignored. Machine-readable output is available from the commands listed in [`init`](init.md#options), the canonical `--json` support list (the CLI generates it from one registry, so it cannot drift).

---

## Examples

### Format in place

```bash
oxo-flow format pipeline.oxoflow
```

### Save formatted output to a new file (input untouched)

```bash
oxo-flow format pipeline.oxoflow -o formatted.oxoflow
```

### Check formatting in CI

```bash
oxo-flow format pipeline.oxoflow --check
```

`--check` parses and formats the workflow in memory and compares the result
with the file on disk; it writes nothing. A matching file prints
`✓ pipeline.oxoflow is already formatted` and exits 0; a file that differs
prints `✗ pipeline.oxoflow needs formatting` and exits 1. Leading and
trailing whitespace of the file is ignored by the comparison.

Formatting is a full re-serialization from the parsed configuration, not a
whitespace-only pass:

- Top-level sections are emitted in **alphabetical** order — `[config]` and
  `[defaults]` come first, `[[rules]]` comes before `[workflow]` — and keys
  inside map-backed sections (`[config]`, `[metadata]`, include `params`,
  `envvars`, `[rules.resources]`, rule fields, …) are sorted alphabetically.
- Every comment is dropped: standalone comments, comments inside tables, and
  trailing comments on a value. A `#` inside a quoted string is data and is
  preserved.
- Inline tables can be re-emitted as sub-tables (`envvars = { GREETING = "…" }`
  becomes `[rules.envvars]`; a declarative `[config]` entry becomes a
  `[config.some_key]` sub-table), and quoting and indentation are normalized.
  See [Notes](#notes) for the round-trip rules (`[config]` declarations,
  engine-injected keys).

The shipped teaching files are intentionally **not** canonical:
`oxo-flow init` scaffolds, every built-in
[oxo-flow template](template.md) output, and every
`examples/gallery/*.oxoflow` file keep `[workflow]` first and carry
explanatory comments, so `--check` reports them as needing formatting as
shipped. That is expected, not a workflow error. Running `format` in place
on one removes its comments; use `-o` to write a canonical copy and leave
the teaching file intact.

Adopt `--check` for workflows your project owns: run
`oxo-flow format pipeline.oxoflow` once, commit the canonical result, then
enforce `--check` in CI. Do not enable `--check` on a fresh `init` scaffold
or on template/gallery files unless you have formatted them first.

---

## Output

```
[[rules]]
name = "step1"
input = ["input.txt"]
output = ["output.txt"]
shell = "cat input.txt > output.txt"

[workflow]
name = "my-pipeline"
version = "0.1.0"
```

---

## Notes

- The formatter ensures consistent indentation and key ordering: top-level
  sections and map-backed sections (`[config]`, `[metadata]`, include
  `params`, …) are emitted with keys in **sorted** order (`[[rules]]` before
  `[workflow]`), so the same file always formats to the same bytes — the
  property `--check` relies on
- Internal parse state is never emitted: declarative `[config]` entries
  (`key = { default = …, required = true, sensitive = true, … }`) roundtrip
  as declarations with every field preserved (`default`, `required`, `help`,
  `sensitive`, `type`, `choices`, `range`, `must_exist`) — never as a
  `[config_meta]` section. Scalar defaults are normalized to strings, so a
  formatted file whose source used `default = 4` carries `default = "4"`.
  `sensitive = true`, `required` and the other validators therefore keep
  applying after a format roundtrip. Keys the formatter emits as
  `[config.<key>]` sub-tables are TOML-identical to inline tables and
  reparse as the same declaration
- Engine-injected keys are **not** emitted — they are re-derived at every
  parse, so leaving them out is what makes `format` converge with
  `format --check`: the fan-out lists `samples_list`, `samples_<group>`,
  `pairs_list`, `paired_pairs_list`, `paired_pairs_count`, and the
  reference-derived `config.<name>` values (`[[references]]` outputs and
  `reference_dir` paths). Rows loaded from `metadata_file` are not
  emitted either — only inline `[metadata.<id>]` rows are. User-declared
  values (for example an authored `samples_list = "manual"`) are preserved
  verbatim
- `--check` is recommended for CI/CD pipelines **on a project's own
  canonical files**: format them once, commit, then check them. It is not a
  check for the shipped teaching files (`init` scaffold, templates, gallery
  examples), which fail it by design — see
  [Check formatting in CI](#check-formatting-in-ci)
- The file is re-serialized from the parsed configuration, so comments are
  not preserved: standalone, inside-table, and trailing comments are all
  dropped (a `#` inside a quoted string is data). Inline tables may be
  emitted as sub-tables, and quoting/indentation are normalized.
