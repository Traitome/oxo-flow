// EXPECT-ERROR: storeDir
// Derived fixture — upstream shape: the `storeDir` directive community
// pipelines use to cache reference-build outputs between runs (pattern:
// nf-core/modules reference-building processes and community caching wrappers;
// retrieved 2026-12-06). OPT-19 corpus expansion: a REJECTED out-of-subset
// construct — `storeDir`. The importer's documented hard-error list
// (docs/guide/src/commands/import.md, Nextflow section) names it: the engine
// has no cross-run store-dir semantics and importing one would silently change
// where outputs live.
process BUILD_INDEX {
    tag "${meta.id}"
    label 'process_long'

    storeDir 'results/reference'

    cpus 4
    memory '20 GB'
    time '8h'

    input:
    path genome

    output:
    tuple val(meta), path("${meta.id}.index"), emit: index

    script:
    """
    bwa index -p ${meta.id}.index ${genome}
    """
}

workflow {
    BUILD_INDEX(Channel.fromPath("refs/*.fna"))
}
