# Transpiler corpus expansion — OPT-19 (#1520)

> **Status**: the maintainer-approved OPT-19 corpus + execution-equivalence
> EXPANSION over the import/transpiler corpus (#1520, deferral lifted
> 2026-12-05). Declared-artifact equivalence now covers **53 fixtures**
> (27 → 53; **matched 23 / drifted 0 / importer-rejected 30 / not-attempted
> 0**, up from 8/0/19/0 over 27). Execution equivalence adds a **POSIX-native
> no-container class** — 4 new runnable-as-committed fixtures executed SOURCE
> vs IMPORTED on this host — plus a harness-matched docker/faidx replication
> of the tx-ubuntu result on the same pinned image: **executed 5 / matched 5
> / drifted 0 / skipped 18 with reasons** (up from executed 2 / matched 2),
> and a measured **path-provenance drift** (`samtools` `@PG`) that was
> diagnosed, not tuned away. Four importer defects were found by the new
> corpus and are
> **filed, not fixed** (#1543–#1546): this is a measurement + corpus campaign
> with zero engine changes. The full multi-tool, multi-host campaign remains
> designed but not executed (§8). Companion records:
> [`import-equivalence-2026-11-19.md`](import-equivalence-2026-11-19.md)
> (methodology + first corpus),
> [`import-execution-realworld-2026-11-27.md`](import-execution-realworld-2026-11-27.md)
> (first real-world execution),
> [`execution-equivalence-2026-11-21.md`](execution-equivalence-2026-11-21.md)
> (native 3-engine triplet).

## 1. What was measured

Two halves of the OPT-19 ask, on one host (Apple Silicon macOS), with the
**importer/engine byte-identical to base** (the only `crates/` delta is
test-only — golden assertions added to
`crates/oxo-flow-cli/tests/import_fixtures.rs`; the campaign otherwise
changes fixtures, harness inputs, truth tables and docs only):

1. **Declared-artifact equivalence over the expanded corpus.** 26 new
   fixtures derived from real-world shapes — nf-core module families
   (samtools flagstat, samtools faidx/sort/index, bcftools filter→stats,
   multiqc, bedtools genomecov, star/align; a stub-block/env/retry module; an
   HPC `module`/`queue`/`disk`/`scratch` module) and the common Snakemake
   structures (per-rule `resources:` `mem_mb`/`disk_mb`/`runtime`, `temp()`
   chains, `protected()`/`ancient()`, `envmodules:`, `singularity:` images,
   conda chains with `retries:`/`priority:`, and out-of-subset shapes:
   checkpoints, `configfile:`, per-rule `wildcard_constraints:`, `shadow:`,
   `use rule`, `{params.*}` in shell, names-only `envvars:`). Every fixture
   carries a hand-derived truth-table entry
   (`scripts/import_equivalence_expectations.py`, criteria (a)–(f) of the
   2026-11-19 audit, unchanged); every rejection was captured from the real
   CLI and names the construct it trips on — 10 documented out-of-subset
   constructs plus 1 importer defect (names-only `envvars:`, §5–§6).
2. **Execution-equivalence expansion within host capability.** Four new
   fixtures runnable AS COMMITTED without any container/conda/module
   backend (`posix_stats` and `samtools_view_header`, Nextflow + Snakemake
   twins): the SOURCE arm runs the native engine over host tools, the
   IMPORTED arm runs `oxo-flow run` over the same host tools, and the
   produced-artifact path→SHA-256 maps must agree (harness contract of the
   2026-11-21/27 audits, unchanged). The previously tx-ubuntu-only
   docker-backed `samtools faidx` pair was re-attempted on this host
   (§7) — same pinned image repo digest, second host, second architecture.

## 2. Per-arm identity (ledger)

| Field | Value |
| :--- | :--- |
| hostname | `shixiangwangdeiMac.local` (Apple Silicon worktree host) |
| `uname` | Darwin 25.6.0 kernel; macOS 26.6.2; arm64 |
| CPUs / memory | 8 / 24 GiB |
| repo | `oxo-flow-opt19` worktree, branch `feat/1520-opt19-transpiler-corpus` |
| base commit | `519404543a5b05e4aae29b438a1705b09fa01b7b` (origin/main at branch time) |
| engine delta | NO production code change: `git diff --stat 51940454..HEAD -- crates/` touches only `crates/oxo-flow-cli/tests/import_fixtures.rs` (+80 lines of golden assertions for the new fixtures); the importer/exporter/engine sources are byte-identical to base |
| oxo-flow | `0.32.0` (`target/debug/oxo-flow`, sha-256 `3f64fb5f8b7681b5d69374fea92cc5a2a1ab8fc20b331a6ff2da0ee96b924a55`) |
| toolchain | Nextflow **26.10.7 build 0** (brew; tx-ubuntu reference ran 26.10.6 — one build apart); Snakemake **9.27.2** (brew; IDENTICAL to the reference pin); samtools 1.25 / htslib 1.25 (brew); docker server 29.5.2 (arm64 host; the linux/amd64 image ran emulated — emulator implementation not recorded); python 3.12.4 |
| pinned container | `community.wave.seqera.io/library/htslib_samtools:1.25--704fb80d75745bd4`, repo digest `sha256:58bb7138f8ce684713fe71c74066ffb17c79204bbbc73bc392827313fb91826a` — **identical to the tx-ubuntu #1398 record**; linux/amd64 image under host emulation |
| planted inputs | additive only: `data/sample1.sam` (header-only SAM text) joins the #1398 set; every pre-existing planted file byte-identical |
| date (UTC) | 2026-12-06 |

Full identity (incl. host knobs):
`data/transpiler-corpus-expansion-2026-12-06/identity.txt`.

## 3. Exact commands

```bash
# build once
cargo build -p oxo-flow-cli

# declared-artifact equivalence over the whole expanded corpus (53)
scripts/import-equivalence.sh --strict --bin target/debug/oxo-flow

# execution-equivalence expansion (this host; docker needs a SHARED tmp)
TMPDIR=$HOME/oxoflow-eq-tmp NXF_OPTS=-Xmx1g \
EQ_RECORDS_PATH=<repo>/docs/superpowers/audits/data/transpiler-corpus-expansion-2026-12-06/execution-campaign-records.json \
  scripts/import-execution-equivalence.sh --bin target/debug/oxo-flow

# falsifiable re-run (exit 0 iff runs happened AND nothing drifted)
TMPDIR=$HOME/oxoflow-eq-tmp NXF_OPTS=-Xmx1g \
  scripts/import-execution-equivalence.sh --strict --require-executed --bin target/debug/oxo-flow
```

Host knob (documented, not hidden): `TMPDIR` must point at a Docker
Desktop-shared path (`$HOME/...`) for any `-with-docker` arm — Docker
Desktop on this host shares only `/Users`, and BSD `mktemp -d` ignores
`$TMPDIR` without a template, so the wrapper now calls
`mktemp -d "${TMPDIR:-/tmp}/import-execution.XXXXXX"` (measured: the
campaign first staged under `/var/folders` and every container mount failed
empty; see §7). On tx-ubuntu neither knob matters (`/tmp` is a real shared
path).

## 4. Criterion (reused, not re-registered)

Both halves reuse the pre-registered criteria of the earlier campaigns
verbatim — no criterion was edited for this expansion:

- **Declared**: a supported fixture is MATCHED iff rule names, DAG edges,
  declared resources (after documented unit normalization), declared
  environments, declared I/O pattern lists, and the shell verb + placeholder
  tokens all equal the hand-derived truth (criteria (a)–(f),
  `import-equivalence-2026-11-19.md` §4). Environment truth is three-state:
  a dict must match exactly; `None` asserts the imported rule carries **no**
  environment block (the source declares none — asserted absent, not
  skipped); omitting the key means "do not check" (documented in
  `scripts/import_equivalence_expectations.py`'s module docstring). A
  rejected fixture counts when the real CLI exits non-zero naming a
  documented out-of-subset construct. Off-criterion differences are
  observations, never folded into MATCHED.
- **Execution**: a fixture is MATCHED iff BOTH arms genuinely executed
  (exit 0) and their produced path→SHA-256 artifact maps are non-empty and
  equal; any missing runtime/backend/non-zero arm is SKIPPED with the
  reason; equal empty sets are NO_ARTIFACTS; DRIFTED names the differing
  paths (`import-execution-realworld-2026-11-27.md` §4).

The truth-table entries and the planted-input delta were authored BEFORE the
final runs; the two-campaign sequence (a drifted first campaign, then the
`--no-PG` fixture amendment) is recorded as measured in §7, not rewritten.

## 5. Declared results (corpus 27 → 53)

Headline (this host, real CLI, `--strict` exit 0):

**MATCHED 23 / DRIFTED 0 / IMPORTER-REJECTED 30 / NOT-ATTEMPTED 0**
over a corpus of 53.

Before → after (declared artifact):

| corpus | fixtures | accepted | matched | drifted | rejected |
| :--- | :--- | :--- | :--- | :--- | :--- |
| 2026-11-29 (previous snapshot) | 27 | 8 | 8 | 0 | 19 |
| 2026-12-06 (this campaign) | 53 | 23 | 23 | 0 | 30 |

**Release-binary cross-check (2026-12-07).** The maintainer brief asked for
the declared run against a release build. The same harness was re-run over
the same 53 fixtures with `cargo build --release -p oxo-flow-cli` output
(`target/release/oxo-flow`, `oxo-flow 0.32.0`, sha-256 `07fd8e8a11d9a201cbcc8f4227c1628104fae5f3a5fa551c500b6d1088d7ee36`), built from the same
commit as the debug binary (`git diff HEAD -- crates/` empty). Result:
**MATCHED 23 / DRIFTED 0 / IMPORTER-REJECTED 30 / NOT-ATTEMPTED 0** —
identical to the debug-build snapshot the claims gate binds
(`import-declared-equivalence-2026-12-06.json`), so the committed
measurement is not a debug-build artifact. Release log:
`data/transpiler-corpus-expansion-2026-12-06/declared-run-release.log`
(sanitized like the other evidence).

New supported fixtures (15): `nfcore_samtools_flagstat.ok.nf`,
`nfcore_bcftools_chain.ok.nf` (two-stage emit chain), `nfcore_stub_env.ok.nf`
(stub/env/retry/maxRetries), `nfcore_hpc_modules.ok.nf`
(module/queue/disk/scratch), `nfcore_multiqc.ok.nf`, `samtools_index.ok.smk`
(`resources: mem_mb`), `protected_ancient.ok.smk` (`protected()`/`ancient()`
+ log), `temp_chain.ok.smk` (temp intermediates + conda chain),
`hpc_envmodules.ok.smk` (envmodules), `singularity_container.ok.smk`
(singularity image + mem_mb), `conda_chain_resources.ok.smk`
(retries/priority/disk_mb chain), `posix_stats.ok.{nf,smk}` and
`samtools_view_header.ok.{nf,smk}` (the §7 execution fixtures).

New rejected fixtures (11): **10 documented out-of-subset constructs plus
1 importer defect** (names-only `envvars:`, D3/#1545) — each hard-fails
naming its construct (captured verbatim in the truth table): `nfcore_star_indexed_input.err.nf` (indexed
input reference `${reads[0]}`), `nfcore_error_strategy_ignore.err.nf`
(`errorStrategy 'ignore'`), `nfcore_store_dir.err.nf` (`storeDir`),
`nfcore_params_interpolation.err.nf` (dynamic `cpus "${params.*}"`),
`checkpoint.err.smk` (checkpoints-based dynamic I/O), `configfile.err.smk`
(`configfile:`), `per_rule_wildcard_constraints.err.smk` (per-rule
`wildcard_constraints:`), `shadow.err.smk` (`shadow:`), `use_rule.err.smk`
(`use rule … from …`), `shell_params_placeholder.err.smk`
(`{params.*}` in shell), `envvars_names_only.err.smk` (names-only `envvars:`
— importer defect D3, below).

### Per-fixture corpus inventory (all 53, this run)

| fixture | verdict | expected arm | rejection construct (rejected rows) |
| :--- | :--- | :--- | :--- |
| `nextflow/bare_glob_output.err.nf` | importer-rejected | rejected | bare glob output `*.bam` not anchored to an input variable |
| `nextflow/channel_operator.err.nf` | importer-rejected | rejected | unsupported channel expression `.map { it }` |
| `nextflow/dynamic_container.err.nf` | importer-rejected | rejected | dynamic `container "${params.container}"` |
| `nextflow/include.err.nf` | importer-rejected | rejected | cross-file `include { FASTQC } from './modules/fastqc'` |
| `nextflow/mixed_outputs.err.nf` | importer-rejected | rejected | mixed wildcard/constant outputs (fan-in collision) |
| `nextflow/nfcore_bcftools_chain.ok.nf` | matched | supported | — |
| `nextflow/nfcore_dynamic_conda.err.nf` | importer-rejected | rejected | dynamic conda spec referencing the nf-core per-module environment.yml |
| `nextflow/nfcore_error_strategy_ignore.err.nf` | importer-rejected | rejected | `errorStrategy 'ignore'` changes failure propagation in a way oxo-flow cannot express per rule |
| `nextflow/nfcore_faidx.ok.nf` | matched | supported | — |
| `nextflow/nfcore_hpc_modules.ok.nf` | matched | supported | — |
| `nextflow/nfcore_module.ok.nf` | matched | supported | — |
| `nextflow/nfcore_multiqc.ok.nf` | matched | supported | — |
| `nextflow/nfcore_params_interpolation.err.nf` | importer-rejected | rejected | dynamic CPU expression `cpus "${params.thread_set}"` is not an integer literal |
| `nextflow/nfcore_samtools_flagstat.ok.nf` | matched | supported | — |
| `nextflow/nfcore_star_indexed_input.err.nf` | importer-rejected | rejected | indexed input reference `${reads[0]}` is not supported |
| `nextflow/nfcore_store_dir.err.nf` | importer-rejected | rejected | `storeDir` changes execution semantics |
| `nextflow/nfcore_stub_env.ok.nf` | matched | supported | — |
| `nextflow/posix_stats.ok.nf` | matched | supported | — |
| `nextflow/rnaseq.ok.nf` | matched | supported | — |
| `nextflow/rnaseq_nf_interpolation.err.nf` | importer-rejected | rejected | unresolved Nextflow interpolation for a bare-valued metadata field |
| `nextflow/samtools_sort.ok.nf` | matched | supported | — |
| `nextflow/samtools_view_header.ok.nf` | matched | supported | — |
| `nextflow/standalone_module.err.nf` | importer-rejected | rejected | module `path reads` never invoked in a `workflow { }` |
| `snakemake/checkpoint.err.smk` | importer-rejected | rejected | Snakemake checkpoints are dynamic and cannot be translated |
| `snakemake/conda_chain_resources.ok.smk` | matched | supported | — |
| `snakemake/configfile.err.smk` | importer-rejected | rejected | `configfile:` is a global Snakemake directive that changes which rules run |
| `snakemake/directory.err.smk` | importer-rejected | rejected | `directory(...)` artifact |
| `snakemake/dynamic_input.err.smk` | importer-rejected | rejected | `lambda wildcards:` dynamic input/output |
| `snakemake/envvars_names_only.err.smk` | importer-rejected | rejected | cannot parse envvars entry — expected `<NAME>: <value>` (the documented Snakemake names-only `envvars:` syntax; defect D3) |
| `snakemake/expand.ok.smk` | matched | supported | — |
| `snakemake/expand_fan_in.err.smk` | importer-rejected | rejected | mixed wildcard/constant outputs (fan-in collision) |
| `snakemake/hpc_envmodules.ok.smk` | matched | supported | — |
| `snakemake/include.err.smk` | importer-rejected | rejected | global `include:` directive |
| `snakemake/mixed_outputs.err.smk` | importer-rejected | rejected | mixed wildcard/constant outputs (fan-in collision) |
| `snakemake/multiext_output.err.smk` | importer-rejected | rejected | cannot parse input/output declaration `multiext(...)` |
| `snakemake/params.err.smk` | importer-rejected | rejected | `params:` block |
| `snakemake/per_rule_wildcard_constraints.err.smk` | importer-rejected | rejected | per-rule Snakemake `wildcard_constraints:` is not supported by the importer |
| `snakemake/posix_stats.ok.smk` | matched | supported | — |
| `snakemake/protected_ancient.ok.smk` | matched | supported | — |
| `snakemake/rnaseq.ok.smk` | matched | supported | — |
| `snakemake/rseqc_stat.ok.smk` | matched | supported | — |
| `snakemake/rules_output_fan_in.err.smk` | importer-rejected | rejected | mixed wildcard/constant outputs (fan-in collision) |
| `snakemake/run_body.err.smk` | importer-rejected | rejected | `run:` body |
| `snakemake/samtools_index.ok.smk` | matched | supported | — |
| `snakemake/samtools_view_header.ok.smk` | matched | supported | — |
| `snakemake/script_directive.err.smk` | importer-rejected | rejected | Snakemake `script:` is not supported by the importer |
| `snakemake/shadow.err.smk` | importer-rejected | rejected | Snakemake `shadow:` is not supported by the importer |
| `snakemake/shell_params_placeholder.err.smk` | importer-rejected | rejected | shell references `{params.leading}`, which depends on Snakemake's runtime object model |
| `snakemake/singularity_container.ok.smk` | matched | supported | — |
| `snakemake/temp_chain.ok.smk` | matched | supported | — |
| `snakemake/training_faidx.ok.smk` | matched | supported | — |
| `snakemake/unpack_input.err.smk` | importer-rejected | rejected | dynamic input/output `unpack(get_fq)` |
| `snakemake/use_rule.err.smk` | importer-rejected | rejected | `use rule ... from ...` is a global Snakemake directive that changes which rules run |

Source-of-rejection concentration over the full corpus: mixed
wildcard/constant outputs (fan-in collision) remains the most common single
cause (4 fixtures); the OPT-19 additions spread across 10 further distinct
documented constructs. Round trip (`tests/transpile_roundtrip.rs`, truth
table updated deliberately): **12 accepted fixtures export and re-import
byte-identically** (11 Nextflow + the single Snakemake fixture without
unexportable fields), **11 accepted Snakemake fixtures are export-refused
naming their construct**
(`[wildcard_constraints]`, `benchmark`, `log`, `ancient`, `temp_output`,
`priority`, and the `{output}` shell reference × 5), and the 30
importer-rejected fixtures have no model to export.

## 6. Importer defects found by the new corpus (filed, NOT fixed)

No engine change was made in this campaign (measurement + corpus only).
Each defect below is pinned either by a committed fixture or by the minimal
repro committed in its linked issue body, and was worked around in the
corpus by a documented wrapper change, never by silently reshaping the
source:

| # | defect | filed | corpus handling |
| :--- | :--- | :--- | :--- |
| D1 | A second `module` directive silently overwrites the first (`environment.modules` keeps only the LAST entry) — violates the documented never-drops-a-directive contract | [#1543](https://github.com/Traitome/oxo-flow/issues/1543) (minimal repro in the issue body) | `nfcore_hpc_modules.ok.nf` declares one module; header documents the natural multi-module shape |
| D2 | Snakemake `resources: runtime=N` emits an invalid bare `time_limit 'N'` and the import refuses (the engine's own validator rejects the emitter's output) | [#1544](https://github.com/Traitome/oxo-flow/issues/1544) (minimal repro in the issue body) | `hpc_envmodules.ok.smk` omits the `runtime` resource; header documents it |
| D3 | Snakemake names-only `envvars:` (the documented Snakemake syntax) is refused; the parser only accepts `NAME: value`, and the import guide's table omits the restriction | [#1545](https://github.com/Traitome/oxo-flow/issues/1545) | pinned as the REJECTED fixture `envvars_names_only.err.smk`; `singularity_container.ok.smk` drops the directive |
| D4 | Snakemake `{{...}}` shell format escapes pass through verbatim into the emitted shell (Snakemake would render `{{`→`{` before the shell runs); harmless on BSD awk/gawk, a syntax error on mawk hosts | [#1546](https://github.com/Traitome/oxo-flow/issues/1546) | `posix_stats.ok.smk` keeps the realistic awk shape; both arms measured byte-identical on this host (BSD awk 20200816); host sensitivity recorded |

Pre-existing observations confirmed by the expansion: the phantom-`process`
comment scanner (2026-11-19 audit O9) hit THREE of the new fixture headers
during authoring (`"process (upstream"`, `"process script;"`,
`"process directive"` in comments all became phantom-process parse errors);
each fixture header was reworded and #1543-class scanning robustness remains
open. The `env NAME, "value"` directive accepted by the importer does not
compile on Nextflow 26.10.7 (`Unrecognized process directive`), so
`nfcore_stub_env.ok.nf` is declared-MATCHED but cannot RUN natively (§7
skip) — the declared corpus measures import, not runnability.

## 7. Execution-equivalence expansion (this host)

Harness: `scripts/import-execution-equivalence.sh` +
`scripts/import_execution_equivalence_run.py` (unchanged verdict contract;
additive planted inputs; the wrapper's `mktemp` line now honors `$TMPDIR` —
§3; since the review fix, every enumerated fixture leaves one raw record
row, preflight skips included, so the records file's fixture count equals
the tally's 23 instead of 19). Enumerates all 23 supported fixtures;
verdicts per the §4 criterion.

### Tools manifest (this host, pinned)

| tool | version | provenance | used for |
| :--- | :--- | :--- | :--- |
| oxo-flow | 0.32.0 (debug `3f64fb5f…`, release `07fd8e8a…`) | built from base commit `51940454` + fixtures/docs-only delta | both arms' IMPORTED side; declared harness |
| Nextflow | 26.10.7 build 0 | `brew install nextflow` | SOURCE arm of the `.nf` fixtures |
| Snakemake | 9.27.2 | `brew install snakemake` | SOURCE arm of the `.smk` fixtures |
| samtools | 1.25 / htslib 1.25 | `brew install samtools` | host tool for the samtools-view-header pair; also inside the pinned image |
| Docker | server 29.5.2 (linux/arm64 host; the linux/amd64 image ran emulated) | Docker Desktop | pinned-image arm of `nextflow/nfcore_faidx.ok.nf` |
| awk | BSD awk 20200816 | macOS system | `posix_stats` shell (D4 host-sensitivity note, §6) |
| Python | 3.12.4 (stdlib `tomllib`) | system | both harness runners |

Headline (final campaign, this host; the strict `--require-executed` re-run reproduces it with `strict_rc=0`):

**executed 5 / matched 5 / drifted 0 / skipped 18 / no_artifacts 0**

| fixture | arm | exit | verdict |
| :--- | :--- | :--- | :--- |
| `nextflow/nfcore_faidx.ok.nf` | Nextflow `-with-docker` / oxo-flow `environment.docker` (pinned image, emulated) | 0 / 0 | MATCHED (`GENOME_PATH/genome.fna.fai` = `69668359…29d6cfe`, the tx-ubuntu hash) |
| `nextflow/posix_stats.ok.nf` | Nextflow (native, no docker) / oxo-flow (no backend) | 0 / 0 | MATCHED |
| `nextflow/samtools_view_header.ok.nf` | Nextflow (native) / oxo-flow (samtools 1.25) | 0 / 0 | MATCHED |
| `snakemake/posix_stats.ok.smk` | Snakemake (native, no conda) / oxo-flow (no backend) | 0 / 0 | MATCHED |
| `snakemake/samtools_view_header.ok.smk` | Snakemake (native) / oxo-flow (samtools 1.25) | 0 / 0 | MATCHED |

This is a new execution class for the corpus: **POSIX-native, no-container
equivalence** — both arms run the host's own tools over identical planted
inputs, and the artifact maps (including each fixture's declared literal
outputs, membership-checked by the harness) agree byte for byte. All four
native matches reproduce across both post-drift campaign invocations (three
of them already matched in campaign 1), and the
`.nf`/`.smk` twins produce byte-identical artifacts to each other
(`stats/sample1.stats.txt` `465a8426903b…`, `out/sample1.header.sam`
`4eeb70df7164…` in both engines' arms). The docker-backed faidx match is a
**harness-matched, same-pinned-image, second-host, second-architecture
replication of the #1398 tx-ubuntu result** (executed on the
linux/amd64 image under host emulation).

### The measured `@PG` drift (kept as evidence, not tuned away)

Campaign 1 ran the `.nf` view-header twin WITHOUT `--no-PG` and the harness
reported the corpus's first **DRIFTED** cell:

- source arm artifact `out/sample1.header.sam`
  `66d9fedf162e73e17a9ec4677b53f983db060b767b31be7c64adb58717063e1a`
- imported arm artifact `out/sample1.header.sam`
  `f76e566eac03845e833e2920f99392f2fc7399366beb1e240fe84df66bb1b26d`

Root cause (diagnosed from the two files): `samtools view -H` injects a
`@PG` header line whose `CL:` field embeds the **invocation path**
(`CL:samtools view -H sample1.sam` — Nextflow stages inputs under a bare
basename in its work dir — vs `CL:samtools view -H data/sample1.sam` under
oxo-flow's run dir). The tool's provenance line makes the artifact
path-dependent, so the two arms differ **by construction**, not by any
translation defect. The Snakemake twin matched in the same campaign because
Snakemake runs the shell from the Snakefile directory with the same relative
input path oxo-flow uses. The fixtures now call `samtools view --no-PG -H`
(upstream's documented flag for invocation-independent output) with the
drift documented in both headers; campaign 1's log and raw records are
committed as `execution-campaign-1-pgdrift.log` / `-records.json`. Lesson
for the remaining campaign (§8): execution-equivalence artifacts must be
invocation-independent, or both engines must be invoked with identical
path shapes — provenance-recording tools (samtools `@PG`, bwa, STAR) will
otherwise drift by construction.

### docker-backed faidx on this host (harness-matched)

The pinned `htslib_samtools:1.25` image pulls on this host with the SAME
repo digest as tx-ubuntu, and the harness-matched arm reproduces the
tx-ubuntu artifact hash exactly (`696683592f08…29d6cfe` on the planted
FASTA) — a same-image, second-host, second-architecture replication of the
#1398 result, now measured by the instrument rather than asserted. Two
host facts were required and are recorded: (1) Docker Desktop here shares
only `/Users` (NOT `/tmp` or `/var/folders`, `mktemp -d`'s default), and
(2) BSD `mktemp -d` ignores `$TMPDIR` without a template — campaign 2 ran
with every arm staged under `/var/folders` and the faidx source arm failed
on an empty container mount (`…/.command.sh: No such file or directory`;
the exact-command reproduction captured at the time is committed, sanitized,
as `data/transpiler-corpus-expansion-2026-12-06/execution-campaign-2-docker-mount-failure.log`
— the campaign-2 harness log itself was overwritten by campaign 3);
the wrapper now stages under `mktemp -d "${TMPDIR:-/tmp}/…"`, and with
`TMPDIR=$HOME/…` the mount works (campaign 3). A pre-fix manual
`docker run` reproduction from `$HOME` had already produced the identical
hash before the harness match. `snakemake/training_faidx.ok.smk` stays
SKIPPED on macOS for the honest reason: no singularity/apptainer.

### The 18 SKIPPED fixtures and their reasons (final campaign log)

| fixture | reason (class) |
| :--- | :--- |
| `nextflow/nfcore_module.ok.nf` | source arm: the fixture's `fastqc: $( fastqc --version )` line does not compile on Nextflow 26.10.x (same wall as tx-ubuntu 2026-11-27) |
| `nextflow/nfcore_stub_env.ok.nf` | source arm: legacy `env` directive not accepted by Nextflow 26.10.7 (§6) |
| `nextflow/rnaseq.ok.nf` | source arm: process error (input-tuple shape; conda-env fixture) |
| `nextflow/{nfcore_bcftools_chain,nfcore_multiqc,nfcore_samtools_flagstat,samtools_sort}.ok.nf` | imported arm: wildcard-rule expansion finds no planted matching input (no BAM/VCF planted for these) |
| `nextflow/nfcore_hpc_modules.ok.nf`, `snakemake/{expand,hpc_envmodules}.ok.smk` | no execution environment: missing HPC modules backend |
| `snakemake/training_faidx.ok.smk` | no execution environment: missing singularity/apptainer |
| `snakemake/{conda_chain_resources,protected_ancient,samtools_index,singularity_container,temp_chain}.ok.smk` | source arm: Snakemake `WildcardError` in `rule all` (unconstrained wildcard target — the fixture needs a concrete domain to run standalone) |
| `snakemake/{rnaseq,rseqc_stat}.ok.smk` | source arm: `WorkflowError: Target rules may not contain wildcards` (same wall as tx-ubuntu 2026-11-27) |

## 8. Remaining campaign (designed, not executed)

The ROADMAP 12.3 ask — a corpus-wide, multi-tool, multi-host campaign — is
designed here and deliberately NOT attempted in this session (host
capability + effort bound). Design, ready to execute on `tx-ubuntu` (the
prepared qualification host: docker + apptainer, conda-installable tools,
~15 GB free; per the maintainer it remains available):

1. **Hosts.** `tx-ubuntu` (x86_64 Linux, docker + apptainer) as primary;
   this macOS host as the emulation/second-host comparator (its committed
   evidence: §7 + the same-digest faidx artifact reproduction).
2. **Tool families** (pinned images per family, one digest each, ≤1 GB):
   `samtools` (faidx done; add index/flagstat), `bcftools` (filter→stats
   chain — the declared corpus already imports it), `fastqc`
   (container-backed), `salmon quant` (modules backend via envmodules on
   tx-ubuntu), one aligner (STAR or bwa-mem) on a small planted reference.
3. **Runnable-as-committed source fixtures.** Each needs: a `rule all` /
   `workflow {}` concrete target, literal or fully-bound wildcard outputs,
   `publishDir` (Nextflow) so outputs land in the launch dir, and
   invocation-independent artifacts (`--no-PG` class flags) — the §7 lesson.
4. **Backend matrix per fixture.** docker (Nextflow `-with-docker` +
   oxo-flow `environment.docker`), apptainer (Snakemake `--use-singularity`
   + oxo-flow `environment.singularity`), conda (mamba on tx-ubuntu),
   HPC modules (`envmodules` — needs a module-capable host or a stubbed
   module tree).
5. **Budget.** ~10 executable fixture/backend cells, each ≤30 min including
   image pulls; one evening of supervised runs; records via
   `EQ_RECORDS_PATH` + `--strict --require-executed`, committed per host
   under `data/`.
6. **Out of scope everywhere**: network-bound rules, reference-genome-scale
   data, cross-version tool comparisons (same pinned image in both arms),
   and wall-clock/RSS claims (the instrument records commands, exits and
   artifact hashes — execution-equivalence-2026-11-21.md O6).

## 9. Honesty boundary

**What this is NOT, stated loudly (2026-11-19 §7 wording, unchanged).** The
declared half is declared-artifact comparison — "Not execution equivalence."
— and makes no execution claim; the execution half below is measured and
bounded in this section.

**What this is.** A committed corpus-wide RECORD: every one of the 53
fixtures has a measured declared verdict with named rejection constructs,
and the execution subset expanded from 2 to 5 matched fixtures plus a
measured-and-diagnosed drift and a same-digest second-architecture artifact
reproduction — all on one additional host, with zero engine changes and four
defects filed upstream.

**What this is NOT, stated loudly.**

- **Still not the full multi-host campaign.** The execution matches are one
  new host (macOS arm64: four POSIX-native cells + one docker/faidx cell on
  the same pinned image) against the one earlier host; the tool matrix,
  conda/modules backends and a native-aarch64 Linux host remain in §8.
  §8 is a design, not evidence.
- **Not a coverage estimate.** 53 curated fixtures are a floor; no full
  nf-core pipeline or community workflow repo is imported wholesale.
- **Single author.** The new truth-table entries were hand-derived by this
  campaign's author from the source fixtures; no independent second
  derivation yet (the 2026-11-19 audit's outstanding ask stands).
- **"MATCHED" is not "equivalent in general".** Declared MATCHED = the
  (a)–(f) facts agree after documented normalization; execution MATCHED =
  these artifact sets were byte-identical on this host with these tool
  builds.
- **The `--no-PG` amendment is documented, measured, and bounded**: the
  drift it removes is a tool provenance line, not a declared semantic; the
  drifted evidence is committed, not deleted. A skeptic can re-run campaign
  1 by reverting the two fixture lines.
- **The four declared fixtures that SKIP with wildcard-expansion failures**
  do so because their inputs are not planted; planting them is part of §8's
  design, not a hidden pass.

## 10. Raw-data lineage

| Artifact | Path |
| :--- | :--- |
| Declared run log (53 fixtures, strict, exit 0) | `docs/superpowers/audits/data/transpiler-corpus-expansion-2026-12-06/declared-run.log` |
| Machine-readable declared summary (claims gate source) | `docs/superpowers/audits/data/import-declared-equivalence-2026-12-06.json` |
| Truth table | `scripts/import_equivalence_expectations.py` |
| Declared harness | `scripts/import-equivalence.sh` + `scripts/import_equivalence_run.py` |
| Execution campaign log (final) | `docs/superpowers/audits/data/transpiler-corpus-expansion-2026-12-06/execution-campaign.log` |
| Execution campaign raw records (final) | `docs/superpowers/audits/data/transpiler-corpus-expansion-2026-12-06/execution-campaign-records.json` |
| Campaign 1 log + records (the `@PG` DRIFT evidence) | `docs/superpowers/audits/data/transpiler-corpus-expansion-2026-12-06/execution-campaign-1-pgdrift.log` / `-records.json` |
| Campaign 2 docker-mount failure (exact-command reproduction; campaign-2 harness log was overwritten by campaign 3) | `docs/superpowers/audits/data/transpiler-corpus-expansion-2026-12-06/execution-campaign-2-docker-mount-failure.log` |
| Campaign identity | `docs/superpowers/audits/data/transpiler-corpus-expansion-2026-12-06/identity.txt` |
| Round-trip truth table | `tests/transpile_roundtrip.rs` (53 / 30 / 12 / 11) |
| Hermetic harness tests | `eval/scripts/test_import_execution_equivalence.py`, `eval/scripts/test_import_declared_summary.py` (summary path re-pointed to the 2026-12-06 snapshot) |
| Defects | #1543 (D1 module overwrite), #1544 (D2 `resources: runtime`), #1545 (D3 names-only `envvars:`), #1546 (D4 `{{...}}` passthrough) |

**Evidence sanitization (2026-12-06).** The committed logs and records JSONs
had absolute host paths (`/Users/wsx/...` repo, work-dir and home paths, and
the harness staging tmp under `/private/var/folders/...`) replaced with the
neutral placeholders `<REPO_ROOT>`, `<WORK_DIR>`, `<HOME>` and `<TMP_DIR>`
at commit time (the same treatment as the 2026-11-29 #1398 sanitization);
the `RECORDS` line of a re-run log, which printed the temp staging file,
names the committed evidence copy instead. Per-arm commands, exit codes,
artifact SHA-256 values, the matched/drifted/skipped counts, and the
identity digests are unchanged; the records remain the same measured runs
with portable paths.

## Amendment — importer defects D2/D3/D4 fixed (2026-12-07)

This amendment is additive: the frozen campaign sections above are unchanged
and remain the evidence for the 2026-12-06 run. Three of the four defects that
campaign filed are now fixed, so the corpus *declarations* evolved while the
fixture count and the arm split did not:

| defect | fix | corpus effect |
| :--- | :--- | :--- |
| D2 (#1544) — `resources: runtime=N` emitted an invalid bare `time_limit 'N'` | Snakemake `runtime`/`time` is integer SECONDS; a bare integer now normalizes to `<N>s` (`runtime=120` → `time_limit = "120s"`); an already duration-shaped value passes through unchanged | `snakemake/hpc_envmodules.ok.smk` restores the natural `resources: runtime=120` the campaign had omitted; its hand-derived expectation records `time_limit = "120s"` (still supported/matched) |
| D3 (#1545) — names-only `envvars:` refused with a generic parse error, restriction undocumented | the refusal now names the construct, explains that Snakemake bare names assert ambient existence with no value and oxo-flow has no per-rule ambient passthrough, and gives both remediations (`NAME: <value>` or `OXO_FLOW_ENV_PASSTHROUGH`); the import guide's table and out-of-subset list state the restriction | `snakemake/envvars_names_only.err.smk` stays rejected (importer-rejected), with the new named-refusal detail recorded in the truth table; the safe hard error is unchanged |
| D4 (#1546) — `{{...}}` shell format escapes passed through verbatim | the shell translator consumes `{{`/`}}` escapes before mapping single-brace placeholders (`BEGIN{{n=0}}` → `BEGIN{n=0}`; `{{input}}` → literal `{input}`; `{{{input}}}` → literal `{` + engine `{input}` + literal `}`) | `snakemake/posix_stats.ok.smk` is unchanged as authored; the imported shell now carries the single-brace awk program Snakemake would have executed (mawk-safe) and still matches its declared truth |

D1 (#1543, multi-`module` overwrite) remains open and its fixture/corpus
handling above is unchanged.

**Re-measured declared corpus (2026-12-07):** `scripts/import-equivalence.sh
--strict` over the same 53 fixtures again reports **MATCHED 23 / DRIFTED 0 /
IMPORTER-REJECTED 30 / NOT-ATTEMPTED 0**. The round-trip truth table is
unchanged (53 fixtures / 30 importer-rejected / 12 byte-identical round trips
/ 11 export-refused). The current machine-readable snapshot is
`data/import-declared-equivalence-2026-12-07.json` (regenerated by the same
strict harness after these fixes; the 2026-12-06 snapshot above is retained as
the campaign's frozen evidence).

## Amendment 2 — review follow-up fixes and post-fix execution evidence (2026-12-07)

This amendment is additive to the 2026-12-06 campaign record and to the
first 2026-12-07 amendment above. Review of the first fix round found one
blocking defect and three record/fidelity gaps; all are addressed:

- **D1 (#1543) fixed.** Every Nextflow `module` directive now contributes to
  the rule's environment in declaration order (exact duplicates collapse)
  instead of replacing the previous list. `nextflow/nfcore_hpc_modules.ok.nf`
  restores the natural two-module shape (`samtools/1.19` + `bedtools/2.31.1`)
  the campaign had reduced to one, and its hand-derived expectation records
  both.
- **D4 (#1546) collision refused.** An escaped Snakemake literal that would
  collapse into an engine placeholder token (`{{input}}`, `{{output}}`,
  `{{params.x}}`, `{{config.k}}`, `{{values.v}}`, `{{meta.c}}`, `{{log}}`,
  `{{memory}}`, `{{chunks}}`, and the other engine-recognized forms) is now a
  named hard error at import — oxo-flow has no brace-escape mechanism, so the
  engine would otherwise substitute the collapsed text at render time.
  Non-colliding literals (`{{n=0}}`, `{{n++}}`, `{{print n}}`) still collapse;
  detection reuses the engine's own placeholder scanner.
- **D2 (#1544) integer parsing tightened.** `runtime`/`time` accepts Python
  int literals (`+120`, `1_000` → `"120s"` / `"1000s"`); non-integers (`-5`,
  `1.5`, `2h`, arbitrary text) are named resource errors. The corpus
  `snakemake/rnaseq.ok.smk` used the invalid `runtime="2h"` shape and now
  declares `runtime=7200` (`time_limit = "7200s"`).
- **D3 (#1545) fidelity.** Quoted `envvars` assignment names (`"FOO": "bar"`)
  are unquoted into the variable name; names-only declarations still refuse
  by name.

**Post-fix execution evidence.** The 2026-12-06 execution campaign above was
measured with the PRE-#1546 imported shell, so its `snakemake/posix_stats.ok.smk`
imported arm no longer describes what the importer emits. A post-fix,
report-only re-run on the same host (binary built from the fixes commit,
`target/debug/oxo-flow`) measured executed 4 / matched 4 / drifted 0, with 19
fixtures skipped with their reasons — including `snakemake/posix_stats.ok.smk`
SOURCE vs IMPORTED artifact-set agreement (`stats/sample1.stats.txt`
byte-identical). The per-arm commands, artifact SHA-256 maps, tally and as-run
identity are committed under
`docs/superpowers/audits/data/import-execution-postfix-2026-12-07/`. This is
report-only evidence (no `--strict`/`--require-executed` campaign run), and
the frozen 2026-12-06 records are unchanged.

The current declared-equivalence snapshot is
`data/import-declared-equivalence-2026-12-07-r2.json`; see the 2026-12-07
amendment in `import-equivalence-2026-11-19.md`.
