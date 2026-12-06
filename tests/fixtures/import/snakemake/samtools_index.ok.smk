# OPT-19 corpus expansion — derived shape: nf-core-style samtools index rule as
# Snakemake (pattern: snakemake-wrappers wrappers/samtools/index; retrieved
# 2026-12-06). Exercises ACCEPTED mappings the corpus did not cover yet:
# `resources: mem_mb` (exact MB) and threads on an index-style rule. The
# wrapper keeps the common `data/{sample}.bam` -> `{sample}.bam.bai` shape.
rule all:
    input:
        "{sample}.bam.bai"

rule samtools_index:
    input:
        "data/{sample}.bam"

    output:
        "{sample}.bam.bai"

    threads: 4

    resources:
        mem_mb=8000

    shell:
        "samtools index -@ {threads} {input} {output}"
