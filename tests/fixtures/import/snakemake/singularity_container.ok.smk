# OPT-19 corpus expansion — the singularity-image pattern real Snakefiles use
# on HPC apptainer deployments (pattern: NBIS workshop-reproducible-research
# final workflow declares per-rule `singularity:` images; retrieved
# 2026-12-06). Exercises the ACCEPTED `singularity:` -> environment mapping
# (training_faidx.ok.smk already covers one container) plus
# `resources: mem_mb` on a stats rule.
# NOTE (2026-12-06 campaign): the natural version of this rule also declared
# `envvars: "SAMTOOLS_PARALLEL_THREADS"` with a bare NAME — the documented
# Snakemake envvars syntax. oxo-flow has no per-rule ambient passthrough, so
# the importer refuses that form as a named out-of-subset construct
# (`envvars_names_only.err.smk`, #1545); declare `NAME: <value>` or use
# OXO_FLOW_ENV_PASSTHROUGH on the oxo-flow side.
rule all:
    input:
        "qc/{sample}.stats.txt"

rule qc_stats:
    input:
        "data/{sample}.bam"

    output:
        "qc/{sample}.stats.txt"

    threads: 2

    singularity:
        "docker://biocontainers/samtools:v1.19.2_cv1"

    resources:
        mem_mb=4000

    shell:
        "samtools stats -@ {threads} {input} > {output}"
