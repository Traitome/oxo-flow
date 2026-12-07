# OPT-19 execution-equivalence expansion fixture (2026-12-06). The Snakemake
# twin of nextflow/posix_stats.ok.nf: the same POSIX-tool QC intent (count
# read header lines with awk), runnable AS COMMITTED on a plain host — no
# container/conda/envmodules directive, so both the native engine and the
# imported `.oxoflow` workflow run the same host tools over the same planted
# input. `rule all` is the concrete target (dropped with a warning on import).
# Snakemake shell formatting doubles awk braces (`{{...}}` -> `{...}` at run
# time). Since 2026-12-07 (#1546) the importer collapses those escapes
# before mapping single-brace placeholders, so the imported shell carries the
# same `BEGIN{n=0}` text Snakemake would have executed (mawk-safe), while
# `{input}`/`{output}` still become engine placeholders.
rule all:
    input:
        "stats/sample1.stats.txt"

rule posix_stats:
    input:
        "data/sample1.fastq.gz"

    output:
        "stats/sample1.stats.txt"

    threads: 1

    shell:
        "mkdir -p stats && awk 'BEGIN{{n=0}} /^@/{{n++}} END{{print n\" read_lines\"}}' {input} > {output}"
