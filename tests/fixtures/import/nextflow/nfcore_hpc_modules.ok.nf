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
//   2. TWO `module` lines are declared (the natural HPC shape: the invoked
//      tool plus a shared runtime library). The 2026-12-06 campaign had to
//      reduce this to one because the importer kept only the LAST directive
//      and silently dropped the rest (defect D1, #1543); the importer now
//      accumulates every `module` directive in declaration order, so both
//      modules are restored here and the expected environment records both.
//   3. A `workflow { }` block is added (the upstream shape is a module).
// The bedtools command body is upstream's genomecov invocation in house style.
process BEDTOOLS_GENOMECOV {
    tag "${meta.id}"
    label 'process_long'

    module 'samtools/1.19'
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
