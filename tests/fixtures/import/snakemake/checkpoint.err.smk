# EXPECT-ERROR: checkpoints are dynamic
# OPT-19 corpus expansion — upstream shape: Snakemake `checkpoint` rules that
# re-evaluate downstream inputs after each run (pattern: the Snakemake docs'
# GATK Best Practices tutorial checkpoint example, used by real pipelines for
# per-sample discovery; retrieved 2026-12-06). REJECTED out-of-subset
# construct: checkpoints-based dynamic input/output. The importer's
# documented hard-error list (docs/guide/src/commands/import.md, Snakemake
# section) names it: a deferred DAG cannot be expressed as a static `.oxoflow`
# graph.
checkpoint scatter:
    input:
        "data/{sample}.fastq"

    output:
        "split/{sample}.{chunk}.fastq"

    shell:
        "split -l 1000 {input} split/{wildcards.sample}."

rule gather:
    input:
        "split/{sample}.00.fastq"

    output:
        "done/{sample}.txt"

    shell:
        "cat {input} > {output}"
