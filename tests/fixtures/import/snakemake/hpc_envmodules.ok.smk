# OPT-19 corpus expansion — the HPC envmodules pattern real Snakefiles use on
# clusters without containers (pattern: NBIS workshop-reproducible-research
# and community HPC Snakefiles declaring `envmodules:`; retrieved
# 2026-12-06). Exercises the ACCEPTED `envmodules:` -> environment.modules
# mapping on a second fixture family (expand.ok.smk already covers one).
# NOTE (2026-12-06 campaign): the natural version of this rule also declared
# `resources: runtime=120`; the importer emits an invalid bare `time_limit
# '120'` for `runtime` (seconds without a unit) and refuses the workflow —
# recorded as an importer defect with a minimal repro in the audit record
# (transpiler-corpus-expansion-2026-12-06.md, defect D2), so this fixture
# keeps the envmodules shape WITHOUT the runtime resource.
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

    shell:
        "salmon quant -i index -l A -r {input} -o {output}"
