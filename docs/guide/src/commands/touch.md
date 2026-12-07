# `oxo-flow touch`

Mark workflow outputs as up-to-date without re-executing rules.

---

## Usage

```
oxo-flow touch [OPTIONS] <WORKFLOW> [OVERRIDES]...
```

---

## Arguments

| Argument | Description |
|---|---|
| `<WORKFLOW>` | Path to the `.oxoflow` workflow file |
| `[OVERRIDES]...` | Direct config overrides as trailing positionals — the forms `KEY=VALUE` and `--KEY=VALUE` work for any key; the bare space form `--KEY VALUE` is accepted only for keys declared with the declarative inline-table syntax (`key = { default = … }`) and is rejected as an unknown argument for plain `key = "value"` keys (touch's override gate sees only the declarative keys, so a space-form plain-key override is indistinguishable from a mistyped option). Needed when outputs or wildcard expansion branch on `{config.*}`. Command flags must come **before** the overrides. |

---

## Options

| Option | Short | Description |
|---|---|---|
| `--rule` | `-r` | Specific rule(s) whose outputs to touch |
| `--workdir <DIR>` | `-d` | Working directory the outputs live in (default: the workflow file's directory) |
| `--arg <KEY=VALUE>` | | Config override (`KEY=VALUE` or `--KEY VALUE`); touch validates output paths against the overridden values — the same machinery as the `[OVERRIDES]...` positionals |
| `--verbose` | `-v` | Enable debug-level logging (global) |
| `--quiet` | — | Suppress informational output — the version banner is omitted; the per-file `✓` confirmations, the `Done:` summary, errors, and warnings are unaffected (verified: touch prints them under `--quiet`) (global) |
| `--no-color` | — | Disable colored output, also respects the `NO_COLOR` environment variable (global) |

---

## Examples

### Touch all outputs

```bash
oxo-flow touch pipeline.oxoflow
```

### Touch outputs of a specific rule

```bash
oxo-flow touch pipeline.oxoflow -r bwa_align
```

### Touch outputs whose paths depend on config

```bash
# Output pattern "{config.out_dir}/x.bam" — resolve against the override,
# exactly as `run` would with the same value
oxo-flow touch pipeline.oxoflow out_dir=results/cohort-A
```

---

## Output

```
oxo-flow v0.33.0 — Rust-native bioinformatics pipeline engine
  ✓ sample1.bam
  ✓ sample1.bam.bai
  ✓ sample2.bam
  ✓ sample2.bam.bai

Done: 4 files touched, 0 wildcard patterns skipped
```

---

## Notes

- Updates the modification time of output files to the current time
- If an output file does not exist, an empty file will be created
- Useful for forcing the engine to skip rules when outputs were generated externally
- Wildcard output patterns (`results/{sample}.bam`) are **expanded** through
  the workflow's declared sample/pair domain (and `--samples` / config
  overrides) and every concrete instance is touched. A pattern is skipped
  only when it cannot be expanded at all (no binding source, or an expansion
  error) — the summary reports that count
- Config overrides reuse `run`'s override machinery, so `touch` and `run`
  agree on what an override means and on the resolved output locations
