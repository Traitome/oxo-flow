// EXPECT-ERROR: indexed input reference
// Derived fixture — upstream shape: nf-core/modules modules/nf-core/star/align
// main.nf (https://github.com/nf-core/modules/blob/master/modules/nf-core/star/align/main.nf,
// retrieved 2026-12-06). OPT-19 corpus expansion: a REJECTED out-of-subset
// construct — an INDEXED input reference (`$reads[0]`), the paired-end fastq
// access several alignment modules use. The importer's documented hard-error
// list (docs/guide/src/commands/import.md, Nextflow section) names it: oxo-flow
// exposes whole inputs, not per-file tuple indexing. Kept faithful so the
// measured rejection boundary covers this real nf-core shape.
process STAR_ALIGN {
    tag "${meta.id}"
    label 'process_high'

    container "community.wave.seqera.io/library/star:2.7.11b--h43eeafb_5"

    cpus 6
    memory '38 GB'
    time '6h'

    input:
    tuple val(meta), path(reads)

    output:
    tuple val(meta), path("${meta.id}.bam"), emit: bam

    script:
    """
    zcat ${reads[0]} | STAR --readFilesIn - \\
        --genomeDir star_index \\
        --outFileNamePrefix ${meta.id}. \\
        --outSAMtype BAM Unsorted
    """
}

workflow {
    STAR_ALIGN(Channel.fromPath("data/*_{1,2}.fastq.gz"))
}
