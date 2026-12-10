# Known Limitations

This document provides an honest account of the current limitations of
oxo-flow. We believe transparency helps users make informed decisions and
helps contributors identify areas for improvement.

## Design Scope

oxo-flow is a **general-purpose workflow engine** — it orchestrates external
tools but does not implement bioinformatics algorithms (alignment, variant
calling, etc.) natively. It is not tied to any specific omics domain;
pipelines for any data type can be built using the same framework.

The `.oxoflow` format uses TOML by design for its readability and
composability. It is not an established bioinformatics standard like CWL or
WDL. There is a one-directional **export** to CWL v1.2 for concrete
workflows (`oxo-flow export-cwl`, archival), and **no importers** for CWL
or WDL.

## Current Scale Limits

- **Maximum concurrent tasks** — The local executor is bounded by system
  resources (CPU cores, memory). As operator guidance rather than a measured
  cutoff, very large workflows (roughly 10,000+ tasks) are better served by
  cluster or cloud backends.
- **DAG size** — Workflows with extremely large DAGs (roughly 100,000+ nodes,
  operator guidance; not benchmarked) may experience increased planning time
  during the topological sort and dependency resolution phase.
- **File handle limits** — Workflows that produce a very large number of output
  files simultaneously may hit OS-level file descriptor limits. Increase
  `ulimit -n` as needed.
- **Memory scaling** — DAG metadata grows linearly with the number of samples
  and rules. As unmeasured operator guidance, consider chunked execution
  strategies beyond roughly 10,000 samples.

## Unsupported Features

- **No native CWL/WDL import** — There is no built-in importer for Common
  Workflow Language or Workflow Description Language files. This extends to
  the GA4GH WES server surface: `POST /ga4gh/wes/v1/runs` accepts
  `workflow_type: "OXO-FLOW"` only — a `CWL`/`WDL` submission is refused
  with a structured `400 UNSUPPORTED_WORKFLOW_TYPE`, never translated (see
  `docs/guide/src/reference/ga4gh-wes.md`; the surface implements all eight
  WES 1.1.0 operations over the spec's seven paths, but is explicitly NOT
  claimed to be certified "WES-compliant" — there is no official conformance
  suite to test against, and the `PREEMPTED` and `CANCELING` states are never
  emitted).
- **Nextflow/Snakemake import covers a deterministic subset, not semantic
  parity** — `oxo-flow import` translates the supported constructs in
  `docs/guide/src/commands/import.md` and **hard-fails, naming the construct (with a source line
  for parse-level errors)**, on everything else: channel operators, `params`, `include`, dynamic resources,
  Snakemake `run:`/`script:` bodies, lambdas, directory outputs, and unresolved
  interpolations. It never silently drops a directive or invents a path, and
  it parses plus statically validates the generated workflow before writing it.
  Snakemake `expand()` is accepted only as a fan-OUT input whose output carries
  the same wildcard; fan-in aggregation and wildcard fan-outs that also declare
  a constant output (which every instance would overwrite) must use the
  engine's `expand_inputs` construct or a hand-port.
  The output still requires human review plus the
  `validate` → `lint` → `dry-run` gates. Execution equivalence has been
  measured for a small real-world corpus — an nf-core `samtools/faidx` module
  and a community Snakemake tutorial rule, each run in its native engine and
  as an imported workflow over identical inputs and one pinned image, both
  with byte-identical declared outputs (2 matched / 0 drifted; six other
  supported fixtures skipped: four for a missing conda/modules backend, one
  source fixture the installed Nextflow does not compile, and one imported
  arm whose wildcard expansion finds no planted BAM). Corpus-wide, multi-tool,
  multi-host execution equivalence is still open work (see ROADMAP.md Phase
  12.3 and `docs/superpowers/audits/import-execution-realworld-2026-11-27.md`),
  and `nextflow.config` profiles/labels/`publishDir` behavior is not imported.
- **Nextflow DSL2 export covers the round-trip subset only, one direction** —
  `oxo-flow export-dsl` emits a parsed `.oxoflow` workflow back to Nextflow
  DSL2 over the same documented subset the importer accepts
  (`docs/guide/src/commands/export-dsl.md`). Everything outside it is a
  **hard error naming the construct** — never silent loss — and there is no
  Snakemake/WDL export. The measured round trip over the import fixture
  corpus is byte-identical for the Nextflow fixtures; workflow name/version
  and `sample_pattern` travel as comments because the importer re-derives
  them, and `types` contracts are re-derived from tool-name/IO inference.
- **CWL v1.2 export is archival and one-directional** — `oxo-flow
  export-cwl` emits a **concrete** workflow (no fan-out, no when-gates) as
  one CWL `$graph`: a Workflow skeleton plus one CommandLineTool per rule
  (`docs/guide/src/commands/export-cwl.md`). Only a docker image maps to an
  environment requirement; conda/mamba/pixi/venv/singularity/modules,
  `log`/`benchmark`, every non-core resource, and each fan-out construct
  **refuse naming the construct** (with a source line) — nothing is
  silently dropped and nothing is approximated with a hint. The document
  validates under `cwltool --validate` (a probe test records the result and
  skips with a reason when `cwltool` is absent). It is a projection of the
  declarations, not an execution contract: the engine's runtime semantics
  (environment allowlist, scratch cwd, `pipefail`) are not carried, and
  there is **no CWL import** — CWL is write-only for oxo-flow.
- **Object storage streaming is opt-in and not yet proven on WAN or
  multi-node paths** — oxo-flow supports `s3://` and `gs://` URIs via
  feature flags (`s3-storage`, `gcs-storage`); exact object inputs stream
  through a FIFO when the rule sets `pipe = true`, while the default is
  eager download. Globs and directory references are rejected for
  streaming, and the verified campaign covers a single-host S3-compatible
  store, not GCS/Azure, WAN links, or multi-node execution.
- **No HIPAA/GDPR de-identification tools** — PHI handling and data
  de-identification must be managed by the user or external tools.
- **PDF export requires an external renderer** — `oxo-flow report -f pdf`
  shells out to `wkhtmltopdf`; `-f pdf-command` prints the equivalent
  command without running it, and `-f md` emits Markdown. HTML and JSON
  need no external tooling. See `oxo-flow report --help`.
- **Regulatory certification** — oxo-flow provides audit trails, checksums,
  and provenance tracking, but formal regulatory certification (FDA, CLIA,
  etc.) is the responsibility of the deploying organization.

## Known Issues

- **Wildcard expansion with deeply nested directories** — Patterns like
  `{sample}` that resolve to paths with many directory levels may be
  slower than flat structures.
- **Report generation memory usage** — Generating large HTML reports can
  consume significant memory. File checksums use streaming I/O (64KB buffer)
  to handle large files without loading them entirely into memory.
- **Hot-reload of `.oxoflow` files** — Changes to workflow files during
  execution are not detected; the workflow must be re-validated and
  re-executed explicitly.
- **Output verification catches tampering; a plain `run` still reuses by
  size + mtime** — `oxo-flow provenance verify` reports an output file whose
  content no longer matches its recorded checksum. A plain `oxo-flow run`
  skips rules already marked completed in the checkpoint using the historical
  size + mtime gate, so a tampered file whose size is unchanged can be
  reused unless verification runs. `resume` verifies the recorded output
  manifests by default — a rule whose recorded output is missing, resized,
  content-changed, or unhashed re-runs together with its completed
  downstream — and `run --verify-outputs` opts a plain run into the same
  check; `--trust-mtime` restores the size + mtime verdict. `--provenance`
  alone does not enable this manifest check, but recorded output checksums
  (from `--provenance` or a rule-level `checksum =`) do additionally
  tighten the plain-run freshness gate by content identity: a digest
  mismatch re-runs the rule even when size + mtime look fresh. Outputs above
  the 64 MiB hash cap record size only and therefore re-run as unverified
  under strict verification. See `docs/guide/src/commands/run.md` and
  `docs/guide/src/commands/resume.md`.
- **Content hashing has a 64 MiB cap** — input manifests (and the freshness
  gate) content-hash files up to 64 MiB; larger files — typically BAM/CRAM
  intermediates — are tracked by size + mtime, so an in-place change that
  preserves both is not detected.
- **GPU is not a local scheduling constraint by default** — `resources.gpu`
  and `resources.gpu_spec` are mapped to cluster scheduler directives where
  the backend supports them (SLURM/PBS/SGE prefer `gpu_spec` when present,
  falling back to `resources.gpu`; LSF reads `resources.gpu` only and warns on
  a `gpu_spec`-only declaration; Kubernetes/AWS Batch prefer
  `resources.gpu`, falling back to `gpu_spec.count`; GCP Batch's generator
  omits the allocation-policy accelerator fields, leaving GPU provisioning to
  the operator; Tencent Batch's API has no GPU field), but a default local
  run tracks no GPU capacity: a GPU declaration is metadata there, never
  gates dispatch, and concurrent GPU rules can contend for the same device.
  `lint` reports the advisory `W044` and a local run warns. Local enforcement
  is opt-in: `--max-gpus N` / `OXO_FLOW_MAX_GPUS=N` adds a capacity-level
  pool (demand `max(gpu, gpu_spec.count)`, reservation `min(demand, N)`, an
  over-capacity rule runs alone), or declare a `[resource_groups]` pool and
  consume it through `resources.groups`. A cluster profile consumes the
  declaration itself and ignores the local cap with a warning.
- **Local GPU enforcement is capacity-level with best-effort device pinning** —
  even with `--max-gpus`, the engine does **not** enumerate the host GPU
  inventory. A reservation instead assigns the lowest free logical indices
  (`0..N-1`) and exports `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES` to the
  rule shell and its `pre_exec` hook; a rule's explicit `envvars` for those
  keys win. The pinning reaches host-process backends and
  Singularity/Apptainer (which inherit the host environment), but not the
  inside of a Docker container (the Docker client does not forward the
  variables; `environment.gpus` is the Docker-only `--gpus` passthrough and is
  not counted as scheduling demand). This is pinning, not isolation: the
  engine still does not partition device memory/compute or hide devices from
  a tool that ignores the visibility variables. Full enumeration remains
  deliberately out of scope because it is not reliably uniform across vendors
  and operating systems (NVML is NVIDIA-only; AMD/Intel expose CLI/sysfs
  interfaces; Apple provides no visibility environment).
- **Local GPU capacity is per run, not host-wide** — the pool is
  process-local: two independent `oxo-flow run` invocations on the same host
  do not coordinate their GPU reservations. A host-wide guarantee would
  require a daemon that owns the capacity and is not provided.
- **`sample_pattern` binds `{sample}` only** — `{read}`, `{replicate}`, or any
  other wildcard name in `sample_pattern` does not create per-read or
  per-replicate instances: every matching file collapses to the same
  `{sample}` value and expansion fails with `duplicate rule name`. For
  paired-end data, point the pattern at R1 and list R2 in each rule's `input`
  (the gallery examples' pattern); for genuine per-read/per-replicate
  fan-out, declare the domain with `[[pairs]]`/`[[sample_groups]]` or bind
  the extra wildcards with `input_groups`.
- **Undeclared intermediates are invisible to provenance** — only declared
  `input`/`output` paths are recorded. A file a rule creates but does not
  declare — `samtools index`'s `.bai`, `tabix`'s `.tbi`, GATK's
  `.recal_data.table` (gallery 07 produces one without declaring it) — is
  not tracked, and deleting it does **not** re-run its producer: the
  producer's declared outputs still exist, so the next run skips the rule and
  the file stays missing until you force it with `--rerun`. Declare every
  artifact a downstream step depends on.
- **A duplicate sample id across groups silently shares one output path** —
  the same `{sample}` value in two `[[sample_groups]]` (or in a group and a
  `sample_pattern` discovery) expands to two rule instances that write the
  identical output path. `validate` exits 0 and `dry-run` lists both
  instances without complaint; whichever finishes last overwrites the other.
  Keep sample ids unique across groups.
- **`transform` `n = N` chunks the value space, not the data** — it generates
  the labels `"0"`…`"N-1"` and repeats the rule once per label, and every map
  instance receives the rule's whole input. The engine never slices a file:
  the `map` command must use the split value to select its own slice (e.g.
  `-L {chr}`), or the rule's `input` must be the split value itself
  (`input = ["{chr}"]`). See the `transform` operator section of the
  [Workflow Format reference](docs/guide/src/reference/workflow-format.md).

## Roadmap

Many of these limitations are actively being addressed. See
[ROADMAP.md](ROADMAP.md) for planned improvements and timelines.

---

If you encounter a limitation not listed here, please
[open an issue](https://github.com/Traitome/oxo-flow/issues).
