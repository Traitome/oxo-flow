// Derived fixture — upstream: nf-core/modules modules/nf-core/samtools/flagstat/main.nf
// (https://github.com/nf-core/modules/blob/master/modules/nf-core/samtools/flagstat/main.nf,
// retrieved 2026-12-06). OPT-19 corpus expansion. Faithful derivation for a
// STATIC fixture; every wrapper change is listed:
//   1. The dynamic container ternary is materialized to its docker branch
//      (`workflow.containerEngine` cannot be evaluated in a static fixture;
//      same materialization the existing faidx/sort fixtures use).
//   2. The module-local conda `environment.yml` is materialized to its literal
//      spec `bioconda::samtools=1.25`. Both conda AND container are declared
//      (upstream declares both); the importer emits the container (it wins, as
//      Nextflow runs it) with a warning — this fixture exercises that
//      container-over-conda precedence on a second tool invocation.
//   3. `input: tuple val(meta), path(bam)` keeps its tuple shape: `val` metadata
//      is ignored by the importer (documented), and the standalone wrapper
//      feeds one BAM through `Channel.fromPath`.
//   4. Outputs reduce to `path "${meta.id}.flagstat.txt", emit: txt`: upstream
//      also emits a `versions.yml` topic, which the importer skips by design
//      (documented out-of-subset table, audit observation O1).
//   5. `when:` keeps the standard nf-core gate (accepted with a warning).
//   6. Resources are materialized from the `process_medium` label default.
// The `samtools flagstat` command, the container image and the module
// identifier are upstream.
process SAMTOOLS_FLAGSTAT {
    tag "${meta.id}"
    label 'process_medium'

    conda "bioconda::samtools=1.25"
    container "community.wave.seqera.io/library/htslib_samtools:1.25--704fb80d75745bd4"

    cpus 2
    memory '4 GB'
    time '2h'

    input:
    tuple val(meta), path(bam)

    output:
    tuple val(meta), path("${meta.id}.flagstat.txt"), emit: txt

    when:
    task.ext.when == null || task.ext.when

    script:
    def args = task.ext.args ?: ''
    """
    samtools flagstat \\
        --threads ${task.cpus} \\
        ${args} \\
        ${bam} \\
        > ${meta.id}.flagstat.txt
    """
}

workflow {
    SAMTOOLS_FLAGSTAT(Channel.fromPath("data/*.bam"))
}
