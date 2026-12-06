# EXPECT-ERROR: {params.leading}
# OPT-19 corpus expansion — upstream shape: `{params.*}` placeholders inside
# `shell:` bodies (pattern: real Snakefiles read per-rule params in the shell
# command, e.g. the snakemake-wrappers style `params: extra=""` +
# `shell: "... {params.extra}"`; retrieved 2026-12-06). REJECTED out-of-subset
# construct: `{params.*}` in shell — the importer's documented hard-error list
# (docs/guide/src/commands/import.md, Snakemake section) names it: params
# blocks have no `.oxoflow` equivalent, so the placeholder could never be
# substituted (the plan-time E024 gate would reject the result anyway; the
# importer refuses up front).
rule trim:
    input:
        "data/{sample}.fastq"

    output:
        "trimmed/{sample}.fastq"

    shell:
        "trimmomatic SE {input} {output} {params.leading} LEADING:3"
