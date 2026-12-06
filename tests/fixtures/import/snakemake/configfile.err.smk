# EXPECT-ERROR: configfile
# OPT-19 corpus expansion — upstream shape: `configfile:` declarations at the
# top of real Snakefiles (pattern: snakemake-workflows/rna-seq-star-deseq2
# opens its Snakefile with `configfile: "config.yaml"`; retrieved
# 2026-12-06). REJECTED out-of-subset construct: `configfile:` — the importer
# does not follow the config-file graph (mirrors the Nextflow includeConfig
# policy: concatenate the files or import each module).
configfile: "config.yaml"

rule trim:
    input:
        "data/{sample}_1.fastq.gz"

    output:
        "trimmed/{sample}_1.fastq.gz"

    shell:
        "trimmomatic SE {input} {output} LEADING:3"
