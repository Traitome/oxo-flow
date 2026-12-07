# EXPECT-ERROR: names-only envvars
# OPT-19 corpus expansion — upstream shape: `envvars:` with bare NAMES, the
# documented Snakemake syntax (pattern: NBIS workshop-reproducible-research
# and community HPC Snakefiles declaring `envvars: "VAR1", "VAR2"` — the
# names must exist in the environment, values come from the compute node;
# retrieved 2026-12-06). REJECTED out-of-subset shape: Snakemake bare names
# only assert ambient existence and carry no value, and oxo-flow has no
# per-rule ambient-environment passthrough (rule `envvars` is a value map;
# the operator-wide OXO_FLOW_ENV_PASSTHROUGH list is process-scoped). Since
# 2026-12-07 (#1545) the importer refuses the construct by name and points at
# both remediations — declare `NAME: <value>`, or use
# OXO_FLOW_ENV_PASSTHROUGH — instead of reporting a generic parse error. The
# failure is safe: it hard-fails naming the entry instead of inventing values.
rule qc_stats:
    input:
        "data/{sample}.bam"

    output:
        "qc/{sample}.stats.txt"

    envvars:
        "SAMTOOLS_PARALLEL_THREADS"

    shell:
        "samtools stats {input} > {output}"
