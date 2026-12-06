// Derived fixture — the stub-block + env + retry shape real nf-core modules
// carry (upstream pattern: modules/nf-core/* main.nf files with `stub:` test
// bodies, e.g. samtools/faidx and multiqc carry stub blocks; retrieved
// 2026-12-06). OPT-19 corpus expansion: exercises ACCEPTED directives the
// corpus did not cover yet — `stub:` (ignored with a warning, the test-only
// body), `env NAME, "value"` (-> envvars), `errorStrategy 'retry'` (accepted;
// 'ignore'/'finish' are errors), and `maxRetries` (-> retries). Wrapper
// changes, all listed:
//   1. The `versions.yml` output is kept — the importer skips it by design
//      (documented out-of-subset table, audit observation O1), so the
//      emitted workflow declares only the stats file.
//   2. cpus 2 keeps the thread count explicit through the export round trip
//      (the exporter omits `threads = 1`, so a cpus-1 fixture would not
//      round-trip byte-identically — the documented #1398 pattern).
//   3. A `workflow { }` block is added (the upstream shape is a module).
// EXECUTION note (measured 2026-12-06): Nextflow 26.10.7 refuses the legacy
// `env NAME, "value"` directive (diagnostic: "Unrecognized directive"), so
// this fixture does not RUN natively on the modern engine; the IMPORT side
// is unaffected (the declared corpus measures import, not runnability — same
// status as rnaseq.ok.nf) and the execution harness records the honest skip.
// The grep/awk command body is a POSIX stats snippet in the nf-core house
// style (`${meta.id}` anchoring, `$task.cpus` threading).
process FASTQ_STATS {
    tag "${meta.id}"
    label 'process_single'
    errorStrategy 'retry'
    maxRetries 3

    env MIN_DEPTH, '2'

    cpus 2
    memory '2 GB'
    time '1h'

    input:
    tuple val(meta), path(reads)

    output:
    tuple val(meta), path("${meta.id}.fastq_stats.txt"), emit: stats
    path "versions.yml", emit: versions

    script:
    """
    grep -c '^@' ${reads} > ${meta.id}.fastq_stats.txt
    """

    stub:
    """
    touch ${meta.id}.fastq_stats.txt
    """
}

workflow {
    FASTQ_STATS(Channel.fromPath("data/*.fastq.gz"))
}
