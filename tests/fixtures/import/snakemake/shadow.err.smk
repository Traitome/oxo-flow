# EXPECT-ERROR: shadow
# OPT-19 corpus expansion — upstream shape: per-rule `shadow:` directories
# (pattern: community Snakefiles isolating tools that scatter dotfiles into
# the workdir, e.g. the Snakemake docs' shadow tutorial for R/STAR wrappers;
# retrieved 2026-12-06). REJECTED out-of-subset construct: `shadow:` — the
# importer's documented hard-error list (docs/guide/src/commands/import.md,
# Snakemake section) names it: the engine has no shadow-directory semantics
# and importing one would silently change where rules execute.
rule star_align:
    input:
        "trimmed/{sample}_1.fastq.gz"

    output:
        "aligned/{sample}.bam"

    shadow:
        "minimal"

    shell:
        "STAR --readFilesIn {input} --outFileNamePrefix {wildcards.sample}. --outSAMtype BAM Unsorted"
