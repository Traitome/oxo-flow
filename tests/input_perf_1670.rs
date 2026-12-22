//! Issue #1670: input-matching performance regressions.
//!
//! The 100-rule filtered-directory workflow used to recompile the Dir filter
//! once per produced output (O(rules × outputs)), making validate and
//! dry-run quadratic. These bounds are generous (well above the fixed path,
//! well below the quadratic debug build) so they stay robust under CI load.

mod common;
use common::oxo_flow_cmd;

use std::time::{Duration, Instant};

#[test]
fn hundred_rule_filtered_dir_validate_and_dry_run_are_not_quadratic() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    let mut workflow =
        String::from("[workflow]\nname = \"perf-dir-filter\"\nversion = \"1.0.0\"\n\n");
    for index in 0..100 {
        workflow.push_str(&format!(
            "[[rules]]\n\
             name = \"r{index}\"\n\
             input = {{ path = \"data\", pattern = \"*.txt\" }}\n\
             output = [\"data/r{index}.bam\"]\n\
             shell = \"true\"\n\n"
        ));
    }
    let path = dir.path().join("workflow.oxoflow");
    std::fs::write(&path, workflow).unwrap();

    let started = Instant::now();
    let validate = oxo_flow_cmd()
        .args(["validate", "--json", path.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .expect("spawn validate");
    let validate_elapsed = started.elapsed();
    assert!(
        validate.status.success(),
        "validate failed:\n{}\n{}",
        String::from_utf8_lossy(&validate.stdout),
        String::from_utf8_lossy(&validate.stderr)
    );
    let validate_json: serde_json::Value =
        serde_json::from_slice(&validate.stdout).expect("validate JSON");
    assert_eq!(validate_json["rules"], 100);
    assert_eq!(validate_json["valid"], true);
    assert!(
        validate_elapsed < Duration::from_secs(20),
        "100-rule filtered-Dir validate took {validate_elapsed:?} (quadratic regression?)"
    );

    let started = Instant::now();
    let dry_run = oxo_flow_cmd()
        .args(["dry-run", "--json", path.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .expect("spawn dry-run");
    let dry_run_elapsed = started.elapsed();
    assert!(
        !dry_run.status.success(),
        "non-runnable dry-run must refuse the plan:\n{}",
        String::from_utf8_lossy(&dry_run.stderr)
    );
    let dry_json: serde_json::Value =
        serde_json::from_slice(&dry_run.stdout).expect("dry-run JSON");
    assert_eq!(dry_json["runnable"], false);
    assert_eq!(dry_json["missing_inputs"], serde_json::json!(["data"]));
    assert_eq!(dry_json["blocked"].as_array().map(Vec::len), Some(100));
    assert!(
        dry_run_elapsed < Duration::from_secs(30),
        "100-rule filtered-Dir dry-run took {dry_run_elapsed:?} (quadratic regression?)"
    );
}
