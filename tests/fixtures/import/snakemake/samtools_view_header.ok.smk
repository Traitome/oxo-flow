# OPT-19 execution-equivalence expansion fixture (2026-12-06). The Snakemake
# twin of nextflow/samtools_view_header.ok.nf: the same samtools-view-header
# intent over the same planted SAM, runnable AS COMMITTED on a plain host —
# the host `samtools` binary serves both the native engine and the imported
# `.oxoflow` workflow (no container/conda directive). `rule all` is the
# concrete target (dropped with a warning on import).
# `--no-PG` (measured 2026-12-06, see the .nf twin's header): samtools injects
# a `@PG` line embedding the invocation path, so the plain `-H` form is
# path-dependent across engines that stage inputs differently; `--no-PG`
# makes the artifact invocation-independent.
rule all:
    input:
        "out/sample1.header.sam"

rule samtools_view_header:
    input:
        "data/sample1.sam"

    output:
        "out/sample1.header.sam"

    threads: 1

    shell:
        "mkdir -p out && samtools view --no-PG -H {input} > {output}"
