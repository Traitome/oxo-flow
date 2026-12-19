//! Issue #1625 regression tests: a per-instance `when` combining
//! `wildcard.<key>` with a runtime `file_exists(flag)` was decided at plan
//! time; on a fresh workdir the flag does not exist yet, so the long variant
//! was silently dropped while the complementary short variant planned and
//! then skipped at runtime after the producer wrote the flag — leaving no
//! output and no diagnostic. The plan-time drop must emit W047 (stderr and
//! `plan_warnings` in JSON), a pre-existing flag must schedule the long
//! variant silently, and ordinary wildcard pruning must stay quiet.

mod common;
use common::oxo_flow_cmd;

use std::fs;
use std::path::Path;
use std::process::Output;

const WORKFLOW: &str = r#"
[workflow]
name = "runtime-flag"
version = "1.0"

[[sample_groups]]
name = "bam_cohort"
samples = ["S1"]
[sample_groups.metadata]
input_type = "bam"

[[sample_groups]]
name = "fastq_cohort"
samples = ["F1"]
[sample_groups.metadata]
input_type = "fastq"

[[rules]]
name = "resolve_long_contig_mode"
input = []
output = ["results/reference/.long_contig.flag"]
shell = "mkdir -p results/reference && touch {output[0]}"

[[rules]]
name = "gatk_long"
depends_on = ["resolve_long_contig_mode"]
input = []
output = ["results/gatk/{sample}.vcf"]
when = "wildcard.input_type == 'bam' && file_exists('results/reference/.long_contig.flag')"
shell = "mkdir -p results/gatk && touch {output[0]}"

[[rules]]
name = "gatk_short"
depends_on = ["resolve_long_contig_mode"]
input = []
output = ["results/gatk/{sample}.vcf"]
when = "wildcard.input_type == 'bam' && !file_exists('results/reference/.long_contig.flag')"
shell = "mkdir -p results/gatk && touch {output[0]}"
"#;

fn write_workflow(dir: &Path) -> &'static str {
    fs::write(dir.join("wf.oxoflow"), WORKFLOW).unwrap();
    "wf.oxoflow"
}

fn run_json(dir: &Path, args: &[&str]) -> (Output, serde_json::Value) {
    let out = oxo_flow_cmd().args(args).current_dir(dir).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!("command {args:?} did not emit JSON ({e})\nstdout:\n{stdout}\nstderr:\n{stderr}")
    });
    (out, value)
}

fn plan_names(doc: &serde_json::Value) -> Vec<&str> {
    doc["plan"]
        .as_array()
        .unwrap_or_else(|| panic!("plan array missing: {doc}"))
        .iter()
        .filter_map(|entry| entry["name"].as_str())
        .collect()
}

#[test]
fn fresh_workdir_dry_run_warns_for_runtime_gated_wildcard_rule() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(dir.path());

    let (out, doc) = run_json(dir.path(), &["dry-run", "--json", wf]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed: {stderr}");

    let names = plan_names(&doc);
    assert!(names.contains(&"resolve_long_contig_mode"), "{names:?}");
    assert!(
        names.contains(&"gatk_short_bam_cohort_S1"),
        "short twin survives plan time: {names:?}"
    );
    assert!(
        !names.contains(&"gatk_long_bam_cohort_S1"),
        "missing flag still drops the long twin at plan time: {names:?}"
    );

    let warnings = doc["plan_warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("plan_warnings array missing: {doc}"));
    assert_eq!(warnings.len(), 1, "{doc}");
    let warning = &warnings[0];
    assert_eq!(warning["code"], "W047");
    assert_eq!(warning["rule"], "gatk_long");
    assert_eq!(warning["wildcard_context"]["input_type"], "bam");
    assert_eq!(
        warning["condition"],
        "wildcard.input_type == 'bam' && file_exists('results/reference/.long_contig.flag')"
    );
    assert_eq!(
        warning["missing_paths"],
        serde_json::json!(["results/reference/.long_contig.flag"])
    );
    assert_eq!(
        warning["produced_by"],
        serde_json::json!(["resolve_long_contig_mode"])
    );
    let message = warning["message"].as_str().unwrap();
    assert!(message.contains("gatk_long"), "{message}");
    assert!(message.contains("wildcard.input_type=\"bam\""), "{message}");
    assert!(
        message.contains("results/reference/.long_contig.flag"),
        "{message}"
    );
    assert!(message.contains("pre-create"), "{message}");

    assert!(stderr.contains("W047"), "{stderr}");
    assert!(stderr.contains("gatk_long"), "{stderr}");
    assert!(
        stderr.contains("results/reference/.long_contig.flag"),
        "{stderr}"
    );
}

#[test]
fn fresh_workdir_run_warns_instead_of_silent_no_output() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(dir.path());

    let (out, doc) = run_json(dir.path(), &["run", "--json", wf]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run must succeed: {stderr}");
    assert_eq!(doc["status"], "completed", "{doc}");

    let warnings = doc["plan_warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("plan_warnings array missing: {doc}"));
    assert_eq!(warnings.len(), 1, "{doc}");
    assert_eq!(warnings[0]["code"], "W047");
    assert_eq!(warnings[0]["rule"], "gatk_long");
    assert!(stderr.contains("W047"), "{stderr}");

    // The producer ran and wrote the flag; the scheduled short twin
    // re-evaluated its baked `!file_exists(flag)` at execution time and
    // skipped, so no GATK output exists — the W047 warning is what makes
    // that state non-silent.
    assert!(
        dir.path()
            .join("results/reference/.long_contig.flag")
            .exists(),
        "producer must write the runtime flag: {stderr}"
    );
    assert!(
        !dir.path().join("results/gatk/S1.vcf").exists(),
        "short twin skips once the flag exists; no silent output expected"
    );
    assert!(
        doc["results"]["skipped"].as_u64().unwrap_or(0) >= 1,
        "short twin must be recorded skipped: {doc}"
    );
}

#[test]
fn preexisting_runtime_flag_schedules_long_twin_without_warning() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(dir.path());
    let flag = dir.path().join("results/reference/.long_contig.flag");
    fs::create_dir_all(flag.parent().unwrap()).unwrap();
    fs::write(&flag, b"").unwrap();

    let (out, doc) = run_json(dir.path(), &["dry-run", "--json", wf]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed: {stderr}");
    let names = plan_names(&doc);
    assert!(names.contains(&"gatk_long_bam_cohort_S1"), "{names:?}");
    assert!(
        !names.contains(&"gatk_short_bam_cohort_S1"),
        "present flag closes the short twin at plan time: {names:?}"
    );
    assert!(
        doc.get("plan_warnings").is_none(),
        "pre-existing flag is an ordinary plan-time decision: {doc}"
    );
    assert!(!stderr.contains("W047"), "{stderr}");

    let (out, doc) = run_json(dir.path(), &["run", "--json", wf]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run must succeed: {stderr}");
    assert_eq!(doc["status"], "completed", "{doc}");
    assert!(
        dir.path().join("results/gatk/S1.vcf").exists(),
        "long twin must produce the output: {stderr}"
    );
    assert!(
        doc.get("plan_warnings").is_none(),
        "pre-existing flag run carries no plan warnings: {doc}"
    );
    assert!(!stderr.contains("W047"), "{stderr}");
}

#[test]
fn ordinary_plan_time_wildcard_pruning_stays_silent() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "ordinary-prune"
version = "1.0"

[[sample_groups]]
name = "cohort"
samples = ["S1"]
[sample_groups.metadata]
input_type = "bam"

[[rules]]
name = "base"
input = []
output = ["out/base.txt"]
shell = "mkdir -p out && touch {output[0]}"

[[rules]]
name = "only_srr"
input = ["raw/{sample}.fq"]
output = ["out/{sample}.fq"]
when = "wildcard.input_type == 'srr'"
shell = "touch {output[0]}"

[[rules]]
name = "srr_with_flag"
input = ["raw/{sample}.fq"]
output = ["flag/{sample}.fq"]
when = "wildcard.input_type == 'srr' && file_exists('missing.flag')"
shell = "touch {output[0]}"
"#,
    )
    .unwrap();

    let (out, doc) = run_json(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed: {stderr}");
    let names = plan_names(&doc);
    assert_eq!(names, vec!["base"], "{doc}");
    assert!(
        doc.get("plan_warnings").is_none(),
        "ordinary wildcard pruning must not warn: {doc}"
    );
    assert!(!stderr.contains("W047"), "{stderr}");
}
