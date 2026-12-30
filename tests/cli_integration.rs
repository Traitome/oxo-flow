//! CLI binary integration tests.
//!
//! These tests exercise the `oxo-flow` and `oxo-flow-web` binaries
//! via `assert_cmd`, ensuring that the compiled CLIs work correctly end-to-end.
//!
//! Binaries are located from the workspace target directory since they are
//! defined in sub-crates rather than the root package.

mod common;
use common::{oxo_flow_cmd, workspace_bin};

use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use std::path::PathBuf;

/// Tests assert on the archived log's *default* content (progress narrative +
/// execution events). A developer shell exporting `RUST_LOG=warn` (or
/// stricter) suppresses the `info`-level `execution_event` target inside the
/// spawned CLI, silently flipping those assertions. Strip it so the test
/// always observes the engine's own baseline filtering.
fn oxo_flow_cmd_without_rust_log() -> Command {
    let mut cmd = oxo_flow_cmd();
    cmd.env_remove("RUST_LOG");
    cmd
}

/// AI provider env vars the engine legitimately auto-detects (issue #465's
/// zero-config discovery) — "no provider configured" tests must strip them
/// or a dev shell that exports `ANTHROPIC_AUTH_TOKEN` (et al.) turns the
/// degraded-mode premise false and the suite fails off-CI.
const AI_ENV_VARS: &[&str] = &[
    "OXO_FLOW_AI_PROVIDER",
    "OXO_FLOW_AI_API_KEY",
    "OXO_FLOW_AI_API_URL",
    "OXO_FLOW_AI_MODEL",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_MODEL",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "OPENAI_MODEL",
    "DEEPSEEK_API_KEY",
    "OLLAMA_HOST",
];

fn oxo_flow_cmd_without_ai_env() -> Command {
    let mut cmd = oxo_flow_cmd();
    for var in AI_ENV_VARS {
        cmd.env_remove(var);
    }
    cmd
}

fn oxo_flow_web_cmd() -> Command {
    Command::new(workspace_bin("oxo-flow-web"))
}

// ─── Pilot subset (--samples) & forced re-run (--rerun) ─────────────────────

/// The archived run log carries BOTH the user-facing progress narrative
/// (issue #194 B1: `Running:` / `Done:`) and the structured execution
/// events (B3: workflow_started / rule_completed JSON lines).
#[test]
fn cli_run_log_archives_progress_narrative_and_execution_events() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("narr.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"narr\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"step\"\noutput = [\"out.txt\"]\nshell = \"echo done > {output}\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd_without_rust_log()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fs::read_to_string(dir.path().join(".oxo-flow/logs/oxo-flow.log")).unwrap();
    assert!(
        log.contains("Running:") && log.contains("Done:"),
        "the archived log must keep the progress narrative:\n{log}"
    );
    assert!(
        log.contains("\"event\":\"workflow_started\"")
            && log.contains("\"event\":\"rule_completed\"")
            && log.contains("\"event\":\"workflow_completed\""),
        "the archived log must carry the structured execution events:\n{log}"
    );
}

/// `run --json` carries a per-rule `resources` array (issue #163): the
/// report's Benchmarks data — wall time, sampled peak RSS, CPU seconds,
/// retries — machine-readably, on the completed path.
#[test]
fn cli_run_json_summary_carries_per_rule_resources() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("res.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"res\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"echo_rule\"\noutput = [\"out.txt\"]\nshell = \"echo done > {output}\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("run --json stdout must be one JSON document");
    assert_eq!(summary["status"], "completed");
    let resources = summary["resources"]
        .as_array()
        .expect("summary must carry a resources array");
    assert_eq!(resources.len(), 1, "exactly one rule ran: {summary}");
    let row = &resources[0];
    assert_eq!(row["rule"], "echo_rule");
    assert_eq!(row["status"], "completed");
    assert!(
        row["wall_time_secs"].as_f64().unwrap() > 0.0,
        "wall time must be measured: {summary}"
    );
    // peak_rss_mb / cpu_seconds are sampled — present as keys, null when
    // the sampler never ticked on an ultra-fast rule.
    assert!(
        row.get("peak_rss_mb").is_some(),
        "peak_rss_mb key: {summary}"
    );
    assert!(
        row.get("cpu_seconds").is_some(),
        "cpu_seconds key: {summary}"
    );
    assert_eq!(row["retries"], 0);
}

// ─── Pilot subset (--samples) & forced re-run (--rerun) ─────────────────────

/// --samples first:N runs a pilot subset; scaling up afterwards skips the
/// completed samples via the checkpoint and runs only the remaining ones.
#[test]
fn cli_samples_pilot_then_scale_up() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("scale.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"scale\"\nversion = \"1.0.0\"\n\n[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\", \"S3\"]\n\n[[rules]]\nname = \"analyze\"\noutput = [\"out/{sample}.txt\"]\nshell = \"echo {sample} > {output}\"\n",
    )
    .unwrap();

    // Pilot: only the first sample.
    let pilot = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--samples", "first:1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        pilot.status.success(),
        "pilot run failed: {}",
        String::from_utf8_lossy(&pilot.stderr)
    );
    assert!(dir.path().join("out/S1.txt").exists());
    assert!(!dir.path().join("out/S2.txt").exists());

    // Scale up: S1 is completed, only S2/S3 execute.
    let full = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        full.status.success(),
        "scale-up run failed: {}",
        String::from_utf8_lossy(&full.stderr)
    );
    let stderr = String::from_utf8_lossy(&full.stderr);
    assert!(
        stderr.contains("1 skipped"),
        "scale-up should skip S1: {stderr}"
    );
    // samples_list churns between the pilot and scale-up runs (engine
    // injected): it must NOT be reported as a config change (issue #62).
    assert!(
        !stderr.contains("Config change:"),
        "--samples toggle must not trigger config-change invalidation: {stderr}"
    );
    assert!(dir.path().join("out/S2.txt").exists());
    assert!(dir.path().join("out/S3.txt").exists());
}

/// input_groups (issue #227 item 3 — the groupTuple pattern): rule 1
/// writes per-(sample, lane) files, rule 2 groups them per sample and
/// merges. Each rule-2 instance receives ALL of the sample's files as
/// `{input}`, with DAG edges inferred from the plan-time-discovered
/// literal paths (the exact-match win over the dir/glob convention).
#[test]
fn cli_input_groups_merges_per_sample_lane_files() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("lanemerge.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "lanemerge"
version = "1.0.0"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2"]

[[values]]
name = "lane"
values = ["L1", "L2"]

[[rules]]
name = "simulate"
output = ["raw/{sample}_{lane}_R1.txt"]
shell = "echo {sample}-{lane} > {output}"

[[rules]]
name = "lanemerge"
input_groups = [
    { pattern = "raw/{sample}_{lane}_R1.txt", group_by = "sample" }
]
output = ["merged/{sample}_R1.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "2"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Each sample's merged file contains BOTH lanes, in stable (sorted)
    // file order — {input} rendered the full group, not one file.
    let s1 = fs::read_to_string(dir.path().join("merged/S1_R1.txt")).unwrap();
    assert_eq!(s1, "S1-L1\nS1-L2\n");
    let s2 = fs::read_to_string(dir.path().join("merged/S2_R1.txt")).unwrap();
    assert_eq!(s2, "S2-L1\nS2-L2\n");

    // The DAG edges are inferred explicitly (exact-match on the
    // discovered literal paths) — not scheduling luck under -j 2.
    let dot = dir.path().join("graph.dot");
    let dry = oxo_flow_cmd()
        .args([
            "graph",
            wf.to_str().unwrap(),
            "-f",
            "dot",
            "-o",
            dot.to_str().unwrap(),
            "--expanded",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(dry.status.success(), "graph DOT failed");
    let dot_text = fs::read_to_string(&dot).unwrap();
    // DOT uses numeric node ids with labels; resolve the ids first.
    let id_of = |label: &str| -> String {
        let line = dot_text
            .lines()
            .find(|l| l.contains(&format!("label = \"{label}\"")))
            .unwrap_or_else(|| panic!("no DOT node for {label}"));
        line.split_whitespace().next().unwrap().to_string()
    };
    for sample in ["S1", "S2"] {
        let consumer = id_of(&format!("lanemerge_{sample}"));
        assert!(
            dot_text
                .lines()
                .any(|l| l.starts_with(&format!("    {consumer} ->"))
                    || l.contains(&format!("-> {consumer} "))),
            "expected inferred edges into lanemerge_{sample}"
        );
        assert!(
            dot_text.lines().any(|l| l.contains("label = \"simulate_")),
            "expected simulate producer nodes in the expanded DOT graph"
        );
    }
}

/// `--samples @sheet` REPLACES inline fixture samples with the sheet's —
/// the invocation-side sample swap (workflow ships S1/S2, caller runs
/// real identifiers without editing the file).
#[test]
fn cli_samples_sheet_override_replaces_inline_fixtures() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("cohort.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"cohort\"\nversion = \"1.0.0\"\n\n[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\"]\n\n[[rules]]\nname = \"analyze\"\noutput = [\"out/{sample}.txt\"]\nshell = \"echo {sample} > {output}\"\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("samples.tsv"),
        "name\tsamples\ncohort\tSRR6357072,SRR6357076\n",
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--samples", "@samples.tsv"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "override run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(dir.path().join("out/SRR6357072.txt").exists());
    assert!(dir.path().join("out/SRR6357076.txt").exists());
    assert!(
        !dir.path().join("out/S1.txt").exists(),
        "fixture samples must be replaced, not run"
    );
}

/// `+@sheet` APPENDS: same-name groups merge, new groups are added.
#[test]
fn cli_samples_sheet_append_merges_with_declared() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("cohort.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"cohort\"\nversion = \"1.0.0\"\n\n[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\"]\n\n[[rules]]\nname = \"analyze\"\noutput = [\"out/{sample}.txt\"]\nshell = \"echo {sample} > {output}\"\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("more.tsv"),
        "name\tsamples\ncohort\tS2,S3\n",
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--samples", "+@more.tsv"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "append run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    // Declared S1/S2 kept (S2 deduped) + appended S3.
    assert!(dir.path().join("out/S1.txt").exists());
    assert!(dir.path().join("out/S2.txt").exists());
    assert!(dir.path().join("out/S3.txt").exists());
}

/// dry-run previews the overridden set exactly like run (parity contract).
#[test]
fn cli_dry_run_sheet_override_parity_with_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("cohort.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"cohort\"\nversion = \"1.0.0\"\n\n[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\"]\n\n[[rules]]\nname = \"analyze\"\noutput = [\"out/{sample}.txt\"]\nshell = \"echo {sample} > {output}\"\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("samples.tsv"),
        "name\tsamples\ncohort\tA1,A2\n",
    )
    .unwrap();

    let dry = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap(), "--samples", "@samples.tsv"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(dry.status.success());
    let stderr = String::from_utf8_lossy(&dry.stderr);
    assert!(stderr.contains("A1"), "dry-run must preview A1: {stderr}");
    assert!(stderr.contains("A2"), "dry-run must preview A2: {stderr}");
    assert!(
        !stderr.contains("analyze_cohort_S1"),
        "fixture samples must not appear: {stderr}"
    );
}

/// The deleted --sample flag now errors as unknown (simplicity over
/// deprecation: --samples @/+/filter covers every selection scenario).
#[test]
fn cli_sample_flag_removed_reports_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"w\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"echo hi > o.txt\"\n",
    )
    .unwrap();
    // `sample` is NOT a run flag (the flag is --samples), so it must not be
    // listed among the command flags the override parser rejects by name —
    // that misreported a declared `sample` config key as a command flag. The
    // removed spelling still gets a migration hint instead of a bare parse
    // error.
    let assert = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--sample", "S1"])
        .current_dir(dir.path())
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(stderr.contains("--sample"), "{stderr}");
    assert!(stderr.contains("--samples"), "{stderr}");
}

/// --rerun forces re-execution even when outputs are up to date, while a
/// plain second run skips everything via the checkpoint.
#[test]
fn cli_rerun_forces_execution() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("again.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"again\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"step\"\noutput = [\"out.txt\"]\nshell = \"echo run > {output}\"\n",
    )
    .unwrap();

    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run1.status.success());

    // Second run without --rerun: everything is up to date.
    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    assert!(
        String::from_utf8_lossy(&run2.stderr).contains("1 skipped"),
        "second run should skip: {}",
        String::from_utf8_lossy(&run2.stderr)
    );

    // Third run with --rerun: forced re-execution.
    let run3 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--rerun"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run3.status.success());
    let stderr3 = String::from_utf8_lossy(&run3.stderr);
    assert!(
        stderr3.contains("1 succeeded"),
        "--rerun should re-execute: {stderr3}"
    );
    assert!(
        !stderr3.contains("1 skipped"),
        "--rerun must not skip: {stderr3}"
    );
}

/// --samples and -t combine as an intersection: both constraints apply.
#[test]
fn cli_samples_and_target_intersect() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("pilot.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"pilot\"\nversion = \"1.0.0\"\n\n[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\"]\n\n[[rules]]\nname = \"fastp_trim\"\noutput = [\"trim/{sample}.fq\"]\nshell = \"echo t > {output}\"\n\n[[rules]]\nname = \"align\"\ninput = [\"trim/{sample}.fq\"]\noutput = [\"aln/{sample}.bam\"]\nshell = \"echo a > {output}\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args([
            "dry-run",
            wf.to_str().unwrap(),
            "--samples",
            "first:1",
            "-t",
            "fastp",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("would run: 1"),
        "intersection should yield exactly the 1 fastp rule: {stderr}"
    );
    assert!(
        !stderr.contains("align_"),
        "align must be filtered by -t: {stderr}"
    );
}

/// The scientific preflight warns on a small-cohort VQSR pilot and a BQSR
/// step without known-sites resources; a pilot run prints the summary with
/// a cohort-wide projection.
#[test]
fn cli_scientific_preflight_and_pilot_summary() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("vqsr.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"vqsr\"\nversion = \"1.0.0\"\n\n[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\", \"S3\"]\n\n[[rules]]\nname = \"vqsr_snps\"\noutput = [\"vqsr/out.vcf.gz\"]\nshell = \"echo 'gatk VariantRecalibrator -V variants.vcf.gz -O vqsr/out.vcf.gz' > {output}\"\n",
    )
    .unwrap();

    // dry-run preflight on the pilot subset
    let dry = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap(), "--samples", "first:2"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(dry.status.success());
    let stderr = String::from_utf8_lossy(&dry.stderr);
    assert!(
        stderr.contains("SCI-VQSR-COHORT"),
        "preflight should warn about the 2-sample VQSR pilot: {stderr}"
    );

    // run a pilot — the summary projects to the full cohort
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--samples", "first:1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run.status.success());
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("Pilot summary:"),
        "pilot run should print a summary: {stderr}"
    );
    assert!(
        stderr.contains("1/3 (pilot)"),
        "summary should report 1 of 3 samples: {stderr}"
    );
}

/// `oxo-flow ai status` lists discovered custom skills (read-only) even when
/// no AI provider is configured — discovery never activates anything.
#[test]
fn cli_ai_status_lists_discovered_skills() {
    let dir = tempfile::tempdir().unwrap();
    let skills_dir = dir.path().join(".oxo-flow").join("skills");
    std::fs::create_dir_all(&skills_dir).unwrap();
    std::fs::write(
        skills_dir.join("qc-expert.skill.toml"),
        "name = \"qc-expert\"\nversion = \"1.0.0\"\ndescription = \"Advises on FASTQ QC thresholds\"\nskill_type = \"knowledge\"\n",
    )
    .unwrap();

    // No AI provider configured in tests — the listing must still appear.
    // The AI env vars must be stripped: a dev shell that exports a provider
    // credential otherwise sends `ai status` down the configured-provider
    // path, whose connectivity probe is a real network call that fails (and
    // exits non-zero) whenever the endpoint is unreachable.
    let out = oxo_flow_cmd_without_ai_env()
        .arg("ai")
        .env("HOME", dir.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ai status must succeed without a provider: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("qc-expert"),
        "ai status should list the discovered skill: {stdout}"
    );
    assert!(
        stdout.contains("Custom skills"),
        "ai status should have a Custom skills section: {stdout}"
    );
}

/// `ai setup` resolves the AI config path through `OXO_FLOW_AI_CONFIG` —
/// the same `ai_config_path()` the wizard's save (`save_ai_config`) uses —
/// so tests/CI can redirect it away from the operator's real
/// `$HOME/.oxo-flow/ai_config.json`. The non-interactive branch (stdin is a
/// pipe under the test harness) prints the resolved path without saving.
#[test]
fn cli_ai_setup_reports_the_ai_config_override() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("scratch").join("ai_config.json");
    let out = oxo_flow_cmd_without_ai_env()
        .env("HOME", dir.path())
        .env(oxo_flow_ai::provider::AI_CONFIG_OVERRIDE_ENV, &config)
        .args(["ai", "setup"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ai setup non-interactive branch must succeed"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(config.to_str().unwrap()),
        "setup must report the override config path, got: {stdout}"
    );
    assert!(
        !stdout.contains("~/.oxo-flow/ai_config.json"),
        "the hardcoded $HOME path must not be shown when the override is set: {stdout}"
    );
    assert!(
        !config.exists(),
        "the report-only non-interactive branch must not write the config"
    );
}

// ─── ai explain (issue #65) ─────────────────────────────────────────────────

#[test]
fn cli_ai_explain_requires_workflow() {
    oxo_flow_cmd()
        .args(["ai", "explain"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("requires a workflow file"));
}

#[test]
fn cli_ai_explain_unknown_step_fails_fast_without_provider() {
    // Step validation is deterministic and must not need a configured
    // provider — isolate HOME so no saved config can be found and strip
    // provider env vars so an exported key cannot supply one either.
    let dir = tempfile::tempdir().unwrap();
    oxo_flow_cmd_without_ai_env()
        .env("HOME", dir.path())
        .args([
            "ai",
            "explain",
            "examples/gallery/13_simple_variant_calling.oxoflow",
            "--step",
            "no_such_rule",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no_such_rule"));
}

#[test]
fn cli_ai_explain_without_provider_degrades_to_skeleton() {
    let dir = tempfile::tempdir().unwrap();
    oxo_flow_cmd_without_ai_env()
        .env("HOME", dir.path())
        .args([
            "ai",
            "explain",
            "examples/gallery/13_simple_variant_calling.oxoflow",
        ])
        .assert()
        // M10 degraded mode: no provider → deterministic skeleton, exit 0,
        // with the structured AI-09 degraded reason (stable code + the
        // `ai setup` suggestion). The pre-#1122 prose ("AI provider not
        // configured") is not the contract; the stable code is.
        .success()
        .stdout(predicate::str::contains("(deterministic skeleton)"))
        .stderr(predicate::str::contains("AI degraded [AI_NOT_CONFIGURED]"))
        .stderr(predicate::str::contains("ai setup"));
}

#[test]
fn cli_ai_unknown_action_errors() {
    oxo_flow_cmd()
        .args(["ai", "frobnicate"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unknown ai action"));
}

#[test]
fn cli_ai_test_rejects_workflow_arg() {
    oxo_flow_cmd()
        .args([
            "ai",
            "test",
            "examples/gallery/13_simple_variant_calling.oxoflow",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("takes no workflow"));
}

/// Issue #1703: `--level` alone (without `explain`) is a request for an
/// explanation, not the quick status — it must fail as a usage error
/// instead of printing the status and exiting 0.
#[test]
fn cli_ai_level_without_explain_is_a_usage_error() {
    for level in ["expert", "beginner"] {
        let dir = tempfile::tempdir().unwrap();
        oxo_flow_cmd_without_ai_env()
            .env("HOME", dir.path())
            .current_dir(dir.path())
            .args(["ai", "--level", level])
            .assert()
            .failure()
            .stderr(predicate::str::contains("require the 'explain' action"))
            .stderr(predicate::str::contains("oxo-flow ai explain"));
    }
}

/// Issue #1703: `--level expert` with `ai explain` is accepted end to end
/// (the degraded JSON document records the requested depth).
#[test]
fn cli_ai_explain_accepts_expert_level() {
    let dir = tempfile::tempdir().unwrap();
    let out = oxo_flow_cmd_without_ai_env()
        .env("HOME", dir.path())
        .args([
            "ai",
            "explain",
            "examples/gallery/13_simple_variant_calling.oxoflow",
            "--level",
            "expert",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("ai explain --json must emit one JSON document: {e}"));
    assert_eq!(parsed["level"], "expert", "{parsed}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("AI degraded [AI_NOT_CONFIGURED]"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// ─── oxo-flow CLI: basic flags ──────────────────────────────────────────────

#[test]
fn cli_help() {
    oxo_flow_cmd()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("bioinformatics pipeline engine"));
}

#[test]
fn cli_version() {
    oxo_flow_cmd()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn cli_help_shows_banner() {
    // Top-level help carries the ASCII-art banner, version and repo URL.
    oxo_flow_cmd()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("███╗"))
        .stdout(predicate::str::contains(
            "https://github.com/Traitome/oxo-flow",
        ))
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn cli_subcommand_help_has_no_banner() {
    // The banner belongs to the top-level help only.
    oxo_flow_cmd()
        .args(["run", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("███╗").not());
}

#[test]
fn cli_quiet_help_matches_actual_behavior() {
    // Issue #1066: the global --quiet doc-comment claimed "errors only",
    // but nearly all subcommands produce identical output with and without
    // it. The wording must stay truthful: it suppresses the version
    // banner and run-time narration, not errors.
    oxo_flow_cmd()
        .args(["run", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("errors only").not())
        .stdout(predicate::str::contains("version banner"));
}

#[test]
fn cli_help_subcommand_accepts_trailing_help_flags() {
    // Issue #1708: clap's implicit `help` subcommand treats every token
    // after `help` as a subcommand name, so `oxo-flow help --help` exited 2
    // with `error: unrecognized subcommand '--help'`. Every documented help
    // form must exit 0 and print help (not a usage error).
    for args in [
        vec!["help", "--help"],
        vec!["help", "-h"],
        vec!["help", "help", "--help"],
        vec!["help", "run", "--help"],
        vec!["help", "--no-color", "run"],
        vec!["help", "cluster", "logs", "--json"],
        vec!["cluster", "help", "--help"],
        // Issue #1734: global boolean flags between a parent subcommand and
        // `help`, and the `--` separator after `help`.
        vec!["cluster", "--json", "help", "--help"],
        vec!["cluster", "--verbose", "help", "--help"],
        vec!["config", "--json", "help", "--help"],
        vec!["provenance", "--json", "help", "--help"],
        vec!["help", "--", "run"],
        vec!["help", "--", "cluster", "logs"],
    ] {
        let out = oxo_flow_cmd().args(&args).output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "`oxo-flow {}` exited {:?}: {stderr}",
            args.join(" "),
            out.status.code()
        );
        assert!(
            !stderr.contains("unrecognized subcommand"),
            "`oxo-flow {}` must not report an unrecognized subcommand: {stderr}",
            args.join(" ")
        );
        assert!(
            stdout.contains("Usage:"),
            "`oxo-flow {}` must print help text: {stdout}",
            args.join(" ")
        );
    }

    // An unknown subcommand after `help` still fails with clap's own error.
    oxo_flow_cmd()
        .args(["help", "no-such-subcommand"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unrecognized subcommand"));

    // Issue #1734: an unknown flag after `help` is rejected by clap instead
    // of silently printing the top-level banner with exit 0.
    for args in [
        vec!["help", "--weird"],
        vec!["help", "-x"],
        vec!["help", "--", "--weird"],
    ] {
        let out = oxo_flow_cmd().args(&args).output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "`oxo-flow {}` must fail: {stderr}",
            args.join(" ")
        );
        assert!(
            stderr.contains("unrecognized subcommand"),
            "`oxo-flow {}` must report an unrecognized subcommand: {stderr}",
            args.join(" ")
        );
    }

    // Issue #1734: `-q` is not a root flag (only `cluster submit --queue`),
    // so `oxo-flow -q help` reports the same clap error as `-q --help`.
    for args in [vec!["-q", "help"], vec!["-q", "--help"]] {
        let out = oxo_flow_cmd().args(&args).output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "`oxo-flow {}` must fail: {stderr}",
            args.join(" ")
        );
        assert!(
            stderr.contains("unexpected argument '-q'"),
            "`oxo-flow {}` must report `-q` as unexpected: {stderr}",
            args.join(" ")
        );
    }

    // Issue #1734: a value-taking option stops the help walk, so `-q` on
    // `cluster submit` stays the queue option and clap reports the missing
    // positional (not a help rewrite).
    let out = oxo_flow_cmd()
        .args(["cluster", "submit", "-q", "help"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "cluster submit -q help must fail: {stderr}"
    );
    assert!(
        stderr.contains("--queue <QUEUE>"),
        "cluster submit -q help must treat `help` as the missing WORKFLOW, not a help path: {stderr}"
    );
}

// ─── Non-UTF-8 arguments ────────────────────────────────────────────────────

/// The banner pre-scan in main() walks argv with args_os, so arguments
/// with invalid UTF-8 (common in bioinformatics paths) must not panic.
#[cfg(unix)]
#[test]
fn cli_no_panic_on_non_utf8_args() {
    use std::os::unix::ffi::OsStrExt;
    let out = oxo_flow_cmd()
        .arg(std::ffi::OsStr::from_bytes(b"bad-\xff-arg"))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("panicked"),
        "non-UTF-8 args must not panic: {stderr}"
    );
}

// ─── Run log header (print_banner) ─────────────────────────────────────────

/// The banner is interactive-terminal decoration: on redirected stderr
/// (nohup, `> log`, CI) it must be suppressed so captured logs stay clean
/// (issue #433). Version provenance still lands in the run log header.
#[test]
fn cli_run_log_suppresses_banner_on_redirect() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("tiny.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"tiny\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"hello\"\noutput = [\"out.txt\"]\nshell = \"echo hi > {output}\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("Rust-native bioinformatics pipeline engine"),
        "piped stderr should not carry the banner tagline: {stderr}"
    );
    assert!(
        !stderr.contains("https://github.com/Traitome/oxo-flow"),
        "piped stderr should not carry the banner repository URL: {stderr}"
    );
    // Provenance is not lost: the run log header records the engine version.
    let log_path = dir.path().join(".oxo-flow/logs/oxo-flow.log");
    let log = fs::read_to_string(&log_path)
        .unwrap_or_else(|_| panic!("run log missing at {}: {stderr}", log_path.display()));
    assert!(
        log.contains(&format!("oxo-flow: v{}", env!("CARGO_PKG_VERSION"))),
        "run log header should record engine version: {log}"
    );
}

#[test]
fn cli_no_args() {
    // Should print help/error when no subcommand given
    oxo_flow_cmd().assert().failure();
}

// ─── validate subcommand ────────────────────────────────────────────────────

#[test]
fn cli_validate_functional() {
    // Valid cases
    for file in &[
        "examples/gallery/13_simple_variant_calling.oxoflow",
        "examples/gallery/14_paired_experiment_control.oxoflow",
    ] {
        oxo_flow_cmd().args(["validate", file]).assert().success();
    }

    // Error cases
    oxo_flow_cmd()
        .args(["validate", "nonexistent.oxoflow"])
        .assert()
        .failure();

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.oxoflow");
    fs::write(&path, "this is not valid TOML {{").unwrap();

    oxo_flow_cmd()
        .args(["validate", path.to_str().unwrap()])
        .assert()
        .failure();
}

/// Issue #848: `validate` and `dry-run` preflight each rule's declared pixi
/// manifest against the workflow directory (error E019) instead of letting
/// the run discover the absence later. `--as-include` skips the preflight.
#[cfg(unix)]
#[test]
fn cli_validate_and_dry_run_preflight_pixi_manifest_against_workflow_dir() {
    let dir = tempfile::tempdir().unwrap();
    let wf_dir = dir.path().join("wf");
    fs::create_dir_all(wf_dir.join("envs")).unwrap();
    let wf = wf_dir.join("pixi.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"pixi-validate\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"echo x\"\n\n[rules.environment]\npixi = \"envs/pixi.toml\"\n",
    )
    .unwrap();

    // Stub `pixi` so the run-side backend gate is not what fails — this
    // test exercises the manifest preflight, not backend availability.
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let pixi = bin_dir.join("pixi");
    fs::write(&pixi, "#!/bin/sh\nexit 0\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&pixi, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path_env = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    // CWD is the PARENT of the workflow dir: the manifest resolves against
    // the workflow, not the invoking directory.
    oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("PATH", &path_env)
        .assert()
        .failure()
        .stderr(predicate::str::contains("E019"))
        .stderr(predicate::str::contains("envs/pixi.toml"));

    // --as-include skips the preflight: the fragment validates clean.
    oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap(), "--as-include"])
        .current_dir(dir.path())
        .env("PATH", &path_env)
        .assert()
        .success();

    // dry-run fails too, with the human block on stderr.
    oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("PATH", &path_env)
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "pixi manifest declared by pending rules do not exist",
        ));

    // Once the manifest exists, all three surfaces succeed.
    fs::write(wf_dir.join("envs/pixi.toml"), "[project]\nname = \"x\"\n").unwrap();
    oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("PATH", &path_env)
        .assert()
        .success();
    oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("PATH", &path_env)
        .assert()
        .success();
}

// ─── info (catalog metadata) ────────────────────────────────────────────────

/// `info` derives the machine-checkable catalog metadata (metadata.json
/// drift gate) from the workflow file: rule_count, tools (conda YAML stems +
/// container image names), max resources, environment backend distribution,
/// config keys and IO top-level dirs.
#[test]
fn cli_info_derives_catalog_metadata() {
    let output = oxo_flow_cmd()
        .args(["info", "examples/gallery/05_conda_environments.oxoflow"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "info failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("info must emit JSON to stdout by default");
    assert_eq!(meta["name"], "environment-showcase");
    assert_eq!(meta["version"], "1.0.0");
    assert_eq!(meta["rule_count"], 5);
    // conda YAML file stems + docker image names (tag stripped), deduped+sortd
    assert_eq!(
        meta["tools"],
        serde_json::json!(["analysis", "bwa-mem2", "qc"])
    );
    // max over rules; unset threads count as 1 (default semantics)
    assert_eq!(meta["resources"]["max_threads"], 8);
    assert_eq!(meta["resources"]["max_memory"], "16G");
    assert_eq!(
        meta["environments"],
        serde_json::json!({"conda": 2, "docker": 1, "system": 1, "venv": 1})
    );
    assert_eq!(meta["config_keys"], serde_json::json!([]));
    assert_eq!(meta["sample_groups"], serde_json::json!([]));
    assert_eq!(meta["pairs"], serde_json::json!([]));
    assert_eq!(meta["references"], serde_json::json!([]));
    assert_eq!(
        meta["input_dirs"],
        serde_json::json!(["aligned", "data", "qc", "results"])
    );
    assert_eq!(
        meta["output_dirs"],
        serde_json::json!(["aligned", "data", "qc", "results"])
    );
}

/// Sample groups, declared [config] keys and singularity images (a container
/// image form) must all be reflected; engine-injected keys never are.
#[test]
fn cli_info_reports_groups_config_and_singularity_tools() {
    let output = oxo_flow_cmd()
        .args(["info", "examples/gallery/13_simple_variant_calling.oxoflow"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "info failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("info must emit JSON");
    assert_eq!(meta["name"], "simple-variant-calling");
    assert_eq!(
        meta["tools"],
        serde_json::json!(["alignment", "fastp", "gatk", "qc"])
    );
    // Gallery 13 declares the singularity spec on each GATK rule; the
    // counts come from the effective environment per rule (the env_group
    // and defaults paths are covered by the two tests below).
    assert_eq!(
        meta["environments"],
        serde_json::json!({"conda": 3, "singularity": 4})
    );
    // samples_list / pairs_list / samples_* are engine-injected, not catalog.
    assert_eq!(
        meta["config_keys"],
        serde_json::json!(["known_sites", "reference"])
    );
    assert_eq!(meta["sample_groups"][0]["name"], "samples");
    assert_eq!(
        meta["sample_groups"][0]["samples"],
        serde_json::json!(["NA12878", "NA12891", "NA12892"])
    );
    assert_eq!(meta["pairs"], serde_json::json!([]));
    assert_eq!(meta["references"], serde_json::json!([]));
}

/// `[defaults] environment` is the effective environment for a rule with
/// neither a per-rule spec nor an env_group; the catalog reports its backend
/// and tools (`info` uses the same resolver the executor does).
#[test]
fn cli_info_resolves_default_environment() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("defaults_env.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"defaults-env\"\nversion = \"1.0.0\"\n\n[defaults]\nenvironment = { singularity = \"docker://example/img:1.2\" }\n\n[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"echo a > {output}\"\n",
    )
    .unwrap();
    let output = oxo_flow_cmd()
        .args(["info", wf.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "info failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("info must emit JSON");
    assert_eq!(meta["tools"], serde_json::json!(["img"]));
    assert_eq!(meta["environments"], serde_json::json!({"singularity": 1}));
}

/// A rule selecting `[env_groups.<name>]` is cataloged with the group's
/// backend and tools; `info` uses the executor's resolver.
#[test]
fn cli_info_resolves_env_group_environment() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("env_group.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"env-group\"\nversion = \"1.0.0\"\n\n[env_groups.gatk]\nsingularity = \"docker://broadinstitute/gatk:4.5\"\n\n[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"echo a > {output}\"\nenv_group = \"gatk\"\n",
    )
    .unwrap();
    let output = oxo_flow_cmd()
        .args(["info", wf.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "info failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("info must emit JSON");
    assert_eq!(meta["tools"], serde_json::json!(["gatk"]));
    assert_eq!(meta["environments"], serde_json::json!({"singularity": 1}));
}

/// `--format text` prints a human-readable summary; unknown formats and
/// unreadable workflows fail cleanly.
#[test]
fn cli_info_text_format_and_errors() {
    let output = oxo_flow_cmd()
        .args([
            "info",
            "--format",
            "text",
            "examples/gallery/05_conda_environments.oxoflow",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "info --format text failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Workflow: environment-showcase v1.0.0"),
        "{stdout}"
    );
    assert!(stdout.contains("Rules: 5"), "{stdout}");
    assert!(
        stdout.contains("Tools: analysis, bwa-mem2 (bioconda: 2.3), qc"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Environments: conda=2, docker=1, system=1, venv=1"),
        "{stdout}"
    );

    oxo_flow_cmd()
        .args([
            "info",
            "--format",
            "bogus",
            "examples/gallery/05_conda_environments.oxoflow",
        ])
        .assert()
        .failure();

    oxo_flow_cmd()
        .args(["info", "nonexistent.oxoflow"])
        .assert()
        .failure();
}

// ─── dry-run subcommand ─────────────────────────────────────────────────────

#[test]
fn cli_dry_run_simple() {
    // The gallery workflow declares raw FASTQ inputs that are not shipped in
    // the repo; since issue #1646 dry-run refuses a missing required source
    // exactly like `run`, while still rendering the plan.
    oxo_flow_cmd()
        .args([
            "dry-run",
            "examples/gallery/13_simple_variant_calling.oxoflow",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("plan is not runnable"))
        .stderr(predicate::str::contains("required source input"));
}

#[test]
fn cli_dry_run_paired() {
    oxo_flow_cmd()
        .args([
            "dry-run",
            "examples/gallery/14_paired_experiment_control.oxoflow",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("plan is not runnable"))
        .stderr(predicate::str::contains("required source input"));
}

#[test]
fn cli_dry_run_nonexistent() {
    oxo_flow_cmd()
        .args(["dry-run", "nonexistent.oxoflow"])
        .assert()
        .failure();
}

/// dry-run reads the checkpoint (read-only) and predicts the actual
/// incremental plan: protected rules, invalidated rules, and the
/// downstream cascade (issue #66).
/// dry-run's --profile must mirror run's profile semantics: the SAME
/// merge helper fills config keys, so the checkpoint-aware preview sees
/// the same config run executed with — and flags the drift without it.
#[test]
fn cli_dry_run_profile_parity_with_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "t"
version = "1.0"

[config]
mode = "slow"

[[rules]]
name = "step1"
output = ["out.txt"]
shell = "echo {config.mode} {config.extra} > out.txt"
"#,
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("profiles")).unwrap();
    fs::write(
        dir.path().join("profiles/batch.toml"),
        "[config]\nextra = \"X\"\n",
    )
    .unwrap();

    // Run WITH the profile: `extra` is filled in, checkpoint records it.
    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--profile", "batch", "-j", "2"])
        .current_dir(dir.path())
        .assert()
        .success();

    // dry-run WITH the same profile: the merged config matches — all skip.
    let out = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap(), "--profile", "batch"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("[skip: up to date]"), "{stderr}");

    // dry-run WITHOUT the profile: `{config.extra}` is undefined — the H1
    // gate (issue #142) refuses the run instead of executing with the
    // literal placeholder. The merged config difference is no longer
    // previewed as "config changed": it is a hard error.
    let out = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "a workflow referencing {{config.extra}} without the defining profile must be refused"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("extra"),
        "the refusal must name the undefined key: {stderr}"
    );
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "run must apply the same gate: no profile, undefined key, no execution"
    );
}

#[test]
fn cli_run_profile_defaults_reach_rule_execution() {
    // Regression: `run` merged the profile AFTER apply_defaults, so a
    // profile's [defaults] never reached the rules (dry-run was correct).
    // The rule renders {threads} into its output — the executed value
    // must match the profile's (quoted, historically tolerated) threads.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "t"
version = "1.0"
profile_mode = "override"

[defaults]
threads = 1

[[rules]]
name = "step1"
output = ["out.txt"]
shell = "echo {threads} > out.txt"
"#,
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("profiles")).unwrap();
    // Quoted numeric + small enough for the resource pool on any CI box.
    fs::write(
        dir.path().join("profiles/cluster.toml"),
        "[defaults]\nthreads = \"2\"\n",
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--profile", "cluster"])
        .current_dir(dir.path())
        .assert()
        .success();

    let content = fs::read_to_string(dir.path().join("out.txt")).unwrap();
    assert_eq!(
        content, "2\n",
        "profile [defaults] threads must reach the rule"
    );
}

#[test]
fn cli_dry_run_previews_checkpoint_status() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(
        &wf,
        r#"[workflow]
name = "t"
version = "1.0"

[[rules]]
name = "step1"
input = ["in.txt"]
output = ["out1.txt"]
shell = "cp in.txt out1.txt"

[[rules]]
name = "step2"
input = ["out1.txt"]
output = ["out2.txt"]
depends_on = ["step1"]
shell = "cp out1.txt out2.txt"
"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("in.txt"), "data1").unwrap();

    // Run once: both rules complete and the checkpoint records manifests.
    oxo_flow_cmd()
        .arg("run")
        .arg(&wf)
        .arg("-j")
        .arg("2")
        .current_dir(dir.path())
        .assert()
        .success();

    // dry-run: everything protected.
    let out = oxo_flow_cmd()
        .arg("dry-run")
        .arg(&wf)
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("completed: 2"), "{stderr}");
    assert!(
        stderr.matches("[skip: up to date]").count() == 2,
        "{stderr}"
    );

    // Change the input: step1 invalidates, step2 cascades.
    std::fs::write(dir.path().join("in.txt"), "changed data").unwrap();
    let out = oxo_flow_cmd()
        .arg("dry-run")
        .arg(&wf)
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("[run: input changed]"), "{stderr}");
    assert!(stderr.contains("[rerun: downstream of step1]"), "{stderr}");
    assert!(stderr.contains("rerun cascade: step1 → step2"), "{stderr}");

    // --json exposes the same prediction machine-readably.
    let out = oxo_flow_cmd()
        .args(["dry-run", "--json"])
        .arg(&wf)
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let preview = &v["checkpoint_preview"];
    assert_eq!(preview["summary"]["will_run"], 2, "{stdout}");
    assert_eq!(
        preview["plan"][0]["status"], "run-input-changed",
        "{stdout}"
    );
    assert_eq!(preview["plan"][1]["status"], "run-cascaded", "{stdout}");
    assert_eq!(preview["plan"][1]["cascaded_from"], "step1", "{stdout}");
}

/// dry-run --json emits a stable machine-readable plan (schema_version 1):
/// per-rule status/reason/threads/memory/environment/expanded command/
/// inputs/outputs, summary counters, sample groups and pairs — while the
/// human stderr listing stays byte-identical with or without --json (the
/// ecosystem contract: external CIs grep the stderr plan text).
/// Remove the `tracing` timestamp prefix (`<dim>2026-01-02T03:04:05.123Z<reset>`)
/// from every line, so two invocations' stderr can be compared for content
/// rather than for when they ran.
fn strip_log_timestamps(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(|line| {
            // Log lines begin with the dim ANSI code, the RFC 3339 instant,
            // and the reset+space that ends the prefix — OR, since #541
            // disabled ANSI on non-TTY stderr, a bare
            // `RFC3339-instant␣␣LEVEL` prefix. Handle both.
            if line.starts_with("\u{1b}[") {
                return match line.find("\u{1b}[0m ") {
                    Some(end) if line[..end].contains('T') => line[end + 5..].to_string(),
                    _ => line.to_string(),
                };
            }
            // Non-ANSI form: `2026-09-26T19:21:39.602814Z  WARN message`.
            if line.len() > 20
                && line.as_bytes()[4] == b'-'
                && line.contains('T')
                && line.as_bytes()[10] == b'T'
            {
                // Find the level token after the instant.
                if let Some(pos) = line
                    .find("  WARN ")
                    .or_else(|| line.find("  INFO "))
                    .or_else(|| line.find(" ERROR "))
                    .or_else(|| line.find(" DEBUG "))
                {
                    return line[pos + 1..].to_string();
                }
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn cli_dry_run_json_plan_schema() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("plan.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "plan"
version = "1.0.0"

[config]
msg = "hello-json"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2"]

[[pairs]]
pair_id = "p1"
experiment = "S1"
control = "S2"

[[rules]]
name = "step1"
input = ["in.txt"]
output = ["out1.txt"]
shell = "echo {config.msg} > out1.txt"

[[rules]]
name = "step2"
input = ["out1.txt"]
output = ["out2.txt"]
depends_on = ["step1"]
shell = "cp out1.txt out2.txt"
"#,
    )
    .unwrap();
    fs::write(dir.path().join("in.txt"), "data1").unwrap();

    // Complete once so the plan can classify skip vs run.
    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "2"])
        .current_dir(dir.path())
        .assert()
        .success();

    // Invalidate step1: it reruns, step2 cascades downstream.
    fs::write(dir.path().join("in.txt"), "changed data").unwrap();

    let json_out = oxo_flow_cmd()
        .args(["dry-run", "--json", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        json_out.status.success(),
        "{}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let plain_out = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(plain_out.status.success());

    // Human stderr listing is byte-identical with or without --json; only
    // stdout carries the machine payload. Tracing timestamps are clock data,
    // not listing content — two separate processes can never match on them.
    assert_eq!(
        strip_log_timestamps(&json_out.stderr),
        strip_log_timestamps(&plain_out.stderr),
        "--json must not change the human stderr output"
    );
    let stdout = String::from_utf8_lossy(&json_out.stdout);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();

    assert_eq!(v["command"], "dry-run", "{stdout}");
    assert_eq!(v["schema_version"], 1, "{stdout}");
    assert!(v["workflow"].as_str().unwrap().ends_with("plan.oxoflow"));

    let plan = v["plan"].as_array().unwrap();
    assert_eq!(plan.len(), 2, "{stdout}");
    assert_eq!(v["summary"]["total_rules"], plan.len(), "{stdout}");
    assert_eq!(
        v["summary"]["would_execute"].as_u64().unwrap()
            + v["summary"]["will_skip"].as_u64().unwrap(),
        plan.len() as u64,
        "{stdout}"
    );

    // Every plan entry carries the full structured record.
    for entry in plan {
        for key in [
            "name",
            "status",
            "reason",
            "threads",
            "memory",
            "environment",
            "command",
            "inputs",
            "outputs",
            "inputs_expanded",
            "outputs_expanded",
        ] {
            assert!(
                entry.get(key).is_some(),
                "plan entry missing {key}: {entry}"
            );
        }
        let status = entry["status"].as_str().unwrap();
        assert!(
            ["run", "skip", "rerun"].contains(&status),
            "bad status {status}: {entry}"
        );
    }

    // step1: invalidated input reruns; step2: cascaded downstream.
    let p0 = &plan[0];
    assert_eq!(p0["name"], "step1", "{stdout}");
    assert_eq!(p0["status"], "run", "{p0}");
    assert_eq!(p0["reason"], "input changed", "{p0}");
    assert_eq!(
        p0["command"].as_str().unwrap(),
        "echo hello-json > out1.txt",
        "command must be expanded with {{config.*}}: {p0}"
    );
    assert_eq!(p0["inputs"][0], "in.txt", "{p0}");
    assert_eq!(p0["outputs"][0], "out1.txt", "{p0}");
    assert_eq!(
        p0["inputs_expanded"],
        serde_json::json!(["in.txt"]),
        "expanded paths must match the engine's view: {p0}"
    );
    assert_eq!(
        p0["outputs_expanded"],
        serde_json::json!(["out1.txt"]),
        "expanded paths must match the engine's view: {p0}"
    );

    let p1 = &plan[1];
    assert_eq!(p1["name"], "step2", "{stdout}");
    assert_eq!(p1["status"], "rerun", "{p1}");
    assert_eq!(p1["reason"], "downstream of step1", "{p1}");
    assert_eq!(p1["cascaded_from"], "step1", "{p1}");

    // sample_groups + pairs are reported.
    let groups = v["sample_groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{stdout}");
    assert_eq!(groups[0]["name"], "cohort");
    assert_eq!(groups[0]["samples"], serde_json::json!(["S1", "S2"]));
    let pairs = v["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 1, "{stdout}");
    assert_eq!(pairs[0]["pair_id"], "p1");
    assert_eq!(pairs[0]["experiment"], "S1");
    assert_eq!(pairs[0]["control"], "S2");

    // The pre-existing checkpoint_preview contract is preserved.
    assert_eq!(
        v["checkpoint_preview"]["summary"]["will_run"], 2,
        "{stdout}"
    );
}

// ─── graph subcommand ───────────────────────────────────────────────────────

#[test]
fn cli_graph_outputs_dot() {
    oxo_flow_cmd()
        .args([
            "graph",
            "-f",
            "dot",
            "examples/gallery/13_simple_variant_calling.oxoflow",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("digraph"));
}

#[test]
fn cli_graph_nonexistent() {
    oxo_flow_cmd()
        .args(["graph", "nonexistent.oxoflow"])
        .assert()
        .failure();
}

// ─── report subcommand ──────────────────────────────────────────────────────

#[test]
fn cli_report_html() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("report.html");

    oxo_flow_cmd()
        .args([
            "report",
            "examples/gallery/13_simple_variant_calling.oxoflow",
            "-f",
            "html",
            "-o",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();

    assert!(out.exists());
    let content = fs::read_to_string(&out).unwrap();
    assert!(content.contains("html") || content.contains("HTML"));
}

#[test]
fn cli_report_json() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("report.json");

    oxo_flow_cmd()
        .args([
            "report",
            "examples/gallery/13_simple_variant_calling.oxoflow",
            "-f",
            "json",
            "-o",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();

    assert!(out.exists());
    let content = fs::read_to_string(&out).unwrap();
    // JSON report should be valid JSON
    assert!(serde_json::from_str::<serde_json::Value>(&content).is_ok());
}

// ─── report: issue #83 (honesty, determinism, execution truth, XSS) ─────────

/// Write a minimal workflow into a tempdir and return its path.
fn write_workflow(dir: &std::path::Path, body: &str) -> PathBuf {
    let path = dir.join("wf.oxoflow");
    fs::write(
        &path,
        format!("[workflow]\nname = \"test\"\nversion = \"0.1\"\n{body}"),
    )
    .unwrap();
    path
}

#[test]
fn cli_report_list_sections() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );

    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "--list-sections"])
        .assert()
        .success()
        .stdout(predicate::str::contains("universal"))
        .stdout(predicate::str::contains("failure-diagnosis"))
        .stdout(predicate::str::contains("task-summary"));
}

#[test]
fn cli_report_ci_is_deterministic_and_pinned() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );
    let out1 = dir.path().join("r1.json");
    let out2 = dir.path().join("r2.json");

    // --ci pins the timestamp to SOURCE_DATE_EPOCH → byte-identical output
    // across runs (issue #83 P1-4).
    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "-f", "json", "--ci", "-o"])
        .arg(out1.to_str().unwrap())
        .env("SOURCE_DATE_EPOCH", "1600000000")
        .assert()
        .success();
    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "-f", "json", "--ci", "-o"])
        .arg(out2.to_str().unwrap())
        .env("SOURCE_DATE_EPOCH", "1600000000")
        .assert()
        .success();

    let a = fs::read_to_string(&out1).unwrap();
    let b = fs::read_to_string(&out2).unwrap();
    assert_eq!(a, b);
    assert!(
        a.contains("\"schema_version\": 1"),
        "schema_version missing"
    );
    assert!(a.contains("\"command\": \"report\""), "command tag missing");
    assert!(
        a.contains("2020-09-13T12:26:40Z"),
        "SOURCE_DATE_EPOCH not honored"
    );
}

#[test]
fn cli_report_strict_missing_checkpoint_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );

    // Exit code 2 = data source unavailable (issue #83 P1-17).
    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "--strict"])
        .assert()
        .code(2);
}

#[test]
fn cli_report_stdout_dash_and_extension_inference() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );

    // "-o -" targets stdout (issue #83 P2-2).
    let stdout = oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "-f", "json", "-o", "-"])
        .output()
        .unwrap();
    assert!(stdout.status.success());
    let parsed: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&stdout.stdout))
        .expect("stdout must be pure JSON");

    assert_eq!(parsed["command"], "report");

    // Extension inference: -o report.json without -f (issue #83 P2-2).
    let out = dir.path().join("report.json");
    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "-o", out.to_str().unwrap()])
        .assert()
        .success();
    let content = fs::read_to_string(&out).unwrap();
    assert!(serde_json::from_str::<serde_json::Value>(&content).is_ok());
}

// ─── report: resource ledger (issue #1371) ──────────────────────────────────

/// Write a two-rule checkpoint with one fully measured rule (source +
/// I/O + allocation) and one wall-time-only rule.
fn write_resource_checkpoint(dir: &std::path::Path) -> PathBuf {
    let ck_dir = dir.join(".oxo-flow");
    fs::create_dir_all(&ck_dir).unwrap();
    let checkpoint = serde_json::json!({
        "completed_rules": ["hello", "world"],
        "failed_rules": [],
        "benchmarks": {
            "hello": {
                "rule": "hello",
                "wall_time_secs": 10.0,
                "max_memory_mb": 100,
                "cpu_seconds": 5.0,
                "retries": 0
            },
            "world": {"rule": "world", "wall_time_secs": 20.0, "retries": 0}
        },
        "rule_runs": {
            "hello": {"exit_code": 0, "status": "success"},
            "world": {"exit_code": 0, "status": "success"}
        },
        "resource_usage": {
            "hello": {
                "max_rss_bytes": 104857600,
                "io_read_bytes": 4096,
                "io_write_bytes": 2048,
                "scheduler_wait_secs": 3,
                "nodes": 1,
                "cores": 4,
                "source": {
                    "backend": "slurm",
                    "tool": "sacct",
                    "raw_fields": {"MaxRSS": "100M", "TotalCPU": "00:00:05"}
                }
            },
            "world": {
                "source": {"backend": "local", "tool": "sysinfo"}
            }
        }
    });
    let path = ck_dir.join("checkpoint.json");
    fs::write(&path, serde_json::to_string(&checkpoint).unwrap()).unwrap();
    path
}

fn two_rule_workflow(dir: &std::path::Path) -> PathBuf {
    write_workflow(
        dir,
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n\n\
         [[rules]]\nname = \"world\"\nshell = \"echo bye\"\n",
    )
}

#[test]
fn cli_report_resource_ledger_json_unknown_is_not_zero() {
    let dir = tempfile::tempdir().unwrap();
    let wf = two_rule_workflow(dir.path());
    write_resource_checkpoint(dir.path());

    let first = oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "--resource-ledger",
            "-f",
            "json",
            "-o",
            "-",
        ])
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let stdout = String::from_utf8(first.stdout).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout must be pure JSON");

    assert_eq!(parsed["schema"], "oxo-flow.resource-ledger/v1");
    assert_eq!(parsed["rules"].as_array().unwrap().len(), 2);
    let hello = &parsed["rules"][0];
    assert_eq!(hello["rule"], "hello");
    assert_eq!(hello["status"], "completed");
    assert_eq!(hello["wall_time_secs"], 10.0);
    assert_eq!(hello["cpu_seconds"], 5.0);
    assert_eq!(hello["max_rss_bytes"], 104_857_600u64);
    assert_eq!(hello["io_read_bytes"], 4096);
    assert_eq!(hello["scheduler_wait_secs"], 3);
    assert_eq!(hello["source"]["backend"], "slurm");
    assert_eq!(hello["source"]["tool"], "sacct");
    // The second rule reported no CPU/memory/I/O: the fields are absent,
    // never a fabricated zero.
    let world = &parsed["rules"][1];
    assert_eq!(world["wall_time_secs"], 20.0);
    assert!(world.get("cpu_seconds").is_none(), "{world}");
    assert!(world.get("max_rss_bytes").is_none(), "{world}");
    assert!(world.get("io_read_bytes").is_none(), "{world}");
    assert_eq!(world["source"]["backend"], "local");
    // Totals are partial sums with explicit completeness.
    assert_eq!(parsed["run"]["totals"]["wall_time_secs"], 30.0);
    assert_eq!(parsed["run"]["totals"]["wall_time_secs_complete"], true);
    assert_eq!(parsed["run"]["totals"]["cpu_seconds"], 5.0);
    assert_eq!(parsed["run"]["totals"]["cpu_seconds_complete"], false);

    // Identical state renders identical bytes.
    let second = oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "--resource-ledger",
            "-f",
            "json",
            "-o",
            "-",
        ])
        .output()
        .unwrap();
    assert!(second.status.success());
    assert_eq!(stdout, String::from_utf8(second.stdout).unwrap());
}

/// End-to-end collection → checkpoint → ledger, including the runner-up
/// "everything up to date" path (issue #1371 review C1/I4/M5): the earlier
/// CLI tests hand-write checkpoints, so neither the executor's I/O/CPU fold
/// nor `record_run`'s persistence nor the skip marker was exercised.
#[test]
fn cli_run_then_resource_ledger_reflects_collected_measurements() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\noutput = [\"out.txt\"]\n\
         shell = \"sleep 0.5; echo hi > out.txt\"\n",
    );

    let ledger = |dir: &std::path::Path, wf: &std::path::Path| -> serde_json::Value {
        let out = oxo_flow_cmd()
            .args([
                "report",
                wf.to_str().unwrap(),
                "--resource-ledger",
                "-f",
                "json",
                "-o",
                "-",
            ])
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout))
            .expect("stdout must be pure JSON")
    };

    // First run executes the rule.
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );

    let first = ledger(dir.path(), &wf);
    assert_eq!(first["run"]["totals"]["rules_executed"], 1);
    let rule = &first["rules"][0];
    assert_eq!(rule["status"], "completed");
    assert_eq!(rule["source"]["backend"], "local");
    assert_eq!(rule["source"]["tool"], "sysinfo");
    let wall = rule["wall_time_secs"].as_f64().expect("wall time recorded");
    assert!(wall >= 0.4, "wall time {wall}");
    assert!(
        rule["max_rss_bytes"].as_u64().is_some(),
        "the sampled peak RSS must reach the ledger: {rule}"
    );
    assert_eq!(
        rule["source"]["raw_fields"]["sample_interval_ms"], "200",
        "the local source names its method: {rule}"
    );
    // Linux-only I/O source; the fields are present (value may legitimately
    // be 0 for a page-cache write) and the method marker is recorded.
    #[cfg(target_os = "linux")]
    {
        assert!(
            rule.get("io_read_bytes").is_some() && rule.get("io_write_bytes").is_some(),
            "Linux /proc I/O must reach the ledger: {rule}"
        );
        assert_eq!(rule["source"]["raw_fields"]["io_source"], "proc");
    }
    assert!(
        first["run"].get("scheduler_source").is_none(),
        "no raw export → no scheduler side"
    );

    // Second run: outputs are up to date, nothing executes. The ledger must
    // not recycle the first run's measurements (review I4).
    let rerun = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        rerun.status.success(),
        "{}",
        String::from_utf8_lossy(&rerun.stderr)
    );
    let second = ledger(dir.path(), &wf);
    assert_eq!(
        second["run"]["totals"]["rules_executed"], 0,
        "an all-up-to-date run executed nothing: {second}"
    );
    assert_eq!(second["rules"][0]["status"], "skipped");
    assert!(second["rules"][0].get("wall_time_secs").is_none());
    assert!(second["rules"][0].get("max_rss_bytes").is_none());
    assert!(second["run"]["totals"].get("wall_time_secs").is_none());
}

/// Task-7c I-1(a), live: a rule that succeeds in one invocation and then
/// fails on a re-execution must render the FAILED attempt's own timing and
/// measurements — `mark_failed` keeps the old benchmark, so the ledger must
/// not present it as this run's work.
#[test]
fn cli_failed_reexecution_ledger_uses_only_the_failed_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\noutput = [\"out.txt\"]\n\
         shell = \"sleep 0.5; echo hi > out.txt\"\n",
    );
    let ledger = || -> serde_json::Value {
        let out = oxo_flow_cmd()
            .args([
                "report",
                wf.to_str().unwrap(),
                "--resource-ledger",
                "-f",
                "json",
                "-o",
                "-",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout))
            .expect("stdout must be pure JSON")
    };

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let first = ledger();
    let success_wall = first["rules"][0]["wall_time_secs"]
        .as_f64()
        .expect("successful rule measured");
    assert!(success_wall >= 0.4, "{first}");

    // Edit the rule so the checkpoint invalidates it, then fail the
    // re-execution (the old benchmark survives in `benchmarks`).
    write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\noutput = [\"out.txt\"]\nshell = \"exit 9\"\n",
    );
    let rerun = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !rerun.status.success(),
        "the edited rule must fail: {}",
        String::from_utf8_lossy(&rerun.stderr)
    );

    let second = ledger();
    let rule = &second["rules"][0];
    assert_eq!(rule["status"], "failed", "{second}");
    let failed_wall = rule["wall_time_secs"]
        .as_f64()
        .expect("the failed attempt's start/finish pair is a real duration");
    // The failed attempt's own duration comes from its recorded
    // start/finish pair; the surviving success benchmark is a different
    // number and must not be rendered (this is exact, not a timing bound).
    let ck: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    let benchmark_wall = ck["benchmarks"]["hello"]["wall_time_secs"]
        .as_f64()
        .expect("a failed re-execution keeps the earlier success's benchmark");
    assert!(
        (benchmark_wall - success_wall).abs() < 1e-9,
        "the pre-fix ledger rendered the benchmark: {benchmark_wall} vs {success_wall}"
    );
    let started = chrono::DateTime::parse_from_rfc3339(
        ck["rule_runs"]["hello"]["started_at"]
            .as_str()
            .expect("failed attempt start"),
    )
    .unwrap();
    let finished = chrono::DateTime::parse_from_rfc3339(
        ck["rule_runs"]["hello"]["finished_at"]
            .as_str()
            .expect("failed attempt finish"),
    )
    .unwrap();
    let expected_wall = (finished - started).num_milliseconds() as f64 / 1000.0;
    assert_eq!(
        failed_wall, expected_wall,
        "the ledger must render the failed attempt's own duration"
    );
    assert_ne!(
        failed_wall, benchmark_wall,
        "the prior success's benchmark leaked into the failed attempt: {second}"
    );
    assert_eq!(second["run"]["totals"]["rules_executed"], 1, "{second}");
    assert_eq!(
        second["run"]["totals"]["wall_time_secs"].as_f64(),
        Some(failed_wall),
        "totals must describe the failed attempt only: {second}"
    );
    assert_eq!(rule["source"]["backend"], "local", "{rule}");
    assert_eq!(rule["source"]["tool"], "sysinfo", "{rule}");
    assert!(rule.get("recorded_as").is_none(), "{rule}");
}

/// Issue #1371 re-review N1: a subset invocation (`--target`) preserves the
/// other rules' checkpoint work, but the ledger must not claim that work ran
/// in this invocation (benchmarks/timestamps from the earlier run).
#[test]
fn cli_targeted_rerun_ledger_excludes_preserved_completions() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"alpha\"\noutput = [\"alpha.txt\"]\n\
         shell = \"sleep 0.2; echo a > alpha.txt\"\n\n\
         [[rules]]\nname = \"beta\"\noutput = [\"beta.txt\"]\n\
         shell = \"sleep 0.2; echo b > beta.txt\"\n",
    );
    let run = |args: &[&str]| {
        let out = oxo_flow_cmd()
            .args(["run", wf.to_str().unwrap()])
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let ledger = || -> serde_json::Value {
        let out = oxo_flow_cmd()
            .args([
                "report",
                wf.to_str().unwrap(),
                "--resource-ledger",
                "-f",
                "json",
                "-o",
                "-",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout))
            .expect("stdout must be pure JSON")
    };

    // First invocation runs both rules.
    run(&[]);
    let first = ledger();
    assert_eq!(first["run"]["totals"]["rules_executed"], 2, "{first}");

    // Second invocation targets only `beta` and forces it to run.
    run(&["--target", "beta", "--rerun"]);
    let second = ledger();
    assert_eq!(
        second["run"]["totals"]["rules_executed"], 1,
        "only the targeted rule executed in this invocation: {second}"
    );
    let rules = second["rules"].as_array().unwrap();
    let alpha = rules.iter().find(|r| r["rule"] == "alpha").unwrap();
    let beta = rules.iter().find(|r| r["rule"] == "beta").unwrap();
    assert_eq!(alpha["status"], "skipped", "{alpha}");
    assert!(alpha.get("wall_time_secs").is_none(), "{alpha}");
    assert!(alpha.get("max_rss_bytes").is_none(), "{alpha}");
    assert!(
        alpha["source"]["note"]
            .as_str()
            .unwrap_or_default()
            .contains("not executed in this run"),
        "{alpha}"
    );
    assert_eq!(beta["status"], "completed", "{beta}");
    let beta_wall = beta["wall_time_secs"]
        .as_f64()
        .expect("targeted rule executed");
    // Totals describe only this invocation's work (the targeted rule).
    let totals = &second["run"]["totals"];
    assert_eq!(
        totals["wall_time_secs"].as_f64(),
        Some(beta_wall),
        "{totals}"
    );
}

/// Issue #1840: `--resource-ledger` conflicts with the report-only flags are
/// usage errors (exit `1`, like every other report usage error), not clap
/// argument errors (exit `2`). Exit `2` on `report` is reserved for the
/// documented "data source unavailable" contract, so the two must never be
/// conflated.
#[test]
fn cli_report_resource_ledger_conflict_is_a_usage_error_exit_1() {
    let dir = tempfile::tempdir().unwrap();
    let wf = two_rule_workflow(dir.path());
    write_resource_checkpoint(dir.path());

    // `--plan` is a report-only flag: combining it with the ledger is a usage
    // error naming the conflicting flag, and it exits 1 (not clap's 2), with
    // no ledger document on stdout.
    let out = oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "--resource-ledger",
            "--plan",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "an argument conflict is a usage error (exit 1), not clap's exit 2: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--resource-ledger"), "{stderr}");
    assert!(
        stderr.contains("--plan"),
        "the error names the conflict: {stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "a rejected invocation must emit no ledger: {}",
        String::from_utf8_lossy(&out.stdout)
    );

    // `--ai` is the other classic report-only flag.
    let out = oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "--resource-ledger", "--ai"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--ai"), "{stderr}");

    // The format usage error keeps exit 1 too: every report usage error shares
    // one code.
    let out = oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "--resource-ledger",
            "-f",
            "xml",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("-f xml"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Sanity: the conflict check must NOT fire on a legal ledger invocation —
    // a recorded checkpoint renders the ledger (exit 0).
    let out = oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "--resource-ledger",
            "-f",
            "json",
            "-o",
            "-",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "a legal ledger run must still work: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Issue #1840: `--run DIR` with an explicit WORKFLOW is the other
/// argument-level conflict on `report`; it is validated in the handler like
/// the ledger conflicts, so it also exits 1 (usage error) and names both
/// sides of the conflict.
#[test]
fn cli_report_run_with_explicit_workflow_is_a_usage_error_exit_1() {
    let dir = tempfile::tempdir().unwrap();
    let wf = two_rule_workflow(dir.path());

    let out = oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "--run",
            dir.path().to_str().unwrap(),
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "an argument conflict is a usage error (exit 1), not clap's exit 2: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--run"), "{stderr}");
    assert!(stderr.contains("WORKFLOW"), "{stderr}");
}

#[test]
fn cli_report_resource_ledger_csv_has_a_total_row() {
    let dir = tempfile::tempdir().unwrap();
    let wf = two_rule_workflow(dir.path());
    write_resource_checkpoint(dir.path());
    let out = dir.path().join("ledger.csv");

    // No -f: the .csv extension selects CSV.
    oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "--resource-ledger",
            "-o",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();

    let csv = fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = csv.lines().collect();
    assert!(
        lines[0].starts_with(
            "record_type,rule,status,wall_time_secs,cpu_seconds,user_seconds,system_seconds,\
             max_rss_bytes,peak_memory_bytes,io_read_bytes"
        ),
        "{}",
        lines[0]
    );
    assert_eq!(lines.len(), 4, "header + 2 rules + TOTAL");
    // The reserved user/system columns are empty, never a fabricated 0.
    assert!(lines[1].starts_with("rule,hello,completed,10.000,5.000,,,104857600"));
    // task-7c M-4: the scheduler's raw fields travel in CSV too.
    assert!(lines[1].contains("MaxRSS"), "{}", lines[1]);
    let total: Vec<&str> = lines[3].split(',').collect();
    assert_eq!(total[0], "total");
    assert_eq!(total[1], "TOTAL");
    assert_eq!(total[3], "30.000");
    // #1400 appended the four cost-budget columns before `incomplete_metrics`,
    // so the partial-metric list is now the last (29th) column.
    assert!(total[28].contains("cpu_seconds"), "{}", lines[3]);
}

#[test]
fn cli_report_resource_ledger_requires_a_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let wf = two_rule_workflow(dir.path());

    // A ledger is an execution artifact — no checkpoint is a data-source
    // failure (the --strict exit-code contract), not an empty report.
    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "--resource-ledger"])
        .assert()
        .code(2);
}

#[test]
fn cli_report_resource_ledger_csv_rejects_acct_before_reading_it() {
    // Task-7c I-2: CSV cannot carry scheduler totals, reconciliation, or
    // conflicts, so `--acct` used to be validated and then silently
    // discarded. The combination is now a usage error (exit 1) raised
    // BEFORE the export is read — a missing file must not produce the read
    // error.
    let dir = tempfile::tempdir().unwrap();
    let wf = two_rule_workflow(dir.path());
    write_resource_checkpoint(dir.path());
    let missing = dir.path().join("does-not-exist.csv");

    let out = oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "--resource-ledger",
            "-f",
            "csv",
            "--acct",
            missing.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--acct"), "{stderr}");
    assert!(
        stderr.contains("-f json"),
        "the error names the supported format: {stderr}"
    );
    assert!(
        !stderr.contains("failed to read sacct CSV"),
        "the format contract must fail before the file is read: {stderr}"
    );
}

#[test]
fn cli_report_resource_ledger_missing_checkpoint_prints_no_template_info() {
    // Task-7c M-6: a ledger run has no template-level fallback, so the
    // shared loader's "template-level data only" info line is misleading.
    let dir = tempfile::tempdir().unwrap();
    let wf = two_rule_workflow(dir.path());

    let out = oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "--resource-ledger"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("template-level data"),
        "the ledger must not announce a report it will not produce: {stderr}"
    );
    assert!(stderr.contains("No checkpoint found"), "{stderr}");
    assert!(stderr.contains("resource ledger"), "{stderr}");
}

#[test]
fn cli_report_resource_ledger_reconciles_raw_accounting() {
    let dir = tempfile::tempdir().unwrap();
    let wf = two_rule_workflow(dir.path());
    // Both rules must report CPU for the per-rule sum to be comparable;
    // rewrite the checkpoint with a complete CPU side.
    write_resource_checkpoint(dir.path());
    let ck_path = dir.path().join(".oxo-flow/checkpoint.json");
    let mut ck: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&ck_path).unwrap()).unwrap();
    ck["benchmarks"]["world"]["cpu_seconds"] = serde_json::json!(7.0);
    fs::write(&ck_path, serde_json::to_string(&ck).unwrap()).unwrap();

    let acct = dir.path().join("acct.csv");
    // A whole-account export: `unrelated` is not an executed rule of this
    // checkpoint and must be ignored, not folded into the raw totals
    // (issue #1371 review I2).
    fs::write(
        &acct,
        "JobID,JobName,State,Elapsed,CPUTime,MaxRSS\n\
1,hello,COMPLETED,00:00:10,00:05:00,100M\n\
2,world,COMPLETED,00:00:20,00:07:00,\n\
3,unrelated,COMPLETED,01:00:00,09:00:00,64G\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "--resource-ledger",
            "-f",
            "json",
            "-o",
            "-",
            "--acct",
            acct.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&output.stdout))
        .expect("stdout must be pure JSON");

    // Raw elapsed (30 s) agrees with the per-rule sum — the unrelated job's
    // hour is excluded; raw CPU (720 s) does not (12 s) — reported as a
    // conflict naming both numbers and sources.
    assert_eq!(parsed["run"]["scheduler_totals"]["wall_time_secs"], 30.0);
    assert_eq!(parsed["run"]["scheduler_totals"]["cpu_seconds"], 720.0);
    assert_eq!(parsed["run"]["scheduler_source"]["tool"], "sacct-csv");
    assert!(
        parsed["run"]["scheduler_source"]["note"]
            .as_str()
            .unwrap()
            .contains("ignored 1 job name(s) not matched to an executed rule: unrelated"),
        "{}",
        parsed["run"]["scheduler_source"]
    );
    let conflicts = parsed["run"]["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(conflicts[0]["metric"], "cpu_seconds");
    assert_eq!(conflicts[0]["per_rule_total"], 12.0);
    assert_eq!(conflicts[0]["scheduler_total"], 720.0);
    assert_eq!(conflicts[0]["scheduler_source"]["tool"], "sacct-csv");
    // The comparison outcome is self-describing: wall+CPU compared,
    // memory skipped because the raw export leaves one MaxRSS empty.
    let reconciliation = &parsed["run"]["reconciliation"];
    assert_eq!(reconciliation["compared_metrics"][0], "wall_time_secs");
    assert_eq!(reconciliation["compared_metrics"][1], "cpu_seconds");
    assert_eq!(
        reconciliation["note"],
        "1 of 2 compared metric(s) disagree beyond tolerance"
    );
}

/// Issue #1445 L1: a re-execution that dies BEFORE spawning must replace —
/// never inherit — the rule's recorded resources. Before the fix the ledger
/// reported the previous successful attempt's CPU/RSS/source for the failed
/// attempt, and cost accrual priced them.
///
/// The failure is purely environmental (a declared output's parent path is
/// replaced by a regular file, so the executor's pre-spawn `create_dir_all`
/// fails). The workflow text is unchanged, so no rule invalidation hides the
/// stale record — `--rerun` re-executes the rule against its preserved
/// checkpoint entry, the exact re-execution path the audit found broken.
#[test]
fn cli_pre_spawn_failure_clears_previous_attempt_resource_usage() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("reentry.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"reentry\"\nversion = \"1.0.0\"\n\n\
         [resource_budget]\n\
         max_cost = { amount = 10.0, currency = \"USD\", cpu_second_rate = 0.001 }\n\n\
         [[rules]]\nname = \"hello\"\noutput = [\"out/sub/result.txt\"]\n\
         shell = \"mkdir -p out/sub && sleep 1 && echo hi > out/sub/result.txt\"\n",
    )
    .unwrap();

    // First invocation: a measured local execution.
    let first = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );

    // The output parent now exists as a REGULAR FILE: `out/sub` cannot be
    // created, so the re-execution fails before the rule's shell starts —
    // `task.rs` records the failure with `resources: None`.
    fs::remove_dir_all(dir.path().join("out")).unwrap();
    fs::write(dir.path().join("out"), b"not a directory").unwrap();
    let second = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--rerun"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !second.status.success(),
        "the blocked output directory must fail the run: {}",
        String::from_utf8_lossy(&second.stderr)
    );

    let out = oxo_flow_cmd_without_rust_log()
        .args([
            "report",
            wf.to_str().unwrap(),
            "--resource-ledger",
            "-f",
            "json",
            "-o",
            "-",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout))
        .expect("stdout must be pure JSON");
    let hello = parsed["rules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["rule"] == "hello")
        .expect("the failed rule stays in the ledger");
    assert_eq!(hello["status"], "failed");
    assert!(
        hello.get("cpu_seconds").is_none(),
        "the earlier attempt's CPU leaked into the failed attempt: {hello}"
    );
    assert!(
        hello.get("max_rss_bytes").is_none(),
        "the earlier attempt's RSS leaked into the failed attempt: {hello}"
    );
    assert!(
        hello.get("io_read_bytes").is_none() && hello.get("io_write_bytes").is_none(),
        "the earlier attempt's I/O leaked into the failed attempt: {hello}"
    );
    assert_eq!(
        hello["source"]["backend"], "unknown",
        "no source may be inherited from the earlier attempt: {hello}"
    );
    assert!(
        parsed["cost_accrual"]["accrued"].is_null(),
        "missing measurements must make accrual unknown, never price the stale attempt: {}",
        parsed["cost_accrual"]
    );
    assert!(
        parsed["cost_accrual"]["unknown_rules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "hello"),
        "the unmeasured rule must be named: {}",
        parsed["cost_accrual"]
    );
}

#[test]
fn cli_report_md_format() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );
    let out = dir.path().join("report.md");

    oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "-f",
            "md",
            "-o",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();

    let content = fs::read_to_string(&out).unwrap();
    assert!(content.contains("## "), "markdown headings expected");
    assert!(content.contains("| Task |"), "GFM tables expected");
}

#[test]
fn cli_report_xss_escaped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wf.oxoflow");
    // The workflow name is free-form, so the HTML emitter must escape it.
    // Rule NAMES are charset-validated at parse since #523 — a hostile
    // rule name is rejected before any report could render it (asserted
    // below); the escaping routine stays as defense-in-depth.
    fs::write(
        &path,
        "[workflow]\nname = \"evil<script>alert(1)</script>\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"gen\"\nshell = \"echo hi\"\n",
    )
    .unwrap();
    let out = dir.path().join("report.html");

    oxo_flow_cmd()
        .args([
            "report",
            path.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();

    let content = fs::read_to_string(&out).unwrap();
    assert!(
        content.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
        "workflow name must be escaped"
    );
    assert!(
        !content.contains("<script>alert"),
        "raw script tag must not survive"
    );

    // Hostile rule names cannot enter the pipeline at all anymore.
    let hostile = dir.path().join("hostile.oxoflow");
    fs::write(
        &hostile,
        "[workflow]\nname = \"t\"\n\n\
         [[rules]]\nname = \"x<script>alert(2)</script>\"\nshell = \"echo hi\"\n",
    )
    .unwrap();
    oxo_flow_cmd()
        .args([
            "report",
            hostile.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
        ])
        .assert()
        .failure();
}

#[test]
fn cli_report_ai_without_provider_degrades() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );

    // No provider configured: warn and produce the standard report instead
    // of aborting (issue #83 P1-2). HOME is redirected so a user-level
    // ai_config.json cannot leak into the test.
    // HOME is redirected so a user-level ai_config.json cannot leak into
    // the test; the helper strips the provider env vars it cannot know
    // about (previously missed ANTHROPIC_AUTH_TOKEN — issue #465 made the
    // bare Claude key chain discoverable).
    let output = oxo_flow_cmd_without_ai_env()
        .args(["report", wf.to_str().unwrap(), "--ai", "-f", "json"])
        .env("HOME", dir.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "must degrade, not fail");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        serde_json::from_str::<serde_json::Value>(&stdout).is_ok(),
        "stdout must stay pure JSON"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no AI provider"), "must warn on stderr");
}

#[test]
fn cli_report_sections_filter_excludes_task_summary() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wf.oxoflow");
    fs::write(
        &path,
        "[workflow]\nname = \"test\"\nversion = \"0.1\"\n\n\
         [report]\nsections = [\"universal\", \"environment\"]\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    )
    .unwrap();
    let out = dir.path().join("report.html");

    oxo_flow_cmd()
        .args([
            "report",
            path.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();

    let content = fs::read_to_string(&out).unwrap();
    assert!(content.contains("Dashboard"));
    assert!(
        !content.contains("Task Summary"),
        "task-summary must respect the section filter (issue #83 P2-1)"
    );
}

#[test]
fn cli_report_run_then_report_shows_execution_truth() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wf.oxoflow");
    fs::write(
        &path,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo done > hello.txt\"\noutput = [\"hello.txt\"]\n",
    )
    .unwrap();

    // Execute for real, then report from the resulting checkpoint.
    oxo_flow_cmd()
        .args(["run", path.to_str().unwrap()])
        .assert()
        .success();

    let out = dir.path().join("report.json");
    oxo_flow_cmd()
        .args(["report", path.to_str().unwrap(), "-f", "json", "-o"])
        .arg(out.to_str().unwrap())
        .assert()
        .success();

    let content = fs::read_to_string(&out).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["command"], "report");
    assert!(
        parsed["checkpoint_path"]
            .as_str()
            .unwrap()
            .contains("checkpoint.json"),
        "report JSON must carry checkpoint provenance"
    );
    // Execution truth (issue #83 P0-6): the executed command, the output
    // checksum, and success status come from the checkpoint — not config
    // echo.
    assert!(
        content.contains("echo done > hello.txt"),
        "expanded command missing"
    );
    assert!(content.contains("sha256:"), "output checksum missing");
    assert!(content.contains("\"success\""), "execution status missing");
    assert!(
        !content.contains("declared template"),
        "executed rule must not show the fallback label"
    );
}

/// Sampled CPU metering reaches the report (issue #83 P1-13): after a real
/// run of a busy rule, the Benchmarks table carries a CPU column with a
/// measured (non-"-") value.
#[test]
fn cli_report_cpu_column_shows_sampled_value() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wf.oxoflow");
    fs::write(
        &path,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"busy\"\nshell = \"i=0; while [ $i -lt 800000 ]; do i=$((i+1)); done; echo done > busy.txt\"\noutput = [\"busy.txt\"]\n",
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", path.to_str().unwrap()])
        .assert()
        .success();

    let out = dir.path().join("report.json");
    oxo_flow_cmd()
        .args(["report", path.to_str().unwrap(), "-f", "json", "-o"])
        .arg(out.to_str().unwrap())
        .assert()
        .success();

    let content = fs::read_to_string(&out).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
    let bench = parsed["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "benchmarks")
        .unwrap_or_else(|| panic!("no benchmarks section in report JSON"));
    let headers = bench["content"]["headers"].as_array().unwrap();
    assert!(
        headers.iter().any(|h| h == "CPU"),
        "Benchmarks table must carry a CPU column: {headers:?}"
    );
    let busy_row = bench["content"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r[0] == "busy")
        .unwrap_or_else(|| panic!("no busy row in Benchmarks"));
    let cpu_cell = busy_row[3].as_str().unwrap();
    assert_ne!(cpu_cell, "-", "CPU must be measured, got {cpu_cell}");
}

/// A real run's report parses tool outputs from the working directory into
/// the metrics section (issue #83 P1-5): the fake fastp report.json's
/// total_reads must survive into the report JSON.
#[test]
fn cli_report_run_then_report_shows_parsed_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wf.oxoflow");
    fs::write(
        &path,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"qc\"\ninput = [\"fastp.json\"]\noutput = [\"S1.fastp.json\"]\nshell = \"cp fastp.json S1.fastp.json\"\n",
    )
    .unwrap();
    // A fake fastp report.json — the metric values must survive into the
    // report.
    fs::write(
        dir.path().join("fastp.json"),
        r#"{"summary": {"before_filtering": {"total_reads": 123456}, "after_filtering": {"q30_rate": 0.92, "gc_content": 0.45}, "duplication": {"rate": 0.11}}}"#,
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", path.to_str().unwrap()])
        .assert()
        .success();

    let out = dir.path().join("report.json");
    oxo_flow_cmd()
        .args(["report", path.to_str().unwrap(), "-f", "json", "-o"])
        .arg(out.to_str().unwrap())
        .assert()
        .success();

    let content = fs::read_to_string(&out).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
    let metrics = parsed["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "metrics")
        .unwrap_or_else(|| panic!("no metrics section in report JSON"));
    let section_json = serde_json::to_string(metrics).unwrap();
    assert!(
        section_json.contains("total_reads"),
        "metric name missing: {section_json}"
    );
    assert!(
        section_json.contains("123456"),
        "metric value missing: {section_json}"
    );
    assert!(
        section_json.contains("fastp"),
        "tool attribution missing: {section_json}"
    );
}

/// A real run expands named sample groups into `{rule}_{group}_{sample}`
/// instances; the report's sample-matrix must reflect those engine-real
/// names — not an invented `{rule}_{sample}` spelling (issue #83 P1-5
/// review: the matrix used to render all "-").
#[test]
fn cli_report_sample_matrix_matches_named_group_instances() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wf.oxoflow");
    fs::write(
        &path,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\"]\n\n\
         [[rules]]\nname = \"align\"\noutput = [\"out_{sample}.txt\"]\nshell = \"echo hi > out_{sample}.txt\"\n\n\
         [[rules]]\nname = \"call\"\ninput = [\"out_{sample}.txt\"]\nshell = \"exit 1\"\n",
    )
    .unwrap();

    // `--keep-going` runs every expanded instance to completion; the
    // verdict is still non-zero because a REQUIRED rule failed (issue
    // #133 — keep-going changes scheduling, never the verdict). The
    // checkpoint records align's success and call's failure for S1 and S2.
    oxo_flow_cmd()
        .args(["run", "-k", path.to_str().unwrap()])
        .assert()
        .failure();

    let out = dir.path().join("report.json");
    oxo_flow_cmd()
        .args(["report", path.to_str().unwrap(), "-f", "json", "-o"])
        .arg(out.to_str().unwrap())
        .assert()
        .success();

    let content = fs::read_to_string(&out).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
    let matrix = parsed["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "sample-matrix")
        .unwrap_or_else(|| panic!("no sample-matrix section in report JSON"));
    assert_eq!(
        matrix["content"]["headers"],
        serde_json::json!(["Rule", "S1", "S2"])
    );
    let rows: Vec<Vec<String>> = serde_json::from_value(matrix["content"]["rows"].clone()).unwrap();
    assert_eq!(
        rows,
        vec![
            vec![
                "call".to_string(),
                "failed".to_string(),
                "failed".to_string()
            ],
            vec![
                "align".to_string(),
                "success".to_string(),
                "success".to_string()
            ],
        ]
    );
}

// ─── report: WS5 zero-arg discovery, --run/--failed/--plan, templates ──────

/// Zero-arg discovery (issue #83 WS5): after a real run, `report` with no
/// WORKFLOW finds the checkpoint in the current directory, resolves the
/// workflow from its workflow_path, and writes the report next to the
/// checkpoint instead of dumping HTML to stdout.
#[test]
fn cli_report_zero_arg_discovers_after_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo done > hello.txt\"\noutput = [\"hello.txt\"]\n",
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .success();

    let out = oxo_flow_cmd()
        .args(["report"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "zero-arg report failed");
    assert!(
        out.stdout.is_empty(),
        "report body must not go to stdout when auto-discovered: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Report written to"),
        "must print the written path: {stderr}"
    );

    // The report lands in <checkpoint-dir>/.oxo-flow/reports/report-<stamp>.html.
    // (The run itself also snapshots a report-<stamp>.json there — issue #83
    // P1-14 — so count the report command's .html output only.)
    let reports_dir = dir.path().join(".oxo-flow/reports");
    let mut reports: Vec<PathBuf> = fs::read_dir(&reports_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("report-")
                && p.extension().is_some_and(|e| e == "html")
        })
        .collect();
    reports.sort();
    assert_eq!(
        reports.len(),
        1,
        "expected exactly one timestamped HTML report"
    );
    let content = fs::read_to_string(&reports[0]).unwrap();
    assert!(
        content.contains("Dashboard"),
        "report must contain the dashboard section"
    );
    // Execution truth: the report was built from the real checkpoint.
    assert!(
        content.contains("hello.txt"),
        "report must reflect the executed rule output"
    );
}

/// --run DIR discovers both the workflow and the checkpoint in a previous
/// run's workdir, from any current directory.
#[test]
fn cli_report_run_flag_discovers_from_dir() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo done > hello.txt\"\noutput = [\"hello.txt\"]\n",
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .success();

    // Run the report from a different working directory.
    let elsewhere = tempfile::tempdir().unwrap();
    let out = oxo_flow_cmd()
        .args(["report", "--run"])
        .arg(dir.path().to_str().unwrap())
        .current_dir(elsewhere.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "report --run failed");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Report written to"),
        "must print the written path: {stderr}"
    );
    assert!(
        stderr.contains(".oxo-flow/reports/report-"),
        "report must be written next to the run's checkpoint: {stderr}"
    );
    assert!(
        fs::read_dir(dir.path().join(".oxo-flow/reports"))
            .unwrap()
            .next()
            .is_some(),
        "a report file must exist in the run directory"
    );
}

/// --plan produces the template-only (UNRUN) dashboard: no checkpoint is
/// loaded, no "no checkpoint" warning is printed, and no execution-data
/// sections appear.
#[test]
fn cli_report_plan_ignores_execution_data() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["report", "--plan", "-f", "json", "-o", "-"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "--plan report failed");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("No checkpoint"),
        "--plan must not warn about a missing checkpoint: {stderr}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let ids: Vec<&str> = parsed["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert!(
        !ids.contains(&"execution-status"),
        "no checkpoint → no execution-status section: {ids:?}"
    );
    assert!(
        !ids.contains(&"failure-diagnosis"),
        "no failures → no failure-diagnosis section: {ids:?}"
    );
    assert!(
        ids.contains(&"dashboard"),
        "the UNRUN dashboard must still be present: {ids:?}"
    );
}

/// --failed moves the failure-diagnosis section to the front of the report;
/// the plain report keeps the registry order (issue #83 P2-5).
#[test]
fn cli_report_failed_moves_diagnosis_first() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"boom\"\nshell = \"exit 1\"\n",
    )
    .unwrap();

    // -k runs every rule while recording the failure; the verdict is still
    // non-zero (issue #133 — required failures fail the run regardless).
    oxo_flow_cmd()
        .args(["run", "-k", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .failure();

    let section_ids = |args: &[&str]| -> Vec<String> {
        let out = oxo_flow_cmd()
            .args(["report", wf.to_str().unwrap(), "-f", "json", "-o", "-"])
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        let parsed: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout))
            .expect("stdout must be pure JSON");
        parsed["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap().to_string())
            .collect()
    };

    let plain = section_ids(&[]);
    assert_ne!(
        plain.first().map(String::as_str),
        Some("failure-diagnosis"),
        "plain report keeps the registry order: {plain:?}"
    );
    assert!(
        plain.contains(&"failure-diagnosis".to_string()),
        "plain report still carries the diagnosis: {plain:?}"
    );

    let focused = section_ids(&["--failed"]);
    assert_eq!(
        focused.first().map(String::as_str),
        Some("failure-diagnosis"),
        "--failed must lead with the diagnosis: {focused:?}"
    );
    assert_eq!(
        focused[1..],
        plain[..]
            .iter()
            .filter(|id| *id != "failure-diagnosis")
            .cloned()
            .collect::<Vec<_>>(),
        "rest of the order stays stable: {focused:?}"
    );
}

/// [report].template pointing at a Tera file renders the report through it
/// (issue #83 P0-9). Template variables are Tera-autoescaped exactly like
/// the built-in template — a hostile workflow name must not render raw
/// HTML into a shareable report.
#[test]
fn cli_report_template_renders_custom_marker() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("custom.tera"),
        "<html><body><h1>CUSTOM-MARKER-42 {{ title }}</h1></body></html>",
    )
    .unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"evil<script>alert(1)</script>\"\nversion = \"0.1\"\n\n\
         [report]\ntemplate = \"custom.tera\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    )
    .unwrap();
    let out = dir.path().join("report.html");

    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "-o", out.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .success();

    let content = fs::read_to_string(&out).unwrap();
    assert!(
        content.contains("CUSTOM-MARKER-42"),
        "custom template must render: {content}"
    );
    assert!(
        content.contains("evil&lt;script&gt;alert(1)"),
        "template variables must be escaped: {content}"
    );
    assert!(
        !content.contains("<script>alert(1)"),
        "raw script must not survive template rendering: {content}"
    );
}

/// --workdir must steer checkpoint resolution even with an explicit
/// WORKFLOW (issue #68 semantics, regressed in the WS5 discovery work):
/// the checkpoint is read from DIR/.oxo-flow/checkpoint.json, not the
/// workflow's directory.
#[test]
fn cli_report_workdir_steers_checkpoint_with_explicit_workflow() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo done > hello.txt\"\noutput = [\"hello.txt\"]\n",
    )
    .unwrap();
    let workdir = dir.path().join("work");
    fs::create_dir(&workdir).unwrap();

    // Run with an explicit workdir so the checkpoint lives there.
    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-d", workdir.to_str().unwrap()])
        .assert()
        .success();
    assert!(workdir.join(".oxo-flow/checkpoint.json").exists());

    let out = dir.path().join("report.json");
    let report = oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "--workdir",
            workdir.to_str().unwrap(),
            "-f",
            "json",
            "-o",
        ])
        .arg(out.to_str().unwrap())
        .output()
        .unwrap();
    assert!(report.status.success());
    let stderr = String::from_utf8_lossy(&report.stderr);
    assert!(
        !stderr.contains("No checkpoint"),
        "--workdir must locate the checkpoint: {stderr}"
    );
    let content = fs::read_to_string(&out).unwrap();
    assert!(
        content.contains("hello.txt"),
        "execution truth from the --workdir checkpoint missing: {content}"
    );
    assert!(
        content.contains("\"success\""),
        "execution status missing: {content}"
    );
}

/// [report].template applies to HTML output only (issue #83 P0-9): with
/// -f json the template is skipped with a stderr note — never rendered, so
/// even a broken template cannot warn or exit 2 (--strict) for a format
/// that would not use it.
#[test]
fn cli_report_template_skipped_for_json_with_note() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("custom.tera"), "<h1>{{ title }}</h1>").unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [report]\ntemplate = \"custom.tera\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "-f", "json", "-o", "-"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("template applies to HTML output only"),
        "must note that templates apply to HTML only: {stderr}"
    );
    assert!(
        !stderr.contains("template render failed"),
        "must not render for json: {stderr}"
    );
    assert!(
        serde_json::from_str::<serde_json::Value>(&String::from_utf8_lossy(&out.stdout)).is_ok(),
        "stdout must stay pure JSON"
    );

    // Broken template + -f json + --strict: exit 0 — the template is never
    // rendered, and the run provides the checkpoint --strict needs.
    let broken = dir.path().join("broken.oxoflow");
    fs::write(
        &broken,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [report]\ntemplate = \"missing.tera\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    )
    .unwrap();
    oxo_flow_cmd()
        .args(["run", broken.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .success();

    let out2 = oxo_flow_cmd()
        .args([
            "report",
            broken.to_str().unwrap(),
            "-f",
            "json",
            "--strict",
            "-o",
            "-",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out2.status.success(),
        "json never renders the template — a broken one must not fail: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert!(
        !String::from_utf8_lossy(&out2.stderr).contains("template render failed"),
        "no fallback warning expected for json"
    );
}

/// --run DIR with a workflow but no checkpoint degrades to a template-level
/// report with the standard warning; --run DIR with nothing at all fails
/// with the friendly discovery error.
#[test]
fn cli_report_run_flag_friendly_when_no_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    )
    .unwrap();

    let degraded = oxo_flow_cmd()
        .args(["report", "--run"])
        .arg(dir.path().to_str().unwrap())
        .output()
        .unwrap();
    assert!(
        degraded.status.success(),
        "missing checkpoint must degrade, not fail: {}",
        String::from_utf8_lossy(&degraded.stderr)
    );
    let stderr = String::from_utf8_lossy(&degraded.stderr);
    assert!(
        stderr.contains("No checkpoint found"),
        "must warn about the missing checkpoint: {stderr}"
    );
    assert!(
        dir.path().join(".oxo-flow/reports").exists(),
        "the degraded report must still be written next to the run dir"
    );

    // --run DIR with no workflow and no checkpoint: friendly error that
    // points at --plan and an explicit WORKFLOW.
    let empty = tempfile::tempdir().unwrap();
    let out = oxo_flow_cmd()
        .args(["report", "--run"])
        .arg(empty.path().to_str().unwrap())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no workflow found"), "{stderr}");
    assert!(stderr.contains("--plan"), "{stderr}");
}

/// Zero-arg discovery without any prior run: the unique .oxoflow in the
/// current directory is found and the UNRUN dashboard is reported (no
/// execution data).
#[test]
fn cli_report_zero_arg_discovers_unrun_workflow() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["report"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "zero-arg discovery failed");
    assert!(
        out.stdout.is_empty(),
        "auto-discovered report must not hit stdout"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("No checkpoint found"),
        "must note the missing checkpoint: {stderr}"
    );
    assert!(
        stderr.contains("Report written to"),
        "must print the written path: {stderr}"
    );

    let reports: Vec<PathBuf> = fs::read_dir(dir.path().join(".oxo-flow/reports"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(reports.len(), 1);
    let content = fs::read_to_string(&reports[0]).unwrap();
    assert!(
        content.contains("0 executed"),
        "UNRUN dashboard must say 0 executed: {content}"
    );
    assert!(
        !content.contains("All tasks completed"),
        "must not claim completion without a checkpoint: {content}"
    );
}

/// A broken [report].template falls back to the default renderer with a
/// warning (exit 0), or exit 2 under --strict.
#[test]
fn cli_report_template_broken_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [report]\ntemplate = \"missing.tera\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    )
    .unwrap();
    let out = dir.path().join("report.html");

    let fallback = oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "-o", out.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        fallback.status.success(),
        "broken template must degrade, not fail"
    );
    let stderr = String::from_utf8_lossy(&fallback.stderr);
    assert!(
        stderr.contains("template render failed — falling back to the default renderer"),
        "must warn on stderr: {stderr}"
    );
    let content = fs::read_to_string(&out).unwrap();
    assert!(
        content.contains("Dashboard"),
        "fallback must produce the default renderer's HTML"
    );

    // --strict: exit 2 = unsupported/absent report configuration.
    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "--strict"])
        .current_dir(dir.path())
        .assert()
        .code(2);
}

/// --init-template scaffolds the built-in Tera template and refuses to
/// overwrite an existing file.
#[test]
fn cli_report_init_template_writes_and_refuses_overwrite() {
    let dir = tempfile::tempdir().unwrap();

    let first = oxo_flow_cmd()
        .args(["report", "--init-template"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(first.status.success(), "init-template failed");
    let template = dir.path().join("report-template.tera");
    assert!(template.exists());
    let content = fs::read_to_string(&template).unwrap();
    assert!(
        content.contains("{{ title }}") && content.contains("Generated by oxo-flow"),
        "scaffold must be the built-in Tera template"
    );

    let second = oxo_flow_cmd()
        .args(["report", "--init-template"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !second.status.success(),
        "second init-template must refuse to overwrite"
    );
    assert_eq!(second.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("refusing to overwrite"),
        "must explain the refusal"
    );
}

/// --list-templates lists the built-in template name and notes where custom
/// templates come from — with no workflow involved.
#[test]
fn cli_report_list_templates() {
    let dir = tempfile::tempdir().unwrap();
    let out = oxo_flow_cmd()
        .args(["report", "--list-templates"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "report.html  built-in default\n"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("[report].template"),
        "must point at [report].template as the custom-template source"
    );
}

/// --list-sections needs no workflow file at all: it must succeed in an
/// empty directory (issue #83 P2-7).
#[test]
fn cli_report_list_sections_without_workflow() {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        fs::read_dir(dir.path()).unwrap().next().is_none(),
        "the tempdir must be empty"
    );
    oxo_flow_cmd()
        .args(["report", "--list-sections"])
        .current_dir(dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("universal"))
        .stdout(predicate::str::contains("failure-diagnosis"))
        .stdout(predicate::str::contains("task-summary"));
}

/// Zero-arg discovery with several .oxoflow files in the directory must
/// refuse rather than silently pick one.
#[test]
fn cli_report_ambiguous_directory_errors() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.oxoflow", "b.oxoflow"] {
        fs::write(
            dir.path().join(name),
            "[workflow]\nname = \"x\"\nversion = \"0.1\"\n",
        )
        .unwrap();
    }
    let out = oxo_flow_cmd()
        .args(["report"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("multiple .oxoflow files found"),
        "must demand an explicit WORKFLOW"
    );
}

// ─── env subcommand ─────────────────────────────────────────────────────────

#[test]
fn cli_env_list() {
    oxo_flow_cmd().args(["env", "list"]).assert().success();
}

/// `env gc --min-age-days` defaults to 90 (issue #975): runs in other
/// workdirs sharing the store are invisible to checkpoint discovery, so the
/// age gate is their only protection and must stay well above a 14-day gap.
#[test]
fn cli_env_gc_min_age_defaults_to_90() {
    let out = oxo_flow_cmd()
        .args(["env", "gc", "--help"])
        .output()
        .unwrap();
    let help = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        help.contains("[default: 90]"),
        "env gc --min-age-days must default to 90, got:\n{help}"
    );
}

// ─── init subcommand ────────────────────────────────────────────────────────

#[test]
fn cli_init_creates_project() {
    let dir = tempfile::tempdir().unwrap();
    let project_dir = dir.path().join("my-test-pipeline");

    oxo_flow_cmd()
        .args([
            "init",
            "my-test-pipeline",
            "-d",
            project_dir.to_str().unwrap(),
        ])
        .assert()
        .success();

    // Verify project structure
    assert!(project_dir.exists());
    assert!(project_dir.join("my-test-pipeline.oxoflow").exists());
    assert!(project_dir.join("envs").exists());
    assert!(project_dir.join("scripts").exists());
    assert!(project_dir.join(".gitignore").exists());

    // Verify workflow content
    let wf = fs::read_to_string(project_dir.join("my-test-pipeline.oxoflow")).unwrap();
    assert!(wf.contains("my-test-pipeline"));
    assert!(wf.contains("[workflow]"));
}

#[test]
fn cli_init_refuses_to_clobber_existing_workflow() {
    // A real-user disaster class: re-running init in an existing project
    // used to silently overwrite the workflow file, destroying manual
    // edits. It must refuse without --force, keep every existing file,
    // and only honor --force as an explicit overwrite.
    let dir = tempfile::tempdir().unwrap();
    let project_dir = dir.path().join("demo");

    oxo_flow_cmd()
        .args(["init", "demo", "-d", project_dir.to_str().unwrap()])
        .assert()
        .success();

    let wf_path = project_dir.join("demo.oxoflow");
    fs::write(&wf_path, "# USER EDIT — precious\n").unwrap();
    fs::write(project_dir.join("envs/example.yaml"), "# custom env\n").unwrap();

    oxo_flow_cmd()
        .args(["init", "demo", "-d", project_dir.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicates::str::contains("already exists"));

    assert_eq!(
        fs::read_to_string(&wf_path).unwrap(),
        "# USER EDIT — precious\n",
        "re-init must not clobber the workflow file"
    );
    assert_eq!(
        fs::read_to_string(project_dir.join("envs/example.yaml")).unwrap(),
        "# custom env\n",
        "re-init must keep existing starter files"
    );

    oxo_flow_cmd()
        .args([
            "init",
            "demo",
            "-d",
            project_dir.to_str().unwrap(),
            "--force",
        ])
        .assert()
        .success();
    let wf = fs::read_to_string(&wf_path).unwrap();
    assert!(
        wf.contains("[workflow]") && !wf.contains("USER EDIT"),
        "--force regenerates the scaffold"
    );
}

/// The gallery is embedded in the binary (issue #76): `template` must work
/// from an arbitrary directory with no repo checkout around — the binary
/// lives in target/, CWD is a temp dir, so filesystem discovery would fail.
#[test]
fn cli_template_gallery_works_without_repo_checkout() {
    let dir = tempfile::tempdir().unwrap();

    // Listing
    let out = oxo_flow_cmd()
        .arg("template")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("01_hello_world") && stderr.contains("07_wgs_germline"),
        "gallery listing should come from the binary: {stderr}"
    );

    // Applying by exact stem
    oxo_flow_cmd()
        .args(["template", "01_hello_world"])
        .current_dir(dir.path())
        .assert()
        .success();
    let wf = fs::read_to_string(dir.path().join("hello_world.oxoflow")).unwrap();
    assert!(wf.contains("[workflow]"), "template content is embedded");
    assert!(
        wf.contains("name = \"hello_world\""),
        "workflow name is substituted from the stem"
    );

    // Applying by descriptive name (stem without the numeric prefix) in a
    // subdirectory
    let sub = dir.path().join("sub");
    fs::create_dir_all(&sub).unwrap();
    oxo_flow_cmd()
        .args(["template", "parallel_samples", "-o", sub.to_str().unwrap()])
        .assert()
        .success();
    assert!(sub.join("parallel_samples.oxoflow").exists());

    // Unknown template still errors cleanly.
    oxo_flow_cmd()
        .args(["template", "no_such_template"])
        .current_dir(dir.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));

    // Issue #1707: a partial suffix is not an alias. `rnaseq` used to
    // silently generate the single-cell template; now it is refused with the
    // stems it is near.
    oxo_flow_cmd()
        .args(["template", "rnaseq"])
        .current_dir(dir.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"))
        .stderr(predicate::str::contains("did you mean"))
        .stderr(predicate::str::contains("09_single_cell_rnaseq"));
    assert!(!dir.path().join("rnaseq.oxoflow").exists());
}

// ─── clean subcommand ───────────────────────────────────────────────────────

#[test]
fn cli_clean_dry_run() {
    oxo_flow_cmd()
        .args([
            "clean",
            "examples/gallery/13_simple_variant_calling.oxoflow",
            "-n",
        ])
        .assert()
        .success();
}
// ─── completions subcommand ─────────────────────────────────────────────────

#[test]
fn cli_completions_functional() {
    for shell in &["bash", "zsh", "fish"] {
        oxo_flow_cmd()
            .args(["completions", shell])
            .assert()
            .success();
    }

    oxo_flow_cmd()
        .args(["completions", "invalid_shell"])
        .assert()
        .failure();
}

// ─── oxo-flow-web binary ────────────────────────────────────────────────────

#[test]
fn web_binary_exists() {
    // Verify the web binary was built AND answers its CLI contract — merely
    // constructing a Command asserts nothing about the binary.
    oxo_flow_web_cmd()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("oxo-flow-web"))
        .stdout(predicate::str::contains("--mode"));
}

// ─── Gallery workflow CLI tests ─────────────────────────────────────────────

#[test]
fn cli_validate_all_gallery_workflows() {
    let gallery_dir = "examples/gallery";
    let entries: Vec<_> = fs::read_dir(gallery_dir)
        .expect("gallery directory should exist")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "oxoflow"))
        .collect();

    assert!(
        entries.len() >= 8,
        "expected at least 8 gallery workflows, found {}",
        entries.len()
    );

    for entry in &entries {
        let path = entry.path();
        oxo_flow_cmd()
            .args(["validate", path.to_str().unwrap()])
            .assert()
            .success()
            .stderr(predicate::str::contains("✓"));
    }
}

#[test]
fn cli_dryrun_gallery_file_pipeline() {
    oxo_flow_cmd()
        .args(["dry-run", "examples/gallery/02_file_pipeline.oxoflow"])
        .assert()
        .success()
        .stderr(predicate::str::contains("would run: 3"))
        .stderr(predicate::str::contains("generate_data"))
        .stderr(predicate::str::contains("summarize"));
}

#[test]
fn cli_graph_gallery_rnaseq() {
    oxo_flow_cmd()
        .args([
            "graph",
            "-f",
            "dot",
            "examples/gallery/06_rnaseq_quantification.oxoflow",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("digraph"))
        .stdout(predicate::str::contains("fastp_trim"))
        .stdout(predicate::str::contains("multiqc"));
}

#[test]
fn cli_lint_gallery_wgs_germline() {
    oxo_flow_cmd()
        .args(["lint", "examples/gallery/07_wgs_germline.oxoflow"])
        .assert()
        .success();
}

// ─── Export CLI tests ───────────────────────────────────────────────────────

#[test]
fn cli_export_docker() {
    oxo_flow_cmd()
        .args([
            "export",
            "examples/gallery/01_hello_world.oxoflow",
            "-f",
            "docker",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("FROM"));
}

#[test]
fn cli_export_singularity() {
    oxo_flow_cmd()
        .args([
            "export",
            "examples/gallery/01_hello_world.oxoflow",
            "-f",
            "singularity",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("Bootstrap"));
}

#[test]
fn cli_export_toml() {
    oxo_flow_cmd()
        .args([
            "export",
            "examples/gallery/01_hello_world.oxoflow",
            "-f",
            "toml",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("[workflow]"));
}

#[test]
fn cli_export_compose() {
    oxo_flow_cmd()
        .args([
            "export",
            "examples/gallery/01_hello_world.oxoflow",
            "-f",
            "compose",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("version: \"3.8\""))
        .stdout(predicate::str::contains("services:"));
}

#[test]
fn cli_export_compose_to_file() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("compose.yml");

    oxo_flow_cmd()
        .args([
            "export",
            "examples/gallery/01_hello_world.oxoflow",
            "-f",
            "compose",
            "-o",
            out.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("Exported compose"));

    let content = fs::read_to_string(&out).unwrap();
    assert!(content.contains("version: \"3.8\""));
    // C10: the command names the actual exported workflow file — the old
    // hardcoded "workflow.oxoflow" made the exported stack fail to start
    // (the image ENTRYPOINT already carries `oxo-flow run`).
    assert!(
        content.contains("command: [\"01_hello_world.oxoflow\"]"),
        "{content}"
    );
}

// ─── Debug CLI tests ────────────────────────────────────────────────────────

#[test]
fn cli_debug_command() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("test.oxoflow");
    fs::write(
        &workflow,
        r#"
[workflow]
name = "debug-test"
version = "1.0.0"

[[rules]]
name = "step1"
input = ["input.txt"]
output = ["output.txt"]
shell = "cat {input} > {output}"
threads = 4
memory = "8G"
description = "Copy input to output"
tags = ["test", "debug"]
"#,
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["debug", workflow.to_str().unwrap()])
        .output()
        .expect("failed to run debug command");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "debug command failed: {}", stderr);
    assert!(stderr.contains("step1"), "should show rule name");
    assert!(stderr.contains("cat"), "should show shell command");
}

#[test]
fn cli_debug_specific_rule() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("test.oxoflow");
    fs::write(
        &workflow,
        r#"
[workflow]
name = "debug-test"
version = "1.0.0"

[[rules]]
name = "step1"
input = ["input.txt"]
output = ["mid.txt"]
shell = "cat input.txt > mid.txt"

[[rules]]
name = "step2"
input = ["mid.txt"]
output = ["output.txt"]
shell = "cat mid.txt > output.txt"
"#,
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["debug", workflow.to_str().unwrap(), "-r", "step2"])
        .output()
        .expect("failed to run debug command");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success());
    assert!(stderr.contains("step2"));
    // Should only show step2, not step1
    assert!(stderr.contains("Debugging 1 rules"));
}

#[test]
fn cli_run_fails_fast_when_rule_exceeds_max_memory() {
    // A rule declaring more memory than the explicit --max-memory cap can never
    // be scheduled. The run must fail up front with a clear message and must NOT
    // execute the earlier, feasible rule (no wasted work).
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("test.oxoflow");
    fs::write(
        &workflow,
        r#"
[workflow]
name = "budget-test"
version = "1.0.0"

[[rules]]
name = "cheap_first"
output = ["a.txt"]
shell = "echo did-real-work > a.txt"

[[rules]]
name = "hungry_second"
input = ["a.txt"]
output = ["b.txt"]
shell = "echo hello > b.txt"
memory = "8G"
"#,
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .current_dir(dir.path())
        .args(["run", workflow.to_str().unwrap(), "--max-memory", "100"])
        .output()
        .expect("failed to run command");

    assert!(
        !output.status.success(),
        "run should fail when a rule exceeds the memory budget"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("hungry_second") && stderr.contains("--max-memory"),
        "error should name the breaching rule and the cap: {stderr}"
    );
    assert!(
        !dir.path().join("a.txt").exists(),
        "no rules should have run; cheap_first must not have produced a.txt"
    );
}

// ─── Cluster CLI tests ──────────────────────────────────────────────────────

#[test]
fn cli_cluster_submit() {
    let tmp = tempfile::tempdir().unwrap();
    let output_dir = tmp.path().join("cluster_scripts");
    oxo_flow_cmd()
        .args([
            "cluster",
            "submit",
            "examples/gallery/02_file_pipeline.oxoflow",
            "-b",
            "slurm",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("Generating slurm job scripts"))
        .stderr(predicate::str::contains("scripts written to"));

    // Verify scripts were created
    assert!(output_dir.exists());
    let scripts: Vec<_> = fs::read_dir(&output_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "sh"))
        .collect();
    assert!(
        scripts.len() >= 3,
        "expected at least 3 cluster scripts, found {}",
        scripts.len()
    );
}

#[test]
fn cli_cluster_status() {
    // Test that cluster status command executes squeue
    // On systems with SLURM: command succeeds with squeue output
    // On systems without SLURM: command fails with squeue error
    let output = oxo_flow_cmd()
        .args(["cluster", "status", "-b", "slurm"])
        .output()
        .expect("Failed to execute command");

    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let combined = format!("{}{}", stderr, stdout);

    // Verify that squeue is mentioned in either stdout or stderr
    assert!(
        combined.contains("squeue"),
        "Expected 'squeue' in output, got stdout: {}, stderr: {}",
        stdout,
        stderr
    );
}

#[test]
fn cli_cluster_cancel_no_ids() {
    // job_ids is clap-enforced as required, so omitting it is a usage
    // error (exit code 2), matching `cluster logs` with a missing JOB_ID.
    oxo_flow_cmd()
        .args(["cluster", "cancel", "-b", "slurm"])
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains(
            "required arguments were not provided",
        ));
}

// ─── Status subcommand ───────────────────────────────────────────────────────

#[test]
fn cli_status_valid_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("checkpoint.json");

    // Create a valid checkpoint JSON
    let json = r#"{
        "completed_rules": ["step_a", "step_b"],
        "failed_rules": [],
        "benchmarks": {
            "step_a": {"rule": "step_a", "wall_time_secs": 1.23, "max_memory_mb": null, "cpu_seconds": null},
            "step_b": {"rule": "step_b", "wall_time_secs": 2.45, "max_memory_mb": null, "cpu_seconds": null}
        }
    }"#;
    fs::write(&checkpoint, json).unwrap();

    oxo_flow_cmd()
        .args(["status", checkpoint.to_str().unwrap()])
        .assert()
        .success()
        .stderr(predicate::str::contains("step_a"))
        .stderr(predicate::str::contains("step_b"));
}

#[test]
fn cli_status_invalid_checkpoint() {
    oxo_flow_cmd()
        .args(["status", "nonexistent_checkpoint.json"])
        .assert()
        .failure();
}

#[test]
fn cli_status_defaults_to_workdir_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let flow_dir = dir.path().join(".oxo-flow");
    fs::create_dir_all(&flow_dir).unwrap();
    fs::write(
        flow_dir.join("checkpoint.json"),
        r#"{
            "completed_rules": ["step_a"],
            "failed_rules": [],
            "benchmarks": {
                "step_a": {"rule": "step_a", "wall_time_secs": 1.23, "max_memory_mb": null, "cpu_seconds": null}
            }
        }"#,
    )
    .unwrap();

    oxo_flow_cmd()
        .current_dir(dir.path())
        .args(["status"])
        .assert()
        .success()
        .stderr(predicate::str::contains("step_a"));
}

#[test]
fn cli_status_missing_default_checkpoint_fails() {
    let dir = tempfile::tempdir().unwrap();

    oxo_flow_cmd()
        .current_dir(dir.path())
        .args(["status"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(".oxo-flow/checkpoint.json"));
}

#[test]
fn cli_status_timing_slowest_first_with_total() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("checkpoint.json");
    fs::write(
        &checkpoint,
        r#"{
            "completed_rules": ["step_fast", "step_slow"],
            "failed_rules": [],
            "benchmarks": {
                "step_fast": {"rule": "step_fast", "wall_time_secs": 1.0, "max_memory_mb": null, "cpu_seconds": null},
                "step_slow": {"rule": "step_slow", "wall_time_secs": 9.5, "max_memory_mb": null, "cpu_seconds": null}
            }
        }"#,
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["status", checkpoint.to_str().unwrap(), "--timing"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Rule timings"))
        .stderr(predicate::str::contains("total 10.5s"))
        .stderr(predicate::function(|s: &str| {
            s.find("step_slow (9.5s)")
                .is_some_and(|slow| s.find("step_fast (1.0s)").is_some_and(|fast| slow < fast))
        }));
}

#[test]
fn cli_status_timing_limit_truncates() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("checkpoint.json");
    fs::write(
        &checkpoint,
        r#"{
            "completed_rules": ["step_fast", "step_mid", "step_slow"],
            "failed_rules": [],
            "benchmarks": {
                "step_fast": {"rule": "step_fast", "wall_time_secs": 1.0, "max_memory_mb": null, "cpu_seconds": null},
                "step_mid": {"rule": "step_mid", "wall_time_secs": 5.0, "max_memory_mb": null, "cpu_seconds": null},
                "step_slow": {"rule": "step_slow", "wall_time_secs": 9.5, "max_memory_mb": null, "cpu_seconds": null}
            }
        }"#,
    )
    .unwrap();

    oxo_flow_cmd()
        .args([
            "status",
            checkpoint.to_str().unwrap(),
            "--timing",
            "-n",
            "2",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("step_slow (9.5s)"))
        .stderr(predicate::str::contains("step_mid (5.0s)"))
        .stderr(predicate::str::contains("step_fast").not());
}

#[test]
fn cli_status_json_includes_timings() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("checkpoint.json");
    fs::write(
        &checkpoint,
        r#"{
            "completed_rules": ["step_fast", "step_slow"],
            "failed_rules": [],
            "benchmarks": {
                "step_fast": {"rule": "step_fast", "wall_time_secs": 1.0, "max_memory_mb": null, "cpu_seconds": null},
                "step_slow": {"rule": "step_slow", "wall_time_secs": 9.5, "max_memory_mb": null, "cpu_seconds": null}
            }
        }"#,
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["status", checkpoint.to_str().unwrap(), "--timing", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"timings\""))
        .stdout(predicate::str::contains("\"step_slow\": 9.5"))
        .stdout(predicate::str::contains("\"total_time_secs\": 10.5"));
}

#[test]
fn cli_status_limit_requires_timing() {
    // Clap-level constraint violations exit 2 with clap's diagnostic and no
    // JSON (documented in commands/status.md and commands/run.md); the
    // checkpoint-level failures exit 1 with the `CHECKPOINT` envelope.
    let out = oxo_flow_cmd()
        .args(["status", "checkpoint.json", "-n", "5"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "a clap argument error exits 2: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--timing"), "{stderr}");
    assert!(out.stdout.is_empty(), "no JSON document is emitted");
}

// ─── License subcommand ──────────────────────────────────────────────────────

#[test]
fn cli_license_status() {
    oxo_flow_cmd()
        .args(["license"])
        .assert()
        .success()
        .stdout(predicate::str::contains("License status:"));
}

#[test]
fn cli_license_invalid_path_fails() {
    oxo_flow_cmd()
        .args(["license", "/nonexistent/license.lic"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("License verification failed"));
}

#[test]
fn cli_license_status_json_emits_machine_readable_object() {
    // `license --json` must not be a silent no-op: status mode emits a
    // single JSON object with a `valid` boolean on stdout.
    let output = oxo_flow_cmd()
        .args(["license", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let parsed: serde_json::Value = serde_json::from_slice(&output)
        .expect("license --json stdout must be a single JSON document");
    assert!(parsed.get("valid").and_then(|v| v.as_bool()).is_some());
}

// ─── Config subcommand ───────────────────────────────────────────────────────

#[test]
fn cli_config_show() {
    oxo_flow_cmd()
        .args([
            "config",
            "show",
            "examples/gallery/13_simple_variant_calling.oxoflow",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("Name:"));
}

#[test]
fn cli_config_stats() {
    oxo_flow_cmd()
        .args([
            "config",
            "stats",
            "examples/gallery/13_simple_variant_calling.oxoflow",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("Rules:"))
        .stderr(predicate::str::contains("Dependencies:"));
}

#[test]
fn cli_config_stats_gallery_multiomics() {
    oxo_flow_cmd()
        .args([
            "config",
            "stats",
            "examples/gallery/08_multiomics_integration.oxoflow",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("Parallel groups:"));
}

// ─── Diff subcommand ─────────────────────────────────────────────────────────

#[test]
fn cli_diff_identical_workflows() {
    // The diff is the command's result: stdout, exit 0 when identical.
    oxo_flow_cmd()
        .args([
            "diff",
            "examples/gallery/13_simple_variant_calling.oxoflow",
            "examples/gallery/13_simple_variant_calling.oxoflow",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("identical"));
}

#[test]
fn cli_diff_different_workflows() {
    // A diff with differences exits non-zero like `diff(1)`, and the human
    // diff belongs on stdout (audit finding: stderr + always exit 0).
    oxo_flow_cmd()
        .args([
            "diff",
            "examples/gallery/13_simple_variant_calling.oxoflow",
            "examples/gallery/14_paired_experiment_control.oxoflow",
        ])
        .assert()
        .failure()
        .stdout(predicate::str::contains("difference"));
}

#[test]
fn cli_diff_nonexistent_workflow() {
    oxo_flow_cmd()
        .args([
            "diff",
            "examples/gallery/13_simple_variant_calling.oxoflow",
            "nonexistent.oxoflow",
        ])
        .assert()
        .failure();
}

// ─── Format subcommand ───────────────────────────────────────────────────────

#[test]
fn cli_format_outputs_canonical_toml() {
    // In-place default (rustfmt/black convention): formatting writes the file
    // and no longer prints canonical TOML to stdout.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("f.oxoflow");
    fs::write(&src, "[workflow]\nname = \"fmt-e2e\"\nversion = \"0.1.0\"\n\n[[rules]]\nname = \"step1\"\nshell = \"echo hi\"\n").unwrap();

    oxo_flow_cmd()
        .args(["format", src.to_str().unwrap()])
        .assert()
        .success();

    let content = fs::read_to_string(&src).unwrap();
    assert!(content.contains("[workflow]"));

    // Convergence: the file now passes `--check` (F-1 — the formatter no
    // longer emits parser-injected derived keys, so formatting twice is a
    // fixed point).
    oxo_flow_cmd()
        .args(["format", src.to_str().unwrap(), "--check"])
        .assert()
        .success();
}

#[test]
fn cli_format_save_to_file() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.oxoflow");
    fs::write(&src, "[workflow]\nname = \"fmt-e2e\"\nversion = \"0.1.0\"\n\n[[rules]]\nname = \"step1\"\nshell = \"echo hi\"\n").unwrap();
    let out = dir.path().join("formatted.oxoflow");

    oxo_flow_cmd()
        .args(["format", src.to_str().unwrap(), "-o", out.to_str().unwrap()])
        .assert()
        .success();

    assert!(out.exists());
    let content = fs::read_to_string(&out).unwrap();
    assert!(content.contains("[workflow]"));
    // Input is untouched when `-o` is given.
    let original = fs::read_to_string(&src).unwrap();
    assert!(original.contains("name = \"fmt-e2e\""));
}

// ─── Touch subcommand ────────────────────────────────────────────────────────

#[test]
fn cli_touch_command_success() {
    // Touch on the hello world example (no actual output files exist, should succeed anyway)
    oxo_flow_cmd()
        .args(["touch", "examples/gallery/01_hello_world.oxoflow"])
        .assert()
        .success();
}

// ─── Env subcommand: extended ────────────────────────────────────────────────

#[test]
fn cli_env_check_no_workflow() {
    // Without a workflow, reports global backend availability
    oxo_flow_cmd()
        .args(["env", "check"])
        .assert()
        .success()
        .stderr(
            predicate::str::contains("conda")
                .or(predicate::str::contains("docker"))
                .or(predicate::str::contains("venv")),
        );
}

#[test]
fn cli_env_check_with_simple_workflow() {
    // Workflow with no special environments — all checks should pass or warn
    oxo_flow_cmd()
        .args(["env", "check", "examples/gallery/01_hello_world.oxoflow"])
        .assert()
        .success();
}

/// A rule's `pixi = "envs/pixi.toml"` is relative to the WORKFLOW, so
/// `env check` run from any CWD must find a manifest that sits next to the
/// workflow (and still fail for a genuinely missing one).
#[cfg(unix)]
#[test]
fn cli_env_check_resolves_pixi_manifest_against_the_workflow_dir() {
    let dir = tempfile::tempdir().unwrap();
    let wf_dir = dir.path().join("wf");
    fs::create_dir_all(wf_dir.join("envs")).unwrap();
    fs::write(wf_dir.join("envs/pixi.toml"), "[project]\nname = \"x\"\n").unwrap();
    let wf = wf_dir.join("pixi.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"pixi-check\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"echo x\"\n\n[rules.environment]\npixi = \"envs/pixi.toml\"\n",
    )
    .unwrap();

    // Stub `pixi` so the backend-availability gate passes on machines without
    // pixi installed; the manifest check is what this test exercises.
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let pixi = bin_dir.join("pixi");
    fs::write(&pixi, "#!/bin/sh\nexit 0\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&pixi, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path_env = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    // CWD is the PARENT of the workflow dir: "envs/pixi.toml" does not exist
    // relative to the process, only relative to the workflow.
    oxo_flow_cmd()
        .args(["env", "check", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("PATH", &path_env)
        .assert()
        .success();

    // A manifest that exists only in the process CWD must NOT satisfy the
    // check: the resolution base is the workflow, not where the CLI runs.
    fs::create_dir_all(dir.path().join("envs")).unwrap();
    fs::rename(
        wf_dir.join("envs/pixi.toml"),
        dir.path().join("envs/pixi.toml"),
    )
    .unwrap();
    oxo_flow_cmd()
        .args(["env", "check", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("PATH", &path_env)
        .assert()
        .failure()
        .stderr(predicate::str::contains("pixi manifest"));
}

// ─── Run subcommand ──────────────────────────────────────────────────────────

#[test]
fn cli_run_echo_hello_world() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("hello.oxoflow");
    let output_file = dir.path().join("greeting.txt");

    fs::write(
        &workflow,
        format!(
            r#"
[workflow]
name = "hello-run"
version = "1.0.0"

[[rules]]
name = "greet"
output = ["{output}"]
shell = "echo 'Hello, oxo-flow!' > {output}"
"#,
            output = output_file.to_str().unwrap()
        ),
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", workflow.to_str().unwrap()])
        .assert()
        .success()
        .stderr(predicate::str::contains("greet"));

    assert!(output_file.exists());
    let content = fs::read_to_string(&output_file).unwrap();
    assert!(content.contains("Hello, oxo-flow!"));
}

#[test]
fn cli_run_serial_three_step_pipeline() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("serial.oxoflow");
    let step1_out = dir.path().join("step1.txt");
    let step2_out = dir.path().join("step2.txt");
    let step3_out = dir.path().join("step3.txt");

    fs::write(
        &workflow,
        format!(
            r#"
[workflow]
name = "serial-pipeline"
version = "1.0.0"

[[rules]]
name = "step1"
output = ["{s1}"]
shell = "echo 'line1' > {s1}"

[[rules]]
name = "step2"
input = ["{s1}"]
output = ["{s2}"]
shell = "cat {s1} > {s2} && echo 'line2' >> {s2}"

[[rules]]
name = "step3"
input = ["{s2}"]
output = ["{s3}"]
shell = "cat {s2} > {s3} && echo 'line3' >> {s3}"
"#,
            s1 = step1_out.to_str().unwrap(),
            s2 = step2_out.to_str().unwrap(),
            s3 = step3_out.to_str().unwrap(),
        ),
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", workflow.to_str().unwrap()])
        .assert()
        .success();

    assert!(step3_out.exists());
    let content = fs::read_to_string(&step3_out).unwrap();
    assert!(content.contains("line1"));
    assert!(content.contains("line2"));
    assert!(content.contains("line3"));
}

#[test]
fn cli_run_with_target_rule() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("targeted.oxoflow");
    let out_a = dir.path().join("a.txt");
    let out_b = dir.path().join("b.txt");
    let out_c = dir.path().join("c.txt");

    fs::write(
        &workflow,
        format!(
            r#"
[workflow]
name = "targeted"
version = "1.0.0"

[[rules]]
name = "step_a"
output = ["{a}"]
shell = "echo 'A' > {a}"

[[rules]]
name = "step_b"
input = ["{a}"]
output = ["{b}"]
shell = "cat {a} > {b} && echo 'B' >> {b}"

[[rules]]
name = "step_c"
input = ["{b}"]
output = ["{c}"]
shell = "cat {b} > {c} && echo 'C' >> {c}"
"#,
            a = out_a.to_str().unwrap(),
            b = out_b.to_str().unwrap(),
            c = out_c.to_str().unwrap(),
        ),
    )
    .unwrap();

    // Run with target step_b only (should execute step_a + step_b but NOT step_c)
    oxo_flow_cmd()
        .args(["run", workflow.to_str().unwrap(), "-t", "step_b"])
        .assert()
        .success();

    assert!(out_a.exists(), "step_a output should exist");
    assert!(out_b.exists(), "step_b output should exist");
    assert!(
        !out_c.exists(),
        "step_c should not run when targeting step_b"
    );
}

#[test]
fn cli_run_parallel_independent_steps() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("parallel.oxoflow");
    let out_a = dir.path().join("pa.txt");
    let out_b = dir.path().join("pb.txt");
    let out_c = dir.path().join("pc.txt");
    let out_merge = dir.path().join("merged.txt");

    fs::write(
        &workflow,
        format!(
            r#"
[workflow]
name = "parallel-pipeline"
version = "1.0.0"

[[rules]]
name = "branch_a"
output = ["{a}"]
shell = "echo 'alpha' > {a}"

[[rules]]
name = "branch_b"
output = ["{b}"]
shell = "echo 'beta' > {b}"

[[rules]]
name = "branch_c"
output = ["{c}"]
shell = "echo 'gamma' > {c}"

[[rules]]
name = "merge_all"
input = ["{a}", "{b}", "{c}"]
output = ["{m}"]
shell = "cat {a} {b} {c} > {m}"
"#,
            a = out_a.to_str().unwrap(),
            b = out_b.to_str().unwrap(),
            c = out_c.to_str().unwrap(),
            m = out_merge.to_str().unwrap(),
        ),
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", workflow.to_str().unwrap(), "-j", "3"])
        .assert()
        .success();

    assert!(out_merge.exists());
    let content = fs::read_to_string(&out_merge).unwrap();
    assert!(content.contains("alpha"));
    assert!(content.contains("beta"));
    assert!(content.contains("gamma"));
}

#[test]
fn cli_run_keep_going_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("keep_going.oxoflow");
    let out_ok = dir.path().join("ok.txt");

    fs::write(
        &workflow,
        format!(
            r#"
[workflow]
name = "keep-going"
version = "1.0.0"

[[rules]]
name = "fail_step"
output = ["will_not_exist.txt"]
shell = "exit 1"

[[rules]]
name = "ok_step"
output = ["{ok}"]
shell = "echo 'I ran despite the failure' > {ok}"
"#,
            ok = out_ok.to_str().unwrap(),
        ),
    )
    .unwrap();

    // With --keep-going the ok step should still run even though fail_step fails
    let output = oxo_flow_cmd()
        .args(["run", workflow.to_str().unwrap(), "-k"])
        .output()
        .expect("failed to run");

    // The verdict stays non-zero: keep-going changes scheduling, never the
    // verdict (issue #133) — required failures must fail the run.
    assert!(
        !output.status.success(),
        "keep-going must still exit non-zero when a required rule failed"
    );
    // Stderr mentions the failure + the consolidated summary.
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("fail_step") || stderr.contains("failed") || stderr.contains("✗"),
        "should mention the failed rule in stderr"
    );
    // --keep-going must print a consolidated end-of-run failure summary naming the
    // failed rule, so it is not lost in interleaved output on large pipelines.
    assert!(
        stderr.contains("Failed rules:"),
        "keep-going should print a 'Failed rules:' summary, got:\n{stderr}"
    );
    let summary = stderr
        .split("Failed rules:")
        .nth(1)
        .expect("summary section present");
    assert!(
        summary.contains("fail_step"),
        "failure summary should name the failed rule, got:\n{stderr}"
    );
}

#[test]
fn cli_run_nontty_emits_plain_progress_lines() {
    // assert_cmd runs the binary with a piped (non-terminal) stderr, so the
    // indicatif progress bar is hidden. The run must fall back to plain per-rule
    // log lines instead of going silent between the DAG listing and the summary.
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("progress.oxoflow");
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");

    fs::write(
        &workflow,
        format!(
            r#"
[workflow]
name = "nontty-progress"
version = "1.0.0"

[[rules]]
name = "make_a"
output = ["{a}"]
shell = "echo a > {a}"

[[rules]]
name = "make_b"
input = ["{a}"]
output = ["{b}"]
shell = "cat {a} > {b}"
"#,
            a = a.to_str().unwrap(),
            b = b.to_str().unwrap(),
        ),
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", workflow.to_str().unwrap(), "-j", "1"])
        .output()
        .expect("failed to run");

    assert!(output.status.success(), "run should succeed");
    let stderr = String::from_utf8_lossy(&output.stderr);
    // Per-rule "Running:" lines only exist on the non-TTY fallback path.
    assert!(
        stderr.contains("Running:") && stderr.contains("make_a") && stderr.contains("make_b"),
        "non-TTY run should emit plain per-rule progress lines, got:\n{stderr}"
    );
    assert!(
        stderr.contains("Done:"),
        "run should print a completion summary, got:\n{stderr}"
    );
}

#[test]
fn cli_run_bioinformatics_qc_pipeline() {
    // Simulate a FastQC → trimming → alignment QC pipeline using echo/wc/sort
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("qc.oxoflow");

    // Create simulated input FASTQ-like files
    let raw_r1 = dir.path().join("sample_R1.fastq");
    let raw_r2 = dir.path().join("sample_R2.fastq");
    fs::write(
        &raw_r1,
        "@SEQ_001\nACGT\n+\nIIII\n@SEQ_002\nTTTT\n+\nIIII\n",
    )
    .unwrap();
    fs::write(
        &raw_r2,
        "@SEQ_001\nTGCA\n+\nIIII\n@SEQ_002\nAAAA\n+\nIIII\n",
    )
    .unwrap();

    let qc_report = dir.path().join("qc_report.txt");
    let trim_r1 = dir.path().join("trimmed_R1.fastq");
    let stats = dir.path().join("stats.txt");

    fs::write(
        &workflow,
        format!(
            r#"
[workflow]
name = "qc-pipeline"
version = "1.0.0"
description = "Simulate QC pipeline with standard Unix tools"

[defaults]
threads = 1
memory = "1G"

[[rules]]
name = "fastqc_check"
input = ["{r1}", "{r2}"]
output = ["{qc}"]
shell = "wc -l {r1} {r2} > {qc} && echo 'QC complete' >> {qc}"

[[rules]]
name = "trim_reads"
input = ["{r1}"]
output = ["{trim}"]
shell = "grep -v '^+' {r1} | grep -v '^I' > {trim}"

[[rules]]
name = "alignment_stats"
input = ["{trim}", "{qc}"]
output = ["{stats}"]
shell = "wc -c {trim} > {stats} && cat {qc} >> {stats}"
"#,
            r1 = raw_r1.to_str().unwrap(),
            r2 = raw_r2.to_str().unwrap(),
            qc = qc_report.to_str().unwrap(),
            trim = trim_r1.to_str().unwrap(),
            stats = stats.to_str().unwrap(),
        ),
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", workflow.to_str().unwrap()])
        .assert()
        .success();

    assert!(stats.exists());
}

#[test]
fn cli_run_config_variable_substitution() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("config_vars.oxoflow");
    let output = dir.path().join("result.txt");

    fs::write(
        &workflow,
        format!(
            r#"
[workflow]
name = "config-vars"
version = "1.0.0"

[config]
sample_name = "PATIENT_001"
project = "ONCOLOGY"

[[rules]]
name = "write_metadata"
output = ["{out}"]
shell = "echo 'Sample: {{config.sample_name}} Project: {{config.project}}' > {out}"
"#,
            out = output.to_str().unwrap(),
        ),
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", workflow.to_str().unwrap()])
        .assert()
        .success();

    assert!(output.exists());
    let content = fs::read_to_string(&output).unwrap();
    assert!(content.contains("PATIENT_001"));
    assert!(content.contains("ONCOLOGY"));
}

// ─── dry-run extended tests ──────────────────────────────────────────────────

#[test]
fn cli_dry_run_with_target_rule() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("dryrun_target.oxoflow");

    fs::write(
        &workflow,
        r#"
[workflow]
name = "dryrun-target"
version = "1.0.0"

[[rules]]
name = "step_a"
output = ["a.txt"]
shell = "echo A"

[[rules]]
name = "step_b"
input = ["a.txt"]
output = ["b.txt"]
shell = "echo B"

[[rules]]
name = "step_c"
input = ["b.txt"]
output = ["c.txt"]
shell = "echo C"
"#,
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["dry-run", workflow.to_str().unwrap(), "-t", "step_b"])
        .assert()
        .success()
        .stderr(predicate::str::contains("would run: 2"))
        .stderr(predicate::str::contains("step_a"))
        .stderr(predicate::str::contains("step_b"));
}

#[test]
fn cli_dry_run_targeted_does_not_prune_meta_when_rules() {
    // Issue #299 regression: `-t` planning re-evaluated `when` clauses with
    // an empty metadata context, so meta-bearing gates — and every gate-less
    // rule downstream of them — were falsely pruned as "when-gated false"
    // (live: the mag workflow's targeted runs were unusable). #293's
    // per-instance meta baking fixed the verdicts; these assertions pin it.
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("meta.tsv"),
        "pair_id\texperiment\treads_2\nP1\tS1\tS1_2.fq.gz\nP2\tS2\t\n",
    )
    .unwrap();

    let write_wf = |reads_sheet: &str, path: &std::path::Path| {
        fs::write(
            path,
            format!(
                r#"[workflow]
name = "repro299"
version = "1.0.0"
metadata_file = "meta.tsv"

[config]
reads_sheet = "{reads_sheet}"

[[pairs]]
pair_id = "P1"
experiment = "S1"

[[pairs]]
pair_id = "P2"
experiment = "S2"

[[rules]]
name = "prep"
output = ["{{pair_id}}/reads_1.fq.gz"]
shell = "mkdir -p {{pair_id}} && touch {{output[0]}}"

[[rules]]
name = "megahit"
input = ["{{pair_id}}/reads_1.fq.gz"]
output = ["{{pair_id}}/contigs.fa"]
when = "config.reads_sheet == '' || {{meta.reads_2}} != ''"
shell = "touch {{output[0]}}"

[[rules]]
name = "multiqc"
input = ["{{pair_id}}/contigs.fa"]
output = ["report/{{pair_id}}.txt"]
shell = "touch {{output[0]}}"
"#
            ),
        )
        .unwrap();
    };
    let empty_sheet = dir.path().join("empty_sheet.oxoflow");
    write_wf("", &empty_sheet);
    let with_sheet = dir.path().join("with_sheet.oxoflow");
    write_wf("sheet.tsv", &with_sheet);

    // Empty sheet: `config.reads_sheet == ''` decides — BOTH megahit
    // instances are live, and the gate-less multiqc must survive targeting.
    for target in ["megahit", "multiqc"] {
        oxo_flow_cmd()
            .args(["dry-run", empty_sheet.to_str().unwrap(), "-t", target])
            .assert()
            .success()
            .stderr(predicate::str::contains("when-gated false").not())
            .stderr(predicate::str::contains("prep_P1"))
            .stderr(predicate::str::contains("prep_P2"));
    }
    oxo_flow_cmd()
        .args(["dry-run", empty_sheet.to_str().unwrap(), "-t", "megahit"])
        .assert()
        .success()
        .stderr(predicate::str::contains("megahit_P1"))
        .stderr(predicate::str::contains("megahit_P2"));

    // Reads sheet set: the meta disjunct decides per instance — P1 (reads_2
    // non-empty) stays, P2 (empty cell) is genuinely gated at expansion, so
    // megahit_P2 never enters the DAG. multiqc_P2 stays LISTED (it has no
    // gate of its own; its missing input is surfaced as a readiness warning,
    // a separate semantic from #299's false pruning).
    oxo_flow_cmd()
        .args(["dry-run", with_sheet.to_str().unwrap(), "-t", "megahit"])
        .assert()
        .success()
        .stderr(predicate::str::contains("megahit_P1"))
        .stderr(predicate::str::contains("megahit_P2").not());
    oxo_flow_cmd()
        .args(["dry-run", with_sheet.to_str().unwrap(), "-t", "multiqc"])
        .assert()
        .success()
        .stderr(predicate::str::contains("when-gated false").not())
        .stderr(predicate::str::contains("multiqc_P1"))
        .stderr(predicate::str::contains("megahit_P2").not());
}

#[test]
fn cli_dry_run_shows_thread_and_env_info() {
    // Missing gallery raw inputs make the plan non-runnable (issue #1646),
    // but the rule listing still renders its thread/env metadata.
    oxo_flow_cmd()
        .args(["dry-run", "examples/gallery/07_wgs_germline.oxoflow"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("threads="))
        .stderr(predicate::str::contains("plan is not runnable"));
}

// ─── Graph subcommand: additional formats ────────────────────────────────────

#[test]
fn cli_graph_ascii_format() {
    oxo_flow_cmd()
        .args([
            "graph",
            "-f",
            "ascii",
            "examples/gallery/02_file_pipeline.oxoflow",
        ])
        .assert()
        .success();
}

#[test]
fn cli_graph_tree_format() {
    oxo_flow_cmd()
        .args([
            "graph",
            "-f",
            "tree",
            "examples/gallery/06_rnaseq_quantification.oxoflow",
        ])
        .assert()
        .success();
}

#[test]
fn cli_graph_dot_clustered_format() {
    oxo_flow_cmd()
        .args([
            "graph",
            "-f",
            "dot-clustered",
            "examples/gallery/08_multiomics_integration.oxoflow",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("digraph").or(predicate::str::contains("subgraph")));
}

#[test]
fn cli_graph_save_to_file() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("graph.dot");

    oxo_flow_cmd()
        .args([
            "graph",
            "-f",
            "dot",
            "-o",
            out.to_str().unwrap(),
            "examples/gallery/07_wgs_germline.oxoflow",
        ])
        .assert()
        .success();

    assert!(out.exists());
    let content = fs::read_to_string(&out).unwrap();
    assert!(content.contains("digraph"));
}

// ─── Cluster subcommand: additional backends ─────────────────────────────────

#[test]
fn cli_cluster_submit_pbs_backend() {
    let tmp = tempfile::tempdir().unwrap();
    let output_dir = tmp.path().join("pbs_scripts");

    oxo_flow_cmd()
        .args([
            "cluster",
            "submit",
            "examples/gallery/02_file_pipeline.oxoflow",
            "-b",
            "pbs",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("pbs"));
}

#[test]
fn cli_cluster_submit_sge_backend() {
    let tmp = tempfile::tempdir().unwrap();
    let output_dir = tmp.path().join("sge_scripts");

    oxo_flow_cmd()
        .args([
            "cluster",
            "submit",
            "examples/gallery/02_file_pipeline.oxoflow",
            "-b",
            "sge",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("sge"));
}

#[test]
fn cli_cluster_submit_lsf_dependencies_use_double_quotes() {
    // The LSF -w dependency string must live inside DOUBLE quotes in the
    // generated submit.sh — single quotes would keep ${JOB_IDS[..]}
    // literal and the chain would silently never chain (live-caught on
    // tx-ubuntu's mock bsub).
    let tmp = tempfile::tempdir().unwrap();
    let output_dir = tmp.path().join("lsf_scripts");

    oxo_flow_cmd()
        .args([
            "cluster",
            "submit",
            "examples/gallery/02_file_pipeline.oxoflow",
            "-b",
            "lsf",
            "-o",
            output_dir.to_str().unwrap(),
            "--with-dependencies",
        ])
        .assert()
        .success();

    let submit = fs::read_to_string(output_dir.join("submit.sh")).unwrap();
    assert!(
        submit.contains("oxo_submit -w \"ended(${JOB_IDS["),
        "LSF dependency line must use double quotes:\n{submit}"
    );
    assert!(!submit.contains("-w 'ended("), "{submit}");
}

#[test]
fn cli_cluster_submit_with_queue_and_account() {
    let tmp = tempfile::tempdir().unwrap();
    let output_dir = tmp.path().join("cluster_queue_scripts");

    oxo_flow_cmd()
        .args([
            "cluster",
            "submit",
            "examples/gallery/01_hello_world.oxoflow",
            "-b",
            "slurm",
            "-q",
            "bioinformatics",
            "-a",
            "genomics-lab",
            "-o",
            output_dir.to_str().unwrap(),
        ])
        .assert()
        .success();
}

// ─── Export subcommand ───────────────────────────────────────────────────────

#[test]
fn cli_export_docker_to_file() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("Dockerfile");

    oxo_flow_cmd()
        .args([
            "export",
            "examples/gallery/07_wgs_germline.oxoflow",
            "-f",
            "docker",
            "-o",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();

    assert!(out.exists());
    let content = fs::read_to_string(&out).unwrap();
    assert!(content.contains("FROM"));
}

#[test]
fn cli_export_singularity_to_file() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("Singularity.def");

    oxo_flow_cmd()
        .args([
            "export",
            "examples/gallery/07_wgs_germline.oxoflow",
            "-f",
            "singularity",
            "-o",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();

    assert!(out.exists());
    let content = fs::read_to_string(&out).unwrap();
    assert!(content.contains("Bootstrap"));
}

// ─── Global flags ────────────────────────────────────────────────────────────

#[test]
fn cli_verbose_flag_produces_debug_output() {
    oxo_flow_cmd()
        .args([
            "--verbose",
            "validate",
            "examples/gallery/13_simple_variant_calling.oxoflow",
        ])
        .assert()
        .success();
}

/// `--quiet` promises "non-essential output only", so a run must drop its
/// human narration (DAG list, progress, summary) — while the archived run log
/// keeps it, because that file is an artifact, not console noise.
#[test]
fn cli_quiet_suppresses_run_narration_but_keeps_the_run_log() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("quiet.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"quiet\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"step\"\noutput = [\"out.txt\"]\nshell = \"echo done > {output}\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--quiet"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "quiet run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("DAG:"),
        "quiet mode must not print the DAG list:\n{stderr}"
    );
    assert!(
        !stderr.contains("Done:"),
        "quiet mode must not print the run summary:\n{stderr}"
    );

    let log = fs::read_to_string(dir.path().join(".oxo-flow/logs/oxo-flow.log")).unwrap();
    assert!(
        log.contains("Running:") && log.contains("Done:"),
        "the archived run log must keep the narration --quiet only silences the console:\n{log}"
    );
    // Issue #1691: the console copy of the remaining run chatter is dropped
    // too — the Info preamble, the structured execution-event JSON lines, and
    // the Report snapshot confirmation — while the log keeps the events and
    // the snapshot file is still written.
    for noise in [
        "Using workflow file:",
        "\"event\":\"workflow_started\"",
        "\"event\":\"rule_completed\"",
        "\"event\":\"workflow_completed\"",
        "Report snapshot:",
    ] {
        assert!(
            !stderr.contains(noise),
            "quiet mode must not print {noise:?} to the console:\n{stderr}"
        );
    }
    assert!(
        log.contains("\"event\":\"workflow_started\"")
            && log.contains("\"event\":\"rule_completed\"")
            && log.contains("\"event\":\"workflow_completed\""),
        "the archived run log must keep the execution events under --quiet:\n{log}"
    );
    let reports = fs::read_dir(dir.path().join(".oxo-flow/reports"))
        .expect("report snapshots directory exists under --quiet")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("report-"))
        .count();
    assert!(
        reports >= 1,
        "the report snapshot must still be written under --quiet"
    );
}

/// Issue #1689: `debug --quiet` suppresses the per-rule debug listing
/// (docs/commands/debug.md); resolution errors stay visible.
#[test]
fn cli_debug_quiet_suppresses_rule_listing() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("two.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"two\"\n\n[[rules]]\nname = \"a\"\nshell = \"echo a\"\n\n[[rules]]\nname = \"b\"\noutput = [\"out.txt\"]\nshell = \"echo b > {output}\"\ndepends_on = [\"a\"]\n",
    )
    .unwrap();

    let loud = oxo_flow_cmd()
        .args(["debug", wf.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(loud.status.success());
    let loud_stderr = String::from_utf8_lossy(&loud.stderr);
    assert!(
        loud_stderr.contains("Debug: Debugging 2 rules") && loud_stderr.contains("── Rule: a ──"),
        "non-quiet debug must keep the listing:\n{loud_stderr}"
    );

    let quiet = oxo_flow_cmd()
        .args(["debug", wf.to_str().unwrap(), "--quiet"])
        .output()
        .unwrap();
    assert!(quiet.status.success());
    let quiet_stderr = String::from_utf8_lossy(&quiet.stderr);
    assert!(
        !quiet_stderr.contains("Debug: Debugging") && !quiet_stderr.contains("── Rule:"),
        "quiet debug must omit the listing:\n{quiet_stderr}"
    );

    let missing_rule = oxo_flow_cmd()
        .args(["debug", wf.to_str().unwrap(), "--quiet", "-r", "nope"])
        .output()
        .unwrap();
    assert!(!missing_rule.status.success());
    let missing_stderr = String::from_utf8_lossy(&missing_rule.stderr);
    assert!(
        missing_stderr.contains("not found"),
        "quiet debug must keep rule-resolution errors:\n{missing_stderr}"
    );
}

/// Issue #1690: `init --quiet` and `agent-docs --quiet` omit the scaffold
/// listings while still creating every file.
#[test]
fn cli_init_and_agent_docs_quiet_suppress_scaffold_listings() {
    let dir = tempfile::tempdir().unwrap();
    let project_dir = dir.path().join("quiet-demo");

    let init = oxo_flow_cmd()
        .args([
            "init",
            "quiet-demo",
            "-d",
            project_dir.to_str().unwrap(),
            "--quiet",
            "--agent",
        ])
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "quiet init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    let init_stderr = String::from_utf8_lossy(&init.stderr);
    for noise in [
        "Created new project at",
        "Next steps:",
        "Agent docs:",
        "envs/example.yaml",
        "AGENTS.md",
    ] {
        assert!(
            !init_stderr.contains(noise),
            "quiet init must not print {noise:?}:\n{init_stderr}"
        );
    }
    assert!(project_dir.join("quiet-demo.oxoflow").exists());
    assert!(project_dir.join("envs/example.yaml").exists());
    assert!(project_dir.join("AGENTS.md").exists());
    assert!(project_dir.join("CLAUDE.md").exists());
    assert!(project_dir.join("SKILL.md").exists());

    let docs = oxo_flow_cmd()
        .args(["agent-docs", "--quiet", "-d", project_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(docs.status.success());
    let docs_stderr = String::from_utf8_lossy(&docs.stderr);
    assert!(
        !docs_stderr.contains("existing kept") && !docs_stderr.contains("AGENTS.md"),
        "quiet agent-docs must omit the per-file lines:\n{docs_stderr}"
    );

    let loud = oxo_flow_cmd()
        .args([
            "init",
            "loud-demo",
            "-d",
            dir.path().join("loud-demo").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(loud.status.success());
    let loud_stderr = String::from_utf8_lossy(&loud.stderr);
    assert!(
        loud_stderr.contains("Created new project at") && loud_stderr.contains("Next steps:"),
        "non-quiet init must keep its listing:\n{loud_stderr}"
    );
}

#[test]
fn cli_quiet_flag_suppresses_output() {
    let output = oxo_flow_cmd()
        .args([
            "--quiet",
            "validate",
            "examples/gallery/13_simple_variant_calling.oxoflow",
        ])
        .output()
        .unwrap();
    // In quiet mode, stderr should have minimal output
    assert!(output.status.success());
}

// ─── Lint: extended tests ────────────────────────────────────────────────────

#[test]
fn cli_lint_all_gallery_workflows() {
    let gallery_dir = "examples/gallery";
    let entries: Vec<_> = fs::read_dir(gallery_dir)
        .expect("gallery directory should exist")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "oxoflow"))
        .collect();

    for entry in &entries {
        let path = entry.path();
        oxo_flow_cmd()
            .args(["lint", path.to_str().unwrap()])
            .assert()
            .success();
    }
}

#[test]
fn cli_lint_strict_mode() {
    // A minimal workflow with no description/author triggers lint warnings
    // (W001, W002, W003, ...) but no errors — exactly the strict-mode delta.
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("minimal.oxoflow");
    fs::write(
        &workflow,
        r#"
[workflow]
name = "minimal"

[[rules]]
name = "step1"
output = ["out.txt"]
shell = "echo hello > out.txt"
"#,
    )
    .unwrap();

    // Non-strict: warnings alone do not fail the command.
    let out = oxo_flow_cmd()
        .args(["lint", workflow.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "warnings must not fail a non-strict lint: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("lint --json stdout must be one JSON document");
    assert!(
        json["warning_count"].as_u64().unwrap() > 0,
        "the minimal workflow must produce warnings: {json}"
    );
    assert_eq!(json["error_count"], 0, "no errors expected: {json}");
    assert_eq!(json["passed"], true, "warnings alone must pass: {json}");

    // Strict: the same warnings are now fatal.
    let out = oxo_flow_cmd()
        .args(["lint", workflow.to_str().unwrap(), "--strict", "--json"])
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "strict mode must exit non-zero when warnings are present"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("strict lint must still emit JSON");
    assert_eq!(json["strict"], true);
    assert_eq!(json["passed"], false, "{json}");
    assert!(json["warning_count"].as_u64().unwrap() > 0, "{json}");
}

// ─── Bug-fix regression tests ─────────────────────────────────────────────────

/// Bug: {config.xxx} in output paths was not expanded when validating that outputs
/// exist after execution → false "expected output file not found" warnings.
/// After fix: no WARN emitted when the file is actually created at the expanded path.
#[test]
fn run_config_var_in_output_no_false_warn() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        r#"
[workflow]
name = "config-var-output"
[config]
sample = "SAMPLE001"
[[rules]]
name = "gen"
output = ["results/{config.sample}.txt"]
shell = "mkdir -p results && echo done > results/{config.sample}.txt"
"#,
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();

    assert!(out.status.success(), "run should succeed");
    // The file should have been created at the expanded path
    assert!(
        dir.path().join("results/SAMPLE001.txt").exists(),
        "output file must exist at expanded path"
    );
    // No false "expected output file not found" warning
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("expected output file not found"),
        "no false output-missing warning expected, got: {stderr}"
    );
}

/// Bug: second run with config var outputs always re-ran (should_skip_rule not integrated).
/// After fix: second run skips rules whose expanded outputs are already up-to-date.
#[test]
fn run_config_var_output_skipped_on_second_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        r#"
[workflow]
name = "skip-test"
[config]
sample = "S001"
[[rules]]
name = "produce"
output = ["out_{config.sample}.txt"]
shell = "echo data > out_{config.sample}.txt"
"#,
    )
    .unwrap();

    // First run – should execute
    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .success();
    assert!(dir.path().join("out_S001.txt").exists());

    // Second run – outputs exist and are up-to-date; rule should be skipped
    let out2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out2.status.success());
    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    assert!(
        stderr2.contains("skipped"),
        "second run should report rule as skipped, got: {stderr2}"
    );
}

/// Bug: dry-run showed raw {config.xxx} template instead of expanded commands.
/// After fix: dry-run output must show the expanded command.
#[test]
fn dry_run_expands_config_vars_in_command() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        r#"
[workflow]
name = "dryrun-config"
[config]
sample = "PATIENT_007"
threads = 8
[[rules]]
name = "align"
output = ["aligned/{config.sample}.bam"]
shell = "bwa mem -t {config.threads} ref.fa raw/{config.sample}.fq > aligned/{config.sample}.bam"
"#,
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .assert()
        .success()
        // Expanded values must appear in the printed command
        .stderr(predicate::str::contains("PATIENT_007"))
        .stderr(predicate::str::contains("bwa mem -t 8"));
}

/// Bug: debug command showed raw {config.xxx} template instead of expanded shell command.
/// After fix: debug must show the expanded "Shell (expanded):" line.
#[test]
fn debug_expands_config_vars_in_command() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        r#"
[workflow]
name = "debug-config"
[config]
sample = "PATIENT_042"
threads = 16
[[rules]]
name = "align"
output = ["aligned/{config.sample}.bam"]
shell = "bwa mem -t {config.threads} ref.fa raw/{config.sample}.fq > aligned/{config.sample}.bam"
"#,
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["debug", wf.to_str().unwrap()])
        .assert()
        .success()
        .stderr(predicate::str::contains("PATIENT_042"))
        .stderr(predicate::str::contains("16"));
}

/// Bug: clean skipped output paths containing {config.xxx} as "wildcards"
/// and could not delete files produced with config-variable paths.
/// After fix: clean should expand config vars and successfully delete the files.
#[test]
fn clean_handles_config_var_output_paths() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        r#"
[workflow]
name = "clean-config"
[config]
sample = "CLEAN_SAMPLE"
[[rules]]
name = "gen"
output = ["out_{config.sample}.txt"]
shell = "echo data > out_{config.sample}.txt"
"#,
    )
    .unwrap();

    // Produce the output file manually
    fs::write(dir.path().join("out_CLEAN_SAMPLE.txt"), "data").unwrap();
    assert!(dir.path().join("out_CLEAN_SAMPLE.txt").exists());

    // clean --force should delete the expanded path
    oxo_flow_cmd()
        .args(["clean", wf.to_str().unwrap(), "--force"])
        .current_dir(dir.path())
        .assert()
        .success();

    assert!(
        !dir.path().join("out_CLEAN_SAMPLE.txt").exists(),
        "file should have been deleted by clean"
    );
}

#[test]
fn clean_resolves_outputs_against_workflow_dir_not_cwd() {
    // Audit finding C1: `clean` used to resolve declared outputs against the
    // process CWD, so running it from another directory deleted an unrelated
    // file with the same relative path and left the real output untouched.
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    fs::create_dir_all(proj.join("results")).unwrap();
    let wf = proj.join("wf.oxoflow");
    fs::write(
        &wf,
        r#"
[workflow]
name = "clean-cwd"

[[rules]]
name = "r1"
output = ["results/out.txt"]
shell = "echo hi > results/out.txt"
"#,
    )
    .unwrap();
    let real = proj.join("results/out.txt");
    fs::write(&real, "REAL OUTPUT").unwrap();

    // Same relative path, different directory — the CWD of the invocation.
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir_all(elsewhere.join("results")).unwrap();
    let decoy = elsewhere.join("results/out.txt");
    fs::write(&decoy, "UNRELATED").unwrap();

    oxo_flow_cmd()
        .args(["clean", wf.to_str().unwrap(), "--force"])
        .current_dir(&elsewhere)
        .assert()
        .success();

    assert!(
        !real.exists(),
        "the workflow's own output must be the one deleted"
    );
    assert!(
        decoy.exists(),
        "an unrelated file in the process CWD must never be deleted"
    );
}

// ---------------------------------------------------------------------------
// batch command tests
// ---------------------------------------------------------------------------

#[test]
fn cli_batch_dry_run_items() {
    oxo_flow_cmd()
        .args(["batch", "echo {item}", "a", "b", "c", "-n"])
        .assert()
        .success();
}

#[test]
fn cli_batch_dry_run_from_file() {
    let dir = tempfile::tempdir().unwrap();
    let items_file = dir.path().join("items.txt");
    fs::write(&items_file, "sample1\nsample2\nsample3\n").unwrap();
    oxo_flow_cmd()
        .args([
            "batch",
            "process {item}",
            "-f",
            items_file.to_str().unwrap(),
            "-n",
        ])
        .assert()
        .success();
}

#[test]
fn cli_batch_empty_items_error() {
    // batch with no items and no file should fail
    oxo_flow_cmd()
        .args(["batch", "echo {item}"])
        .assert()
        .failure();
}

// ─── workflow [config] CLI tests ──────────────────────────────────────

#[test]
fn cli_run_with_arg_required_missing_fails() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("args.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"args\"\nversion = \"1.0.0\"\n\n[config]\ndatabase = { required = true, help = \"Path to database\" }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo {config.database} > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "should fail when required arg missing"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("required config"),
        "should mention required config: {stderr}"
    );
    assert!(
        stderr.contains("database"),
        "should name the missing arg: {stderr}"
    );
}

#[test]
fn cli_run_with_arg_provided_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("args2.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"args2\"\nversion = \"1.0.0\"\n\n[config]\ndatabase = { required = true, help = \"Path\" }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo {config.database} > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--arg", "database=refs/nt"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "should succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(dir.path().join("out.txt").exists());
    let content = fs::read_to_string(dir.path().join("out.txt")).unwrap();
    assert_eq!(content.trim(), "refs/nt");
}

#[test]
fn cli_run_with_arg_default_value() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("args3.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"args3\"\nversion = \"1.0.0\"\n\n[config]\nthreshold = { default = \"1e-5\", help = \"E-value\" }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo {config.threshold} > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "should succeed with default: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let content = fs::read_to_string(dir.path().join("out.txt")).unwrap();
    assert_eq!(content.trim(), "1e-5", "default value should be used");
}

#[test]
fn cli_run_with_arg_overrides_default() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("args4.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"args4\"\nversion = \"1.0.0\"\n\n[config]\nthreshold = { default = \"1e-5\", help = \"E-value\" }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo {config.threshold} > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--arg", "threshold=1e-10"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "should succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let content = fs::read_to_string(dir.path().join("out.txt")).unwrap();
    assert_eq!(content.trim(), "1e-10", "CLI arg should override default");
}

#[test]
fn cli_run_with_arg_invalid_format_fails() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("args5.oxoflow");
    fs::write(&wf, "[workflow]\nname = \"args5\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo ok > {output[0]}\"\n").unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--arg", "no-equals-sign"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!output.status.success(), "should fail on invalid format");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("KEY=VALUE") || stderr.contains("invalid"),
        "should mention format: {stderr}"
    );
}

#[test]
fn cli_run_config_with_choices_rejects_invalid_value() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("choices.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"choices\"\nversion = \"1.0.0\"\n\n[config]\nmode = { default = \"dna\", choices = [\"dna\", \"rna\"] }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo {config.mode} > {output[0]}\"\n",
    )
    .unwrap();

    // Invalid value should fail
    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--mode=protein"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!output.status.success(), "invalid choice should fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid value") && stderr.contains("dna, rna"),
        "should mention invalid value and allowed choices: {stderr}"
    );

    // Valid value should work
    let output2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--mode=rna"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(output2.status.success(), "valid choice should succeed");
}

#[test]
fn cli_run_config_with_bad_default_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("badchoice.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"badchoice\"\nversion = \"1.0.0\"\n\n[config]\nmode = { default = \"protein\", choices = [\"dna\", \"rna\"] }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo {config.mode} > {output[0]}\"\n",
    )
    .unwrap();

    // Default itself is invalid — should fail at parse/validation time
    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!output.status.success(), "bad default should be rejected");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid value") && stderr.contains("protein"),
        "should mention invalid value: {stderr}"
    );
}

/// Typed config values (int/float) must support numeric comparisons in `when`.
#[test]
fn cli_run_when_condition_uses_typed_integer() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("typed.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"typed\"\nversion = \"1.0.0\"\n\n\
         [config]\nmin_qual = 30\n\n\
         [[rules]]\nname = \"qc_pass\"\noutput = [\"pass.txt\"]\n\
         shell = \"echo pass > {output[0]}\"\n\
         when = 'config.min_qual >= 20'\n\n\
         [[rules]]\nname = \"qc_fail\"\noutput = [\"fail.txt\"]\n\
         shell = \"echo fail > {output[0]}\"\n\
         when = 'config.min_qual < 20'\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();

    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("1 succeeded"),
        "qc_pass should run: {stderr}"
    );
    assert!(
        dir.path().join("pass.txt").exists(),
        "qc_pass output should exist"
    );
    assert!(
        !dir.path().join("fail.txt").exists(),
        "qc_fail should be skipped"
    );
}

#[test]
fn cli_run_config_type_int_rejects_bad_value() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("typeint.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"t\"\nversion = \"1.0\"\n\n[config]\nmin_q = { default = \"30\", type = \"int\" }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo {config.min_q} > {output[0]}\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--min_q=abc"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("expects an integer"), "{stderr}");
}

#[test]
fn cli_run_config_type_int_accepts_good_value() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("typeint2.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"t\"\nversion = \"1.0\"\n\n[config]\nmin_q = { default = \"30\", type = \"int\" }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo {config.min_q} > {output[0]}\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--min_q=42"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
}

#[test]
fn cli_run_config_type_float_rejects_bad_value() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("typefloat.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"t\"\nversion = \"1.0\"\n\n[config]\nthr = { default = \"1e-5\", type = \"float\" }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo {config.thr} > {output[0]}\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--thr=notanumber"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("expects a float"), "{stderr}");
}

#[test]
fn cli_run_config_range_rejects_out_of_range() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("range.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"t\"\nversion = \"1.0\"\n\n[config]\nqual = { default = \"30\", type = \"int\", range = \"0..60\" }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo {config.qual} > {output[0]}\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--qual=999"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("outside range"), "{stderr}");
}

#[test]
fn cli_run_config_range_accepts_in_range() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("range2.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"t\"\nversion = \"1.0\"\n\n[config]\nqual = { default = \"30\", type = \"int\", range = \"0..60\" }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo {config.qual} > {output[0]}\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--qual=45"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
}

// ─── unknown --flags are never silently swallowed (issue #71 follow-up) ──────

/// `run`/`dry-run` funnel unknown `--token` arguments into the trailing
/// config-override positional (`trailing_var_arg` + `allow_hyphen_values`).
/// A typo like `--config x` must fail loudly with "unknown argument"
/// instead of silently setting a config key — while every legitimate
/// override form (KEY=VALUE, --KEY=VALUE, --arg KEY=VALUE, and the
/// `--KEY VALUE` space form for workflow-DECLARED config keys) keeps
/// working.
#[test]
fn cli_run_rejects_unknown_dash_argument() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("swallow.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"swallow\"\nversion = \"1.0.0\"\n\n[config]\nmin_quality = { default = \"30\" }\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo ok > {output[0]}\"\n",
    )
    .unwrap();

    // Unknown --flag with a space value: rejected loudly in run AND dry-run.
    for sub in ["run", "dry-run"] {
        let out = oxo_flow_cmd()
            .args([
                sub,
                wf.to_str().unwrap(),
                "--config",
                "config/illumina.toml",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{sub} --config must fail");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("unknown argument"),
            "{sub} stderr: {stderr}"
        );
        assert!(stderr.contains("--config"), "{sub} stderr: {stderr}");
        assert!(stderr.contains("KEY=VALUE"), "{sub} stderr: {stderr}");
    }

    // Bare --config without a value fails the same way.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--config"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "--config alone must fail");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unknown argument"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // `--KEY VALUE` space form for a workflow-DECLARED key stays valid.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--min_quality", "45"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "declared-key space form must work: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // `--KEY=VALUE` equals form stays valid.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--min_quality=42"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "--KEY=VALUE must work: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Plain KEY=VALUE positional stays valid.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "min_quality=40"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "KEY=VALUE must work: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Legacy --arg KEY=VALUE stays valid.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--arg", "min_quality=38"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "--arg KEY=VALUE must work: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn cli_run_rejects_config_override_shell_control_characters_before_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("override_injection.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"override-injection\"\nversion = \"1.0.0\"\n\n[config]\nnote = \"safe\"\n\n[[rules]]\nname = \"r1\"\noutput = [\"out.txt\"]\nshell = 'printf \"%s\" \"{config.note}\" > {output[0]}'\n",
    )
    .unwrap();

    for (marker, payload) in [
        ("PWNED_SUB", "x$(touch PWNED_SUB)y"),
        ("PWNED_BT", "x`touch PWNED_BT`y"),
        ("PWNED_DQ", "x\"; touch PWNED_DQ; echo \"y"),
        ("PWNED_PIPE", "x\" | touch PWNED_PIPE; echo \"y"),
        ("PWNED_SEMI", "x\";touch PWNED_SEMI;echo \"y"),
        ("PWNED_COMMENT", "x\" --evil value #"),
        ("PWNED_ESCAPE", "x\"\\"),
        ("PWNED_DOLLAR", "price=$5"),
    ] {
        let out = oxo_flow_cmd()
            .args(["run", wf.to_str().unwrap()])
            .arg(format!("--arg=note={payload}"))
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{marker}: the override must fail closed"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("config override 'note'") && stderr.contains("shell control character"),
            "{marker}: the error must name the key and reason: {stderr}"
        );
        assert!(
            !dir.path().join(marker).exists(),
            "{marker}: no rule may spawn and execute the payload"
        );
    }
    assert!(
        !dir.path().join("out.txt").exists(),
        "the rule must not produce output"
    );

    // A single-quoted template is the same defect: the payload closes the
    // authored quote and supplies its own command separator.
    let wf_sq = dir.path().join("override_injection_sq.oxoflow");
    fs::write(
        &wf_sq,
        "[workflow]\nname = \"override-injection-sq\"\nversion = \"1.0.0\"\n\n[config]\nnote = \"safe\"\n\n[[rules]]\nname = \"r1\"\noutput = [\"out.txt\"]\nshell = \"echo '{config.note}' > {output[0]}\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args([
            "run",
            wf_sq.to_str().unwrap(),
            "--arg=note=x'; touch PWNED_SQ; echo 'y",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "single-quoted break-out must fail closed"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("config override 'note'") && stderr.contains("shell control character"),
        "{stderr}"
    );
    assert!(
        !dir.path().join("PWNED_SQ").exists(),
        "no rule may spawn and execute the payload"
    );

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "note=O'Brien value: 2/2"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "benign spaces/punctuation/quotes must still work: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "O'Brien value: 2/2"
    );
}

// ─── [[references]] auto-build tests ────────────────────────────────────

#[test]
fn cli_run_auto_builds_reference() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("ref")).unwrap();
    std::fs::write(dir.path().join("ref/genome.fa"), ">chr1\nACGT\n").unwrap();
    let wf = dir.path().join("ref_test.oxoflow");
    std::fs::write(
        &wf,
        "[workflow]\nname = \"ref-test\"\nversion = \"1.0.0\"\n\n[config]\nreference_dir = \"ref\"\nsamples = \"s.csv\"\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo bwa={config.bwa_index} > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--skip-ref-build"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "should succeed with --skip-ref-build: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let content = std::fs::read_to_string(dir.path().join("out.txt")).unwrap();
    assert!(
        content.contains("bwa=ref/bwa/genome.fa"),
        "config should contain derived bwa_index path: {content}"
    );
}

#[test]
fn cli_run_auto_derives_all_index_paths() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("ref")).unwrap();
    std::fs::write(dir.path().join("ref/genome.fa"), ">chr1\nACGT\n").unwrap();
    let wf = dir.path().join("derive.oxoflow");
    std::fs::write(
        &wf,
        "[workflow]\nname = \"derive\"\nversion = \"1.0.0\"\n\n[config]\nreference_dir = \"ref\"\nsamples = \"s.csv\"\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo bwa={config.bwa_index} star={config.star_index} minimap2={config.minimap2_index} dict={config.gatk_dict} faidx={config.samtools_faidx} > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--skip-ref-build"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let content = std::fs::read_to_string(dir.path().join("out.txt")).unwrap();
    assert!(content.contains("bwa=ref/bwa/genome.fa"), "{content}");
    assert!(content.contains("star=ref/star"), "{content}");
    assert!(content.contains("minimap2=ref/genome.fa.mmi"), "{content}");
    assert!(content.contains("dict=ref/genome.dict"), "{content}");
    assert!(content.contains("faidx=ref/genome.fa.fai"), "{content}");
}

#[test]
fn cli_run_ref_build_fails_with_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("ref")).unwrap();
    std::fs::write(dir.path().join("ref/genome.fa"), ">chr1\nACGT\n").unwrap();
    let wf = dir.path().join("fail_ref.oxoflow");
    std::fs::write(
        &wf,
        "[workflow]\nname = \"fail-ref\"\nversion = \"1.0.0\"\n\n[config]\nreference_dir = \"ref\"\nsamples = \"s.csv\"\n\n[[references]]\nname = \"custom\"\nsource = \"ref/genome.fa\"\noutput = \"ref/custom.idx\"\nbuild = \"nonexistent_command_xyz --fail\"\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo done > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "should fail when build command is missing"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to build"),
        "should report build failure: {stderr}"
    );
}

// ---------------------------------------------------------------------------
// publish command tests
// ---------------------------------------------------------------------------

#[test]
fn cli_publish_rejects_traversal_in_metadata_file() {
    // Issue #297 item 7: `metadata_file` et al. come straight from workflow
    // TOML — a `..` reference must fail the publish (both to protect the
    // staging dir and to keep `../` out of archive entry names, which would
    // be a zip-slip on the consumer side).
    let dir = tempfile::tempdir().unwrap();
    let wf_dir = dir.path().join("wf");
    fs::create_dir_all(&wf_dir).unwrap();
    fs::write(dir.path().join("outside.txt"), "secret\n").unwrap();
    let wf = wf_dir.join("trav_meta.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"trav\"\nversion = \"1.0.0\"\nmetadata_file = \"../outside.txt\"\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo done > {output[0]}\"\n",
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["publish", wf.to_str().unwrap()])
        .current_dir(&wf_dir)
        .assert()
        .failure()
        .stderr(predicates::str::contains("escape the bundle root"));

    assert!(
        !wf_dir.join("trav_meta-bundle.tar.zst").exists(),
        "no archive may be produced from a traversal workflow"
    );
}

#[test]
fn cli_publish_rejects_absolute_bundle_path() {
    // An absolute reference would become an absolute ARCHIVE member name —
    // an extractor following it writes outside the unpack root, so the
    // publish must fail instead of producing the bundle.
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside-abs.txt");
    fs::write(&outside, "data\n").unwrap();
    let wf = dir.path().join("abs_meta.oxoflow");
    fs::write(
        &wf,
        format!(
            "[workflow]\nname = \"abs\"\nversion = \"1.0.0\"\nmetadata_file = {:?}\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo done > {{output[0]}}\"\n",
            outside.display().to_string()
        ),
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["publish", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .failure()
        .stderr(predicates::str::contains("is absolute"));
}

#[test]
fn cli_publish_creates_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("pub_test.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"pub-test\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo done > {output[0]}\"\n",
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["publish", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .success();

    // New publish emits a .tar.zst archive, not a loose directory
    let archive = dir.path().join("pub_test-bundle.tar.zst");
    assert!(
        archive.exists(),
        "bundle archive should exist at {:?}",
        archive
    );
    // Verify it's a valid tar.zst by checking the magic bytes
    let data = fs::read(&archive).unwrap();
    assert!(data.len() > 8, "archive should not be empty");
    // zstd magic: 0x28 0xB5 0x2F 0xFD
    assert_eq!(
        &data[..4],
        &[0x28, 0xB5, 0x2F, 0xFD],
        "should be zstd compressed"
    );
}

#[test]
fn cli_publish_bundles_environment_conda_file() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("envs")).unwrap();
    fs::write(
        dir.path().join("envs/fastp.yaml"),
        "name: fastp\ndependencies: [fastp]\n",
    )
    .unwrap();
    let wf = dir.path().join("pub_env.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"pub-env\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo done > {output[0]}\"\n\n[rules.environment]\nconda = \"envs/fastp.yaml\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["publish", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "publish failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Verify the archive contains the expected files
    let archive = dir.path().join("pub_env-bundle.tar.zst");
    assert!(archive.exists(), "bundle archive should exist");

    // Decompress and list contents
    let file = std::fs::File::open(&archive).unwrap();
    let decoder = zstd::stream::read::Decoder::new(file).unwrap();
    let mut archive = tar::Archive::new(decoder);
    let mut found_manifest = false;
    let mut found_env = false;
    let mut found_wf = false;
    let mut paths = Vec::new();
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        let path = entry.path().unwrap().to_string_lossy().to_string();
        paths.push(path.clone());
        if path == "manifest.json" {
            found_manifest = true;
        }
        if path.contains("fastp.yaml") {
            found_env = true;
        }
        if path.contains("pub_env.oxoflow") {
            found_wf = true;
        }
    }
    assert!(
        found_manifest,
        "manifest.json should be in archive. Found: {:?}",
        paths
    );
    assert!(
        found_env,
        "conda env file should be in archive. Found: {:?}",
        paths
    );
    assert!(
        found_wf,
        "workflow file should be in archive. Found: {:?}",
        paths
    );
}

#[test]
fn cli_publish_bundles_mamba_env() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("envs")).unwrap();
    fs::write(
        dir.path().join("envs/qc.yaml"),
        "name: qc\ndependencies: [fastqc]\n",
    )
    .unwrap();
    let wf = dir.path().join("pub_mamba.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"pub-mamba\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo done > {output[0]}\"\n\n[rules.environment]\nmamba = \"envs/qc.yaml\"\n",
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["publish", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .success();

    let archive = dir.path().join("pub_mamba-bundle.tar.zst");
    assert!(archive.exists(), "bundle archive should exist");

    let file = std::fs::File::open(&archive).unwrap();
    let decoder = zstd::stream::read::Decoder::new(file).unwrap();
    let mut archive = tar::Archive::new(decoder);
    let mut found_qc = false;
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        let path = entry.path().unwrap().to_string_lossy().to_string();
        if path.contains("qc.yaml") {
            found_qc = true;
        }
    }
    assert!(
        found_qc,
        "mamba env file from [rules.environment] should be bundled"
    );
}

#[test]
fn cli_publish_nonexistent_workflow() {
    oxo_flow_cmd()
        .args(["publish", "/nonexistent/path/workflow.oxoflow"])
        .assert()
        .failure();
}

// ─── publish + run --bundle round-trip ─────────────────────────────────

#[test]
fn cli_publish_then_run_bundle_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("roundtrip.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"roundtrip\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo ok > {output[0]}\"\n",
    )
    .unwrap();

    // Publish
    let output = oxo_flow_cmd()
        .args(["publish", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "publish failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let bundle = dir.path().join("roundtrip-bundle.tar.zst");
    assert!(bundle.exists(), "bundle should exist");

    // Run from bundle with explicit workdir
    let run_output = oxo_flow_cmd()
        .args([
            "run",
            "--bundle",
            bundle.to_str().unwrap(),
            "--yes",
            "-d",
            dir.path().to_str().unwrap(),
            "-j",
            "1",
        ])
        .output()
        .unwrap();
    assert!(
        run_output.status.success(),
        "run --bundle failed: stderr={}",
        String::from_utf8_lossy(&run_output.stderr)
    );
    assert!(
        dir.path().join("out.txt").exists(),
        "output file should be created in specified workdir"
    );
}

#[test]
fn cli_run_bundle_rejects_corrupted_archive() {
    let dir = tempfile::tempdir().unwrap();
    let bad_bundle = dir.path().join("corrupt.tar.zst");
    fs::write(&bad_bundle, "this is not a valid zstd archive").unwrap();

    let output = oxo_flow_cmd()
        .args(["run", "--bundle", bad_bundle.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!output.status.success(), "should reject corrupted archive");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("zstd") || stderr.contains("decompress") || stderr.contains("bundle"),
        "error should mention bundle/decompress: {stderr}"
    );
}

#[test]
fn cli_run_bundle_rejects_missing_manifest() {
    let dir = tempfile::tempdir().unwrap();
    // Build a valid tar.zst with no manifest.json
    let bundle_path = dir.path().join("nomanifest.tar.zst");
    let file = std::fs::File::create(&bundle_path).unwrap();
    let encoder = zstd::stream::write::Encoder::new(file, 3).unwrap();
    let mut tar = tar::Builder::new(encoder);
    // Add a dummy file but no manifest
    let tmp = dir.path().join("dummy.txt");
    fs::write(&tmp, "hello").unwrap();
    tar.append_path_with_name(&tmp, "dummy.txt").unwrap();
    let encoder = tar.into_inner().unwrap();
    encoder.finish().unwrap();

    let output = oxo_flow_cmd()
        .args(["run", "--bundle", bundle_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "should reject bundle without manifest"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("manifest"),
        "error should mention manifest: {stderr}"
    );
}

#[test]
fn cli_run_bundle_rejects_checksum_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    // Create a valid bundle via publish
    fs::write(dir.path().join("dummy.txt"), "original content").unwrap();
    let wf = dir.path().join("cs_test.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"cs\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"s\"\noutput = [\"dummy.txt\"]\nshell = \"echo ok > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["publish", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(output.status.success());

    // Now tamper with the bundle — modify a file inside it
    let bundle = dir.path().join("cs_test-bundle.tar.zst");
    // Extract, modify dummy.txt checksum in manifest, repack
    let extract_dir = dir.path().join("tampered");
    std::fs::create_dir(&extract_dir).unwrap();
    let file = std::fs::File::open(&bundle).unwrap();
    let decoder = zstd::stream::read::Decoder::new(file).unwrap();
    let mut archive = tar::Archive::new(decoder);
    archive.unpack(&extract_dir).unwrap();

    // Tamper manifest — change a SHA-256 prefix
    let manifest_path = extract_dir.join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["files"][0]["sha256"] = serde_json::Value::String(
        "sha256:0000000000000000000000000000000000000000000000000000000000000000".into(),
    );
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();

    // Repack
    let tampered_bundle = dir.path().join("tampered.tar.zst");
    let file = std::fs::File::create(&tampered_bundle).unwrap();
    let encoder = zstd::stream::write::Encoder::new(file, 3).unwrap();
    let mut tar = tar::Builder::new(encoder);
    for entry in std::fs::read_dir(&extract_dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_file() {
            let name = path.file_name().unwrap().to_str().unwrap();
            tar.append_path_with_name(&path, name).unwrap();
        }
    }
    let encoder = tar.into_inner().unwrap();
    encoder.finish().unwrap();

    // Run tampered bundle
    let output = oxo_flow_cmd()
        .args(["run", "--bundle", tampered_bundle.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!output.status.success(), "should reject tampered bundle");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("checksum") || stderr.contains("mismatch"),
        "error should mention checksum mismatch: {stderr}"
    );
}

#[test]
fn cli_pull_rejects_invalid_url() {
    let output = oxo_flow_cmd()
        .args(["pull", "not-a-valid-url!!!"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "should reject invalid URL");
}

/// Non-bundle repository mode: `pull file://<dir>` clones a git repository,
/// discovers its workflow, and sanity-parses it — no bundle packaging
/// required (issue #76 follow-up).
#[test]
fn cli_pull_clones_repository_without_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("pipeline-repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(
        repo.join("rnaseq.oxoflow"),
        "[workflow]\nname = \"rnaseq\"\nversion = \"1.0\"\n",
    )
    .unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "test"]);
    git(&["add", "rnaseq.oxoflow"]);
    git(&["commit", "-qm", "initial"]);

    let work = dir.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let out = oxo_flow_cmd()
        .args(["pull", &format!("file://{}", repo.display())])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Cloning"), "{stderr}");
    assert!(stderr.contains("rnaseq.oxoflow"), "{stderr}");
    assert!(
        stderr.contains("oxo-flow run"),
        "next steps must point at run: {stderr}"
    );
    // Clone landed next to the CWD (repo dir name) with the workflow inside.
    assert!(work.join("pipeline-repo").join("rnaseq.oxoflow").exists());
}

/// Write a minimal workflow and publish it to `bundle_path` (zstd default, or
/// gzip when `format` is `Some("tar.gz")`). Returns the bundle path.
fn publish_pull_fixture(dir: &std::path::Path, name: &str, format: Option<&str>) -> PathBuf {
    let wf = dir.join(format!("{name}.oxoflow"));
    fs::write(
        &wf,
        "[workflow]\nname = \"pull-fixture\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"hello\"\noutput = [\"hello.txt\"]\nshell = \"echo hello > {output[0]}\"\n",
    )
    .unwrap();
    let bundle = match format {
        Some("tar.gz") => dir.join(format!("{name}-bundle.tar.gz")),
        _ => dir.join(format!("{name}-bundle.tar.zst")),
    };
    let mut args = vec!["publish".to_string(), wf.display().to_string()];
    if let Some(fmt) = format {
        args.push("--format".to_string());
        args.push(fmt.to_string());
    }
    args.push("-o".to_string());
    args.push(bundle.display().to_string());
    let out = oxo_flow_cmd()
        .args(&args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "publish fixture failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        bundle.exists(),
        "fixture bundle missing: {}",
        bundle.display()
    );
    bundle
}

/// Issue #1896: `pull -o mybundle` (no bundle extension) appends the
/// extension matching the downloaded payload (zstd → `.tar.zst`, gzip →
/// `.tar.gz`), verifies, and reports the final path.
#[test]
fn cli_pull_output_without_extension_appends_payload_extension() {
    let dir = tempfile::tempdir().unwrap();
    let zstd = publish_pull_fixture(dir.path(), "zfixture", None);
    let gzip = publish_pull_fixture(dir.path(), "gfixture", Some("tar.gz"));
    let work = dir.path().join("work");
    fs::create_dir_all(&work).unwrap();

    // zstd payload, bare -o.
    let out = oxo_flow_cmd()
        .args([
            "pull",
            &format!("file://{}", zstd.display()),
            "-o",
            "mybundle",
        ])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "pull -o without extension failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("mybundle.tar.zst"), "{stderr}");
    assert!(
        stderr.contains("Pulled and verified"),
        "final path must be reported: {stderr}"
    );
    assert!(work.join("mybundle.tar.zst").is_file());
    assert!(!work.join("mybundle").exists());

    // gzip payload, bare -o.
    let out = oxo_flow_cmd()
        .args([
            "pull",
            &format!("file://{}", gzip.display()),
            "-o",
            "gzbundle",
        ])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "pull -o without extension (gzip) failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("gzbundle.tar.gz"), "{stderr}");
    assert!(work.join("gzbundle.tar.gz").is_file());
    assert!(!work.join("gzbundle").exists());

    // The auto-suffixed bundle is usable by `run --bundle`.
    let run = oxo_flow_cmd()
        .args([
            "run",
            "--bundle",
            work.join("mybundle.tar.zst").to_str().unwrap(),
            "--yes",
            "--workdir",
            work.to_str().unwrap(),
            "-j",
            "1",
        ])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run --bundle on the auto-suffixed file failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(work.join("hello.txt").is_file());
}

/// Issue #1896: a recognized explicit extension is honored unchanged.
#[test]
fn cli_pull_recognized_extension_is_honored() {
    let dir = tempfile::tempdir().unwrap();
    let zstd = publish_pull_fixture(dir.path(), "honor", None);
    let work = dir.path().join("work");
    fs::create_dir_all(&work).unwrap();

    for out_name in ["custom.tar.zst", "nested/dir/custom.tar.zst"] {
        if let Some(parent) = work.join(out_name).parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let out = oxo_flow_cmd()
            .args([
                "pull",
                &format!("file://{}", zstd.display()),
                "-o",
                out_name,
            ])
            .current_dir(&work)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "pull -o {out_name} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(work.join(out_name).is_file(), "{out_name} must be written");
        assert!(
            !work.join(format!("{out_name}.tar.zst")).exists(),
            "an extension must not be appended twice for {out_name}"
        );
    }
}

/// Issue #1896: an explicit extension that contradicts the payload fails
/// clearly and leaves no misleading file behind.
#[test]
fn cli_pull_extension_contradicting_payload_errors_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let zstd = publish_pull_fixture(dir.path(), "contra", None);
    let work = dir.path().join("work");
    fs::create_dir_all(&work).unwrap();

    let out = oxo_flow_cmd()
        .args([
            "pull",
            &format!("file://{}", zstd.display()),
            "-o",
            "wrong.tar.gz",
        ])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(!out.status.success(), "mismatched extension must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("extension mismatch"),
        "error must name the mismatch: {stderr}"
    );
    assert!(
        stderr.contains("zstd") && stderr.contains("gzip"),
        "error must name both formats: {stderr}"
    );
    assert!(
        !stderr.contains("invalid gzip header"),
        "must not surface a raw decompressor error: {stderr}"
    );
    assert!(
        !work.join("wrong.tar.gz").exists(),
        "the rejected output path must not be left on disk"
    );

    // Unknown payload with a bare -o fails before writing anything.
    let junk = dir.path().join("junk.bin");
    fs::write(&junk, b"this is definitely not an oxo-flow bundle").unwrap();
    let out = oxo_flow_cmd()
        .args([
            "pull",
            &format!("file://{}", junk.display()),
            "-o",
            "whatever",
        ])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(!out.status.success(), "unknown payload must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("neither zstd magic") || stderr.contains("not a compressed archive"),
        "error must be actionable: {stderr}"
    );
    assert!(!work.join("whatever").exists());
    assert!(!work.join("whatever.tar.zst").exists());
    assert!(!work.join("whatever.tar.gz").exists());
}

/// nextflow-style repository execution: `run file://<repo>` checks the
/// workflow out into a cache, executes it, and defaults the workdir to the
/// current directory (outputs/checkpoint land next to the user's data, not
/// inside the clone). Second run reuses the cache and skips completed work.
#[test]
fn cli_run_executes_workflow_from_repository() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("wf-repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(
        repo.join("main.oxoflow"),
        r#"[workflow]
name = "remote-wf"
version = "1.0"

[[rules]]
name = "hello"
output = ["result.txt"]
shell = "echo hello > result.txt"
"#,
    )
    .unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "test"]);
    git(&["add", "main.oxoflow"]);
    git(&["commit", "-qm", "initial"]);

    let work = dir.path().join("analysis");
    fs::create_dir_all(&work).unwrap();
    let repo_url = format!("file://{}", repo.display());

    // First run: clone + execute. Outputs and checkpoint land in CWD.
    let out = oxo_flow_cmd()
        .args(["run", &repo_url, "-j", "2"])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("running workflow from"), "{stderr}");
    assert!(
        work.join("result.txt").exists(),
        "outputs land in the workdir"
    );
    assert!(
        work.join(".oxo-flow").join("checkpoint.json").exists(),
        "checkpoint lands in the workdir"
    );
    // Cache naming is an implementation detail (owner-prefixed so same-leaf
    // repos of different owners cannot alias); assert the clone exists.
    let cached = std::fs::read_dir(work.join(".oxo-flow/repos"))
        .unwrap()
        .filter_map(Result::ok)
        .any(|entry| entry.path().join("main.oxoflow").exists());
    assert!(cached, "clone cached under .oxo-flow/repos");

    // Second run: cache reused, rule skipped via checkpoint.
    let out = oxo_flow_cmd()
        .args(["run", &repo_url, "-j", "2"])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("reusing cached checkout"), "{stderr}");
    assert!(stderr.contains("already completed"), "{stderr}");
}

// ---------------------------------------------------------------------------
// provenance verify tests
// ---------------------------------------------------------------------------

#[test]
fn cli_provenance_verify_no_checksums() {
    let dir = tempfile::tempdir().unwrap();
    let cp = dir.path().join("cp.json");
    fs::write(
        &cp,
        r#"{"completed_rules":["step1","step2"],"failed_rules":[]}"#,
    )
    .unwrap();
    oxo_flow_cmd()
        .args(["provenance", "verify", cp.to_str().unwrap()])
        .assert()
        .success()
        .stderr(predicate::str::contains("No stored checksums found"));
}

#[test]
fn cli_provenance_verify_embedded_checksums() {
    let dir = tempfile::tempdir().unwrap();
    // Create a test file with known content
    let test_file = dir.path().join("verified_out.txt");
    fs::write(&test_file, "test data for verification").unwrap();

    // Compute SHA-256 manually without external crate
    let checksum = {
        use std::hash::Hasher;
        // Use a simple hash for test purposes — the provenance command
        // will compare against whatever we put in the checkpoint
        let mut h = std::collections::hash_map::DefaultHasher::new();
        h.write(b"test data for verification");
        let hash = h.finish();
        format!("sha256:{:x}", hash)
    };

    let cp = dir.path().join("checkpoint.json");
    let cp_content = format!(
        r#"{{"completed_rules":["gen"],"failed_rules":[],"checksums":{{"verified_out.txt":"{}"}}}}"#,
        checksum
    );
    fs::write(&cp, &cp_content).unwrap();

    // With a hash mismatch, the command exits with code 1 and reports mismatches
    oxo_flow_cmd()
        .args(["provenance", "verify", cp.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("mismatched"));
}

#[test]
fn cli_provenance_verify_ignore_excludes_non_deterministic_outputs() {
    // Issue #1463 F3: fastp HTML embeds timestamps, so its sha256 changes
    // on every run. --ignore excludes it from the verdict (verification
    // time only) while deterministic outputs keep being verified.
    let dir = tempfile::tempdir().unwrap();
    let stable = dir.path().join("stable.txt");
    fs::write(&stable, "stable\n").unwrap();
    let html = dir.path().join("qc").join("A.fastp.html");
    fs::create_dir_all(html.parent().unwrap()).unwrap();
    fs::write(&html, "<html>timestamp 1</html>").unwrap();
    let good = oxo_flow_core::executor::checkpoint::compute_file_checksum(&stable).unwrap();
    let cp = dir.path().join("checkpoint.json");
    fs::write(
        &cp,
        serde_json::to_string(&serde_json::json!({
            "workdir": dir.path(),
            "checksums": {
                "stable.txt": good,
                "qc/A.fastp.html": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            },
        }))
        .unwrap(),
    )
    .unwrap();

    // Without --ignore the drifted HTML is a mismatch (exit 1).
    oxo_flow_cmd()
        .args(["provenance", "verify", cp.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("mismatched"));

    // With --ignore the verdict is clean and the exclusion is visible.
    let assert = oxo_flow_cmd()
        .args([
            "provenance",
            "verify",
            cp.to_str().unwrap(),
            "--ignore",
            "qc/*.html",
        ])
        .current_dir(dir.path())
        .assert()
        .success();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains("qc/A.fastp.html (ignored by --ignore)"),
        "the ignored file must be named: {stderr}"
    );
    assert!(
        stderr.contains("1 matched, 0 mismatched, 0 missing, 1 ignored by --ignore"),
        "the summary must count the ignored output: {stderr}"
    );

    // --json carries the sorted ignored list only when the flag is given.
    let assert = oxo_flow_cmd()
        .args([
            "provenance",
            "verify",
            cp.to_str().unwrap(),
            "--ignore",
            "qc/*.html",
            "--json",
        ])
        .current_dir(dir.path())
        .assert()
        .success();
    let parsed: serde_json::Value =
        serde_json::from_slice(&assert.get_output().stdout).expect("verify JSON");
    assert_eq!(parsed["verify"]["ignored"], 1);
    assert_eq!(parsed["verify"]["ignored_files"][0], "qc/A.fastp.html");
    assert_eq!(parsed["verify"]["mismatched"], 0);
    assert_eq!(parsed["verify"]["matched"], 1);
}

#[test]
fn cli_provenance_verify_ignore_is_reported_on_no_checksum_fallbacks() {
    // Issue #1745: the two empty-checksum fallback JSON shapes must honour
    // the same schema-additive `--ignore` contract as the normal path —
    // `ignored: 0` and `ignored_files: []` when the flag is supplied, and
    // no such keys at all when it is absent.
    let dir = tempfile::tempdir().unwrap();
    let shapes = [
        ("with-completed", r#"{"completed_rules":["a"]}"#),
        ("no-completed", r#"{}"#),
    ];
    for (name, content) in shapes {
        let cp = dir.path().join(format!("checkpoint-{name}.json"));
        fs::write(&cp, content).unwrap();

        // With --ignore: the keys are present with the empty verdict.
        let assert = oxo_flow_cmd()
            .args([
                "provenance",
                "verify",
                cp.to_str().unwrap(),
                "--json",
                "--ignore",
                "x",
            ])
            .current_dir(dir.path())
            .assert()
            .success();
        let parsed: serde_json::Value =
            serde_json::from_slice(&assert.get_output().stdout).expect("verify JSON");
        assert_eq!(
            parsed["verify"]["ignored"], 0,
            "{name}: ignored must be present and zero: {parsed}"
        );
        assert_eq!(
            parsed["verify"]["ignored_files"],
            serde_json::json!([]),
            "{name}: ignored_files must be an empty list: {parsed}"
        );

        // Without --ignore: neither key exists (prior bytes preserved).
        let assert = oxo_flow_cmd()
            .args(["provenance", "verify", cp.to_str().unwrap(), "--json"])
            .current_dir(dir.path())
            .assert()
            .success();
        let parsed: serde_json::Value =
            serde_json::from_slice(&assert.get_output().stdout).expect("verify JSON");
        assert!(
            parsed["verify"].get("ignored").is_none(),
            "{name}: ignored must be absent without --ignore: {parsed}"
        );
        assert!(
            parsed["verify"].get("ignored_files").is_none(),
            "{name}: ignored_files must be absent without --ignore: {parsed}"
        );
    }
}

#[test]
fn cli_provenance_verify_rejects_an_invalid_ignore_glob() {
    // Fail closed: a malformed glob must never silently leave CI red for
    // the files the caller tried to exclude.
    let dir = tempfile::tempdir().unwrap();
    let cp = dir.path().join("checkpoint.json");
    fs::write(&cp, r#"{"checksums":{"stable.txt":"sha256:aa"}}"#).unwrap();
    oxo_flow_cmd()
        .args([
            "provenance",
            "verify",
            cp.to_str().unwrap(),
            "--ignore",
            "[",
        ])
        .current_dir(dir.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid --ignore glob pattern"));
}

// ---------------------------------------------------------------------------
// provenance diff tests (issue #1320)
// ---------------------------------------------------------------------------

#[test]
fn cli_provenance_diff_agreement_exits_zero() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left.json");
    let right = dir.path().join("right.json");
    fs::write(
        &left,
        r#"{"checksums":{"a.txt":"sha256:aa","b.txt":"sha256:bb"}}"#,
    )
    .unwrap();
    fs::write(
        &right,
        r#"{"checksums":{"b.txt":"sha256:bb","a.txt":"sha256:aa"}}"#,
    )
    .unwrap();

    oxo_flow_cmd()
        .args([
            "provenance",
            "diff",
            left.to_str().unwrap(),
            right.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("2 matched, 0 differing"));
}

#[test]
fn cli_provenance_diff_divergence_exits_nonzero_json_lists_artifact() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left.json");
    let right = dir.path().join("right.json");
    fs::write(
        &left,
        r#"{"checksums":{"a.txt":"sha256:aa","gone.txt":"sha256:gg"}}"#,
    )
    .unwrap();
    // a.txt differs; b.txt is only on the right; gone.txt is only on the left.
    fs::write(
        &right,
        r#"{"checksums":{"a.txt":"sha256:CHANGED","b.txt":"sha256:bb"}}"#,
    )
    .unwrap();

    let assert = oxo_flow_cmd()
        .args([
            "provenance",
            "diff",
            left.to_str().unwrap(),
            right.to_str().unwrap(),
            "--json",
        ])
        .assert()
        .failure();

    let out = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
    let d = &doc["diff"];
    assert_eq!(d["matched"], 0);
    assert_eq!(d["differing"], 1);
    assert_eq!(d["only_left"], 1);
    assert_eq!(d["only_right"], 1);
    let statuses: Vec<&str> = d["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["status"].as_str().unwrap())
        .collect();
    assert!(statuses.contains(&"differing"));
    assert!(statuses.contains(&"only_left"));
    assert!(statuses.contains(&"only_right"));
}

#[test]
fn cli_provenance_diff_missing_checkpoint_errors_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let right = dir.path().join("right.json");
    fs::write(&right, r#"{"checksums":{}}"#).unwrap();

    oxo_flow_cmd()
        .args([
            "provenance",
            "diff",
            dir.path().join("absent.json").to_str().unwrap(),
            right.to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("failed to read checkpoint"));
}

#[test]
fn cli_provenance_diff_mixed_bucket_pair_is_differing() {
    // P1 regression (issue #1320): an artifact recorded under `checksums` on
    // the left and `cleaned_checksums` on the right is a bookkeeping change,
    // not a hash agreement — `provenance diff` must report it as DIFFERING and
    // exit nonzero (matching `report --diff`), never as a spurious match.
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left.json");
    let right = dir.path().join("right.json");
    fs::write(&left, r#"{"checksums":{"chunk":"sha256:aa"}}"#).unwrap();
    fs::write(&right, r#"{"cleaned_checksums":{"chunk":"sha256:aa"}}"#).unwrap();

    let assert = oxo_flow_cmd()
        .args([
            "provenance",
            "diff",
            left.to_str().unwrap(),
            right.to_str().unwrap(),
            "--json",
        ])
        .assert()
        .failure();

    let out = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
    let d = &doc["diff"];
    assert_eq!(d["matched"], 0);
    assert_eq!(d["differing"], 1);
    assert_eq!(d["entries"][0]["status"], "differing");
}

#[test]
fn cli_provenance_diff_non_object_checksums_errors() {
    // P3b regression (issue #1320): a present-but-non-object `checksums`
    // value must be a hard, named error, never a silent empty map.
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left.json");
    let right = dir.path().join("right.json");
    fs::write(&left, r#"{"checksums":"x"}"#).unwrap();
    fs::write(&right, r#"{"checksums":{"a.txt":"sha256:aa"}}"#).unwrap();

    oxo_flow_cmd()
        .args([
            "provenance",
            "diff",
            left.to_str().unwrap(),
            right.to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not a JSON object"));
}

#[test]
fn cli_provenance_diff_reads_companion_checksums_file() {
    // P3a regression (issue #1320): hashes living only in the legacy
    // companion `checkpoint.checksums.json` must be read (parity with
    // `provenance verify`), so identical companions exit zero rather than
    // reporting false agreement.
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left.json");
    let right = dir.path().join("right.json");
    fs::write(&left, r#"{"completed_rules":["a"]}"#).unwrap();
    fs::write(&right, r#"{"completed_rules":["a"]}"#).unwrap();
    fs::write(
        dir.path().join("left.checksums.json"),
        r#"{"a.txt":"sha256:aa"}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("right.checksums.json"),
        r#"{"a.txt":"sha256:aa"}"#,
    )
    .unwrap();

    oxo_flow_cmd()
        .args([
            "provenance",
            "diff",
            left.to_str().unwrap(),
            right.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("1 matched, 0 differing"));
}

// ---------------------------------------------------------------------------
// clean --orphans tests
// ---------------------------------------------------------------------------

#[test]
fn cli_clean_orphans_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("orphan_test.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"orphan-test\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join(".oxo-flow/chunks/chunk_001")).unwrap();
    fs::create_dir_all(dir.path().join(".oxo-flow/chunks/chunk_002")).unwrap();

    oxo_flow_cmd()
        .args(["clean", wf.to_str().unwrap(), "--orphans"])
        .current_dir(dir.path())
        .assert()
        .success()
        .stderr(predicate::str::contains("Would clean"));
}

#[test]
fn cli_clean_orphans_force() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("orphan_f.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"orphan-force\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join(".oxo-flow/chunks/chunk_001")).unwrap();

    oxo_flow_cmd()
        .args(["clean", wf.to_str().unwrap(), "--orphans", "--force"])
        .current_dir(dir.path())
        .assert()
        .success();

    assert!(
        !dir.path().join(".oxo-flow/chunks/chunk_001").exists(),
        "orphan chunk should be deleted"
    );
}

// ---------------------------------------------------------------------------
// schema command tests
// ---------------------------------------------------------------------------

#[test]
fn cli_schema_outputs_valid_json() {
    let output = oxo_flow_cmd().args(["schema"]).assert().success();

    let stdout = String::from_utf8_lossy(&output.get_output().stdout);
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("schema output should be valid JSON");
    assert_eq!(
        parsed["title"], "oxo-flow workflow definition",
        "schema should have correct title"
    );
    assert!(
        parsed["properties"].get("workflow").is_some(),
        "schema should define workflow property"
    );
    assert!(
        parsed["properties"].get("rules").is_some(),
        "schema should define rules property"
    );
}

// ─── transitive failure propagation / skip accounting ───────────────────

/// A three-rule chain `a -> b -> c` where `a` fails. `c` must not execute:
/// `dag.dependencies()` reports direct predecessors only, so a blocked rule
/// has to join the failed set for the block to reach its own dependents.
#[test]
fn cli_run_keep_going_blocks_transitive_dependents() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("chain.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"chain\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"a_fails\"\noutput = [\"a.txt\"]\nshell = \"exit 1\"\n\n\
         [[rules]]\nname = \"b_child\"\ninput = [\"a.txt\"]\noutput = [\"b.txt\"]\n\
         depends_on = [\"a_fails\"]\nshell = \"cat {input[0]} > {output[0]}\"\n\n\
         [[rules]]\nname = \"c_grandchild\"\ninput = [\"b.txt\"]\noutput = [\"c.txt\"]\n\
         depends_on = [\"b_child\"]\nshell = \"cat {input[0]} 2>/dev/null > {output[0]}; exit 0\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-k"])
        .current_dir(dir.path())
        .output()
        .unwrap();

    // The grandchild tolerates a missing input, so if it runs it "succeeds"
    // and writes an empty file — the silent-corruption case this guards.
    assert!(
        !dir.path().join("c.txt").exists(),
        "grandchild of a failed rule must not execute"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("0 succeeded"),
        "no rule should succeed: {stderr}"
    );
    assert!(
        stderr.contains("Blocked rules"),
        "blocked rules should be reported: {stderr}"
    );
    assert!(
        stderr.contains("c_grandchild"),
        "grandchild should be listed as blocked: {stderr}"
    );
}

/// A blocked rule produces no outputs, so it must never be checkpointed as
/// completed — otherwise a later run skips it forever and the pipeline reports
/// success while an output is silently empty.
#[test]
fn cli_run_blocked_rule_is_not_checkpointed() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("chain.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"chain\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"a_fails\"\noutput = [\"a.txt\"]\nshell = \"exit 1\"\n\n\
         [[rules]]\nname = \"b_child\"\ninput = [\"a.txt\"]\noutput = [\"b.txt\"]\n\
         depends_on = [\"a_fails\"]\nshell = \"cat {input[0]} 2>/dev/null > {output[0]}; exit 0\"\n",
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-k"])
        .current_dir(dir.path())
        .output()
        .unwrap();

    let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");
    if checkpoint.exists() {
        let raw = fs::read_to_string(&checkpoint).unwrap();
        assert!(
            !raw.contains("b_child") || !raw.contains("\"completed_rules\":[\"b_child\"]"),
            "blocked rule must not be recorded as completed: {raw}"
        );
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        if let Some(done) = parsed["completed_rules"].as_array() {
            assert!(
                !done.iter().any(|r| r.as_str() == Some("b_child")),
                "blocked rule must not be checkpointed as completed: {raw}"
            );
        }
    }
}

/// Per-rule `checksum = "sha256"` / `checksum = "md5"` (issue #1013 E6):
/// an opted-in rule records output checksums into the checkpoint WITHOUT
/// `--provenance`, keyed by expanded output path and prefixed with the
/// declared algorithm; rules without the field stay unrecorded.
#[test]
fn cli_run_per_rule_checksum_records_without_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("sum.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"sum\"\nversion = \"1.0\"\n\n\
         [[rules]]\nname = \"sha_rule\"\noutput = [\"sha.txt\"]\nchecksum = \"sha256\"\n\
         shell = \"echo sha-payload > {output[0]}\"\n\n\
         [[rules]]\nname = \"md5_rule\"\noutput = [\"md5.txt\"]\nchecksum = \"md5\"\n\
         shell = \"echo md5-payload > {output[0]}\"\n\n\
         [[rules]]\nname = \"plain\"\noutput = [\"plain.txt\"]\n\
         shell = \"echo plain-payload > {output[0]}\"\n",
    )
    .unwrap();

    // Deliberately WITHOUT --provenance: the per-rule opt-in must be enough.
    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .success();

    let raw = fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let checksums = parsed["checksums"].as_object().expect("checksums map");

    // Keys are EXPANDED OUTPUT PATHS (not rule names), values are
    // "<algo>:<hex>" records.
    let sha_record = checksums
        .get("sha.txt")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| {
            panic!("sha.txt must be recorded without --provenance; checksums={checksums:?}")
        });
    assert!(
        sha_record.starts_with("sha256:"),
        "sha256 rule records with sha256 prefix: {sha_record}"
    );
    let md5_record = checksums
        .get("md5.txt")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| {
            panic!("md5.txt must be recorded without --provenance; checksums={checksums:?}")
        });
    assert!(
        md5_record.starts_with("md5:") && md5_record.len() == "md5:".len() + 32,
        "md5 rule records a 32-hex md5 digest: {md5_record}"
    );
    assert!(
        !checksums.contains_key("plain.txt"),
        "rules without the checksum field stay unrecorded: {raw}"
    );
}

/// Per-rule `checksum` must gate the scheduler's pre-process skip
/// (issue #1013 E6): a checkpoint-completed rule whose recorded checksum
/// no longer matches the on-disk content must NOT be pre-skipped as
/// "(already completed)" — it must flow to the executor's freshness gate,
/// which re-executes it. Covers both a plain rule and a `[[values]]`
/// fan-out instance (whose outputs only expand with per-instance
/// bindings).
#[test]
fn cli_run_per_rule_checksum_gates_preprocess_skip() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("tamper.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "tamper"
version = "1.0.0"

[[values]]
name = "smp"
values = ["a", "b"]

[[rules]]
name = "hash_me"
output = ["results/{smp}.txt"]
checksum = "md5"
shell = "mkdir -p results && echo payload-{smp} > {output}"

[[rules]]
name = "plain"
output = ["plain.txt"]
shell = "echo plain > {output}"
"#,
    )
    .unwrap();

    // Run 1: everything executes and checksums are recorded per rule.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("3 succeeded"), "first run: {stderr}");

    // Tamper with one output of the checksum rule (an expanded instance)
    // and one output of the plain rule. The plain rule has no checksum
    // record, so its skip decision stays mtime/existence-based; the
    // checksum rule must re-execute.
    fs::write(dir.path().join("results/a.txt"), "TAMPERED").unwrap();
    fs::write(dir.path().join("plain.txt"), "TAMPERED").unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "rerun failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("hash_me_smp_a (already completed)"),
        "tampered checksum-rule instance must not be pre-skipped: {stderr}"
    );
    assert!(
        stderr.contains("1 succeeded"),
        "exactly the tampered instance re-executes: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("results/a.txt")).unwrap(),
        "payload-a\n",
        "checksum divergence must re-execute and restore the output"
    );
    // Tampered instance is re-recorded with its fresh digest.
    let raw = fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let rec = parsed["checksums"]["results/a.txt"].as_str().unwrap();
    assert!(
        rec.starts_with("md5:"),
        "re-recorded after divergence: {rec}"
    );
    // The plain (no checksum) rule keeps its existence-based skip.
    assert!(
        stderr.contains("plain (already completed)"),
        "non-checksum rule still skips by existence: {stderr}"
    );
}

/// Full `temporary = true` lifecycle: after a successful run the intermediate
/// is deleted and tombstoned; a plain rerun skips the whole chain; deleting a
/// dependent's output lazily regenerates the producer first.
#[test]
fn cli_run_temporary_lifecycle_tombstone_and_lazy_regeneration() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("tmp.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"tmp\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"gen\"\noutput = [\"big.bam\"]\n\
         shell = \"echo data > {output[0]}\"\ntemporary = true\n\n\
         [[rules]]\nname = \"use\"\ninput = [\"big.bam\"]\noutput = [\"result.txt\"]\n\
         depends_on = [\"gen\"]\nshell = \"cat {input[0]} > {output[0]}\"\n",
    )
    .unwrap();

    // 1. First run: both rules execute; the temporary output is deleted
    //    afterwards and a tombstone is recorded in the checkpoint.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("2 succeeded"), "first run: {stderr}");
    assert!(
        !dir.path().join("big.bam").exists(),
        "temporary output deleted after success"
    );
    assert!(dir.path().join("result.txt").exists());
    let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");
    let raw = fs::read_to_string(&checkpoint).unwrap();
    assert!(raw.contains("tombstones"), "tombstone recorded: {raw}");
    assert!(raw.contains("\"gen\""), "producer tombstoned: {raw}");

    // 2. Plain rerun: nothing needs the intermediate — both rules skip and
    //    the deleted output stays deleted.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("0 succeeded, 2 skipped"),
        "rerun skips both: {stderr}"
    );
    assert!(!dir.path().join("big.bam").exists());

    // 3. Delete the dependent's output: `use` must re-run, which lazily
    //    regenerates `gen` first; the intermediate is deleted again after.
    fs::remove_file(dir.path().join("result.txt")).unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("2 succeeded"),
        "lazy regeneration runs producer + dependent: {stderr}"
    );
    assert!(dir.path().join("result.txt").exists());
    assert!(
        !dir.path().join("big.bam").exists(),
        "temporary output deleted again after regeneration"
    );
}

/// The retired post-run `cache_max_age_days` aging sweep (issue #974) must
/// warn and point at `oxo-flow env gc` — a stale workflow can't silently
/// expect pruning. The key still parses (plain [config] entry) and the run
/// succeeds. The survival assertion is load-bearing: the cache entry is
/// backdated beyond the declared 90-day window, so the pre-retirement sweep
/// would delete it, while the retired-key path must keep it.
#[test]
fn cli_run_retired_cache_aging_key_warns_but_run_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("envs");
    fs::create_dir_all(&cache).unwrap();
    let stale = cache.join("stale.txt");
    fs::write(&stale, "stale").unwrap();
    let old_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 100 * 24 * 3600;
    filetime::set_file_mtime(
        &stale,
        filetime::FileTime::from_unix_time(old_unix as i64, 0),
    )
    .unwrap();

    let wf = dir.path().join("retired.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"retired\"\nversion = \"1.0.0\"\n\n\
         [config]\ncache_max_age_days = 90\n\n\
         [[rules]]\nname = \"hello\"\noutput = [\"hello.txt\"]\n\
         shell = \"echo hi > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--cache-dir",
            cache.to_str().unwrap(),
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();

    assert!(output.status.success(), "retired key must not fail the run");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("cache_max_age_days") && stderr.contains("env gc"),
        "warn-once must name the key and point at env gc: {stderr}"
    );
    assert!(stale.exists(), "no aging sweep may delete cache entries");
}

/// A rule skipped by a false `when` condition must be counted once, not once
/// by a pre-pass and again by the executor that actually evaluates it.
#[test]
fn cli_run_condition_skip_counted_once() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("cond.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"cond\"\nversion = \"1.0.0\"\n\n\
         [config]\nmode = \"dna\"\n\n\
         [[rules]]\nname = \"only_rna\"\noutput = [\"rna.txt\"]\n\
         when = 'config.mode == \"rna\"'\nshell = \"echo x > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("0 succeeded, 1 skipped, 0 failed"),
        "one rule skipped once, not twice: {stderr}"
    );
}

/// A `when` condition referencing `{config.*}` must evaluate correctly.
/// The executor's config_values builder and evaluate_condition must both
/// handle the `config.` prefix.
#[test]
fn cli_run_when_condition_sees_config_values() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("argwhen.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"argwhen\"\nversion = \"1.0.0\"\n\n\
         [config]\nmode = { default = \"dna\" }\n\n\
         [[rules]]\nname = \"only_rna\"\noutput = [\"rna.txt\"]\n\
         when = 'config.mode == \"rna\"'\nshell = \"echo ran > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("0 succeeded, 1 skipped, 0 failed"),
        "rule should be skipped when condition is false (mode=dna, when asks for rna): {stderr}"
    );
}

/// When the condition IS true, the rule should execute.
#[test]
fn cli_run_when_condition_matches_config_and_runs() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("argwhen2.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"argwhen2\"\nversion = \"1.0.0\"\n\n\
         [config]\nmode = { default = \"rna\" }\n\n\
         [[rules]]\nname = \"only_rna\"\noutput = [\"rna.txt\"]\n\
         when = 'config.mode == \"rna\"'\nshell = \"echo ran > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("1 succeeded"),
        "rule should execute when condition matches: {stderr}"
    );
    assert!(
        dir.path().join("rna.txt").exists(),
        "output file should exist when rule executed"
    );
}

/// The manifest reserves an empty `signatures` array so that adding bundle
/// signing later is an additive change rather than a manifest format bump.
#[test]
fn cli_publish_manifest_reserves_signatures_field() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("sig.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"sig\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo done > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["publish", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "publish failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );

    let archive = dir.path().join("sig-bundle.tar.zst");
    let file = std::fs::File::open(&archive).unwrap();
    let decoder = zstd::stream::read::Decoder::new(file).unwrap();
    let mut tar = tar::Archive::new(decoder);

    let mut manifest_json = String::new();
    for entry in tar.entries().unwrap() {
        let mut entry = entry.unwrap();
        if entry.path().unwrap().to_string_lossy() == "manifest.json" {
            use std::io::Read as _;
            entry.read_to_string(&mut manifest_json).unwrap();
        }
    }
    assert!(!manifest_json.is_empty(), "manifest.json should be present");

    let manifest: serde_json::Value = serde_json::from_str(&manifest_json).unwrap();
    let signatures = manifest
        .get("signatures")
        .unwrap_or_else(|| panic!("manifest should reserve a signatures field: {manifest_json}"));
    assert!(
        signatures.is_array(),
        "signatures should be an array, got: {signatures}"
    );
    assert!(
        signatures.as_array().unwrap().is_empty(),
        "signatures should be empty until signing is implemented"
    );

    // Verify resources field is present with per-rule and recommendation data
    let resources = manifest
        .get("resources")
        .unwrap_or_else(|| panic!("manifest should include a resources field: {manifest_json}"));
    assert!(
        resources.get("rules").unwrap().is_array(),
        "resources.rules should be an array"
    );
    let recommendations = resources
        .get("recommendations")
        .expect("resources.recommendations should be present");
    assert!(
        recommendations
            .get("min_threads")
            .unwrap()
            .as_u64()
            .unwrap()
            >= 1,
        "recommendations.min_threads should be >= 1"
    );
}

/// Bundles must not extract to a predictable path. The old
/// `temp_dir()/oxo-bundle-<pid>` location could be pre-created by another user
/// on a shared machine, and PIDs are reused.
#[test]
fn cli_run_bundle_extracts_to_unpredictable_dir() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("tmp.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"tmp\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo done > {output[0]}\"\n",
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["publish", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let archive = dir.path().join("tmp-bundle.tar.zst");
    assert!(archive.exists(), "bundle should exist");

    let output = oxo_flow_cmd()
        .args(["run", "--bundle", archive.to_str().unwrap(), "--yes"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "bundle run failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The pid-derived path must no longer be the extraction target.
    let legacy = std::env::temp_dir().join(format!("oxo-bundle-{}", std::process::id()));
    assert!(
        !legacy.exists(),
        "extraction must not use the predictable pid-based path: {}",
        legacy.display()
    );
}

/// The dry-run -j suggestion must be capped by DAG width: a single-rule
/// workflow has nothing to parallelize, so -j 1 is the professional
/// suggestion regardless of machine threads.
#[test]
fn cli_dry_run_suggestion_capped_by_dag_width() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("single.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"single\"\n\n[[rules]]\nname = \"only\"\noutput = [\"out.txt\"]\nshell = \"echo hi > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("-j 1"),
        "single-rule workflow should suggest -j 1, got: {stderr}"
    );
}

/// A two-rule sequential chain also has width 1 → -j 1.
#[test]
fn cli_dry_run_suggestion_sequential_chain() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("chain.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"chain\"\n\n[[rules]]\nname = \"a\"\noutput = [\"mid.txt\"]\nshell = \"echo a > {output[0]}\"\n\n[[rules]]\nname = \"b\"\ninput = [\"mid.txt\"]\noutput = [\"out.txt\"]\nshell = \"cat {input[0]} > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("-j 1"),
        "sequential chain should suggest -j 1, got: {stderr}"
    );
}

/// Two independent rules (width 2) with 1-thread declarations should
/// suggest -j 2 on machines with >= 2 threads.
#[test]
fn cli_dry_run_suggestion_parallel_width() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("parallel.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"parallel\"\n\n[[rules]]\nname = \"x\"\noutput = [\"x.txt\"]\nshell = \"echo x > {output[0]}\"\n\n[[rules]]\nname = \"y\"\noutput = [\"y.txt\"]\nshell = \"echo y > {output[0]}\"\n",
    )
    .unwrap();

    let output = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    // Width=2, 1-thread rules: suggestion should be exactly -j 2
    assert!(
        stderr.contains("-j 2"),
        "two independent rules should suggest -j 2, got: {stderr}"
    );
}

// ─── Config-change impact analysis (issue #62) ──────────────────────────────

fn write_impact_workflow(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let wf = dir.join(format!("{name}.oxoflow"));
    fs::write(
        &wf,
        r#"[workflow]
name = "impact"
version = "1.0.0"

[config]
min_quality = "20"

[[rules]]
name = "upstream"
output = ["up.txt"]
shell = "echo up > {output}"

[[rules]]
name = "param"
input = ["up.txt"]
output = ["param.txt"]
shell = "echo q={config.min_quality} > {output}"

[[rules]]
name = "downstream"
input = ["param.txt"]
output = ["down.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    wf
}

/// Changing a config key via CLI override re-runs only the rules that
/// reference it plus their downstream; upstream rules keep the checkpoint.
#[test]
fn cli_config_change_invalidates_only_referencing_rules() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_impact_workflow(dir.path(), "impact");

    // First run: everything executes with min_quality = 20.
    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run1.status.success(),
        "run1 failed: {}",
        String::from_utf8_lossy(&run1.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("param.txt")).unwrap(),
        "q=20\n"
    );

    // Second run, identical: everything hits the checkpoint, no summary.
    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    let stderr2 = String::from_utf8_lossy(&run2.stderr);
    assert!(
        !stderr2.contains("Config change:"),
        "no change expected: {stderr2}"
    );
    assert!(
        stderr2.contains("3 skipped"),
        "all rules should skip: {stderr2}"
    );

    // Third run with min_quality=30: upstream keeps the checkpoint, param and
    // its downstream re-execute with the new value.
    let run3 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "min_quality=30"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run3.status.success(),
        "run3 failed: {}",
        String::from_utf8_lossy(&run3.stderr)
    );
    let stderr3 = String::from_utf8_lossy(&run3.stderr);
    assert!(
        stderr3.contains("Config change:"),
        "expected summary: {stderr3}"
    );
    assert!(
        stderr3.contains("min_quality: 20 → 30"),
        "expected old→new: {stderr3}"
    );
    assert!(
        stderr3.contains("re-running 2/3"),
        "expected 2 re-runs: {stderr3}"
    );
    assert!(
        stderr3.contains("already completed"),
        "upstream must skip: {stderr3}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("param.txt")).unwrap(),
        "q=30\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("down.txt")).unwrap(),
        "q=30\n"
    );

    // Fourth run WITHOUT the override: effective config flips back to 20, so
    // the referencing rules re-run again (comparison is on effective config,
    // which includes CLI overrides — outputs must match what was run).
    let run4 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run4.status.success());
    let stderr4 = String::from_utf8_lossy(&run4.stderr);
    assert!(
        stderr4.contains("min_quality: 30 → 20"),
        "expected 30 → 20: {stderr4}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("param.txt")).unwrap(),
        "q=20\n"
    );

    // --rerun forces everything and suppresses the change summary.
    let run5 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--rerun"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run5.status.success());
    let stderr5 = String::from_utf8_lossy(&run5.stderr);
    assert!(
        !stderr5.contains("Config change:"),
        "summary suppressed under --rerun: {stderr5}"
    );
    assert!(
        !stderr5.contains("already completed"),
        "nothing skipped under --rerun: {stderr5}"
    );
}

/// Editing a rule's shell invalidates exactly that rule plus downstream.
#[test]
fn cli_rule_edit_invalidates_rule_and_downstream() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_impact_workflow(dir.path(), "edit");

    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run1.status.success());

    // Edit the param rule's shell (add a marker to the output).
    let toml = fs::read_to_string(&wf).unwrap();
    let edited = toml.replace(
        "shell = \"echo q={config.min_quality} > {output}\"",
        "shell = \"echo q={config.min_quality}-edited > {output}\"",
    );
    assert_ne!(toml, edited, "workflow edit must take effect");
    fs::write(&wf, edited).unwrap();

    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run2.status.success(),
        "run2 failed: {}",
        String::from_utf8_lossy(&run2.stderr)
    );
    let stderr = String::from_utf8_lossy(&run2.stderr);
    assert!(
        stderr.contains("rule definition changed: param"),
        "expected fingerprint mismatch for param: {stderr}"
    );
    assert!(
        stderr.contains("already completed"),
        "upstream must skip: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("param.txt")).unwrap(),
        "q=20-edited\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("down.txt")).unwrap(),
        "q=20-edited\n"
    );
}

/// A checkpoint without config tracking (pre-#62) is adopted as a baseline:
/// nothing re-runs on the first post-upgrade run, and detection works from
/// the next run onward.
#[test]
fn cli_legacy_checkpoint_adopts_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_impact_workflow(dir.path(), "legacy");

    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run1.status.success());

    // Strip the tracking fields to simulate a checkpoint written by an
    // oxo-flow version that predates config tracking.
    let checkpoint_path = dir.path().join(".oxo-flow/checkpoint.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&checkpoint_path).unwrap()).unwrap();
    let obj = json.as_object_mut().unwrap();
    obj.remove("config_snapshot");
    obj.remove("rule_fingerprints");
    fs::write(
        &checkpoint_path,
        serde_json::to_string_pretty(&json).unwrap(),
    )
    .unwrap();

    // Post-upgrade run: legacy notice, everything reused, baseline recorded.
    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    let stderr2 = String::from_utf8_lossy(&run2.stderr);
    assert!(
        stderr2.contains("predates config tracking"),
        "expected legacy notice: {stderr2}"
    );
    assert!(
        stderr2.contains("3 skipped"),
        "legacy run must reuse: {stderr2}"
    );

    // From now on, config changes are detected.
    let run3 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "min_quality=30"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run3.status.success());
    let stderr3 = String::from_utf8_lossy(&run3.stderr);
    assert!(
        stderr3.contains("Config change:"),
        "expected summary: {stderr3}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("param.txt")).unwrap(),
        "q=30\n"
    );
}

/// When a config change flips a rule's `when` condition to false, the change
/// is detected once and then stays quiet: the summary must not re-print on
/// every subsequent run.
#[test]
fn cli_when_flip_detected_once() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("whenflip.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "whenflip"
version = "1.0.0"

[config]
enable = "true"

[[rules]]
name = "upstream"
output = ["up.txt"]
shell = "echo up > {output}"

[[rules]]
name = "gated"
input = ["up.txt"]
output = ["gated.txt"]
when = "config.enable"
shell = "echo gated > {output}"
"#,
    )
    .unwrap();

    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run1.status.success());
    assert!(dir.path().join("gated.txt").exists());

    // enable=false: gated is invalidated, re-submitted, and skipped by its
    // condition. The change is reported once.
    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "enable=false"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    let stderr2 = String::from_utf8_lossy(&run2.stderr);
    assert!(
        stderr2.contains("Config change:"),
        "expected summary: {stderr2}"
    );
    // gated is re-submitted (invalidated) but its `when` condition now
    // evaluates to false: no rule succeeds, both end up skipped.
    assert!(
        stderr2.contains("0 succeeded, 2 skipped"),
        "gated must be condition-skipped: {stderr2}"
    );

    // Third run with the same config: no summary (detection is idempotent).
    let run3 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "enable=false"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run3.status.success());
    let stderr3 = String::from_utf8_lossy(&run3.stderr);
    assert!(
        !stderr3.contains("Config change:"),
        "summary must not repeat after the flip: {stderr3}"
    );
}

/// A completed rule with `{config.x}` outputs whose files were deleted is
/// detected and re-executed (the pre-process existence check expands config
/// placeholders before testing the path).
#[test]
fn cli_config_var_output_existence_check() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("cfgout.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "cfgout"
version = "1.0.0"

[config]
outdir = "results"

[[rules]]
name = "step"
output = ["{config.outdir}/x.txt"]
shell = "echo hi > {output}"
"#,
    )
    .unwrap();

    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run1.status.success());
    assert!(dir.path().join("results/x.txt").exists());

    // Delete the output but keep the checkpoint: the rule must re-run.
    fs::remove_file(dir.path().join("results/x.txt")).unwrap();
    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    assert!(
        dir.path().join("results/x.txt").exists(),
        "output must be recreated: {}",
        String::from_utf8_lossy(&run2.stderr)
    );
}

/// Editing a reference build command rebuilds the artifact and invalidates
/// the rules that consume it through declared inputs.
#[test]
fn cli_reference_rebuild_invalidates_consumers() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("refcons.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "refcons"
version = "1.0.0"

[config]
ref_dir = "refs"

[[references]]
name = "genome_idx"
source = "genome.fa"
output = "{config.ref_dir}/genome.idx"
build = "mkdir -p {config.ref_dir} && echo built-v1 > {output}"

[[rules]]
name = "use_ref"
input = ["{config.ref_dir}/genome.idx"]
output = ["result.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    fs::write(dir.path().join("genome.fa"), b"AAAA").unwrap();

    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run1.status.success());
    assert_eq!(
        fs::read_to_string(dir.path().join("result.txt")).unwrap(),
        "built-v1\n"
    );

    // Second run: fingerprint matches, nothing rebuilt or re-run.
    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    let stderr2 = String::from_utf8_lossy(&run2.stderr);
    assert!(
        !stderr2.contains("Building"),
        "no rebuild expected: {stderr2}"
    );

    // Edit the build command: artifact rebuilds AND the consumer re-runs.
    let toml = fs::read_to_string(&wf).unwrap();
    fs::write(&wf, toml.replace("built-v1", "built-v2")).unwrap();
    let run3 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run3.status.success(),
        "run3 failed: {}",
        String::from_utf8_lossy(&run3.stderr)
    );
    let stderr3 = String::from_utf8_lossy(&run3.stderr);
    assert!(
        stderr3.contains("definition, source content, or referenced config changed"),
        "expected rebuild: {stderr3}"
    );
    assert!(
        stderr3.contains("invalidated 1 rule: use_ref"),
        "consumer must be invalidated: {stderr3}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("result.txt")).unwrap(),
        "built-v2\n"
    );
}

#[test]
fn cli_reference_self_writing_build_does_not_rebuild_loop() {
    // A build that creates/rewrites its own source (download-then-index)
    // changes the source mtime DURING the build. The checkpoint must store
    // the POST-build fingerprint, or every subsequent run sees a
    // pre-build-vs-post-build mismatch and rebuilds forever.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("selffetch.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "selffetch"
version = "1.0.0"

[[references]]
name = "self_idx"
source = "genome.fa"
output = "genome.idx"
build = "cat seed.fa > genome.fa && cat genome.fa > genome.idx"

[[rules]]
name = "use_ref"
input = ["genome.idx"]
output = ["result.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    fs::write(dir.path().join("seed.fa"), b"AAAA").unwrap();

    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run1.status.success(),
        "run1 failed: {}",
        String::from_utf8_lossy(&run1.stderr)
    );
    assert!(String::from_utf8_lossy(&run1.stderr).contains("Building"));

    // Runs 2 and 3: the source state after run1's build matches the stored
    // fingerprint — no rebuild, no loop.
    for i in 2..=3 {
        let run = oxo_flow_cmd()
            .args(["run", wf.to_str().unwrap()])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(run.status.success(), "run{i} failed");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(
            !stderr.contains("Building"),
            "run{i} must not rebuild: {stderr}"
        );
    }
}

#[test]
fn cli_reference_touch_reports_freshness_not_content_change() {
    // Touching the source (mtime moves, content identical) must report
    // "source is newer than output" — the freshness branch — not the
    // generic definition/content message.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("touchref.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "touchref"
version = "1.0.0"

[[references]]
name = "t_idx"
source = "genome.fa"
output = "genome.idx"
build = "cat {input} > {output}"

[[rules]]
name = "use_ref"
input = ["genome.idx"]
output = ["result.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    fs::write(dir.path().join("genome.fa"), b"AAAA").unwrap();

    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run1.status.success());

    // Move the mtime forward WITHOUT changing content or size.
    let src = dir.path().join("genome.fa");
    let now = std::time::SystemTime::now() + std::time::Duration::from_secs(30);
    filetime::set_file_mtime(&src, filetime::FileTime::from_system_time(now)).unwrap();

    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    let stderr2 = String::from_utf8_lossy(&run2.stderr);
    assert!(
        stderr2.contains("source is newer than output"),
        "expected freshness reason, got: {stderr2}"
    );
}

// ─── #99 B1: sensitive values are masked in captured output ────────────────

/// Values of `[config_meta.*] sensitive = true` keys must never reach the
/// checkpoint, the report snapshot, or the failure output — they are masked
/// at the executor capture boundary (issue #99 B1).
#[test]
fn cli_sensitive_values_masked_in_checkpoint_and_report() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("mask.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "mask"
version = "1.0.0"

[config]
api_token = { default = "s3cr3t-token-42", sensitive = true }

[[rules]]
name = "leak"
output = ["leak.txt"]
shell = "echo 'token is s3cr3t-token-42' && echo 'token is s3cr3t-token-42' >&2 && echo done > {output}"
"#,
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run.status.success());

    let cp = fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap();
    assert!(
        !cp.contains("s3cr3t-token-42"),
        "checkpoint must not contain the raw sensitive value"
    );
    // Sensitive values are stored as irreversible SHA-256 digests in the
    // snapshot (config-impact semantics), not the plain "***" marker —
    // the digest keeps change detection working without leaking length
    // or value.
    assert!(
        cp.contains("sha256:"),
        "checkpoint must store sensitive values as sha256 digests: {cp}"
    );

    let snaps = snapshot_files(dir.path());
    assert!(!snaps.is_empty(), "run must produce a report snapshot");
    let snap = fs::read_to_string(&snaps[0]).unwrap();
    assert!(
        !snap.contains("s3cr3t-token-42"),
        "report snapshot must not contain the raw sensitive value"
    );
}

// ─── #99 B2: rule-level `required = false` (continue-on-error) ─────────────

/// A failed non-required rule must not fail the run: dependents are blocked,
/// the failure is surfaced in the summary, and the exit code stays 0.
#[test]
fn cli_non_required_rule_failure_does_not_fail_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("besteffort.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "besteffort"
version = "1.0.0"

[[rules]]
name = "qc"
output = ["qc.txt"]
required = false
shell = "echo 'qc is broken' >&2 && exit 1"

[[rules]]
name = "analyze"
input = ["qc.txt"]
output = ["analyze.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "non-required failure must not fail the run: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("non-required"),
        "summary must surface the non-required failure: {stderr}"
    );
    assert!(
        stderr.contains("Blocked rules") && stderr.contains("analyze"),
        "dependents of a failed rule must be blocked: {stderr}"
    );
    assert!(
        !dir.path().join("analyze.txt").exists(),
        "blocked dependent must not produce output"
    );

    // JSON mode: the run status is completed, with the non-required failure
    // counted separately from required failures.
    let json_run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(json_run.status.success());
    let parsed: serde_json::Value =
        serde_json::from_slice(&json_run.stdout).expect("valid JSON output");
    assert_eq!(parsed["status"], "completed");
    assert_eq!(parsed["results"]["failed"], 0);
    assert_eq!(
        parsed["results"]["non_required_failed"], 1,
        "non-required failures must be counted separately: {parsed}"
    );
}

/// Control: a required (default) rule failure keeps failing the run.
#[test]
fn cli_required_rule_failure_still_fails_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("strict.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "strict"
version = "1.0.0"

[[rules]]
name = "qc"
output = ["qc.txt"]
shell = "exit 1"

[[rules]]
name = "analyze"
input = ["qc.txt"]
output = ["analyze.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !run.status.success(),
        "required rule failure must fail the run"
    );
}

// ─── #99 B1 review follow-up: the verbose plan print must not leak ────────

/// `--verbose` prints the config-expanded shell command; sensitive values
/// must be masked there like every other log surface.
#[test]
fn cli_verbose_plan_print_masks_sensitive_values() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("v.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "v"
version = "1.0.0"

[config]
api_token = { default = "s3cr3t-token-42", sensitive = true }

[[rules]]
name = "step"
output = ["out.txt"]
shell = "echo {config.api_token} > {output}"
"#,
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap(), "--verbose"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stdout.contains("s3cr3t-token-42") && !stderr.contains("s3cr3t-token-42"),
        "the verbose plan print must mask sensitive values\nstdout: {stdout}\nstderr: {stderr}"
    );
}

// ─── #97 follow-up: reference checkpoint lives at the documented path ──────

/// Older builds wrote the reference checkpoint into a doubly-nested
/// `.oxo-flow/.oxo-flow/` directory (the parent already ends in
/// `.oxo-flow`). The fix reads/writes the documented single-level path and
/// migrates an existing doubled file over once.
#[test]
fn cli_reference_checkpoint_uses_documented_path_and_migrates() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("path.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "path"
version = "1.0.0"

[[references]]
name = "idx"
source = "genome.fa"
output = "genome.idx"
build = "cat {input} > {output}"
"#,
    )
    .unwrap();
    fs::write(dir.path().join("genome.fa"), b"AAAA").unwrap();
    fs::write(dir.path().join("genome.idx"), b"AAAA").unwrap();

    // Seed the OLD doubled path with a stored fingerprint.
    let doubled = dir.path().join(".oxo-flow/.oxo-flow");
    fs::create_dir_all(&doubled).unwrap();
    fs::write(
        doubled.join("reference-checkpoint.json"),
        r#"{"idx":"legacy-fp"}"#,
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run.status.success());

    // The doubled file is migrated to the documented single-level path.
    assert!(
        dir.path()
            .join(".oxo-flow/reference-checkpoint.json")
            .exists(),
        "the documented single-level checkpoint path must be used"
    );
    assert!(
        !doubled.join("reference-checkpoint.json").exists(),
        "the doubled path must be migrated away"
    );
}

// ─── #97 follow-up: legacy reference adoption must persist ─────────────────

/// The legacy (array-format) checkpoint adopts the current fingerprint in
/// memory only — the adoption never reached the file, so the entry stayed
/// "" forever and each run silently re-adopted the CURRENT source state:
/// the content guard could never fire. The adoption must persist.
#[test]
fn cli_reference_legacy_adoption_persists_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("legacy.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "legacy"
version = "1.0.0"

[[references]]
name = "idx"
source = "genome.fa"
output = "genome.idx"
build = "cat {input} > {output}"

[[rules]]
name = "use_idx"
input = ["genome.idx"]
output = ["result.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    fs::write(dir.path().join("genome.fa"), b">chr1\nAAAA").unwrap();
    // Park the source mtime in the past so the freshness path (source newer
    // than output) can never fire — only the fingerprint can catch the
    // rewrite, which is what this test pins.
    filetime::set_file_mtime(
        dir.path().join("genome.fa"),
        filetime::FileTime::from_unix_time(1_600_000_000, 0),
    )
    .unwrap();
    // Pre-seed the artifact AND a legacy array-format checkpoint.
    fs::write(dir.path().join("genome.idx"), b"AAAA").unwrap();
    let ck_dir = dir.path().join(".oxo-flow");
    fs::create_dir_all(&ck_dir).unwrap();
    fs::write(ck_dir.join("reference-checkpoint.json"), r#"["idx"]"#).unwrap();

    // Run 1: legacy adoption, no rebuild.
    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run1.status.success());
    assert!(
        !String::from_utf8_lossy(&run1.stderr).contains("Building"),
        "legacy adoption must not rebuild: {}",
        String::from_utf8_lossy(&run1.stderr)
    );

    // Same-path content rewrite with a PRESERVED mtime — the exact class
    // the content guard exists to catch.
    let mtime = filetime::FileTime::from_last_modification_time(
        &fs::metadata(dir.path().join("genome.fa")).unwrap(),
    );
    fs::write(dir.path().join("genome.fa"), b">chr2\nBBBB").unwrap();
    filetime::set_file_mtime(dir.path().join("genome.fa"), mtime).unwrap();

    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    assert!(
        String::from_utf8_lossy(&run2.stderr).contains("Building"),
        "a persisted adoption must guard later rewrites: {}",
        String::from_utf8_lossy(&run2.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("genome.idx")).unwrap(),
        ">chr2\nBBBB",
        "the rebuilt artifact must carry the new source content"
    );
}

// ─── #112 elasticity: --module runs one include module only ───────────────

/// A composed workflow (two modules + host rules) runs ONLY the selected
/// module plus the producers of its declared inputs — the clinical-pipeline
/// partial-run scenario (clindet-style composition).
#[test]
fn cli_run_module_runs_only_that_module() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("germline.oxoflow"),
        r#"[workflow]
name = "germline"
version = "1.0.0"

[[rules]]
name = "call"
input = ["bam/n.bam"]
output = ["vcf/n.vcf"]
shell = "cp bam/n.bam vcf/n.vcf"
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("somatic.oxoflow"),
        r#"[workflow]
name = "somatic"
version = "1.0.0"

[[rules]]
name = "mutect"
input = ["bam/n.bam"]
output = ["vcf/somatic.vcf"]
shell = "cp bam/n.bam vcf/somatic.vcf"
"#,
    )
    .unwrap();
    let wf = dir.path().join("main.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "composed"
version = "1.0.0"

[[include]]
path = "germline.oxoflow"
inputs = ["bam/n.bam"]
outputs = ["vcf/n.vcf"]

[[include]]
path = "somatic.oxoflow"
inputs = ["bam/n.bam"]
outputs = ["vcf/somatic.vcf"]

[[rules]]
name = "align"
output = ["bam/n.bam"]
shell = "echo reads > bam/n.bam"
"#,
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--module", "germline"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "module run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        dir.path().join("vcf/n.vcf").exists(),
        "the module rule must run"
    );
    assert!(
        !dir.path().join("vcf/somatic.vcf").exists(),
        "rules outside the module must NOT run"
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains("Running: call"), "module rule: {stderr}");
    assert!(
        stderr.contains("Running: align"),
        "input producer: {stderr}"
    );
    assert!(
        !stderr.contains("Running: mutect"),
        "outside-module rule must not execute: {stderr}"
    );
}

// ─── #887: module-grouped run output ───────────────────────────────────────

/// With [[include]] modules the DAG plan listing groups under module headers
/// (issue #887). The header text is `Title — N rules` (curated
/// module_display title), and the per-rule lines keep the flat listing's
/// `N. name` shape with a global running number so plan position stays
/// greppable across groups.
#[test]
fn cli_run_plan_listing_groups_by_module() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("germline.oxoflow"),
        r#"[workflow]
name = "germline"
version = "1.0.0"

[[rules]]
name = "call"
input = ["bam/n.bam"]
output = ["vcf/n.vcf"]
shell = "cp bam/n.bam vcf/n.vcf"
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("somatic.oxoflow"),
        r#"[workflow]
name = "somatic"
version = "1.0.0"

[[rules]]
name = "mutect"
input = ["bam/n.bam"]
output = ["vcf/somatic.vcf"]
shell = "cp bam/n.bam vcf/somatic.vcf"
"#,
    )
    .unwrap();
    let wf = dir.path().join("main.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "composed"
version = "1.0.0"

[[include]]
path = "germline.oxoflow"
inputs = ["bam/n.bam"]
outputs = ["vcf/n.vcf"]

[[include]]
path = "somatic.oxoflow"
inputs = ["bam/n.bam"]
outputs = ["vcf/somatic.vcf"]

[[rules]]
name = "align"
output = ["bam/n.bam"]
shell = "echo reads > bam/n.bam"
"#,
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stderr = String::from_utf8_lossy(&run.stderr);

    // The global DAG header and count are unchanged.
    assert!(
        stderr.contains("DAG: 3 rules in dependency order"),
        "DAG header: {stderr}"
    );

    // Module groups appear with their curated display titles.
    assert!(
        stderr.contains("Germline — 1 rule"),
        "germline group: {stderr}"
    );
    assert!(
        stderr.contains("Somatic — 1 rule"),
        "somatic group: {stderr}"
    );
    assert!(
        stderr.contains("Main workflow — 1 rule"),
        "main bucket: {stderr}"
    );

    // Global numbering survives grouping (DAG order: align, mutect, call).
    assert!(stderr.contains("  2. mutect"), "global numbering: {stderr}");
}

/// A workflow with no [[include]] modules keeps the flat plan listing and
/// the flat Failed/Blocked shapes exactly as before (grouping is
/// opt-in-by-structure — regression guard for issue #887).
#[test]
fn cli_run_single_file_output_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("flat.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "flat"
version = "1.0.0"

[[rules]]
name = "fail_rule"
output = ["out/never.txt"]
shell = "exit 1"
"#,
    )
    .unwrap();

    // --keep-going exercises the completion-path summary (the abort path now
    // prints the same listing via the shared narrate_failure_summary helper,
    // issue #1588 defect 4).
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "1", "--keep-going"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!run.status.success(), "fail_rule must fail the run");
    let stderr = String::from_utf8_lossy(&run.stderr);

    // Flat plan listing, no module headers.
    assert!(
        stderr.contains("DAG: 1 rules in dependency order"),
        "{stderr}"
    );
    assert!(stderr.contains("  1. fail_rule"), "{stderr}");
    assert!(
        !stderr.contains("Main workflow"),
        "no group header without modules: {stderr}"
    );

    // Flat failed-rules listing (no group sub-headers).
    assert!(stderr.contains("Failed rules:"), "{stderr}");
    assert!(stderr.contains("  ✗ fail_rule"), "{stderr}");
    assert!(
        !stderr.contains("Main workflow ("),
        "no group sub-headers without modules: {stderr}"
    );
}

/// Failures under [[include]] modules group under module headers in the
/// final Failed rules listing (issue #887); per-line content stays
/// `✗ name — reason`.
#[test]
fn cli_run_failed_rules_group_by_module() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("germline.oxoflow"),
        r#"[workflow]
name = "germline"
version = "1.0.0"

[[rules]]
name = "call"
input = ["bam/n.bam"]
output = ["vcf/n.vcf"]
shell = "exit 4"
"#,
    )
    .unwrap();
    let wf = dir.path().join("main.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "composed"
version = "1.0.0"

[[include]]
path = "germline.oxoflow"
inputs = ["bam/n.bam"]
outputs = ["vcf/n.vcf"]

[[rules]]
name = "align"
output = ["bam/n.bam"]
shell = "echo reads > bam/n.bam"
"#,
    )
    .unwrap();

    // --keep-going so the Failed rules summary prints after call's failure.
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "1", "--keep-going"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!run.status.success(), "call must fail (shell exits 4)");
    let stderr = String::from_utf8_lossy(&run.stderr);

    assert!(stderr.contains("Failed rules:"), "header: {stderr}");
    assert!(
        stderr.contains("Germline (1):"),
        "module group sub-header: {stderr}"
    );
    assert!(
        stderr.contains("    ✗ call"),
        "grouped failure line: {stderr}"
    );
}

// ─── #101: rule subprocesses never block on stdin ─────────────────────────

/// Contract smoke test: rule shells must observe null stdin (issue #101).
///
/// Honest caveat: tokio's spawn default is INHERIT, and `spawn_rule_shell`
/// pins `stdin(Stdio::null())` explicitly — this test guards that contract.
/// It cannot serve as a RED proof for the line's removal in sandboxed CI:
/// held-open pipes deliver immediate EOF to `read` there, so both inherit
/// and null behave identically in this environment. The behavioral
/// difference (a TTY-launched run handing the terminal to stdin-polling
/// tools) is the real motivation and is documented at the spawn site.
#[test]
fn cli_rule_shell_gets_null_stdin() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("stdin.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "stdin"
version = "1.0.0"

[[rules]]
name = "reader"
output = ["out.txt"]
shell = 'if read -t 8 x; then echo "got:$x" > out.txt; else echo eof > out.txt; fi'
"#,
    )
    .unwrap();

    // Launch the CLI with a HELD-OPEN stdin pipe: under the historical
    // inherit behavior the rule's `read -t 8` would sit on the pipe for
    // the full timeout and write "timeout"; with the executor's null stdin
    // it sees an immediate EOF and writes "eof". The content assertion
    // distinguishes the two without timing.
    // Raw std Command: assert_cmd's wrapper does not expose stdin config.
    let mut child = std::process::Command::new(workspace_bin("oxo-flow"))
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Keep the pipe's write end open for the whole run.
    let held_open = child.stdin.take();
    let run = child.wait_with_output().unwrap();
    drop(held_open);
    assert!(
        run.status.success(),
        "rule must succeed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "eof\n",
        "the rule shell must observe null stdin (immediate EOF), not a held pipe"
    );
}

// ─── #92: workflow-global shell prelude (set -euo pipefail) ───────────────

/// Without a prelude, an intermediate failing command does NOT fail the
/// rule (bash -c keeps going) — the silent-broken-output class the prelude
/// exists to close.
#[test]
fn cli_shell_prelude_makes_intermediate_failure_fail_the_rule() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("strict.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "strict"
version = "1.0.0"

[defaults]
shell_prelude = "set -euo pipefail"

[[rules]]
name = "boom"
output = ["out.txt"]
shell = "false; echo done > out.txt"
"#,
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !run.status.success(),
        "an intermediate failure must fail the rule under set -e: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    // -u: referencing an undefined variable must fail too.
    fs::write(
        &wf,
        r#"[workflow]
name = "strict"
version = "1.0.0"

[defaults]
shell_prelude = "set -euo pipefail"

[[rules]]
name = "boom"
output = ["out.txt"]
shell = "echo $UNDEFINED_XYZ; echo ok > out.txt"
"#,
    )
    .unwrap();
    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !run2.status.success(),
        "an undefined variable must fail the rule under set -u: {}",
        String::from_utf8_lossy(&run2.stderr)
    );
}

/// Control: without a prelude, the same command keeps the historical
/// behavior (the intermediate failure is masked by the last command's
/// success) — opt-in semantics, existing workflows unchanged.
#[test]
fn cli_shell_without_prelude_keeps_historical_behavior() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("loose.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "loose"
version = "1.0.0"

[[rules]]
name = "boom"
output = ["out.txt"]
shell = "false; echo done > out.txt"
"#,
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run.status.success());
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "done\n"
    );
}

// ─── #71: run flags after positional overrides get actionable errors ───────

/// clap's trailing config_overrides positional (allow_hyphen_values) cannot
/// distinguish `--json` the flag from `--json` a hyphen-value, so flags typed
/// after `KEY=VALUE` land in the override list. They must fail with targeted
/// guidance instead of a confusing "invalid config flag" — while the three
/// override forms and the flags-first ordering keep working.
#[test]
fn cli_run_flags_after_overrides_get_actionable_error() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("trail.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "trail"
version = "1.0.0"

[config]
min_quality = "20"

[[rules]]
name = "param"
output = ["param.txt"]
shell = "echo q={config.min_quality} > {output}"
"#,
    )
    .unwrap();

    // 1. Long flag after a positional override: targeted error, not a run.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "min_quality=30", "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "--json after KEY=VALUE must error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("command flag, not a config override"),
        "expected actionable guidance, got: {stderr}"
    );
    assert!(
        stderr.contains("--json"),
        "error must name the offending flag: {stderr}"
    );
    assert!(
        !stderr.contains("invalid config flag: '--json'"),
        "old confusing error must be gone: {stderr}"
    );

    // 2. Short flag after a positional override: same targeted error.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "min_quality=30", "-j", "4"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("command flag, not a config override") && stderr.contains("-j"),
        "short flags need the same guidance: {stderr}"
    );

    // 3. --KEY VALUE form still works (allow_hyphen_values contract).
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--min_quality", "40"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "--KEY VALUE form must keep working: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("param.txt")).unwrap(),
        "q=40\n"
    );

    // 4. --KEY=VALUE form still works.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--min_quality=50"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "--KEY=VALUE form must keep working: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("param.txt")).unwrap(),
        "q=50\n"
    );

    // 5. Flags before positionals: the documented ordering, everything works.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--json", "min_quality=60"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "flags-first ordering must work: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("stdout must be pure JSON");
    assert_eq!(parsed["command"], "run");
    assert_eq!(
        fs::read_to_string(dir.path().join("param.txt")).unwrap(),
        "q=60\n"
    );
}

// ─── Incremental data arrival (--samples ready, issue #63) ──────────────────

/// dry-run reports per-sample readiness: which samples have complete entry
/// inputs, which are waiting, and exactly which files are missing. --json
/// exposes the same report machine-readably.
#[test]
fn cli_dry_run_reports_sample_readiness() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("ready.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"ready\"\nversion = \"1.0.0\"\n\n[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\", \"S3\"]\n\n[[rules]]\nname = \"qc\"\ninput = [\"data/{sample}_R1.fastq.gz\", \"data/{sample}_R2.fastq.gz\"]\noutput = [\"results/{sample}.qc.txt\"]\nshell = \"cat {input} > {output}\"\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("data")).unwrap();
    for sample in ["S1", "S2"] {
        fs::write(dir.path().join(format!("data/{sample}_R1.fastq.gz")), b"x").unwrap();
        fs::write(dir.path().join(format!("data/{sample}_R2.fastq.gz")), b"x").unwrap();
    }
    // S3_R1 exists but S3_R2 has not arrived yet — S3 is waiting.
    fs::write(dir.path().join("data/S3_R1.fastq.gz"), b"x").unwrap();

    // Human output: aggregate counts + grouped waiting list with missing files.
    // S3_R2 is a required source input with no producer, so the plan is not
    // runnable (issue #1646) — the readiness report still renders.
    let out = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "missing required sample data must make dry-run non-zero"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Sample readiness: 2/3 complete, 1 waiting"),
        "expected readiness summary, got:\n{stderr}"
    );
    assert!(
        stderr.contains("S3 (missing: data/S3_R2.fastq.gz)"),
        "waiting sample must list its missing files, got:\n{stderr}"
    );
    assert!(
        stderr.contains("plan is not runnable") && !stderr.contains("To execute:"),
        "blocked plan must not suggest execution, got:\n{stderr}"
    );

    // Machine output: samples block with ready names and per-sample missing.
    let out = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap(), "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "JSON mode must exit non-zero too");
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("stdout must be pure JSON");
    let samples = &parsed["samples"];
    assert_eq!(samples["total"], 3);
    assert_eq!(samples["ready"], 2);
    assert_eq!(samples["waiting_count"], 1);
    assert_eq!(samples["ready_names"], serde_json::json!(["S1", "S2"]));
    assert_eq!(
        samples["waiting"][0]["missing"],
        serde_json::json!(["data/S3_R2.fastq.gz"])
    );
    assert_eq!(parsed["runnable"], serde_json::json!(false));
    assert_eq!(
        parsed["missing_inputs"],
        serde_json::json!(["data/S3_R2.fastq.gz"])
    );
    assert!(
        parsed["blocked"].as_array().is_some_and(|blocked| blocked
            .iter()
            .any(|entry| entry["code"] == "MISSING_SOURCE")),
        "expected MISSING_SOURCE blocker: {parsed}"
    );
}

/// `--samples ready` runs only samples with complete entry inputs; when the
/// missing data arrives later, a second run skips the completed samples via
/// the checkpoint and processes the newcomer — the incremental-arrival loop.
#[test]
fn cli_run_samples_ready_incremental_arrival() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("inc.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"inc\"\nversion = \"1.0.0\"\n\n[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\", \"S3\"]\n\n[[rules]]\nname = \"qc\"\ninput = [\"data/{sample}_R1.fastq.gz\", \"data/{sample}_R2.fastq.gz\"]\noutput = [\"results/{sample}.qc.txt\"]\nshell = \"cat {input} > {output}\"\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("data")).unwrap();
    for sample in ["S1", "S2"] {
        fs::write(dir.path().join(format!("data/{sample}_R1.fastq.gz")), b"x").unwrap();
        fs::write(dir.path().join(format!("data/{sample}_R2.fastq.gz")), b"x").unwrap();
    }
    fs::write(dir.path().join("data/S3_R1.fastq.gz"), b"x").unwrap();

    // First batch: only S1 and S2 are runnable.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--samples", "ready"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("results/S1.qc.txt").exists());
    assert!(dir.path().join("results/S2.qc.txt").exists());
    assert!(!dir.path().join("results/S3.qc.txt").exists());

    // S3's second read arrives — a new batch is ready.
    fs::write(dir.path().join("data/S3_R2.fastq.gz"), b"x").unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--samples", "ready"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        dir.path().join("results/S3.qc.txt").exists(),
        "newly-arrived sample must be processed"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("3/3 complete"),
        "readiness must reflect the full cohort, got:\n{stderr}"
    );
    assert!(
        stderr.contains("2 skipped"),
        "checkpoint must skip the already-completed samples, got:\n{stderr}"
    );
}

/// With zero ready samples `run --samples ready` aborts with an actionable
/// error naming the waiting samples instead of executing nothing.
#[test]
fn cli_run_samples_ready_zero_ready_errors() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("empty.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"empty\"\nversion = \"1.0.0\"\n\n[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\", \"S3\"]\n\n[[rules]]\nname = \"qc\"\ninput = [\"data/{sample}_R1.fastq.gz\", \"data/{sample}_R2.fastq.gz\"]\noutput = [\"results/{sample}.qc.txt\"]\nshell = \"cat {input} > {output}\"\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("data")).unwrap();
    fs::write(dir.path().join("data/S1_R1.fastq.gz"), b"x").unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--samples", "ready"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "zero ready samples must abort");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("0 of 3 samples have complete inputs"),
        "expected actionable error, got:\n{stderr}"
    );
    assert!(
        stderr.contains("waiting: S1, S2, S3"),
        "error must name the waiting samples, got:\n{stderr}"
    );
}

/// Shared fixture for issue #1644: a workflow repo with per-sample inputs
/// (`data/{sample}_R1/_R2.fastq.gz`) and a FRESH workdir elsewhere. S1 has
/// both reads; S2 is missing R2 (genuinely waiting in the repo too).
fn write_samples_ready_repo(dir: &std::path::Path) -> (PathBuf, PathBuf) {
    let repo = dir.join("repo");
    fs::create_dir_all(repo.join("data")).unwrap();
    fs::write(repo.join("data/S1_R1.fastq.gz"), b"S1R1").unwrap();
    fs::write(repo.join("data/S1_R2.fastq.gz"), b"S1R2").unwrap();
    fs::write(repo.join("data/S2_R1.fastq.gz"), b"S2R1").unwrap();
    // data/S2_R2.fastq.gz deliberately absent — S2 stays waiting.
    let wf = repo.join("ready.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"ready-workdir\"\nversion = \"1.0.0\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\"]\n\n\
         [[rules]]\nname = \"qc\"\n\
         input = [\"data/{sample}_R1.fastq.gz\", \"data/{sample}_R2.fastq.gz\"]\n\
         output = [\"results/{sample}.qc.txt\"]\n\
         shell = \"cat {input} > {output}\"\n",
    )
    .unwrap();
    let workdir = dir.join("fresh-work");
    fs::create_dir(&workdir).unwrap();
    (wf, workdir)
}

/// Issue #1644: `run --samples ready --workdir <fresh-dir>` must judge
/// readiness against the run's source view — the workdir plus workflow-repo
/// files the #837 source-linking pass will materialize there — instead of
/// reporting every sample unready before linking runs.
#[test]
fn cli_run_samples_ready_fresh_workdir_counts_linked_repo_sources() {
    let dir = tempfile::tempdir().unwrap();
    let (wf, workdir) = write_samples_ready_repo(dir.path());
    let run = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--samples",
            "ready",
            "--workdir",
            workdir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run must succeed for the ready sample:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("Sample readiness: 1/2 complete, 1 waiting"),
        "readiness must use the linked source view, got:\n{stderr}"
    );
    assert!(
        stderr.contains("S2 (missing: data/S2_R2.fastq.gz)"),
        "genuinely missing input must still be reported waiting, got:\n{stderr}"
    );
    assert!(
        workdir.join("results/S1.qc.txt").is_file(),
        "S1 must have executed in the fresh workdir"
    );
    assert!(
        !workdir.join("results/S2.qc.txt").exists(),
        "waiting S2 must not execute"
    );
    // The inputs were linked into the workdir — the source view readiness
    // just predicted — and the rule read them through those links.
    for linked in ["data/S1_R1.fastq.gz", "data/S1_R2.fastq.gz"] {
        let meta = fs::symlink_metadata(workdir.join(linked))
            .unwrap_or_else(|e| panic!("{linked} not materialized: {e}"));
        assert!(meta.file_type().is_symlink(), "{linked} must be a symlink");
    }
    let produced = fs::read_to_string(workdir.join("results/S1.qc.txt")).unwrap();
    assert!(
        produced.contains("S1R1") && produced.contains("S1R2"),
        "rule must read linked repo inputs, got {produced:?}"
    );
}

/// Issue #1644 re-review: an operator-created repo-child symlink resolving
/// outside the repository is a supported input. Readiness counts it, the run
/// links it into the fresh workdir, and the rule reads through the link.
#[cfg(unix)]
#[test]
fn cli_samples_ready_fresh_workdir_links_repo_symlink_to_external_file() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let external = dir.path().join("external");
    fs::create_dir_all(repo.join("data")).unwrap();
    fs::create_dir_all(&external).unwrap();
    fs::write(external.join("S1_R1.fastq.gz"), b"S1ext1").unwrap();
    fs::write(external.join("S1_R2.fastq.gz"), b"S1ext2").unwrap();
    std::os::unix::fs::symlink(
        external.join("S1_R1.fastq.gz"),
        repo.join("data/S1_R1.fastq.gz"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        external.join("S1_R2.fastq.gz"),
        repo.join("data/S1_R2.fastq.gz"),
    )
    .unwrap();
    let wf = repo.join("symlink.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"symlink-ready\"\nversion = \"1.0.0\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\n\
         [[rules]]\nname = \"qc\"\n\
         input = [\"data/{sample}_R1.fastq.gz\", \"data/{sample}_R2.fastq.gz\"]\n\
         output = [\"results/{sample}.qc.txt\"]\n\
         shell = \"cat {input} > {output}\"\n",
    )
    .unwrap();
    let workdir = dir.path().join("fresh-work");
    fs::create_dir(&workdir).unwrap();

    let dry = oxo_flow_cmd()
        .args([
            "dry-run",
            wf.to_str().unwrap(),
            "--samples",
            "ready",
            "--workdir",
            workdir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "dry-run:\n{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&dry.stdout).expect("dry-run stdout must be pure JSON");
    assert_eq!(parsed["samples"]["ready"], 1, "{parsed}");
    assert_eq!(parsed["samples"]["ready_names"], serde_json::json!(["S1"]));
    let dry_stderr = String::from_utf8_lossy(&dry.stderr);
    assert!(
        dry_stderr.contains("input ✓: data/S1_R1.fastq.gz"),
        "repo-child symlink must show present status, got:\n{dry_stderr}"
    );

    let run = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--samples",
            "ready",
            "--workdir",
            workdir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        fs::symlink_metadata(workdir.join("data/S1_R1.fastq.gz"))
            .unwrap()
            .file_type()
            .is_symlink(),
        "external-target repo symlink must be linked into the workdir"
    );
    assert_eq!(
        fs::read_to_string(workdir.join("data/S1_R1.fastq.gz")).unwrap(),
        "S1ext1"
    );
    let produced = fs::read_to_string(workdir.join("results/S1.qc.txt")).unwrap();
    assert!(
        produced.contains("S1ext1") && produced.contains("S1ext2"),
        "rule must read through the external-target link, got {produced:?}"
    );
}

/// Issue #1644: a genuinely missing input stays missing even with the
/// workflow-repo source view — a fresh workdir must still abort with zero
/// ready samples and must not link or execute anything.
#[test]
fn cli_run_samples_ready_fresh_workdir_missing_source_still_waits() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("data")).unwrap();
    fs::write(repo.join("data/S1_R1.fastq.gz"), b"S1R1").unwrap();
    // S1_R2 is absent from the repo as well — S1 is genuinely not ready.
    let wf = repo.join("missing.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"ready-missing\"\nversion = \"1.0.0\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\n\
         [[rules]]\nname = \"qc\"\n\
         input = [\"data/{sample}_R1.fastq.gz\", \"data/{sample}_R2.fastq.gz\"]\n\
         output = [\"results/{sample}.qc.txt\"]\n\
         shell = \"cat {input} > {output}\"\n",
    )
    .unwrap();
    let workdir = dir.path().join("fresh-work");
    fs::create_dir(&workdir).unwrap();

    let run = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--samples",
            "ready",
            "--workdir",
            workdir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!run.status.success(), "zero ready samples must abort");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("0 of 1 samples have complete inputs"),
        "expected actionable error, got:\n{stderr}"
    );
    assert!(
        stderr.contains("waiting: S1"),
        "error must name the waiting sample, got:\n{stderr}"
    );
    assert!(
        !workdir.join("data/S1_R1.fastq.gz").exists(),
        "an unready cohort must not link sources"
    );
    assert!(
        !workdir.join("results/S1.qc.txt").exists(),
        "an unready cohort must not execute"
    );
}

/// Issue #1644: dry-run's readiness (with and without `--samples ready`)
/// uses the same source view as run, so previewing a fresh workdir agrees
/// with the run that follows it — and stays read-only (no links, no outputs).
#[test]
fn cli_dry_run_fresh_workdir_readiness_matches_run_source_view() {
    let dir = tempfile::tempdir().unwrap();
    let (wf, workdir) = write_samples_ready_repo(dir.path());

    let ready = oxo_flow_cmd()
        .args([
            "dry-run",
            wf.to_str().unwrap(),
            "--samples",
            "ready",
            "--workdir",
            workdir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        ready.status.success(),
        "dry-run --samples ready:\n{}",
        String::from_utf8_lossy(&ready.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&ready.stdout).expect("dry-run stdout must be pure JSON");
    assert_eq!(parsed["samples"]["total"], 2);
    assert_eq!(parsed["samples"]["ready"], 1, "{parsed}");
    assert_eq!(parsed["samples"]["ready_names"], serde_json::json!(["S1"]));
    assert_eq!(parsed["samples"]["waiting"][0]["name"], "S2");
    assert_eq!(
        parsed["samples"]["waiting"][0]["missing"],
        serde_json::json!(["data/S2_R2.fastq.gz"])
    );

    // Plain dry-run (no --samples) prints the same source-view readiness.
    // S2's missing required input makes the plan non-runnable (issue #1646);
    // the readiness/input-status view must still agree with `run`.
    let plain = oxo_flow_cmd()
        .args([
            "dry-run",
            wf.to_str().unwrap(),
            "--workdir",
            workdir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        !plain.status.success(),
        "plain dry-run with a missing required source must fail (#1646):\n{}",
        String::from_utf8_lossy(&plain.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&plain.stdout).expect("dry-run stdout must be pure JSON");
    assert_eq!(parsed["samples"]["ready"], 1, "{parsed}");
    assert_eq!(parsed["samples"]["ready_names"], serde_json::json!(["S1"]));
    assert_eq!(parsed["runnable"], serde_json::json!(false), "{parsed}");
    assert_eq!(
        parsed["missing_inputs"],
        serde_json::json!(["data/S2_R2.fastq.gz"]),
        "{parsed}"
    );
    assert!(
        parsed["blocked"].as_array().is_some_and(|blocked| blocked
            .iter()
            .any(|entry| entry["code"] == "MISSING_SOURCE"
                && entry["input"] == "data/S2_R2.fastq.gz")),
        "{parsed}"
    );
    // Issue #1644 review: per-rule concrete input status uses the same
    // source view as the readiness report — linked repo inputs are ✓, and the
    // genuinely missing input is ✗.
    let plain_stderr = String::from_utf8_lossy(&plain.stderr);
    assert!(
        plain_stderr.contains("input ✓: data/S1_R1.fastq.gz"),
        "per-rule input status must agree with readiness, got:\n{plain_stderr}"
    );
    assert!(
        plain_stderr.contains("input ✗: data/S2_R2.fastq.gz"),
        "missing input status must stay ✗, got:\n{plain_stderr}"
    );
    assert!(
        !plain_stderr.contains("To execute:"),
        "blocked plan must not suggest a run command: {plain_stderr}"
    );

    // dry-run never mutates the fresh workdir.
    assert!(!workdir.join("data/S1_R1.fastq.gz").exists());
    assert!(!workdir.join("results/S1.qc.txt").exists());
}

/// Issue #1644 re-review: repo-relative inputs containing `..` are not
/// normalized/linked. Readiness reports them waiting and both `--samples
/// ready` and a plain run abort consistently — never false-ready, never a
/// link the literal shell/missing-source path cannot read, and no bogus
/// undeclared-reference note.
#[test]
fn cli_parent_dir_input_waits_and_aborts_consistently() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("data")).unwrap();
    fs::create_dir_all(repo.join("sub")).unwrap();
    fs::write(repo.join("data/S1.fq"), b"reads").unwrap();
    let wf = repo.join("parentdir.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"parentdir-ready\"\nversion = \"1.0.0\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\n\
         [[rules]]\nname = \"qc\"\ninput = [\"sub/../data/{sample}.fq\"]\n\
         output = [\"results/{sample}.qc.txt\"]\n\
         shell = \"cat sub/../data/{sample}.fq > results/{sample}.qc.txt\"\n",
    )
    .unwrap();
    let workdir = dir.path().join("fresh-work");
    fs::create_dir(&workdir).unwrap();

    let dry = oxo_flow_cmd()
        .args([
            "dry-run",
            wf.to_str().unwrap(),
            "--samples",
            "ready",
            "--workdir",
            workdir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "dry-run --samples ready:\n{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&dry.stdout).expect("dry-run stdout must be pure JSON");
    assert_eq!(parsed["samples"]["ready"], 0, "{parsed}");
    assert_eq!(parsed["samples"]["waiting"][0]["name"], "S1");
    assert_eq!(
        parsed["samples"]["waiting"][0]["missing"],
        serde_json::json!(["sub/../data/S1.fq"])
    );

    let plain_dry = oxo_flow_cmd()
        .args([
            "dry-run",
            wf.to_str().unwrap(),
            "--workdir",
            workdir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        !plain_dry.status.success(),
        "plain dry-run must refuse the missing required source (#1646):\n{}",
        String::from_utf8_lossy(&plain_dry.stderr)
    );
    let plain_parsed: serde_json::Value =
        serde_json::from_slice(&plain_dry.stdout).expect("dry-run stdout must be pure JSON");
    assert_eq!(plain_parsed["samples"]["ready"], 0, "{plain_parsed}");
    assert_eq!(
        plain_parsed["runnable"],
        serde_json::json!(false),
        "{plain_parsed}"
    );
    assert_eq!(
        plain_parsed["missing_inputs"],
        serde_json::json!(["sub/../data/S1.fq"]),
        "{plain_parsed}"
    );
    assert!(
        plain_parsed["blocked"]
            .as_array()
            .is_some_and(|blocked| blocked
                .iter()
                .any(|entry| entry["code"] == "MISSING_SOURCE"
                    && entry["input"] == "sub/../data/S1.fq")),
        "{plain_parsed}"
    );
    assert!(
        String::from_utf8_lossy(&plain_dry.stderr).contains("input ✗: sub/../data/S1.fq"),
        "per-rule status must agree with waiting readiness:\n{}",
        String::from_utf8_lossy(&plain_dry.stderr)
    );
    assert!(
        !String::from_utf8_lossy(&plain_dry.stderr).contains("To execute:"),
        "blocked plan must not suggest a run command"
    );

    let ready_run = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--samples",
            "ready",
            "--workdir",
            workdir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!ready_run.status.success(), "--samples ready must abort");
    let ready_stderr = String::from_utf8_lossy(&ready_run.stderr);
    assert!(
        ready_stderr.contains("0 of 1 samples have complete inputs"),
        "expected waiting error, got:\n{ready_stderr}"
    );
    assert!(!workdir.join("data/S1.fq").exists());
    assert!(!workdir.join("results/S1.qc.txt").exists());

    let plain_run = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--workdir",
            workdir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        !plain_run.status.success(),
        "plain run must abort at the missing-source gate"
    );
    let plain_stderr = String::from_utf8_lossy(&plain_run.stderr);
    assert!(
        plain_stderr.contains("sub/../data/S1.fq"),
        "missing-source gate must name the literal path, got:\n{plain_stderr}"
    );
    assert!(
        !plain_stderr.contains("shell commands reference workflow-repo files"),
        "no bogus undeclared-reference note for a rejected `..` target, got:\n{plain_stderr}"
    );
    assert!(
        !workdir.join("data/S1.fq").exists(),
        "`..` inputs must not be linked under a normalized path"
    );
}

/// Issue #1644 re-review: dry-run's per-rule input status skips DAG-produced
/// intermediates (the readiness report/missing_inputs never gate them) while
/// still showing external repo-linked inputs.
#[test]
fn cli_dry_run_per_rule_status_skips_produced_intermediates() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("raw.txt"), b"raw").unwrap();
    let wf = repo.join("prod.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"produced-status\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"prep\"\ninput = [\"raw.txt\"]\n\
         output = [\"work/out.txt\"]\nshell = \"cat raw.txt > work/out.txt\"\n\n\
         [[rules]]\nname = \"use\"\ninput = [\"work/out.txt\"]\n\
         output = [\"final.txt\"]\nshell = \"cat work/out.txt > final.txt\"\n",
    )
    .unwrap();
    let workdir = dir.path().join("fresh-work");
    fs::create_dir(&workdir).unwrap();
    let out = oxo_flow_cmd()
        .args([
            "dry-run",
            wf.to_str().unwrap(),
            "--workdir",
            workdir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "dry-run:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("input ✓: raw.txt"),
        "external repo-linked input must still show present, got:\n{stderr}"
    );
    assert!(
        !stderr.contains("input ✗: work/out.txt") && !stderr.contains("input ✓: work/out.txt"),
        "DAG-produced intermediate must not get an input status line, got:\n{stderr}"
    );
}

/// Issue #1644 review: inputs the linker skips (ancient here; baked/chunks/
/// cleanup/references are covered by unit tests) must NOT be reported ready
/// from the workflow repo on a fresh workdir — the run would link nothing and
/// fail at execution time.
#[test]
fn cli_samples_ready_fresh_workdir_does_not_count_ancient_repo_input() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("ref")).unwrap();
    fs::write(repo.join("ref/S1_old.fa"), b"ACGT").unwrap();
    let wf = repo.join("ancient.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"ancient-ready\"\nversion = \"1.0.0\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\n\
         [[rules]]\nname = \"use\"\nancient = [\"ref/S1_old.fa\"]\n\
         input = [\"ref/{sample}_old.fa\"]\noutput = [\"out.txt\"]\n\
         shell = \"cat ref/S1_old.fa > out.txt\"\n",
    )
    .unwrap();
    let workdir = dir.path().join("fresh-work");
    fs::create_dir(&workdir).unwrap();

    let dry = oxo_flow_cmd()
        .args([
            "dry-run",
            wf.to_str().unwrap(),
            "--samples",
            "ready",
            "--workdir",
            workdir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "dry-run should report the waiting cohort, not fail:\n{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&dry.stdout).expect("dry-run stdout must be pure JSON");
    assert_eq!(parsed["samples"]["ready"], 0, "{parsed}");
    assert_eq!(parsed["samples"]["waiting"][0]["name"], "S1");
    assert_eq!(
        parsed["samples"]["waiting"][0]["missing"],
        serde_json::json!(["ref/S1_old.fa"])
    );

    let run = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--samples",
            "ready",
            "--workdir",
            workdir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!run.status.success(), "ancient input must block readiness");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("0 of 1 samples have complete inputs"),
        "expected waiting error, got:\n{stderr}"
    );
    assert!(
        !workdir.join("ref/S1_old.fa").exists(),
        "ancient input must not be linked"
    );
}

// ─── Deep checks (test --deep, issue #64) ────────────────────────────────

/// E-clean workflow skeleton: valid name/version, described rules, concrete
/// outputs, no inputs — validate/lint/dry-run all pass, and `test` is
/// non-strict so W-codes don't fail it.
fn deep_workflow(rules_body: &str) -> String {
    format!(
        "[workflow]\nname = \"deep\"\nversion = \"1.0.0\"\n\
         description = \"deep check fixture\"\nauthor = \"tests\"\n\n{rules_body}"
    )
}

/// Run `oxo-flow test` (with `--deep` or not) against a workflow file in a
/// tempdir.
fn run_test_command(
    dir: &std::path::Path,
    wf: &std::path::Path,
    extra: &[&str],
) -> std::process::Output {
    let mut args: Vec<&str> = vec!["test", wf.to_str().unwrap()];
    args.extend_from_slice(extra);
    oxo_flow_cmd()
        .args(&args)
        .current_dir(dir)
        .output()
        .unwrap()
}

/// Split concatenated pretty-printed JSON documents (one per `test` step)
/// on lines that are a bare `{`, returning each parsed document.
fn parse_json_docs(stdout: &[u8]) -> Vec<serde_json::Value> {
    let text = String::from_utf8_lossy(stdout);
    let mut docs: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        // Pretty-printed JSON indents nested braces, so only a column-0 `{`
        // starts a new document.
        if line == "{" && !current.trim().is_empty() {
            docs.push(std::mem::take(&mut current));
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        docs.push(current);
    }
    docs.iter()
        .map(|d| serde_json::from_str(d).expect("parse JSON document"))
        .collect()
}

/// `test --deep` fails with a D001 error when a `script =` file is missing —
/// a deterministic run-time failure.
#[test]
fn cli_test_deep_script_field_missing_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[[rules]]\nname = \"analyze\"\noutput = [\"results/a.txt\"]\n\
             description = \"run script\"\nscript = \"scripts/analyze.py --out results/a.txt\"\n",
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--deep"]);
    assert!(
        !out.status.success(),
        "missing script must fail test --deep"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("[D001]"), "expected D001, got:\n{stderr}");
    assert!(
        stderr.contains("scripts/analyze.py"),
        "finding must name the path, got:\n{stderr}"
    );
}

/// `test --deep` catches script paths inside plain interpreter invocations
/// in `shell` strings.
#[test]
fn cli_test_deep_shell_interpreter_script_missing_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[[rules]]\nname = \"report\"\noutput = [\"results/r.txt\"]\n\
             description = \"run python script\"\n\
             shell = \"python scripts/report.py --out results/r.txt\"\n",
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--deep"]);
    assert!(
        !out.status.success(),
        "missing script must fail test --deep"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("[D001]"), "expected D001, got:\n{stderr}");
    assert!(
        stderr.contains("scripts/report.py"),
        "finding must name the path, got:\n{stderr}"
    );
}

/// A missing conda YAML is a warning: `test --deep` still exits 0.
#[test]
fn cli_test_deep_env_yaml_missing_warns_exit_0() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[[rules]]\nname = \"qc\"\noutput = [\"results/q.txt\"]\n\
             description = \"qc step\"\nshell = \"cat data.fq > results/q.txt\"\n\
             [rules.environment]\nconda = \"envs/qc.yaml\"\n",
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--deep"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("[D002]"), "expected D002, got:\n{stderr}");
    assert!(
        stderr.contains("envs/qc.yaml"),
        "finding must name the path, got:\n{stderr}"
    );
}

/// A missing system-backend binary is a warning (PATH is machine-specific).
#[test]
fn cli_test_deep_missing_binary_warns_exit_0() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[[rules]]\nname = \"qc\"\noutput = [\"results/q.txt\"]\n\
             description = \"run fake tool\"\n\
             shell = \"fake_tool_for_deep_check_9f3k --in data.fq\"\n",
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--deep"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("[D003]"), "expected D003, got:\n{stderr}");
    assert!(
        stderr.contains("fake_tool_for_deep_check_9f3k"),
        "finding must name the binary, got:\n{stderr}"
    );
}

/// Binaries that are in PATH get the green summary line.
#[test]
fn cli_test_deep_present_binary_reports_found() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[[rules]]\nname = \"sh\"\noutput = [\"results/s.txt\"]\n\
             description = \"run shell builtin\"\n\
             shell = \"sh -c 'echo hi > results/s.txt'\"\n",
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--deep"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("found in PATH"),
        "expected the found-in-PATH summary, got:\n{stderr}"
    );
    assert!(
        !stderr.contains("[D003]"),
        "sh must not produce D003, got:\n{stderr}"
    );
}

/// A non-system backend gates the binary probe (the tool comes from the
/// environment, not PATH) — the env YAML is still checked.
#[test]
fn cli_test_deep_conda_env_gates_binary_probe() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[[rules]]\nname = \"qc\"\noutput = [\"results/q.txt\"]\n\
             description = \"run tool in conda env\"\n\
             shell = \"fake_tool_for_deep_check_9f3k --in data.fq\"\n\
             [rules.environment]\nconda = \"envs/qc.yaml\"\n",
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--deep"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("[D003]"), "got:\n{stderr}");
    assert!(stderr.contains("[D002]"), "expected D002, got:\n{stderr}");
}

/// Path-like config values referenced in shells are checked for existence.
#[test]
fn cli_test_deep_config_reference_missing_warns() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[config]\nreference = \"/data/refs/GRCh38/genome.fa\"\n\n\
             [[rules]]\nname = \"align\"\noutput = [\"results/a.sam\"]\n\
             description = \"align reads\"\n\
             shell = \"bwa mem {config.reference} data.fq > results/a.sam\"\n",
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--deep"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("[D004]"), "expected D004, got:\n{stderr}");
    assert!(
        stderr.contains("/data/refs/GRCh38/genome.fa"),
        "finding must name the path, got:\n{stderr}"
    );
}

/// With `reference_dir` set, tool-derived index paths (bwa → bwa/genome.fa)
/// are checked.
#[test]
fn cli_test_deep_derived_bwa_index_missing_warns() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        format!(
            "reference_dir = \"/data/refs/GRCh38\"\n\n{}",
            deep_workflow(
                "[[rules]]\nname = \"align\"\noutput = [\"results/a.sam\"]\n\
                 description = \"align reads\"\n\
                 shell = \"bwa mem genome.fa data.fq > results/a.sam\"\n",
            )
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--deep"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("[D004]"), "expected D004, got:\n{stderr}");
    assert!(
        stderr.contains("/data/refs/GRCh38/bwa/genome.fa"),
        "finding must name the derived index, got:\n{stderr}"
    );
}

/// `[[references]]` build outputs are checked for existence.
#[test]
fn cli_test_deep_reference_block_output_missing_warns() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[[references]]\nname = \"faidx\"\nsource = \"/data/refs/genome.fa\"\n\
             output = \"/data/refs/genome.fa.fai\"\n\
             build = \"samtools faidx /data/refs/genome.fa\"\n\n\
             [[rules]]\nname = \"x\"\noutput = [\"results/x.txt\"]\n\
             description = \"step\"\nshell = \"cat data.fq > results/x.txt\"\n",
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--deep"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("[D004]"), "expected D004, got:\n{stderr}");
    assert!(
        stderr.contains("/data/refs/genome.fa.fai"),
        "finding must name the path, got:\n{stderr}"
    );
}

/// A workflow whose scripts, env files, binaries and references all exist
/// passes `test --deep` with the all-checks summary.
#[test]
fn cli_test_deep_happy_path_all_checks_pass() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(dir.path().join("scripts/analyze.py"), b"x").unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[[rules]]\nname = \"analyze\"\noutput = [\"results/a.txt\"]\n\
             description = \"run script\"\nscript = \"scripts/analyze.py --out results/a.txt\"\n\n\
             [[rules]]\nname = \"sh\"\noutput = [\"results/s.txt\"]\n\
             description = \"run shell builtin\"\n\
             shell = \"sh -c 'echo hi > results/s.txt'\"\n",
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--deep"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("All checks passed."),
        "expected all-checks summary, got:\n{stderr}"
    );
    assert!(
        !stderr.contains("[D0"),
        "expected no findings, got:\n{stderr}"
    );
}

/// `test --deep --json` emits ONE document whose `reports["deep-check"]`
/// carries the D001 finding, even though the command exits 1.
#[test]
fn cli_test_deep_json_emits_deep_check_doc() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[[rules]]\nname = \"analyze\"\noutput = [\"results/a.txt\"]\n\
             description = \"run script\"\nscript = \"scripts/analyze.py --out results/a.txt\"\n",
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--deep", "--json"]);
    assert!(!out.status.success(), "D001 error must fail test --deep");
    let docs = parse_json_docs(&out.stdout);
    assert_eq!(
        docs.len(),
        1,
        "test --json emits one document, got {}",
        docs.len()
    );
    let doc = &docs[0];
    assert_eq!(doc["command"], "test");
    assert_eq!(doc["status"], "failed");
    let deep = &doc["reports"]["deep-check"];
    assert_eq!(deep["command"], "deep-check");
    assert_eq!(deep["error_count"], 1);
    assert_eq!(deep["passed"], false);
    assert_eq!(deep["diagnostics"][0]["code"], "D001");
    assert_eq!(deep["diagnostics"][0]["severity"], "error");
    assert!(
        deep["diagnostics"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("scripts/analyze.py")
    );
}

/// Without `--deep`, `test --json` reports the three fast steps in the same
/// single document.
#[test]
fn cli_test_no_deep_reports_three_steps() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(dir.path().join("scripts/analyze.py"), b"x").unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[[rules]]\nname = \"analyze\"\noutput = [\"results/a.txt\"]\n\
             description = \"run script\"\nscript = \"scripts/analyze.py --out results/a.txt\"\n",
        ),
    )
    .unwrap();

    let out = run_test_command(dir.path(), &wf, &["--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let docs = parse_json_docs(&out.stdout);
    assert_eq!(
        docs.len(),
        1,
        "test --json emits one document, got {}",
        docs.len()
    );
    assert_eq!(docs[0]["status"], "passed");
    let steps: Vec<&str> = docs[0]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["step"].as_str().unwrap())
        .collect();
    assert_eq!(steps, vec!["validate", "lint", "dry-run"]);
    assert!(
        docs[0].get("reports").is_none(),
        "no sub-reports without --deep"
    );
}

/// `test --deep --workdir` judges `script =` files from the same base the
/// executor anchors them to (issue #1486 review): the workflow directory
/// whenever the run workdir differs, not `--workdir` itself. Shell commands
/// still resolve from the workdir.
#[test]
fn cli_test_deep_script_base_matches_executor_across_workdirs() {
    let dir = tempfile::tempdir().unwrap();
    let workdir = dir.path().join("custom");
    std::fs::create_dir_all(&workdir).unwrap();
    let script_body = "#!/bin/sh\nmkdir -p results\necho ok > results/a.txt\n";
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(dir.path().join("scripts/analyze.sh"), script_body).unwrap();
    let wf = dir.path().join("deep.oxoflow");
    fs::write(
        &wf,
        deep_workflow(
            "[[rules]]\nname = \"analyze\"\noutput = [\"results/a.txt\"]\n\
             description = \"run script\"\nscript = \"scripts/analyze.sh\"\n",
        ),
    )
    .unwrap();

    // A script beside the workflow is what `run --workdir` executes.
    let out = run_test_command(
        dir.path(),
        &wf,
        &["--deep", "--workdir", workdir.to_str().unwrap()],
    );
    assert!(
        out.status.success(),
        "script beside the workflow must pass --deep --workdir: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("[D001]"),
        "script exists beside the workflow, got:\n{stderr}"
    );
    assert!(
        stderr.contains("script reference(s) found"),
        "expected the found summary, got:\n{stderr}"
    );
    let run = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--workdir",
            workdir.to_str().unwrap(),
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "the deep check must agree with run --workdir: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(workdir.join("results/a.txt").exists());

    // A script that exists only under the workdir is NOT executable — the
    // executor anchors it to the workflow directory, so both the deep check
    // and the run must fail (the old deep check passed while run failed).
    std::fs::remove_file(dir.path().join("scripts/analyze.sh")).unwrap();
    std::fs::create_dir_all(workdir.join("scripts")).unwrap();
    std::fs::write(workdir.join("scripts/analyze.sh"), script_body).unwrap();
    std::fs::remove_file(workdir.join("results/a.txt")).unwrap();
    let out = run_test_command(
        dir.path(),
        &wf,
        &["--deep", "--workdir", workdir.to_str().unwrap()],
    );
    assert!(
        !out.status.success(),
        "a workdir-only script must fail the deep check: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("[D001]"),
        "expected D001, got:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--workdir",
            workdir.to_str().unwrap(),
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !run.status.success(),
        "run --workdir must fail on the same workflow the deep check rejects"
    );
}

// ─── Working-directory semantics (issue #68) ────────────────────────────────

/// A run with a custom --workdir records it in the checkpoint; resuming
/// from a different invocation directory re-uses the recorded workdir so
/// completed rules stay skipped instead of being misjudged as stale.
#[test]
fn cli_resume_reuses_recorded_workdir() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf/w.oxoflow");
    let wd = dir.path().join("wd");
    fs::create_dir_all(wf.parent().unwrap()).unwrap();
    fs::create_dir_all(wd.join("data")).unwrap();
    fs::create_dir_all(wd.join("results")).unwrap();
    fs::write(
        &wf,
        "[workflow]\nname = \"wd\"\nversion = \"1.0.0\"\n\n[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\", \"S2\"]\n\n[[rules]]\nname = \"qc\"\ninput = [\"data/{sample}.fq\"]\noutput = [\"results/{sample}.txt\"]\nshell = \"cat {input} > {output}\"\n",
    )
    .unwrap();
    fs::write(wd.join("data/S1.fq"), b"a").unwrap();
    fs::write(wd.join("data/S2.fq"), b"b").unwrap();

    // Run with a custom workdir, invoked from inside it.
    let out = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--workdir",
            wd.to_str().unwrap(),
        ])
        .current_dir(&wd)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(wd.join("results/S1.txt").exists());
    assert!(wd.join("results/S2.txt").exists());

    // The checkpoint records the workdir.
    let checkpoint = wd.join(".oxo-flow/checkpoint.json");
    assert!(checkpoint.exists());
    let state: serde_json::Value = serde_json::from_slice(&fs::read(&checkpoint).unwrap()).unwrap();
    assert_eq!(
        state["workdir"].as_str().map(|s| s.ends_with("/wd")),
        Some(true),
        "checkpoint must record the workdir: {state}"
    );

    // Resume from an unrelated directory: the recorded workdir must be
    // re-used, so both completed rules stay skipped.
    let out = oxo_flow_cmd()
        .args(["resume", checkpoint.to_str().unwrap()])
        .current_dir(dir.path()) // NOT the workdir — proves recorded reuse
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("2 skipped"),
        "completed rules must stay skipped after resume, got:\n{stderr}"
    );
    assert!(
        stderr.contains("Workdir:"),
        "resume must show which workdir it is using, got:\n{stderr}"
    );
}

/// `batch` exits non-zero when any item fails (#540): the engine's own
/// verdict rule — a failed run exits non-zero — applies to the batch
/// wrapper too; a printed `"success": false` is not machine-visible.
#[test]
fn cli_batch_failing_item_exits_nonzero() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"b\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"boom\"\noutput = [\"o.txt\"]\nshell = \"exit 1\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["batch", wf.to_str().unwrap(), "--items", "a,b", "--force"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "a failed batch must exit non-zero, stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// `clean --force` deletes directory outputs and exits non-zero when a
/// deletion fails (#540): remove_file failed with EISDIR on the extremely
/// common directory outputs while the command read as success.
#[test]
fn cli_clean_handles_directory_outputs_and_reports_failures() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"c\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"gen\"\noutput = [\"results\"]\nshell = \"mkdir -p results && echo hi > results/out.txt\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(dir.path().join("results").is_dir());

    // Clean removes the directory output without error.
    let out = oxo_flow_cmd()
        .args(["clean", wf.to_str().unwrap(), "--force"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "clean must delete a directory output: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!dir.path().join("results").exists());
}

/// `validate --json` / `lint --json` / `dry-run --json` must emit exactly
/// one JSON document on stdout even with `[ai] enabled = true` (#539): the
/// AI narrative used to be println!'d to stdout ahead of the JSON,
/// breaking every jq/parser consumer.
#[test]
fn cli_json_stdout_stays_pure_with_ai_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"ai\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"one\"\noutput = [\"o.txt\"]\nshell = \"echo hi > {output[0]}\"\n",
    )
    .unwrap();

    // Explicit --ai activates the AI surface (the [ai] workflow section is
    // a separate activation path); a provider endpoint that can never
    // answer keeps the test offline. The narrative must stay out of
    // stdout's way — suppressed under --json.
    for cmd in [
        vec!["validate", wf.to_str().unwrap(), "--ai", "--json"],
        vec!["lint", wf.to_str().unwrap(), "--ai", "--json"],
        vec!["dry-run", wf.to_str().unwrap(), "--ai", "--json"],
    ] {
        let out = oxo_flow_cmd()
            .args(&cmd)
            .env("OPENAI_BASE_URL", "http://127.0.0.1:9/v1")
            .env("OPENAI_API_KEY", "test-key")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{cmd:?} must succeed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let parsed: serde_json::Value = serde_json::from_str(stdout.trim())
            .unwrap_or_else(|e| panic!("{cmd:?} stdout must be one JSON document: {e}\n{stdout}"));
        assert_eq!(parsed["command"], cmd[0].to_string(), "{cmd:?}");
    }
}

/// CLI contract batch (#541): byte-slicing panics, flag precedence and
/// TTY-gated colors.
#[test]
fn cli_contract_fixes_541() {
    let dir = tempfile::tempdir().unwrap();

    // ANSI colors never leak into redirected stderr (stdout still a TTY is
    // not enough — the narrative lives on stderr).
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"c\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"one\"\noutput = [\"o.txt\"]\nshell = \"echo hi > {output[0]}\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains('\u{1b}'),
        "redirected stderr must be ANSI-free: {stderr:?}"
    );

    // `ai --json` (action-less) answers with the provider status document
    // (#541) — the whitelisted flag must not bail with a usage error.
    let out = oxo_flow_cmd()
        .args(["ai", "--json"])
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("ai --json stdout must be one JSON document: {e}\n{stdout}"));
    assert_eq!(parsed["command"], "ai");
}

/// `resume <path>` must load THAT checkpoint — the path the user passed,
/// not a re-derived `<workdir>/.oxo-flow/checkpoint.json` (#538). With the
/// derived file absent, resume used to proceed with an empty state and
/// re-execute every completed rule while the banner claimed otherwise.
#[test]
fn cli_resume_explicit_checkpoint_path_wins() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    let wd = dir.path().join("wd");
    fs::create_dir_all(&wd).unwrap();
    fs::write(
        &wf,
        "[workflow]\nname = \"cp\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"one\"\noutput = [\"one.txt\"]\nshell = \"echo one > {output[0]}\"\n\n[[rules]]\nname = \"two\"\ninput = [\"one.txt\"]\noutput = [\"two.txt\"]\nshell = \"cat {input} > {output[0]}\"\n",
    )
    .unwrap();

    // Produce a checkpoint in the normal place, then MOVE it elsewhere and
    // delete the original — the derived location no longer exists.
    let out = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--workdir",
            wd.to_str().unwrap(),
        ])
        .current_dir(&wd)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let derived = wd.join(".oxo-flow/checkpoint.json");
    let moved = dir.path().join("backup/ck.json");
    fs::create_dir_all(moved.parent().unwrap()).unwrap();
    fs::rename(&derived, &moved).unwrap();
    assert!(
        !derived.exists(),
        "setup: the derived checkpoint must be gone"
    );

    // Resume from the moved checkpoint with the same workdir: both rules
    // must stay skipped (the explicit path wins), not re-executed.
    let out = oxo_flow_cmd()
        .args([
            "resume",
            moved.to_str().unwrap(),
            "--workdir",
            wd.to_str().unwrap(),
        ])
        .current_dir(&wd)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("2 skipped"),
        "the explicit checkpoint's completed rules must be skipped, got:\n{stderr}"
    );
    // Re-execution would print the rule-finished events; a skip prints none.
    assert!(
        !stderr.contains("✓") || stderr.matches("✓").count() <= 2,
        "rules must be skipped, not re-executed: {stderr}"
    );
}

/// Resuming a checkpoint with no executed rules is not an error: it points
/// the user at `run` and exits cleanly instead of launching an executor.
#[test]
fn cli_resume_empty_checkpoint_advises_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("empty.oxoflow");
    fs::write(&wf, "[workflow]\nname = \"empty\"\nversion = \"1.0.0\"\n").unwrap();
    let checkpoint = dir.path().join("checkpoint.json");
    fs::write(
        &checkpoint,
        format!(
            r#"{{"completed_rules": [], "failed_rules": [], "benchmarks": {{}}, "workflow_path": "{}"}}"#,
            wf.display()
        ),
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["resume", checkpoint.to_str().unwrap()])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "No rules have been executed yet. Use 'oxo-flow run' instead.",
        ));
}

// ─── Concurrent-run protection (.oxo-flow/lock, issue #70) ──────────────────

/// Two `run` invocations on the same workdir must not silently race on the
/// checkpoint: the second gets a clear lock error, and succeeds after the
/// first exits (the OS releases the lock automatically).
#[test]
fn cli_concurrent_runs_get_clear_lock_error() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("locktest.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"lock\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"slow\"\noutput = [\"results/done.txt\"]\nshell = \"sleep 2 && echo done > results/done.txt\"\n",
    )
    .unwrap();

    // Run #1 in the background, holding the lock for ~2s.
    let mut first = std::process::Command::new(workspace_bin("oxo-flow"))
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();

    // Wait until the lock is actually held (poll with the core probe).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !oxo_flow_core::executor::WorkdirLock::is_locked(dir.path()) {
        assert!(
            std::time::Instant::now() < deadline,
            "first run never acquired the workdir lock"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    // Run #2 while the lock is held: clear error, no silent racing.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "second run must fail while locked");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("workdir is locked"),
        "second run must report the lock, got:\n{stderr}"
    );

    // After run #1 exits the lock releases: run #2 succeeds and skips the
    // completed rule.
    assert!(first.wait().unwrap().success());
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run after lock release must succeed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("1 skipped"),
        "completed rule must be skipped after the first run"
    );
}

// ─── Input manifest invalidation (issue #72) ───────────────────────────────

/// A completed rule whose glob inputs gained a new matching file must be
/// re-executed together with its DAG downstream; an unchanged file set
/// keeps the checkpoint skip.
#[test]
fn cli_glob_input_change_rebuilds_rule_and_downstream() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("data")).unwrap();
    fs::write(dir.path().join("data/a.txt"), "a").unwrap();
    fs::write(dir.path().join("data/b.txt"), "b").unwrap();
    let wf = dir.path().join("glob72.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"glob72\"\n\n\
         [[rules]]\nname = \"gather\"\ninput = [\"data/*.txt\"]\noutput = [\"out.txt\"]\n\
         shell = \"cat data/*.txt > out.txt\"\n\n\
         [[rules]]\nname = \"downstream\"\ninput = [\"out.txt\"]\noutput = [\"down.txt\"]\n\
         shell = \"cp out.txt down.txt\"\n",
    )
    .unwrap();

    // Run 1: both rules execute.
    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run1.status.success(),
        "run1 failed: {}",
        String::from_utf8_lossy(&run1.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "ab"
    );

    // Run 2: unchanged inputs — both rules hit the checkpoint.
    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    let stderr2 = String::from_utf8_lossy(&run2.stderr);
    assert!(
        stderr2.contains("2 skipped"),
        "unchanged inputs must keep the checkpoint skip: {stderr2}"
    );
    assert!(
        !stderr2.contains("input changes invalidated"),
        "no invalidation expected: {stderr2}"
    );

    // Run 3: a new file appears in the glob — gather and downstream rebuild.
    fs::write(dir.path().join("data/c.txt"), "c").unwrap();
    let run3 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run3.status.success(),
        "run3 failed: {}",
        String::from_utf8_lossy(&run3.stderr)
    );
    let stderr3 = String::from_utf8_lossy(&run3.stderr);
    assert!(
        stderr3.contains("input changes invalidated 2 rules"),
        "gather and downstream must be invalidated: {stderr3}"
    );
    assert!(
        stderr3.contains("Running: gather"),
        "gather must re-run: {stderr3}"
    );
    assert!(
        stderr3.contains("Running: downstream"),
        "downstream must re-run: {stderr3}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "abc"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("down.txt")).unwrap(),
        "abc"
    );

    // Run 4: converged — everything skips again.
    let run4 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run4.status.success());
    assert!(
        String::from_utf8_lossy(&run4.stderr).contains("2 skipped"),
        "converged run must skip everything"
    );
}

/// A completed rule whose input is a directory must rebuild when a file is
/// added inside that directory (the multiqc-style aggregation case).
#[test]
fn cli_dir_input_change_rebuilds_rule() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("results")).unwrap();
    fs::write(dir.path().join("results/a.txt"), "aaa\n").unwrap();
    let wf = dir.path().join("dir72.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"dir72\"\n\n\
         [[rules]]\nname = \"aggregate\"\ninput = [\"results\"]\noutput = [\"total.txt\"]\n\
         shell = \"cat results/*.txt > total.txt\"\n",
    )
    .unwrap();

    let run = |tag: &str| {
        let out = oxo_flow_cmd()
            .args(["run", wf.to_str().unwrap()])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{tag} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    };

    let _ = run("run1");
    assert_eq!(
        fs::read_to_string(dir.path().join("total.txt")).unwrap(),
        "aaa\n"
    );

    let run2 = run("run2");
    assert!(
        String::from_utf8_lossy(&run2.stderr).contains("1 skipped"),
        "unchanged directory must skip"
    );

    fs::write(dir.path().join("results/b.txt"), "bbb\n").unwrap();
    let run3 = run("run3");
    let stderr3 = String::from_utf8_lossy(&run3.stderr);
    assert!(
        stderr3.contains("input changes invalidated"),
        "directory change must invalidate: {stderr3}"
    );
    assert!(
        stderr3.contains("Running: aggregate"),
        "aggregate must re-run: {stderr3}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("total.txt")).unwrap(),
        "aaa\nbbb\n"
    );
}

/// Regression for the broader hole behind issue #72: plain-file inputs were
/// equally unprotected (mutation left outputs silently stale).
#[test]
fn cli_plain_input_change_rebuilds_rule() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("data")).unwrap();
    fs::write(dir.path().join("data/a.txt"), "hello\n").unwrap();
    let wf = dir.path().join("plain72.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"plain72\"\n\n\
         [[rules]]\nname = \"copy\"\ninput = [\"data/a.txt\"]\noutput = [\"out.txt\"]\n\
         shell = \"cp data/a.txt out.txt\"\n",
    )
    .unwrap();

    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run1.status.success());

    // Mutate the input — the completed rule must rebuild, not reuse.
    fs::write(dir.path().join("data/a.txt"), "mutated\n").unwrap();
    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run2.status.success(),
        "run2 failed: {}",
        String::from_utf8_lossy(&run2.stderr)
    );
    let stderr2 = String::from_utf8_lossy(&run2.stderr);
    assert!(
        stderr2.contains("input changes invalidated"),
        "mutated plain input must invalidate: {stderr2}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "mutated\n"
    );
}

// ─── Issue #75 value recovery: optional / hooks / disk / cache ─────────────

/// `optional = true` rules skip without error when their inputs are absent
/// (previously the field was parsed but never enforced).
#[test]
fn cli_optional_rule_skips_when_inputs_missing() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("opt75.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"opt75\"\n\n\
         [[rules]]\nname = \"baseline\"\noutput = [\"base.txt\"]\n\
         shell = \"echo base > base.txt\"\n\n\
         [[rules]]\nname = \"optional_step\"\ninput = [\"data/absent.txt\"]\n\
         output = [\"opt.txt\"]\noptional = true\n\
         shell = \"cp data/absent.txt opt.txt\"\n",
    )
    .unwrap();

    // Input missing: optional rule skips, the run succeeds.
    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run1.status.success(),
        "run1 must succeed: {}",
        String::from_utf8_lossy(&run1.stderr)
    );
    let stderr1 = String::from_utf8_lossy(&run1.stderr);
    assert!(
        stderr1.contains("1 skipped"),
        "optional rule must skip, not fail: {stderr1}"
    );
    assert!(
        stderr1.contains("optional inputs missing"),
        "skip reason must be surfaced: {stderr1}"
    );
    assert!(
        !stderr1.contains("✓ optional_step"),
        "optional rule with missing inputs must not execute: {stderr1}"
    );
    assert!(!dir.path().join("opt.txt").exists());

    // Input present: the rule executes.
    fs::create_dir(dir.path().join("data")).unwrap();
    fs::write(dir.path().join("data/absent.txt"), "here").unwrap();
    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    let stderr2 = String::from_utf8_lossy(&run2.stderr);
    assert!(
        stderr2.contains("Running: optional_step"),
        "optional rule must run once its input exists: {stderr2}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("opt.txt")).unwrap(),
        "here"
    );
}

/// `optional = "any"` rules run when at least one alternative input exists
/// and skip only when none do (issue #200, live: eager's mapper-specific BAM
/// naming). `optional = true` keeps skip-when-ANY-missing semantics.
#[test]
fn cli_optional_any_runs_when_one_alternative_exists() {
    // One of several alternative inputs exists -> the rule runs.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("any200.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"any200\"\n\n\
         [[rules]]\nname = \"pick\"\n\
         input = [\"data/a.txt\", \"data/b.txt\"]\n\
         output = [\"picked.txt\"]\noptional = \"any\"\n\
         shell = \"cat data/a.txt data/b.txt > picked.txt 2>/dev/null || true\"\n",
    )
    .unwrap();
    fs::create_dir(dir.path().join("data")).unwrap();
    fs::write(dir.path().join("data/b.txt"), "B").unwrap();
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "any-mode run must succeed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("Running: pick"),
        "any-mode rule must run when one alternative exists"
    );
    assert!(dir.path().join("picked.txt").exists());

    // No alternative exists -> the rule skips with a clear reason.
    let dir2 = tempfile::tempdir().unwrap();
    let wf2 = dir2.path().join("any200b.oxoflow");
    fs::write(
        &wf2,
        "[workflow]\nname = \"any200b\"\n\n\
         [[rules]]\nname = \"pick\"\n\
         input = [\"data/a.txt\", \"data/b.txt\"]\n\
         output = [\"picked.txt\"]\noptional = \"any\"\n\
         shell = \"cat data/a.txt data/b.txt > picked.txt\"\n",
    )
    .unwrap();
    let run2 = oxo_flow_cmd()
        .args(["run", wf2.to_str().unwrap()])
        .current_dir(dir2.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    let stderr2 = String::from_utf8_lossy(&run2.stderr);
    assert!(
        stderr2.contains("optional inputs missing"),
        "any-mode rule must skip when no alternative exists: {stderr2}"
    );
    assert!(!dir2.path().join("picked.txt").exists());
}

/// When an optional rule skips without producing outputs, non-optional
/// dependents are skipped too instead of executing a doomed shell command
/// on missing files (issue #200). A required dependent that is blocked this
/// way fails the run (issue #1624): the run must not report success with a
/// declared output missing.
#[test]
fn cli_optional_skip_blocks_nonoptional_dependents() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("block200.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"block200\"\n\n\
         [[rules]]\nname = \"baseline\"\noutput = [\"base.txt\"]\n\
         shell = \"echo base > base.txt\"\n\n\
         [[rules]]\nname = \"optional_step\"\ninput = [\"data/absent.txt\"]\n\
         output = [\"opt.txt\"]\noptional = true\n\
         shell = \"cp data/absent.txt opt.txt\"\n\n\
         [[rules]]\nname = \"consumer\"\ninput = [\"opt.txt\"]\n\
         output = [\"cons.txt\"]\n\
         shell = \"cp opt.txt cons.txt\"\n",
    )
    .unwrap();
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !run.status.success(),
        "a required dependent blocked by a skipped optional upstream must fail the run: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("blocked by skipped dependency"),
        "dependent must be blocked, not executed: {stderr}"
    );
    assert!(
        stderr.contains("consumer") && stderr.contains("optional_step"),
        "failure diagnostic must name the blocked rule and the skipped upstream: {stderr}"
    );
    assert!(
        !stderr.contains("Running: consumer"),
        "blocked dependent must not run its shell: {stderr}"
    );
    assert!(
        stderr.contains("Failed rules:")
            && stderr.contains("Blocked rules (did not run):")
            && stderr.contains("depends on 'optional_step'"),
        "summary must list the blocked required rule and its skipped upstream: {stderr}"
    );
    assert!(!dir.path().join("cons.txt").exists());

    // JSON contract: non-success status, required failure and blocked rule
    // counts, with the blocked run still exiting non-zero. Issue #1655: the
    // skipped optional producer counts in `skipped` (alongside `baseline`,
    // preserved from the first invocation and pre-skipped on this rerun), the
    // required blocked dependent in `failed` + `blocked` (never double-counted).
    let json_run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!json_run.status.success());
    let parsed: serde_json::Value =
        serde_json::from_slice(&json_run.stdout).expect("valid JSON output");
    assert_eq!(parsed["status"], "failed");
    assert_eq!(parsed["results"]["skipped"], 2);
    assert_eq!(parsed["results"]["failed"], 1);
    assert_eq!(parsed["results"]["non_required_failed"], 0);
    assert_eq!(parsed["results"]["blocked"], 1);
}

/// `optional = "any"` with all alternative/expanded inputs absent skips the
/// producer (issue #200); when a non-optional consumer declares its output,
/// the consumer is blocked and the run fails instead of reporting
/// `completed` rc=0 with the declared output missing (issue #1624).
#[test]
fn cli_optional_any_all_inputs_absent_fails_blocked_consumer() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("any_absent_consumer.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"any-absent-consumer\"\nversion = \"1.0.0\"\n\n\
         [config]\nreads = [\"r1\", \"r2\"]\n\n\
         [[rules]]\nname = \"optional_any\"\noptional = \"any\"\n\
         input = [\"data/static_absent.txt\"]\n\
         expand_inputs = [\n\
           { pattern = \"data/{reads}.bam\", variables = { reads = \"config.reads\" } },\n\
         ]\n\
         output = [\"opt.out\"]\n\
         shell = \"echo ran > opt.out\"\n\n\
         [[rules]]\nname = \"consumer\"\ninput = [\"opt.out\"]\n\
         output = [\"final.txt\"]\n\
         shell = \"cp opt.out final.txt\"\n",
    )
    .unwrap();
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !run.status.success(),
        "blocked required consumer of skipped optional=any must fail the run: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("optional inputs missing"),
        "optional=any producer must skip with its skip reason: {stderr}"
    );
    assert!(
        stderr.contains("blocked by skipped dependency"),
        "consumer must be blocked, not executed: {stderr}"
    );
    assert!(
        stderr.contains("consumer")
            && stderr.contains("optional_any")
            && stderr.contains("blocked by skipped upstream dependency"),
        "failure must name the blocked consumer and the skipped optional upstream: {stderr}"
    );
    assert!(
        !stderr.contains("Running: consumer"),
        "blocked consumer must not execute its shell: {stderr}"
    );
    assert!(!dir.path().join("final.txt").exists());

    // The checkpoint persists the blocked rule's failed state so `status`
    // and `resume` do not see an empty successful checkpoint.
    let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");
    let raw = fs::read_to_string(&checkpoint).unwrap();
    let ck: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(
        ck["failed_rules"]
            .as_array()
            .is_some_and(|rules| rules.iter().any(|r| r == "consumer")),
        "blocked required consumer must be recorded failed: {raw}"
    );

    // `resume` re-evaluates the blocked chain while inputs stay absent: it
    // must launch (not report "nothing to resume") and fail the same way.
    let resume = oxo_flow_cmd()
        .args(["resume", checkpoint.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !resume.status.success(),
        "resume with absent optional inputs must still fail: {}",
        String::from_utf8_lossy(&resume.stderr)
    );
    let resume_stderr = String::from_utf8_lossy(&resume.stderr);
    assert!(
        resume_stderr.contains("Resuming")
            && !resume_stderr.contains("No rules have been executed yet"),
        "resume must see the persisted failed rule: {resume_stderr}"
    );
    assert!(
        resume_stderr.contains("blocked by skipped upstream dependency"),
        "resume failure must retain the skip-chain diagnostic: {resume_stderr}"
    );

    let json_run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!json_run.status.success());
    let parsed: serde_json::Value =
        serde_json::from_slice(&json_run.stdout).expect("valid JSON output");
    assert_eq!(parsed["status"], "failed");
    assert_eq!(parsed["results"]["failed"], 1);
    assert_eq!(parsed["results"]["blocked"], 1);

    // Once an alternative input appears the same workflow completes.
    fs::create_dir_all(dir.path().join("data")).unwrap();
    fs::write(dir.path().join("data/r1.bam"), "bam").unwrap();
    let rerun = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        rerun.status.success(),
        "run must complete once an optional=any alternative input exists: {}",
        String::from_utf8_lossy(&rerun.stderr)
    );
    assert!(dir.path().join("final.txt").exists());
    let raw_after = fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap();
    let ck_after: serde_json::Value = serde_json::from_str(&raw_after).unwrap();
    assert!(
        !ck_after["failed_rules"]
            .as_array()
            .is_some_and(|rules| rules.iter().any(|r| r == "consumer")),
        "successful rerun must clear the blocked rule's failed state: {raw_after}"
    );
}

/// A `required = false` consumer blocked by a skipped optional upstream is
/// best-effort: the block is reported but the run exits 0, matching the
/// `required = false` failure contract.
#[test]
fn cli_optional_skip_blocked_non_required_consumer_stays_best_effort() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("block_optional_consumer.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"block-optional-consumer\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"optional_step\"\noptional = \"any\"\n\
         input = [\"data/absent.txt\"]\noutput = [\"opt.txt\"]\n\
         shell = \"cp data/absent.txt opt.txt\"\n\n\
         [[rules]]\nname = \"best_effort_consumer\"\ninput = [\"opt.txt\"]\n\
         output = [\"cons.txt\"]\nrequired = false\n\
         shell = \"cp opt.txt cons.txt\"\n",
    )
    .unwrap();
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "required=false consumer must keep the run best-effort: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("blocked by skipped dependency") && stderr.contains("best_effort_consumer"),
        "blocked consumer must still be reported: {stderr}"
    );
    assert!(!dir.path().join("cons.txt").exists());
}

/// Multi-hop blocked chain (issue #1624 review): a blocked pass that spawns
/// nothing must loop back and classify newly-unlocked dependents instead of
/// breaking on an empty JoinSet. With `--keep-going` every required hop is
/// reported as failed and persisted.
#[test]
fn cli_optional_skip_blocked_chain_all_required() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("chain_all_required.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"chain-all-required\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"opt\"\noptional = \"any\"\n\
         input = [\"data/absent.txt\"]\noutput = [\"opt.txt\"]\n\
         shell = \"cp data/absent.txt opt.txt\"\n\n\
         [[rules]]\nname = \"r1\"\ninput = [\"opt.txt\"]\n\
         output = [\"r1.txt\"]\nshell = \"cp opt.txt r1.txt\"\n\n\
         [[rules]]\nname = \"r2\"\ninput = [\"r1.txt\"]\n\
         output = [\"r2.txt\"]\nshell = \"cp r1.txt r2.txt\"\n",
    )
    .unwrap();
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-k", "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !run.status.success(),
        "blocked required chain must fail the run: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&run.stdout).expect("valid JSON output");
    assert_eq!(parsed["status"], "failed");
    assert_eq!(parsed["results"]["skipped"], 1);
    assert_eq!(parsed["results"]["failed"], 2);
    assert_eq!(parsed["results"]["blocked"], 2);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("r1") && stderr.contains("r2") && stderr.contains("opt"),
        "failure summary must name every blocked hop and the optional root: {stderr}"
    );
    assert!(
        !dir.path().join("r1.txt").exists() && !dir.path().join("r2.txt").exists(),
        "no blocked hop may execute"
    );
    let raw = fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap();
    let ck: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let failed: Vec<&str> = ck["failed_rules"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    assert!(
        failed.contains(&"r1") && failed.contains(&"r2"),
        "every blocked required hop must be persisted failed: {raw}"
    );

    // Default fail-fast must classify the same blocked chain deterministically
    // (Repro A): preventing new dispatch does not drop already-blocked hops.
    let default_run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "4", "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!default_run.status.success());
    let parsed_default: serde_json::Value =
        serde_json::from_slice(&default_run.stdout).expect("valid JSON output");
    assert_eq!(parsed_default["status"], "failed");
    assert_eq!(parsed_default["results"]["skipped"], 1);
    assert_eq!(parsed_default["results"]["failed"], 2);
    assert_eq!(parsed_default["results"]["blocked"], 2);
}

/// A `required = false` blocked middle rule stays best-effort itself, but a
/// required rule downstream of it is still blocked by the skipped-optional
/// chain and fails the run (issue #1624 review, Repro B).
#[test]
fn cli_optional_skip_blocked_required_false_middle_still_fails_required_final() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("required_false_middle.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"required-false-middle\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"opt\"\noptional = \"any\"\n\
         input = [\"data/absent.txt\"]\noutput = [\"opt.txt\"]\n\
         shell = \"cp data/absent.txt opt.txt\"\n\n\
         [[rules]]\nname = \"mid\"\ninput = [\"opt.txt\"]\n\
         output = [\"mid.txt\"]\nrequired = false\n\
         shell = \"cp opt.txt mid.txt\"\n\n\
         [[rules]]\nname = \"final\"\ninput = [\"mid.txt\"]\n\
         output = [\"final.txt\"]\nshell = \"cp mid.txt final.txt\"\n",
    )
    .unwrap();
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !run.status.success(),
        "required rule downstream of a best-effort blocked mid must fail the run: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&run.stdout).expect("valid JSON output");
    assert_eq!(parsed["status"], "failed");
    assert_eq!(parsed["results"]["failed"], 1);
    assert_eq!(parsed["results"]["skipped"], 2);
    assert_eq!(parsed["results"]["blocked"], 2);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("final") && stderr.contains("opt"),
        "failure must name the blocked final rule and the optional root: {stderr}"
    );
    assert!(!dir.path().join("mid.txt").exists());
    assert!(!dir.path().join("final.txt").exists());
}

/// Dispatch-time required failure honors the fail-fast default (issue #1624
/// review): an in-flight slow sibling is cancelled and its dependent is never
/// dispatched, instead of running to completion before the run exits 1.
#[test]
fn cli_optional_blocked_required_failure_cancels_inflight_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("blocked_fail_fast.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"blocked-fail-fast\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"opt\"\noptional = \"any\"\n\
         input = [\"data/absent.txt\"]\noutput = [\"opt.txt\"]\n\
         shell = \"cp data/absent.txt opt.txt\"\n\n\
         [[rules]]\nname = \"consumer\"\ninput = [\"opt.txt\"]\n\
         output = [\"final.txt\"]\nshell = \"cp opt.txt final.txt\"\n\n\
         [[rules]]\nname = \"slow\"\noutput = [\"slow.txt\"]\n\
         shell = \"sleep 2; echo slow > slow.txt\"\n\n\
         [[rules]]\nname = \"after_slow\"\ninput = [\"slow.txt\"]\n\
         output = [\"after.txt\"]\nshell = \"cp slow.txt after.txt\"\n",
    )
    .unwrap();
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "4"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !run.status.success(),
        "blocked required consumer must fail the run: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        !stderr.contains("✓ slow") && !stderr.contains("Running: after_slow"),
        "fail-fast must cancel the slow sibling and suppress after_slow: {stderr}"
    );
    assert!(
        !dir.path().join("slow.txt").exists()
            && !dir.path().join("after.txt").exists()
            && !dir.path().join("final.txt").exists(),
        "neither the cancelled sibling nor its dependent may produce output"
    );
}

/// A required consumer blocked by BOTH a failed non-required dependency and a
/// skipped optional dependency must fail the #1624 contract regardless of
/// which dependency appears first in the DAG / completes first (issue #1624
/// review). Two shapes cover both completion orders.
#[test]
fn cli_mixed_failed_nonrequired_and_skipped_optional_fails_required_consumer() {
    // Shape 1: optional skip lands first, then the non-required failure.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("mixed_fail_after_skip.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"mixed-fail-after-skip\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"f\"\nrequired = false\noutput = [\"f.txt\"]\n\
         shell = \"sleep 1; exit 1\"\n\n\
         [[rules]]\nname = \"o\"\noptional = \"any\"\n\
         input = [\"data/absent.txt\"]\noutput = [\"o.txt\"]\n\
         shell = \"cp data/absent.txt o.txt\"\n\n\
         [[rules]]\nname = \"c\"\ninput = [\"f.txt\", \"o.txt\"]\n\
         output = [\"c.txt\"]\nshell = \"cat f.txt o.txt > c.txt\"\n",
    )
    .unwrap();
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "4", "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !run.status.success(),
        "mixed failed+skipped dependencies must fail the required consumer: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&run.stdout).expect("valid JSON output");
    assert_eq!(parsed["status"], "failed");
    assert_eq!(parsed["results"]["failed"], 1);
    assert_eq!(parsed["results"]["non_required_failed"], 1);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("c") && stderr.contains("optional rule 'o'"),
        "failure must attribute the skipped optional dependency: {stderr}"
    );
    assert!(!dir.path().join("c.txt").exists());

    // Shape 2: the non-required failure lands first while the optional
    // producer is still pending behind a slow dependency; the skipped root
    // arriving second must still classify the required consumer as failed.
    let dir2 = tempfile::tempdir().unwrap();
    let wf2 = dir2.path().join("mixed_skip_after_fail.oxoflow");
    fs::write(
        &wf2,
        "[workflow]\nname = \"mixed-skip-after-fail\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"f\"\nrequired = false\noutput = [\"f.txt\"]\n\
         shell = \"exit 1\"\n\n\
         [[rules]]\nname = \"delay\"\noutput = [\"delay.txt\"]\n\
         shell = \"sleep 1; echo d > delay.txt\"\n\n\
         [[rules]]\nname = \"o\"\noptional = \"any\"\ndepends_on = [\"delay\"]\n\
         input = [\"data/absent.txt\"]\noutput = [\"o.txt\"]\n\
         shell = \"cp data/absent.txt o.txt\"\n\n\
         [[rules]]\nname = \"c\"\ninput = [\"o.txt\", \"f.txt\"]\n\
         output = [\"c.txt\"]\nshell = \"cat o.txt f.txt > c.txt\"\n",
    )
    .unwrap();
    let run2 = oxo_flow_cmd()
        .args(["run", wf2.to_str().unwrap(), "-j", "4", "--json"])
        .current_dir(dir2.path())
        .output()
        .unwrap();
    assert!(
        !run2.status.success(),
        "deferred mixed-dependency consumer must fail once the skip lands: {}",
        String::from_utf8_lossy(&run2.stderr)
    );
    let parsed2: serde_json::Value =
        serde_json::from_slice(&run2.stdout).expect("valid JSON output");
    assert_eq!(parsed2["status"], "failed");
    assert_eq!(parsed2["results"]["failed"], 1);
    assert_eq!(parsed2["results"]["non_required_failed"], 1);
    let stderr2 = String::from_utf8_lossy(&run2.stderr);
    assert!(
        stderr2.contains("c") && stderr2.contains("optional rule 'o'"),
        "failure must attribute the skipped optional dependency: {stderr2}"
    );
    assert!(!dir2.path().join("c.txt").exists());
}

/// Hook commands expand {config.x} / {input} / {output} placeholders like
/// the main shell command (issue #75).
#[test]
fn cli_hooks_expand_config_placeholders() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("hooks75.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"hooks75\"\n\n\
         [config]\ntag = \"EXPANDED\"\n\n\
         [[rules]]\nname = \"hooky\"\noutput = [\"out.txt\"]\n\
         shell = \"echo main > out.txt\"\n\
         pre_exec = \"echo {config.tag} > pre.txt\"\n\
         on_success = \"cp {output} success.txt\"\n",
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("pre.txt")).unwrap(),
        "EXPANDED\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("success.txt")).unwrap(),
        "main\n"
    );
}

/// A rule declaring more `resources.disk` than the workdir has free space
/// triggers a pre-flight warning before any rule executes (issue #75).
#[test]
fn cli_disk_requirement_preflight_warns() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("disk75.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"disk75\"\n\n\
         [[rules]]\nname = \"greedy\"\noutput = [\"g.txt\"]\n\
         shell = \"echo x > g.txt\"\n\n\
         [rules.resources]\ndisk = \"999999999G\"\n",
    )
    .unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run.status.success());
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("declares 999999999G disk but only"),
        "pre-flight disk warning expected: {stderr}"
    );
}

// ─── Issue #83 WS6: run auto-snapshot + --r-data + report --diff/--acct ─────

/// Snapshot files in `<dir>/.oxo-flow/reports/` named `report-*.json`.
fn snapshot_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let reports = dir.join(".oxo-flow").join("reports");
    if !reports.exists() {
        return Vec::new();
    }
    let mut files: Vec<_> = std::fs::read_dir(&reports)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("report-") && n.ends_with(".json"))
        })
        .collect();
    files.sort();
    files
}

/// A successful run writes a JSON report snapshot plus an index.json entry
/// (issue #83 P1-14).
#[test]
fn cli_run_snapshot_creates_report_and_index() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi > hello.txt\"\noutput = [\"hello.txt\"]\n",
    );

    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .assert()
        .success();

    let snapshots = snapshot_files(dir.path());
    assert_eq!(
        snapshots.len(),
        1,
        "exactly one snapshot expected: {snapshots:?}"
    );

    let content = fs::read_to_string(&snapshots[0]).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["command"], "report");
    assert_eq!(parsed["workflow_name"], "test");
    assert!(
        parsed["checkpoint_path"]
            .as_str()
            .unwrap()
            .contains("checkpoint.json"),
        "snapshot must carry checkpoint provenance"
    );

    let index: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(dir.path().join(".oxo-flow/reports/index.json")).unwrap(),
    )
    .unwrap();
    let arr = index.as_array().expect("index.json must be a JSON array");
    assert_eq!(arr.len(), 1, "one index entry expected: {arr:?}");
    assert!(arr[0]["report"].as_str().unwrap().starts_with("report-"));
    assert!(arr[0]["workflow"].as_str().unwrap().contains("wf.oxoflow"));
    assert!(
        arr[0]["checkpoint"]
            .as_str()
            .unwrap()
            .contains("checkpoint.json")
    );
}

/// A run WITH FAILURES that reaches the end-of-run summary (--keep-going;
/// a fail-fast abort exits before the summary by design) still snapshots
/// the checkpoint.
#[test]
fn cli_run_snapshot_after_failed_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"boom\"\nshell = \"exit 3\"\n\n\
         [[rules]]\nname = \"after\"\nshell = \"echo ok > after.txt\"\noutput = [\"after.txt\"]\n",
    );

    // --keep-going runs report failures in the summary and exit non-zero
    // (issue #133: required failures always fail the run); the snapshot is
    // taken before the verdict.
    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--keep-going"])
        .assert()
        .failure();

    let snapshots = snapshot_files(dir.path());
    assert_eq!(
        snapshots.len(),
        1,
        "failed run must still snapshot: {snapshots:?}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&snapshots[0]).unwrap()).unwrap();
    let failed = parsed["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "failure-diagnosis");
    assert!(
        failed.is_some(),
        "snapshot of a failed run must carry failure diagnosis"
    );
}

/// `--no-report-snapshot` suppresses the snapshot entirely.
#[test]
fn cli_run_no_report_snapshot_suppresses() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );

    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--no-report-snapshot"])
        .assert()
        .success();

    assert!(
        snapshot_files(dir.path()).is_empty(),
        "no snapshot may be written with --no-report-snapshot"
    );
}

/// `report --r-data` writes R-friendly TSVs: a sample table (groups + pairs)
/// and a per-rule metrics table (issue #83 P1-15).
#[test]
fn cli_report_r_data_tsv() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"tiny\"\nversion = \"0.1\"\n\n\
         [[sample_groups]]\nname = \"case\"\nsamples = [\"S1\", \"S2\"]\n\n\
         [[sample_groups]]\nname = \"control\"\nsamples = [\"C1\"]\n\n\
         [[pairs]]\npair_id = \"P1\"\nexperiment = \"T1\"\ncontrol = \"N1\"\n\n\
         [[rules]]\nname = \"align\"\nshell = \"echo a > align.txt\"\noutput = [\"align.txt\"]\n\n\
         [[rules]]\nname = \"call\"\nshell = \"echo c > call.txt\"\noutput = [\"call.txt\"]\n",
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .assert()
        .success();

    let rdir = dir.path().join("rdata");
    let out = dir.path().join("out.json");
    oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "-f",
            "json",
            "-o",
            out.to_str().unwrap(),
            "--r-data",
        ])
        .arg(rdir.to_str().unwrap())
        .assert()
        .success();

    // sample_table.tsv — deterministic (group, sample) order; pairs without
    // an experiment_type get group "-".
    let samples = fs::read_to_string(rdir.join("sample_table.tsv")).unwrap();
    let sample_lines: Vec<&str> = samples.lines().collect();
    assert_eq!(sample_lines[0], "sample\tgroup");
    assert_eq!(
        sample_lines[1..],
        ["N1\t-", "T1\t-", "S1\tcase", "S2\tcase", "C1\tcontrol"]
    );

    // metrics.tsv — headers + one row per executed rule, status success.
    let metrics = fs::read_to_string(rdir.join("metrics.tsv")).unwrap();
    let metric_lines: Vec<&str> = metrics.lines().collect();
    assert_eq!(
        metric_lines[0],
        "rule\twall_time_secs\tmax_memory_mb\tstatus"
    );
    let align = metric_lines
        .iter()
        .find(|l| l.starts_with("align\t"))
        .expect("align row missing");
    assert!(
        align.ends_with("\tsuccess"),
        "align must be success: {align}"
    );
    let call = metric_lines
        .iter()
        .find(|l| l.starts_with("call\t"))
        .expect("call row missing");
    assert!(call.ends_with("\tsuccess"), "call must be success: {call}");
}

/// `--r-data` on a workflow that never ran writes headers-only TSVs and
/// warns on stderr instead of failing.
#[test]
fn cli_report_r_data_headers_only_without_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );
    let rdir = dir.path().join("rdata");
    let out = dir.path().join("out.json");
    oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "-f",
            "json",
            "-o",
            out.to_str().unwrap(),
            "--r-data",
        ])
        .arg(rdir.to_str().unwrap())
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "No checkpoint found — TSV files contain headers only",
        ));

    assert_eq!(
        fs::read_to_string(rdir.join("sample_table.tsv")).unwrap(),
        "sample\tgroup\n"
    );
    assert_eq!(
        fs::read_to_string(rdir.join("metrics.tsv")).unwrap(),
        "rule\twall_time_secs\tmax_memory_mb\tstatus\n"
    );
}

/// A [[pairs]] entry with an experiment_type uses it as the sample_table
/// group label (non-"-").
#[test]
fn cli_report_r_data_pair_experiment_type_group() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[pairs]]\npair_id = \"P1\"\nexperiment = \"E1\"\ncontrol = \"C1\"\nexperiment_type = \"disease\"\n\n\
         [[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );
    let rdir = dir.path().join("rdata");
    let out = dir.path().join("out.json");
    oxo_flow_cmd()
        .args([
            "report",
            wf.to_str().unwrap(),
            "-f",
            "json",
            "-o",
            out.to_str().unwrap(),
            "--r-data",
        ])
        .arg(rdir.to_str().unwrap())
        .assert()
        .success();

    let samples = fs::read_to_string(rdir.join("sample_table.tsv")).unwrap();
    let sample_lines: Vec<&str> = samples.lines().collect();
    assert_eq!(sample_lines[0], "sample\tgroup");
    // Deterministic (group, sample) order: C1 before E1.
    assert_eq!(sample_lines[1..], ["C1\tdisease", "E1\tdisease"]);
}

/// `report --diff` prints + / - / ~ lines about checkpoint state changes to
/// stderr and always exits 0 (a diff is information, not failure).
#[test]
fn cli_report_diff_checkpoints() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"r1\"\nshell = \"echo 1 > r1.txt\"\noutput = [\"r1.txt\"]\n\n\
         [[rules]]\nname = \"r2\"\nshell = \"echo 2 > r2.txt\"\noutput = [\"r2.txt\"]\n\n\
         [[rules]]\nname = \"r3\"\nshell = \"echo 3 > r3.txt\"\noutput = [\"r3.txt\"]\n",
    );
    // --provenance so the checkpoint carries output checksums.
    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--provenance"])
        .assert()
        .success();

    // Hand-crafted "previous" checkpoint: r1 completed (with a benchmark),
    // r2 failed, one legacy checksum.
    let other = dir.path().join("other.json");
    fs::write(
        &other,
        serde_json::json!({
            "completed_rules": ["r1"],
            "failed_rules": ["r2"],
            "benchmarks": {
                "r1": {"rule": "r1", "wall_time_secs": 1.5, "max_memory_mb": 64}
            },
            "checksums": {"legacy.txt": "sha256:aaaa"},
        })
        .to_string(),
    )
    .unwrap();

    let out = dir.path().join("out.json");
    let result = oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "-f", "json", "-o"])
        .arg(out.to_str().unwrap())
        .args(["--diff"])
        .arg(other.to_str().unwrap())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "--diff must exit 0: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    // Added/removed completed and failed rules.
    assert!(stderr.contains("+ completed: r2"), "missing: {stderr}");
    assert!(stderr.contains("+ completed: r3"), "missing: {stderr}");
    assert!(stderr.contains("- failed: r2"), "missing: {stderr}");
    // Status flip: r2 was failed, now completed.
    assert!(
        stderr.contains("~ r2: failed → completed"),
        "missing: {stderr}"
    );
    // Benchmark delta (r1 in both): wall time old → new.
    assert!(
        stderr.contains("benchmark r1: wall time 1.50s"),
        "missing: {stderr}"
    );
    // Checksum changes: outputs added, legacy file removed.
    assert!(stderr.contains("+ checksum: r1.txt"), "missing: {stderr}");
    assert!(stderr.contains("+ checksum: r2.txt"), "missing: {stderr}");
    assert!(
        stderr.contains("- checksum: legacy.txt"),
        "missing: {stderr}"
    );
    // The report body still goes to its stdout target.
    assert!(out.exists(), "report body must still be written");
}

/// A --diff against a missing checkpoint exits 1 with a message.
#[test]
fn cli_report_diff_missing_checkpoint_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );

    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "--diff", "nope.json"])
        .assert()
        .code(1);
}

/// A --diff where THIS report's checkpoint is missing (workflow never ran)
/// exits 1 with a message naming the missing side.
#[test]
fn cli_report_diff_missing_current_checkpoint_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );
    let other = dir.path().join("other.json");
    fs::write(
        &other,
        serde_json::json!({
            "completed_rules": ["hello"],
            "failed_rules": [],
            "benchmarks": {},
        })
        .to_string(),
    )
    .unwrap();

    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "--diff"])
        .arg(other.to_str().unwrap())
        .assert()
        .code(1)
        .stderr(predicate::str::contains("no checkpoint found at"));
}

/// `report --acct` imports an sacct-style CSV into a Resource Accounting
/// section with converted values (seconds, MB) (issue #83 P1-13).
#[test]
fn cli_report_acct_section() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"align\"\nshell = \"echo a > align.txt\"\noutput = [\"align.txt\"]\n\n\
         [[rules]]\nname = \"call\"\nshell = \"echo c > call.txt\"\noutput = [\"call.txt\"]\n\n\
         [[rules]]\nname = \"qc\"\nshell = \"echo q > qc.txt\"\noutput = [\"qc.txt\"]\n",
    );
    let csv = dir.path().join("sacct.csv");
    fs::write(
        &csv,
        "JobID,JobName,State,Elapsed,CPUTime,MaxRSS\n\
         12345,align,COMPLETED,00:02:30,00:02:00,2048K\n\
         12346,call,FAILED,01-00:00:00,12:00:00,1G\n",
    )
    .unwrap();

    let out = dir.path().join("out.json");
    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "-f", "json", "-o"])
        .arg(out.to_str().unwrap())
        .args(["--acct"])
        .arg(csv.to_str().unwrap())
        .assert()
        .success();

    let content = fs::read_to_string(&out).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
    let section = parsed["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "resource-accounting")
        .unwrap_or_else(|| panic!("no resource-accounting section in report"));
    assert_eq!(
        section["content"]["headers"],
        serde_json::json!(["Rule", "State", "Elapsed", "CPU Time", "Max RSS (MB)"])
    );
    assert_eq!(
        section["content"]["rows"],
        serde_json::json!([
            ["align", "COMPLETED", "150", "120", "2"],
            ["call", "FAILED", "86400", "43200", "1024"],
        ])
    );
    // Import provenance + honest coverage note (qc had no record).
    let section_json = serde_json::to_string(&section).unwrap();
    assert!(section_json.contains("Imported from sacct CSV"));
    assert!(
        section_json.contains("1 rules had no accounting record: qc"),
        "coverage note missing: {section_json}"
    );
}

/// `report --acct` handles exports without a JobID column (jobid is
/// optional) — no panic, correct rows.
#[test]
fn cli_report_acct_without_jobid_column() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"align\"\nshell = \"echo a > align.txt\"\noutput = [\"align.txt\"]\n",
    );
    let csv = dir.path().join("sacct.csv");
    fs::write(
        &csv,
        "JobName,State,Elapsed,CPUTime,MaxRSS\n\
         align,COMPLETED,00:02:30,00:02:00,2048K\n",
    )
    .unwrap();

    let out = dir.path().join("out.json");
    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "-f", "json", "-o"])
        .arg(out.to_str().unwrap())
        .args(["--acct"])
        .arg(csv.to_str().unwrap())
        .assert()
        .success();

    let content = fs::read_to_string(&out).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
    let section = parsed["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "resource-accounting")
        .unwrap_or_else(|| panic!("no resource-accounting section in report"));
    assert_eq!(
        section["content"]["rows"],
        serde_json::json!([["align", "COMPLETED", "150", "120", "2"]])
    );
}

/// Issue #1445 L1: array elements and the allocation row of one submission
/// merge into a single record — elapsed/state from the allocation row, and
/// `CPUTime`/`MaxRSS` as the MAX over every row (the step/array values
/// exceed the allocation row's here, so a first-row or batch-preference
/// merge cannot pass this).
#[test]
fn cli_report_acct_array_rows_merge_with_max_over_rows() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"align\"\nshell = \"echo a > align.txt\"\noutput = [\"align.txt\"]\n",
    );
    let csv = dir.path().join("sacct.csv");
    fs::write(
        &csv,
        "JobID,JobName,State,Elapsed,CPUTime,MaxRSS\n\
         12345_0,align,COMPLETED,00:01:00,00:01:00,1M\n\
         12345_1,align,COMPLETED,00:03:00,00:05:00,4M\n\
         12345,align,COMPLETED,00:02:30,00:02:00,2048K\n",
    )
    .unwrap();

    let out = dir.path().join("out.json");
    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "-f", "json", "-o"])
        .arg(out.to_str().unwrap())
        .args(["--acct"])
        .arg(csv.to_str().unwrap())
        .assert()
        .success();

    let content = fs::read_to_string(&out).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
    let section = parsed["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "resource-accounting")
        .unwrap_or_else(|| panic!("no resource-accounting section in report"));
    // Elapsed/state from the allocation row (150 s, COMPLETED); CPU from
    // the 5-minute array step; RSS from the 4 MiB array step.
    assert_eq!(
        section["content"]["rows"],
        serde_json::json!([["align", "COMPLETED", "150", "300", "4"]])
    );
}

/// `report --acct` fails fast with a clear message on a malformed CSV
/// (missing required column).
#[test]
fn cli_report_acct_missing_column_fails() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"hello\"\nshell = \"echo hi\"\n",
    );
    let csv = dir.path().join("bad.csv");
    fs::write(&csv, "JobID,JobName,State,MaxRSS\n1,hello,COMPLETED,1K\n").unwrap();

    oxo_flow_cmd()
        .args(["report", wf.to_str().unwrap(), "--acct"])
        .arg(csv.to_str().unwrap())
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "missing required column(s): elapsed, cputime",
        ));
}

#[test]
fn cli_reference_path_migration_with_identical_content_skips_rebuild() {
    // The path-migration exemption: moving a reference source to a new
    // location with byte-identical content must not rebuild the artifact
    // (live: --arg index=/new/path where /new/path is a content copy cost
    // a ~2h reference rebuild + full downstream re-run).
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("ref")).unwrap();
    std::fs::create_dir(dir.path().join("ref2")).unwrap();
    std::fs::write(dir.path().join("ref/genome.fa"), ">chr1\nACGT\n").unwrap();
    // Byte-identical copy at a new path.
    std::fs::write(dir.path().join("ref2/genome.fa"), ">chr1\nACGT\n").unwrap();

    let write_wf = |source: &str| {
        let wf = dir.path().join("mig.oxoflow");
        std::fs::write(
            &wf,
            format!(
                "[workflow]\nname = \"mig\"\nversion = \"1.0.0\"\n\n\
                 [config]\nreference_dir = \"ref\"\n\n\
                 [[references]]\nname = \"custom\"\nsource = \"{source}\"\n\
                 output = \"ref/custom.idx\"\nbuild = \"cp {{input}} {{output}}\"\n\n\
                 [[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\n\
                 shell = \"echo done > {{output[0]}}\"\n"
            ),
        )
        .unwrap();
        wf
    };

    // Run 1: build at the original path.
    let wf = write_wf("ref/genome.fa");
    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run1.status.success(), "first build must succeed");
    assert!(dir.path().join("ref/custom.idx").exists());

    // Run 2: the source moves to a content-identical copy at ref2/.
    let wf = write_wf("ref2/genome.fa");
    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(run2.status.success());
    let stderr = String::from_utf8_lossy(&run2.stderr);
    assert!(
        !stderr.contains("built"),
        "identical content at a new path must not rebuild: {stderr}"
    );
}

// ─── Workflow-level terminal hooks (issue #227 item 1) ─────────────────────

/// `on_complete` fires once after a fully successful run, `on_error` after
/// any terminal failure — with `{config.*}`, the run counters and
/// `{workdir}` rendered. Both paths run through the real CLI binary.
#[test]
fn cli_run_workflow_terminal_hooks_fire_on_both_paths() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("hooks.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "hooks"
version = "1.0.0"
on_complete = "echo '{succeeded}/{failed}/{skipped}' > {workdir}/complete.marker"
on_error = "echo '{succeeded}/{failed}/{skipped}' > {workdir}/error.marker"

[config]
explode = false

[[rules]]
name = "ok"
output = ["hello.txt"]
shell = "echo hi > {output}"

[[rules]]
name = "boom"
when = "config.explode"
output = ["boom.txt"]
shell = "exit 7"
"#,
    )
    .unwrap();

    // Success path: on_complete with 1/0/1 counters.
    let ok = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(ok.status.success(), "success-path run must exit 0");
    let marker = dir.path().join("complete.marker");
    assert!(marker.exists(), "on_complete must create complete.marker");
    assert_eq!(fs::read_to_string(&marker).unwrap().trim(), "1/0/1");

    // Failure path: on_error with 0/1/0 (ok is blocked by the failure).
    fs::remove_file(dir.path().join("complete.marker")).unwrap();
    let fail = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--arg", "explode=true"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !fail.status.success(),
        "failure-path run must exit non-zero"
    );
    let marker = dir.path().join("error.marker");
    assert!(marker.exists(), "on_error must create error.marker");
    // The `ok` rule either ran before the failure (1/1/0) or was blocked
    // by it (0/1/1) — scheduling order is not deterministic; the hook's
    // failed=1 and succeeded=0 verdict is.
    let content = fs::read_to_string(&marker).unwrap();
    assert!(
        content.trim().starts_with("0/1/"),
        "on_error counters must report 0 succeeded / 1 failed, got: {content}"
    );
    assert!(
        !dir.path().join("complete.marker").exists(),
        "on_complete must not fire on a failed run"
    );
}

// ─── Runtime-discovered output fan-out (output_pattern, issue #227 item 5) ──

#[test]
fn cli_output_pattern_fanout_runs_and_resumes_without_rerunning_producer() {
    // The producer's outputs are enumerated at RUNTIME by a filesystem
    // scan; the deferred consumer instantiates once per discovered value.
    // Deleting the consumer outputs and re-running must NOT re-run the
    // producer — the persisted domain replays and the consumer
    // re-instantiates from it (checkpoint resume path).
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("chunks.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "chunks"
version = "1.0.0"

[[rules]]
name = "split"
output_pattern = "results/chunks/{i}.txt"
shell = "mkdir -p results/chunks && echo run >> producer_runs.txt && for i in 1 2 3; do echo part-$i > results/chunks/$i.txt; done"

[[rules]]
name = "collect"
input = ["results/chunks/{i}.txt"]
output = ["results/merged/{i}.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();

    // Run 1: full fan-out, all three consumers execute.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    for i in ["1", "2", "3"] {
        let content = fs::read_to_string(dir.path().join(format!("results/merged/{i}.txt")))
            .unwrap_or_else(|_| panic!("merged/{i}.txt missing"));
        assert_eq!(content, format!("part-{i}\n"));
    }

    // Delete the consumer outputs and resume: the producer must NOT re-run
    // (its outputs exist; the domain replays from the checkpoint) while the
    // consumers re-execute and regenerate their files.
    let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");
    assert!(checkpoint.exists());
    for i in ["1", "2", "3"] {
        fs::remove_file(dir.path().join(format!("results/merged/{i}.txt"))).unwrap();
    }
    let out2 = oxo_flow_cmd()
        .args(["resume", checkpoint.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out2.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    for i in ["1", "2", "3"] {
        let content = fs::read_to_string(dir.path().join(format!("results/merged/{i}.txt")))
            .unwrap_or_else(|_| panic!("merged/{i}.txt regenerated by resume"));
        assert_eq!(content, format!("part-{i}\n"));
    }
    // The producer must NOT have re-run: its counter file still records the
    // single execution from run 1 (checkpoint replay, not re-execution).
    let runs = fs::read_to_string(dir.path().join("producer_runs.txt")).unwrap();
    assert_eq!(
        runs.lines().count(),
        1,
        "resume must not re-run the output_pattern producer, got {} runs:\n{runs}",
        runs.lines().count()
    );
}

#[test]
fn cli_output_pattern_producer_failure_attributes_uninstantiated_consumers() {
    // Producer FAILURE leaves the deferred consumers uninstantiated — and
    // the failure output names them, loudly (never a silent zero-match).
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("failsplit.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "failsplit"
version = "1.0.0"

[[rules]]
name = "split"
output_pattern = "results/chunks/{i}.txt"
shell = "echo boom >&2 && exit 7"

[[rules]]
name = "collect"
input = ["results/chunks/{i}.txt"]
output = ["results/merged/{i}.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "producer failure must fail the run");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("not instantiated") && stderr.contains("split"),
        "failure must name the uninstantiated consumers, got: {stderr}"
    );
    assert!(
        stderr.contains("collect"),
        "failure must name the consumer rule 'collect', got: {stderr}"
    );
    assert!(
        !dir.path().join("results/merged/1.txt").exists(),
        "no consumer output may exist when the producer failed"
    );
}

#[test]
fn cli_output_pattern_discovery_scan_failure_cancels_inflight_sibling() {
    // A discovery-scan failure is a rule failure (issue #1588 defect 4):
    // with two colliding discovered values the deferred consumer cannot be
    // instantiated, so the producer must fail as a required rule — the
    // in-flight sibling is cancelled and the uninstantiated consumer is
    // attributed in the "Failed rules:" summary, matching the cluster path.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("discovery_fail.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "discovery_fail"
version = "1.0.0"

[[rules]]
name = "split"
output_pattern = "results/chunks/{i}.txt"
shell = "mkdir -p results/chunks && echo a > results/chunks/a-1.txt && echo b > results/chunks/a_1.txt"

[[rules]]
name = "collect"
input = ["results/chunks/{i}.txt"]
output = ["results/merged/{i}.txt"]
shell = "cat {input} > {output}"

[[rules]]
name = "sibling"
output = ["sibling.txt"]
shell = "sleep 3 && echo done > sibling.txt"
"#,
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "2"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "discovery-scan failure must fail the run"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Failed rules:"),
        "failure summary must be printed, got:\n{stderr}"
    );
    let summary = stderr
        .split("Failed rules:")
        .nth(1)
        .expect("summary section present");
    assert!(
        summary.contains("split"),
        "summary must name the failed producer, got:\n{stderr}"
    );
    assert!(
        summary.contains("collect")
            && summary.contains("not instantiated")
            && summary.contains("output_pattern producer 'split' failed"),
        "summary must attribute the uninstantiated consumer, got:\n{stderr}"
    );
    assert!(
        !dir.path().join("sibling.txt").exists(),
        "without --keep-going the in-flight sibling must be cancelled"
    );
}

#[test]
fn cli_output_pattern_discovery_scan_failure_keep_going_lets_sibling_finish() {
    // Under --keep-going the discovery failure stays a failure but in-flight
    // siblings and independent rules continue (cluster path contract).
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("discovery_fail_k.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "discovery_fail_k"
version = "1.0.0"

[[rules]]
name = "split"
output_pattern = "results/chunks/{i}.txt"
shell = "mkdir -p results/chunks && echo a > results/chunks/a-1.txt && echo b > results/chunks/a_1.txt"

[[rules]]
name = "collect"
input = ["results/chunks/{i}.txt"]
output = ["results/merged/{i}.txt"]
shell = "cat {input} > {output}"

[[rules]]
name = "sibling"
output = ["sibling.txt"]
shell = "sleep 1 && echo done > sibling.txt"
"#,
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "2", "--keep-going"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "a required rule failure must still exit non-zero under --keep-going"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("collect") && stderr.contains("not instantiated"),
        "keep-going failure must still attribute the uninstantiated consumer, got:\n{stderr}"
    );
    assert!(
        dir.path().join("sibling.txt").exists(),
        "under --keep-going the in-flight sibling must finish, stderr:\n{stderr}"
    );
}

// ─── Resume config-drift warning (issue #243) ───────────────────────────────

/// The checkpoint records the original run's EFFECTIVE config (workflow
/// defaults + CLI overrides). Re-running the workflow without re-passing
/// the overrides re-judges plan-time gates on defaults — the instance set
/// can drift from the recorded run. The run must warn loudly, naming the
/// drifted keys and their old → new values.
#[test]
fn cli_resume_without_overrides_warns_config_drift() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("drift.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "drift"
version = "1.0.0"

[config]
threshold = "low"

[[rules]]
name = "step"
output = ["out.txt"]
shell = "echo {config.threshold} > {output}"
"#,
    )
    .unwrap();

    // Original run carries an override: snapshot records threshold=high.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--arg", "threshold=high"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Re-run with the DEFAULT (no override) — the effective config drifts
    // from the snapshot. The run must warn, naming the key and values.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Config drift"),
        "re-run without the original override must warn, got:\n{stderr}"
    );
    assert!(
        stderr.contains("threshold") && stderr.contains("high") && stderr.contains("low"),
        "warning must name the drifted key and both values, got:\n{stderr}"
    );

    // Re-running WITH the original override right after the recorded run:
    // snapshot still holds threshold=high → no drift, no warning.
    let dir2 = tempfile::tempdir().unwrap();
    let wf2 = dir2.path().join("drift2.oxoflow");
    fs::write(&wf2, fs::read_to_string(&wf).unwrap()).unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf2.to_str().unwrap(), "--arg", "threshold=high"])
        .current_dir(dir2.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = oxo_flow_cmd()
        .args(["run", wf2.to_str().unwrap(), "--arg", "threshold=high"])
        .current_dir(dir2.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("Config drift"),
        "matching override must not warn, got:\n{stderr}"
    );
}

/// input_groups glob semantics (issue #246): a bare `*` in the pattern is
/// a segment-local glob — `raw/{sample}_*_R1.txt` groups EVERY lane file
/// of a sample without enumerating lane names (the CAT_FASTQ shape). The
/// producer simulates runtime-discovered lanes (not in any [[values]]).
#[test]
fn cli_input_groups_glob_star_groups_per_sample_files() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("catfastq.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "catfastq"
version = "1.0.0"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2"]

[[rules]]
name = "lanemerge"
input_groups = [
    { pattern = "raw/{sample}_*_R1.txt", group_by = "sample" }
]
output = ["merged/{sample}_R1.txt"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();

    // Pre-existing per-sample lane files with UNEVEN lane counts and lane
    // names no [[values]] table declares — only the glob can express
    // "every file of this sample".
    for (sample, lanes) in [("S1", vec!["L001", "L002", "L003"]), ("S2", vec!["L001"])] {
        for lane in lanes {
            let p = dir.path().join(format!("raw/{sample}_{lane}_R1.txt"));
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, format!("{sample}-{lane}\n")).unwrap();
        }
    }

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // S1 merged all three lanes (sorted), S2 its single lane.
    let s1 = fs::read_to_string(dir.path().join("merged/S1_R1.txt")).unwrap();
    assert_eq!(s1, "S1-L001\nS1-L002\nS1-L003\n");
    let s2 = fs::read_to_string(dir.path().join("merged/S2_R1.txt")).unwrap();
    assert_eq!(s2, "S2-L001\n");
}

// ─── Targeted run closes over the instantiated DAG (issue #247) ─────────────

/// `--target` on a workflow with mutually-exclusive `when` variants must
/// close over the INSTANTIATED DAG: the when-false variant is pruned with
/// its upstream, a when-false target is reported and excluded, and the
/// surviving variant runs.
#[test]
fn cli_target_prunes_when_gated_variants() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("t.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "t"
version = "1.0.0"

[config]
aligner = "hisat2"

[[rules]]
name = "index"
input = ["ref.fa"]
output = ["ref.idx"]
shell = "echo idx > {output}"

[[rules]]
name = "trim_hisat2"
input = ["ref.idx"]
output = ["trim_hisat2.fq"]
when = "config.aligner == 'hisat2'"
shell = "cat {input} > {output}"

[[rules]]
name = "trim_star"
input = ["ref.idx"]
output = ["trim_star.fq"]
when = "config.aligner == 'star'"
shell = "cat {input} > {output}"

[[rules]]
name = "map"
input = ["trim_hisat2.fq"]
output = ["map.bam"]
shell = "cat {input} > {output}"
"#,
    )
    .unwrap();
    fs::write(dir.path().join("ref.fa"), b"ref").unwrap();

    // Target `map` with aligner=hisat2: closure pulls trim_hisat2 (when-
    // true) + its producer index. The when-false trim_star variant must
    // not appear even though the prefix names overlap.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--target", "map"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "targeted run must succeed: {stderr}");
    assert!(dir.path().join("map.bam").exists(), "{stderr}");
    assert!(dir.path().join("trim_hisat2.fq").exists(), "{stderr}");
    assert!(dir.path().join("ref.idx").exists(), "{stderr}");
    assert!(
        !dir.path().join("trim_star.fq").exists(),
        "when-false variant must not run"
    );

    // Targeting the when-false variant directly: reported, excluded, and
    // the run aborts with nothing to run.
    let dir2 = tempfile::tempdir().unwrap();
    let wf2 = dir2.path().join("t.oxoflow");
    fs::write(&wf2, fs::read_to_string(&wf).unwrap()).unwrap();
    fs::write(dir2.path().join("ref.fa"), b"ref").unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf2.to_str().unwrap(), "--target", "trim_star"])
        .current_dir(dir2.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "all-when-false targets must fail the run, got: {stderr}"
    );
    assert!(
        stderr.contains("when-gated false"),
        "must report the skipped target, got: {stderr}"
    );
}

// ─── Workflow webhook notifications (issue #227 item 1) ─────────────────────

/// A `[webhook]` endpoint receives workflow events — and an unreachable
/// endpoint must never fail the run (best-effort by design).
#[test]
fn cli_webhook_is_best_effort_on_run_paths() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("hook.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "hook"
version = "1.0.0"

[webhook]
url = "http://127.0.0.1:9/no-such-endpoint"
timeout_secs = 1
max_retries = 0

[[rules]]
name = "gen"
output = ["out.txt"]
shell = "echo hi > {output}"
"#,
    )
    .unwrap();

    // Success path: the run completes even though every webhook call dies.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "an unreachable webhook must never fail the run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("out.txt").exists());

    // Failure path: same contract.
    let wf2 = dir.path().join("fail.oxoflow");
    fs::write(
        &wf2,
        r#"[workflow]
name = "hook2"
version = "1.0.0"

[webhook]
url = "http://127.0.0.1:9/no-such-endpoint"
timeout_secs = 1
max_retries = 0

[[rules]]
name = "boom"
output = ["never.txt"]
shell = "exit 3"
"#,
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf2.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "the failing rule must still fail the run"
    );
}

/// Rule-level webhook events: a `[webhook]` endpoint subscribed to
/// `rule_completed`/`rule_failed` receives one payload per rule terminal
/// state — with the rule name, exit code, and error text — and the default
/// subscription (`workflow_completed` only) stays silent on rule events.
#[test]
fn cli_webhook_rule_events_reach_subscribed_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    // Minimal HTTP receiver: one request per connection, record the JSON
    // body, answer 200 with `Connection: close` so the CLI's client
    // reconnects for the next event. The thread dies with the test process.
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break None,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(pos);
                }
            };
            let Some(header_end) = header_end else {
                continue;
            };
            let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
            let content_length: usize = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let body_start = header_end + 4;
            while buf.len() < body_start + content_length {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            let body = buf.get(body_start..).unwrap_or(&[]);
            if tx.send(String::from_utf8_lossy(body).to_string()).is_err() {
                break;
            }
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });

    // good produces boom's input, so the order is deterministic:
    // rule_completed lands before rule_failed.
    let wf = dir.path().join("hook-rules.oxoflow");
    fs::write(
        &wf,
        format!(
            r#"[workflow]
name = "hook-rules"
version = "1.0.0"

[webhook]
url = "http://127.0.0.1:{port}/hook"
events = ["rule_completed", "rule_failed"]
timeout_secs = 5
max_retries = 0

[[rules]]
name = "good"
output = ["good.txt"]
shell = "echo ok > {{output}}"

[[rules]]
name = "boom"
input = ["good.txt"]
output = ["never.txt"]
shell = "echo kaboom >&2; exit 7"
"#
        ),
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "the failing rule must still fail the run: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let payload = |name: &str| -> serde_json::Value {
        let raw = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("no webhook payload arrived for '{name}'"));
        serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("payload for '{name}' is not JSON ({e}): {raw}"))
    };

    let completed = payload("rule_completed");
    assert_eq!(completed["event"], "rule_completed");
    assert_eq!(completed["workflow_name"], "hook-rules");
    assert_eq!(completed["data"]["rule"], "good");

    let failed = payload("rule_failed");
    assert_eq!(failed["event"], "rule_failed");
    assert_eq!(failed["data"]["rule"], "boom");
    assert_eq!(failed["data"]["exit_code"], 7);
    let error = failed["data"]["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("kaboom"),
        "error must carry the rule failure, got: {error}"
    );

    // Exactly the two subscribed events: the workflow-level events are not
    // in this run's subscription and must not be sent either.
    assert!(
        rx.try_recv().is_err(),
        "unsubscribed events must not be sent"
    );

    // Default subscription (`workflow_completed` only): a failing rule must
    // produce no payload at all — rule events are strictly opt-in.
    let wf2 = dir.path().join("hook-default.oxoflow");
    fs::write(
        &wf2,
        format!(
            r#"[workflow]
name = "hook-default"
version = "1.0.0"

[webhook]
url = "http://127.0.0.1:{port}/hook"
timeout_secs = 5
max_retries = 0

[[rules]]
name = "boom2"
output = ["never2.txt"]
shell = "exit 3"
"#
        ),
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", wf2.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        rx.try_recv().is_err(),
        "the default subscription must stay silent on rule events"
    );
}

#[test]
fn validate_rejects_sample_pattern_with_extra_wildcards() {
    // `{read}` used to be discovered as part of the sample name, so
    // `{sample}_R{read}.fq.gz` produced two "S1" samples and an opaque
    // "duplicate rule name" error. It must now fail with a clear message.
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("raw");
    fs::create_dir_all(&raw).unwrap();
    fs::write(raw.join("S1_R1.fastq.gz"), "x").unwrap();
    fs::write(raw.join("S1_R2.fastq.gz"), "x").unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        r#"
[workflow]
name = "sp"
sample_pattern = "raw/{sample}_R{read}.fastq.gz"

[[rules]]
name = "qc"
input = ["raw/{sample}_R{read}.fastq.gz"]
output = ["out/{sample}.txt"]
shell = "echo {sample} > out/{sample}.txt"
"#,
    )
    .unwrap();

    let assert = oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap()])
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr);
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(
        stderr.contains("only {sample}") || stdout.contains("only {sample}"),
        "error must name the supported wildcard; stderr={stderr} stdout={stdout}"
    );
}

// ---------------------------------------------------------------------------
// Audit remediation (confirmed CLI defects)
// ---------------------------------------------------------------------------

#[test]
fn run_json_emits_a_failed_document_on_early_aborts() {
    // `run --json` promises a document on every exit path, but a missing or
    // unparsable workflow exited 1 with zero bytes on stdout.
    let dir = tempfile::tempdir().unwrap();

    let missing = dir.path().join("nope.oxoflow");
    let assert = oxo_flow_cmd()
        .args(["run", "--json", missing.to_str().unwrap()])
        .assert()
        .failure();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
    let doc: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout must be one JSON document ({e}): {stdout:?}"));
    assert_eq!(doc["command"], "run");
    assert_eq!(doc["status"], "failed");

    let malformed = dir.path().join("bad.oxoflow");
    fs::write(&malformed, "[workflow]\nname = \"x\"\n[[rules]\n").unwrap();
    let assert = oxo_flow_cmd()
        .args(["run", "--json", malformed.to_str().unwrap()])
        .assert()
        .failure();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
    let doc: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout must be one JSON document ({e}): {stdout:?}"));
    assert_eq!(doc["status"], "failed");
}

#[test]
fn run_invalid_timeout_is_a_hard_error() {
    // A typo'd --timeout used to warn and disable the timeout entirely.
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"echo x > o.txt\"\n",
    );
    let assert = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--timeout", "half-an-hour"])
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(stderr.contains("invalid --timeout"), "{stderr}");
    assert!(stderr.contains("half-an-hour"), "{stderr}");
}

#[test]
fn run_unknown_override_key_warns_with_the_closest_key() {
    // A typo'd override key used to be accepted in total silence.
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        r#"
[config]
sample_name = { default = "S1", help = "sample" }

[[rules]]
name = "r"
output = ["o.txt"]
shell = "echo x > o.txt"
"#,
    );
    let assert = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "samplename=world"])
        .current_dir(dir.path())
        .assert()
        .success();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(stderr.contains("samplename"), "{stderr}");
    assert!(stderr.contains("did you mean 'sample_name'"), "{stderr}");
}

#[test]
fn dry_run_space_form_override_never_swallows_a_command_flag() {
    // `dry-run wf --mode --json` consumed `--json` as the value of the
    // declared key `mode` and ran with no JSON output at all.
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        r#"
[config]
mode = { default = "a", help = "analysis mode" }

[[rules]]
name = "r"
output = ["o.txt"]
shell = "echo x > o.txt"
"#,
    );
    let assert = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap(), "--mode", "--json"])
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(stderr.contains("--mode"), "{stderr}");
    assert!(stderr.contains("--json"), "{stderr}");
}

#[test]
fn batch_jobs_zero_does_not_hang() {
    // `-j 0` built a zero-permit semaphore and hung forever.
    let dir = tempfile::tempdir().unwrap();
    oxo_flow_cmd()
        .args([
            "batch",
            "echo {item}",
            "a",
            "b",
            "-j",
            "0",
            "-d",
            dir.path().to_str().unwrap(),
        ])
        .timeout(std::time::Duration::from_secs(120))
        .assert()
        .success();
}

#[test]
fn batch_rejects_the_removed_checksum_flag() {
    // --checksum was documented but only logged; it is gone (audit finding).
    oxo_flow_cmd()
        .args(["batch", "echo {item}", "a", "--checksum"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--checksum"));
}

#[test]
fn touch_unknown_rule_exits_non_zero() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"r1\"\noutput = [\"o.txt\"]\nshell = \"echo x > o.txt\"\n",
    );
    let assert = oxo_flow_cmd()
        .args(["touch", wf.to_str().unwrap(), "--rule", "typo"])
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(stderr.contains("typo"), "{stderr}");
    assert!(stderr.contains("not found"), "{stderr}");
}

#[test]
fn env_create_backend_flag_is_honoured() {
    // --backend was shadowed by the extension match, so it was ignored and
    // the create always ran conda.
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("env.yaml"); // never created: fail fast in pixi
    let assert = oxo_flow_cmd()
        .args(["env", "create", spec.to_str().unwrap(), "--backend", "pixi"])
        .assert();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(stderr.contains("Creating pixi environment"), "{stderr}");
    assert!(stderr.contains("--backend pixi overrides"), "{stderr}");
}

#[test]
fn run_background_rejects_json() {
    // The foreground launcher runs no workflow, so there is no summary to
    // emit: the combination used to exit 0 with zero bytes on stdout.
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"echo x > o.txt\"\n",
    );
    let assert = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--background", "--json"])
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(stderr.contains("--json"), "{stderr}");
    assert!(stderr.contains("--background"), "{stderr}");
}

#[test]
fn resume_background_rejects_json() {
    // Issue #1746: the same foreground guard covers resume — it used to
    // detach and exit 0 with zero bytes on stdout.
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("checkpoint.json");
    fs::write(&checkpoint, r#"{"completed_rules":[]}"#).unwrap();
    let assert = oxo_flow_cmd()
        .args([
            "resume",
            checkpoint.to_str().unwrap(),
            "--background",
            "--json",
        ])
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(stderr.contains("resume --background"), "{stderr}");
    assert!(stderr.contains("--json"), "{stderr}");
    assert!(
        assert.get_output().stdout.is_empty(),
        "a rejected invocation must not emit a document"
    );
}

#[test]
fn background_run_removes_its_pid_file() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"sleep 1 && echo x > o.txt\"\n",
    );
    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--background"])
        .current_dir(dir.path())
        .assert()
        .success();

    let pid_file = dir.path().join(".oxo-flow/background.pid");
    assert!(pid_file.exists(), "the launcher must write the pid file");

    // The detached child removes the pid file when it finishes.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while pid_file.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(!pid_file.exists(), "the pid file must not outlive the run");
    assert!(
        dir.path().join("o.txt").exists(),
        "the background run must have executed the workflow"
    );
}

#[test]
fn test_json_emits_exactly_one_document() {
    // `test --json` used to print 3-4 concatenated JSON documents.
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"echo x > o.txt\"\n",
    );
    let assert = oxo_flow_cmd()
        .args(["test", wf.to_str().unwrap(), "--json"])
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
    let doc: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout must be one JSON document ({e}): {stdout:?}"));
    assert_eq!(doc["command"], "test");
    assert_eq!(doc["status"], "passed");
    let steps = doc["steps"].as_array().expect("steps array");
    assert!(steps.len() >= 3, "every step is reported: {steps:?}");
}

#[test]
fn graph_output_dash_writes_to_stdout() {
    // `graph -o -` used to create a file literally named `-`.
    oxo_flow_cmd()
        .args([
            "graph",
            "examples/gallery/13_simple_variant_calling.oxoflow",
            "-f",
            "dot",
            "-o",
            "-",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("digraph"));
    assert!(
        !std::path::Path::new("-").exists(),
        "`-o -` must not create a file named `-`"
    );
}

#[test]
fn resume_reports_the_real_remaining_count() {
    // The "remaining" column was `failed` (the arithmetic cancelled out).
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        r#"
[[rules]]
name = "a"
output = ["a.txt"]
shell = "echo a > a.txt"

[[rules]]
name = "b"
output = ["b.txt"]
shell = "echo b > b.txt"

[[rules]]
name = "c"
output = ["c.txt"]
shell = "echo c > c.txt"
"#,
    );
    let checkpoint = dir.path().join("checkpoint.json");
    fs::write(
        &checkpoint,
        format!(
            r#"{{"completed_rules": ["a"], "failed_rules": ["b"], "benchmarks": {{}}, "workflow_path": "{}"}}"#,
            wf.display()
        ),
    )
    .unwrap();
    let assert = oxo_flow_cmd()
        .args(["resume", checkpoint.to_str().unwrap()])
        .current_dir(dir.path())
        .assert();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains("1 completed, 1 failed, 2 remaining"),
        "{stderr}"
    );
}

#[test]
fn no_color_suppresses_tracing_ansi_escapes() {
    // The tracing layer keyed its ANSI flag off the background-redirect
    // variable only, so --no-color still painted escapes into stderr.
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"echo x > o.txt\"\n",
    );
    let assert = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-v", "--no-color"])
        .current_dir(dir.path())
        .assert()
        .success();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        !stderr.contains('\u{1b}'),
        "ANSI escapes leaked into stderr under --no-color: {stderr:?}"
    );
}

#[test]
fn json_flag_fails_fast_on_unsupported_commands() {
    // The global --json was silently ignored by most subcommands: they
    // exited 0 with human text (or nothing) on stdout.
    let args = vec!["touch", "wf.oxoflow", "--json"];
    let assert = oxo_flow_cmd().args(&args).assert().failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains("does not support --json"),
        "args={args:?} stderr={stderr}"
    );
    // `report` points at its own format flag instead.
    let assert = oxo_flow_cmd()
        .args(["report", "wf.oxoflow", "--json"])
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(stderr.contains("-f json"), "{stderr}");
}

#[test]
fn report_auto_discovery_uses_the_format_extension() {
    // `report -f json` with an auto-discovered workflow wrote a JSON document
    // into a file named `report-<stamp>.html`.
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"echo x > o.txt\"\n",
    );
    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .success();

    oxo_flow_cmd()
        .args(["report", "-f", "json"])
        .current_dir(dir.path())
        .assert()
        .success();

    let reports = dir.path().join(".oxo-flow/reports");
    let names: Vec<String> = fs::read_dir(&reports)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        names
            .iter()
            .any(|n| n.starts_with("report-") && n.ends_with(".json")),
        "the report must carry the format's extension: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.ends_with(".html")),
        "no .html filename for a json report: {names:?}"
    );
}

#[test]
fn graph_file_output_is_plain_text() {
    // `to_ascii` hardcoded ANSI escapes, so `-o FILE` and pipes carried raw
    // escape bytes. File output must stay plain even when stdout is a TTY.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("g.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"g\"\n\n[[rules]]\nname = \"a\"\noutput = [\"o.txt\"]\nshell = \"echo x > o.txt\"\n",
    )
    .unwrap();
    let out = dir.path().join("g.txt");
    oxo_flow_cmd()
        .args([
            "graph",
            "-f",
            "ascii",
            wf.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
        ])
        .assert()
        .success();
    let text = fs::read_to_string(&out).unwrap();
    assert!(
        !text.contains('\u{1b}'),
        "graph file output must not contain ANSI escapes: {text:?}"
    );
    assert!(text.contains("Workflow DAG"), "got: {text}");
}

/// Shared fixture for the #837 source-linking tests: a workflow repo with a
/// declared source input and an interpreter script, to be run against a
/// SEPARATE workdir (the two-directory mode).
fn write_source_link_repo(dir: &std::path::Path) -> (PathBuf, std::path::PathBuf) {
    let repo = dir.join("repo");
    fs::create_dir_all(repo.join("scripts")).unwrap();
    fs::create_dir_all(repo.join("config")).unwrap();
    fs::write(repo.join("config/pairs.tsv"), "tumor\tnormal\n").unwrap();
    // The script reads its input relative to CWD (= the run workdir), so a
    // successful run proves the read resolved through the linked path.
    fs::write(
        repo.join("scripts/annotate.py"),
        "rows = open('config/pairs.tsv').read().splitlines()\n\
         open('annotated.tsv', 'w').write(f'pairs={len(rows)}\\n')\n",
    )
    .unwrap();
    let wf = repo.join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"link837\"\nversion = \"0.1\"\n\n\
         [[rules]]\nname = \"annotate\"\ninput = [\"config/pairs.tsv\"]\n\
         output = [\"annotated.tsv\"]\nshell = \"python3 scripts/annotate.py\"\n",
    )
    .unwrap();
    let workdir = dir.join("work");
    fs::create_dir(&workdir).unwrap();
    (wf, workdir)
}

/// Issue #837: in the two-directory mode a FRESH workdir must get the repo
/// files rules reference materialized as symlinks — the run succeeds with
/// zero hand-synced copies (before the fix the missing-source gate failed
/// here), the repo stays the single source of truth, and nothing in the
/// repo is touched.
#[test]
fn cli_run_links_repo_sources_into_fresh_workdir_as_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let (wf, workdir) = write_source_link_repo(dir.path());
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-d", workdir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(run.status.success());
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("workdir source linking: created 2 symlink"),
        "linking narration missing: {stderr}"
    );
    for linked in ["config/pairs.tsv", "scripts/annotate.py"] {
        let meta = fs::symlink_metadata(workdir.join(linked))
            .unwrap_or_else(|e| panic!("{linked} not materialized: {e}"));
        assert!(
            meta.file_type().is_symlink(),
            "{linked} must be a symlink, not a copy"
        );
    }
    assert_eq!(
        fs::read_to_string(workdir.join("annotated.tsv")).unwrap(),
        "pairs=1\n",
        "rule output wrong — the read did not resolve through the link"
    );
    // The repo keeps exactly one copy of each source file, unconverted.
    for kept in ["config/pairs.tsv", "scripts/annotate.py"] {
        let meta = fs::symlink_metadata(wf.parent().unwrap().join(kept)).unwrap();
        assert!(
            meta.file_type().is_file(),
            "repo file {kept} must stay a regular file"
        );
    }
}

/// Issue #837: a pre-existing byte-identical workdir copy is a redundant
/// duplicate — the linking pass REPLACES it with a symlink to the repo file
/// and says so, instead of leaving silent drift-prone copies around.
#[test]
fn cli_run_converts_identical_workdir_copies_to_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let (wf, workdir) = write_source_link_repo(dir.path());
    // Hand-synced copy, byte-identical to the repo file.
    fs::create_dir_all(workdir.join("config")).unwrap();
    fs::write(workdir.join("config/pairs.tsv"), "tumor\tnormal\n").unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-d", workdir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(run.status.success());
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("replaced 1 byte-identical workdir duplicate"),
        "conversion narration missing: {stderr}"
    );
    assert!(
        stderr.contains("created 1 symlink"),
        "script must still be linked: {stderr}"
    );
    assert!(
        fs::symlink_metadata(workdir.join("config/pairs.tsv"))
            .unwrap()
            .file_type()
            .is_symlink(),
        "identical copy must become a symlink"
    );
    assert_eq!(
        fs::read_to_string(workdir.join("annotated.tsv")).unwrap(),
        "pairs=1\n"
    );
}

/// #973 F6: `validate` — the first gate in the documented
/// validate → dry-run → run path — waved a workflow through with exit 0
/// even when `lint` flagged W024 (wildcard with no declared source stays
/// literal at run time). A user who stopped at a green validate never
/// learned the workflow could not run. `validate` must now surface W024
/// as a warning (exit 0 preserved; only errors fail), scoped to W024 —
/// the full best-practice sweep remains `lint`'s job.
#[test]
fn validate_surfaces_unbound_wildcard_warning_but_stays_green() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w024.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"w024\"\n\n[[rules]]\nname = \"step1\"\ninput = []\noutput = [\"out/{sample}.txt\"]\nshell = \"echo {sample} > out/{sample}.txt\"\n",
    )
    .unwrap();

    // Human output: the warning block appears after the ✓ line.
    let out = oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "W024 is a warning, not an error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains('✓'), "summary line still green: {stderr}");
    assert!(
        stderr.contains("W024"),
        "W024 must surface in validate output: {stderr}"
    );
    assert!(
        stderr.contains("no declared source"),
        "W024 message text must be present: {stderr}"
    );

    // JSON output carries the same warning in the `warnings` array.
    let out = oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    assert_eq!(parsed["valid"], true, "warnings keep validate green");
    let warnings = parsed["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w["code"] == "W024" && w["rule"] == "step1"),
        "warnings array must contain the W024 diagnostic: {warnings:?}"
    );

    // Scoping: a rule with a declared wildcard source must validate with
    // an EMPTY warnings array — validate does not re-print lint's
    // style/best-practice sweep (W001/W006/…).
    let clean = dir.path().join("clean.oxoflow");
    fs::write(
        &clean,
        "[workflow]\nname = \"clean\"\n\n[[sample_groups]]\nname = \"all\"\nsamples = [\"a\"]\n\n[[rules]]\nname = \"step1\"\ninput = []\noutput = [\"out/{sample}.txt\"]\nshell = \"echo x > out/{sample}.txt\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["validate", clean.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let parsed: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    assert!(
        parsed["warnings"].as_array().unwrap().is_empty(),
        "declared-source workflow must have no validate warnings: {parsed}"
    );
}

/// #973 F6 (dedupe): one rule whose template mentions the same unbound
/// placeholder in both the output pattern and the command used to emit the
/// run-time WARN once per render site (twice for a single-sample run, once
/// per fan-out instance otherwise). The residual token is a property of the
/// rule template, so the warn is deduped per (rule, placeholder).
#[test]
fn run_unbound_placeholder_warn_emits_once_per_rule() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("dedupe.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"dedupe\"\n\n[[rules]]\nname = \"step1\"\ninput = []\noutput = [\"out/done.txt\"]\nshell = \"mkdir -p out && echo {sample} > out/done.txt\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .env("OXO_FLOW_STRICT_PLACEHOLDERS", "0")
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run itself must succeed under the escape hatch: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let count = stderr.matches("unresolved placeholder remained").count();
    assert_eq!(
        count, 1,
        "one (rule, placeholder) pair must warn exactly once, got {count}: {stderr}"
    );
}

/// Issue #1463 F1: an undeclared `{log}` passed validate/dry-run/lint with
/// exit 0 while `run` hard-failed, and the dry-run WARN claimed the rule
/// "will execute with a literal brace token". Now the static gates report
/// E024 (validate/lint as errors, run/dry-run as a plan-time gate) with a
/// hint naming the real fix, and the documented escape hatch still executes.
#[test]
fn static_gates_reject_undeclared_reserved_placeholders() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("unbound_log.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"unbound-log\"\n\n[[rules]]\nname = \"probe\"\n\
         output = [\"probe.txt\"]\nshell = \"echo hi > probe.txt; echo running 2> {log}\"\n",
    )
    .unwrap();

    // validate: E024 error with the real declaration named.
    let out = oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success(), "E024 must fail validate");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E024"), "{stderr}");
    assert!(stderr.contains("{log}"), "{stderr}");
    assert!(
        stderr.contains("`log =") && !stderr.contains("sample_pattern"),
        "the hint must name the log declaration, not the fan-out sources: {stderr}"
    );

    // lint: the same error, with the stable summary contract.
    let out = oxo_flow_cmd()
        .args(["lint", wf.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success(), "E024 must fail lint");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E024"), "{stderr}");
    assert!(stderr.contains("Summary: 1 error"), "{stderr}");

    // dry-run: plan-time gate, before any rule is scheduled.
    let out = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "dry-run must fail E024");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("engine-reserved placeholders with no binding"),
        "{stderr}"
    );
    assert!(!stderr.contains("rule_started"), "{stderr}");

    // run: same plan-time gate, before the shell spawns.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "run must fail E024");
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("engine-reserved placeholders with no binding")
    );

    // The migration escape hatch still wins: the run executes with the
    // literal token (the historical warn-only behavior).
    let out = oxo_flow_cmd()
        .env("OXO_FLOW_STRICT_PLACEHOLDERS", "0")
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "the documented escape hatch must restore warn-and-execute: {stderr}"
    );
    assert!(
        stderr.contains("engine-reserved")
            && stderr.contains("log = \"logs/<rule>.log\"")
            && stderr.contains("with the gate disabled"),
        "the warning must state the conditional consequence and name the real fix: {stderr}"
    );
}

/// Issue #1463 F4: W024's consequence wording follows the surface — an
/// unbound output wildcard is a pre-spawn hard failure (not a literal
/// filename written with exit 0) — and a wildcard name matching a
/// `[config]` key gets the missing-`config.` hint.
#[test]
fn w024_output_surface_and_config_typo_hint() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("config_typo.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"config-typo\"\n\n[config]\noutdir = \"out\"\n\n\
         [[rules]]\nname = \"probe\"\noutput = [\"{outdir}/probe.txt\"]\n\
         shell = \"mkdir -p out && echo hi > {outdir}/probe.txt\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "W024 stays a warning");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("appears in an output path") && stderr.contains("rejects before spawning"),
        "output-surface consequence must be truthful: {stderr}"
    );
    assert!(
        stderr.contains("did you mean `{config.outdir}`"),
        "the config-key typo hint must fire: {stderr}"
    );

    // The run really does hard-fail on the output pattern (the fact the
    // old wording contradicted).
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("output pattern '{outdir}/probe.txt' contains unbound wildcard"),
    );
}

/// Issue #1463 F1 (secondary): an out-of-range `{input[N]}`/
/// `{output[N]}` is statically decidable — W034 already detects it, and
/// validate now surfaces that warning instead of staying silent while
/// `run` hard-fails at the execution-time placeholder gate.
#[test]
fn validate_surfaces_out_of_range_io_placeholder_warning() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("io_range.oxoflow");
    fs::write(dir.path().join("in.txt"), "data\n").unwrap();
    fs::write(
        &wf,
        "[workflow]\nname = \"io-range\"\n\n[[rules]]\nname = \"probe\"\n\
         input = [\"in.txt\"]\noutput = [\"probe.txt\"]\n\
         shell = \"cat {input[9]} > probe.txt\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "W034 is a warning, not an error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("W034") && stderr.contains("out of range"),
        "validate must surface the statically decidable IO range bug: {stderr}"
    );
}

/// Issue #1463 review F1/F2/F3: the static E024 scan must match the
/// execution gate's actual scope. A reserved token confined to an input
/// (never interpolated by the command) must NOT fail validate/run; a
/// transform map shell (which becomes the executing instance shell) MUST be
/// flagged by validate/dry-run; and `{log[1]}` must be rejected even with
/// `log =` declared, with a fix that does not say "declare log".
#[test]
fn e024_scope_matches_the_runtime_gate() {
    let dir = tempfile::tempdir().unwrap();

    // Input-only token: both gates stay green (the reviewer's F1 repro).
    let input_only = dir.path().join("input_only.oxoflow");
    fs::write(
        &input_only,
        "[workflow]\nname = \"input-only\"\n\n[[rules]]\nname = \"probe\"\n\
         input = [\"{log}.txt\"]\noutput = [\"probe.txt\"]\nshell = \"echo hi > probe.txt\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["validate", input_only.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "an input-only reserved token is not a runtime failure: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!String::from_utf8_lossy(&out.stderr).contains("E024"));
    let out = oxo_flow_cmd()
        .args(["run", input_only.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run agrees with validate (exit 0): {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // The same token is a REAL failure once the command interpolates the
    // input (delta review item 1): validate/lint/dry-run must fail E024,
    // not stay green while run fails.
    let input_interpolated = dir.path().join("input_interpolated.oxoflow");
    fs::write(
        &input_interpolated,
        "[workflow]\nname = \"input-interpolated\"\n\n[[rules]]\nname = \"probe\"\n\
         input = [\"{log}.txt\"]\noutput = [\"probe.txt\"]\nshell = \"cat {input} > probe.txt\"\n",
    )
    .unwrap();
    for command in ["validate", "lint"] {
        let out = oxo_flow_cmd()
            .args([command, input_interpolated.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{command} must fail an interpolated input {{log}}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("E024") && stderr.contains("input path"),
            "{command}: {stderr}"
        );
    }
    let out = oxo_flow_cmd()
        .args(["dry-run", input_interpolated.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "dry-run must fail the same interpolated input"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("engine-reserved placeholders with no binding")
    );
    let out = oxo_flow_cmd()
        .args(["run", input_interpolated.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "run fails the same workflow at the plan gate"
    );

    // A fan-out wildcard named `log` binds the token during expansion
    // (delta review item 2): validate and run both succeed.
    let scatter_log = dir.path().join("scatter_log.oxoflow");
    fs::write(
        &scatter_log,
        "[workflow]\nname = \"scatter-log\"\n\n[[rules]]\nname = \"probe\"\n\
         output = [\"out_{log}.txt\"]\nshell = \"echo {log} > {output}\"\n\
         scatter = { variable = \"log\", values = [\"a\", \"b\"] }\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["validate", scatter_log.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "a scatter variable named log binds the token: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = oxo_flow_cmd()
        .args(["run", scatter_log.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run agrees (the scatter binds 'log'): {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // A transform rule's authored input is kept by every generated map
    // rule, so a map shell's `{input}` interpolates it (second delta
    // review item 1): validate/lint/dry-run must agree with run instead of
    // exempting the authored pattern.
    let transform_input = dir.path().join("transform_input.oxoflow");
    fs::write(
        &transform_input,
        "[workflow]\nname = \"transform-input\"\n\n[[rules]]\nname = \"merge\"\n\
         input = [\"{log}.txt\"]\noutput = [\"merged.txt\"]\n\
         transform = { split = { by = \"part\", values = [\"a\", \"b\"] }, \
         map = \"cat {input} > {output}\" }\n",
    )
    .unwrap();
    for command in ["validate", "lint"] {
        let out = oxo_flow_cmd()
            .args([command, transform_input.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{command} must fail a transform map's interpolated {{log}} input"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("E024") && stderr.contains("input path"),
            "{command}: {stderr}"
        );
    }
    for command in ["dry-run", "run"] {
        let out = oxo_flow_cmd()
            .args([command, transform_input.to_str().unwrap()])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{command} must agree with validate on the transform input"
        );
    }

    // Shadowed reserved names must survive expansion for the plan gate:
    // the generated scatter instances carry their binding in
    // `expansion_values`, so envvars/parameter uses are not false
    // positives (second delta review item 3).
    let scatter_surfaces = dir.path().join("scatter_surfaces.oxoflow");
    fs::write(
        &scatter_surfaces,
        "[workflow]\nname = \"scatter-surfaces\"\n\n[[rules]]\nname = \"env_rule\"\n\
         output = [\"env_{log}.txt\"]\nshell = \"echo $EXTRA > env_{log}.txt\"\n\
         envvars = { EXTRA = \"{log}\" }\n\
         scatter = { variable = \"log\", values = [\"a\", \"b\"] }\n\n\
         [[rules]]\nname = \"param_rule\"\noutput = [\"param_{log}.txt\"]\n\
         params = { label = \"{log}\" }\n\
         shell = \"echo {params.label} > param_{log}.txt\"\n\
         scatter = { variable = \"log\", values = [\"a\", \"b\"] }\n",
    )
    .unwrap();
    for command in ["validate", "lint", "dry-run"] {
        let out = oxo_flow_cmd()
            .args([command, scatter_surfaces.to_str().unwrap()])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{command} must accept a scatter-bound {{log}} on envvars/params: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = oxo_flow_cmd()
        .args(["run", scatter_surfaces.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run agrees (the scatter binds 'log' on envvars/params): {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // A `[[sample_groups]]` / `[[pairs]]` metadata column named `log` binds
    // at runtime too; expansion records the full combo in
    // `expansion_pairs`, which the shadow model must consult (final delta
    // review). Every command must give the same verdict.
    let check_all_commands = |wf: &std::path::Path, success: bool, label: &str| {
        for command in ["validate", "lint", "dry-run", "run"] {
            let mut cmd = oxo_flow_cmd();
            cmd.args([command, wf.to_str().unwrap()])
                .current_dir(dir.path());
            if command == "run" {
                cmd.args(["-j", "1"]);
            }
            let out = cmd.output().unwrap();
            assert_eq!(
                out.status.success(),
                success,
                "{label}: {command} verdict (expected success={success}): {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    };

    let group_metadata = dir.path().join("group_metadata.oxoflow");
    fs::write(
        &group_metadata,
        "[workflow]\nname = \"group-metadata\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\
         metadata = { log = \"sample-log\" }\n\n\
         [[rules]]\nname = \"env_rule\"\noutput = [\"genv_{sample}.txt\"]\n\
         shell = \"echo $EXTRA > genv_{sample}.txt\"\n\
         envvars = { EXTRA = \"{log}\" }\n\n\
         [[rules]]\nname = \"param_rule\"\noutput = [\"gparam_{sample}.txt\"]\n\
         params = { label = \"{log}\" }\n\
         shell = \"echo {params.label} > gparam_{sample}.txt\"\n",
    )
    .unwrap();
    check_all_commands(&group_metadata, true, "sample_groups metadata log");

    let pair_metadata = dir.path().join("pair_metadata.oxoflow");
    fs::write(
        &pair_metadata,
        "[workflow]\nname = \"pair-metadata\"\n\n\
         [[pairs]]\npair_id = \"P1\"\nexperiment = \"S1\"\ncontrol = \"S2\"\n\
         metadata = { log = \"pair-log\" }\n\n\
         [[rules]]\nname = \"env_rule\"\noutput = [\"penv_{pair_id}.txt\"]\n\
         shell = \"echo $EXTRA > penv_{pair_id}.txt\"\n\
         envvars = { EXTRA = \"{log}\" }\n\n\
         [[rules]]\nname = \"param_rule\"\noutput = [\"pparam_{pair_id}.txt\"]\n\
         params = { label = \"{log}\" }\n\
         shell = \"echo {params.label} > pparam_{pair_id}.txt\"\n",
    )
    .unwrap();
    check_all_commands(&pair_metadata, true, "pairs metadata log");

    // Metadata × scatter over a DIFFERENT variable: the pre-scatter
    // pair/group combo must survive the scatter rename, or both the plan
    // gate and the runtime substitution lose the metadata value (final
    // delta review). The produced files prove the RENDERED value, not
    // just the exit status.
    let group_scatter = dir.path().join("group_scatter.oxoflow");
    fs::write(
        &group_scatter,
        "[workflow]\nname = \"group-scatter\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\
         metadata = { log = \"sample-log\" }\n\n\
         [[rules]]\nname = \"env_rule\"\noutput = [\"scenv_{sample}_{chunk}.txt\"]\n\
         shell = \"echo $EXTRA > scenv_{sample}_{chunk}.txt\"\n\
         envvars = { EXTRA = \"{log}\" }\n\
         scatter = { variable = \"chunk\", values = [\"a\", \"b\"] }\n\n\
         [[rules]]\nname = \"param_rule\"\noutput = [\"scparam_{sample}_{chunk}.txt\"]\n\
         params = { label = \"{log}\" }\n\
         shell = \"echo {params.label} > scparam_{sample}_{chunk}.txt\"\n\
         scatter = { variable = \"chunk\", values = [\"a\", \"b\"] }\n",
    )
    .unwrap();
    check_all_commands(&group_scatter, true, "sample_groups metadata x scatter");
    for file in ["scenv_S1_a.txt", "scparam_S1_a.txt"] {
        let path = dir.path().join(file);
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("{} was not produced: {err}", path.display()));
        assert_eq!(
            content.trim(),
            "sample-log",
            "{file} must render the metadata value, got {content:?}"
        );
    }

    // Negative (over-approximation): a metadata column named like a
    // reserved token exists WORKFLOW-WIDE, but the rule never fans out
    // (no trigger text names it) — the token stays a true defect and all
    // four commands reject it.
    let metadata_no_fanout = dir.path().join("metadata_no_fanout.oxoflow");
    fs::write(
        &metadata_no_fanout,
        "[workflow]\nname = \"metadata-no-fanout\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\
         metadata = { log = \"sample-log\" }\n\n\
         [[rules]]\nname = \"plain\"\noutput = [\"plain.txt\"]\n\
         shell = \"echo $EXTRA > plain.txt\"\n\
         envvars = { EXTRA = \"{log}\" }\n",
    )
    .unwrap();
    check_all_commands(
        &metadata_no_fanout,
        false,
        "metadata column without fan-out",
    );

    // A token with NO binding source still fails all four commands.
    let no_source = dir.path().join("no_source_env.oxoflow");
    fs::write(
        &no_source,
        "[workflow]\nname = \"no-source-env\"\n\n[[rules]]\nname = \"plain\"\n\
         output = [\"plain.txt\"]\nshell = \"echo $EXTRA > plain.txt\"\n\
         envvars = { EXTRA = \"{log}\" }\n",
    )
    .unwrap();
    check_all_commands(&no_source, false, "no-source log");

    // Bare `{input}`/`{output}` in an output path are not in the scanner's
    // namespaced vocabulary but are rejected by the output-path gate at
    // execution — the static gates and the plan gate must see them
    // (second delta review item 2).
    for (token, name) in [
        ("{input}", "bare_input_out"),
        ("{output}", "bare_output_out"),
    ] {
        let wf = dir.path().join(format!("{name}.oxoflow"));
        fs::write(
            &wf,
            format!(
                "[workflow]\nname = \"{name}\"\n\n[[rules]]\nname = \"probe\"\n\
                 input = [\"a.txt\"]\noutput = [\"{token}.txt\"]\nshell = \"true\"\n"
            ),
        )
        .unwrap();
        for command in ["validate", "lint"] {
            let out = oxo_flow_cmd()
                .args([command, wf.to_str().unwrap()])
                .output()
                .unwrap();
            assert!(
                !out.status.success(),
                "{command} must flag a bare {token} in an output path"
            );
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("E024") && stderr.contains("output paths are never"),
                "{command} {token}: {stderr}"
            );
        }
        // The output-path gate is unconditional: the escape hatch cannot
        // make the run succeed, so neither dry-run nor run may downgrade.
        for command in ["dry-run", "run"] {
            let out = oxo_flow_cmd()
                .env("OXO_FLOW_STRICT_PLACEHOLDERS", "0")
                .args([command, wf.to_str().unwrap()])
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(
                !out.status.success(),
                "{command} must reject a bare {token} output path even under the escape hatch"
            );
        }
    }

    // Transform map shell: validate and dry-run agree with run (the
    // reviewer's F2 repro).
    let transform = dir.path().join("transform.oxoflow");
    fs::write(
        &transform,
        "[workflow]\nname = \"transform\"\n\n[[rules]]\nname = \"merge\"\n\
         output = [\"merged.txt\"]\n\
         transform = { split = { by = \"part\", values = [\"a\", \"b\"] }, \
         map = \"echo {input} > {output} 2> {log}\", \
         combine = { shell = \"cat {chunks} > {output}\" } }\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["validate", transform.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "a transform map {{log}} must fail validate"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E024") && stderr.contains("transform map shell"),
        "{stderr}"
    );
    let out = oxo_flow_cmd()
        .args(["dry-run", transform.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "dry-run must fail the same transform map token"
    );

    // `{log[N]}` with N > 0: never substituted, even with log declared.
    let log_index = dir.path().join("log_index.oxoflow");
    fs::write(
        &log_index,
        "[workflow]\nname = \"log-index\"\n\n[[rules]]\nname = \"probe\"\n\
         log = \"logs/probe.log\"\noutput = [\"probe.txt\"]\n\
         shell = \"echo hi > probe.txt 2> {log[1]}\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["validate", log_index.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{{log[1]}} must fail validate");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("use `{log}`"), "{stderr}");
    assert!(
        !stderr.contains("declare `log ="),
        "the hint must not tell the user to declare an existing log: {stderr}"
    );

    // A bare reserved token in an OUTPUT path is unconditional: the
    // output-path gate rejects it even under the escape hatch, so the
    // plan-time gate must not downgrade it to a warning.
    let output_reserved = dir.path().join("output_reserved.oxoflow");
    fs::write(
        &output_reserved,
        "[workflow]\nname = \"output-reserved\"\n\n[[rules]]\nname = \"probe\"\n\
         log = \"logs/probe.log\"\noutput = [\"{log}.txt\"]\n\
         shell = \"echo hi > probe.txt\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .env("OXO_FLOW_STRICT_PLACEHOLDERS", "0")
        .args(["dry-run", output_reserved.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "an output-path reserved token cannot be softened by the escape hatch"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("can never be executed"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// One verdict per CLI surface (validate / lint / dry-run / run) for the
/// E024 parity tests, with each command's own stderr on failure.
fn surface_matrix(
    wf: &std::path::Path,
    cwd: &std::path::Path,
) -> Vec<(String, std::process::Output)> {
    ["validate", "lint", "dry-run", "run"]
        .iter()
        .map(|command| {
            let mut cmd = oxo_flow_cmd();
            cmd.args([command, wf.to_str().unwrap()]).current_dir(cwd);
            if *command == "run" {
                cmd.args(["-j", "1"]);
            }
            (command.to_string(), cmd.output().unwrap())
        })
        .collect()
}

/// Assert every surface reached `success` and return the outputs for
/// per-command message checks.
fn assert_surface_matrix(
    wf: &std::path::Path,
    cwd: &std::path::Path,
    success: bool,
    label: &str,
) -> Vec<(String, std::process::Output)> {
    let results = surface_matrix(wf, cwd);
    for (command, out) in &results {
        assert_eq!(
            out.status.success(),
            success,
            "{label}: {command} verdict (expected success={success}): {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    results
}

/// Issue #1470: a transform-generated map/combine rule must resolve the
/// parent fan-out combo. The fan-out pass bakes the authored rule's own
/// fields but never `transform.map`/`combine.shell`, so a metadata token
/// such as `{log}` stays literal in the generated shell; carrying the
/// combo under the generated instance names makes validate/lint/dry-run
/// agree with run, and the produced files carry the metadata value.
#[test]
fn transform_map_combine_carry_fanout_bindings() {
    let dir = tempfile::tempdir().unwrap();

    // 1. [[sample_groups]] metadata `log` × transform map + combine: both
    //    generated stages render the metadata value.
    let group = dir.path().join("group");
    fs::create_dir_all(group.join("raw")).unwrap();
    fs::write(group.join("raw/S1.txt"), "hi\n").unwrap();
    let group_wf = group.join("wf.oxoflow");
    fs::write(
        &group_wf,
        "[workflow]\nname = \"group-transform\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\
         metadata = { log = \"sample-log\" }\n\n\
         [[rules]]\nname = \"merge_cohort\"\ninput = [\"raw/{sample}.txt\"]\n\
         output = [\"merged/{sample}.txt\"]\n\
         transform = { split = { by = \"part\", values = [\"a\"] }, \
         map = \"echo {log} > {output}\", combine = { shell = \"echo {log} > {output}\" } }\n",
    )
    .unwrap();
    assert_surface_matrix(&group_wf, &group, true, "group metadata transform");
    for file in [".oxo-flow/chunks/part/a.txt", "merged/S1.txt"] {
        let path = group.join(file);
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("{} was not produced: {err}", path.display()));
        assert_eq!(
            content.trim(),
            "sample-log",
            "{file} must render the metadata value, got {content:?}"
        );
    }
    // The dry-run preview renders the SAME command the executor runs —
    // not the residual `{log}` token.
    let out = oxo_flow_cmd()
        .args(["dry-run", group_wf.to_str().unwrap()])
        .current_dir(&group)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("command: echo sample-log"), "{stderr}");
    assert!(!stderr.contains("command: echo {log}"), "{stderr}");

    // 2. [[pairs]] metadata `log` × transform: the pair branch carries too.
    let pair = dir.path().join("pair");
    fs::create_dir_all(pair.join("raw")).unwrap();
    fs::write(pair.join("raw/P1.txt"), "hi\n").unwrap();
    let pair_wf = pair.join("wf.oxoflow");
    fs::write(
        &pair_wf,
        "[workflow]\nname = \"pair-transform\"\n\n\
         [[pairs]]\npair_id = \"P1\"\nexperiment = \"S1\"\ncontrol = \"S2\"\n\
         metadata = { log = \"pair-log\" }\n\n\
         [[rules]]\nname = \"merge_pair\"\ninput = [\"raw/{pair_id}.txt\"]\n\
         output = [\"merged/{pair_id}.txt\"]\n\
         transform = { split = { by = \"part\", values = [\"a\"] }, \
         map = \"echo {log} > {output}\" }\n",
    )
    .unwrap();
    assert_surface_matrix(&pair_wf, &pair, true, "pair metadata transform");
    let content = fs::read_to_string(pair.join(".oxo-flow/chunks/part/a.txt"))
        .expect("pair map chunk output");
    assert_eq!(
        content.trim(),
        "pair-log",
        "the pair metadata value must be rendered, got {content:?}"
    );

    // 3. [[values]] combo × transform: the values binding survives the
    //    generated rename and renders in the map stage.
    let values = dir.path().join("values");
    fs::create_dir_all(values.join("raw")).unwrap();
    fs::write(values.join("raw/L1.txt"), "hi\n").unwrap();
    let values_wf = values.join("wf.oxoflow");
    fs::write(
        &values_wf,
        "[workflow]\nname = \"values-transform\"\n\n\
         [[values]]\nname = \"lane\"\nvalues = [\"L1\"]\n\n\
         [[rules]]\nname = \"merge_lane\"\ninput = [\"raw/{lane}.txt\"]\n\
         output = [\"merged/{lane}.txt\"]\n\
         transform = { split = { by = \"part\", values = [\"a\"] }, \
         map = \"echo {lane} > {output}\" }\n",
    )
    .unwrap();
    assert_surface_matrix(&values_wf, &values, true, "values transform");
    let content = fs::read_to_string(values.join(".oxo-flow/chunks/part/a.txt"))
        .expect("values map chunk output");
    assert_eq!(
        content.trim(),
        "L1",
        "the [[values]] binding must be rendered, got {content:?}"
    );

    // 4. Negative (no source at all): a transform map token with no
    //    fan-out source fails every surface with E024 / the plan gate.
    let unbound = dir.path().join("unbound");
    fs::create_dir_all(unbound.join("raw")).unwrap();
    fs::write(unbound.join("raw/in.txt"), "hi\n").unwrap();
    let unbound_wf = unbound.join("wf.oxoflow");
    fs::write(
        &unbound_wf,
        "[workflow]\nname = \"transform-unbound\"\n\n[[rules]]\nname = \"merge\"\n\
         input = [\"raw/in.txt\"]\noutput = [\"merged.txt\"]\n\
         transform = { split = { by = \"part\", values = [\"a\"] }, \
         map = \"echo {log} > {output}\" }\n",
    )
    .unwrap();
    let results = assert_surface_matrix(&unbound_wf, &unbound, false, "transform no-source log");
    for (command, out) in &results {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("E024")
                || stderr.contains("engine-reserved placeholders with no binding"),
            "{command}: {stderr}"
        );
    }

    // 5. Negative (over-approximation): a metadata column named `log`
    //    exists workflow-wide, but this transform rule never fans out (no
    //    trigger text names the group vocabulary) — the token is a true
    //    defect on all four surfaces, including the plan-time model.
    let no_fanout = dir.path().join("no_fanout");
    fs::create_dir_all(no_fanout.join("raw")).unwrap();
    fs::write(no_fanout.join("raw/in.txt"), "hi\n").unwrap();
    let no_fanout_wf = no_fanout.join("wf.oxoflow");
    fs::write(
        &no_fanout_wf,
        "[workflow]\nname = \"metadata-not-a-source\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\
         metadata = { log = \"sample-log\" }\n\n\
         [[rules]]\nname = \"merge\"\ninput = [\"raw/in.txt\"]\n\
         output = [\"merged.txt\"]\n\
         transform = { split = { by = \"part\", values = [\"a\"] }, \
         map = \"echo {log} > {output}\" }\n",
    )
    .unwrap();
    let results = assert_surface_matrix(
        &no_fanout_wf,
        &no_fanout,
        false,
        "metadata column without a transform fan-out binding",
    );
    for (command, out) in &results {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("E024")
                || stderr.contains("engine-reserved placeholders with no binding"),
            "{command}: {stderr}"
        );
    }
}

/// Issue #1472: every per-rule preview surface renders from the executor's
/// exact placeholder scope — the workflow-wide `{config.*}` values PLUS the
/// instance's fan-out bindings (`[[sample_groups]]`/`[[pairs]]` metadata,
/// `[[values]]`, scatter). The expansion pass bakes bare `{key}` tokens into
/// the instance text, but `{wildcard.<key>}` is a render-time alias resolved
/// from the per-instance bindings, so it exposes any surface that skipped the
/// fan-out half: `dry-run --json` and `debug` printed the literal
/// `{wildcard.log}` while the human stderr plan printed `sample-log`, and
/// `debug` feeds that same text to its AI analysis. All of them now share
/// `rule_placeholder_values`.
#[test]
fn preview_surfaces_resolve_instance_fanout_bindings() {
    let dir = tempfile::tempdir().unwrap();
    let group = dir.path().join("group");
    fs::create_dir_all(group.join("raw")).unwrap();
    fs::write(group.join("raw/S1.txt"), "hi\n").unwrap();
    let wf = group.join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"preview-scope\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\
         metadata = { log = \"sample-log\" }\n\n\
         [[rules]]\nname = \"merge_cohort\"\ninput = [\"raw/{sample}.txt\"]\n\
         output = [\"merged/{sample}.txt\"]\n\
         transform = { split = { by = \"part\", values = [\"a\"] }, \
         map = \"echo {wildcard.log} > {output}\", \
         combine = { shell = \"echo {wildcard.log} > {output}\" } }\n",
    )
    .unwrap();

    // The human stderr plan is the reference rendering.
    let out = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(&group)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("command: echo sample-log"),
        "the human plan must render the per-instance binding: {stderr}"
    );
    assert!(
        !stderr.contains("command: echo {wildcard.log}"),
        "the human plan must not print the residual alias: {stderr}"
    );

    // `dry-run --json` is the documented structured mirror of that plan.
    let out = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap(), "--json"])
        .current_dir(&group)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "dry-run --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let document: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("dry-run --json stdout must be JSON");
    let plan = document["plan"].as_array().expect("plan array");
    for suffix in ["_a", "_combine"] {
        let command = plan
            .iter()
            .find(|entry| {
                entry["name"]
                    .as_str()
                    .is_some_and(|name| name.ends_with(suffix))
            })
            .and_then(|entry| entry["command"].as_str())
            .unwrap_or_else(|| panic!("no transform {suffix} entry in the plan"));
        assert!(
            command.contains("sample-log"),
            "the --json plan command for the transform {suffix} stage must render the per-instance binding: {command}"
        );
        assert!(
            !command.contains('{'),
            "the --json plan must not print a residual placeholder: {command}"
        );
    }

    // `debug` renders the same expanded text for its human dump, and the
    // identical text is what its AI analysis is fed.
    let out = oxo_flow_cmd()
        .args(["debug", wf.to_str().unwrap()])
        .current_dir(&group)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "debug failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Shell (expanded): echo sample-log >"),
        "debug must render the per-instance binding: {stderr}"
    );
    assert!(
        !stderr.contains("Shell (expanded): echo {wildcard.log}"),
        "debug must not print the residual alias: {stderr}"
    );

    // Execution resolves the alias through the same bindings — the preview
    // above is not promising a command `run` cannot execute.
    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(&group)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    for file in [".oxo-flow/chunks/part/a.txt", "merged/S1.txt"] {
        let content = fs::read_to_string(group.join(file))
            .unwrap_or_else(|err| panic!("{file} was not produced: {err}"));
        assert_eq!(
            content.trim(),
            "sample-log",
            "{file} must render the fan-out binding, got {content:?}"
        );
    }
}

/// Issue #1477: a `[[values]]` table referenced ONLY from the transform
/// stages must bind there. Both `{values.lane}` and bare `{lane}` render the
/// value into the chunk and combine outputs (the combine stage keeps its own
/// `{chunks}` injection); a `{values.typo}` reference to an undeclared table
/// fails E024 on all four surfaces; and an undeclared bare brace in a shell
/// program (`awk '{print $1}'`) stays literal with no fan-out.
#[test]
fn transform_stage_values_bindings_and_undeclared_values_gate() {
    let dir = tempfile::tempdir().unwrap();
    let write_case = |name: &str, values_table: &str, map: &str, combine: Option<&str>| {
        let case = dir.path().join(name);
        fs::create_dir_all(case.join("raw")).unwrap();
        fs::write(case.join("raw/in.txt"), "hello world\n").unwrap();
        let combine = combine
            .map(|shell| format!(", combine = {{ shell = \"{shell}\" }}"))
            .unwrap_or_default();
        let wf = case.join("wf.oxoflow");
        fs::write(
            &wf,
            format!(
                "[workflow]\nname = \"{name}\"\n\n{values_table}\
                 [[rules]]\nname = \"merge\"\ninput = [\"raw/in.txt\"]\n\
                 output = [\"merged.txt\"]\n\
                 transform = {{ split = {{ by = \"part\", values = [\"a\"] }}, \
                 map = \"{map}\"{combine} }}\n"
            ),
        )
        .unwrap();
        (case, wf)
    };

    // 1. `{values.lane}` referenced ONLY from map + combine: all surfaces
    //    agree and both stages render L1; `{chunks}` keeps its injection.
    let (case, wf) = write_case(
        "namespaced",
        "[[values]]\nname = \"lane\"\nvalues = [\"L1\"]\n\n",
        "echo {values.lane} > {output}",
        Some("cat {chunks} > {output} && echo {values.lane} >> {output}"),
    );
    assert_surface_matrix(&wf, &case, true, "transform values namespace");
    assert_eq!(
        fs::read_to_string(case.join(".oxo-flow/chunks/part/a.txt"))
            .expect("map chunk output")
            .trim(),
        "L1",
        "the map stage must render the values binding"
    );
    assert_eq!(
        fs::read_to_string(case.join("merged.txt")).expect("combine output"),
        "L1\nL1\n",
        "the combine stage must render the values binding and cat the chunk"
    );

    // 2. Bare `{lane}` with a declared table: same binding contract.
    let (case, wf) = write_case(
        "bare",
        "[[values]]\nname = \"lane\"\nvalues = [\"L1\"]\n\n",
        "echo {lane} > {output}",
        Some("cat {chunks} > {output} && echo {lane} >> {output}"),
    );
    assert_surface_matrix(&wf, &case, true, "transform bare values binding");
    assert_eq!(
        fs::read_to_string(case.join(".oxo-flow/chunks/part/a.txt"))
            .expect("map chunk output")
            .trim(),
        "L1"
    );
    assert_eq!(
        fs::read_to_string(case.join("merged.txt")).expect("combine output"),
        "L1\nL1\n"
    );

    // 3. `{values.typo}` with no table of that name: E024 on validate/lint
    //    and the same rejection at the dry-run/run plan gate.
    let (case, wf) = write_case(
        "typo",
        "[[values]]\nname = \"lane\"\nvalues = [\"L1\"]\n\n",
        "echo {values.typo} > {output}",
        None,
    );
    let results = assert_surface_matrix(&wf, &case, false, "undeclared values namespace");
    for (command, out) in &results {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("E024")
                || stderr.contains("engine-reserved placeholders with no binding"),
            "{command}: {stderr}"
        );
        assert!(stderr.contains("values.typo"), "{command}: {stderr}");
    }

    // 4. An undeclared bare brace stays a literal: the awk program is not a
    //    values reference, no fan-out happens, and the command succeeds.
    let (case, wf) = write_case(
        "awk",
        "",
        "awk '{print $1}' {input} > {output}",
        Some("cat {chunks} > {output}"),
    );
    assert_surface_matrix(&wf, &case, true, "awk brace stays literal");
    assert_eq!(
        fs::read_to_string(case.join(".oxo-flow/chunks/part/a.txt"))
            .expect("awk chunk output")
            .trim(),
        "hello",
        "the shell brace program must execute untouched"
    );
    assert_eq!(
        fs::read_to_string(case.join("merged.txt")).expect("combine output"),
        "hello\n"
    );

    // 5. A typo referenced ONLY from the combine shell fails E024 too
    //    (review of #1477: the combine stage is a scanned surface).
    let (case, wf) = write_case(
        "combine-typo",
        "",
        "echo hi > {output}",
        Some("echo {values.typo} > {output}"),
    );
    let results = assert_surface_matrix(&wf, &case, false, "undeclared values in combine");
    for (command, out) in &results {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("E024")
                || stderr.contains("engine-reserved placeholders with no binding"),
            "{command}: {stderr}"
        );
        assert!(stderr.contains("values.typo"), "{command}: {stderr}");
    }
}

/// Issue #1477 review (CRITICAL): a `[[values]]` table named like the
/// transform's own split variable must NOT be activated by the transform's
/// `{split_var}` placeholder. Before the fix, the values combo was baked
/// first and the split substitution no-opped, so every chunk of an outer
/// instance carried one split value and the combine raced on one output.
#[test]
fn transform_split_variable_is_not_a_values_table_trigger_cli() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("raw")).unwrap();
    fs::write(dir.path().join("raw/in.txt"), "hi\n").unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"split-collision\"\n\n\
         [[values]]\nname = \"chr\"\nvalues = [\"A\", \"B\"]\n\n\
         [[rules]]\nname = \"merge\"\ninput = [\"raw/in.txt\"]\n\
         output = [\"merged.txt\"]\n\
         transform = { split = { by = \"chr\", values = [\"1\", \"2\"] }, \
         map = \"echo {chr} > {output}\", combine = { shell = \"cat {chunks} > {output}\" } }\n",
    )
    .unwrap();
    assert_surface_matrix(&wf, dir.path(), true, "split-variable values collision");
    for (value, expected) in [("1", "1"), ("2", "2")] {
        let path = dir.path().join(format!(".oxo-flow/chunks/chr/{value}.txt"));
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("{} was not produced: {err}", path.display()));
        assert_eq!(
            content.trim(),
            expected,
            "chunk {value} must carry its own split value"
        );
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("merged.txt")).expect("combine output"),
        "1\n2\n",
        "the combine must read both distinct chunks"
    );
}

/// Issue #1477 review: `{values.<name>}` is the namespaced spelling of ANY
/// fan-out binding — pair/group metadata columns, `sample`/`group`, and
/// input_groups keys all bind it (validate and run), while a name no source
/// supplies still fails E024. `validate --as-include` skips only the
/// values-namespace sub-class for fragments; reserved-token E024s stay.
#[test]
fn values_namespace_binds_fanout_names_and_includes_skip() {
    let dir = tempfile::tempdir().unwrap();
    let write_case = |name: &str, files: &[(&str, &str)], workflow: &str| {
        let case = dir.path().join(name);
        for (relative, content) in files {
            let path = case.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        fs::create_dir_all(&case).unwrap();
        let wf = case.join("wf.oxoflow");
        fs::write(&wf, workflow).unwrap();
        (case, wf)
    };

    // (a) pair metadata column.
    let (case, wf) = write_case(
        "pair-metadata",
        &[("raw/P1.txt", "hi\n")],
        "[workflow]\nname = \"pair-metadata\"\n\n\
         [[pairs]]\npair_id = \"P1\"\nexperiment = \"S1\"\ncontrol = \"S2\"\n\
         metadata = { lane = \"L1\" }\n\n\
         [[rules]]\nname = \"merge\"\ninput = [\"raw/{pair_id}.txt\"]\n\
         output = [\"merged/{pair_id}.txt\"]\nshell = \"echo {values.lane} > {output}\"\n",
    );
    assert_surface_matrix(&wf, &case, true, "pair metadata values namespace");
    assert_eq!(
        fs::read_to_string(case.join("merged/P1.txt"))
            .expect("pair metadata output")
            .trim(),
        "L1"
    );

    // (b) sample-group metadata column.
    let (case, wf) = write_case(
        "group-metadata",
        &[("raw/S1.txt", "hi\n")],
        "[workflow]\nname = \"group-metadata\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\
         metadata = { lane = \"L1\" }\n\n\
         [[rules]]\nname = \"merge\"\ninput = [\"raw/{sample}.txt\"]\n\
         output = [\"merged/{sample}.txt\"]\n\
         shell = \"echo {values.lane}-{values.sample} > {output}\"\n",
    );
    assert_surface_matrix(&wf, &case, true, "group metadata values namespace");
    assert_eq!(
        fs::read_to_string(case.join("merged/S1.txt"))
            .expect("group metadata output")
            .trim(),
        "L1-S1"
    );
    // The expansion-time "unbound values namespace" warning uses the same
    // binding model: a metadata column binds `{values.<column>}`, so no
    // spurious warning may be emitted for it (review of #1477).
    let out = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(&case)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        !stderr.contains("no [[values]] table or fan-out binding supplies 'lane'"),
        "a metadata column must not be reported as unbound: {stderr}"
    );

    // (c) input_groups group key.
    let (case, wf) = write_case(
        "input-groups",
        &[("raw/S1.txt", "hi\n")],
        "[workflow]\nname = \"input-groups-values\"\n\n\
         [[rules]]\nname = \"merge\"\n\
         input_groups = [{ pattern = \"raw/{sample}.txt\", group_by = \"sample\" }]\n\
         output = [\"merged/{sample}.txt\"]\nshell = \"echo {values.sample} > {output}\"\n",
    );
    assert_surface_matrix(&wf, &case, true, "input_groups values namespace");
    assert_eq!(
        fs::read_to_string(case.join("merged/S1.txt"))
            .expect("input_groups output")
            .trim(),
        "S1"
    );

    // (d) scatter: the bare `{scatter_var}` binds per instance, but the
    //     namespaced spelling is E024 — the scatter pass expands wildcard
    //     placeholders only (re-review of #1477).
    let (case, wf) = write_case(
        "scatter-bare",
        &[],
        "[workflow]\nname = \"scatter-bare\"\n\n\
         [[rules]]\nname = \"split\"\noutput = [\"chunks/{chunk}.txt\"]\n\
         shell = \"echo {chunk} > {output}\"\n\
         [rules.scatter]\nvariable = \"chunk\"\nvalues = [\"a\", \"b\"]\n",
    );
    assert_surface_matrix(&wf, &case, true, "scatter bare variable");
    for value in ["a", "b"] {
        assert_eq!(
            fs::read_to_string(case.join(format!("chunks/{value}.txt")))
                .expect("scatter output")
                .trim(),
            value
        );
    }

    let (case, wf) = write_case(
        "scatter-namespaced",
        &[],
        "[workflow]\nname = \"scatter-namespaced\"\n\n\
         [[rules]]\nname = \"split\"\noutput = [\"chunks/{chunk}.txt\"]\n\
         shell = \"echo {values.chunk} > {output}\"\n\
         [rules.scatter]\nvariable = \"chunk\"\nvalues = [\"a\", \"b\"]\n",
    );
    let results = assert_surface_matrix(&wf, &case, false, "scatter values namespace");
    for (command, out) in &results {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("E024")
                || stderr.contains("engine-reserved placeholders with no binding"),
            "{command}: {stderr}"
        );
        assert!(stderr.contains("values.chunk"), "{command}: {stderr}");
    }

    // (e) a metadata column named like the scatter variable is a REAL
    //     pre-scatter binding: `{values.<name>}` validates and runs.
    let (case, wf) = write_case(
        "scatter-metadata",
        &[("raw/S1.txt", "hi\n")],
        "[workflow]\nname = \"scatter-metadata\"\n\n\
         [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\
         metadata = { chunk = \"c1\" }\n\n\
         [[rules]]\nname = \"split\"\ninput = [\"raw/{sample}.txt\"]\n\
         output = [\"merged_{sample}.txt\"]\nshell = \"echo {values.chunk} > {output}\"\n\
         [rules.scatter]\nvariable = \"chunk\"\nvalues = [\"a\"]\n",
    );
    assert_surface_matrix(
        &wf,
        &case,
        true,
        "scatter variable with a pre-scatter metadata binding",
    );
    assert_eq!(
        fs::read_to_string(case.join("merged_S1.txt"))
            .expect("scatter output")
            .trim(),
        "c1"
    );

    // (f) `validate --as-include` skips the values-namespace E024 for a
    //     fragment (a host workflow may declare the binding), but the
    //     reserved-token E024 stays in force in the same mode.
    let fragment = write_case(
        "fragment",
        &[],
        "[workflow]\nname = \"fragment\"\n\n\
         [[rules]]\nname = \"step\"\noutput = [\"out.txt\"]\n\
         shell = \"echo {values.host} > out.txt\"\n",
    );
    let out = oxo_flow_cmd()
        .args(["validate", fragment.1.to_str().unwrap(), "--as-include"])
        .current_dir(&fragment.0)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "--as-include must skip the values-namespace E024: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = oxo_flow_cmd()
        .args(["validate", fragment.1.to_str().unwrap()])
        .current_dir(&fragment.0)
        .output()
        .unwrap();
    assert!(!out.status.success(), "without --as-include the typo fails");
    assert!(String::from_utf8_lossy(&out.stderr).contains("E024"));

    let reserved = write_case(
        "fragment-reserved",
        &[],
        "[workflow]\nname = \"fragment-reserved\"\n\n\
         [[rules]]\nname = \"step\"\noutput = [\"out.txt\"]\n\
         shell = \"echo {log} > out.txt\"\n",
    );
    let out = oxo_flow_cmd()
        .args(["validate", reserved.1.to_str().unwrap(), "--as-include"])
        .current_dir(&reserved.0)
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "--as-include must NOT soften the reserved-placeholder E024"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E024"), "{stderr}");
    assert!(stderr.contains("{log}"), "{stderr}");

    // (g) The non-expanded-surface values-namespace sub-class is
    //     parent-independent: no host declaration can bind it, so
    //     `--as-include` must NOT skip it.
    let surface_fragment = write_case(
        "fragment-surface",
        &[],
        "[workflow]\nname = \"fragment-surface\"\n\n\
         [[rules]]\nname = \"step\"\noutput = [\"out.txt\"]\n\
         envvars = { X = \"{values.host}\" }\nshell = \"echo $X > out.txt\"\n",
    );
    let out = oxo_flow_cmd()
        .args([
            "validate",
            surface_fragment.1.to_str().unwrap(),
            "--as-include",
        ])
        .current_dir(&surface_fragment.0)
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "--as-include must NOT skip a defect that fails at run regardless of the host"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E024"), "{stderr}");
    assert!(stderr.contains("values.host"), "{stderr}");
}

/// Issue #1477 final review: `envvars` values, string parameter values, and
/// the `benchmark` path never receive the values-namespace expansion, so a
/// `{values.<name>}` reference there fails E024 on all four surfaces even
/// when a declared `[[values]]` table or a fan-out combo supplies the same
/// name on command surfaces.
#[test]
fn values_namespace_never_binds_non_command_surfaces() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, files: &[(&str, &str)], workflow: &str| {
        let case = dir.path().join(name);
        for (relative, content) in files {
            let path = case.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        fs::create_dir_all(&case).unwrap();
        let wf = case.join("wf.oxoflow");
        fs::write(&wf, workflow).unwrap();
        (case, wf)
    };
    let assert_rejected =
        |wf: &std::path::Path, case: &std::path::Path, token: &str, label: &str| {
            let results = assert_surface_matrix(wf, case, false, label);
            for (command, out) in &results {
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert!(
                    stderr.contains("E024")
                        || stderr.contains("engine-reserved placeholders with no binding"),
                    "{label}: {command}: {stderr}"
                );
                assert!(stderr.contains(token), "{label}: {command}: {stderr}");
            }
        };

    // (a) envvars: the name is bound by BOTH a group metadata column and a
    //     declared table on the command surfaces — neither reaches envvars.
    let (case, wf) = write(
        "envvars",
        &[("raw/L1/S1.txt", "hi\n")],
        r#"[workflow]
name = "envvars-surface"

[[sample_groups]]
name = "cohort"
samples = ["S1"]
metadata = { lane = "L1" }

[[values]]
name = "lane"
values = ["L1"]

[[rules]]
name = "merge"
input = ["raw/{lane}/{sample}.txt"]
output = ["merged/{lane}/{sample}.txt"]
envvars = { X = "{values.lane}" }
shell = "echo $X > {output}"
"#,
    );
    assert_rejected(&wf, &case, "values.lane", "envvars surface");

    // (b) string parameter value.
    let (case, wf) = write(
        "params",
        &[("raw/P1.txt", "hi\n")],
        r#"[workflow]
name = "params-surface"

[[pairs]]
pair_id = "P1"
experiment = "S1"
control = "S2"
metadata = { lane = "L1" }

[[rules]]
name = "merge"
input = ["raw/{pair_id}.txt"]
output = ["merged/{pair_id}.txt"]
params = { p = "{values.lane}" }
shell = "echo {params.p} > {output}"
"#,
    );
    assert_rejected(&wf, &case, "values.lane", "parameter surface");

    // (c) benchmark path.
    let (case, wf) = write(
        "benchmark",
        &[("raw/S1.txt", "hi\n")],
        r#"[workflow]
name = "benchmark-surface"

[[sample_groups]]
name = "cohort"
samples = ["S1"]
metadata = { lane = "L1" }

[[rules]]
name = "merge"
input = ["raw/{sample}.txt"]
output = ["merged/{sample}.txt"]
benchmark = "bench/{values.lane}.tsv"
shell = "echo hi > {output}"
"#,
    );
    assert_rejected(&wf, &case, "values.lane", "benchmark surface");

    // (d) a truly unbound name fails identically on those surfaces.
    let (case, wf) = write(
        "typo",
        &[("raw/in.txt", "hi\n")],
        r#"[workflow]
name = "envvars-typo"

[[rules]]
name = "merge"
input = ["raw/in.txt"]
output = ["merged.txt"]
envvars = { X = "{values.typo}" }
shell = "echo $X > merged.txt"
"#,
    );
    assert_rejected(&wf, &case, "values.typo", "unbound name surface");
}

/// Issue #1470 review: the static E024 exemption must not stay green on a
/// HETEROGENEOUS fan-out. A metadata column declared on only SOME
/// `[[pairs]]`/`[[sample_groups]]` entries is unbound on the rest, so
/// validate/lint must reject exactly where dry-run/run reject. Homogeneous
/// workflows and a per-rule `when` that keeps only the binding combo stay
/// green everywhere.
#[test]
fn e024_heterogeneous_fanout_agrees_across_surfaces() {
    let dir = tempfile::tempdir().unwrap();
    let write_case = |name: &str, workflow: &str, inputs: &[&str]| -> (PathBuf, PathBuf) {
        let case = dir.path().join(name);
        fs::create_dir_all(case.join("raw")).unwrap();
        for input in inputs {
            fs::write(case.join("raw").join(input), "hi\n").unwrap();
        }
        let wf = case.join("wf.oxoflow");
        fs::write(&wf, workflow).unwrap();
        (case, wf)
    };
    let assert_rejected = |results: &[(String, std::process::Output)], label: &str| {
        for (command, out) in results {
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("E024")
                    || stderr.contains("engine-reserved placeholders with no binding"),
                "{label}: {command}: {stderr}"
            );
        }
    };

    // 1. Heterogeneous [[pairs]]: only P1 declares `log`; P2's map stage
    //    has no value for it, so all four surfaces must reject.
    let hetero_pairs = r#"[workflow]
name = "hetero-pairs"

[[pairs]]
pair_id = "P1"
experiment = "S1"
control = "S2"
metadata = { log = "pair-log-1" }

[[pairs]]
pair_id = "P2"
experiment = "S3"
control = "S4"

[[rules]]
name = "merge"
input = ["raw/{pair_id}.txt"]
output = ["merged/{pair_id}.txt"]
transform = { split = { by = "_part", values = ["a"] }, map = "echo {log} > {output}" }
"#;
    let (pairs_case, pairs_wf) = write_case("hetero_pairs", hetero_pairs, &["P1.txt", "P2.txt"]);
    let results = assert_surface_matrix(
        &pairs_wf,
        &pairs_case,
        false,
        "heterogeneous pairs metadata",
    );
    assert_rejected(&results, "heterogeneous pairs metadata");

    // 2. Heterogeneous [[sample_groups]]: only cohort A declares `log`.
    let hetero_groups = r#"[workflow]
name = "hetero-groups"

[[sample_groups]]
name = "cohort_a"
samples = ["S1"]
metadata = { log = "sample-log-1" }

[[sample_groups]]
name = "cohort_b"
samples = ["S2"]

[[rules]]
name = "merge"
input = ["raw/{sample}.txt"]
output = ["merged/{sample}.txt"]
transform = { split = { by = "_part", values = ["a"] }, map = "echo {log} > {output}" }
"#;
    let (groups_case, groups_wf) =
        write_case("hetero_groups", hetero_groups, &["S1.txt", "S2.txt"]);
    let results = assert_surface_matrix(
        &groups_wf,
        &groups_case,
        false,
        "heterogeneous groups metadata",
    );
    assert_rejected(&results, "heterogeneous groups metadata");

    // 3. Homogeneous [[pairs]]: every pair binds `log`, so every surface
    //    stays green and each instance renders its own value. The `{part}`
    //    in the output keeps the map writes per-instance.
    let homogeneous = r#"[workflow]
name = "homogeneous"

[[pairs]]
pair_id = "P1"
experiment = "S1"
control = "S2"
metadata = { log = "pair-log-1" }

[[pairs]]
pair_id = "P2"
experiment = "S3"
control = "S4"
metadata = { log = "pair-log-2" }

[[rules]]
name = "merge"
input = ["raw/{pair_id}.txt"]
output = ["merged/{pair_id}_{_part}.txt"]
transform = { split = { by = "_part", values = ["a"] }, map = "echo {log} > {output}" }
"#;
    let (homogeneous_case, homogeneous_wf) =
        write_case("homogeneous", homogeneous, &["P1.txt", "P2.txt"]);
    assert_surface_matrix(
        &homogeneous_wf,
        &homogeneous_case,
        true,
        "homogeneous pairs metadata",
    );
    for (file, expected) in [
        ("merged/P1_a.txt", "pair-log-1"),
        ("merged/P2_a.txt", "pair-log-2"),
    ] {
        let content = fs::read_to_string(homogeneous_case.join(file))
            .unwrap_or_else(|err| panic!("{file} was not produced: {err}"));
        assert_eq!(content.trim(), expected, "{file}");
    }

    // 4. The intersection is over the combos that actually materialize: a
    //    `when` that keeps only P1 (the pair that binds `log`) is fine.
    let when_filtered = r#"[workflow]
name = "when-keeps-bound"

[[pairs]]
pair_id = "P1"
experiment = "S1"
control = "S2"
metadata = { log = "pair-log-1" }

[[pairs]]
pair_id = "P2"
experiment = "S3"
control = "S4"

[[rules]]
name = "merge"
input = ["raw/{pair_id}.txt"]
output = ["merged/{pair_id}_{_part}.txt"]
when = "wildcard.pair_id == 'P1'"
transform = { split = { by = "_part", values = ["a"] }, map = "echo {log} > {output}" }
"#;
    let (when_case, when_wf) = write_case("when_keeps_bound", when_filtered, &["P1.txt"]);
    assert_surface_matrix(&when_wf, &when_case, true, "when keeps the binding pair");
    let content = fs::read_to_string(when_case.join("merged/P1_a.txt"))
        .expect("the kept instance produced its output");
    assert_eq!(content.trim(), "pair-log-1");
}

/// Issue #1463 F6: a lint parse failure exited 1 without the `Summary:`
/// line every success path prints, so summary-scraping CI gates read an
/// empty result exactly when lint failed.
#[test]
fn lint_parse_failure_prints_the_summary_line() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("parse_error.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"parse-error\"\n\n[[rules]]\nname = \"probe\"\n\
         command = \"echo hi\"\noutput = [\"probe.txt\"]\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["lint", wf.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success(), "a parse error fails lint");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Summary: 1 error, 0 warnings, 0 info"),
        "the summary contract must hold on parse failure: {stderr}"
    );
    assert!(stderr.contains("E017"), "{stderr}");

    // --json already carries the structured parse finding; the human
    // Summary line is the missing half this test pins.
    let out = oxo_flow_cmd()
        .args(["lint", wf.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("lint JSON on parse failure");
    assert_eq!(parsed["error_count"], 1);
    assert_eq!(parsed["diagnostics"][0]["code"], "PARSE");
}

/// Issue #1078 R7: the detached-run → wait lifecycle across directories.
///
/// `wait --checkpoint` is invoked immediately from an unrelated cwd, before
/// the run has written its checkpoint: it must poll for the checkpoint (the
/// recorded workdir supplies the lock/pid location) instead of probing the
/// caller's cwd, then block to completion.
#[test]
fn wait_blocks_on_a_detached_run_from_another_directory() {
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("run");
    let other = dir.path().join("other");
    fs::create_dir_all(&run_dir).unwrap();
    fs::create_dir_all(&other).unwrap();
    let wf = run_dir.join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"wait-it\"\n\n[[rules]]\nname = \"sleeper\"\n\
         output = [\"done.txt\"]\nshell = \"sleep 2; echo done > done.txt\"\n",
    )
    .unwrap();
    let checkpoint = run_dir.join("ck.json");
    let out = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--workdir",
            run_dir.to_str().unwrap(),
            "--checkpoint",
            checkpoint.to_str().unwrap(),
            "--detach",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "detach failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = oxo_flow_cmd()
        .args([
            "wait",
            "--checkpoint",
            checkpoint.to_str().unwrap(),
            "--timeout",
            "60",
            "--interval",
            "1",
        ])
        .current_dir(&other)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "wait failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        run_dir.join("done.txt").exists(),
        "wait must not report success before the run produced its output"
    );
    assert!(
        checkpoint.with_extension("json.status").exists(),
        "the run status lives beside the checkpoint"
    );
}

/// Issue #1078 R11: a run that fails preflight after arming its status but
/// before its first checkpoint save must be reported as a failure — not
/// "no run" and not a hang.
#[test]
fn wait_reports_a_preflight_failure_without_a_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("run");
    fs::create_dir_all(&run_dir).unwrap();
    let wf = run_dir.join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"pf\"\n\n[[rules]]\nname = \"r\"\n\
         input = [\"missing-file.txt\"]\noutput = [\"o.txt\"]\n\
         shell = \"cat missing-file.txt > o.txt\"\n",
    )
    .unwrap();
    let checkpoint = run_dir.join("ck.json");
    let out = oxo_flow_cmd()
        .args([
            "run",
            wf.to_str().unwrap(),
            "--workdir",
            run_dir.to_str().unwrap(),
            "--checkpoint",
            checkpoint.to_str().unwrap(),
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "the preflight failure must fail the run: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = oxo_flow_cmd()
        .args([
            "wait",
            "--checkpoint",
            checkpoint.to_str().unwrap(),
            "--timeout",
            "5",
            "--interval",
            "1",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(1),
        "wait must report the recorded failure, not no-run: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Issue #1078 R10: status is per-checkpoint, so activity from another
/// variant sharing the workdir must not turn a finished variant's
/// succeeded status into a failure.
#[test]
fn wait_trusts_a_finished_variant_while_another_runs() {
    let dir = tempfile::tempdir().unwrap();
    let smoke = dir.path().join("smoke.oxoflow");
    fs::write(
        &smoke,
        "[workflow]\nname = \"smoke\"\n\n[[rules]]\nname = \"ok\"\n\
         output = [\"ok.txt\"]\nshell = \"echo ok > ok.txt\"\n",
    )
    .unwrap();
    let full = dir.path().join("full.oxoflow");
    fs::write(
        &full,
        "[workflow]\nname = \"full\"\n\n[[rules]]\nname = \"slow\"\n\
         output = [\"slow.txt\"]\nshell = \"sleep 2; echo slow > slow.txt\"\n",
    )
    .unwrap();
    let smoke_ck = dir.path().join("smoke.json");
    let full_ck = dir.path().join("full.json");

    let out = oxo_flow_cmd()
        .args([
            "run",
            smoke.to_str().unwrap(),
            "--workdir",
            dir.path().to_str().unwrap(),
            "--checkpoint",
            smoke_ck.to_str().unwrap(),
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = oxo_flow_cmd()
        .args([
            "run",
            full.to_str().unwrap(),
            "--workdir",
            dir.path().to_str().unwrap(),
            "--checkpoint",
            full_ck.to_str().unwrap(),
            "--detach",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Ensure the full variant is actually in flight (it arms its status
    // right after taking the workdir lock) before waiting on smoke.
    let full_status = full_ck.with_extension("json.status");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !full_status.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        full_status.exists(),
        "the full variant never armed its status"
    );

    let out = oxo_flow_cmd()
        .args([
            "wait",
            "--workdir",
            dir.path().to_str().unwrap(),
            "--checkpoint",
            smoke_ck.to_str().unwrap(),
            "--timeout",
            "30",
            "--interval",
            "1",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "the finished smoke variant must stay a success: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Issue #1078 R12: a zero-byte checkpoint is not a successful run.
#[test]
fn wait_rejects_an_empty_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = dir.path().join("ck.json");
    fs::write(&checkpoint, "").unwrap();

    let out = oxo_flow_cmd()
        .args([
            "wait",
            "--checkpoint",
            checkpoint.to_str().unwrap(),
            "--timeout",
            "2",
            "--interval",
            "1",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(4),
        "an empty checkpoint is no run: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let workdir = dir.path().join("dir");
    fs::create_dir_all(workdir.join(".oxo-flow")).unwrap();
    fs::write(workdir.join(".oxo-flow").join("checkpoint.json"), "").unwrap();
    let out = oxo_flow_cmd()
        .args([
            "wait",
            "--workdir",
            workdir.to_str().unwrap(),
            "--timeout",
            "2",
            "--interval",
            "1",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(4),
        "an empty default checkpoint is no run: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Issue #1078 F2: an unbound engine placeholder is a hard error by
/// default — the shell would receive the literal brace token.
#[test]
fn run_unbound_placeholder_is_a_hard_error_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("gate.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"gate\"\n\n[[rules]]\nname = \"step1\"\ninput = []\noutput = [\"out/done.txt\"]\nshell = \"mkdir -p out && echo {sample} > out/done.txt\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "an unbound placeholder must fail the run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("unresolved placeholder(s) {sample}"),
        "the gate names the offending token: {stderr}"
    );
    assert!(
        !dir.path().join("out/done.txt").exists(),
        "the gate must fail before the shell can create outputs"
    );
}

/// #973 F7: lint W008's hint used to teach a nonexistent top-level
/// `[environment]` section — a user following it verbatim hit E017.
/// The hint must teach the real syntax.
#[test]
fn lint_w008_hint_teaches_working_environment_syntax() {
    let dir = tempfile::tempdir().unwrap();

    // A rule without any environment → W008 with the fixed hint.
    let wf = dir.path().join("noenv.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"noenv\"\n\n[[rules]]\nname = \"step1\"\ninput = []\noutput = [\"o.txt\"]\nshell = \"echo hi > {output[0]}\"\n",
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["lint", wf.to_str().unwrap()])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("W008"),
        "fixture must trigger W008: {stderr}"
    );
    assert!(
        stderr.contains("[rules.<name>.environment]"),
        "hint must name the real section syntax: {stderr}"
    );
    assert!(
        !stderr.contains("add an [environment] section"),
        "old broken hint must be gone: {stderr}"
    );

    // And the hint's syntax actually parses: [rules.environment] is valid.
    let fixed = dir.path().join("fixed.oxoflow");
    fs::write(
        &fixed,
        "[workflow]\nname = \"fixed\"\n\n[[rules]]\nname = \"step1\"\ninput = []\noutput = [\"o.txt\"]\nshell = \"echo hi > {output[0]}\"\n\n[rules.environment]\nconda = \"bioconda::samtools\"\n",
    )
    .unwrap();
    oxo_flow_cmd()
        .args(["validate", fixed.to_str().unwrap()])
        .assert()
        .success();
}

/// #973 F7 (related nit): E017's boilerplate claimed a misspelled key is
/// "silently ignored" while the diagnostic itself is a hard parse error —
/// contradictory wording. The message must now point at the spelling fix.
#[test]
fn e017_message_no_longer_claims_silent_ignoral() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("badenv.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"badenv\"\n\n[[rules]]\nname = \"step1\"\noutput = [\"o.txt\"]\nshell = \"echo hi\"\n\n[environment]\nconda = \"bioconda::samtools\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap()])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E017"),
        "E017 must fire on the unknown top-level key: {stderr}"
    );
    assert!(
        stderr.contains("Check the spelling"),
        "new wording must point at the spelling: {stderr}"
    );
    assert!(
        !stderr.contains("silently ignored"),
        "contradictory 'silently ignored' claim must be gone: {stderr}"
    );
}

/// #1445 L3c: `container` inside a rule environment table is a known
/// foreign-dialect slip (generated for proprietary 10x tools with no
/// Bioconda package). E017 must teach the real syntax instead of only
/// "check the spelling".
#[test]
fn e017_container_key_suggests_docker_or_singularity_with_syntax() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("container-key.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"container-key\"\n\n[[rules]]\nname = \"arc\"\noutput = [\"o.txt\"]\nshell = \"echo hi\"\n\n[rules.environment]\ncontainer = \"10xgenomics/cellranger-arc:2.2.1\"\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap()])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E017"), "E017 must fire: {stderr}");
    assert!(
        stderr.contains("docker") && stderr.contains("singularity"),
        "the diagnostic must name both container backends: {stderr}"
    );
    assert!(
        stderr.contains("environment = { docker = \"image:tag\" }"),
        "the diagnostic must carry the correct replacement syntax: {stderr}"
    );

    // The suggested syntax really validates (no container runtime needed).
    let fixed = dir.path().join("container-fixed.oxoflow");
    fs::write(
        &fixed,
        "[workflow]\nname = \"container-fixed\"\n\n[[rules]]\nname = \"arc\"\noutput = [\"o.txt\"]\nshell = \"echo hi\"\n\n[rules.environment]\ndocker = \"10xgenomics/cellranger-arc:2.2.1\"\n",
    )
    .unwrap();
    oxo_flow_cmd()
        .args(["validate", fixed.to_str().unwrap()])
        .assert()
        .success();
}

/// #1445 L3c: the inline `environment = { container = ... }` form gets the
/// same contextual hint as the table form.
#[test]
fn e017_inline_container_key_suggests_docker_or_singularity() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("inline-container.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"inline\"\n\n[[rules]]\nname = \"visium\"\noutput = [\"o.txt\"]\nshell = \"echo hi\"\nenvironment = { container = \"10xgenomics/spaceranger:3.0.1\" }\n",
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["validate", wf.to_str().unwrap()])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E017") && stderr.contains("docker") && stderr.contains("singularity"),
        "inline container key must get the contextual suggestion: {stderr}"
    );
}

#[test]
fn cli_run_resource_budget_max_jobs_serializes_local_run() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("budget.oxoflow");
    let log = dir.path().join("order.log");

    // Three independent branches; each marks its begin/end in a shared log
    // with a sleep between them. If the scheduler ever runs two at once, a
    // BEGIN will appear before the previous END and the adjacency assertion
    // below fails.
    let branch = |name: &str| {
        format!(
            r#"
[[rules]]
name = "{name}"
output = ["{root}/{name}.txt"]
shell = "echo BEGIN {name} >> {log} && sleep 0.3 && echo END {name} >> {log} && echo done > {root}/{name}.txt"
"#,
            root = dir.path().to_str().unwrap(),
            log = log.to_str().unwrap(),
            name = name,
        )
    };

    fs::write(
        &workflow,
        format!(
            r#"
[workflow]
name = "budget-capped"
version = "1.0.0"

[resource_budget]
max_jobs = 1
{}
{}
{}
[[rules]]
name = "merge_all"
input = ["{root}/branch_a.txt", "{root}/branch_b.txt", "{root}/branch_c.txt"]
output = ["{root}/merged.txt"]
shell = "cat {root}/branch_a.txt {root}/branch_b.txt {root}/branch_c.txt > {root}/merged.txt"
"#,
            branch("branch_a"),
            branch("branch_b"),
            branch("branch_c"),
            root = dir.path().to_str().unwrap(),
        ),
    )
    .unwrap();

    // -j 3 asks for full parallelism; the budget must clamp it to 1.
    let assert = oxo_flow_cmd()
        .args(["run", workflow.to_str().unwrap(), "-j", "3"])
        .assert()
        .success();

    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains("[resource_budget] max_jobs = 1 caps the requested -j 3"),
        "expected the max_jobs clamp warning on stderr, got: {stderr}"
    );

    let content = fs::read_to_string(&log).unwrap();
    let markers: Vec<&str> = content.lines().collect();
    assert_eq!(
        markers.len(),
        6,
        "expected 3 BEGIN/END pairs in the log, got: {markers:?}"
    );
    for pair in markers.chunks(2) {
        let begin = pair[0].split_whitespace().nth(1).unwrap();
        let end = pair[1].split_whitespace().nth(1).unwrap();
        assert_eq!(
            begin, end,
            "BEGIN/END interleaved — max_jobs = 1 did not serialize the run: {markers:?}"
        );
    }
}

/// Issue #1080 R1: when the plan's worst-case thread demand reaches the
/// detected CPUs, the run warns before executing; an explicit
/// `--max-threads` is the operator's own ceiling and silences the warning.
#[test]
fn cli_run_warns_when_the_plan_saturates_detected_cpus() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("hot.oxoflow");
    fs::write(
        &workflow,
        r#"
[workflow]
name = "hot"

[[rules]]
name = "hot"
threads = 1024
output = ["hot.txt"]
shell = "echo hot > hot.txt"
"#,
    )
    .unwrap();

    let run = |extra: &[&str]| {
        let mut cmd = oxo_flow_cmd_without_rust_log();
        cmd.args(["run", workflow.to_str().unwrap(), "-j", "1", "--rerun"])
            .args(extra)
            .current_dir(dir.path());
        cmd.output().unwrap()
    };

    let out = run(&[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("planned thread demand") && stderr.contains("detected CPUs"),
        "expected the CPU-oversubscription warning, got: {stderr}"
    );
    assert!(
        stderr.contains("--max-threads N or lower -j"),
        "the warning must carry the remedy: {stderr}"
    );

    // A ceiling that leaves headroom silences the warning. The pool-aware
    // math compares the effective pool (here 1 thread) with the detected
    // CPUs, so this assertion needs a host with more than one CPU.
    if oxo_flow_core::executor::process::detect_system_threads() >= 2 {
        let cold = dir.path().join("cold.oxoflow");
        fs::write(
            &cold,
            r#"
[workflow]
name = "cold"

[[rules]]
name = "cold"
threads = 1
output = ["cold.txt"]
shell = "echo cold > cold.txt"
"#,
        )
        .unwrap();
        let out = oxo_flow_cmd_without_rust_log()
            .args([
                "run",
                cold.to_str().unwrap(),
                "-j",
                "1",
                "--max-threads",
                "1",
                "--rerun",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            !stderr.contains("planned thread demand"),
            "a ceiling that leaves headroom must silence the warning: {stderr}"
        );
    }
}

/// Issue #1080 review finding: a budget written for a bigger cluster node
/// must cap, never raise, the local ceiling. A `max_threads = 100000` /
/// `max_memory = 1000G` workflow on a small host previously made the pool
/// (and `{effective_*}`) match the budget.
#[test]
fn a_cluster_sized_budget_does_not_raise_the_local_ceiling() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("big.oxoflow");
    fs::write(
        &workflow,
        r#"
[workflow]
name = "big-budget"

[resource_budget]
max_threads = 100000
max_memory = "1000G"

[[rules]]
name = "r"
threads = 100000
memory = "1000G"
output = ["eff.txt"]
shell = "echo {effective_threads} {effective_memory_mb} > eff.txt"
"#,
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", workflow.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = fs::read_to_string(dir.path().join("eff.txt")).unwrap();
    let mut parts = text.split_whitespace();
    let threads: u32 = parts.next().unwrap().parse().unwrap();
    let memory_mb: u64 = parts.next().unwrap().parse().unwrap();
    assert_eq!(
        threads,
        oxo_flow_core::executor::process::detect_system_threads(),
        "the budget must not raise the thread ceiling above the host"
    );
    assert!(
        memory_mb < 1000 * 1024,
        "the budget must not replace host memory detection: {memory_mb} MB"
    );
    assert!(memory_mb > 0);
}

/// Issue #1080 R2: `[resource_budget] max_threads` caps local runs — the
/// budget travels with the workflow instead of an external wrapper.
#[test]
fn cli_run_resource_budget_caps_local_threads() {
    let dir = tempfile::tempdir().unwrap();
    let ok_workflow = dir.path().join("ok.oxoflow");
    fs::write(
        &ok_workflow,
        r#"
[workflow]
name = "budget-ok"

[resource_budget]
max_threads = 8

[[rules]]
name = "r"
threads = 4
output = ["ok.txt"]
shell = "echo ok > ok.txt"
"#,
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", ok_workflow.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("[resource_budget] max_threads = 8 caps this local run"),
        "expected the local-cap notice, got: {stderr}"
    );

    let capped = dir.path().join("capped.oxoflow");
    fs::write(
        &capped,
        r#"
[workflow]
name = "budget-capped"

[resource_budget]
max_threads = 2

[[rules]]
name = "r"
threads = 4
output = ["capped.txt"]
shell = "echo capped > capped.txt"
"#,
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", capped.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "a rule above the budget must fail");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("thread cap is 2") && stderr.contains("[resource_budget] max_threads"),
        "the fast-fail must name the workflow budget: {stderr}"
    );
    assert!(
        !dir.path().join("capped.txt").exists(),
        "no rule may run before the budget fast-fail"
    );
}

/// Issue #1080 R2: the budget's memory cap applies locally, and an
/// unreadable cap is an error rather than "no cap".
#[test]
fn cli_run_resource_budget_caps_local_memory_and_rejects_bad_values() {
    let dir = tempfile::tempdir().unwrap();
    let over = dir.path().join("over.oxoflow");
    fs::write(
        &over,
        r#"
[workflow]
name = "budget-mem"

[resource_budget]
max_memory = "16M"

[[rules]]
name = "r"
memory = "1G"
output = ["over.txt"]
shell = "echo over > over.txt"
"#,
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", over.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "a 1G rule under a 16M cap must fail");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("memory cap is 16MB") && stderr.contains("[resource_budget] max_memory"),
        "the fast-fail must name the workflow budget: {stderr}"
    );

    let bad = dir.path().join("bad.oxoflow");
    fs::write(
        &bad,
        r#"
[workflow]
name = "budget-bad"

[resource_budget]
max_memory = "lots"

[[rules]]
name = "r"
output = ["bad.txt"]
shell = "echo bad > bad.txt"
"#,
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["run", bad.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "an unreadable cap must be an error");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("[resource_budget] max_memory = 'lots'")
            && stderr.contains("not a memory figure"),
        "expected the parse error, got: {stderr}"
    );
}

/// Issue #1080 R2: dry-run surfaces the local caps and uses them for its
/// `-j` suggestion.
#[test]
fn cli_dry_run_shows_local_resource_budget_caps() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("budget.oxoflow");
    fs::write(
        &workflow,
        r#"
[workflow]
name = "budget-preview"

[resource_budget]
max_threads = 8

[[rules]]
name = "r"
threads = 4
output = ["preview.txt"]
shell = "echo preview > preview.txt"
"#,
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["dry-run", workflow.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("local caps from [resource_budget]: max_threads = 8"),
        "expected the dry-run budget line, got: {stderr}"
    );
}

/// Issue #1080 review finding: the oversubscription estimate must use the
/// SCHEDULED subgraph's waves, not the whole DAG's widest wave × global
/// heaviest rule. A targeted chain of 2-thread rules next to a wide set of
/// unrelated 1-thread rules must not be reported as saturating.
#[test]
fn targeted_runs_do_not_borrow_parallelism_from_unrelated_rules() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("shape.oxoflow");
    let mut toml = String::from("[workflow]\nname = \"shape\"\n\n");
    for i in 0..4 {
        let dep = if i == 0 {
            String::new()
        } else {
            format!("depends_on = [\"c{}\"]\n", i - 1)
        };
        toml.push_str(&format!(
            "[[rules]]\nname = \"c{i}\"\n{dep}threads = 2\noutput = [\"c{i}.txt\"]\n\
             shell = \"echo c{i} > c{i}.txt\"\n\n"
        ));
    }
    for i in 0..20 {
        toml.push_str(&format!(
            "[[rules]]\nname = \"q{i}\"\nthreads = 1\noutput = [\"q{i}.txt\"]\n\
             shell = \"echo q{i} > q{i}.txt\"\n\n"
        ));
    }
    fs::write(&workflow, toml).unwrap();

    let out = oxo_flow_cmd_without_rust_log()
        .args([
            "run",
            workflow.to_str().unwrap(),
            "-t",
            "c3",
            "-j",
            "8",
            "--rerun",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if oxo_flow_core::executor::process::detect_system_threads() >= 4 {
        assert!(
            !stderr.contains("planned thread demand"),
            "a sequential targeted chain must not inherit the wide unrelated wave: {stderr}"
        );
    }
}

/// Issue #1080 review findings: `dry-run` must reject an infeasible budget
/// like `run`, and `validate` must reject an unexecutable (zero) cap.
#[test]
fn dry_run_and_validate_reject_unexecutable_budgets() {
    let dir = tempfile::tempdir().unwrap();
    let infeasible = dir.path().join("infeasible.oxoflow");
    fs::write(
        &infeasible,
        r#"
[workflow]
name = "infeasible"

[resource_budget]
max_threads = 2

[[rules]]
name = "r"
threads = 4
output = ["r.txt"]
shell = "echo r > r.txt"
"#,
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["dry-run", infeasible.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "dry-run must not recommend a plan run rejects"
    );
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("thread cap is 2"),
        "dry-run must fast-fail with the budget breach: {stderr}"
    );

    let zero = dir.path().join("zero.oxoflow");
    fs::write(
        &zero,
        r#"
[workflow]
name = "zero"

[resource_budget]
max_threads = 0

[[rules]]
name = "r"
output = ["z.txt"]
shell = "echo z > z.txt"
"#,
    )
    .unwrap();
    let out = oxo_flow_cmd()
        .args(["validate", zero.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "validate must reject a zero cap");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("max_threads = 0"),
        "validate must name the unexecutable cap: {stderr}"
    );
}

/// Audit C6: a consumer that closed stdout must terminate the CLI quietly via
/// SIGPIPE (the Unix convention), not panic through `println!`'s EPIPE
/// ("failed printing to stdout", exit 101). A pre-closed socket is used so
/// the very first write hits the dead end deterministically.
#[cfg(unix)]
#[test]
fn closed_stdout_reader_terminates_by_sigpipe_not_panic() {
    use std::os::fd::OwnedFd;
    use std::os::unix::process::ExitStatusExt as _;

    let (writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
    drop(reader);
    let stdout: OwnedFd = writer.into();

    let status = std::process::Command::new(workspace_bin("oxo-flow"))
        .args(["knowledge", "search", "samtools", "--format", "text"])
        .stdout(std::process::Stdio::from(stdout))
        .stderr(std::process::Stdio::null())
        .status()
        .expect("spawn oxo-flow");

    assert_ne!(
        status.code(),
        Some(101),
        "broken stdout must not panic (exit 101): {status:?}"
    );
    assert_eq!(
        status.signal(),
        Some(13),
        "the default SIGPIPE disposition must terminate the process: {status:?}"
    );
}

/// Audit C10: a FRESH run (no prior checkpoint) must not claim the
/// checkpoint "predates config tracking" — the baseline is being created
/// for the first time. Only a checkpoint that already recorded work earns
/// that note (core unit tests cover the legacy branch).
#[test]
fn fresh_run_does_not_report_a_pretracking_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "fresh"

[[rules]]
name = "one"
output = ["out.txt"]
shell = "echo one > out.txt"
"#,
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["run", "wf.oxoflow"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "run failed: {out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("predates config tracking"),
        "a first run has no stale checkpoint to announce: {stderr}"
    );
}

/// Audit C13: the documented "one JSON document on every exit path" contract
/// for `run` / `dry-run` must hold for the two shapes that used to emit zero
/// bytes: the `--apply-patch`/`--ai-recover` conflict (checked before the
/// summary guard existed) and an unknown trailing `--flag` that swallowed a
/// later `--json` into the override capture.
#[test]
fn run_and_dry_run_json_failures_always_emit_one_document() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "json-failures"

[[rules]]
name = "one"
output = ["out.txt"]
shell = "echo one > out.txt"
"#,
    )
    .unwrap();

    let cases: Vec<(Vec<&str>, &str)> = vec![
        (
            vec![
                "run",
                "wf.oxoflow",
                "--apply-patch",
                "patch.json",
                "--ai-recover",
                "--json",
            ],
            "run",
        ),
        (
            vec!["run", "wf.oxoflow", "--bogus", "value", "--json"],
            "run",
        ),
        (
            vec!["dry-run", "wf.oxoflow", "--bogus", "value", "--json"],
            "dry-run",
        ),
    ];

    for (args, command) in cases {
        let out = oxo_flow_cmd()
            .args(&args)
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(!out.status.success(), "{args:?} must fail, got: {out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !stdout.trim().is_empty(),
            "{args:?} exited with zero stdout under --json"
        );
        let parsed: serde_json::Value = serde_json::from_str(&stdout)
            .unwrap_or_else(|e| panic!("{args:?} stdout is not one JSON document: {e}\n{stdout}"));
        assert_eq!(
            parsed["command"],
            serde_json::json!(command),
            "{args:?}: {parsed}"
        );
    }
}

// ─── Eighth-round review: readiness and manifest alias parity (issue #1668) ──

#[test]
fn cli_samples_ready_treats_trailing_slash_literal_dirs_as_available() {
    for (label, input) in [("literal-dir", "qc[1]/"), ("sample-dir", "qc[1]/{sample}/")] {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("qc[1]/S1")).unwrap();
        fs::write(dir.path().join("qc[1]/S1/in.txt"), b"data").unwrap();
        let wf = dir.path().join("trailing_dir_ready.oxoflow");
        fs::write(
            &wf,
            format!(
                "[workflow]\nname = \"trailing-dir-ready\"\nversion = \"1.0.0\"\n\n\
                 [[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n\n\
                 [[rules]]\nname = \"qc\"\ninput = [\"{input}\"]\n\
                 output = [\"out/{{sample}}.txt\"]\n\
                 shell = \"mkdir -p out && echo ran > out/{{sample}}.txt\"\n"
            ),
        )
        .unwrap();

        let validate = oxo_flow_cmd()
            .args(["validate", "--json", wf.to_str().unwrap()])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            validate.status.success(),
            "{label}: validate failed:\n{}",
            String::from_utf8_lossy(&validate.stderr)
        );
        let validate_doc: serde_json::Value =
            serde_json::from_slice(&validate.stdout).expect("validate JSON");
        assert_eq!(
            validate_doc["missing_inputs"],
            serde_json::json!([]),
            "{label}: {validate_doc}"
        );

        let dry = oxo_flow_cmd()
            .args(["dry-run", wf.to_str().unwrap(), "--json"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            dry.status.success(),
            "{label}: dry-run failed:\n{}",
            String::from_utf8_lossy(&dry.stderr)
        );
        let dry_doc: serde_json::Value = serde_json::from_slice(&dry.stdout).expect("dry-run JSON");
        assert_eq!(
            dry_doc["runnable"],
            serde_json::json!(true),
            "{label}: {dry_doc}"
        );
        assert_eq!(
            dry_doc["missing_inputs"],
            serde_json::json!([]),
            "{label}: {dry_doc}"
        );
        assert_eq!(dry_doc["samples"]["total"], 1, "{label}: {dry_doc}");
        assert_eq!(dry_doc["samples"]["ready"], 1, "{label}: {dry_doc}");
        assert_eq!(dry_doc["samples"]["waiting_count"], 0, "{label}: {dry_doc}");

        let ready_dry = oxo_flow_cmd()
            .args([
                "dry-run",
                wf.to_str().unwrap(),
                "--samples",
                "ready",
                "--json",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            ready_dry.status.success(),
            "{label}: dry-run --samples ready failed:\n{}",
            String::from_utf8_lossy(&ready_dry.stderr)
        );
        let ready_doc: serde_json::Value =
            serde_json::from_slice(&ready_dry.stdout).expect("dry-run --samples ready JSON");
        assert_eq!(ready_doc["samples"]["ready"], 1, "{label}: {ready_doc}");
        assert_eq!(
            ready_doc["samples"]["waiting_count"], 0,
            "{label}: {ready_doc}"
        );

        let human = oxo_flow_cmd()
            .args(["dry-run", wf.to_str().unwrap()])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            human.status.success(),
            "{label}: human dry-run failed:\n{}",
            String::from_utf8_lossy(&human.stderr)
        );
        let human_err = String::from_utf8_lossy(&human.stderr);
        assert!(
            human_err.contains("Sample readiness: 1/1 complete"),
            "{label}: human readiness must report the sample ready:\n{human_err}"
        );

        let ready_run = oxo_flow_cmd()
            .args(["run", wf.to_str().unwrap(), "--samples", "ready"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            ready_run.status.success(),
            "{label}: run --samples ready failed:\n{}",
            String::from_utf8_lossy(&ready_run.stderr)
        );
        assert!(
            dir.path().join("out/S1.txt").exists(),
            "{label}: ready sample must execute"
        );
    }
}

#[cfg(unix)]
#[test]
fn cli_recursive_glob_alias_manifest_change_invalidates() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("data/aaa")).unwrap();
    fs::write(dir.path().join("data/aaa/f.txt"), "one\n").unwrap();
    std::os::unix::fs::symlink("aaa", dir.path().join("data/zzz")).unwrap();
    let wf = dir.path().join("alias_manifest.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"alias-manifest\"\n\n\
         [[rules]]\nname = \"gather\"\ninput = [\"data/zzz/**/*.txt\"]\n\
         output = [\"out.txt\"]\n\
         shell = \"cat data/zzz/f.txt > out.txt\"\n",
    )
    .unwrap();
    let run = |tag: &str| {
        let out = oxo_flow_cmd()
            .args(["run", wf.to_str().unwrap()])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{tag} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stderr).into_owned()
    };

    let _ = run("run1");
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "one\n"
    );
    let stderr2 = run("run2");
    assert!(
        stderr2.contains("1 skipped"),
        "unchanged alias input must skip: {stderr2}"
    );

    fs::write(dir.path().join("data/aaa/f.txt"), "two\n").unwrap();
    let stderr3 = run("run3");
    assert!(
        stderr3.contains("input changes invalidated"),
        "alias target change must invalidate through data/zzz: {stderr3}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "two\n"
    );
}
