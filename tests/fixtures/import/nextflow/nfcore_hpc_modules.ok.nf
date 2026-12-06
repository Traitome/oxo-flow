// Derived fixture — the HPC-execution shape nf-core pipelines carry on SLURM/
// LSF clusters: `module` (HPC environment modules instead of containers),
// `queue` (partition), `disk`, and `scratch true`. Upstream pattern: the
// nf-core modules' `module` variants and the simroux/ITS-x HPC profiles
// (retrieved 2026-12-06; e.g. modules/nf-core/samtools/sort carries the same
// directives under the conda-only profiles of the nf-core-test-datasets HPC
// configs). OPT-19 corpus expansion: exercises ACCEPTED cluster directives the
// corpus did not cover yet — `module` (-> environment.modules), `queue`
// (-> resources.partition), `disk` (-> resources.disk), `scratch true`.
// Wrapper changes, all listed:
//   1. Resource values are materialized from the `process_long` label default
//      (`time '12h'`).
//   2. A single `module` is declared (the invoked tool). The natural HPC shape
//      declares several `module` lines (e.g. bedtools + samtools); the importer
//      currently keeps only the LAST one and silently drops the rest — recorded
//      as importer defect D1 with a minimal repro in
//      docs/superpowers/audits/transpiler-corpus-expansion-2026-12-06.md and
//      filed upstream, so this fixture stays inside the honest subset with one
//      module.
//   3. A `workflow { }` block is added (the upstream shape is a module).
// The bedtools command body is upstream's genomecov invocation in house style.
process BEDTOOLS_GENOMECOV {
    tag "${meta.id}"
    label 'process_long'

    module 'bedtools/2.31.1'

    queue 'short'
    disk '10 GB'
    scratch true

    cpus 2
    memory '6 GB'
    time '12h'

    input:
    tuple val(meta), path(bam)

    output:
    tuple val(meta), path("${meta.id}.coverage.bg"), emit: bg

    script:
    def args = task.ext.args ?: ''
    """
    bedtools genomecov \\
        ${args} \\
        -ibam ${bam} \\
        -bg \\
        > ${meta.id}.coverage.bg
    """
}

workflow {
    BEDTOOLS_GENOMECOV(Channel.fromPath("data/*.bam"))
}
