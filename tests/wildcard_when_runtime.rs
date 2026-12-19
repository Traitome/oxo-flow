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

#[test]
fn runtime_output_pattern_consumer_warns_in_run_json_with_runtime_phase() {
    // Issue #1625 review: a runtime-instantiated `output_pattern` consumer
    // whose per-instance `when` drops an instance records W047 mid-run; the
    // terminal `run --json` document must carry it and the wording must name
    // the runtime phase, not claim plan time. A plan-only command cannot
    // know the runtime domain and must stay silent.
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "runtime-pattern-when"
version = "1.0"

[[rules]]
name = "split"
input = []
output_pattern = "results/chunks/{part}.txt"
shell = "mkdir -p results/chunks && echo one > results/chunks/1.txt && echo two > results/chunks/2.txt"

[[rules]]
name = "collect"
input = ["results/chunks/{part}.txt"]
output = ["out/{part}.txt"]
when = "wildcard.part == '2' || file_exists('runtime/ready.flag')"
shell = "mkdir -p out && cp {input[0]} {output[0]}"
"#,
    )
    .unwrap();

    // Dry run: the consumer is deferred until the producer runs, so no
    // runtime-domain warning can exist yet.
    let (out, doc) = run_json(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed: {stderr}");
    assert!(
        doc.get("plan_warnings").is_none(),
        "deferred consumer cannot warn before instantiation: {doc}"
    );
    assert!(!stderr.contains("W047"), "{stderr}");

    // Run: the producer succeeds, the consumer is instantiated per part,
    // and part '1' is dropped by its runtime phase's file_exists gate.
    let (out, doc) = run_json(dir.path(), &["run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run must succeed: {stderr}");
    assert_eq!(doc["status"], "completed", "{doc}");

    let warnings = doc["plan_warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("runtime plan_warnings missing from run --json: {doc}"));
    assert_eq!(warnings.len(), 1, "{doc}");
    let warning = &warnings[0];
    assert_eq!(warning["code"], "W047");
    assert_eq!(warning["rule"], "collect");
    assert_eq!(warning["wildcard_context"]["part"], "1");
    assert_eq!(
        warning["missing_paths"],
        serde_json::json!(["runtime/ready.flag"])
    );
    let message = warning["message"].as_str().unwrap();
    assert!(
        message.contains("during runtime output_pattern instantiation"),
        "runtime phase must be named: {message}"
    );
    assert!(
        !message.contains("at plan time"),
        "mid-run warning must not claim plan time: {message}"
    );
    assert!(
        message.contains("when the consumer is instantiated"),
        "runtime remediation must be phase-appropriate: {message}"
    );
    assert!(stderr.contains("W047"), "{stderr}");
    assert!(
        stderr.contains("during runtime output_pattern instantiation"),
        "{stderr}"
    );

    // Part 2 is admitted by its wildcard term (no warning); part 1 is the
    // runtime-gated drop only.
    assert!(dir.path().join("out/2.txt").exists(), "part 2 must run");
    assert!(
        !dir.path().join("out/1.txt").exists(),
        "part 1 instance was dropped by its runtime gate"
    );
    assert_eq!(doc["results"]["succeeded"], 2, "{doc}");
}

#[test]
fn template_pending_does_not_overmatch_uninstantiated_name_in_dry_run() {
    // Issue #1625 review: producer `out/{sample}.txt` with only S1 must not
    // make `out/summary.txt` pending. The rule-level when reads the stale
    // summary (2 lines, not > 100) and must be skipped by when, silently.
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("out")).unwrap();
    fs::write(dir.path().join("out/summary.txt"), "a\nb\n").unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "template-overmatch"
version = "1.0"

[[sample_groups]]
name = "cohort"
samples = ["S1"]

[[rules]]
name = "producer"
input = []
output = ["out/{sample}.txt"]
shell = "mkdir -p out && echo x > {output[0]}"

[[rules]]
name = "summary_check"
input = []
output = ["checked.txt"]
when = "wc_lines('out/summary.txt') > 100"
shell = "touch {output[0]}"
"#,
    )
    .unwrap();

    let (out, doc) = run_json(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed: {stderr}");
    assert!(
        doc.get("plan_warnings").is_none(),
        "non-instantiated name must not produce W047: {doc}"
    );
    assert!(!stderr.contains("W047"), "{stderr}");
    let check = doc["plan"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "summary_check")
        .unwrap_or_else(|| panic!("summary_check missing from plan: {doc}"));
    assert_eq!(check["status"], "skip", "{doc}");
    assert_eq!(check["reason"], "when condition false", "{doc}");
}

#[test]
fn negated_stale_pending_reader_warns_with_pending_wording_in_dry_run() {
    // Issue #1625 review: a stale pending output read under `!` must W047
    // with pending-output (non-pre-create) wording.
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("counts.txt"), "x\n".repeat(150)).unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "negated-stale"
version = "1.0"

[[sample_groups]]
name = "cohort"
samples = ["S1"]
[sample_groups.metadata]
input_type = "bam"

[[rules]]
name = "producer"
input = []
output = ["counts.txt"]
shell = "echo stale > {output[0]}"

[[rules]]
name = "negated_reader"
input = ["raw/{sample}.fq"]
output = ["gated/{sample}.txt"]
when = "wildcard.input_type == 'bam' && !(wc_lines('counts.txt') > 100)"
shell = "touch {output[0]}"
"#,
    )
    .unwrap();

    let (out, doc) = run_json(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed: {stderr}");
    let warnings = doc["plan_warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("expected W047 for negated stale reader: {doc}"));
    assert_eq!(warnings.len(), 1, "{doc}");
    let warning = &warnings[0];
    assert_eq!(warning["rule"], "negated_reader");
    assert_eq!(warning["missing_paths"], serde_json::json!(["counts.txt"]));
    assert_eq!(warning["produced_by"], serde_json::json!(["producer"]));
    let message = warning["message"].as_str().unwrap();
    assert!(message.contains("pending output path(s)"), "{message}");
    assert!(
        !message.contains("pre-create") && !message.contains("touch"),
        "{message}"
    );
    let suggestion = warning["suggestion"].as_str().unwrap();
    assert!(
        suggestion.contains("placeholder files for pending output"),
        "{suggestion}"
    );
    assert!(
        !suggestion.contains("pre-create") && !suggestion.contains("touch"),
        "{suggestion}"
    );
    assert!(stderr.contains("W047"), "{stderr}");
    assert!(stderr.contains("pending output path(s)"), "{stderr}");
}
