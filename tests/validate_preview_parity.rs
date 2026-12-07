//! Cross-command agreement for declared inputs (audit C2).
//!
//! `validate`/`lint` and `dry-run` must agree on which declared inputs are
//! actually missing. Wildcard-produced intermediates
//! (`analysis/{sample}.stats.txt` consumed as `analysis/sampleA.stats.txt`)
//! used to be reported by validate/lint while the preview called them
//! produced — the producer check compared expanded strings for exact
//! equality. One shared, wildcard-aware matcher now backs both surfaces.
//!
//! The gallery's parallel-samples example is the pinned real-world case.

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

#[test]
fn gallery_wildcard_intermediates_are_known_producers() {
    let dir = tempfile::tempdir().unwrap();
    let gallery = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gallery/03_parallel_samples.oxoflow"),
    )
    .expect("read the gallery example");
    std::fs::write(dir.path().join("pipeline.oxoflow"), gallery).unwrap();

    let validate = json_stdout(dir.path(), &["validate", "--json", "pipeline.oxoflow"]);
    let dry_run = json_stdout(dir.path(), &["dry-run", "--json", "pipeline.oxoflow"]);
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

    // lint runs the same format validation pass; no W020 may name the
    // producer-satisfied intermediates either.
    let diagnostics = lint["diagnostics"]
        .as_array()
        .expect("lint diagnostics array");
    let w020: Vec<&str> = diagnostics
        .iter()
        .filter(|d| d["code"] == "W020")
        .filter_map(|d| d["message"].as_str())
        .collect();
    assert!(
        w020.iter().all(|m| !m.contains("analysis/")),
        "lint must not flag wildcard-produced intermediates: {w020:?}"
    );
}
