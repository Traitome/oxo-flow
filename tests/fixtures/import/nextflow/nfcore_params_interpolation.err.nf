// EXPECT-ERROR: dynamic CPU
// Derived fixture — upstream shape: `${params.*}` interpolations inside
// script bodies, ubiquitous in community Nextflow pipelines (pattern:
// nextflow-io/rnaseq-nf and nf-core subworkflows reading pipeline-level
// params directly inside script bodies; retrieved 2026-12-06). OPT-19 corpus
// expansion: a REJECTED out-of-subset construct — an unresolved `${params.x}`
// interpolation. The importer's documented hard-error list
// (docs/guide/src/commands/import.md, Nextflow section) names it: pipeline
// params have no `.oxoflow` binding at import time, so guessing would
// mistranslate the command. (The existing rnaseq_nf_interpolation.err.nf
// covers a bare metadata `id`; this fixture covers the `params.*` family.)
process TRIM_THREADS {
    tag "${meta.id}"
    label 'process_single'

    cpus "${params.thread_set}"

    input:
    tuple val(meta), path(reads)

    output:
    tuple val(meta), path("${meta.id}.trimmed.fastq"), emit: trimmed

    script:
    """
    trimmomatic SE -threads ${params.thread_set} ${reads} ${meta.id}.trimmed.fastq
    """
}

workflow {
    TRIM_THREADS(Channel.fromPath("data/*.fastq.gz"))
}
