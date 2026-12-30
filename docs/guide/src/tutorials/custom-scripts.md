# Writing Custom Scripts

This tutorial bridges the gap between running standard shell commands and writing complex logic within oxo-flow. Often, a single shell command isn't enough to process bioinformatics data, and you'll need to embed Python, R, or Bash scripts into your workflow.

---

## The `script` Directive

Instead of a `shell` command, a rule can declare a `script` field that points to an external script file. The interpreter is auto-detected from the file extension, and the script runs inside the rule's declared environment.

---

## A Complete Example

Here is a runnable two-step pipeline where each step is a Python script. Every rule declares its `input` and `output` arrays — that is what connects script-based rules into the DAG.

### 1. The workflow (`count.oxoflow`)

```toml
[workflow]
name = "count-reads"
version = "0.1.0"

[config]
sample = "SAMPLE_01"

[[rules]]
name = "count"
input = ["raw/{config.sample}.fastq"]
output = ["counts/{config.sample}.count.txt"]
script = "scripts/count_reads.py {input[0]} --min-quality {params.min_q} -o {output[0]}"

[rules.params]
min_q = 20   # ← defines {params.min_q} used above

[rules.environment]
conda = "envs/py.yaml"

[[rules]]
name = "summarize"
input = ["counts/{config.sample}.count.txt"]   # ← consumes count's output: DAG edge
output = ["reports/{config.sample}.summary.txt"]
script = "scripts/summarize.py {input[0]} -o {output[0]}"

[rules.environment]
conda = "envs/py.yaml"
```

`summarize` depends on `count` automatically — its `input` matches `count`'s `output`, so the DAG engine infers the edge. No explicit declaration needed.

### 2. The environment file

Both rules declare `environment = { conda = "envs/py.yaml" }`, so create that file first — otherwise the conda setup step fails with `EnvironmentFileNotFound: 'envs/py.yaml' file not found` (a YAML-file-not-found hint appears in the error output):

```yaml
# envs/py.yaml
name: py
channels:
  - conda-forge
dependencies:
  - python=3.12
```

The environment is created on the first `run` with `conda env create -f`,
which always consults the Anaconda default channels. Recent Anaconda conda
releases (26.1+) refuse that until their Terms of Service are accepted, even
when the YAML lists only `conda-forge`; `oxo-flow` adds a `Hint:` with the
accept commands to that failure. Accept the ToS once or use
Miniforge3 — see [Conda environment creation fails with Anaconda Terms
of Service (ToS) error](../how-to/troubleshooting.md#conda-environment-creation-fails-with-anaconda-terms-of-service-tos-error).

### 3. The scripts

`scripts/count_reads.py`:

```python
#!/usr/bin/env python3
"""Count reads above a minimum quality threshold."""
import argparse

parser = argparse.ArgumentParser()
parser.add_argument("fastq", help="input FASTQ file")
parser.add_argument("--min-quality", type=int, default=20)
parser.add_argument("-o", dest="out", required=True, help="output file")
args = parser.parse_args()

count = 0
with open(args.fastq) as f:
    for line in f:
        if line.startswith("@"):
            count += 1

with open(args.out, "w") as f:
    f.write(f"{count}\n")
print(f"counted {count} reads")
```

`scripts/summarize.py`:

```python
#!/usr/bin/env python3
"""Turn a count file into a one-line summary."""
import argparse

parser = argparse.ArgumentParser()
parser.add_argument("count_file", help="input count file")
parser.add_argument("-o", dest="out", required=True, help="output file")
args = parser.parse_args()

with open(args.count_file) as f:
    n = f.read().strip()

with open(args.out, "w") as f:
    f.write(f"total reads: {n}\n")
print(f"wrote summary: {n} reads")
```

### 4. Run it

Create a tiny FASTQ file to process, then run the pipeline:

```bash
mkdir -p raw
printf '@read1\nACGTACGT\n+\nIIIIIIII\n@read2\nTGCATGCA\n+\nIIIIIIII\n' > raw/SAMPLE_01.fastq

oxo-flow run count.oxoflow
# ✓ count (0.1s)
# ✓ summarize (0.1s)
cat reports/SAMPLE_01.summary.txt
```

---

## How `{params.*}` Works

`{params.<key>}` placeholders refer to the rule's `[rules.params]` table — key-value pairs scoped to a **single rule** (unlike `{config.*}`, which is global):

```toml
[rules.params]
min_q = 20            # integer → "20"
genome = "hg38"       # string
```

```bash
script = "analyze.py --min-quality {params.min_q} --genome {params.genome} {input[0]}"
# Expands to: analyze.py --min-quality 20 --genome hg38 raw/SAMPLE_01.fastq
```

| Placeholder | Scope | Defined in |
|-------------|-------|-----------|
| `{params.<key>}` | One rule | `[rules.params]` |
| `{config.<key>}` | Whole workflow | `[config]` |
| `{input[N]}` / `{input}` | One rule | `input` array |
| `{output[N]}` / `{output}` | One rule | `output` array |
| `{threads}` / `{memory}` | One rule | `threads` / `memory` fields |

All placeholders are expanded **before** the script is launched, so the script itself never sees `{...}` syntax — it receives concrete values as command-line arguments.

---

## Script Edits and Re-execution

The script file is part of the rule's identity. The engine fingerprints the
declared `script` path **and** the file's content, so an edited script is
picked up on the next run.
Editing a script file in place re-executes the rules that use it, while an
unchanged script keeps the completed rules reusable (`run` reports a changed
rule definition instead of `already completed`). The same content digest
is pinned by the workflow lock — an edit fails `oxo-flow lock --check` and
`run --locked` with `LOCK-008` until the lock is regenerated.

You do **not** need to list the script in the rule's `input` array to get
this. `input` names the **data** a rule consumes; the script is execution
code, and the content fingerprint above already covers it.

`validate` also rejects a `script` file that does not exist at plan time
(error `E025`, resolved relative to the workflow directory); `lint` reports
the same condition as warning `W045`. The declaration may be interpreter-led
(`script = "python scripts/gen.py"`, `bash scripts/x.sh`,
`/usr/bin/env python scripts/x.py`) — including path-qualified and
version-suffixed interpreter names (`/usr/bin/python3`, `python3.11`): the
fingerprint, the lock, and the existence check all follow the script
argument, not the interpreter token. At execution the interpreter-led form
runs the declared interpreter (or the explicit `interpreter` override, which
replaces the declared interpreter token even when no script file is
identifiable — `python -m module`, a dynamic path, inline code; an `env -S`
split-string token that bundles flags is left intact so no flags are dropped)
with the script path anchored to the workflow directory; the interpreter token
and arguments are never treated as the script path. A form with no
identifiable script file (`python -m module`, inline `bash -c 'inline'`) runs
as a shell command as written.
For these static checks, separate-value interpreter flags (`python -X utf8`,
`bash -o pipefail`, `perl -I lib`, `julia --threads auto`,
`ruby --dump insns`, `Rscript --encoding UTF-8`, `bash --rcfile file`,
`env -u NAME`) are consumed, plain `R`'s `--file=FILE`/`-f FILE` names the
script itself (`Rscript` supports neither form, but its space-separated
`--file FILE` leaves `FILE` as the positional script). Julia's `--project`,
`--optimize`, `--debug-info`, and `--min-optlevel` take only attached values;
standalone flags keep the next token as the script
(`julia --project scripts/x.jl`), while short `-O`/`-g` require a level
argument (`-O2`/`-O 2`, `-g1`/`-g 1`; `julia -O scripts/x.jl` consumes the
path as the level). Inline-code and module forms (`bash -c`/`-lc`,
`python -c`/`-Bc`/`-m`, `julia -m`/`--module`, `perl -e`/`-ne`) have no
script file, and an `env -S` split string selecting inline code or a module
(`'python3 -m pkg'`, `'bash -c ...'`) is a no-script form (a script embedded
inside the split string itself is not checked). A path-qualified first token
sharing an interpreter basename (`scripts/R`, `scripts/env`) is treated as a
bare script path unless its path looks like an interpreter location (a
`bin`/`shims` component or an `/opt` path). A shell-expanded token (`$PWD/…`,
`~/…`, `$VAR`, backticks, an unquoted wildcard) and a form with no
identifiable script file (`python -m module`) are left to the shell — no
existence error, no content tag, no lock pin; a shell-quoted or escaped
literal path (including spaces and parentheses) is resolved as one word and
checked/pinned like any static path (`$`, backticks, and `{...}` placeholders
stay dynamic even inside quotes). Wildcards and `{config.*}` are expanded per
instance before a run fingerprints the rule, so each expanded script file is
content-checked; only the as-authored declaration seen by `validate`/`lint`
and the workflow lock cannot resolve a wildcard statically.

## Passing Files to Scripts

Scripts receive file paths as ordinary command-line arguments. Use `{input[N]}` / `{output[N]}` placeholders in the `script` string to pass them:

```toml
script = "scripts/align_stats.py {input[0]} --bam-out {output[0]} --threads {threads}"
```

For scripts that prefer stdin/stdout streams, wrap them in `shell` instead:

```toml
shell = "samtools view -h {input[0]} | python scripts/filter.py > {output[0]}"
```

---

## Interpreter Detection

For a bare script path the interpreter is detected automatically, in this
order (an interpreter-led declaration uses its own interpreter token; an
explicit `interpreter` field replaces that token, except an `env -S`
split-string token that bundles flags, which is left intact):

1. **Explicit `interpreter` field** on the rule
2. **Custom `[workflow.interpreter_map]`** in the workflow metadata. Every
   mapped value is path-validated like an explicit `interpreter` when the
   workflow loads (see [Interpreter Path Validation](../reference/workflow-format.md#interpreter-detection)).
3. **Built-in defaults** based on file extension:

| Extension | Interpreter |
|-----------|-------------|
| `.py` / `.py3` | `python` / `python3` |
| `.R` / `.r` | `Rscript` |
| `.sh` / `.bash` | `bash` |
| `.jl` | `julia` |
| `.pl` | `perl` |
| `.rb` | `ruby` |
| `.qmd` / `.Rmd` | `quarto render` |
| `.ipynb` | `jupyter nbconvert --to notebook --execute` |
| `.smk` | `snakemake` |
| `.nextflow` | `nextflow run` |
| `.wdl` | `miniwdl run` |

---

## Combining `shell` and `script`

When both are declared, `shell` runs first, then `script`:

```toml
[[rules]]
name = "qc_and_report"
shell = "mkdir -p results/"
script = "scripts/qc_report.R {input[0]} results/"
```

Outputs are verified **after both** complete.

---

## Scripts vs. Shell Commands

| | `shell` | `script` |
|---|---|---|
| Best for | Short commands, one-liners, pipes | Multi-step logic, complex programs |
| Language | Any shell (bash, sh) | Any language with an interpreter |
| Interpreter | Shell itself | Auto-detected from extension, `interpreter` field, or `[workflow.interpreter_map]`; an interpreter-led `script` declaration uses its own interpreter token unless overridden |
| Dependency tracking | Same | Same |
| Output verification | Same — declared outputs must exist after completion | Same |

---

## See Also

- [Script Execution (workflow format)](../reference/workflow-format.md#script-execution-script) — full reference for the `script` field
- [Custom Interpreters (`interpreter_map`)](../reference/workflow-format.md#custom-interpreters-interpreter_map) — mapping extensions to interpreters
- [Command Reference](../commands/run.md) — running workflows
