# `oxo-flow lint`

Run best-practice linting checks on a `.oxoflow` file.

---

## Usage

```
oxo-flow lint [OPTIONS] <WORKFLOW>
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
| `--strict` | — | — | Treat warnings as errors (non-zero exit) |
| `--ai` | — | — | Enable AI-powered semantic linting |
| `--verbose` | `-v` | — | Enable verbose (debug-level) logging |
| `--quiet` | — | — | Suppress informational output — the version banner is omitted; lint diagnostics and the summary are printed regardless (verified: output is byte-identical with `--quiet`) |
| `--no-color` | — | — | Disable colored output |
| `--json` | — | — | Output machine-readable JSON to stdout; under `--json` nothing human is written to stderr (same convention as `validate --json`) |

---

## Examples

### Run standard linting

```bash
oxo-flow lint pipeline.oxoflow
```

### Run strict linting

```bash
oxo-flow lint pipeline.oxoflow --strict
```

---

## Output

```
oxo-flow v0.38.1 — Rust-native bioinformatics pipeline engine
  warning [W003]: rule has no description (rule: bwa_align)
    hint: add description = "Brief one-line description of what bwa_align does" to this rule
  info [W004]: rule has a shell command but no log file specified (rule: bwa_align)
    hint: add log = "logs/bwa_align.log"
  info [W007]: leaf rule (no dependents) could be marked as target = true (rule: fastqc)
    hint: add target = true to this rule
  info [W025]: rule uses deprecated rule-level threads/memory (rule: bwa_align)
    hint: replace `threads = N` / `memory = "8G"` with `resources.threads = N` / `resources.memory = "8G"` under this rule

Summary: 0 errors, 1 warning, 3 info
```

Each diagnostic prints a `hint:` line (when a suggestion exists) showing
the fix, matching the style of `validate` and `run` output.

The `Summary: N errors, M warnings, K info` line is part of the output
contract and is printed on EVERY human-readable run — including a parse
failure, where lint prints `Summary: 1 error, 0 warnings, 0 info` (the
parse error counts as one error) before the error block and the exit-1
result. Scripts that scrape the summary can therefore rely on it exactly
when lint fails. Under `--json` the same failure arrives as one
`diagnostics` entry with `severity: "error"` and `code` = `PARSE` for a
syntax/deserialization error or `NOT_FOUND` when the workflow file does not
exist (the same codes `validate --json` and `dry-run --json` report).

Under `--json` the command writes only the JSON document to stdout and
nothing human to stderr — no banner, no diagnostic blocks, no `Summary:`
line, no AI narrative (the same `--json` convention as `validate --json`;
the only stderr output is the tracing layer and the final `Error:` line on
a failing exit). The document carries `command`, `workflow`, `strict`,
`diagnostics` (each with `severity`, `code`, `message`, `rule`,
`suggestion`, and `coercion_rule` when present), `metadata` (the
metadata-contract findings, see below), `error_count`, `warning_count`,
`info_count`, and `passed` (`error_count == 0 && (!strict || warning_count
== 0)`). A parse failure carries `"metadata": []` so the key is present on
every document.

`lint` evaluates the [metadata contract](validate.md#metadata-contract-findings-meta-)
(`META-001`–`META-012`) exactly like `validate`: the findings live in the
dedicated `metadata` array of `--json` output (never duplicated in
`diagnostics`), error findings count into `error_count` and fail the
command with exit 1, warnings count into `warning_count` (and `--strict`),
and the human output prints one line per finding before the `Summary:`
line.

`lint` runs the same format/DAG validation pass as `validate`, so it
includes every format-level `validate` error, including
[E024](../reference/glossary.md#diagnostic-codes) for an engine-reserved
placeholder that can never be substituted where it appears (`{log}`/
`{log[0]}` without `log =`, `{log[N]}` with N > 0, `{memory}` without
memory, `{chunks}` outside a transform combine shell, and a
`{values.<name>}` reference no `[[values]]` table or fan-out binding of
the rule supplies — the unambiguous namespaced form, whereas a bare
`{name}` may be a legitimate shell brace program and stays literal). A
declared table, a pair/group metadata column, `sample`/`group`, an
`input_groups` key, or a discovered `output_pattern` wildcard on a real
consumer all bind `{values.<name>}` and suppress the finding; a scatter
variable does not (the scatter pass is wildcard-only — the bare
`{scatter_variable}` works, `{values.<scatter_variable>}` is E024), and
neither do `envvars` values, string parameter values, or the `benchmark`
path — those surfaces never receive the namespaced expansion even for a
declared table or bound combo name. See [`validate`](validate.md) for the
full surface list.

`W034` (an `{input[N]}`/`{output[N]}` reference out of range or a named
key the rule does not declare) and
`W024` (a wildcard with no declared source) are warnings; the wording now
distinguishes the surfaces: an unbound wildcard in an `output` path is
rejected by `run` before the rule spawns, an unbound wildcard in an
`input` path stays literal, and a shell-only token executes literally.
When the wildcard name matches a `[config]` key, W024's hint names the
likely typo (`{outdir}` → `{config.outdir}`).

W024 scans the **shell** surface with the engine's shell-aware brace
traversal (the same one behind the execution-time placeholder gate):
`${VAR}` is shell parameter expansion, not an engine placeholder, so
`shell = "X=1; echo ${X} > {output}"` produces no wildcard warning. Both
per-instance fan-out expansion and the executor renderer apply the same
rule and leave the whole `${...}` group intact (`echo ${threads}` reaches
the shell as written, never as `${4}`; `${q:-{sample}}` stays literal even
when `{sample}` fans out). Path
surfaces — `input`, `output`, `log`, `benchmark`, and `script` — are
rendered by the engine rather than parsed by a shell, so they keep the
plain wildcard scan; even an interpreter-led `script` declaration is scanned
as one path-surface field rather than shell-parsed.

[W007](../reference/glossary.md#diagnostic-codes)
suggests `target = true`: a rule marked as a target is built by default
when `oxo-flow run` is invoked without an explicit `-t`, so marking the
final leaf rules (like `fastqc` above) makes them part of the default
run — see [Workflow Format: Priority and Targeting](../reference/workflow-format.md#priority-and-targeting).
[W025](../reference/glossary.md#diagnostic-codes) flags the deprecated rule-level `threads = N` / `memory = "8G"`
fields (superseded by `[rules.resources]` in v0.4) so old workflows
surface the migration instead of silently keeping their old settings —
see [Workflow Format: Rule resources](../reference/workflow-format.md#resources-extended).
[W031](../reference/glossary.md#diagnostic-codes) flags a consumer rule that reads the output of a `when`-gated
producer without a `when` gate of its own: when the producer's gate is
off, its files never appear and the consumer's inputs cannot be resolved
at plan time (dry-run `input ✗`) or the run fails outright. Wildcard
templates match after canonicalizing every `{...}` placeholder, and
fully literal paths match literally — a literal input of a gated
producer is the same hazard. The repair is either a matching `when` gate
on the consumer or splitting it into `when`-gated variants (the
`multiqc`/`multiqc_pseudo` idiom). Consumers that declare their
tolerance for a missing producer are not flagged: `optional = true` /
`"any"` rules, `input_groups` disk-discovery fallbacks, and consumers
that already carry any `when` gate.
[W033](../reference/glossary.md#diagnostic-codes) flags two rules that write the same output path — including
differently-named wildcards over the same template (`variants/{smp}.vcf`
vs `variants/{sample}.vcf`) and identical literal paths. The engine does
not refuse to run: both rules execute and the second to finish silently
overwrites the first (verified live with a run reporting
success while both colliding rules executed), so downstream rules consume
the wrong file. The repair is distinct output directories per writer —
or a `when` gate when the two rules are mutually exclusive alternatives
(the `wgs_coverage`/`wes_coverage` idiom). Multi-producer outputs remain
a supported feature, so this is a warning, not an error. `{config.*}`
placeholders are resolved against the parsed config before the templates
are compared, so `{config.out_dir}/{sample}.vcf` collides with its literal
counterpart `results/{sample}.vcf` when `out_dir = "results"` — and does
not collide with `{config.alt_dir}/{sample}.vcf` when the values differ.

When both writers carry meaningful `when` gates that are *complementary
empty-string checks on the same expression* — `X != ''` on one and
`X == ''` on the other (the paired/tumor-only
`mutect2_paired`/`mutect2_tumoronly` shape) — each rule runs exactly when
the other does not, so the pair can never race and the collision is not
reachable at runtime. W033 then downgrades to an **info** note naming the
shared expression ("... their `when` gates are complementary on 'X' —
collision is not reachable at runtime") instead of the warning. The
detection is deliberately narrow: a single top-level `==`/`!=` whose
right side is the empty-string literal `''` or `""` and whose left side
is the same bare `config.<name>` or `wildcard.<name>` reference on both
sides. That is the one shape the detector proves with exact complement
semantics — compound conditions (`&&`/`||`),
comparison operators
other than `==`/`!=`, function-call or unqualified-identifier left
sides, different expressions, non-empty or unquoted
right-hand sides, and pairs where either writer is ungated all keep the
plain warning — a syntactic complement there would not prove a runtime
one: a shared disjunct short-circuits both gates to true, and since
issue #1717 an undecodable comparison decides false (fail closed) rather
than falling back to default-true, so only the exact complementary shape
is downgraded.
See
[Troubleshooting → Output collisions](../how-to/troubleshooting.md#output-collisions-silent-overwrite).
[W034](../reference/glossary.md#diagnostic-codes) flags an `{input[N]}` / `{output[N]}` placeholder whose index is out
of range, or a named `{input.key}` / `{output.key}` whose key the rule
does not declare. The substitution loop only renders indices `0..len`
(list-form: declaration order; map-form: keys in sorted order; dir-form:
the single entry), and only renders named references for declared keys —
anything else survives rendering as literal brace text, so the tool is
invoked with a path like `{input[5]}` and fails with an unrelated
"No such file" error that hides the real mistake. The repair depends on
the input shape: use an in-range index (map-form indices follow the
rule's sorted keys, not the text order), switch to the bare `{input}` /
`{output}` form to interpolate all entries, or — preferred for
role-bearing IO — declare a map and use named access (`tumor = "..."` +
`{input.tumor}`), which also survives reordering. Lines that are comments
in the rendered script are exempt, and `script` paths are checked the
same way as inline `shell`.
[W032](../reference/glossary.md#diagnostic-codes) flags a `[config]` key whose *name* looks like a secret
(`token`, `secret`, `passwd`, `password`, `credential`, `api_key`,
`access_key`, `private_key`, `ssh_key`, `key` — matched at word/segment
boundaries, so names that merely contain these as a substring, like
`tokenize` or `password_length_hint`, are not flagged) but is not
declared `sensitive`: its value then lands in plaintext in command
records, stderr tails, and the checkpoint — credential leakage on shared
clusters and in CI artifacts. The repair is the declaration itself:

```toml
[config]
api_token = { default = "sk-...", sensitive = true }
```

Declared-sensitive keys are env-routed and masked on disk, so W032
never flags them — see
[`[config]` — Configuration Variables](../reference/workflow-format.md#config-configuration-variables).

[W035](../reference/glossary.md#diagnostic-codes) flags a command that
reads a shell glob — e.g. `cat stats/*.count.txt` — in a rule that
declares no inputs. The shell expands the glob at run time, so the DAG
builder never sees the individual files: the rule gets no edges against
the rules that produce them and can be scheduled before they exist,
failing with `cat: 'stats/*.count.txt': No such file or directory`. The
repair is to declare the glob in `input = [...]` — glob inputs are compiled by
the DAG builder and linked to every matching producer output, so they
create real edges — or, for gather/fan-in steps, to list the files via
`expand_inputs`. Pattern arguments (`find data -name '*.tmp'`) and
cleanup commands (`rm -rf build/*`) are not data reads and are not
flagged.

[W036](../reference/glossary.md#diagnostic-codes) flags a rule that
declares `input_function`. The field is parsed and round-tripped, but
the engine performs no dynamic input resolution — the function is
never called, so the rule's input list stays exactly as declared.
Because `input_function` also suppresses W035's glob-only heuristic,
an undeclared-glob rule would otherwise look silently safe; W036
fires alongside so the missing dynamic behavior is never invisible.
The repair is to declare the inputs statically (`input = [...]`,
glob inputs, or `expand_inputs`).

[W037](../reference/glossary.md#diagnostic-codes) flags a rule whose
`resource_hint` sets `runtime` or `io_bound`. Both fields are parsed
and round-tripped, but nothing consumes them — the memory estimator
reads only `input_size` and `memory_scale`. The repair is to declare
enforced limits instead (`resources.time_limit`, `resources.memory`,
`resources.threads`); the reserved hints stay legal TOML so external
tooling can keep writing them.

[W039](../reference/glossary.md#diagnostic-codes) flags a dotted
`{namespace.key}` placeholder whose namespace the engine does not
recognize — for example `{metadata.batch}` where `{meta.batch}` was
meant. Bare `{token}` wildcards already get an unknown-wildcard
warning and `{input.…}`/`{output.…}` mistakes have their own W034
checks, but an unrecognized *dotted* namespace used to fall through
every guard: the token renders as literal brace text and the tool
fails on input that looks valid. The diagnostic suggests the closest
recognized namespace when the typo is a prefix-extended or truncated
form (`metadata` → `meta`, `conf` → `config`); shell brace text like
awk `'{print $1}'` and comment lines are not flagged.

[W040](../reference/glossary.md#diagnostic-codes) flags a rule with no
runnable command: `shell` is missing or empty/whitespace-only and no
non-empty `script` is declared. This is the lint mirror of
[E022](../reference/glossary.md#diagnostic-codes) — the engine skips
such a rule at run time (“no shell or script defined”), so the workflow
validates yet silently does nothing. The classic source is an
`oxo-flow import` of a Nextflow process whose `script:` block was not
captured; re-import after upgrading, or add the command by hand.
`transform` rules are exempt because their command lives in
`transform.map`/`transform.combine`.

[W041](../reference/glossary.md#diagnostic-codes) flags a rule that
references the sample domain — `{sample}`, `{group}`, `{wildcard.sample}`,
`{wildcard.group}`, or `{meta.<column>}` — with no binding source. The
rule then runs exactly once and the token stays unbound (the
execution-time placeholder gate rejects the rendered command). The repair
is to bind the domain in `input`/`output` and declare its source
(`[[sample_groups]]`, `[[pairs]]`, `sample_pattern`, `pairs_pattern`,
`[[values]]`, or a scatter) — or, for a deliberate one-instance
`{meta.*}` read, add `singleton = true`. `singleton` silences the LINT
diagnosis only; the execution-time gate still rejects a `{meta.*}` token
that survives rendering (a one-row metadata table is the supported
constant read; `{config.<key>}` is the workflow constant). The binding
model is shared with the expansion engine, so:

- a `sample_pattern`/`pairs_pattern` **declaration** counts even when lint
  runs without the data mounted (CI/editor);
- a `{meta.*}` reference in `output` binds when the metadata column(s)
  uniquely key every instance — a constant column
  (`batch_{meta.batch}.tsv`) does not fan out and stays flagged (the
  engine avoids the silent duplicate-output race);
- a one-row metadata table is an unambiguous constant read;
- `singleton = true` suppresses `{meta.*}` only — a `{sample}`/`{group}`
  survivor is always a defect and stays flagged;
- a scatter binds its own variable (a scatter over `pair_id` does not
  hide an unbound `{sample}`);
- every free-text field is scanned, including `log`, `script`,
  `benchmark`, hooks, env-var values, and string params. Shell `${...}`
  parameter expansion and comments are never treated as placeholders.

[W045](../reference/glossary.md#diagnostic-codes) flags a rule whose
declared `script` file does not exist at the resolved path — the rule
then fails deterministically at execution with an interpreter "can't
open file" error. This is the lint mirror of
[E025](../reference/glossary.md#diagnostic-codes): `validate` reports
the same condition as a hard error. The candidate is the file the
executor will run — a bare first token such as `scripts/gen.py`, or the
script argument of an interpreter-led declaration (`python scripts/gen.py`,
`bash scripts/x.sh`, `/usr/bin/env python scripts/x.py`, including
path-qualified and version-suffixed interpreter names such as
`/usr/bin/python3` and `python3.11`) — resolved
relative to the workflow directory after `{config.*}` expansion. Separate-value
interpreter flags (`python -X utf8`, `julia --threads auto`,
`ruby --dump insns`, `env -u NAME`) are consumed with their values, plain `R`'s
`--file=FILE`/`-f FILE` names the script itself (`Rscript` supports neither,
though `Rscript --file FILE` leaves `FILE` as the positional script),
inline-code/module forms (`bash -c`/`-lc`, `python -c`/`-Bc`/`-m`,
`perl -e`/`-ne`) have no script
file, and a path-qualified first token sharing an interpreter basename
(`scripts/R`, `scripts/env`) is a bare script path unless its path looks like
an interpreter location (a `bin`/`shims` component or an `/opt` path). A
shell-expanded token (`$PWD/…`, `~/…`, `$VAR`, backticks, an unquoted
wildcard), a form with no identifiable script file
(`python -m module`), and a `scratch = true` rule's relative script
(anchored to the run workdir) are skipped rather than guessed at; a
shell-quoted or escaped literal path (including spaces and parentheses) is
resolved as one word and checked like any static path (`$`, backticks, and
`{...}` placeholders stay dynamic even inside quotes). `lint` needs the
workflow's directory for this check; a bare-config caller without one stays
silent.

[W046](../reference/glossary.md#diagnostic-codes) flags a concrete
(non-wildcard) declared output that already exists under the workflow
directory as a symlink with an absolute target or a target containing `..` —
local CLI/Slurm verification follows the link only when the target exists (a
dangling target fails as a missing declared output), while transferred-archive
extraction (bundle extraction, `oxo-flow pull`, Web remote cluster pulls)
rejects the whole extraction and Web file serving never follows symlinks.
`validate` reports the same condition as a warning (exit 0), and Web
`POST /api/pipelines/validate` reports it when a `base_dir` is supplied;
`run` / cluster reuse, settle, and adoption warn at runtime too. The warning
carries the remediation (write a regular file / copy or reflink, or a relative
in-tree symlink with no `..` if only archive transfer matters). `lint`
inspects only lexically contained existing outputs: wildcard/`output_pattern`
templates (for example `results/{sample}.bam`), `scratch = true` rules, and
fresh run-time-created symlinks are not inspected; absolute declared outputs
are reported by `lint` as W017 and `..` declared outputs as E009. `lint` without a workflow base
directory stays silent, and `lint --json` carries the warning in its
`diagnostics` array. See
[Symlink outputs policy](../how-to/run-on-cluster.md#symlink-outputs-policy).

---

## Notes

- `lint` evaluates the [metadata contract](validate.md#metadata-contract-findings-meta-)
  (`META-001`–`META-012`) exactly like `validate`: error findings fail
  `lint` (exit 1, counted in `error_count` and `passed`), warnings count
  into `warning_count` (and `--strict`), and the findings appear in the
  `metadata` array of `lint --json` (one line per finding in human output)
- `lint` shares `validate`'s format/DAG checks (parsing, E-codes, E024,
  W020 input existence, W042) plus best-practice linting and secret
  scanning, but it is not a full superset: it does not duplicate
  `validate`'s host-dependent runnability gates — the static
  environment-spec preflight (E019), missing script files (E025; `lint`
  reports warning W045), operator-preference E026, static GPU-selection
  E002, and the `SCI-AGG-RACE` / data-inspecting advisories. Run
  [`validate`](validate.md) (or `dry-run`) alongside `lint` — it remains
  the runnability gate
- Linting checks for common mistakes, missing metadata, and potential performance issues
- Rules are checked for valid input/output patterns and environment declarations
- Input existence (W020) and other relative-path checks resolve against the
  workflow file's directory, not the invoking CWD, so running
  `oxo-flow lint sub/pipeline.oxoflow` from a parent directory reports the
  same findings as running it inside `sub/`
- Use `--strict` to ensure high-quality workflow definitions in production environments

Every finding carries a stable code (`E0xx` = validation error, `W0xx` =
lint warning). The full code index with one-line meanings lives in the
[Glossary → Diagnostic Codes](../reference/glossary.md#diagnostic-codes).
