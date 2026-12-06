// Derived fixture — upstream: nf-core/modules modules/nf-core/bcftools/filter
// and modules/nf-core/bcftools/stats main.nf
// (https://github.com/nf-core/modules/tree/master/modules/nf-core/bcftools,
// retrieved 2026-12-06). OPT-19 corpus expansion: two bcftools stages (filter,
// then stats), exercising emit wiring between container-declared stages.
// Wrapper changes, all listed:
//   1. Dynamic container ternaries materialized to their docker branches.
//   2. Module-local conda environment.yml specs materialized to literal
//      `bioconda::bcftools=1.21` (upstream declares both conda and container;
//      the container wins as Nextflow runs it).
//   3. `tuple val(meta), path(...)` inputs keep their tuple shape (`val`
//      metadata is ignored by the importer, documented).
//   4. Outputs reduced to one declared path per stage (upstream also emits
//      `versions.yml` topics — skipped by design, audit observation O1).
//   5. Resources materialized from the `process_low`/`process_single` label
//      defaults; memory '2 GB' keeps the pair runnable on small hosts. cpus 2
//      keeps the thread count explicit through the export round trip (the
//      exporter omits `threads = 1`, so a cpus-1 fixture would not round-trip
//      byte-identically — the documented #1398 pattern).
//   6. A `workflow { }` block is added (upstream files are modules only).
// The bcftools filter/stats command lines and images are upstream.
process BCFTOOLS_FILTER {
    tag "${meta.id}"
    label 'process_single'

    container "community.wave.seqera.io/library/bcftools:1.21--h32e694e_1"

    cpus 2
    memory '2 GB'
    time '4h'

    input:
    tuple val(meta), path(vcf)

    output:
    tuple val(meta), path("${meta.id}.filtered.vcf.gz"), emit: vcf

    when:
    task.ext.when == null || task.ext.when

    script:
    def args = task.ext.args ?: ''
    """
    bcftools filter \\
        ${args} \\
        -o ${meta.id}.filtered.vcf.gz \\
        ${vcf}
    """
}

process BCFTOOLS_STATS {
    tag "${meta.id}"
    label 'process_single'

    container "community.wave.seqera.io/library/bcftools:1.21--h32e694e_1"

    cpus 2
    memory '2 GB'
    time '4h'

    input:
    tuple val(meta), path(vcf)

    output:
    tuple val(meta), path("${meta.id}.bcftools_stats.txt"), emit: stats

    when:
    task.ext.when == null || task.ext.when

    script:
    def args = task.ext.args ?: ''
    """
    bcftools stats \\
        ${args} \\
        ${vcf} \\
        > ${meta.id}.bcftools_stats.txt
    """
}

workflow {
    BCFTOOLS_FILTER(Channel.fromPath("data/*.vcf.gz"))
    BCFTOOLS_STATS(BCFTOOLS_FILTER.out.vcf)
}
