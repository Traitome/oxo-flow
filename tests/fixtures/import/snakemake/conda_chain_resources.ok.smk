# OPT-19 corpus expansion — the conda-per-rule + retries/priority chain real
# Snakefiles use (pattern: snakemake-workflows/rna-seq-star-deseq2 declares
# per-rule conda environments and the Snakemake docs' standard
# `retries:`/`priority:` resilience directives; retrieved 2026-12-06).
# Exercises the ACCEPTED `retries:` and `priority:` rule fields and a
# two-rule conda chain with `resources: disk_mb` on the second stage.
rule all:
    input:
        "aligned/{sample}.bam.bai"

rule align:
    input:
        "trimmed/{sample}.fastq.gz"

    output:
        "aligned/{sample}.bam"

    threads: 8

    retries: 2

    priority: 1

    conda:
        "envs/star.yaml"

    shell:
        "STAR --readFilesIn {input} --outFileNamePrefix aligned/{sample}. --outSAMtype BAM Unsorted"

rule index:
    input:
        "aligned/{sample}.bam"

    output:
        "aligned/{sample}.bam.bai"

    retries: 2

    resources:
        disk_mb=1000

    conda:
        "envs/samtools.yaml"

    shell:
        "samtools index {input} {output}"
