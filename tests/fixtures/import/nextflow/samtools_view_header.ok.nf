// OPT-19 execution-equivalence expansion fixture (2026-12-06). A real
// bioinformatics-tool one-stage workflow shaped like nf-core's samtools view
// family (pattern: nf-core/modules modules/nf-core/samtools/view main.nf,
// retrieved 2026-12-06), runnable AS COMMITTED on a plain host: the host
// `samtools` binary (no container/conda/module directive) serves both the
// native engine and the imported `.oxoflow` workflow, so the produced header
// bytes must agree. Wrapper changes, all listed:
//   1. `input: tuple val(meta), path(alignment)` collapses to `path alignment`
//      (the importer has no tuple/val channel syntax; the wrapper feeds one
//      planted SAM).
//   2. The output is a literal `out/sample1.header.sam` (upstream derives
//      `${prefix}.sam` from task.ext.prefix; the standalone wrapper pins the
//      planted sample's name so both engines write the same path).
//   3. `publishDir '.', mode: 'copy'` added (nf-core publishes at pipeline
//      level; without it a standalone run leaves the output in `work/`).
//   4. cpus 2 keeps the thread count explicit through the export round trip
//      (the exporter omits `threads = 1` — the documented #1398 pattern).
//   5. `--no-PG` added to the samtools invocation (measured 2026-12-06 on this
//      campaign): samtools injects a `@PG` header line whose `CL:` field
//      embeds the INVOCATION PATH (`samtools view -H sample1.sam` under
//      Nextflow's staged basename vs `samtools view -H data/sample1.sam`
//      under oxo-flow's run dir), so the plain `-H` form is path-dependent
//      and the two arms DRIFT by construction (measured hash pair in
//      transpiler-corpus-expansion-2026-12-06.md §7). `--no-PG` suppresses
//      the provenance line and makes the artifact invocation-independent;
//      `--no-PG` is upstream samtools' documented flag for exactly this.
//   6. A `workflow { }` block is added (the upstream shape is a module).
process SAMTOOLS_VIEW_HEADER {
    tag "${alignment}"
    label 'process_single'

    cpus 2
    memory '1 GB'
    time '30m'

    publishDir '.', mode: 'copy'

    input:
    path alignment

    output:
    path "out/sample1.header.sam", emit: header

    script:
    """
    mkdir -p out
    samtools view --no-PG -H ${alignment} > out/sample1.header.sam
    """
}

workflow {
    SAMTOOLS_VIEW_HEADER(Channel.fromPath("data/sample1.sam"))
}
