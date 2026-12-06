# EXPECT-ERROR: use rule
# OPT-19 corpus expansion — upstream shape: `use rule ... from <module>` (the
# Snakemake 5.10+ module system real pipelines use to reuse rules across
# files with wildcards appended, e.g. the Snakemake docs' multi-file example
# and the smk-helm community wrappers; retrieved 2026-12-06). REJECTED
# out-of-subset construct: `use rule` — the importer's documented hard-error
# list (docs/guide/src/commands/import.md, Snakemake section) names it; the
# cross-file include graph is not followed (same policy as `include:`).
use rule quantify from quant as quantify_*

rule trim:
    input:
        "data/{sample}.fastq"

    output:
        "trimmed/{sample}.fastq"

    shell:
        "cp {input} {output}"
