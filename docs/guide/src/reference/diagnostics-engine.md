# Diagnostics Engine

> Deterministic failure analysis — no AI, pure pattern matching.
> Every diagnosis is reproducible given the same inputs.

## Overview

The Diagnostics Engine analyzes failed pipeline runs and returns:

- **Error pattern** identified (e.g., OOM, command not found, file missing)
- **Likely cause** with evidence
- **Fix suggestions** (auto-fixable or manual)
- **Relevant log lines** for context

It does NOT use AI. It matches error signatures (log keywords, exit codes)
against a curated library of 31 error patterns (tool, resource, data,
system, and config classes), enumerated by `oxo-flow diagnostics list`
(see the [command reference](../commands/diagnostics.md)); the web domain
re-exports the same table.

## Matching semantics

- `stderr_patterns` are **case-insensitive regular expressions**, compiled
  once per engine and shared process-wide. Entries must stay specific
  (loader lines, tool error prefixes) — near-miss words must not fire.
- A pattern **without exit codes** fires on any non-zero or unknown exit
  code — never on exit 0. A rule that exited 0 has nothing to diagnose.
- The AI monitor's failure classifier (`monitor_agent::classify_failure`)
  runs the same pattern table, so the AI monitor and the diagnostics
  service never disagree on a classification.

## Error Pattern Library

31 patterns total across five categories — Tool (5), Resource (5), Data (7),
System (6), Config (8). The tables below cover the most common; enumerate the
authoritative list at the command line with
[`oxo-flow diagnostics list`](../commands/diagnostics.md), which reads the
engine's own pattern table (the web crate re-exports it via
`crates/oxo-flow-web/src/domains/execution/diagnostics.rs`).

### Tool Errors

| Pattern | Signature | Auto-Fix |
|---------|-----------|----------|
| Command not found | exit 127, "command not found" | ✅ Suggest `conda install` |
| Version incompatibility | "version mismatch/conflict", "incompatible … version", "unsupported version" | ❌ Suggest version switch |
| Tool crash (SIGSEGV) | exit 139, "segmentation fault" | ❌ Suggest tool update |
| Tool crash (SIGILL) | exit 132, "illegal instruction" | ❌ Check CPU compatibility |
| Tool crash (SIGBUS) | exit 138, "bus error" | ❌ Check filesystem integrity |

### Resource Errors

| Pattern | Signature | Auto-Fix |
|---------|-----------|----------|
| Out of memory | exit 137/9, "out of memory", "bad_alloc", `\boom\b` | ✅ Increase memory limit |
| Timeout | "timed out", exit 124 | ✅ Increase time_limit |
| Disk full | ENOSPC, "no space left on device" | ❌ Suggest cleanup |
| Too many open files | "too many open files", EMFILE, "ulimit" + failure word | ✅ Raise `ulimit -n` before starting |
| CPU limit exceeded | "cpu time limit", "cpu limit", EAGAIN | ✅ Increase thread/CPU allocation |

### Data Errors

| Pattern | Signature | Auto-Fix |
|---------|-----------|----------|
| Input file missing | "no such file or directory", "cannot open", "file not found", exit 1 | ❌ Point to missing path |
| File truncated | "truncated", "unexpected end", "premature" | ❌ Suggest re-download |
| Corrupt gzip file | "not in gzip format", "invalid compressed data", exit 1 | ❌ Verify file is valid gzip |
| FASTQ quality low | "per base sequence quality … fail/warn", "low quality", "poor quality" | ✅ Suggest fastp insertion |
| Empty file | "empty file", "zero length", "is empty" | ❌ Check upstream rule |
| BAM truncated | "truncated file", "EOF marker", "bgzf", exit 1 | ✅ Suggest `samtools index` |
| BAM index missing | "could not open/retrieve index file", "no index available", exit 1 | ✅ Suggest `samtools index` |

### System Errors

| Pattern | Signature | Auto-Fix |
|---------|-----------|----------|
| Permission denied | exit 126/13, "permission denied", EACCES | ❌ Fix file permissions |
| Network error | "connection refused", "could not resolve host", "network is unreachable" | ❌ Check network |
| Shared library missing | "error while loading shared libraries", "cannot open shared object", "undefined symbol" (exit 127/1) | ✅ Suggest conda install |
| Broken pipe (SIGPIPE) | exit 141/13, "broken pipe" | ❌ Check pipeline commands |
| Signal kill (SIGTERM) | exit 143/15, "terminated", `\bkilled\b` | ❌ Check system logs |
| Signal interrupt (SIGINT) | exit 130/2, "interrupt", "cancelled" | ❌ Re-run when ready |

### Config Errors

| Pattern | Signature | Auto-Fix |
|---------|-----------|----------|
| Invalid parameter | "invalid option", "unrecognized", "unknown option", exit 1 | ❌ Check tool documentation |
| Missing required parameter | "arguments are required", "missing required <arg>", "must specify", exit 1 | ❌ Add the missing parameter |
| Wildcard expanded empty | "no files/matches", "wildcard … did not match" | ❌ Check naming |
| Unbound wildcard in output | "contains unbound wildcard" (engine fails the rule before the shell runs) | ❌ Declare a value source (`sample_pattern`, `[[values]]`, `[[sample_groups]]`, `input_groups`) or remove the wildcard |
| Conda environment failed | "CondaError", "Solving environment: failed", "environment.yml", exit 1 | ❌ Verify conda env name |
| Docker failed | exit 125/126, "docker daemon", "error response from daemon" | ❌ Check Docker daemon |
| Singularity/Apptainer failed | exit 255, "singularity", "apptainer", "image not found" | ❌ Pull the image |
| Shell syntax error | exit 2, "syntax error", "unexpected token", "parse error" | ❌ Review the command |

## API

```
GET /api/runs/{run_id}/diagnostics

Response:
{
  failed_nodes: [{
    rule: "star_align",
    error_pattern: "oom_killed",
    likely_cause: "STAR alignment needs ~32GB; currently 16GB",
    suggestions: ["Increase memory to 32GB", "Use --limitBAMsortRAM"],
    relevant_log_lines: ["FATAL: out of memory", "EXITING: 137"]
  }],
  warnings: [{
    rule: "qualimap",
    pattern: "skipped",
    suggestion: "This rule was skipped due to upstream failure."
  }],
  resource_bottlenecks: []
}
```

`resource_bottlenecks` lists rules whose measured memory use pressed against
their declared limit:

```json
resource_bottlenecks: [{
  "rule": "markdup",
  "metric": "max_memory_mb",
  "actual": 31.0,
  "limit": 32.0
}]
```

- `actual` is the rule's sampled peak RSS in MiB (recorded by the local
  executor into the checkpoint's benchmark records) and `limit` is its
  declared memory limit (`memory` / `resources.memory`, resolved at
  execution time).
- A rule is flagged when `actual ≥ 80% × limit` — a conservative threshold
  because the peak is **sampled every 200 ms** across the rule's process
  subtree, not an exact `getrusage` maximum; sub-interval spikes can be
  missed. Cluster-executed rules carry the scheduler accounting store's
  peak RSS when it reports one (SLURM `sacct`'s max `MaxRSS` across task
  rows); the value is `None` only for schedulers without accounting
  (e.g. LSF) or a missing accounting row. Legacy checkpoints degrade to
  an empty list.

## Failure-panel actions in the web monitor

A failed node may carry `auto_fixable: true` and a `fix_action`
(`description`, optional `config_change`, optional `command`). **The
`fix_action` is advisory** — the diagnostics engine never reads the live
configuration, so `config_change.path` / `old_value` / `new_value` describe
the *intent* of the change with placeholder values (typically
`"current"` → `"increase"`), and today no producer sets `command`. No
server endpoint applies it: `POST /api/runs/{id}/retry` accepts only
`skip_succeeded` and `from_rule`.

Consequently the monitor's diagnostics tab renders the suggestion as
**"Suggested fix (apply manually)"** (path and any command shown for
copying) and labels its action **"Retry unchanged"**: clicking it re-runs
the same workflow without mutating anything, so a rerun of an unmodified
pipeline fails the same way. Apply the change yourself first — edit the
workflow/config and create a new run, or use the CLI's verified repair
loop (`oxo-flow run --ai-recover`, which gates `apply_fix` on validation
and writes the workflow atomically). The monitor never claims a repair was
applied when none was. The AI monitor's alert cards get the same action
label ("Retry unchanged") for the same reason — their `suggestion` is
likewise prose, not an applicable mutation — but they render no
"Suggested fix (apply manually)" caption.

Regression coverage: `frontend/e2e/monitor-apply-retry.spec.ts`
(`advisory fix is displayed and Retry unchanged sends only the retry
request`, `no repair payload: no suggestion block, Retry unchanged still
sends no repair request`, `alert card action is relabelled Retry unchanged
without the manual-fix caption`) asserts the displayed payload is shown as
advisory, the alert card carries only the action relabel (no manual-fix
caption), and the retry POST is the only mutation sent.

## Extending the Pattern Library

Add new patterns in `crates/oxo-flow-core/src/diagnostics.rs` (inside
`DiagnosticsEngine::new()`):

```rust
Pattern {
    id: "new_pattern_id",
    category: ErrorCategory::Tool,
    exit_codes: vec![134],
    // Case-insensitive regexes — keep them specific enough that benign
    // output cannot match ("tool version 1.2" must not fire).
    stderr_patterns: compile(&["specific error text"]),
    likely_cause: "Description of the likely cause",
    auto_fixable: false,
    fix_desc: Some("Suggested fix"),
    fix_config_path: None,
}
```

Every new pattern must ship with two test rows in the module's tests:

- a canonical trigger line in `CANONICAL_TRIGGERS` (proves the pattern is
  not dead — the test fails if a pattern has no row, or a row no pattern),
- and, when near-miss words exist, a benign line in `BENIGN_LOG_LINES`
  that mentions the vocabulary without being a real error.

### Measured FP/FN baseline

`crates/oxo-flow-core/tests/diagnostic_corpus.rs` runs the real
`DiagnosticsEngine` pattern table over a small corpus of multi-line tool
stderr/stdout tails under `crates/oxo-flow-core/tests/fixtures/diag_corpus/`
and asserts a documented baseline:

- **True positives:** every positive block (a realistic multi-line failure
  tail from STAR/BWA/samtools/GATK/conda/docker/etc.) fires its intended
  pattern. The blocks are genuinely multi-line: each pattern's text appears
  inside surrounding tool output (a prelude plus scheduler/shell context),
  never as a bare canonical-trigger line — for the few signals whose real
  signature is a single kernel/shell line, that decisive line is still wrapped
  in the output that really surrounds it. The corpus covers all 31 patterns
  exactly once; a drift gate keeps the corpus in sync with the ids declared in
  `diagnostics.rs`.
- **False positives:** benign handshake/banner blocks and mention-only blocks
  fire no pattern at realistic non-zero exit codes. Both negative sets are
  parsed and asserted by the harness — the report's `benign_fp` / `mention_fp`
  counts are measurements, not documentation claims.

This is **report-only**: the harness measures the existing table and changes no
regex or engine behavior. It is a baseline, **not** a proof that the engine is
correct — real-world breadth (large logs, unusual tool dialects, subtle
multi-pattern collisions) remains unmeasured. The harness excludes the generic
`unknown_error` fallback from counts; the content-independent `oom_killed` /
`timeout` injections are retained, since exit code 137/152 is by design the
only evidence for a cgroup OOM or CPU-time kill.

Known collateral (measured, not a failure): a line matching two patterns fires
both. In the current corpus the `bam_truncated` block also fires
`truncated_file` (both match the word truncated) and the `shared_library` block
also fires `command_not_found` (exit 127 is shared). Downstream self-healing
ranks the listed patterns; this measurement records the overlap rather than
asserting it away.

## Scientific Preflight & Biological Contract Catalog

While runtime diagnostics analyze failed executions, the **Scientific Preflight Engine** (`crates/oxo-flow-core/src/scientific_preflight.rs`, with the data-inspecting advisories in `crates/oxo-flow-core/src/scientific_data_checks.rs`) and **Biological Semantic Subtyping System** (`crates/oxo-flow-core/src/types/`) inspect workflow DAGs *prior to execution*. They catch scientifically unsound configurations (e.g. training VQSR on single samples, unstranded quantification on stranded libraries, or uncompressed tabix inputs) before compute resources are wasted.

### Biological Subtyping Violations (`TYPE-*`)

The biological type system verifies formal format and coordination contracts across DAG edges.

| Diagnostic Code | Category | Biological Violation | Automated Coercion / Remediation |
|-----------------|----------|----------------------|-----------------------------------|
| `TYPE-001` | Format | Data format incompatibility across producer and consumer channels (e.g. SAM passed into BAM consumer) | Synthesizes conversion rules (e.g. `samtools view -b`) |
| `TYPE-002` | Sort Order | Sort order conflict (e.g. queryname-sorted BAM piped into coordinate-indexed consumer) | Inserts sort step (`samtools sort`) |
| `TYPE-003` | Index | Missing companion index artifact (e.g. BAM without `.bai`, VCF without `.tbi`) | Generates indexer rule (`samtools index`, `tabix -p vcf`) |
| `TYPE-004` | Assembly | Reference build conflict (e.g. GRCh38 BAM consumed by GRCh37 variant caller) | Remediation hint only — realign against the matching reference build or liftover (no synthesized command) |
| `TYPE-005` | Metadata | Missing read group `@RG` metadata fields required by downstream tools | Synthesizes `gatk AddOrReplaceReadGroups …` (read groups can also be added at alignment, e.g. `bwa mem -R`) |
| `TYPE-006` | Compression | Block compression stream mismatch (e.g. plain gzip passed where random-access BGZF is required). A BAM or CRAM already IS BGZF by specification, so a plain `BAM` satisfies `compression=bgzip`; only genuine mismatches (e.g. `BAM` vs `compression=zstd`, or `VCF` vs `compression=bgzip`) reject | Re-compresses stream (`bgzip`) |
| `TYPE-007` | Attributes | Extensible attribute contract mismatch: the consumer's declared `[types.*]` attributes (e.g. `variant_type=germline` implied by `gvcf`) are missing or hold different values on the producer side | Declares the missing `key=value` attributes on the producer output type |
| `TYPE-UNKNOWN` | Resolution | A `types.<name>` reference on a rule input/output does not match any `[types.*]` declaration (or inline spec fails to parse) | Fixes the type name or adds the missing `[types.*]` declaration |
| `TYPE-INSPECT` | Introspection | Header introspection of a declared typed file failed (unreadable/corrupt/empty header), so its biological contract cannot be checked | Verifies file integrity and permissions, or restores the file from its producer |
| `TYPE-008` | Unverifiable edge (advisory) | A typed consumer reads from a producer that declares no `[types]` at all, so the edge cannot be checked — the contract is unknown rather than violated | Declares the producer's output type under `[rules.types].outputs` (or `[types.<name>]`) so its biological output can be verified |
| `TYPE-009` | Unverifiable build (advisory) | The consumer names a `reference_build` while the producer omits it, so alignment compatibility cannot be checked (the build check only fires when both sides name a build) | Declares the producer's `reference_build` so its alignment against the consumer's required build can be verified |
| `TYPE-010` | Unpairable edge (advisory) | Both rules declare `[types]`, but no output channel name on the producer matches any input channel name on the consumer, so no contract can be paired and the typed edge would otherwise pass in silence. Fires once per edge, and only when zero channels pair | Keys the producer's `[rules.types].outputs` and the consumer's `[rules.types].inputs` with the same channel names (or aligns them with the rules' input/output paths) so the contracts can be paired |

`TYPE-001` .. `TYPE-007` are proven violations: they fail `oxo-flow validate` and abort `oxo-flow run` in preflight. `TYPE-008`, `TYPE-009`, and `TYPE-010` are **advisory** — they report an *unverifiable* edge (a missing or unpairable contract rather than a mismatch), surface as warnings (e.g. in the scientific preflight catalog), and never fail a run.

When the checker synthesizes a concrete conversion command for a `TYPE-001`–`TYPE-007` violation, it is surfaced verbatim on the emitted diagnostic — as the `coercion_rule` field in JSON output (`validate --json`, `lint --json`) and as a labelled `coercion:` line in the human-readable output — alongside the prose remediation hint, so the suggested fix is directly runnable.

### Curated Scientific Preflight Catalog (`SCI-*`)

Deterministic, evidence-backed rules covering genomics, transcriptomics, epigenomics, metagenomics, and DAG hardware execution. Enumerate the authoritative list at the command line with [`oxo-flow diagnostics list scientific`](../commands/diagnostics.md), which reads the engine's own rule table.

#### 1. Germline & Somatic Variant Calling

- `SCI-VQSR-COHORT`: VariantRecalibrator runs on fewer than 30 samples; GATK recommends minimum ~30 samples for WGS/WES to train Gaussian mixture models. Use hard filtering (`VariantFiltration`) for small cohorts.
- `SCI-BQSR-NO-KNOWN-SITES`: BaseRecalibrator invoked without `--known-sites` resources (e.g. dbSNP, Mills); recalibration cannot model true variation without baseline polymorphic sites.
- `SCI-MUTECT2-TUMOR-ONLY`: Mutect2 executed without matched normal sample; somatic calls depend strictly on population allele frequencies and miss private germline variants and mapping artifacts.
- `SCI-MUTECT2-NO-PON`: Mutect2 in tumor-only mode missing Panel of Normals (`--panel-of-normals`); recurrent sequencing artifacts will be called as somatic mutations.
- `SCI-MUTECT2-NO-GERMLINE`: Mutect2 in tumor-only mode missing `--germline-resource`; population allele frequency priors cannot be applied to filter common germline leakage.
- `SCI-HAPLOTYPECALLER-GVCF-ERC`: HaplotypeCaller producing a `.g.vcf` path without `-ERC GVCF` or `--emit-ref-confidence GVCF`; emits flat VCF without reference confidence blocks.
- `SCI-GENOTYPEGVCFS-NO-NEW-QUAL`: GenotypeGVCFs invoked without explicit quality scoring flags; legacy Phred calculations inflate variant scores in large cohorts.
- `SCI-DEEPVARIANT-MODEL-TYPE`: DeepVariant executed without `--model_type`; CNN weights must match sequencing chemistry (`WGS`, `WES`, `PACBIO`, `ONT`).
- `SCI-MANTA-NO-CONFIG`: Manta structural variant caller configured without reference genome FASTA specification.
- `SCI-STRELKA-NO-MANTA`: Somatic Strelka execution omitting `--indelCandidates` from upstream Manta; small somatic indel sensitivity is substantially reduced.
- `SCI-STRELKA-TARGETS-UNCOMPRESSED`: Strelka target region BED is uncompressed; Strelka requires bgzip-compressed and tabix-indexed target regions (`.bed.gz`).
- `SCI-VEP-OFFLINE-CACHE`: Ensembl VEP running without local `--cache` or `--offline` flags; live REST queries break offline reproducibility and throttle batch jobs.

#### 2. Alignment & Coordinate Sorting

- `SCI-BWA-MEM-NO-RG`: `bwa mem` alignment lacks read group specification (`-R`); missing `@RG` headers prevent downstream GATK/Picard processing.
- `SCI-BOWTIE2-NO-RG`: `bowtie2` alignment lacks read group specification (`--rg-id` / `--rg`).
- `SCI-MINIMAP2-PRESET`: `minimap2` invoked without technology preset (`-x`); default parameters degrade alignment accuracy on PacBio, ONT, or short reads.
- `SCI-SAMTOOLS-INDEX-UNSORTED`: `samtools index` applied to SAM or unsorted BAM; requires coordinate-sorted BAM/CRAM.
- `SCI-MARKDUPLICATES-REMOVE-DUPS`: Picard/GATK `MarkDuplicates` configured with `REMOVE_DUPLICATES=true`; permanently discards reads needed for discordant pair and split-read CNV/SV analyses.
- `SCI-HISAT2-NO-SPLICE-SITES`: `hisat2` RNA-seq alignment executed without `--known-splicesite-infile`; reduces junction discovery sensitivity across annotated exons.
- `SCI-FASTP-DEDUPLICATION`: `fastp` PCR deduplication enabled without UMI barcodes on RNA-seq; removes real biological read depth for highly expressed transcripts.

#### 3. Bulk & Single-Cell RNA-seq

- `SCI-FEATURECOUNTS-STRAND`: `featureCounts` executed without explicit strandness flag (`-s`); defaults to unstranded (`-s 0`), miscounting stranded libraries.
- `SCI-FEATURECOUNTS-MULTI-OVERLAP`: `featureCounts` runs with `-O` (multi-overlapping); causes duplicate assignments for overlapping genes on opposite strands.
- `SCI-STAR-SJDB-OVERHANG`: `STAR` index generation with annotation omits `--sjdbOverhang`; default 100 degrades junction mapping for 150bp or 75bp reads.
- `SCI-STAR-GENOME-LOAD`: `STAR` uses `--genomeLoad LoadAndKeep` in shared batch clusters; shared memory segments risk node memory exhaustion and eviction.
- `SCI-SALMON-LIBTYPE`: `salmon quant` uses automatic library type detection (`-l A`); can select inconsistent strandedness models on shallow-coverage libraries.
- `SCI-SALMON-NO-GC-BIAS`: `salmon quant` executed without `--gcBias` correction on Illumina reads; fails to correct for sequence-specific coverage bias.
- `SCI-KALLISTO-SINGLE-END-FRAG`: `kallisto quant --single` executed without mean fragment length (`-l`) or standard deviation (`-s`).
- `SCI-RSEM-NO-STRAND`: `rsem-calculate-expression` lacks explicit `--strand-specific` setting.
- `SCI-STRINGTIE-NO-GUIDE`: `stringtie` novel assembly running without reference guide (`-G`); leads to fragmented transcript models.
- `SCI-DESEQ2-MIN-REPLICATES`: Differential expression analysis configured with fewer than 3 biological replicates; insufficient degrees of freedom for negative binomial dispersion estimation.
- `SCI-CELLRANGER-INTRONS`: `cellranger count` on single-nucleus RNA-seq (snRNA-seq) lacks `--include-introns`; pre-mRNA intronic reads account for up to 50% of nuclear signal.
- `SCI-SEURAT-NO-NORMALIZATION`: Single-cell clustering or dimensionality reduction executed on raw counts without prior `NormalizeData` or `SCTransform`.

#### 4. Epigenomics, ChIP-seq & ATAC-seq

- `SCI-MACS2-GENOME-SIZE`: `macs2 callpeak` missing explicit effective genome size (`-g`); default human (`hs`) invalidates peak p-values and FDR on other organisms.
- `SCI-MACS2-BROAD-PEAKS`: `macs2 callpeak` targeting broad marks (H3K27me3, H3K9me3) without `--broad`; fragments diffuse enrichment into artificial narrow peaks.
- `SCI-MACS2-PAIRED-END-FORMAT`: `macs2 callpeak` on paired-end data specifying `-f BAM` instead of `-f BAMPE`; discards exact paired fragment length modeling.
- `SCI-CHIP-NO-CONTROL`: `macs2 callpeak` running without matched input control (`-c`); causes elevated false-positive peak calling due to chromatin accessibility biases.
- `SCI-ATAC-SHIFT-COORDINATES`: ATAC-seq peak calling executed on unshifted BAMs; reads must be shifted (+4 bp on +, -5 bp on - strand) to center on Tn5 cut sites.
- `SCI-BISMARK-NON-DIRECTIONAL`: `bismark` alignment on non-directional bisulfite library (PBAT) lacks `--non_directional`; discards over 50% of sequencing reads.
- `SCI-BOWTIE-BISULFITE-MISMATCH`: Bisulfite alignment uses default strict mismatch scoring; bisulfite conversion artifacts require relaxed mismatch tolerance.
- `SCI-BEDTOOLS-GENOME-FILE`: `bedtools slop`/`flank` executed without chromosome length definitions (`-g`).

#### 5. Metagenomics & Microbiome

- `SCI-KRAKEN2-CONFIDENCE`: `kraken2` runs with default confidence threshold of 0.0; shared k-mers cause high false-positive genus and species classifications.
- `SCI-BRACKEN-READ-LEN`: `bracken` abundance re-estimation lacks read length parameter (`-r`) matching the database distribution.
- `SCI-QIIME2-DENOISE-TRIM`: QIIME2 DADA2 denoising configured without 3' quality truncation (`--p-trunc-len 0`); degraded read ends inflate error models and spurious ASVs.
- `SCI-HUMANN-NUCLEOTIDE-DB`: `humann` metabolic profiling executed without explicit ChocoPhlAn database path (`--nucleotide-database`).
- `SCI-METAPHLAN-UNKNOWN-ESTIMATION`: `metaphlan` with `--unknown_estimation` lacks explicit marker database index (`--bowtie2db`).
- `SCI-CHECKM-NO-LINEAGE`: `checkm lineage_wf` missing genome FASTA extension flag (`-x`).

#### 6. Workflow Concurrency, Hardware & Dataflow

- `SCI-AGG-RACE`: Rule fans out across samples, pairs, or values dimensions but declares instance-independent output paths; concurrent instances race and overwrite each other. Statically detectable, so [`validate`](../commands/validate.md#aggregation-race-sci-agg-race-surfaced-in-validate) reports it too (warning, exit 0), not just `dry-run`.
- `SCI-SORT-THREADS-MEM-PRODUCT`: `samtools sort -m` per-thread memory multiplied by thread count exceeds the rule resource budget; leads to kernel OOM kills.
- `SCI-TMPDIR-NOT-SCRATCH`: Heavy I/O tools write intermediate files to system `/tmp` instead of engine-managed scratch space (`${TMPDIR}`).
- `SCI-PIPE-FAIL-DISABLED`: Multi-stage shell pipelines (`cmd1 | cmd2 | cmd3`) lack `set -o pipefail`; upstream tool crashes are silently masked.
- `SCI-ZERO-BYTE-COMPLETION`: Rule masks failures by creating empty binary outputs (`|| touch {output}`), causing downstream tools to crash on corrupt streams.
- `SCI-MULTI-TENANT-PORT-COLLISION`: Interactive server rules specify hardcoded server ports (e.g. `--port 8888`), causing collision failures on multi-tenant nodes.

#### 7. Data-Inspecting Advisories (issue #1471 Waves 1–2)

These four checks additionally read **local evidence** — small header or metadata reads, one bounded directory walk, and one capped reference-checksumming pass — instead of reasoning about the workflow text alone. They are **advisory only** (`ADVISORY_SCI_CODES`): they never fail `validate`, `dry-run`, or `run`, and they are never fed to the AI contract-feedback loop. When any required evidence is absent, unreadable, still holds a placeholder, or is malformed, the check reports **unknown** (no finding) rather than a guess.

- `SCI-REF-NAMING`: the reference FASTA's `.fai` contig names and a BAM `@SQ` / VCF `##contig` name used by the same rule are compared **per canonical chromosome** (`chr1`/`1`, `chrM`/`MT`, …). A common canonical contig whose literal spellings never overlap is a mismatch — so a `chrM`-vs-`MT` flip among otherwise matching autosomes, or one reheadered contig, is reported. Non-canonical alt/decoy contigs are ignored; a reference/data pair with no common canonical chromosome (transcript-only FASTA, alt-only set, different build) is unknown. It cannot verify assembly builds offline. A VCF is streamed to its `#CHROM` header terminator under a 4 MiB header cap, so an arbitrarily large VCF body is never read; a header that ends before `#CHROM` is unknown. CRAM (whose header needs a reference-backed decoder) and BCF are not parsed, so those files are unknown.
- `SCI-BAM-M5`: a BAM header `@SQ` line carrying an `M5` checksum is compared, case-insensitively, with the MD5 of the same contig in the declared reference FASTA. The reference digest is computed over uppercase bases after removing every byte outside printable ASCII (`0x21`–`0x7E`) — the SAM v1.6 §1.3.2 / htslib `samtools dict` convention — so soft-masked (lowercase) bases, FASTA line wrapping, tabs, other control bytes, and high bytes normalize while a replaced, edited, or different-build reference does not. Only contigs whose `@SQ` line carries a well-formed 32-hex `M5` tag AND whose reference sequence is readable through the reference `.fa` + `.fai` are compared; a missing tag, a missing/unreadable FASTA or index, a malformed index row, a contig absent from the `.fai`, an index offset that fails the cheap ownership heuristic (non-zero and preceded by a newline — this rejects a mid-line stale or hand-edited offset, but a line-aligned stale offset also follows a sequence-line newline and is not distinguishable from a record start), a line wider than 1 MiB, a contig needing more than 8 million FASTA lines, or a contig past the byte caps below is **unknown**. At most 256 MiB of reference bytes (bases plus line wrapping) are scanned per contig — human chr1 fits — at most 512 MiB total per analysis, and at most 64 `@SQ` contigs are considered per (rule, reference, BAM) pair; computed digests are cached by canonicalized FASTA path, so a reference reused by many rules (or spelled two ways) is read once. A mismatch names the contig and both digests, truncated to 12 hex characters. CRAM headers are not parsed (a CRAM header needs a reference-backed decoder), so CRAM evidence is unknown.
- `SCI-COUNTS-INT`: a `.mtx`/`.mtx.gz` (Matrix Market) input declares `real`/`double` values and a bounded sample of its entries (the first 512 values within the first 1 MiB) contains a non-integral value (e.g. `1.5`) — the signature of a log-normalized or scaled matrix fed to a tool that expects raw counts. An all-integral sample, a declared `integer`/`pattern` field, or a malformed file is silent. `.h5ad`/HDF5 is deliberately **not** inspected: the engine has no pure-Rust HDF5 reader and does not take a native dependency, so HDF5 evidence is unknown and the check is deferred.
- `SCI-DB-LOAD`: a `STAR --genomeDir` genome index or `kraken2 --db` database directory is larger on disk than the rule's declared memory (`resources.memory`, the legacy `memory` shorthand, or `[defaults] memory`) — these tools may load or memory-map the database at run time, and whether the whole directory is resident depends on the tool mode (e.g. `kraken2 --memory-mapping`). `STAR --runMode genomeGenerate` (index construction, not loading), an undeclared memory value, an unresolved path, an unreadable/over-cap directory, or a symlinked database root is unknown. `[resource_groups]` capacity governs concurrency, not per-rule memory, so it is not consulted.

Rules whose static `when` is a **context-free decided false** under the effective config are skipped, exactly like the static preflight (issue #263) — an optional default-off rule never warns about data it would not read. A `wildcard.`/`{meta.}`-dependent gate may be satisfied by the expanded instances and is never treated as disabled before expansion.

Reads are bounded: at most 1 MiB from the front of a `.fai`, BAM, or Matrix Market evidence file (BAM: 1 MiB decompressed from gzip/BGZF; a `.fai` larger than the window is unknown), a VCF header streamed to `#CHROM` under a 4 MiB header cap, at most 256 distinct evidence files per analysis (a reference reused by many rules is read once; further files are unknown), 10,000 contig names, 512 Matrix Market values, and a 100,000-entry / 8-level-deep database walk that never follows symlinks (a symlinked entry inside the directory is ignored). `SCI-BAM-M5`'s reference reads are separately capped at 256 MiB of reference bytes (bases plus line wrapping) scanned per contig, 512 MiB per analysis, 64 `@SQ` contigs per (rule, reference, BAM) pair, 8 million FASTA lines per contig, and 1 MiB per buffered line. Text evidence cut short by the relevant cap is unknown, never a partial verdict. Every evidence file is opened first and the **open handle** is checked (`fstat`) for a regular file — on Unix the open is non-blocking, so a FIFO (a writer-less FIFO would otherwise block forever), device, directory, or dangling symlink is unknown without a read and without a stat-then-open race. On non-Unix targets there is no portable non-blocking open: the handle check still rejects a non-regular file, but a Windows named pipe supplied as evidence could block `open` before that check, and this residual is untested (Windows is source-compatible only in this repository). Shell evidence is heuristic: declared inputs plus command tokens outside informational `echo`/`printf` segments, shell comments, and output redirections/flags — a path merely mentioned is not consumed data. There is no network access and no write. The committed synthetic fixtures live under `crates/oxo-flow-core/tests/fixtures/sci_data/` and drive both the core integration test and the CLI `validate`/`dry-run`/`run` tests.

All three surfaces inspect the **template** config: a path that still contains a fan-out placeholder (`{sample}.bam`) names no concrete file and is unknown. Evidence resolves relative to the workflow file's directory on the host running the command — for a cluster profile that is the submit host; remote nodes are not inspected — and not relative to `--workdir`. A path absent on that host is unknown.

The per-rule provenance (authority citation, positive fixture, and mention-only negative fixture) recorded in the 2026-11 audit pins 51 rules; the adversarial fixture table now runs for all 55 rules, with the four #1471 Waves 1–2 data-inspecting advisories covered by committed synthetic fixtures and the format specifications cited above — their per-rule provenance audit is still pending. The fixture table lives in `crates/oxo-flow-core/tests/scientific_preflight_adversarial.rs`; the historical audit is [`docs/superpowers/audits/scientific-preflight-2026-11.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/scientific-preflight-2026-11.md).

#### 8. Cohort Replication Guidance (informational, no code)

Small cohorts — including one sample per group — are often deliberate exploratory, pilot, or case-study designs, so the engine does **not** emit a scientific-check finding for cohort size (`SCI-REPLICATES` was deliberately downgraded to documentation, issue #1471 scoping). Replication adequacy depends on the assay, the biological question, and the stated design; check it as the author (and record the intended design in the workflow or its README) rather than relying on an automated verdict. `SCI-DESEQ2-MIN-REPLICATES` remains the one narrow exception: it flags a differential-expression rule whose workflow declares fewer than three samples in total — the detector counts declared workflow samples, not per-condition biological replicates — where negative-binomial dispersion estimation is unreliable; that is a tool-parameter finding, not a general cohort-size judgment.
