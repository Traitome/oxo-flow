// OPT-19 execution-equivalence expansion fixture (2026-12-06). A POSIX-tool
// one-stage workflow shaped like a real QC step (nf-core house style:
// `${meta.id}` anchoring, `$task.cpus`, publishDir), runnable AS COMMITTED on
// a plain host: the shell uses only awk/mkdir, no container/conda/module
// directive, so BOTH the native engine and the imported `.oxoflow` workflow
// run the same host tools and the produced bytes must agree. The planted
// input (`data/sample1.fastq.gz`, a deterministic FASTA-style text seed) is
// created by the execution harness; `publishDir '.', mode: 'copy'` keeps the
// declared output in the launch directory (nf-core publishes at pipeline
// level; observed in the #1398 campaign: without it a standalone run produces
// no artifact). cpus 2 keeps the thread count explicit through the export
// round trip (the exporter omits `threads = 1` — the documented #1398
// pattern). A `workflow { }` block is added (module-only upstream shape).
process POSIX_STATS {
    tag "${reads}"
    label 'process_single'

    cpus 2
    memory '1 GB'
    time '30m'

    publishDir '.', mode: 'copy'

    input:
    path reads

    output:
    path "stats/sample1.stats.txt", emit: stats

    script:
    """
    mkdir -p stats
    awk 'BEGIN{n=0} /^@/{n++} END{print n" read_lines"}' ${reads} > stats/sample1.stats.txt
    """
}

workflow {
    POSIX_STATS(Channel.fromPath("data/sample1.fastq.gz"))
}
