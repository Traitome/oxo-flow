//! Phase-1 regression tests for issue #74 — `cluster submit` honesty.
//!
//! 1. Wildcards expand into one script per rule *instance*, with the same
//!    instance names `run` produces.
//! 2. The dependency wrapper captures a bare scheduler job id instead of
//!    chaining raw submit output into `--dependency=afterok:`.
//! 3. `--walltime` / `--extra-arg` reach the generated directives.

mod common;
use common::workspace_bin;

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;

const SCATTER: &str = r#"
[workflow]
name = "scatter"

[[sample_groups]]
name = "batch"
samples = ["S1", "S2", "S3"]

[[rules]]
name = "align"
input = ["data/{sample}.fq"]
output = ["aln/{sample}.bam"]
shell = "mkdir -p aln && cp data/{sample}.fq aln/{sample}.bam"

[[rules]]
name = "stats"
input = ["aln/{sample}.bam"]
output = ["stats/{sample}.txt"]
shell = "mkdir -p stats && wc -l aln/{sample}.bam > stats/{sample}.txt"
"#;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mock-scheduler")
}

fn write_scatter(dir: &Path) {
    std::fs::write(dir.join("wf.oxoflow"), SCATTER).unwrap();
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    for s in ["S1", "S2", "S3"] {
        std::fs::write(data.join(format!("{s}.fq")), format!(">{s}\nACGT\n")).unwrap();
    }
}

/// Two rules with one dependency edge (issue #1652).
fn write_dependency_chain(dir: &Path) {
    std::fs::write(
        dir.join("wf.oxoflow"),
        r#"[workflow]
name = "chain"

[[rules]]
name = "align"
output = ["aln/out.bam"]
shell = "mkdir -p aln && echo aligned > aln/out.bam"

[[rules]]
name = "stats"
input = ["aln/out.bam"]
output = ["stats/out.txt"]
shell = "mkdir -p stats && wc -l aln/out.bam > stats/out.txt"
"#,
    )
    .unwrap();
}

/// A flat single-rule plan with no dependency edges (issue #1652).
fn write_flat_plan(dir: &Path) {
    std::fs::write(
        dir.join("wf.oxoflow"),
        r#"[workflow]
name = "flat"

[[rules]]
name = "align"
output = ["out/aln.txt"]
shell = "mkdir -p out && echo aligned > out/aln.txt"
"#,
    )
    .unwrap();
}

fn submit(dir: &Path, extra: &[&str]) -> PathBuf {
    submit_with_backend(dir, "slurm", extra)
}

fn submit_with_backend(dir: &Path, backend: &str, extra: &[&str]) -> PathBuf {
    let out_dir = dir.join("cluster_scripts");
    let mut args: Vec<&str> = vec!["cluster", "submit", "wf.oxoflow", "-b", backend];
    args.extend_from_slice(extra);
    let status = StdCommand::new(workspace_bin("oxo-flow"))
        .args(&args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "cluster submit failed");
    out_dir
}

#[test]
fn cluster_submit_expands_wildcards_into_per_instance_scripts() {
    let dir = tempfile::tempdir().unwrap();
    write_scatter(dir.path());
    let out_dir = submit(dir.path(), &["--with-dependencies"]);

    // Two template rules × three samples = six scripts (plus submit.sh).
    let mut scripts: Vec<String> = std::fs::read_dir(&out_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != "submit.sh")
        .collect();
    scripts.sort();
    assert_eq!(
        scripts,
        vec![
            "align_batch_S1.sh",
            "align_batch_S2.sh",
            "align_batch_S3.sh",
            "stats_batch_S1.sh",
            "stats_batch_S2.sh",
            "stats_batch_S3.sh",
        ],
        "expected one script per rule instance"
    );

    // No unexpanded placeholder survives into a submitted script.
    for name in &scripts {
        let body = std::fs::read_to_string(out_dir.join(name)).unwrap();
        assert!(
            !body.contains("{sample}"),
            "unexpanded {{sample}} in {name}:\n{body}"
        );
    }
    let s1 = std::fs::read_to_string(out_dir.join("align_batch_S1.sh")).unwrap();
    assert!(s1.contains("cp data/S1.fq aln/S1.bam"), "got:\n{s1}");

    // Dependencies chain per sample, not across samples.
    let wrapper = std::fs::read_to_string(out_dir.join("submit.sh")).unwrap();
    assert!(
        wrapper.contains(
            "JOB_IDS[stats_batch_S2]=$(oxo_submit --dependency=afterok:${JOB_IDS[align_batch_S2]}"
        ),
        "per-sample dependency chain missing:\n{wrapper}"
    );
    assert!(
        !wrapper.contains("afterok:${JOB_IDS[align_batch_S1]}:${JOB_IDS[align_batch_S2]}"),
        "stats must not wait on every sample's align:\n{wrapper}"
    );
}

/// Issue #371: when an `--extra-arg` makes the whole chain a pair of
/// straight arrays with the same range, the wrapper chains element-wise
/// via `aftercorr` instead of the ready-batch `afterok`.
#[test]
fn straight_array_chains_go_elementwise_with_aftercorr() {
    let dir = tempfile::tempdir().unwrap();
    write_scatter(dir.path());
    let out_dir = submit(
        dir.path(),
        &["--with-dependencies", "--extra-arg", "--array=1-3"],
    );
    let wrapper = std::fs::read_to_string(out_dir.join("submit.sh")).unwrap();

    assert!(
        wrapper.contains(
            "JOB_IDS[stats_batch_S2]=$(oxo_submit --dependency=aftercorr:${JOB_IDS[align_batch_S2]}"
        ),
        "matching straight arrays must chain element-wise:\n{wrapper}"
    );
    assert!(
        !wrapper.contains("--dependency=afterok:"),
        "no ready-batch dependency may remain once every pair is array-array:\n{wrapper}"
    );

    // The generated scripts really carry the array directive the decision
    // was made from — and the mock scheduler honours that exact shape.
    let body = std::fs::read_to_string(out_dir.join("align_batch_S1.sh")).unwrap();
    assert!(body.contains("#SBATCH --array=1-3"), "got:\n{body}");

    // Live run through the mock scheduler: both arrays fan out into
    // per-element jobs (6 align elements + 6 stats elements), and the
    // wrapper still submits exactly six times.
    let probe = StdCommand::new("bash")
        .args(["-c", "declare -A a"])
        .output()
        .unwrap();
    if !probe.status.success() {
        eprintln!("skipping live wrapper run: bash on PATH is too old for associative arrays");
        return;
    }
    let scheduler_state = dir.path().join("scheduler-state");
    std::fs::create_dir_all(&scheduler_state).unwrap();
    let path = format!(
        "{}:{}",
        fixtures_dir().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = StdCommand::new("bash")
        .arg(out_dir.join("submit.sh"))
        .current_dir(dir.path())
        .env("PATH", path)
        .env("MOCK_SCHEDULER_DIR", &scheduler_state)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "wrapper failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        stdout.matches("as job ID:").count(),
        6,
        "six array submissions (one per rule instance):\n{stdout}"
    );
    // Six array submissions (3 align + 3 stats instances) × 3 elements each.
    let elements = std::fs::read_dir(scheduler_state.join("jobs"))
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains('_')
        })
        .count();
    assert_eq!(elements, 18, "both chains must fan out element-wise");
}

/// The instance names `cluster submit` writes must match the ones `run`
/// plans — phase 2 keys its run directory off them.
#[test]
fn cluster_submit_instance_names_match_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    write_scatter(dir.path());
    let out_dir = submit(dir.path(), &[]);

    let preview = StdCommand::new(workspace_bin("oxo-flow"))
        .args(["dry-run", "wf.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let preview = String::from_utf8_lossy(&preview.stdout).into_owned()
        + &String::from_utf8_lossy(&preview.stderr);

    for name in ["align_batch_S1", "stats_batch_S3"] {
        assert!(
            out_dir.join(format!("{name}.sh")).exists(),
            "cluster submit did not write {name}.sh"
        );
        assert!(
            preview.contains(name),
            "dry-run does not plan '{name}':\n{preview}"
        );
    }
}

#[test]
fn submit_wrapper_captures_bare_job_ids() {
    let dir = tempfile::tempdir().unwrap();
    write_scatter(dir.path());
    let out_dir = submit(dir.path(), &["--with-dependencies"]);
    let wrapper = std::fs::read_to_string(out_dir.join("submit.sh")).unwrap();

    // SLURM needs --parsable: plain `sbatch` prints "Submitted batch job N",
    // which chained into --dependency=afterok: as a whole sentence.
    assert!(
        wrapper.contains("sbatch --parsable"),
        "wrapper must submit with --parsable:\n{wrapper}"
    );
    // Every per-rule capture goes through the helper. The old shape —
    // `JOB_IDS[align]=$(sbatch script.sh)` — put a whole sentence in the
    // next rule's --dependency flag.
    assert!(
        !wrapper.contains("]=$(sbatch"),
        "no raw sbatch capture may remain:\n{wrapper}"
    );
    assert_eq!(
        wrapper.matches("=$(oxo_submit").count(),
        6,
        "every rule instance must submit through the helper:\n{wrapper}"
    );

    // The generated wrapper tracks ids in `declare -A`, which needs bash 4+;
    // macOS ships bash 3.2 at /bin/bash. Skip only the live execution on such
    // hosts — the static assertions above and the `bash -n` syntax check in
    // the sibling test still pin the wrapper, and CI's bash 5 runs this path.
    let probe = StdCommand::new("bash")
        .args(["-c", "declare -A a"])
        .output()
        .unwrap();
    if !probe.status.success() {
        eprintln!("skipping live wrapper run: bash on PATH is too old for associative arrays");
        return;
    }

    // End-to-end through the mock scheduler: the wrapper is valid bash and
    // every rule reports a bare numeric id. NOTE: the mock's `sbatch` prints
    // its sentence to stderr and a bare id to stdout, so this run alone would
    // still pass without --parsable — the static assertions above are what
    // pin that. This case covers wrapper syntax and id capture.
    let scheduler_state = dir.path().join("scheduler-state");
    std::fs::create_dir_all(&scheduler_state).unwrap();
    let path = format!(
        "{}:{}",
        fixtures_dir().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = StdCommand::new("bash")
        .arg(out_dir.join("submit.sh"))
        .current_dir(dir.path())
        .env("PATH", path)
        .env("MOCK_SCHEDULER_DIR", &scheduler_state)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "wrapper failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let submitted: Vec<&str> = stdout
        .lines()
        .filter(|l| l.contains("as job ID:"))
        .collect();
    assert_eq!(submitted.len(), 6, "expected six submissions:\n{stdout}");
    for line in submitted {
        let id = line.rsplit("job ID:").next().unwrap().trim();
        assert!(
            !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()),
            "job id is not bare digits in line '{line}'"
        );
    }
}

/// Each backend gets its own id-capture body; all four must be valid bash
/// and use that scheduler's submit command.
#[test]
fn submit_wrapper_is_valid_bash_for_every_backend() {
    for (backend, submit_cmd) in [
        ("slurm", "sbatch --parsable"),
        ("pbs", "qsub"),
        ("sge", "qsub"),
        ("lsf", "bsub"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write_scatter(dir.path());
        let out_dir = submit_with_backend(dir.path(), backend, &["--with-dependencies"]);
        let wrapper_path = out_dir.join("submit.sh");
        let wrapper = std::fs::read_to_string(&wrapper_path).unwrap();
        assert!(
            wrapper.contains(submit_cmd),
            "{backend} wrapper must submit with '{submit_cmd}':\n{wrapper}"
        );

        let syntax = StdCommand::new("bash")
            .arg("-n")
            .arg(&wrapper_path)
            .output()
            .unwrap();
        assert!(
            syntax.status.success(),
            "{backend} wrapper is not valid bash: {}",
            String::from_utf8_lossy(&syntax.stderr)
        );
    }
}

#[test]
fn cluster_submit_surfaces_walltime_and_extra_args() {
    let dir = tempfile::tempdir().unwrap();
    write_scatter(dir.path());
    let out_dir = submit(
        dir.path(),
        &[
            "-q",
            "compute",
            "--walltime",
            "24h",
            "--extra-arg",
            "--exclusive",
            "--extra-arg",
            "--constraint=haswell",
        ],
    );
    let body = std::fs::read_to_string(out_dir.join("align_batch_S1.sh")).unwrap();

    // Duration strings convert; `HH:MM:SS` would pass through as-is.
    assert!(body.contains("#SBATCH --time=1-00:00:00"), "got:\n{body}");
    assert!(body.contains("#SBATCH --partition=compute"), "got:\n{body}");
    assert!(body.contains("#SBATCH --exclusive"), "got:\n{body}");
    assert!(
        body.contains("#SBATCH --constraint=haswell"),
        "repeated --extra-arg must all land:\n{body}"
    );
}

const SENSITIVE_WORKFLOW: &str = r#"
[workflow]
name = "sensitive"

[config]
api_token = { default = "SENTINEL-SECRET-TOKEN-42", sensitive = true }

[[rules]]
name = "call"
output = ["out.txt"]
shell = "echo {config.api_token} > out.txt"
"#;

/// Sentinel regression (issue #1120 / ledger RB-12): `cluster submit` renders
/// the same cloud job bodies the live run path does, so it must route
/// `sensitive = true` values out of them too. On the pre-fix tree the literal
/// appears in every generated manifest (independent review D1).
#[test]
fn cluster_submit_cloud_manifests_never_carry_sensitive_literals() {
    for backend in ["kubernetes", "aws-batch", "gcp-batch"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("wf.oxoflow"), SENSITIVE_WORKFLOW).unwrap();
        let out_dir = submit_with_backend(dir.path(), backend, &[]);

        let mut inspected = 0;
        for entry in std::fs::read_dir(&out_dir).unwrap() {
            let path = entry.unwrap().path();
            if !path.is_file() {
                continue;
            }
            let body = std::fs::read_to_string(&path).unwrap();
            inspected += 1;
            assert!(
                !body.contains("SENTINEL-SECRET-TOKEN-42"),
                "{backend}: sensitive literal leaked into {}:\n{body}",
                path.display()
            );
            assert!(
                body.contains("OXO_FLOW_SENSITIVE_0"),
                "{backend}: routed reference missing from {}:\n{body}",
                path.display()
            );
        }
        assert!(inspected > 0, "{backend}: no artifact was generated");
    }
}

/// Issue #1486 D3: the Tencent Batch API (`2017-03-12`) has no GPU field, so
/// a submission declaring one must warn instead of silently dropping the
/// requirement — and must not invent a payload field for it either.
#[test]
fn tencent_batch_gpu_declaration_warns_about_the_unmapped_field() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "tencent-gpu"

[[rules]]
name = "train"
output = ["model.pt"]
shell = "echo trained > model.pt"

[rules.resources]
gpu = 1
"#,
    )
    .unwrap();

    let out = StdCommand::new(workspace_bin("oxo-flow"))
        .args([
            "cluster",
            "submit",
            "wf.oxoflow",
            "-b",
            "tencent-batch",
            "-q",
            "ap-shanghai-5",
            "-a",
            "img-ubuntu22",
            "--dry-run",
            "-o",
            "cluster_scripts",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("Tencent Batch has no GPU field"),
        "the GPU omission must be loud:\n{stderr}"
    );

    let payload =
        std::fs::read_to_string(dir.path().join("cluster_scripts/train.json")).expect("payload");
    assert!(
        !payload.to_ascii_lowercase().contains("gpu"),
        "the payload must not invent a GPU field:\n{payload}"
    );
}

/// Issue #1486 review finding 2: LSF renders `-gpu` from `resources.gpu`
/// only, so a `gpu_spec`-only rule must warn at submission and must not
/// fabricate a directive (otherwise the job silently runs CPU-only).
#[test]
fn lsf_gpu_spec_only_warns_and_renders_no_gpu_directive() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "lsf-gpu-spec"

[[rules]]
name = "train"
output = ["model.pt"]
shell = "echo trained > model.pt"

[rules.resources.gpu_spec]
count = 2
model = "a100"
"#,
    )
    .unwrap();

    let out = StdCommand::new(workspace_bin("oxo-flow"))
        .args([
            "cluster",
            "submit",
            "wf.oxoflow",
            "-b",
            "lsf",
            "--dry-run",
            "-o",
            "cluster_scripts",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("LSF maps only resources.gpu"),
        "a gpu_spec-only LSF submission must warn instead of running CPU-only:\n{stderr}"
    );

    let script =
        std::fs::read_to_string(dir.path().join("cluster_scripts/train.sh")).expect("script");
    assert!(
        !script.contains("#BSUB -gpu"),
        "LSF has no gpu_spec mapping — no directive may be invented:\n{script}"
    );

    // The mapping still works through the simple field.
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "lsf-gpu"

[[rules]]
name = "train"
output = ["model.pt"]
shell = "echo trained > model.pt"

[rules.resources]
gpu = 2
"#,
    )
    .unwrap();
    let out = StdCommand::new(workspace_bin("oxo-flow"))
        .args([
            "cluster",
            "submit",
            "wf.oxoflow",
            "-b",
            "lsf",
            "--dry-run",
            "-o",
            "cluster_scripts_gpu",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cluster submit failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let script =
        std::fs::read_to_string(dir.path().join("cluster_scripts_gpu/train.sh")).expect("script");
    assert!(
        script.contains("#BSUB -gpu \"num=2\""),
        "resources.gpu must map to LSF:\n{script}"
    );
}

/// Run `cluster submit` without asserting success, returning the output.
fn submit_raw(dir: &Path, extra: &[&str]) -> std::process::Output {
    submit_raw_with_backend(dir, "slurm", extra)
}

fn submit_raw_with_backend(dir: &Path, backend: &str, extra: &[&str]) -> std::process::Output {
    let mut args: Vec<&str> = vec!["cluster", "submit", "wf.oxoflow", "-b", backend];
    args.extend_from_slice(extra);
    StdCommand::new(workspace_bin("oxo-flow"))
        .args(&args)
        .current_dir(dir)
        .output()
        .unwrap()
}

#[test]
fn dependency_chain_normal_submit_warns_flat_hint_ignores_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    write_dependency_chain(dir.path());
    let out = submit_raw(dir.path(), &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("Warning: this plan has rule dependencies"),
        "must warn that the flat command ignores ordering:\n{stderr}"
    );
    assert!(
        stderr.contains("Recommended: re-run with --with-dependencies"),
        "must recommend --with-dependencies:\n{stderr}"
    );
    assert!(
        stderr.contains("bash cluster_scripts/submit.sh"),
        "must show the wrapper command:\n{stderr}"
    );
    assert!(
        stderr.contains("Manual submit (ignores dependencies):"),
        "the manual flat command must be labelled:\n{stderr}"
    );
    assert!(
        stderr.contains("sbatch --parsable cluster_scripts/*.sh"),
        "the manual command remains available:\n{stderr}"
    );
    assert!(
        !stderr.contains("  Submit with: sbatch --parsable"),
        "the flat glob must not be presented as the unqualified next step:\n{stderr}"
    );
    assert!(!dir.path().join("cluster_scripts/submit.sh").exists());
}

#[test]
fn dependency_chain_with_dependencies_keeps_wrapper_as_primary() {
    let dir = tempfile::tempdir().unwrap();
    write_dependency_chain(dir.path());
    let out = submit_raw(dir.path(), &["--with-dependencies"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("Submit with: bash cluster_scripts/submit.sh"),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "Or manually (ignores dependency ordering): sbatch --parsable \
             cluster_scripts/*.sh"
        ),
        "{stderr}"
    );
    assert!(
        !stderr.contains("Recommended: re-run with --with-dependencies"),
        "the wrapper was already requested:\n{stderr}"
    );
    assert!(
        !stderr.contains("Or manually: sbatch"),
        "the manual fallback must stay qualified:\n{stderr}"
    );
    assert!(dir.path().join("cluster_scripts/submit.sh").exists());
}

#[test]
fn dependency_chain_dry_run_explains_how_to_generate_submit_sh() {
    let dir = tempfile::tempdir().unwrap();
    write_dependency_chain(dir.path());
    let out = submit_raw(dir.path(), &["--dry-run"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains(
            "DRY-RUN: this plan has rule dependencies; the manual command below \
             ignores dependency ordering."
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "Recommended: re-run without --dry-run and with --with-dependencies \
             to generate a dependency-aware submit.sh, then submit with:"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains("    bash cluster_scripts/submit.sh"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Manual submit (ignores dependencies):"),
        "{stderr}"
    );
    assert!(
        stderr.contains("    sbatch --parsable cluster_scripts/*.sh"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("DRY-RUN: review the scripts, then submit with:"),
        "dry-run must not lead with the flat submit command:\n{stderr}"
    );
    assert_eq!(
        stderr.matches("submit with:").count(),
        1,
        "only the wrapper instruction says submit with:\n{stderr}"
    );
    assert!(
        !stderr.contains("  Submit with: sbatch --parsable"),
        "{stderr}"
    );
    assert!(!dir.path().join("cluster_scripts/submit.sh").exists());

    // Even when --with-dependencies is passed, dry-run omits submit.sh but
    // names the flag to keep on the real run, still with one submit-with.
    let out = submit_raw(dir.path(), &["--dry-run", "--with-dependencies"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains(
            "Recommended: submit.sh is omitted in --dry-run; re-run without \
             --dry-run (keeping --with-dependencies), then submit with:"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains("Manual submit (ignores dependencies):"),
        "{stderr}"
    );
    assert!(
        stderr.contains("    bash cluster_scripts/submit.sh"),
        "{stderr}"
    );
    assert!(
        stderr.contains("    sbatch --parsable cluster_scripts/*.sh"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("DRY-RUN: review the scripts, then submit with:"),
        "{stderr}"
    );
    assert_eq!(
        stderr.matches("submit with:").count(),
        1,
        "no second submit-with command:\n{stderr}"
    );
    assert!(
        !stderr.contains("  Submit with: sbatch --parsable"),
        "{stderr}"
    );
    assert!(!dir.path().join("cluster_scripts/submit.sh").exists());
}

#[test]
fn flat_plan_submit_hints_stay_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    write_flat_plan(dir.path());

    let out = submit_raw(dir.path(), &["-o", "flat_normal"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("  Submit with: sbatch --parsable flat_normal/*.sh"),
        "{stderr}"
    );
    assert!(!stderr.contains("Warning:"), "{stderr}");
    assert!(!stderr.contains("--with-dependencies"), "{stderr}");

    let out = submit_raw(dir.path(), &["--dry-run", "-o", "flat_dry"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains(
            "  DRY-RUN: review the scripts, then submit with:\n    \
             sbatch --parsable flat_dry/*.sh"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains("Warning:"), "{stderr}");
    assert!(!stderr.contains("--with-dependencies"), "{stderr}");

    let out = submit_raw(dir.path(), &["--with-dependencies", "-o", "flat_deps"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("Submit with: bash flat_deps/submit.sh"),
        "{stderr}"
    );
    assert!(
        stderr.contains("  Or manually: sbatch --parsable flat_deps/*.sh"),
        "{stderr}"
    );
    assert!(!stderr.contains("ignores dependency"), "{stderr}");
}

#[test]
fn dependency_chain_cloud_hints_recommend_run_profile_and_label_wrapper() {
    let dir = tempfile::tempdir().unwrap();
    write_dependency_chain(dir.path());

    let out = submit_raw_with_backend(dir.path(), "kubernetes", &["--dry-run", "-o", "k8s_dry"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains(
            "DRY-RUN: this plan has rule dependencies; the manual command below \
             ignores dependency ordering."
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "Recommended: use `oxo-flow run --profile <NAME>` for dependency-ordered \
             execution"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "to write submit.sh instead, re-run without --dry-run and with \
             --with-dependencies"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains("the generated submit.sh for kubernetes does not wire job dependencies"),
        "{stderr}"
    );
    assert!(
        stderr.contains("immediately (in plan order) without dependency links"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Manual submit (ignores dependencies):"),
        "{stderr}"
    );
    assert!(
        stderr.contains("    kubectl create -f k8s_dry/*.json"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("DRY-RUN: review the scripts, then submit with:"),
        "{stderr}"
    );
    assert!(!stderr.contains("no scheduler dependency flag"), "{stderr}");
    assert!(
        !stderr.contains("dependency-aware"),
        "a cloud wrapper must not be sold as dependency-aware:\n{stderr}"
    );
    assert!(!dir.path().join("k8s_dry/submit.sh").exists());

    let out = submit_raw_with_backend(
        dir.path(),
        "kubernetes",
        &["--dry-run", "--with-dependencies", "-o", "k8s_dry_flag"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("submit.sh is omitted in --dry-run"),
        "{stderr}"
    );
    assert!(
        stderr.contains("(keeping --with-dependencies) to write it"),
        "{stderr}"
    );
    assert!(
        stderr.contains("the generated submit.sh for kubernetes does not wire job dependencies"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Manual submit (ignores dependencies):"),
        "{stderr}"
    );
    assert_eq!(
        stderr.matches("submit with:").count(),
        0,
        "cloud dry-run must not emit a submit-with command:\n{stderr}"
    );
    assert!(!dir.path().join("k8s_dry_flag/submit.sh").exists());

    let out = submit_raw_with_backend(dir.path(), "kubernetes", &["-o", "k8s_plain"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("Warning: this plan has rule dependencies"),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "Recommended: use `oxo-flow run --profile <NAME>` for dependency-ordered \
             execution"
        ),
        "{stderr}"
    );
    assert!(stderr.contains("--with-dependencies"), "{stderr}");
    assert!(
        stderr.contains("the generated submit.sh for kubernetes does not wire job dependencies"),
        "{stderr}"
    );
    assert!(!stderr.contains("no scheduler dependency flag"), "{stderr}");
    assert!(
        stderr.contains("Manual submit (ignores dependencies):"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("  Submit with: kubectl create -f"),
        "flat manifest loop must not be unqualified:\n{stderr}"
    );

    let out = submit_raw_with_backend(
        dir.path(),
        "kubernetes",
        &["--with-dependencies", "-o", "k8s_wrapped"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("Submit with: bash k8s_wrapped/submit.sh"),
        "{stderr}"
    );
    assert!(
        stderr.contains("submit script; no scheduler dependency links"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("dependency-aware"),
        "the cloud wrapper label must not claim dependency-aware:\n{stderr}"
    );
    assert!(
        stderr.contains(
            "Warning: the generated submit.sh for kubernetes does not wire job dependencies"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains("immediately (in plan order) without dependency links"),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "Or manually (ignores dependency ordering): kubectl create -f \
             k8s_wrapped/*.json"
        ),
        "{stderr}"
    );
    let wrapper = std::fs::read_to_string(dir.path().join("k8s_wrapped/submit.sh")).unwrap();
    assert!(
        wrapper.contains("# Auto-generated submit script (no scheduler dependency links)\n"),
        "cloud wrapper header must be neutral:\n{wrapper}"
    );
    assert!(
        !wrapper.contains("dependency-aware"),
        "cloud wrapper header must not claim dependency-aware:\n{wrapper}"
    );
    assert!(dir.path().join("k8s_wrapped/submit.sh").exists());
}

#[test]
fn wildcard_producer_consumer_implicit_edge_warns_without_wrapper() {
    let dir = tempfile::tempdir().unwrap();
    write_scatter(dir.path());
    let out = submit_raw(dir.path(), &["-o", "wild_plain"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("Warning: this plan has rule dependencies"),
        "implicit wildcard producer/consumer edge must warn:\n{stderr}"
    );
    assert!(
        stderr.contains("Recommended: re-run with --with-dependencies"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Manual submit (ignores dependencies):"),
        "{stderr}"
    );
    assert!(
        stderr.contains("    sbatch --parsable wild_plain/*.sh"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("  Submit with: sbatch --parsable"),
        "{stderr}"
    );
}

#[test]
fn target_partial_plans_warn_only_when_closure_has_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    write_dependency_chain(dir.path());

    let out = submit_raw(dir.path(), &["-t", "align", "-o", "tgt_align"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("  Submit with: sbatch --parsable tgt_align/*.sh"),
        "producer-only closure is flat:\n{stderr}"
    );
    assert!(!stderr.contains("Warning:"), "{stderr}");
    assert!(!stderr.contains("--with-dependencies"), "{stderr}");

    let out = submit_raw(dir.path(), &["-t", "stats", "-o", "tgt_stats"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster submit failed:\n{stderr}");
    assert!(
        stderr.contains("Warning: this plan has rule dependencies"),
        "consumer target closure includes its producer and warns:\n{stderr}"
    );
    assert!(stderr.contains("--with-dependencies"), "{stderr}");
    assert!(
        !stderr.contains("  Submit with: sbatch --parsable"),
        "{stderr}"
    );
    assert!(dir.path().join("tgt_stats/align.sh").exists());
    assert!(dir.path().join("tgt_stats/stats.sh").exists());
}

#[test]
fn cluster_submit_renders_pre_exec_into_the_generated_script() {
    // Issue #1599: `pre_exec` is supported by `cluster submit` — it runs on
    // the compute node inside the job script, before the rule shell, with a
    // fail-fast guard.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("wf.oxoflow"),
        r#"[workflow]
name = "submit-pre-exec"

[[rules]]
name = "align"
output = ["aln/out.txt"]
pre_exec = "echo pre_step"
shell = "echo body_step > aln/out.txt"
"#,
    )
    .unwrap();

    let out_dir = submit(root, &[]);
    let script = std::fs::read_to_string(out_dir.join("align.sh")).unwrap();
    let pre_at = script
        .find("echo pre_step")
        .expect("the generated script must carry the pre_exec");
    assert!(
        script.contains("__oxo_pre_rc=$?"),
        "the generated script must carry the guarded pre_exec:\n{script}"
    );
    let body_at = script
        .find("echo body_step")
        .expect("the generated script must carry the rule shell");
    assert!(
        pre_at < body_at,
        "pre_exec must precede the rule body:\n{script}"
    );
}

#[test]
fn cluster_submit_applies_configured_shell_prelude() {
    // Issue #1599 re-review finding 4: standalone `cluster submit` must
    // apply `[defaults] shell_prelude` exactly like `run --profile`
    // (`build_rule`), so the generated script carries the prelude before
    // the rule body.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("wf.oxoflow"),
        r#"[workflow]
name = "submit-prelude"

[defaults]
shell_prelude = "set -euo pipefail"

[[rules]]
name = "align"
output = ["aln/out.txt"]
shell = "echo body > aln/out.txt"
"#,
    )
    .unwrap();

    let out_dir = submit(root, &[]);
    let script = std::fs::read_to_string(out_dir.join("align.sh")).unwrap();
    let prelude_at = script
        .find("set -euo pipefail")
        .expect("the generated script must carry the configured shell_prelude");
    let body_at = script
        .find("echo body > aln/out.txt")
        .expect("the generated script must carry the rule shell");
    assert!(
        prelude_at < body_at,
        "shell_prelude must precede the rule body:\n{script}"
    );
}

#[test]
fn cluster_submit_rejects_unbound_placeholders_in_body_and_pre_exec() {
    // Issue #1599 re-review finding 4: `cluster submit` runs the same
    // unbound-placeholder gate as `run --profile` — a literal `{sample}`
    // in the body or in `pre_exec` must fail at plan time, naming the rule
    // and the unresolved token, rather than shipping brace text to the
    // scheduler.
    let cases = [
        (
            "shell",
            r#"[workflow]
name = "submit-placeholder"

[[rules]]
name = "align"
output = ["aln/out.txt"]
shell = "echo {sample} > aln/out.txt"
"#,
        ),
        (
            "pre_exec",
            r#"[workflow]
name = "submit-placeholder"

[[rules]]
name = "align"
output = ["aln/out.txt"]
pre_exec = "echo {sample}"
shell = "echo body > aln/out.txt"
"#,
        ),
    ];
    for (field, wf) in cases {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("wf.oxoflow"), wf).unwrap();
        let out = submit_raw(dir.path(), &[]);
        assert!(
            !out.status.success(),
            "cluster submit must reject an unbound placeholder in {field}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("align") && stderr.contains("{sample}"),
            "the rejection must name the rule and the token:\n{stderr}"
        );
    }
}

#[test]
fn cluster_submit_merges_instance_bindings_and_uses_own_marker_token() {
    // Issue #1599 re-review findings 2 and 4: scatter instances render
    // `pre_exec` with their own bindings (so `{sample}` resolves per
    // instance and passes the placeholder gate), and the markers use a
    // per-submission `submit-` token distinct from `run --profile`.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_scatter(root);
    let wf = std::fs::read_to_string(root.join("wf.oxoflow"))
        .unwrap()
        .replace(
            "shell = \"mkdir -p aln && cp data/{sample}.fq aln/{sample}.bam\"",
            "pre_exec = \"echo {sample}\"\nshell = \"mkdir -p aln && cp data/{sample}.fq aln/{sample}.bam\"",
        );
    std::fs::write(root.join("wf.oxoflow"), wf).unwrap();

    let out_dir = submit(root, &[]);
    let script = std::fs::read_to_string(out_dir.join("align_batch_S1.sh")).unwrap();
    assert!(
        script.contains("echo S1"),
        "pre_exec must render with the instance's own bindings:\n{script}"
    );
    assert!(
        script.contains(".oxo-flow/pre_exec/submit-"),
        "markers must use a distinct per-submission `submit-` token:\n{script}"
    );
    assert!(
        script.contains(".started") && script.contains(".ok"),
        "the guard must write started/ok markers:\n{script}"
    );
}

#[test]
fn cluster_submit_still_rejects_settle_time_rule_hooks() {
    // `cluster submit` renders scripts only; `on_success`/`on_failure` fire
    // on the submit host at settle and would be silently dropped, so they
    // are still rejected with an actionable message.
    for field in ["on_success", "on_failure"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("wf.oxoflow"),
            format!(
                r#"[workflow]
name = "submit-settle-hook"

[[rules]]
name = "align"
output = ["aln/out.txt"]
{field} = "echo hook"
shell = "echo body > aln/out.txt"
"#
            ),
        )
        .unwrap();
        let out = submit_raw(dir.path(), &[]);
        assert!(!out.status.success(), "cluster submit must reject {field}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(field) && stderr.contains("not supported by `cluster submit`"),
            "the error must name the rejected hook:\n{stderr}"
        );
        assert!(
            stderr.contains("align"),
            "the error must name the rule:\n{stderr}"
        );
    }
}

#[test]
fn cluster_submit_still_rejects_workflow_terminal_hooks() {
    for field in ["on_complete", "on_error"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("wf.oxoflow"),
            format!(
                r#"[workflow]
name = "submit-workflow-hook"
{field} = "echo hook"

[[rules]]
name = "align"
output = ["aln/out.txt"]
shell = "echo body > aln/out.txt"
"#
            ),
        )
        .unwrap();
        let out = submit_raw(dir.path(), &[]);
        assert!(!out.status.success(), "cluster submit must reject {field}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(field) && stderr.contains("not supported by `cluster submit`"),
            "the error must name the rejected hook:\n{stderr}"
        );
    }
}

/// Issue #1787: `cluster submit` used to hard-code `volume: None`, so a
/// workflow declaring `[cluster.volume]` silently dropped it; an HPC backend
/// silently ignored it too. Now the workflow's volume is carried into the job
/// config for the backends that render it (Kubernetes + cloud batch) — the
/// cloud/k8s renderers map a folded `cd '<workdir>'` onto the mount — and
/// rejected for an HPC scheduler that would silently ignore it.
#[test]
fn cluster_submit_carries_the_cluster_volume_for_cloud_and_rejects_it_for_hpc() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host_root = root.join("shared");
    std::fs::create_dir_all(&host_root).unwrap();
    // A leading `cd '<workdir>' &&` (the folded guard the live plan builder
    // emits) is what the cloud/k8s renderer rewrites onto the mount; keep the
    // output at the root so the auto-mkdir prefix does not lead the command.
    let shell = format!("cd '{}' && echo aligned > aln.txt", host_root.display());
    std::fs::write(
        root.join("wf.oxoflow"),
        format!(
            r#"[workflow]
name = "submit-volume"

[[rules]]
name = "align"
output = ["aln.txt"]
shell = {shell:?}

[cluster.volume]
kind = "hostpath"
host_path = {host:?}
mount_root = "/oxoflow"
"#,
            host = host_root.display().to_string()
        ),
    )
    .unwrap();

    // Tencent Batch's SubmitJob requires a zone as `queue`.
    let cases: [(&str, &[&str]); 4] = [
        ("aws-batch", &[]),
        ("gcp-batch", &[]),
        (
            "tencent-batch",
            &["--queue", "ap-shanghai-5", "--account", "img-test"],
        ),
        ("kubernetes", &[]),
    ];
    for (backend, extra) in cases {
        let out_dir = root.join(format!("scripts-{backend}"));
        let mut args = vec![
            "cluster",
            "submit",
            "wf.oxoflow",
            "-b",
            backend,
            "--dry-run",
            "-o",
            out_dir.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        let out = StdCommand::new(workspace_bin("oxo-flow"))
            .args(&args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{backend} must accept [cluster.volume]:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mut saw_artifact = false;
        let mut mapped = false;
        for entry in std::fs::read_dir(&out_dir).unwrap() {
            let body = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            if body.contains("/oxoflow") {
                mapped = true;
            }
            saw_artifact = true;
        }
        assert!(saw_artifact, "{backend}: no artifact rendered");
        assert!(
            mapped,
            "{backend}: the rendered artifact must reference the volume mount"
        );
    }

    // HPC scheduler: rejected with the shared message (never silently
    // ignored).
    for backend in ["slurm", "pbs", "sge", "lsf"] {
        let out = submit_raw_with_backend(root, backend, &["--dry-run"]);
        assert!(
            !out.status.success(),
            "{backend} must reject [cluster.volume]"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("[cluster.volume]")
                && stderr.contains("only rendered by the kubernetes backend and the cloud batch")
                && stderr.contains(backend)
                && stderr.contains("would silently ignore it"),
            "{backend}: unexpected message:\n{stderr}"
        );
    }

    // Malformed volume fails shape validation first.
    let bad = tempfile::tempdir().unwrap();
    std::fs::write(
        bad.path().join("wf.oxoflow"),
        r#"[workflow]
name = "submit-bad-volume"

[[rules]]
name = "align"
output = ["aln.txt"]
shell = "echo aligned > aln.txt"

[cluster.volume]
kind = "nfs"
"#,
    )
    .unwrap();
    let out = submit_raw_with_backend(bad.path(), "aws-batch", &["--dry-run"]);
    assert!(!out.status.success(), "malformed volume must be rejected");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("kind = \"nfs\" requires server and path"),
        "shape error must name the missing fields:\n{stderr}"
    );
}

/// Issue #1787 control: a profile-free cloud submit (no `[cluster]` block at
/// all) still renders unchanged.
#[test]
fn cluster_submit_cloud_without_volume_still_renders() {
    for backend in ["aws-batch", "gcp-batch"] {
        let dir = tempfile::tempdir().unwrap();
        write_flat_plan(dir.path());
        let out_dir = submit_with_backend(dir.path(), backend, &["--dry-run"]);
        let mut inspected = 0;
        for entry in std::fs::read_dir(&out_dir).unwrap() {
            inspected += 1;
            let _ = entry.unwrap();
        }
        assert!(inspected > 0, "{backend}: no artifact rendered");
    }
}

/// Issue #1794: `--queue`, `--account` and `--extra-arg` are interpolated into
/// scheduler directive lines — a newline or control character, an
/// option-shaped queue/account, or a non-flag extra arg must be rejected
/// before any script is written.
#[test]
fn cluster_submit_rejects_injected_directive_fields() {
    let dir = tempfile::tempdir().unwrap();
    write_flat_plan(dir.path());

    let cases: [(&str, &[&str], &str); 5] = [
        (
            "newline in --queue",
            &["--queue", "gpu\n#SBATCH --wrap=evil"],
            "partition",
        ),
        (
            // `--queue=-p` reaches the CLI value (a space-separated value is
            // rejected by clap itself as an unknown flag).
            "leading dash in --queue",
            &["--queue=-p"],
            "starts with '-'",
        ),
        (
            "newline in --account",
            &["--account", "lab\n#SBATCH --wrap=evil"],
            "account",
        ),
        (
            "newline in --extra-arg",
            &["--extra-arg", "--qos=normal\n#SBATCH --wrap=evil"],
            "extra_args",
        ),
        (
            "non-flag --extra-arg",
            &["--extra-arg", "exclusive"],
            "must start with '-'",
        ),
    ];
    for (name, args, expected) in cases {
        let out = submit_raw(dir.path(), args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}: must fail:\n{stderr}");
        assert!(
            stderr.contains(expected),
            "{name}: error must mention {expected:?}:\n{stderr}"
        );
        let scripts = dir.path().join("cluster_scripts");
        assert!(
            !scripts.join("align.sh").exists(),
            "{name}: no job script may be written on rejection"
        );
    }

    // The existing documented fixtures still render.
    let out_dir = submit(
        dir.path(),
        &[
            "--queue",
            "compute",
            "--account",
            "proj123",
            "--extra-arg",
            "--exclusive",
            "--extra-arg",
            "-l ngpus=2:type=a100",
        ],
    );
    let body = std::fs::read_to_string(out_dir.join("align.sh")).unwrap();
    assert!(body.contains("#SBATCH --partition=compute"), "got:\n{body}");
    assert!(body.contains("#SBATCH --account=proj123"), "got:\n{body}");
    assert!(body.contains("#SBATCH --exclusive"), "got:\n{body}");
    assert!(
        body.contains("#SBATCH -l ngpus=2:type=a100"),
        "got:\n{body}"
    );
}
