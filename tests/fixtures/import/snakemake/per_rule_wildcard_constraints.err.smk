# EXPECT-ERROR: wildcard_constraints
# OPT-19 corpus expansion — upstream shape: per-rule `wildcard_constraints:`
# inside a rule body (pattern: community Snakefiles pinning a constraint for
# one rule's wildcard, e.g. the Snakemake docs' first-example tutorial adds
# per-rule constraints; retrieved 2026-12-06). REJECTED out-of-subset
# construct: per-rule `wildcard_constraints:` — the importer only accepts the
# global `wildcard_constraints:` table (global scope maps to
# `[wildcard_constraints]`); a rule-local constraint has no per-rule target in
# `.oxoflow` and importing it as global would silently widen its scope.
rule trim:
    input:
        "data/{sample}.fastq"

    output:
        "trimmed/{sample}.fastq"

    wildcard_constraints:
        sample="[ACGT]+"

    shell:
        "cp {input} {output}"
