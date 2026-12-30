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

/// Status of `name` in the checkpoint preview plan (`--json`), if present.
fn checkpoint_status(doc: &serde_json::Value, name: &str) -> Option<String> {
    doc["checkpoint_preview"]["plan"]
        .as_array()?
        .iter()
        .find(|entry| entry["name"] == name)?
        .get("status")?
        .as_str()
        .map(str::to_string)
}

/// Issue #1669: scatter instances resolve `wildcard.<scatter_var>` in
/// `when` against their own instance bindings on every surface. Scatter
/// expansion does not bake `when` (unlike pair/group/values), so the
/// preview/scheduler gate must merge the instance scope exactly like the
/// executor — otherwise both instances look when-false in preview while the
/// executor runs the matching one, and `when_gated_off` suppresses its
/// input-manifest snapshot.
#[test]
fn scatter_wildcard_when_parity_manifest_and_validate() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("in_chr1.txt"), "chr1-data").unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "scatter-when-parity"
version = "1.0.0"

[[rules]]
name = "sc"
input = ["in_{chr}.txt"]
output = ["out/{chr}.txt"]
scatter = { variable = "chr", values = ["chr1", "chr2"] }
when = "wildcard.chr == 'chr1'"
shell = "mkdir -p out; cp in_{chr}.txt out/{chr}.txt"
"#,
    )
    .unwrap();

    // validate: the when-false chr2 instance's absent input must not be
    // reported as a missing source (the when gate is resolved per instance).
    let (out, validate) = run_json(dir.path(), &["validate", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "validate must succeed: {stderr}");
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!([]),
        "chr2 is when-false; its missing input must not gate: {validate}"
    );

    // dry-run: chr1 is planned to run, chr2 is skipped by its own gate.
    let (out, dry) = run_json(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed: {stderr}");
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(
        checkpoint_status(&dry, "sc_chr1").as_deref(),
        Some("run-never-completed"),
        "matching scatter instance must be planned to run: {dry}"
    );
    assert_eq!(
        checkpoint_status(&dry, "sc_chr2").as_deref(),
        Some("skip-when-condition"),
        "non-matching scatter instance must be planned skipped: {dry}"
    );

    // run: only chr1 executes, records its input manifest and when verdict.
    let (out, run) = run_json(dir.path(), &["run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run must succeed: {stderr}");
    assert_eq!(run["status"], "completed", "{run}");
    assert_eq!(run["results"]["succeeded"], 1, "{run}");
    assert_eq!(run["results"]["skipped"], 1, "{run}");
    assert_eq!(run["results"]["failed"], 0, "{run}");
    assert_eq!(run["results"]["blocked"], 0, "{run}");
    assert_eq!(
        fs::read_to_string(dir.path().join("out/chr1.txt")).unwrap(),
        "chr1-data"
    );
    assert!(!dir.path().join("out/chr2.txt").exists());

    let checkpoint: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join(".oxo-flow/checkpoint.json")).unwrap())
            .unwrap();
    assert_eq!(
        checkpoint["when_verdicts"]["sc_chr1"],
        serde_json::json!(true),
        "executor must record the true verdict for sc_chr1: {checkpoint}"
    );
    assert_eq!(
        checkpoint["when_verdicts"]["sc_chr2"],
        serde_json::json!(false),
        "executor must record the false verdict for sc_chr2: {checkpoint}"
    );
    let paths: Vec<&str> = checkpoint["input_manifests"]["sc_chr1"]
        .as_array()
        .unwrap_or_else(|| panic!("sc_chr1 must record its input manifest: {checkpoint}"))
        .iter()
        .filter_map(|entry| entry["path"].as_str())
        .collect();
    assert_eq!(
        paths,
        vec!["in_chr1.txt"],
        "scheduler must not suppress the manifest for an executed scatter instance: {checkpoint}"
    );
    assert!(
        checkpoint["input_manifests"].get("sc_chr2").is_none(),
        "skipped scatter instance must not record a manifest: {checkpoint}"
    );
}

/// Issue #1669 S2: a scatter instance whose `wildcard.<scatter_var>`
/// condition matches must be treated as active for the blocked-optional
/// dependency gate (preview blocked/non-runnable and run does not execute
/// it while the optional input is missing), while the non-matching sibling
/// skips by its own `when`. Once the optional input appears, the active
/// instance runs and the sibling stays skipped.
#[test]
fn scatter_wildcard_when_optional_skip_blocks_active_instance() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "scatter-when-optional"
version = "1.0.0"

[[rules]]
name = "opt"
optional = true
input = ["missing.txt"]
output = ["opt.txt"]
shell = "cp missing.txt opt.txt"

[[rules]]
name = "sc"
input = ["opt.txt"]
output = ["out/{chr}.txt"]
scatter = { variable = "chr", values = ["chr1", "chr2"] }
when = "wildcard.chr != 'chr2'"
shell = "mkdir -p out; cp opt.txt out/{chr}.txt"
"#,
    )
    .unwrap();

    // validate: opt is optional-skipped; the active scatter instance has a
    // declared producer for its input, so no missing-source error.
    let (out, validate) = run_json(dir.path(), &["validate", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "validate must succeed: {stderr}");
    assert_eq!(
        validate["optional_skipped"],
        serde_json::json!([{"rule": "opt", "missing": ["missing.txt"]}]),
        "{validate}"
    );
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!([]),
        "{validate}"
    );

    // dry-run: sc_chr1 is blocked by skipped opt (required), sc_chr2 skips
    // by its own when condition; the plan is not runnable.
    let (out, dry) = run_json(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "dry-run must refuse the blocked plan: {dry}\n{stderr}"
    );
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    let blocked = dry["blocked"].as_array().expect("blocked array");
    assert_eq!(blocked.len(), 1, "{dry}");
    assert_eq!(blocked[0]["rule"], "sc_chr1", "{dry}");
    assert_eq!(blocked[0]["optional_upstream"], "opt", "{dry}");
    assert_eq!(
        checkpoint_status(&dry, "opt").as_deref(),
        Some("skip-optional-inputs"),
        "{dry}"
    );
    assert_eq!(
        checkpoint_status(&dry, "sc_chr1").as_deref(),
        Some("skip-blocked-optional-dependency"),
        "active scatter instance must be blocked, not when-skipped: {dry}"
    );
    assert_eq!(
        checkpoint_status(&dry, "sc_chr2").as_deref(),
        Some("skip-when-condition"),
        "{dry}"
    );

    // run: sc_chr1 must not execute while opt.txt is missing.
    let (out, run) = run_json(dir.path(), &["run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "run must fail the blocked required instance: {run}\n{stderr}"
    );
    assert_eq!(run["status"], "failed", "{run}");
    assert_eq!(run["results"]["failed"], 1, "{run}");
    assert_eq!(run["results"]["blocked"], 1, "{run}");
    assert_eq!(run["results"]["skipped"], 2, "{run}");
    assert!(
        !dir.path().join("out/chr1.txt").exists(),
        "blocked active scatter instance must not run its shell"
    );
    assert!(!dir.path().join("out/chr2.txt").exists());

    // Once the optional input exists, opt + the active instance run and the
    // when-false sibling stays skipped.
    fs::write(dir.path().join("missing.txt"), "optional-data").unwrap();
    let (out, rerun) = run_json(dir.path(), &["run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "rerun must complete: {stderr}");
    assert_eq!(rerun["status"], "completed", "{rerun}");
    assert_eq!(rerun["results"]["succeeded"], 2, "{rerun}");
    assert_eq!(rerun["results"]["skipped"], 1, "{rerun}");
    assert_eq!(rerun["results"]["failed"], 0, "{rerun}");
    assert_eq!(rerun["results"]["blocked"], 0, "{rerun}");
    assert_eq!(
        fs::read_to_string(dir.path().join("out/chr1.txt")).unwrap(),
        "optional-data"
    );
    assert!(!dir.path().join("out/chr2.txt").exists());

    let checkpoint: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join(".oxo-flow/checkpoint.json")).unwrap())
            .unwrap();
    assert_eq!(
        checkpoint["when_verdicts"]["sc_chr1"],
        serde_json::json!(true),
        "{checkpoint}"
    );
    assert_eq!(
        checkpoint["when_verdicts"]["sc_chr2"],
        serde_json::json!(false),
        "{checkpoint}"
    );
    assert!(
        checkpoint["input_manifests"].get("sc_chr1").is_some(),
        "executed active instance must record its manifest: {checkpoint}"
    );
    assert!(
        checkpoint["input_manifests"].get("sc_chr2").is_none(),
        "when-false sibling must not record a manifest: {checkpoint}"
    );
}

/// Issue #1669 review: plan-time runtime-reader `when` paths resolve against
/// the run workdir (`-d`), not the process cwd. The workflow directory (the
/// command's cwd) holds an empty count file while the selected workdir holds
/// three lines, so a cwd-resolved plan would skip the rule, while the
/// executor runs it and must record its input manifest.
#[test]
fn runtime_reader_when_resolves_against_run_workdir_not_process_cwd() {
    let wf_dir = tempfile::tempdir().unwrap();
    let wd = tempfile::tempdir().unwrap();
    fs::write(
        wf_dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "workdir-reader"
version = "1.0.0"

[[sample_groups]]
name = "grp"
samples = ["S1"]

[[rules]]
name = "chk"
input = ["data/{sample}.txt"]
output = ["out/{sample}.txt"]
when = "wc_lines('counts/{sample}.txt') > 0"
shell = "mkdir -p out && cp {input[0]} {output[0]}"
"#,
    )
    .unwrap();
    // Process-cwd (workflow dir) decoy: zero lines closes the gate.
    fs::create_dir_all(wf_dir.path().join("counts")).unwrap();
    fs::write(wf_dir.path().join("counts/S1.txt"), b"").unwrap();
    fs::create_dir_all(wf_dir.path().join("data")).unwrap();
    fs::write(wf_dir.path().join("data/S1.txt"), "cwd-decoy").unwrap();
    // Run workdir: three lines opens the gate; input lives here too.
    fs::create_dir_all(wd.path().join("counts")).unwrap();
    fs::write(wd.path().join("counts/S1.txt"), "a\nb\nc\n").unwrap();
    fs::create_dir_all(wd.path().join("data")).unwrap();
    fs::write(wd.path().join("data/S1.txt"), "workdir-data").unwrap();
    let wd_arg = wd.path().to_string_lossy().into_owned();

    let (out, dry) = run_json(
        wf_dir.path(),
        &["dry-run", "--json", "wf.oxoflow", "-d", &wd_arg],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed: {stderr}");
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(
        checkpoint_status(&dry, "chk_grp_S1").as_deref(),
        Some("run-never-completed"),
        "plan-time runtime reader must read counts under -d, not process cwd: {dry}"
    );

    let (out, run) = run_json(
        wf_dir.path(),
        &["run", "--json", "wf.oxoflow", "-d", &wd_arg],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run must succeed: {stderr}");
    assert_eq!(run["status"], "completed", "{run}");
    assert_eq!(run["results"]["succeeded"], 1, "{run}");
    assert_eq!(run["results"]["skipped"], 0, "{run}");
    assert_eq!(
        fs::read_to_string(wd.path().join("out/S1.txt")).unwrap(),
        "workdir-data"
    );
    let checkpoint: serde_json::Value =
        serde_json::from_slice(&fs::read(wd.path().join(".oxo-flow/checkpoint.json")).unwrap())
            .unwrap();
    assert_eq!(
        checkpoint["when_verdicts"]["chk_grp_S1"],
        serde_json::json!(true),
        "{checkpoint}"
    );
    let paths: Vec<&str> = checkpoint["input_manifests"]["chk_grp_S1"]
        .as_array()
        .unwrap_or_else(|| panic!("executed rule must record its manifest: {checkpoint}"))
        .iter()
        .filter_map(|entry| entry["path"].as_str())
        .collect();
    assert_eq!(paths, vec!["data/S1.txt"], "{checkpoint}");

    // Missing in the run workdir: the decoy in process cwd must NOT decide;
    // the plan-time verdict defers (rule stays planned) and never reads cwd.
    let empty_wd = tempfile::tempdir().unwrap();
    fs::create_dir_all(empty_wd.path().join("data")).unwrap();
    fs::write(empty_wd.path().join("data/S1.txt"), "x").unwrap();
    let empty_arg = empty_wd.path().to_string_lossy().into_owned();
    let (out, dry_missing) = run_json(
        wf_dir.path(),
        &["dry-run", "--json", "wf.oxoflow", "-d", &empty_arg],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed: {stderr}");
    assert_eq!(
        checkpoint_status(&dry_missing, "chk_grp_S1").as_deref(),
        Some("run-never-completed"),
        "missing workdir file must defer, not read the process-cwd decoy: {dry_missing}"
    );
}

/// Issue #1669 review: a literal (non-placeholder) runtime-reader path also
/// resolves against the run workdir at plan time, not the process cwd.
#[test]
fn literal_runtime_reader_when_resolves_against_run_workdir() {
    let wf_dir = tempfile::tempdir().unwrap();
    let wd = tempfile::tempdir().unwrap();
    fs::write(
        wf_dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "literal-reader"
version = "1.0.0"

[[rules]]
name = "lit"
input = ["data.txt"]
output = ["out.txt"]
when = "wc_lines('counts.txt') > 0"
shell = "cp data.txt out.txt"
"#,
    )
    .unwrap();
    fs::write(wf_dir.path().join("counts.txt"), b"").unwrap();
    fs::write(wf_dir.path().join("data.txt"), "cwd-decoy").unwrap();
    fs::write(wd.path().join("counts.txt"), "a\nb\nc\n").unwrap();
    fs::write(wd.path().join("data.txt"), "workdir-data").unwrap();
    let wd_arg = wd.path().to_string_lossy().into_owned();

    let (out, dry) = run_json(
        wf_dir.path(),
        &["dry-run", "--json", "wf.oxoflow", "-d", &wd_arg],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed: {stderr}");
    assert_eq!(
        checkpoint_status(&dry, "lit").as_deref(),
        Some("run-never-completed"),
        "literal runtime path must use -d workdir: {dry}"
    );

    let (out, run) = run_json(
        wf_dir.path(),
        &["run", "--json", "wf.oxoflow", "-d", &wd_arg],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run must succeed: {stderr}");
    assert_eq!(run["status"], "completed", "{run}");
    assert_eq!(run["results"]["succeeded"], 1, "{run}");
    assert_eq!(run["results"]["skipped"], 0, "{run}");
    assert_eq!(
        fs::read_to_string(wd.path().join("out.txt")).unwrap(),
        "workdir-data"
    );
    let checkpoint: serde_json::Value =
        serde_json::from_slice(&fs::read(wd.path().join(".oxo-flow/checkpoint.json")).unwrap())
            .unwrap();
    assert!(
        checkpoint["input_manifests"].get("lit").is_some(),
        "executed literal rule must record its manifest: {checkpoint}"
    );
}

/// Issue #1669 review (NICE): pair/group/value fan-out filtering defers a
/// rule's own scatter variable instead of pruning every pre-scatter combo
/// with an unbound `wildcard.<scatter_var>` predicate.
#[test]
fn sample_group_plus_scatter_wildcard_when_keeps_matching_instances() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("in.txt"), "data").unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "group-scatter-when"
version = "1.0.0"

[[sample_groups]]
name = "grp"
samples = ["S1"]

[[rules]]
name = "sc"
input = ["in.txt"]
output = ["out/{sample}_{chr}.txt"]
scatter = { variable = "chr", values = ["chr1", "chr2"] }
when = "wildcard.chr == 'chr1'"
shell = "mkdir -p out && cp in.txt out/{sample}_{chr}.txt"
"#,
    )
    .unwrap();

    let (out, validate) = run_json(dir.path(), &["validate", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "validate must succeed: {stderr}");
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!([]),
        "{validate}"
    );

    let (out, dry) = run_json(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed: {stderr}");
    assert_eq!(
        checkpoint_status(&dry, "sc_grp_S1_chr1").as_deref(),
        Some("run-never-completed"),
        "scatter instance matching the gate must survive pre-scatter filtering: {dry}"
    );
    assert_eq!(
        checkpoint_status(&dry, "sc_grp_S1_chr2").as_deref(),
        Some("skip-when-condition"),
        "non-matching scatter instance must be skipped, not dropped: {dry}"
    );

    let (out, run) = run_json(dir.path(), &["run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run must succeed: {stderr}");
    assert_eq!(run["status"], "completed", "{run}");
    assert_eq!(run["results"]["succeeded"], 1, "{run}");
    assert_eq!(run["results"]["skipped"], 1, "{run}");
    assert_eq!(
        fs::read_to_string(dir.path().join("out/S1_chr1.txt")).unwrap(),
        "data"
    );
    assert!(!dir.path().join("out/S1_chr2.txt").exists());
    let checkpoint: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join(".oxo-flow/checkpoint.json")).unwrap())
            .unwrap();
    assert_eq!(
        checkpoint["when_verdicts"]["sc_grp_S1_chr1"],
        serde_json::json!(true),
        "{checkpoint}"
    );
    assert_eq!(
        checkpoint["when_verdicts"]["sc_grp_S1_chr2"],
        serde_json::json!(false),
        "{checkpoint}"
    );
    assert!(
        checkpoint["input_manifests"]
            .get("sc_grp_S1_chr1")
            .is_some(),
        "{checkpoint}"
    );
}

/// Issue #1669 third review: `run --samples ready -d <wd>` previously expanded
/// the readiness scratch clone with `when_workdir = None` (falling back to the
/// workflow dir / cwd) while dry-run resolved against `-d`. With differing
/// count files the two surfaces selected different samples and `run` failed on
/// a missing source. Both must select S2 and agree; when S2's gate is open in
/// the workdir, both plan and execute it.
#[test]
fn samples_ready_on_run_resolves_when_reader_against_workdir_not_cwd() {
    let wf_dir = tempfile::tempdir().unwrap();
    fs::write(
        wf_dir.path().join("wf.oxoflow"),
        r#"[workflow]
name = "samples-ready-wd"
version = "1.0.0"

[[sample_groups]]
name = "grp"
samples = ["S1", "S2"]
[sample_groups.metadata]
input_type = "bam"

[[rules]]
name = "chk"
input = ["data/{sample}.txt"]
output = ["out/{sample}.txt"]
when = "wildcard.input_type == 'bam' && wc_lines('counts/{sample}.txt') > 0"
shell = "mkdir -p out && cp {input[0]} {output[0]}"
"#,
    )
    .unwrap();
    // Process-cwd (workflow dir) decoys: both counts are empty, which would
    // make every chk instance when-false during readiness expansion.
    fs::create_dir_all(wf_dir.path().join("counts")).unwrap();
    fs::write(wf_dir.path().join("counts/S1.txt"), b"").unwrap();
    fs::write(wf_dir.path().join("counts/S2.txt"), b"").unwrap();

    // Reviewer repro: under -d, S1's gate is open but its input is missing
    // (waiting); S2 has its input but an empty count (when-false → ready).
    let wd = tempfile::tempdir().unwrap();
    fs::create_dir_all(wd.path().join("counts")).unwrap();
    fs::write(wd.path().join("counts/S1.txt"), "a\nb\nc\n").unwrap();
    fs::write(wd.path().join("counts/S2.txt"), b"").unwrap();
    fs::create_dir_all(wd.path().join("data")).unwrap();
    fs::write(wd.path().join("data/S2.txt"), "workdir-data").unwrap();
    let wd_arg = wd.path().to_string_lossy().into_owned();

    let (out, dry) = run_json(
        wf_dir.path(),
        &[
            "dry-run",
            "--json",
            "--samples",
            "ready",
            "-d",
            &wd_arg,
            "wf.oxoflow",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run ready must succeed: {stderr}");
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert!(plan_names(&dry).is_empty(), "plan must be empty: {dry}");
    assert_eq!(
        dry["samples"]["ready_names"],
        serde_json::json!(["S2"]),
        "ready resolution must read counts under -d, not process cwd: {dry}"
    );

    let (out, run) = run_json(
        wf_dir.path(),
        &[
            "run",
            "--json",
            "--samples",
            "ready",
            "-d",
            &wd_arg,
            "wf.oxoflow",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run ready must succeed: {stderr}");
    assert_eq!(run["status"], "completed", "{run}");
    assert_eq!(run["results"]["succeeded"], 0, "{run}");
    assert_eq!(run["results"]["failed"], 0, "{run}");
    assert!(
        !stderr.contains("missing required source"),
        "run must not select S1 from the cwd decoy: {stderr}"
    );

    // With S2's gate also open under -d, dry-run plans the same surviving
    // sample that run executes, and the output comes from the workdir.
    let wd_open = tempfile::tempdir().unwrap();
    fs::create_dir_all(wd_open.path().join("counts")).unwrap();
    fs::write(wd_open.path().join("counts/S1.txt"), "a\nb\nc\n").unwrap();
    fs::write(wd_open.path().join("counts/S2.txt"), "a\nb\nc\n").unwrap();
    fs::create_dir_all(wd_open.path().join("data")).unwrap();
    fs::write(wd_open.path().join("data/S2.txt"), "workdir-data").unwrap();
    let open_arg = wd_open.path().to_string_lossy().into_owned();

    let (out, dry_open) = run_json(
        wf_dir.path(),
        &[
            "dry-run",
            "--json",
            "--samples",
            "ready",
            "-d",
            &open_arg,
            "wf.oxoflow",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run ready must succeed: {stderr}");
    assert_eq!(plan_names(&dry_open), vec!["chk_grp_S2"], "{dry_open}");

    let (out, run_open) = run_json(
        wf_dir.path(),
        &[
            "run",
            "--json",
            "--samples",
            "ready",
            "-d",
            &open_arg,
            "wf.oxoflow",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run ready must succeed: {stderr}");
    assert_eq!(run_open["status"], "completed", "{run_open}");
    assert_eq!(run_open["results"]["succeeded"], 1, "{run_open}");
    assert_eq!(
        fs::read_to_string(wd_open.path().join("out/S2.txt")).unwrap(),
        "workdir-data"
    );
    assert!(!wd_open.path().join("out/S1.txt").exists());
}

/// Issue #1669 third review: a malformed `regex_extract` inside a
/// wildcard-scoped `when` must fail fast with the authoring diagnostic instead
/// of being silently pruned during expansion now that plan-time evaluation has
/// a workdir.
#[test]
fn malformed_regex_extract_in_wildcard_when_fails_fast() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"[workflow]
name = "malformed-regex"
version = "1.0.0"

[[sample_groups]]
name = "grp"
samples = ["S1"]
[sample_groups.metadata]
input_type = "bam"

[[rules]]
name = "chk"
input = []
output = ["out/{sample}.txt"]
when = "wildcard.input_type == 'bam' && regex_extract('f.txt', '([', 1) > 0"
shell = "mkdir -p out && echo ok > {output[0]}"
"#,
    )
    .unwrap();

    for args in [
        &["dry-run", "--json", "wf.oxoflow"][..],
        &["run", "--json", "wf.oxoflow"][..],
    ] {
        let out = oxo_flow_cmd()
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "{args:?} must fail fast on a malformed regex_extract, stderr: {stderr}"
        );
        assert!(
            stderr.contains("malformed regex_extract call"),
            "{args:?} must report the malformed call: {stderr}"
        );
        assert!(
            stderr.contains("pattern does not compile"),
            "{args:?} must identify the uncompilable pattern: {stderr}"
        );
        assert!(
            stderr.contains("workflow has invalid when conditions — fix before running"),
            "{args:?} must use the invalid-when gate header: {stderr}"
        );
        assert!(
            !stderr.contains("undefined config variables"),
            "{args:?} must not mislabel W030 as an undefined config variable: {stderr}"
        );
    }
    assert!(
        !dir.path().join("out/S1.txt").exists(),
        "malformed gate must never execute the rule"
    );
}

/// Issue #1717 follow-up: W029 is a lint-only warning. The evaluator decides
/// a non-numeric `len(config.x)` comparison false and prunes the rule at
/// plan time — `dry-run`/`run` succeed (no longer abort under a misleading
/// "undefined config variables" header), and `lint` explains the fix.
#[test]
fn w029_non_numeric_len_comparison_is_lint_only_and_prunes_rule() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"[workflow]
name = "w029-lint-only"
version = "1.0.0"

[config]
sets = ["a"]

[[rules]]
name = "never"
input = []
output = ["out/never.txt"]
when = "len(config.sets) > 'few'"
shell = "mkdir -p out && echo never > {output[0]}"

[[rules]]
name = "always"
input = []
output = ["out/always.txt"]
shell = "mkdir -p out && echo always > {output[0]}"
"#,
    )
    .unwrap();

    // dry-run succeeds; `never` stays in the plan as a skipped rule (pruned
    // from execution, not from the report).
    let (out, doc) = run_json(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "W029 is lint-only; dry-run must not abort: {stderr}"
    );
    assert_eq!(plan_names(&doc), vec!["always", "never"], "{doc}");
    let never = doc["plan"]
        .as_array()
        .unwrap_or_else(|| panic!("plan array missing: {doc}"))
        .iter()
        .find(|entry| entry["name"] == "never")
        .unwrap_or_else(|| panic!("`never` missing from plan: {doc}"));
    assert_eq!(never["status"], "skip", "{doc}");
    assert!(
        never["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("when condition false"),
        "{doc}"
    );
    assert_eq!(doc["summary"]["will_skip"], 1, "{doc}");
    assert_eq!(doc["summary"]["would_execute"], 1, "{doc}");

    // run executes only `always`; `never` is pruned by the false gate.
    let (out, doc) = run_json(dir.path(), &["run", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run must succeed: {stderr}");
    assert_eq!(doc["status"], "completed", "{doc}");
    assert!(dir.path().join("out/always.txt").exists());
    assert!(!dir.path().join("out/never.txt").exists());

    // lint reports W029 with the actionable suggestion and no stale
    // "whole number" hint; a warning alone leaves the exit code 0.
    let (out, doc) = run_json(dir.path(), &["lint", "--json", "wf.oxoflow"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "lint warnings must not fail: {stderr}"
    );
    let w029: Vec<&serde_json::Value> = doc["diagnostics"]
        .as_array()
        .unwrap_or_else(|| panic!("diagnostics array missing: {doc}"))
        .iter()
        .filter(|d| d["code"] == "W029")
        .collect();
    assert_eq!(w029.len(), 1, "{doc}");
    let message = w029[0]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("len(config.sets) comparison against 'few'"),
        "{message}"
    );
    let suggestion = w029[0]["suggestion"].as_str().unwrap_or_default();
    assert!(suggestion.contains("whole or decimal"), "{suggestion}");
    assert!(!suggestion.contains("whole number"), "{suggestion}");
}

/// Issue #1717 follow-up: E018 (bare identifier) and W030 (malformed
/// regex_extract) fail `dry-run`/`run` under the invalid-when header — never
/// the undefined-config-variable header — while E005 keeps its own header.
#[test]
fn invalid_when_gate_header_distinguishes_e018_and_w030_from_e005() {
    let write = |when: &str| {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("wf.oxoflow"),
            format!(
                r#"[workflow]
name = "gate"
version = "1.0.0"

[config]
sets = ["a"]

[[rules]]
name = "r"
input = []
output = ["out.txt"]
when = "{when}"
shell = "echo ok > {{output[0]}}"
"#
            ),
        )
        .unwrap();
        dir
    };

    // E018: bare identifier.
    let dir = write("params_mode == 1");
    for args in [
        &["dry-run", "--json", "wf.oxoflow"][..],
        &["run", "--json", "wf.oxoflow"][..],
    ] {
        let out = oxo_flow_cmd()
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?} must fail: {stderr}");
        assert!(
            stderr.contains("workflow has invalid when conditions — fix before running"),
            "{args:?} must use the invalid-when header: {stderr}"
        );
        assert!(
            !stderr.contains("undefined config variables"),
            "{args:?} must not mislabel E018: {stderr}"
        );
        assert!(
            stderr.contains("unrecognized bare identifier 'params_mode'"),
            "{stderr}"
        );
    }
    assert!(!dir.path().join("out.txt").exists());

    // W030: malformed regex_extract call.
    let dir = write("regex_extract('f.txt', '([', 1) > 0");
    let out = oxo_flow_cmd()
        .args(["dry-run", "--json", "wf.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("workflow has invalid when conditions — fix before running"),
        "{stderr}"
    );
    assert!(stderr.contains("malformed regex_extract call"), "{stderr}");
    assert!(!stderr.contains("undefined config variables"), "{stderr}");

    // E005: undefined config reference keeps the undefined-config header.
    let dir = write("config.missing > 0");
    let out = oxo_flow_cmd()
        .args(["dry-run", "--json", "wf.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("workflow references undefined config variables — fix before running"),
        "{stderr}"
    );
    assert!(stderr.contains("'missing'"), "{stderr}");
}

/// Issue #1882: `json_value` reads a report that an earlier rule of the same
/// run writes. `dry-run` keeps the gated rule, `run` decides it per sample, and
/// a changed threshold decides it again.
#[test]
fn json_value_gates_on_a_report_of_the_same_run() {
    let dir = tempfile::tempdir().unwrap();
    let write = |min_reads: u32| {
        fs::write(
            dir.path().join("wf.oxoflow"),
            format!(
                r#"[workflow]
name = "json-gate"
version = "1.0.0"

[config]
min_reads = {min_reads}

[[sample_groups]]
name = "grp"
samples = ["low", "high"]

[[rules]]
name = "trim"
input = ["raw/{{sample}}.json"]
output = ["qc/{{sample}}.json"]
shell = "cp {{input[0]}} {{output[0]}}"

[[rules]]
name = "call"
input = ["qc/{{sample}}.json"]
output = ["out/{{sample}}.txt"]
when = "json_value('qc/{{sample}}.json', 'after/reads') > config.min_reads"
shell = "cp {{input[0]}} {{output[0]}}"
"#
            ),
        )
        .unwrap();
    };
    fs::create_dir(dir.path().join("raw")).unwrap();
    for (sample, reads) in [("low", 70), ("high", 90)] {
        fs::write(
            dir.path().join(format!("raw/{sample}.json")),
            format!(r#"{{"before": {{"reads": 100}}, "after": {{"reads": {reads}}}}}"#),
        )
        .unwrap();
    }
    write(80);
    let (_, plan) = run_json(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    let calls = |plan: &serde_json::Value| {
        plan_names(plan)
            .iter()
            .filter(|name| name.starts_with("call"))
            .count()
    };
    assert_eq!(calls(&plan), 2, "{plan}");

    let (out, doc) = run_json(dir.path(), &["run", "--json", "wf.oxoflow"]);
    assert!(out.status.success(), "{doc}");
    assert!(dir.path().join("out/high.txt").exists());
    assert!(
        !dir.path().join("out/low.txt").exists(),
        "70 reads are too few: {doc}"
    );

    write(60);
    let (out, doc) = run_json(dir.path(), &["run", "--json", "wf.oxoflow"]);
    assert!(out.status.success(), "{doc}");
    assert!(
        dir.path().join("out/low.txt").exists(),
        "a lower threshold opens the gate: {doc}"
    );
}

/// Issue #1882: a malformed `json_value` in a wildcard-scoped `when` fails
/// fast, like a malformed `regex_extract`, instead of dropping the instance.
#[test]
fn malformed_json_value_in_wildcard_when_fails_fast() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"[workflow]
name = "malformed-json"
version = "1.0.0"

[[sample_groups]]
name = "grp"
samples = ["S1"]
[sample_groups.metadata]
input_type = "bam"

[[rules]]
name = "chk"
input = []
output = ["out/{sample}.txt"]
when = "wildcard.input_type == 'bam' && json_value('f.json', '/n') > 0"
shell = "echo ok > {output[0]}"
"#,
    )
    .unwrap();
    for command in ["dry-run", "run"] {
        let out = oxo_flow_cmd()
            .args([command, "--json", "wf.oxoflow"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{command}: {stderr}");
        assert!(
            stderr.contains("workflow has invalid when conditions — fix before running")
                && stderr.contains("malformed json_value call"),
            "{command}: {stderr}"
        );
    }
    assert!(!dir.path().join("out/S1.txt").exists());
}
