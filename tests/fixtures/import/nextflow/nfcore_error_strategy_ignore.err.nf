// EXPECT-ERROR: changes failure propagation
// Derived fixture — upstream shape: the `errorStrategy 'ignore'` directive
// some community Nextflow pipelines carry on optional-QC processes (pattern:
// nf-core subworkflows and community pipelines marking non-critical steps;
// retrieved 2026-12-06). OPT-19 corpus expansion: a REJECTED out-of-subset
// construct — `errorStrategy 'ignore'`. The importer's documented table
// (docs/guide/src/commands/import.md, Nextflow section) accepts only
// 'terminate'/'retry'; 'ignore'/'finish' are hard errors, because silently
// continuing past a failed rule would change the engine's failure semantics.
process OPTIONAL_QC {
    tag "${meta.id}"
    label 'process_single'

    errorStrategy 'ignore'

    cpus 1
    memory '1 GB'
    time '30m'

    input:
    tuple val(meta), path(reads)

    output:
    tuple val(meta), path("${meta.id}.qc.txt"), emit: qc

    script:
    """
    grep -c '^@' ${reads} > ${meta.id}.qc.txt
    """
}

workflow {
    OPTIONAL_QC(Channel.fromPath("data/*.fastq.gz"))
}
