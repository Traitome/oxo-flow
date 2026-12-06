// Derived fixture — upstream: nf-core/modules modules/nf-core/multiqc/main.nf
// (https://github.com/nf-core/modules/blob/master/modules/nf-core/multiqc/main.nf,
// retrieved 2026-12-06). OPT-19 corpus expansion. Faithful derivation for a
// STATIC fixture; every wrapper change is listed:
//   1. The dynamic container ternary is materialized to its docker branch.
//   2. The module-local conda `environment.yml` is materialized to its literal
//      spec `bioconda::multiqc=1.25.1` (upstream declares both; the container
//      wins as Nextflow runs it).
//   3. The real module collects a LIST of reports through
//      `tuple val(meta), path(reports, stageAs: 'input*/*?')` plus a
//      `path versions` second input and a `.collect`/`.map` channel-operator
//      pipeline at the call site; the list-collect call site is outside the
//      importer subset, so the wrapper feeds ONE staged report file and the
//      input collapses to `path report` (documented wrapper change; the
//      list-fan-in remains an out-of-subset construct recorded in the audit).
//   4. Outputs reduce to `path "${meta.id}_multiqc_report.html", emit: report`
//      (upstream also emits the `_data` zip and a `versions.yml` topic — the
//      versions topic is skipped by design, audit observation O1).
//   5. Resources materialized from the `process_medium` label default.
//   6. A `workflow { }` block is added (the upstream file is a module).
// The `multiqc` command line, the container image and the module identifier
// are upstream.
process MULTIQC {
    tag "${meta.id}"
    label 'process_medium'

    conda "bioconda::multiqc=1.25.1"
    container "community.wave.seqera.io/library/multiqc:1.25.1--hdfd78af_0"

    cpus 2
    memory '6 GB'
    time '6h'

    input:
    tuple val(meta), path(report)

    output:
    tuple val(meta), path("${meta.id}_multiqc_report.html"), emit: report

    when:
    task.ext.when == null || task.ext.when

    script:
    def args = task.ext.args ?: ''
    """
    multiqc \\
        ${args} \\
        ${report} \\
        --filename ${meta.id}_multiqc_report.html
    """
}

workflow {
    MULTIQC(Channel.fromPath("qc/*.txt"))
}
