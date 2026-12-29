# `oxo-flow format`

Reformat a `.oxoflow` file into canonical TOML form (in place by default).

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
| `--check` | — | — | Check if the file is already formatted (exit non-zero if not) |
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

- The formatter ensures consistent indentation and key ordering: map-backed
  sections (`[config]`, `[metadata]`, include `params`, …) are emitted with
  keys in **sorted** order, so the same file always formats to the same
  bytes — the property `--check` relies on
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
- Using `--check` is recommended for CI/CD pipelines to enforce style consistency
- The file is re-serialized from the parsed configuration, so comments are not preserved
