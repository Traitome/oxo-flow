//! Issue #1471 Waves 1–2: fixtures and behavior for the four data-inspecting
//! scientific prechecks.
//!
//! The committed fixture tree `tests/fixtures/sci_data/` holds small
//! synthetic `.fai`, BAM-header, VCF-header, Matrix Market, and tool-database
//! samples. Every positive finding is asserted to be advisory; every
//! missing/malformed/placeholder evidence case is asserted to yield no
//! finding (unknown never fails). The CLI surface (`validate` / `dry-run`
//! exit codes) is covered by `tests/scientific_data_checks_cli.rs` at the
//! workspace root.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use oxo_flow_core::WorkflowConfig;
use oxo_flow_core::scientific_catalog::is_advisory_sci_code;
use oxo_flow_core::scientific_data_checks::{
    MAX_M5_CONTIG_BASES, analyze_data_inspection_constraints,
};

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sci_data")
}

fn copy_tree(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).expect("create fixture dir");
    for entry in std::fs::read_dir(src).expect("read fixture dir") {
        let entry = entry.expect("fixture entry");
        let target = dst.join(entry.file_name());
        if entry.file_type().expect("fixture type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy fixture file");
        }
    }
}

/// A temp workspace with the committed fixture tree copied under `sci_data/`.
fn workspace() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("sci_data");
    copy_tree(&fixture_root(), &data);
    (dir, data)
}

fn load_workflow(dir: &Path, toml: &str) -> WorkflowConfig {
    let path = dir.join("workflow.oxoflow");
    std::fs::write(&path, toml).expect("write workflow");
    WorkflowConfig::from_file(&path).expect("workflow parses")
}

fn codes(config: &WorkflowConfig) -> Vec<String> {
    analyze_data_inspection_constraints(config)
        .into_iter()
        .map(|w| w.code)
        .collect()
}

const POSITIVE: &str = r#"
[workflow]
name = "sci-data-positive"
version = "1.0"

[[rules]]
name = "call_variants"
input = ["sci_data/ref_naming_mismatch/sample.bam"]
output = ["out.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/ref_naming_mismatch/ref.fa -I sci_data/ref_naming_mismatch/sample.bam -O out.vcf"

[[rules]]
name = "filter_variants"
input = ["sci_data/ref_naming_mismatch/sample.vcf.gz"]
output = ["filtered.vcf"]
shell = "gatk VariantFiltration -R sci_data/ref_naming_mismatch/ref.fa -V sci_data/ref_naming_mismatch/sample.vcf.gz -O filtered.vcf"

[[rules]]
name = "call_variants_bgzf"
input = ["sci_data/ref_naming_mismatch/sample.bgzf.bam"]
output = ["out_bgzf.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/ref_naming_mismatch/ref.fa -I sci_data/ref_naming_mismatch/sample.bgzf.bam -O out_bgzf.vcf"

[[rules]]
name = "call_variants_m5"
input = ["sci_data/bam_m5/mismatch.bam"]
output = ["out_m5.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/bam_m5/ref.fa -I sci_data/bam_m5/mismatch.bam -O out_m5.vcf"

[[rules]]
name = "filter_big_vcf"
input = ["sci_data/ref_naming_mismatch/big.vcf"]
output = ["filtered_big.vcf"]
shell = "gatk VariantFiltration -R sci_data/ref_naming_mismatch/ref.fa -V sci_data/ref_naming_mismatch/big.vcf -O filtered_big.vcf"

[[rules]]
name = "filter_big_vcf_gz"
input = ["sci_data/ref_naming_mismatch/big.vcf.gz"]
output = ["filtered_big_gz.vcf"]
shell = "gatk VariantFiltration -R sci_data/ref_naming_mismatch/ref.fa -V sci_data/ref_naming_mismatch/big.vcf.gz -O filtered_big_gz.vcf"

[[rules]]
name = "load_counts"
input = ["sci_data/counts_int_bad/matrix.mtx"]
output = ["out.txt"]
shell = "python analyze.py sci_data/counts_int_bad/matrix.mtx"

[[rules]]
name = "load_counts_gz"
input = ["sci_data/counts_int_bad/matrix.mtx.gz"]
output = ["out_gz.txt"]
shell = "python analyze.py sci_data/counts_int_bad/matrix.mtx.gz"

[[rules]]
name = "star_align"
output = ["aln.bam"]
shell = "STAR --genomeDir sci_data/db_load_bad/star_index --readFilesIn reads.fq --outFileNamePrefix aln"

[rules.resources]
memory = "1M"
"#;

#[test]
fn positive_fixtures_fire_and_every_finding_is_advisory() {
    let (dir, _data) = workspace();
    let config = load_workflow(dir.path(), POSITIVE);
    let warnings = analyze_data_inspection_constraints(&config);
    let found: BTreeSet<&str> = warnings.iter().map(|w| w.code.as_str()).collect();

    assert!(found.contains("SCI-REF-NAMING"), "{warnings:?}");
    assert!(found.contains("SCI-BAM-M5"), "{warnings:?}");
    assert!(found.contains("SCI-COUNTS-INT"), "{warnings:?}");
    assert!(found.contains("SCI-DB-LOAD"), "{warnings:?}");
    // The plain and gzip-compressed Matrix Market fixtures are both parsed.
    assert_eq!(
        warnings
            .iter()
            .filter(|w| w.code == "SCI-COUNTS-INT")
            .count(),
        2,
        "both plain and .mtx.gz evidence must be inspected: {warnings:?}"
    );
    // The plain BAM, the BGZF BAM, the tiny gzip VCF, and the two
    // realistically sized VCFs (>1 MiB plain / decompressed) are all
    // mismatched, each against its rule.
    assert_eq!(
        warnings
            .iter()
            .filter(|w| w.code == "SCI-REF-NAMING")
            .count(),
        5,
        "plain/BGZF BAM and small/big plain+gzip VCF evidence must all be inspected: {warnings:?}"
    );
    for warning in &warnings {
        assert!(
            is_advisory_sci_code(&warning.code),
            "{} must be classified advisory (ADVISORY_SCI_CODES)",
            warning.code
        );
    }
    // Messages name the concrete evidence, never fabricate a verdict.
    let ref_warning = warnings
        .iter()
        .find(|w| w.code == "SCI-REF-NAMING")
        .expect("naming warning");
    assert!(ref_warning.message.contains("chr1"));
    assert!(ref_warning.message.contains("ref.fa.fai"));
    let m5 = warnings
        .iter()
        .find(|w| w.code == "SCI-BAM-M5")
        .expect("BAM M5 warning");
    assert_eq!(
        warnings.iter().filter(|w| w.code == "SCI-BAM-M5").count(),
        1,
        "one finding per (rule, reference, BAM) pair: {warnings:?}"
    );
    assert!(m5.message.contains("chr1"), "{}", m5.message);
    assert!(m5.message.contains("chrM"), "{}", m5.message);
    // Both digests are named, truncated to 12 hex characters.
    assert!(
        m5.message.contains("000000000000…"),
        "the BAM M5 must be named truncated: {}",
        m5.message
    );
    assert!(
        m5.message.contains("9366c7786793…"),
        "the reference MD5 must be named truncated: {}",
        m5.message
    );
    assert!(m5.message.contains("ref.fa.fai"), "{}", m5.message);
    assert!(
        !m5.message.contains("c8b2a27f1c19a3942fe369f7591b13ed"),
        "a truncated digest must not leak the full value: {}",
        m5.message
    );
    let counts = warnings
        .iter()
        .find(|w| w.code == "SCI-COUNTS-INT")
        .expect("counts warning");
    assert!(counts.message.contains("1.5"));
    let db = warnings
        .iter()
        .find(|w| w.code == "SCI-DB-LOAD")
        .expect("db warning");
    assert!(db.message.contains("STAR"));
    assert!(db.message.contains("1 MiB"));
}

#[test]
fn corrected_fixtures_stay_silent() {
    let (dir, _data) = workspace();
    let toml = r#"
[workflow]
name = "sci-data-corrected"
version = "1.0"

[[rules]]
name = "call_variants"
input = ["sci_data/ref_naming_match/sample.bam"]
output = ["out.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/ref_naming_match/ref.fa -I sci_data/ref_naming_match/sample.bam -O out.vcf"

[[rules]]
name = "call_variants_m5_match"
input = ["sci_data/bam_m5/match.bam"]
output = ["out_m5.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/bam_m5/ref.fa -I sci_data/bam_m5/match.bam -O out_m5.vcf"

[[rules]]
name = "load_counts"
input = ["sci_data/counts_int_ok/matrix.mtx"]
output = ["out.txt"]
shell = "python analyze.py sci_data/counts_int_ok/matrix.mtx"

[[rules]]
name = "load_real_integral_counts"
input = ["sci_data/counts_int_integral_real/matrix.mtx"]
output = ["out2.txt"]
shell = "python analyze.py sci_data/counts_int_integral_real/matrix.mtx"

[[rules]]
name = "star_align"
output = ["aln.bam"]
shell = "STAR --genomeDir sci_data/db_load_ok/star_index --readFilesIn reads.fq --outFileNamePrefix aln"

[rules.resources]
memory = "4G"
"#;
    let config = load_workflow(dir.path(), toml);
    assert!(
        codes(&config).is_empty(),
        "matched contigs (with mixed-case hex M5 values — uppercase chr1/chrM and lowercase \
         chr2), integer/real-integral counts, and a small index must stay silent: {:?}",
        codes(&config)
    );
}

#[test]
fn absent_or_malformed_evidence_is_unknown_never_a_finding() {
    let (dir, _data) = workspace();
    let toml = r#"
[workflow]
name = "sci-data-unknown"
version = "1.0"

[[rules]]
name = "missing_fai"
input = ["sci_data/malformed/sample.bam"]
output = ["out.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/absent/ref.fa -I sci_data/malformed/sample.bam -O out.vcf"

[[rules]]
name = "bam_without_m5_tags"
input = ["sci_data/bam_m5/no_m5.bam"]
output = ["out_nom5.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/bam_m5/ref.fa -I sci_data/bam_m5/no_m5.bam -O out_nom5.vcf"

[[rules]]
name = "bam_with_malformed_m5_tag"
input = ["sci_data/bam_m5/bad_m5.bam"]
output = ["out_badm5.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/bam_m5/ref.fa -I sci_data/bam_m5/bad_m5.bam -O out_badm5.vcf"

[[rules]]
name = "bam_m5_reference_absent"
input = ["sci_data/bam_m5/mismatch.bam"]
output = ["out_absent.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/absent/ref.fa -I sci_data/bam_m5/mismatch.bam -O out_absent.vcf"

[[rules]]
name = "malformed_matrix"
input = ["sci_data/malformed/matrix.mtx"]
output = ["out.txt"]
shell = "python analyze.py sci_data/malformed/matrix.mtx"

[[rules]]
name = "hdf5_deferred"
input = ["sci_data/counts_int_h5ad/matrix.h5ad"]
output = ["out2.txt"]
shell = "python analyze.py sci_data/counts_int_h5ad/matrix.h5ad"

[[rules]]
name = "star_without_memory"
output = ["aln.bam"]
shell = "STAR --genomeDir sci_data/db_load_bad/star_index --readFilesIn reads.fq"

[[rules]]
name = "star_index_build"
output = ["idx.done"]
shell = "STAR --runMode genomeGenerate --genomeDir sci_data/db_load_bad/star_index"

[rules.resources]
memory = "1M"
"#;
    let config = load_workflow(dir.path(), toml);
    assert!(
        codes(&config).is_empty(),
        "missing .fai, malformed BAM/.mtx, a BAM without M5 tags, a malformed M5 tag, a \
         missing reference, .h5ad (deferred), undeclared memory, and an index-build command \
         are all unknown: {:?}",
        codes(&config)
    );
}

#[test]
fn bam_m5_contig_over_the_cap_is_unknown() {
    // A BAM with a real (mismatching) M5 tag and a readable reference/index
    // pair, but an index row that claims a contig longer than the per-contig
    // hashing cap: the contig is unknown, never a fabricated mismatch.
    let (dir, data) = workspace();
    let refdir = data.join("bam_m5");
    std::fs::write(refdir.join("ref.fa"), ">chr1\nACGT\n").expect("write tiny fasta");
    std::fs::write(
        refdir.join("ref.fa.fai"),
        format!("chr1\t{}\t6\t4\t5\n", MAX_M5_CONTIG_BASES + 1),
    )
    .expect("write over-cap fai");
    let config = load_workflow(
        dir.path(),
        r#"
[workflow]
name = "sci-data-m5-over-cap"
version = "1.0"

[[rules]]
name = "call_variants"
input = ["sci_data/bam_m5/mismatch.bam"]
output = ["out.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/bam_m5/ref.fa -I sci_data/bam_m5/mismatch.bam -O out.vcf"
"#,
    );
    assert!(
        codes(&config).is_empty(),
        "an over-cap reference contig must be unknown: {:?}",
        codes(&config)
    );
}

#[test]
fn bam_m5_considers_at_most_the_contig_cap() {
    // 65 BAM @SQ contigs with a readable reference: the first 64 match and
    // the 65th mismatches. The per-pair cap must stop before the 65th, so the
    // workflow stays silent (a beyond-cap contig is unknown, never a finding).
    let (dir, data) = workspace();
    let capdir = data.join("m5_cap");
    std::fs::create_dir(&capdir).expect("mkdir");
    let correct = "f1f8f4bf413b16ad135722aa4591043e"; // md5("ACGT")
    let mut fasta = String::new();
    let mut fai = String::new();
    let mut header = String::from("@HD\tVN:1.6\tSO:coordinate\n");
    let mut offset = 0usize;
    for index in 0..65 {
        let name = format!("c{index}");
        let contig_header = format!(">{name}\n");
        fasta.push_str(&contig_header);
        offset += contig_header.len();
        fasta.push_str("ACGT\n");
        fai.push_str(&format!("{name}\t4\t{offset}\t4\t5\n"));
        offset += 5;
        // Only the 65th (beyond the cap) contig declares a wrong digest.
        let m5 = if index == 64 {
            "00000000000000000000000000000000"
        } else {
            correct
        };
        header.push_str(&format!("@SQ\tSN:{name}\tLN:4\tM5:{m5}\n"));
    }
    std::fs::write(capdir.join("ref.fa"), &fasta).expect("write fasta");
    std::fs::write(capdir.join("ref.fa.fai"), &fai).expect("write fai");
    let mut bam = Vec::new();
    bam.extend_from_slice(b"BAM\x01");
    bam.extend_from_slice(&(header.len() as i32).to_le_bytes());
    bam.extend_from_slice(header.as_bytes());
    std::fs::write(capdir.join("sample.bam"), &bam).expect("write bam");

    let config = load_workflow(
        dir.path(),
        r#"
[workflow]
name = "sci-data-m5-contig-cap"
version = "1.0"

[[rules]]
name = "call_variants"
input = ["sci_data/m5_cap/sample.bam"]
output = ["out.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/m5_cap/ref.fa -I sci_data/m5_cap/sample.bam -O out.vcf"
"#,
    );
    assert!(
        codes(&config).is_empty(),
        "the 65th @SQ contig is beyond the per-pair cap and must stay unknown: {:?}",
        codes(&config)
    );
}

#[test]
fn placeholder_paths_are_not_resolved_into_guesses() {
    let (dir, _data) = workspace();
    let toml = r#"
[workflow]
name = "sci-data-placeholders"
version = "1.0"

[[rules]]
name = "per_sample"
input = ["sci_data/ref_naming_mismatch/{sample}.bam"]
output = ["out/{sample}.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/ref_naming_mismatch/{sample}.fa -I sci_data/ref_naming_mismatch/{sample}.bam -O out/{sample}.vcf"

[[rules]]
name = "counts"
input = ["{config.counts_dir}/matrix.mtx"]
output = ["out.txt"]
shell = "python analyze.py {config.counts_dir}/matrix.mtx"

[[rules]]
name = "star"
output = ["aln.bam"]
shell = "STAR --genomeDir {config.star_index} --readFilesIn reads.fq"

[rules.resources]
memory = "1M"
"#;
    let config = load_workflow(dir.path(), toml);
    assert!(
        codes(&config).is_empty(),
        "unresolved fan-out placeholders name no concrete file: {:?}",
        codes(&config)
    );
}

#[test]
fn data_findings_never_enter_the_static_contract_feedback_surface() {
    // Issue #1445 L3c: the AI contract-feedback loop only sees
    // `analyze_scientific_constraints`. The data-inspecting advisories are
    // deliberately emitted by a separate function, so even a workflow that
    // triggers all three cannot feed them back as hard generation failures.
    let (dir, _data) = workspace();
    let config = load_workflow(dir.path(), POSITIVE);
    let static_codes: Vec<String> =
        oxo_flow_core::scientific_preflight::analyze_scientific_constraints(&config)
            .into_iter()
            .map(|w| w.code)
            .collect();
    for code in [
        "SCI-REF-NAMING",
        "SCI-BAM-M5",
        "SCI-COUNTS-INT",
        "SCI-DB-LOAD",
    ] {
        assert!(
            !static_codes.contains(&code.to_string()),
            "{code} must not be emitted by the static preflight (AI contract feedback): \
             {static_codes:?}"
        );
    }
}

#[test]
fn statically_gated_off_rules_produce_no_data_findings() {
    // Issue #263, shared with the static preflight: a rule whose `when`
    // evaluates false never runs, so an optional (default-off) rule must not
    // warn about its data forever.
    let (dir, _data) = workspace();
    let gated = r#"
[workflow]
name = "sci-data-gated"
version = "1.0"

[config]
enable = false

[[rules]]
name = "gated_naming"
when = "config.enable"
input = ["sci_data/ref_naming_mismatch/sample.bam"]
output = ["out.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/ref_naming_mismatch/ref.fa -I sci_data/ref_naming_mismatch/sample.bam -O out.vcf"

[[rules]]
name = "gated_m5"
when = "config.enable"
input = ["sci_data/bam_m5/mismatch.bam"]
output = ["out_m5.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/bam_m5/ref.fa -I sci_data/bam_m5/mismatch.bam -O out_m5.vcf"

[[rules]]
name = "gated_counts"
when = "config.enable"
input = ["sci_data/counts_int_bad/matrix.mtx"]
output = ["out.txt"]
shell = "python analyze.py sci_data/counts_int_bad/matrix.mtx"

[[rules]]
name = "gated_star"
when = "config.enable"
output = ["aln.bam"]
shell = "STAR --genomeDir sci_data/db_load_bad/star_index --readFilesIn reads.fq"

[rules.resources]
memory = "1M"
"#;
    let config = load_workflow(dir.path(), gated);
    assert!(
        codes(&config).is_empty(),
        "statically gated-off rules must never produce data findings: {:?}",
        codes(&config)
    );

    let enabled = gated.replace("enable = false", "enable = true");
    let config = load_workflow(dir.path(), &enabled);
    let found: BTreeSet<String> = codes(&config).into_iter().collect();
    for code in [
        "SCI-REF-NAMING",
        "SCI-BAM-M5",
        "SCI-COUNTS-INT",
        "SCI-DB-LOAD",
    ] {
        assert!(
            found.contains(code),
            "the enabled rule must still fire {code}: {found:?}"
        );
    }
}

#[test]
fn wildcard_dependent_when_is_not_treated_as_statically_disabled() {
    // A `when` that reads a wildcard binding cannot be decided before
    // expansion: with an empty wildcard map it reads false, but the P1
    // instance satisfies it and runs. The data checks must therefore
    // evaluate the rule, not skip it.
    let (dir, _data) = workspace();
    let toml = r#"
[workflow]
name = "sci-data-wildcard-when"
version = "1.0"

[[pairs]]
pair_id = "P1"
experiment = "T1"
control = "N1"

[[pairs]]
pair_id = "P2"
experiment = "T2"
control = "N2"

[[rules]]
name = "gated_by_pair"
when = "wildcard.pair_id == 'P1'"
input = ["sci_data/counts_int_bad/matrix.mtx"]
output = ["out/{pair_id}.txt"]
shell = "python analyze.py sci_data/counts_int_bad/matrix.mtx"
"#;
    let config = load_workflow(dir.path(), toml);
    assert!(
        codes(&config).contains(&"SCI-COUNTS-INT".to_string()),
        "a wildcard-dependent gate must not hide a rule that runs: {:?}",
        codes(&config)
    );

    // The P1 instance is the one that survives expansion.
    let mut expanded = config.clone();
    expanded.expand_wildcards().expect("expand pair fan-out");
    assert!(
        expanded.rules.iter().any(|r| r.name.contains("P1")),
        "the P1 instance must run: {:?}",
        expanded.rules.iter().map(|r| &r.name).collect::<Vec<_>>()
    );
}

#[test]
fn echoed_mentions_are_not_evidence() {
    // A path merely echoed (a comment, a log line, an instruction) is not
    // consumed data. All three detectors must stay silent even though real
    // bad fixtures are named.
    let (dir, _data) = workspace();
    let toml = r#"
[workflow]
name = "sci-data-echo"
version = "1.0"

[[rules]]
name = "notes"
output = ["notes.txt"]
shell = "echo 'ref: sci_data/ref_naming_mismatch/ref.fa data: sci_data/ref_naming_mismatch/sample.bam matrix: sci_data/counts_int_bad/matrix.mtx STAR --genomeDir sci_data/db_load_bad/star_index' > notes.txt"

[rules.resources]
memory = "1M"
"#;
    let config = load_workflow(dir.path(), toml);
    assert!(
        codes(&config).is_empty(),
        "echoed/redirected mentions must not become evidence: {:?}",
        codes(&config)
    );
}

#[test]
fn parse_only_configs_have_no_filesystem_anchor() {
    // `WorkflowConfig::parse` has no base_dir; the data checks are unknown
    // rather than relative to the process cwd.
    let config = WorkflowConfig::parse(POSITIVE).expect("parse");
    assert!(config.base_dir().is_none());
    assert!(codes(&config).is_empty());
}

#[cfg(unix)]
#[test]
fn db_walk_never_follows_symlinks_out_of_the_database() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("star_index");
    std::fs::create_dir(&db).expect("mkdir");
    std::fs::write(db.join("genome.bin"), b"tiny").expect("write db");
    let outside = dir.path().join("outside.bin");
    std::fs::write(&outside, vec![0u8; 2 * 1024 * 1024]).expect("write outside");
    std::os::unix::fs::symlink(&outside, db.join("huge.bin")).expect("symlink file");
    std::os::unix::fs::symlink(dir.path(), db.join("outside_dir")).expect("symlink dir");

    let config = load_workflow(
        dir.path(),
        r#"
[workflow]
name = "sci-data-symlink"
version = "1.0"

[[rules]]
name = "star_align"
output = ["aln.bam"]
shell = "STAR --genomeDir star_index --readFilesIn reads.fq"

[rules.resources]
memory = "1M"
"#,
    );
    assert!(
        codes(&config).is_empty(),
        "symlinked files/dirs must not inflate the measured database size"
    );
}

#[test]
fn rule_outputs_are_not_mistaken_for_input_evidence() {
    // A leftover output named like a matrix must not be inspected as input
    // evidence — only declared inputs and shell tokens are evidence.
    let (dir, _data) = workspace();
    let toml = r#"
[workflow]
name = "sci-data-output-exclusion"
version = "1.0"

[[rules]]
name = "produce"
output = ["sci_data/counts_int_bad/matrix.mtx"]
shell = "touch sci_data/counts_int_bad/matrix.mtx"
"#;
    let config = load_workflow(dir.path(), toml);
    assert!(
        codes(&config).is_empty(),
        "declared outputs are not inspected as consumed data: {:?}",
        codes(&config)
    );
}
