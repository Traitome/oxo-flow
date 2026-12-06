# OPT-19 corpus expansion — the temp-intermediate + chained-rules scatter
# shape real Snakefiles use (pattern: snakemake-workflows/rna-seq-star-deseq2
# chains trim -> align -> qc with temp() intermediates; retrieved 2026-12-06).
# Exercises the ACCEPTED temp/temporary mapping on a two-rule chain: rule
# `trim` produces the intermediate the engine should reclaim, rule `count`
# consumes it (output->input edge), and each rule declares its own conda env.
rule all:
    input:
        "counts/{sample}.txt"

rule trim:
    input:
        "data/{sample}_1.fastq.gz",
        "data/{sample}_2.fastq.gz"

    output:
        temp("trimmed/{sample}_1.fastq.gz"),
        temp("trimmed/{sample}_2.fastq.gz")

    threads: 4

    conda:
        "envs/trimmomatic.yaml"

    shell:
        "trimmomatic SE {input[0]} {output[0]} LEADING:3"

rule count:
    input:
        "trimmed/{sample}_1.fastq.gz"

    output:
        "counts/{sample}.txt"

    conda:
        "envs/subread.yaml"

    shell:
        "featureCounts -r {input} > {output}"
