# EXPECT-ERROR: envvars entry
# OPT-19 corpus expansion — upstream shape: `envvars:` with bare NAMES, the
# documented Snakemake syntax (pattern: NBIS workshop-reproducible-research
# and community HPC Snakefiles declaring `envvars: "VAR1", "VAR2"` — the
# names must exist in the environment, values come from the compute node;
# retrieved 2026-12-06). REJECTED out-of-subset shape: the importer's
# `envvars:` parser only accepts `NAME: value` assignments and refuses the
# names-only declaration with a parse error naming the entry (recorded as
# defect D3 / docs mismatch in transpiler-corpus-expansion-2026-12-06.md —
# the import guide's table lists `envvars:` as translated without naming this
# restriction). The failure is safe: it hard-fails naming the entry instead of
# inventing values.
rule qc_stats:
    input:
        "data/{sample}.bam"

    output:
        "qc/{sample}.stats.txt"

    envvars:
        "SAMTOOLS_PARALLEL_THREADS"

    shell:
        "samtools stats {input} > {output}"
