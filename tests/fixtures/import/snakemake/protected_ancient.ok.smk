# OPT-19 corpus expansion — the protected/ancient artifact pattern real
# Snakefiles use for reference inputs and final outputs (pattern:
# snakemake-workflows/rna-seq-star-deseq2 marks reference files ancient and
# community pipelines wrap final outputs in protected(); retrieved
# 2026-12-06). Exercises ACCEPTED mappings the corpus did not cover yet:
# `ancient(...)` (the engine treats it as a normal declared input) and
# `protected(...)` (-> protected_output).
rule all:
    input:
        "results/{sample}.final.txt"

rule finalize:
    input:
        ancient("refs/genome.fa"),
        "work/{sample}.counts.txt"

    output:
        protected("results/{sample}.final.txt")

    log:
        "logs/finalize/{sample}.log"

    shell:
        "cp {input[1]} {output} 2> {log}"
