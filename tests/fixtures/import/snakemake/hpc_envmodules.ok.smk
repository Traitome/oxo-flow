# OPT-19 corpus expansion — the HPC envmodules pattern real Snakefiles use on
# clusters without containers (pattern: NBIS workshop-reproducible-research
# and community HPC Snakefiles declaring `envmodules:`; retrieved
# 2026-12-06). Exercises the ACCEPTED `envmodules:` -> environment.modules
# mapping on a second fixture family (expand.ok.smk already covers one).
# NOTE (2026-12-07): the natural version of this rule also declares
# `resources: runtime=120`. The 2026-12-06 campaign had to omit it because
# the importer emitted an invalid bare `time_limit '120'` for the Snakemake
# seconds value (defect D2, #1544); the importer now normalizes a bare
# integer `runtime`/`time` to an engine duration (`"120s"`), so the resource
# is restored here and the expected declaration records `time_limit =
# "120s"`.
rule all:
    input:
        "quant/{sample}.sf"

rule quantify:
    input:
        "raw/{sample}.fastq"

    output:
        "quant/{sample}.sf"

    threads: 2

    envmodules:
        "salmon/1.10.0"

    resources:
        runtime=120

    shell:
        "salmon quant -i index -l A -r {input} -o {output}"
