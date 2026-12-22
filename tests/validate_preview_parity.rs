//! Cross-command agreement for declared inputs (audit C2, round-2 B1).
//!
//! `validate`, `lint`, `dry-run`, and `run` must agree on which declared
//! inputs are actually missing. The producer check is expansion-domain
//! aware: a wildcard output template produces a concrete path only when the
//! path is an instance of a declared domain (`[[sample_groups]]`, `[[pairs]]`,
//! `scatter` `values`/`values_from`, `[[values]]`, `sample_pattern`), using
//! the same expansion/readiness machinery dry-run and run use. A path that
//! cannot be proven producible is reported missing — never silenced.
//!
//! The gallery's parallel-samples example pins the sample-group case; the
//! scatter, values-table, and sample_pattern cases pin the domains that a
//! literal template match used to over-approximate. The `expand_inputs`
//! cases pin entries that exist only after plan expansion (audit P1).

mod common;
use common::workspace_bin;

use assert_cmd::Command;
use std::path::Path;

fn oxo_flow() -> Command {
    Command::new(workspace_bin("oxo-flow"))
}

fn json_stdout(dir: &Path, args: &[&str]) -> serde_json::Value {
    let out = oxo_flow()
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn CLI with {args:?}: {e}"));
    assert!(
        out.status.success(),
        "`oxo-flow {}` failed:\n--- stdout ---\n{}\n--- stderr ---\n{}",
        args.join(" "),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("`{} --json` is not JSON: {e}", args.join(" ")))
}

/// Dry-run JSON for a plan `run` refuses before scheduling (missing required
/// source, issue #1646): must exit non-zero, print one JSON document with
/// `runnable: false` + non-empty `blocked`, and never suggest `To execute:`.
fn refused_dry_run_json(dir: &Path, wf: &str) -> serde_json::Value {
    let out = oxo_flow()
        .args(["dry-run", "--json", wf])
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn dry-run --json {wf}: {e}"));
    assert!(
        !out.status.success(),
        "dry-run must refuse a plan run rejects (issue #1646):\n--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("To execute:") && !stderr.contains("oxo-flow run "),
        "a non-runnable plan must not suggest a run command: {stderr}"
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "dry-run --json refusal must still print one JSON document: {e}\n{}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    assert_eq!(
        value["runnable"],
        serde_json::json!(false),
        "refused dry-run must report runnable=false: {value}"
    );
    assert!(
        value["blocked"]
            .as_array()
            .is_some_and(|blocked| !blocked.is_empty()),
        "refused dry-run must report blocked findings: {value}"
    );
    value
}

fn sorted_strings(value: &serde_json::Value) -> Vec<String> {
    let mut paths: Vec<String> = value
        .as_array()
        .unwrap_or_else(|| panic!("missing_inputs must be an array: {value}"))
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .unwrap_or_else(|| panic!("missing_inputs entry must be a string: {entry}"))
                .to_string()
        })
        .collect();
    paths.sort();
    paths
}

fn w020_messages(lint: &serde_json::Value) -> Vec<String> {
    lint["diagnostics"]
        .as_array()
        .expect("lint diagnostics array")
        .iter()
        .filter(|d| d["code"] == "W020")
        .filter_map(|d| d["message"].as_str().map(str::to_string))
        .collect()
}

/// Assert `validate --json`, `lint`, and `dry-run --json` agree that exactly
/// `expected_missing` is unproducible, and that `run` refuses for the same
/// path. `produced` paths must never appear as missing on any surface.
fn assert_missing_parity(dir: &Path, wf: &str, expected_missing: &[&str], produced: &[&str]) {
    let mut expected: Vec<String> = expected_missing.iter().map(|p| (*p).to_string()).collect();
    expected.sort();

    let validate = json_stdout(dir, &["validate", "--json", wf]);
    let dry = refused_dry_run_json(dir, wf);
    let lint = json_stdout(dir, &["lint", "--json", wf]);

    assert_eq!(
        sorted_strings(&validate["missing_inputs"]),
        expected,
        "validate --json missing set"
    );
    assert_eq!(
        sorted_strings(&dry["missing_inputs"]),
        expected,
        "dry-run --json missing set (the reference surface)"
    );
    assert!(
        dry["blocked"].as_array().is_some_and(|blocked| {
            blocked
                .iter()
                .any(|entry| entry["code"] == "MISSING_SOURCE")
        }),
        "dry-run refusal must carry a MISSING_SOURCE blocked entry: {dry}"
    );

    let w020 = w020_messages(&lint);
    for path in expected_missing {
        assert!(
            w020.iter().any(|m| m.contains(path)),
            "lint must flag {path}: {w020:?}"
        );
    }
    for path in produced {
        assert!(
            !w020.iter().any(|m| m.contains(path)),
            "lint must not flag producible {path}: {w020:?}"
        );
        assert!(
            !expected.contains(&(*path).to_string()),
            "producible {path} must not be in the missing set"
        );
    }

    let out = oxo_flow()
        .args(["run", wf, "-j", "1"])
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .expect("spawn run");
    assert!(
        !out.status.success(),
        "run must refuse the unproducible input:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no rule produces it"),
        "run must name the missing source input: {stderr}"
    );
    assert!(
        expected_missing.iter().any(|path| stderr.contains(path)),
        "run must name at least one expected missing path: {stderr}"
    );
}

/// Assert the three preview surfaces agree on `missing_inputs`/W020 without
/// asserting that `run` refuses at admission: an absent `expand_inputs`
/// reference is materialized into the rule's arguments and surfaces at
/// execution, which is out of scope for this pre-run check.
fn assert_preview_parity(dir: &Path, wf: &str, expected_missing: &[&str], produced: &[&str]) {
    let mut expected: Vec<String> = expected_missing.iter().map(|p| (*p).to_string()).collect();
    expected.sort();

    let validate = json_stdout(dir, &["validate", "--json", wf]);
    let dry = json_stdout(dir, &["dry-run", "--json", wf]);
    let lint = json_stdout(dir, &["lint", "--json", wf]);

    assert_eq!(
        sorted_strings(&validate["missing_inputs"]),
        expected,
        "validate --json missing set"
    );
    assert_eq!(
        sorted_strings(&dry["missing_inputs"]),
        expected,
        "dry-run --json missing set (the reference surface)"
    );

    let w020 = w020_messages(&lint);
    for path in expected_missing {
        assert!(
            w020.iter().any(|m| m.contains(path)),
            "lint must flag {path}: {w020:?}"
        );
    }
    for path in produced {
        assert!(
            !w020.iter().any(|m| m.contains(path)),
            "lint must not flag producible {path}: {w020:?}"
        );
        assert!(
            !expected.contains(&(*path).to_string()),
            "producible {path} must not be in the missing set"
        );
    }
}

#[test]
fn gallery_wildcard_intermediates_are_known_producers() {
    let dir = tempfile::tempdir().unwrap();
    let gallery = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gallery/03_parallel_samples.oxoflow"),
    )
    .expect("read the gallery example");
    std::fs::write(dir.path().join("pipeline.oxoflow"), gallery).unwrap();

    let validate = json_stdout(dir.path(), &["validate", "--json", "pipeline.oxoflow"]);
    let dry_run = refused_dry_run_json(dir.path(), "pipeline.oxoflow");
    let lint = json_stdout(dir.path(), &["lint", "--json", "pipeline.oxoflow"]);

    let validate_missing = sorted_strings(&validate["missing_inputs"]);
    let dry_missing = sorted_strings(&dry_run["missing_inputs"]);
    assert_eq!(
        validate_missing, dry_missing,
        "validate --json and dry-run --json must report the same missing inputs"
    );
    assert!(
        !validate_missing.iter().any(|p| p.starts_with("analysis/")),
        "wildcard-produced intermediates must not be missing: {validate_missing:?}"
    );
    // The only genuinely absent declared inputs are the raw entry files.
    assert_eq!(
        validate_missing,
        vec!["raw/sampleA.txt", "raw/sampleB.txt", "raw/sampleC.txt"]
    );

    let w020 = w020_messages(&lint);
    assert!(
        w020.iter().all(|m| !m.contains("analysis/")),
        "lint must not flag wildcard-produced intermediates: {w020:?}"
    );
}

#[test]
fn scatter_domain_does_not_produce_an_out_of_domain_value() {
    // Round-2 B1 live repro: scatter over config.chromosomes = [chr1, chr2]
    // produces `variants/sample.chr1/2.g.vcf.gz`, never chr9. A literal
    // template match used to silence chr9 on validate/lint while dry-run and
    // run refused it.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "scatter-domain"

[config]
chromosomes = ["chr1", "chr2"]

[[rules]]
name = "producer"
output = ["variants/sample.{chr}.g.vcf.gz"]
shell = "mkdir -p variants && touch {output}"

[rules.scatter]
variable = "chr"
values_from = "config.chromosomes"

[[rules]]
name = "consumer"
input = ["variants/sample.chr1.g.vcf.gz", "variants/sample.chr9.g.vcf.gz"]
output = ["out.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();

    assert_missing_parity(
        dir.path(),
        "wf.oxoflow",
        &["variants/sample.chr9.g.vcf.gz"],
        &["variants/sample.chr1.g.vcf.gz"],
    );
}

#[test]
fn values_table_domain_does_not_produce_an_undeclared_value() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "values-domain"

[[values]]
name = "item"
values = ["a", "b"]

[[rules]]
name = "producer"
output = ["out/{item}.txt"]
shell = "mkdir -p out && touch {output}"

[[rules]]
name = "consumer"
input = ["out/a.txt", "out/c.txt"]
output = ["final.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();

    assert_missing_parity(
        dir.path(),
        "wf.oxoflow",
        &["out/c.txt"],
        &["out/a.txt", "out/b.txt"],
    );
}

#[test]
fn sample_pattern_domain_does_not_produce_an_undiscovered_sample() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("data/S1_R1.txt"), "x").unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "pattern-domain"
sample_pattern = "data/{sample}_R1.txt"

[[rules]]
name = "producer"
input = ["data/{sample}_R1.txt"]
output = ["out/{sample}.txt"]
shell = "mkdir -p out && touch {output}"

[[rules]]
name = "consumer"
input = ["out/S1.txt", "out/S9.txt"]
output = ["final.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();

    assert_missing_parity(dir.path(), "wf.oxoflow", &["out/S9.txt"], &["out/S1.txt"]);
}

#[test]
fn expand_inputs_domain_reports_a_missing_reference() {
    // Audit P1: `expand_inputs` materializes concrete entries only through
    // plan expansion, so validate/lint used to stay green while dry-run
    // reported the missing reference.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("refs")).unwrap();
    std::fs::write(dir.path().join("refs/hg38.fa"), "x").unwrap();
    std::fs::write(dir.path().join("input.txt"), "x").unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "expand-inputs"

[config]
genomes = ["hg19", "hg38"]

[[rules]]
name = "use_ref"
input = ["input.txt"]
output = ["out.txt"]
shell = "cat {input} > {output}"

[[rules]]
name = "aggregate"
output = ["final.txt"]
shell = "cat {input} > {output}"

[[rules.expand_inputs]]
pattern = "refs/{r}.fa"
variables = { r = "config.genomes" }
"#,
    )
    .unwrap();

    assert_preview_parity(
        dir.path(),
        "wf.oxoflow",
        &["refs/hg19.fa"],
        &["refs/hg38.fa"],
    );
}

#[test]
fn expand_inputs_fully_present_reports_nothing() {
    // The same shape with every materialized entry on disk: no surface may
    // invent a missing input.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("refs")).unwrap();
    for genome in ["hg19", "hg38"] {
        std::fs::write(dir.path().join("refs").join(format!("{genome}.fa")), "x").unwrap();
    }
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "expand-inputs-present"

[config]
genomes = ["hg19", "hg38"]

[[rules]]
name = "aggregate"
output = ["final.txt"]
shell = "cat {input} > {output}"

[[rules.expand_inputs]]
pattern = "refs/{r}.fa"
variables = { r = "config.genomes" }
"#,
    )
    .unwrap();

    assert_preview_parity(
        dir.path(),
        "wf.oxoflow",
        &[],
        &["refs/hg19.fa", "refs/hg38.fa"],
    );
}

#[test]
fn produced_directory_input_is_not_missing_and_run_succeeds() {
    // Issue #1633: the DAG infers an edge from `qc/` to the producer writing
    // `qc/a.txt`; every preview surface must agree it is produced, and a
    // fresh-workdir `run` must execute both rules without a hand-made `qc/`.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "dir-input"
version = "0.1.0"

[[rules]]
name = "qc"
output = ["qc/a.txt"]
shell = "mkdir -p qc && printf 'ok\n' > qc/a.txt"

[[rules]]
name = "summary"
input = ["qc/", "qc/a.txt"]
output = ["summary.txt"]
shell = "cat qc/a.txt > summary.txt"
"#,
    )
    .unwrap();

    let validate = json_stdout(dir.path(), &["validate", "--json", "wf.oxoflow"]);
    let dry = json_stdout(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    let lint = json_stdout(dir.path(), &["lint", "--json", "wf.oxoflow"]);

    assert_eq!(
        sorted_strings(&validate["missing_inputs"]),
        Vec::<String>::new(),
        "validate --json must not report the produced directory"
    );
    assert_eq!(
        sorted_strings(&dry["missing_inputs"]),
        Vec::<String>::new(),
        "dry-run --json must not report the produced directory"
    );
    let w020 = w020_messages(&lint);
    assert!(
        w020.is_empty(),
        "lint must not flag the produced directory input: {w020:?}"
    );

    let out = oxo_flow()
        .args(["run", "wf.oxoflow", "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .expect("spawn run");
    assert!(
        out.status.success(),
        "run must execute without a hand-made directory:\n--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("summary.txt")).unwrap(),
        "ok\n"
    );
}

#[test]
fn unproduced_directory_input_is_still_missing_everywhere() {
    // The negative control for #1633: with no producer under the directory,
    // validate, lint, dry-run, and run all still report/refuse it.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "dir-input-missing"
version = "0.1.0"

[[rules]]
name = "summary"
input = ["missing_dir_1633/"]
output = ["summary.txt"]
shell = "true"
"#,
    )
    .unwrap();

    assert_missing_parity(dir.path(), "wf.oxoflow", &["missing_dir_1633/"], &[]);
}

#[test]
fn declared_dir_input_filter_parity() {
    // Issue #1633 review: declared `FilePatterns::Dir` inputs must agree
    // across validate/dry-run/lint (W020)/run for matching, mismatched, and
    // absent directories.
    let dir = tempfile::tempdir().unwrap();
    let matching = r#"
[workflow]
name = "declared-dir-matching"
version = "0.1.0"

[[rules]]
name = "prep"
output = ["data_declared_1633/a.txt"]
shell = "mkdir -p data_declared_1633 && printf 'ok\n' > data_declared_1633/a.txt"

[[rules]]
name = "analyze"
input = { path = "data_declared_1633", pattern = "*.txt" }
output = ["summary.txt"]
shell = "cat data_declared_1633/a.txt > summary.txt"
"#;
    std::fs::write(dir.path().join("match.oxoflow"), matching).unwrap();
    let validate = json_stdout(dir.path(), &["validate", "--json", "match.oxoflow"]);
    let dry = json_stdout(dir.path(), &["dry-run", "--json", "match.oxoflow"]);
    let lint = json_stdout(dir.path(), &["lint", "--json", "match.oxoflow"]);
    assert_eq!(
        sorted_strings(&validate["missing_inputs"]),
        Vec::<String>::new(),
        "matching declared Dir filter must pass validate"
    );
    assert_eq!(
        sorted_strings(&dry["missing_inputs"]),
        Vec::<String>::new(),
        "matching declared Dir filter must pass dry-run"
    );
    assert!(
        w020_messages(&lint).is_empty(),
        "matching declared Dir filter must not warn: {:?}",
        w020_messages(&lint)
    );

    let mismatched = matching
        .replace("declared-dir-matching", "declared-dir-mismatch")
        .replace(r#"pattern = "*.txt""#, r#"pattern = "*.bam""#)
        + r#"
[[rules]]
name = "absent"
input = { path = "data_absent_1633", pattern = "*.txt" }
output = ["absent.txt"]
shell = "true"
"#;
    std::fs::write(dir.path().join("mismatch.oxoflow"), mismatched).unwrap();
    assert_missing_parity(
        dir.path(),
        "mismatch.oxoflow",
        &["data_absent_1633", "data_declared_1633"],
        &[],
    );
}

#[test]
fn self_write_back_directory_input_is_missing_everywhere() {
    // Issue #1633 review: a rule writing into its own input directory must
    // not satisfy itself on any preview surface or in the run preflight.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "self-write-back"
version = "0.1.0"

[[rules]]
name = "summary"
input = ["qc_self_1633/"]
output = ["qc_self_1633/report.txt"]
shell = "mkdir -p qc_self_1633 && printf report > qc_self_1633/report.txt"
"#,
    )
    .unwrap();
    assert_missing_parity(dir.path(), "wf.oxoflow", &["qc_self_1633/"], &[]);
}

#[test]
fn shared_output_directory_input_is_satisfied_everywhere() {
    // Issue #1633 re-review: an upstream producer and the consumer both
    // declaring the same path under the input directory must satisfy the
    // directory on validate/dry-run/lint and let run execute.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "shared-output-dir"
version = "0.1.0"

[[rules]]
name = "prep"
output = ["qc_shared_1633/a.txt"]
shell = "mkdir -p qc_shared_1633 && printf 'ok\n' > qc_shared_1633/a.txt"

[[rules]]
name = "summary"
input = ["qc_shared_1633/"]
output = ["qc_shared_1633/a.txt"]
shell = "true"
"#,
    )
    .unwrap();
    let validate = json_stdout(dir.path(), &["validate", "--json", "wf.oxoflow"]);
    let dry = json_stdout(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    let lint = json_stdout(dir.path(), &["lint", "--json", "wf.oxoflow"]);
    assert_eq!(
        sorted_strings(&validate["missing_inputs"]),
        Vec::<String>::new(),
        "shared upstream output must satisfy validate"
    );
    assert_eq!(
        sorted_strings(&dry["missing_inputs"]),
        Vec::<String>::new(),
        "shared upstream output must satisfy dry-run"
    );
    let w020 = w020_messages(&lint);
    assert!(
        w020.is_empty(),
        "shared upstream output must not warn: {w020:?}"
    );

    let out = oxo_flow()
        .args(["run", "wf.oxoflow", "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .expect("spawn run");
    assert!(
        out.status.success(),
        "run must succeed with shared output:\n--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("qc_shared_1633/a.txt")).unwrap(),
        "ok\n"
    );
}

/// Issue #1671: `lint` W020 and `validate` missing-input checks resolve
/// relative inputs against the workflow file's directory, not the invoking
/// CWD. Invoked from the parent of `sub/`, the existing `sub/plain.txt` must
/// not warn while the genuinely absent `sub/absent.txt` still does.
#[test]
fn lint_and_validate_resolve_relative_inputs_from_workflow_dir_not_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("plain.txt"), "data\n").unwrap();
    std::fs::write(
        sub.join("wf.oxoflow"),
        r#"
[workflow]
name = "relative-cwd-1671"
version = "1.0.0"

[[rules]]
name = "consume"
input = ["plain.txt", "absent.txt"]
output = ["out.txt"]
shell = "cat plain.txt > out.txt"
"#,
    )
    .unwrap();

    for wf_arg in ["sub/wf.oxoflow", "./sub/wf.oxoflow", "sub/./wf.oxoflow"] {
        let lint = json_stdout(dir.path(), &["lint", "--json", wf_arg]);
        let w020 = w020_messages(&lint);
        assert!(
            w020.iter().any(|m| m.contains("absent.txt")),
            "{wf_arg}: the genuinely missing input must still warn: {w020:?}"
        );
        assert!(
            !w020.iter().any(|m| m.contains("plain.txt")),
            "{wf_arg}: existing input must resolve against the workflow dir, not cwd: {w020:?}"
        );

        let validate = json_stdout(dir.path(), &["validate", "--json", wf_arg]);
        assert_eq!(
            sorted_strings(&validate["missing_inputs"]),
            vec!["absent.txt".to_string()],
            "{wf_arg}: validate missing input set"
        );
    }
}

/// Issue #1677: Web `validate_pipeline` and CLI `validate --json` share one
/// missing-input classification. An optional rule with an existing and an
/// absent input must not report the absent one as a required missing input
/// on either surface.
#[test]
fn web_validate_missing_inputs_matches_cli_for_optional_rule() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("exists.txt"), "present\n").unwrap();
    let workflow = r#"
[workflow]
name = "optional-missing-parity-1677"
version = "1.0.0"

[[rules]]
name = "opt"
optional = true
input = ["exists.txt", "absent.txt"]
output = ["out.txt"]
shell = "printf ok > out.txt"
"#;
    std::fs::write(dir.path().join("wf.oxoflow"), workflow).unwrap();

    let cli = json_stdout(dir.path(), &["validate", "--json", "wf.oxoflow"]);
    let web =
        oxo_flow_web::domains::workflow::service::validate_pipeline(workflow, Some(dir.path()))
            .expect("web validate");

    assert_eq!(
        sorted_strings(&cli["missing_inputs"]),
        Vec::<String>::new(),
        "CLI validate excludes optional-rule missing inputs: {cli}"
    );
    assert_eq!(
        web.missing_inputs,
        sorted_strings(&cli["missing_inputs"]),
        "web validate must match CLI validate --json missing_inputs"
    );
}
