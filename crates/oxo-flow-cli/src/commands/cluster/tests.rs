use super::submit::{plan_has_dependencies, submit_next_step_lines};
use super::{
    cluster_command, first_log_source, generate_submit_helper, generate_submit_wrapper,
    instance_tsv, load_run_instances, overlay_scheduler_states, query_my_jobs, query_status,
    read_captured_logs, resolve_backend_with, resolve_run_aware_dir, run_workdir, state_counts,
    status_line, tail_lines,
};
use crate::ClusterAction;
use oxo_flow_core::backend::BackendJobStatus;
use oxo_flow_core::cluster::ClusterBackend;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use std::path::PathBuf;

fn run(action: ClusterAction) -> anyhow::Result<()> {
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(cluster_command(action, false))
}

fn workflow_file(dir: &std::path::Path) -> PathBuf {
    let path = dir.join("wf.oxoflow");
    std::fs::write(
        &path,
        "[workflow]\nname = \"wf\"\n[[rules]]\nname = \"align\"\n\
         shell = \"true\"\noutput = [\"out.txt\"]\n",
    )
    .unwrap();
    path
}

/// The run-aware directory is resolved from the caller's single
/// `default_run_dir()` probe; an absent pair is a normal, actionable
/// error — never the panic the old double-probe guard could reach when
/// `runs/latest` disappeared between the guard and the use.
#[test]
fn resolve_run_aware_dir_prefers_explicit_and_errors_when_absent() {
    let explicit = PathBuf::from("/runs/explicit");
    let default = PathBuf::from("/runs/latest");

    // An explicit --run-dir wins; the default is only the fallback.
    assert_eq!(
        resolve_run_aware_dir(Some(explicit.clone()), Some(default.clone())).unwrap(),
        explicit
    );
    assert_eq!(
        resolve_run_aware_dir(Some(explicit.clone()), None).unwrap(),
        explicit
    );
    // No explicit directory: the probed default stands in.
    assert_eq!(
        resolve_run_aware_dir(None, Some(default.clone())).unwrap(),
        default
    );
    // Neither: an error naming the fix, not a panic.
    let message = resolve_run_aware_dir(None, None).unwrap_err().to_string();
    assert!(
        message.contains("--run-dir") && message.contains(".oxo-flow/runs"),
        "the error must name the inputs and the escape hatch: {message}"
    );
}

fn localrule_workflow_file(dir: &std::path::Path) -> PathBuf {
    let path = dir.join("local.oxoflow");
    std::fs::write(
        &path,
        "[workflow]\nname = \"wf\"\n[[rules]]\nname = \"stage_refs\"\n\
         localrule = true\nshell = \"true\"\noutput = [\"out.txt\"]\n",
    )
    .unwrap();
    path
}

fn submit_action(
    workflow: PathBuf,
    output: PathBuf,
    backend: &str,
    dry_run: bool,
) -> ClusterAction {
    submit_action_with_sifs(workflow, output, backend, dry_run, Vec::new())
}

fn submit_action_with_sifs(
    workflow: PathBuf,
    output: PathBuf,
    backend: &str,
    dry_run: bool,
    singularity_sifs: Vec<String>,
) -> ClusterAction {
    ClusterAction::Submit {
        workflow,
        backend: Some(backend.to_string()),
        queue: None,
        account: None,
        walltime: None,
        extra_args: Vec::new(),
        singularity_sifs,
        output,
        target: Vec::new(),
        module: Vec::new(),
        dry_run,
        with_dependencies: true,
    }
}

/// A DAG where each `sink` depends on every `source`.
fn dag_with(sinks: &[&str], sources: &[&str]) -> WorkflowDag {
    let mut toml = String::from("[workflow]\nname = \"dag\"\n");
    for name in sources {
        toml.push_str(&format!(
            "[[rules]]\nname = \"{name}\"\nshell = \"true\"\noutput = [\"{name}.out\"]\n"
        ));
    }
    for sink in sinks {
        let deps: Vec<String> = sources.iter().map(|s| format!("\"{s}\"")).collect();
        toml.push_str(&format!(
            "[[rules]]\nname = \"{sink}\"\ndepends_on = [{}]\nshell = \"true\"\noutput = [\"{sink}.out\"]\n",
            deps.join(", ")
        ));
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dag.oxoflow");
    std::fs::write(&path, toml).unwrap();
    let config = WorkflowConfig::from_file(&path).unwrap();
    WorkflowDag::from_rules(&config.rules).unwrap()
}

#[test]
fn unknown_backend_is_rejected_for_every_action() {
    // A typo used to fall back to SLURM silently — submit scripts for the
    // wrong scheduler, scancel where the user asked for qdel. An EXPLICIT
    // bad value must still be rejected even though an omitted flag now
    // defaults to slurm.
    let cases = vec![
        ClusterAction::Status {
            backend: Some("slrm".to_string()),
            job_ids: vec!["1".to_string()],
            run_dir: None,
            queue: None,
            all: false,
        },
        ClusterAction::Cancel {
            backend: Some("torque".to_string()),
            job_ids: vec!["1".to_string()],
            queue: None,
        },
        ClusterAction::Logs {
            backend: Some("ge".to_string()),
            job_id: "1".to_string(),
            run_dir: None,
            queue: None,
            tail: None,
        },
    ];
    for action in cases {
        let msg = run(action).unwrap_err().to_string();
        assert!(
            msg.starts_with("unknown cluster backend '"),
            "must name the offending backend: {msg}"
        );
        assert!(
            msg.contains(oxo_flow_core::cluster::SUPPORTED_BACKENDS_HINT),
            "must list the accepted values: {msg}"
        );
    }
}

#[test]
fn submit_rejects_an_unknown_backend_before_reading_the_workflow() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent.oxoflow");
    let err = run(submit_action(
        missing,
        dir.path().join("scripts"),
        "slurm2",
        true,
    ))
    .unwrap_err();
    assert!(
        err.to_string().contains("unknown cluster backend 'slurm2'"),
        "the backend is validated before anything else: {err}"
    );
}

#[test]
fn parse_backend_accepts_every_documented_name() {
    for name in ["slurm", "SLURM", "pbs", "sge", "lsf"] {
        assert!(
            resolve_backend_with(Some(name), None).is_ok(),
            "{name} must resolve"
        );
    }
}

#[test]
fn resolve_backend_falls_back_to_slurm_when_the_flag_is_omitted() {
    // The -b flag used to be required on every cluster action; typing it
    // on a SLURM site is pure ceremony. Omitted = slurm, unless the
    // environment names another scheduler.
    assert_eq!(
        resolve_backend_with(None, None).unwrap(),
        ClusterBackend::Slurm
    );
    assert_eq!(
        resolve_backend_with(Some("sge"), Some("pbs")).unwrap(),
        ClusterBackend::Sge
    );
}

#[test]
fn resolve_backend_honors_the_environment_default() {
    // A PBS-site user sets OXO_FLOW_CLUSTER_BACKEND once and never types
    // -b again. Whitespace around the value is tolerated (export typos),
    // an empty value falls through to the slurm default, and an explicit
    // flag still wins over the environment.
    assert_eq!(
        resolve_backend_with(None, Some("pbs")).unwrap(),
        ClusterBackend::Pbs
    );
    assert_eq!(
        resolve_backend_with(Some("lsf"), Some("pbs")).unwrap(),
        ClusterBackend::Lsf
    );
    assert_eq!(
        resolve_backend_with(None, Some("  sge  ")).unwrap(),
        ClusterBackend::Sge
    );
    assert_eq!(
        resolve_backend_with(None, Some("")).unwrap(),
        ClusterBackend::Slurm
    );
    assert_eq!(
        resolve_backend_with(None, Some("   ")).unwrap(),
        ClusterBackend::Slurm
    );

    // And a garbage environment value is an error naming the value —
    // never a silent slurm fallback.
    let msg = resolve_backend_with(None, Some("torque"))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("unknown cluster backend 'torque'"), "{msg}");
}

#[test]
fn query_my_jobs_parses_the_listing() {
    // The seam question: exactly the user-listing invocation, and the
    // returned rows are parsed (id, status) — header lines skipped.
    let listing = query_my_jobs(&ClusterBackend::Slurm, None, |program, args| {
        assert_eq!(program, "squeue");
        assert_eq!(args[0], "-u");
        assert_eq!(args[2], "--noheader");
        Ok("101|PENDING\n202|RUNNING\n".to_string())
    })
    .unwrap();
    assert_eq!(
        listing,
        vec![
            ("101".to_string(), BackendJobStatus::Pending),
            ("202".to_string(), BackendJobStatus::Running),
        ]
    );
}

#[test]
fn query_my_jobs_surfaces_scheduler_failures() {
    let err = query_my_jobs(&ClusterBackend::Slurm, None, |_, _| {
        Err(anyhow::anyhow!("squeue: slurm_load_jobs error"))
    })
    .unwrap_err();
    assert!(
        err.to_string().contains("slurm_load_jobs"),
        "the scheduler's own words must reach the user: {err}"
    );
}

/// AWS needs one list-jobs call per live status; the answer is the
/// merge of every call (first id wins on a transition between calls),
/// not just the first invocation's rows.
#[test]
fn query_my_jobs_merges_every_listing_invocation() {
    let listing = query_my_jobs(&ClusterBackend::AwsBatch, Some("q"), |program, args| {
        assert_eq!(program, "aws");
        let at = args.iter().position(|a| a == "--job-status").unwrap();
        Ok(match args[at + 1].as_str() {
            "PENDING" => "job-a|PENDING\njob-b|PENDING\n".to_string(),
            "RUNNING" => "job-b|RUNNING\njob-c|RUNNING\n".to_string(),
            _ => String::new(),
        })
    })
    .unwrap();
    assert_eq!(
        listing,
        vec![
            ("job-a".to_string(), BackendJobStatus::Pending),
            ("job-b".to_string(), BackendJobStatus::Pending),
            ("job-c".to_string(), BackendJobStatus::Running),
        ]
    );
}

#[test]
fn status_answers_every_requested_id() {
    // SGE asks once per job: two invocations must not lose an answer, and
    // an id the scheduler is silent about reads as unknown — not missing.
    let report = query_status(
        &oxo_flow_core::cluster::ClusterBackend::Sge,
        &["1".to_string(), "2".to_string()],
        None,
        |program, args| {
            assert_eq!(program, "qstat");
            // Job 1 is running; job 2 already left the queue — qstat
            // prints nothing for it.
            match args[1].as_str() {
                "1" => Ok("job_number: 1\nstate: r\n".to_string()),
                _ => Ok(String::new()),
            }
        },
    )
    .unwrap();
    assert_eq!(report.len(), 2);
    assert_eq!(report[0], ("1".to_string(), BackendJobStatus::Running));
    assert_eq!(report[1], ("2".to_string(), BackendJobStatus::Unknown));
}

#[test]
fn status_surfaces_scheduler_failures() {
    let err = query_status(
        &oxo_flow_core::cluster::ClusterBackend::Slurm,
        &["1".to_string()],
        None,
        |_, _| Err(anyhow::anyhow!("squeue: slurm_load_jobs error")),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("slurm_load_jobs"),
        "the scheduler's own words must reach the user: {err}"
    );
}

#[test]
fn status_line_explains_a_missing_job() {
    assert_eq!(
        status_line("123", BackendJobStatus::Unknown),
        "  123: not in the queue (finished, or an unknown id)"
    );
    assert_eq!(
        status_line("123", BackendJobStatus::Running),
        "  123: running"
    );
}

#[test]
fn dry_run_writes_the_scripts_but_no_wrapper() {
    // A dry run exists so an HPC user can read the #SBATCH headers before
    // the queue does — it has to leave them on disk, and must leave
    // nothing behind that would submit them.
    let dir = tempfile::tempdir().unwrap();
    let scripts = dir.path().join("scripts");
    let workflow = workflow_file(dir.path());
    run(submit_action(
        workflow.clone(),
        scripts.clone(),
        "slurm",
        true,
    ))
    .unwrap();
    let body = std::fs::read_to_string(scripts.join("align.sh")).unwrap();
    assert!(
        body.contains("#SBATCH --job-name=align"),
        "the generated header must be reviewable: {body}"
    );
    assert!(
        body.contains("#SBATCH --chdir="),
        "the generated header pins the working directory: {body}"
    );
    assert!(
        !scripts.join("submit.sh").exists(),
        "a dry run must not leave a submit wrapper behind"
    );

    // The real path keeps the wrapper it always wrote.
    std::fs::remove_dir_all(&scripts).unwrap();
    run(submit_action(workflow, scripts.clone(), "slurm", false)).unwrap();
    assert!(scripts.join("submit.sh").exists());
}

/// Issue #1652: only edges between rendered rules make a plan dependency-
/// bearing; a single rule, independent siblings, or a consumer-only order
/// stay flat.
#[test]
fn plan_has_dependencies_detects_only_edges_inside_the_rendered_plan() {
    let chain = dag_with(&["stats"], &["align"]);
    assert!(plan_has_dependencies(
        &chain,
        &["align".to_string(), "stats".to_string()]
    ));
    assert!(!plan_has_dependencies(&chain, &["align".to_string()]));
    assert!(
        !plan_has_dependencies(&chain, &["stats".to_string()]),
        "a consumer-only order has no edge inside the rendered plan"
    );

    let flat = dag_with(&[], &["align", "qc"]);
    assert!(!plan_has_dependencies(
        &flat,
        &["align".to_string(), "qc".to_string()]
    ));
    let single = dag_with(&[], &["align"]);
    assert!(!plan_has_dependencies(&single, &["align".to_string()]));
}

/// Issue #1652: flat/single-rule plans keep their historical submit hints
/// verbatim for every backend, mode, and flag combination.
#[test]
fn flat_submit_hints_are_unchanged_for_every_backend() {
    let backends = [
        ClusterBackend::Slurm,
        ClusterBackend::Pbs,
        ClusterBackend::Sge,
        ClusterBackend::Lsf,
        ClusterBackend::Kubernetes,
        ClusterBackend::AwsBatch,
        ClusterBackend::GcpBatch,
        ClusterBackend::TencentBatch,
    ];
    for backend in backends {
        let dir = "cluster_scripts";
        let flat = oxo_flow_core::cluster::submit_invocation_hint(&backend, dir, None);
        assert_eq!(
            submit_next_step_lines(&backend, dir, None, false, false, false),
            vec![format!("  Submit with: {flat}")],
            "{backend}: normal flat hint"
        );
        assert_eq!(
            submit_next_step_lines(&backend, dir, None, false, true, false),
            vec![
                "  DRY-RUN: review the scripts, then submit with:".to_string(),
                format!("    {flat}"),
            ],
            "{backend}: dry-run flat hint"
        );
        assert_eq!(
            submit_next_step_lines(&backend, dir, None, false, true, true),
            vec![
                "  DRY-RUN: review the scripts, then submit with:".to_string(),
                format!("    {flat}"),
            ],
            "{backend}: dry-run omits the wrapper even with --with-dependencies"
        );
        assert_eq!(
            submit_next_step_lines(&backend, dir, None, false, false, true),
            vec![
                "  Submit with: bash cluster_scripts/submit.sh".to_string(),
                format!("  Or manually: {flat}"),
            ],
            "{backend}: flat wrapper hint"
        );
    }
}

/// Issue #1652: an HPC dependency chain without --with-dependencies warns
/// first and labels the flat glob as manual/unsafe instead of presenting
/// `Submit with: sbatch ...` as the next step.
#[test]
fn dependency_submit_hint_warns_and_recommends_with_dependencies() {
    for backend in [
        ClusterBackend::Slurm,
        ClusterBackend::Pbs,
        ClusterBackend::Sge,
        ClusterBackend::Lsf,
    ] {
        let lines = submit_next_step_lines(&backend, "out", None, true, false, false);
        let text = lines.join("\n");
        assert_eq!(
            lines[0],
            "  Warning: this plan has rule dependencies; the manual command below ignores \
             dependency ordering."
        );
        assert!(
            text.contains("Recommended: re-run with --with-dependencies"),
            "{backend}: {text}"
        );
        assert!(text.contains("bash out/submit.sh"), "{backend}: {text}");
        assert!(
            text.contains("Manual submit (ignores dependencies):"),
            "{backend}: {text}"
        );
        let flat = oxo_flow_core::cluster::submit_invocation_hint(&backend, "out", None);
        assert!(text.contains(&format!("    {flat}")), "{backend}: {text}");
        assert!(
            !lines.iter().any(|l| *l == format!("  Submit with: {flat}")),
            "{backend}: flat command must not be unqualified: {text}"
        );
    }
}

/// Issue #1652: --with-dependencies keeps submit.sh as the primary step;
/// the manual fallback is still qualified as ignoring dependency ordering.
#[test]
fn dependency_submit_hint_with_wrapper_keeps_wrapper_primary() {
    for backend in [
        ClusterBackend::Slurm,
        ClusterBackend::Pbs,
        ClusterBackend::Sge,
        ClusterBackend::Lsf,
    ] {
        let lines = submit_next_step_lines(&backend, "out", None, true, false, true);
        let text = lines.join("\n");
        assert_eq!(lines[0], "  Submit with: bash out/submit.sh");
        let flat = oxo_flow_core::cluster::submit_invocation_hint(&backend, "out", None);
        assert!(
            lines.contains(&format!(
                "  Or manually (ignores dependency ordering): {flat}"
            )),
            "{backend}: {text}"
        );
        assert!(!text.contains("--with-dependencies"), "{backend}: {text}");
        assert!(!text.contains("Recommended:"), "{backend}: {text}");
    }

    let k8s = submit_next_step_lines(&ClusterBackend::Kubernetes, "out", None, true, false, true)
        .join("\n");
    assert!(k8s.contains("Submit with: bash out/submit.sh"), "{k8s}");
    assert!(
        k8s.contains(
            "Warning: the generated submit.sh for kubernetes does not wire job dependencies"
        ),
        "{k8s}"
    );
    assert!(
        k8s.contains("immediately (in plan order) without dependency links"),
        "{k8s}"
    );
    assert!(!k8s.contains("no scheduler dependency flag"), "{k8s}");
    assert!(k8s.contains("run --profile"), "{k8s}");
    assert!(
        k8s.contains("Or manually (ignores dependency ordering): kubectl create -f out/*.json"),
        "{k8s}"
    );
}

/// Issue #1652 review: dry-run dependency plans lead with wrapper generation
/// (or `run --profile` on cloud) and label the flat command as manual.
#[test]
fn dependency_submit_hint_in_dry_run_leads_with_wrapper_generation() {
    let dir = "out";
    let flat = oxo_flow_core::cluster::submit_invocation_hint(&ClusterBackend::Slurm, dir, None);
    let plain_lines = submit_next_step_lines(&ClusterBackend::Slurm, dir, None, true, true, false);
    let plain = plain_lines.join("\n");
    assert_eq!(
        plain_lines[0],
        "  DRY-RUN: this plan has rule dependencies; the manual command below ignores \
         dependency ordering."
    );
    assert!(
        plain_lines[1].starts_with(
            "  Recommended: re-run without --dry-run and with --with-dependencies \
             to generate a dependency-aware submit.sh, then submit with:"
        ),
        "{plain}"
    );
    assert!(plain.contains("    bash out/submit.sh"), "{plain}");
    assert!(
        plain.contains("  Manual submit (ignores dependencies):"),
        "{plain}"
    );
    assert!(plain.contains(&format!("    {flat}")), "{plain}");
    assert!(
        !plain.contains("DRY-RUN: review the scripts, then submit with:"),
        "{plain}"
    );
    assert!(
        !plain_lines
            .iter()
            .any(|l| l.contains(&format!("Submit with: {flat}"))),
        "{plain}"
    );
    assert_eq!(
        plain_lines
            .iter()
            .filter(|l| l.contains("submit with:"))
            .count(),
        1,
        "only the wrapper instruction says submit with:\n{plain}"
    );

    let requested_lines =
        submit_next_step_lines(&ClusterBackend::Slurm, dir, None, true, true, true);
    let requested = requested_lines.join("\n");
    assert_eq!(requested_lines[0], plain_lines[0]);
    assert!(
        requested_lines[1].starts_with(
            "  Recommended: submit.sh is omitted in --dry-run; re-run without --dry-run \
             (keeping --with-dependencies), then submit with:"
        ),
        "{requested}"
    );
    assert!(requested.contains("    bash out/submit.sh"), "{requested}");
    assert!(
        requested.contains("  Manual submit (ignores dependencies):"),
        "{requested}"
    );
    assert!(requested.contains(&format!("    {flat}")), "{requested}");
    assert!(
        !requested.contains("DRY-RUN: review the scripts, then submit with:"),
        "{requested}"
    );
    assert!(
        !requested.contains("re-run without --dry-run and with --with-dependencies"),
        "{requested}"
    );
    assert_eq!(
        requested_lines
            .iter()
            .filter(|l| l.contains("submit with:"))
            .count(),
        1,
        "no second submit-with instruction:\n{requested}"
    );
}

/// Issue #1652 review: cloud hints point at `run --profile` directly and
/// caveat `--with-dependencies`; the generated wrapper does not wire job
/// dependencies even though some cloud APIs support them.
#[test]
fn cloud_dependency_hints_point_at_run_profile_and_caveat_wrapper() {
    for backend in [
        ClusterBackend::Kubernetes,
        ClusterBackend::AwsBatch,
        ClusterBackend::GcpBatch,
        ClusterBackend::TencentBatch,
    ] {
        let normal_lines = submit_next_step_lines(&backend, "out", None, true, false, false);
        let normal = normal_lines.join("\n");
        assert!(
            normal.contains("Warning: this plan has rule dependencies"),
            "{backend}: {normal}"
        );
        assert!(
            normal_lines
                .iter()
                .any(|l| l.starts_with("  Recommended: use `oxo-flow run --profile <NAME>`")),
            "{backend}: {normal}"
        );
        assert!(
            normal.contains("--with-dependencies"),
            "{backend}: {normal}"
        );
        assert!(
            normal.contains(&format!(
                "the generated submit.sh for {backend} does not wire job dependencies"
            )),
            "{backend}: {normal}"
        );
        assert!(
            normal.contains("immediately (in plan order) without dependency links"),
            "{backend}: {normal}"
        );
        assert!(
            !normal.contains("no scheduler dependency flag"),
            "{backend}: {normal}"
        );
        assert!(
            normal.contains("Manual submit (ignores dependencies):"),
            "{backend}: {normal}"
        );

        let dry_lines = submit_next_step_lines(&backend, "out", None, true, true, false);
        let dry = dry_lines.join("\n");
        assert_eq!(
            dry_lines[0],
            "  DRY-RUN: this plan has rule dependencies; the manual command below ignores \
             dependency ordering."
        );
        assert!(
            dry_lines[1].starts_with("  Recommended: use `oxo-flow run --profile <NAME>`"),
            "{backend}: {dry}"
        );
        assert!(
            dry.contains(
                "to write submit.sh instead, re-run without --dry-run and with \
                 --with-dependencies"
            ),
            "{backend}: {dry}"
        );
        assert!(
            dry.contains(&format!(
                "the generated submit.sh for {backend} does not wire job dependencies"
            )),
            "{backend}: {dry}"
        );
        assert!(
            !dry.contains("no scheduler dependency flag"),
            "{backend}: {dry}"
        );
        assert!(
            !dry.contains("DRY-RUN: review the scripts, then submit with:"),
            "{backend}: {dry}"
        );
        assert!(
            dry.contains("Manual submit (ignores dependencies):"),
            "{backend}: {dry}"
        );
        assert_eq!(
            dry_lines
                .iter()
                .filter(|l| l.contains("submit with:"))
                .count(),
            0,
            "{backend}: cloud dry-run must not emit a submit-with command:\n{dry}"
        );

        let dry_requested =
            submit_next_step_lines(&backend, "out", None, true, true, true).join("\n");
        assert!(
            dry_requested.contains("submit.sh is omitted in --dry-run"),
            "{backend}: {dry_requested}"
        );
        assert!(
            dry_requested.contains("(keeping --with-dependencies) to write it"),
            "{backend}: {dry_requested}"
        );
        assert!(
            dry_requested.contains("Manual submit (ignores dependencies):"),
            "{backend}: {dry_requested}"
        );
        assert_eq!(
            dry_requested.matches("submit with:").count(),
            0,
            "{backend}: no submit-with command in cloud dry-run:\n{dry_requested}"
        );
        assert!(
            !dry_requested.contains("DRY-RUN: review"),
            "{backend}: {dry_requested}"
        );

        let wrapped_lines = submit_next_step_lines(&backend, "out", None, true, false, true);
        let wrapped = wrapped_lines.join("\n");
        assert!(
            wrapped.contains("Submit with: bash out/submit.sh"),
            "{backend}: {wrapped}"
        );
        assert!(
            wrapped.contains(&format!(
                "Warning: the generated submit.sh for {backend} does not wire job dependencies"
            )),
            "{backend}: {wrapped}"
        );
        assert!(
            wrapped.contains("immediately (in plan order) without dependency links"),
            "{backend}: {wrapped}"
        );
        assert!(
            !wrapped.contains("no scheduler dependency flag"),
            "{backend}: {wrapped}"
        );
        assert!(
            wrapped.contains("Or manually (ignores dependency ordering):"),
            "{backend}: {wrapped}"
        );
    }
}

/// Issue #1652 review: the wrapper header reflects backend dependency
/// support (cloud wrappers must not claim "dependency-aware").
#[test]
fn submit_wrapper_header_reflects_backend_dependency_support() {
    let dir = tempfile::tempdir().unwrap();
    let order = vec!["align".to_string(), "stats".to_string()];
    let dag = dag_with(&["stats"], &["align"]);
    let out = dir.path();
    std::fs::write(out.join("align.sh"), "#!/bin/bash\ntrue\n").unwrap();
    std::fs::write(out.join("stats.sh"), "#!/bin/bash\ntrue\n").unwrap();

    let hpc = generate_submit_wrapper(&ClusterBackend::Slurm, &order, &dag, out, None).unwrap();
    assert!(
        hpc.contains("# Auto-generated dependency-aware submit script\n"),
        "{hpc}"
    );

    let cloud =
        generate_submit_wrapper(&ClusterBackend::Kubernetes, &order, &dag, out, None).unwrap();
    assert!(
        cloud.contains("# Auto-generated submit script (no scheduler dependency links)\n"),
        "{cloud}"
    );
    assert!(!cloud.contains("dependency-aware"), "{cloud}");
}

/// A one-rule workflow whose rule declares a singularity spec (issue #1600).
fn singularity_workflow_file(dir: &std::path::Path, workflow_extra: &str, spec: &str) -> PathBuf {
    let path = dir.join("singularity.oxoflow");
    std::fs::write(
        &path,
        format!(
            "[workflow]\nname = \"wf\"\n{workflow_extra}\
             [[rules]]\nname = \"align\"\nshell = \"bwa mem ref.fa > out.bam\"\n\
             output = [\"out.bam\"]\nenvironment = {{ singularity = \"{spec}\" }}\n"
        ),
    )
    .unwrap();
    path
}

#[test]
fn submit_resolves_singularity_uri_through_cluster_singularity_sifs_mapping() {
    // Issue #1600: an operator mapping turns the workflow-declared pull URI
    // into a local SIF path in the rendered job script so compute nodes
    // need no registry access.
    let dir = tempfile::tempdir().unwrap();
    let sif = dir.path().join("site-bwa.sif");
    std::fs::write(&sif, "sif").unwrap();
    let spec = "docker://quay.io/biocontainers/bwa:0.7.17";
    let workflow = singularity_workflow_file(
        dir.path(),
        &format!(
            "[cluster]\nbackend = \"slurm\"\n\n[cluster.singularity_sifs]\n\
             \"{spec}\" = \"{}\"\n\n",
            sif.display()
        ),
        spec,
    );
    let scripts = dir.path().join("scripts");
    run(submit_action(workflow, scripts.clone(), "slurm", true)).unwrap();
    let body = std::fs::read_to_string(scripts.join("align.sh")).unwrap();
    assert!(
        body.contains(&sif.display().to_string()),
        "job script must exec the mapped SIF: {body}"
    );
    assert!(
        !body.contains(spec) && !body.contains("docker://"),
        "the registry URI must not survive in the job script: {body}"
    );
}

#[test]
fn submit_rejects_a_missing_mapped_sif_naming_rule_and_path() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent.sif");
    let spec = "docker://quay.io/biocontainers/bwa:0.7.17";
    let workflow = singularity_workflow_file(
        dir.path(),
        &format!(
            "[cluster]\nbackend = \"slurm\"\n\n[cluster.singularity_sifs]\n\
             \"{spec}\" = \"{}\"\n\n",
            missing.display()
        ),
        spec,
    );
    let err = run(submit_action(
        workflow,
        dir.path().join("scripts"),
        "slurm",
        true,
    ))
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("align") && err.contains("absent.sif"),
        "the failure must name the rule and missing mapped SIF: {err}"
    );
}

#[test]
fn submit_dry_run_renders_the_cache_sif_path_without_pulling() {
    // Issue #1600: a dry run resolves the SIF path into the rendered script
    // but never pulls; the cache dir defaults to workdir/.oxo-flow/env-cache.
    let dir = tempfile::tempdir().unwrap();
    let spec = "docker://quay.io/biocontainers/tool:1.0";
    let workflow = singularity_workflow_file(dir.path(), "", spec);
    let scripts = dir.path().join("scripts");
    run(submit_action(workflow, scripts.clone(), "slurm", true)).unwrap();
    let body = std::fs::read_to_string(scripts.join("align.sh")).unwrap();
    let expected = dir.path().join(".oxo-flow/env-cache/tool_1.0.sif");
    assert!(
        body.contains(&expected.display().to_string()),
        "dry-run script must render the resolved cache SIF path: {body}"
    );
    assert!(
        !body.contains(spec),
        "the registry URI must not survive in the dry-run script: {body}"
    );
    assert!(!expected.exists(), "dry run must never pull the image");
}

#[test]
fn submit_rejects_singularity_sifs_for_non_hpc_backend() {
    let dir = tempfile::tempdir().unwrap();
    let spec = "docker://quay.io/biocontainers/tool:1.0";
    let workflow = singularity_workflow_file(
        dir.path(),
        &format!(
            "[cluster]\nbackend = \"kubernetes\"\n\n[cluster.singularity_sifs]\n\
             \"{spec}\" = \"/shared/sifs/tool.sif\"\n\n"
        ),
        spec,
    );
    let err = run(submit_action(
        workflow,
        dir.path().join("scripts"),
        "kubernetes",
        true,
    ))
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("only used by HPC schedulers") && err.contains("kubernetes"),
        "{err}"
    );
}

#[test]
fn submit_rejects_two_uris_colliding_on_one_sif_path() {
    // Issue #1600 delta review: one memo spans the whole `cluster submit`
    // rule loop, so distinct specs deriving the same cache name fail closed.
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join(".oxo-flow/env-cache");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("tool_1.sif"), "sif").unwrap();
    let spec_a = "docker://quay.io/a/tool:1";
    let spec_b = "docker://quay.io/b/tool:1";
    let workflow = dir.path().join("collision.oxoflow");
    std::fs::write(
        &workflow,
        format!(
            "[workflow]\nname = \"wf\"\n\
             [[rules]]\nname = \"a\"\nshell = \"true\"\noutput = [\"a.out\"]\n\
             environment = {{ singularity = \"{spec_a}\" }}\n\
             [[rules]]\nname = \"b\"\nshell = \"true\"\noutput = [\"b.out\"]\n\
             environment = {{ singularity = \"{spec_b}\" }}\n"
        ),
    )
    .unwrap();
    let err = run(submit_action(
        workflow,
        dir.path().join("scripts"),
        "slurm",
        true,
    ))
    .unwrap_err()
    .to_string();
    assert!(
        err.contains(spec_a)
            && err.contains(spec_b)
            && err.contains("tool_1.sif")
            && err.contains("in this submission"),
        "{err}"
    );
}

#[test]
fn submit_cli_singularity_sif_flag_maps_uri_for_non_dry_run() {
    // Issue #1600 review: the operator-side --singularity-sif flag maps a
    // workflow URI to a pre-staged SIF, and a real (non-dry-run) submit
    // renders the local path without pulling.
    let dir = tempfile::tempdir().unwrap();
    let sif = dir.path().join("site-bwa.sif");
    std::fs::write(&sif, "sif").unwrap();
    let spec = "docker://quay.io/biocontainers/bwa:0.7.17";
    let workflow = singularity_workflow_file(dir.path(), "", spec);
    let scripts = dir.path().join("scripts");
    run(submit_action_with_sifs(
        workflow,
        scripts.clone(),
        "slurm",
        false,
        vec![format!("{spec}={}", sif.display())],
    ))
    .unwrap();
    let body = std::fs::read_to_string(scripts.join("align.sh")).unwrap();
    assert!(
        body.contains(&sif.display().to_string()),
        "non-dry-run script must exec the mapped SIF: {body}"
    );
    assert!(
        !body.contains(spec) && !body.contains("docker://"),
        "the registry URI must not survive in the script: {body}"
    );
}

#[test]
fn submit_cli_singularity_sif_flag_overrides_workflow_mapping() {
    let dir = tempfile::tempdir().unwrap();
    let workflow_sif = dir.path().join("workflow-missing.sif");
    let cli_sif = dir.path().join("cli-staged.sif");
    std::fs::write(&cli_sif, "sif").unwrap();
    let spec = "docker://quay.io/biocontainers/bwa:0.7.17";
    let workflow = singularity_workflow_file(
        dir.path(),
        &format!(
            "[cluster]\nbackend = \"slurm\"\n\n[cluster.singularity_sifs]\n\
             \"{spec}\" = \"{}\"\n\n",
            workflow_sif.display()
        ),
        spec,
    );
    let scripts = dir.path().join("scripts");
    run(submit_action_with_sifs(
        workflow,
        scripts.clone(),
        "slurm",
        true,
        vec![format!("{spec}={}", cli_sif.display())],
    ))
    .unwrap();
    let body = std::fs::read_to_string(scripts.join("align.sh")).unwrap();
    assert!(
        body.contains(&cli_sif.display().to_string()),
        "CLI mapping must win over the workflow mapping: {body}"
    );
    assert!(
        !body.contains(&workflow_sif.display().to_string()),
        "the overridden workflow path must not be rendered: {body}"
    );
    assert!(!body.contains(spec), "{body}");
}

#[test]
fn submit_cli_singularity_sif_flag_rejects_invalid_values() {
    for bad in [
        "not-a-pair",
        "relative/path.sif=/shared/sifs/x.sif",
        "docker://x/y=",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let spec = "docker://quay.io/biocontainers/tool:1.0";
        let workflow = singularity_workflow_file(dir.path(), "", spec);
        let err = run(submit_action_with_sifs(
            workflow,
            dir.path().join("scripts"),
            "slurm",
            true,
            vec![bad.to_string()],
        ))
        .unwrap_err()
        .to_string();
        assert!(
            err.contains(&format!("invalid --singularity-sif '{bad}'"))
                && err.contains("expected URI=PATH"),
            "{err}"
        );
    }
}

/// Issue #1388: `cluster submit -b kubernetes` renders a docker /
/// singularity-`docker://` environment as the pod image and drops the
/// local container wrapper from the job command, exactly like
/// `run --profile`. A non-renderable environment keeps the wrapper and is
/// marked `wrapper-fallback` in the manifest.
#[test]
fn submit_renders_container_environments_as_kubernetes_pod_images() {
    // The text the Job actually executes: behind the bash shim for an
    // image-rendered rule (`args = [shim, "sh", text]`), bare for the
    // historical fallback (`args = [text]`). Asserting on `args[0]`
    // alone would inspect the shim and pass vacuously (review M4).
    let executed = |manifest: &serde_json::Value| -> String {
        let args = manifest["spec"]["template"]["spec"]["containers"][0]["args"]
            .as_array()
            .expect("container args")
            .clone();
        if args.first().and_then(|v| v.as_str())
            == Some(oxo_flow_core::environment::CONTAINER_BASH_SHIM)
        {
            args[2].as_str().expect("shim command text").to_string()
        } else {
            args[0].as_str().expect("command text").to_string()
        }
    };
    let dir = tempfile::tempdir().unwrap();
    let scripts = dir.path().join("scripts");
    let workflow = dir.path().join("wf.oxoflow");
    std::fs::write(
        &workflow,
        "[workflow]\nname = \"wf\"\n\
         [[rules]]\nname = \"align\"\nshell = \"bwa mem ref.fa > out.bam\"\n\
         output = [\"out.bam\"]\nenvironment = { singularity = \"docker://quay.io/x/bwa:1\" }\n",
    )
    .unwrap();
    run(submit_action(workflow, scripts.clone(), "kubernetes", true)).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(scripts.join("align.json")).unwrap())
            .unwrap();
    let container = &manifest["spec"]["template"]["spec"]["containers"][0];
    assert_eq!(container["image"], "quay.io/x/bwa:1");
    assert_eq!(
        container["command"],
        serde_json::json!(["/bin/sh", "-c"]),
        "image mode starts the bash-if-available shim from /bin/sh"
    );
    let submitted = executed(&manifest);
    assert!(
        !submitted.contains("singularity exec") && !submitted.contains("apptainer exec"),
        "the executed command must not invoke the local wrapper: {submitted}"
    );
    assert!(
        submitted.contains("bwa mem ref.fa > out.bam"),
        "the executed text must be the rule command: {submitted}"
    );
    assert_eq!(
        manifest["metadata"]["annotations"]["oxoflow.io/environment-render"],
        "image"
    );

    // A conda environment cannot be baked into an image here: the local
    // wrapper stays and the manifest says so.
    let conda_dir = tempfile::tempdir().unwrap();
    let conda_scripts = conda_dir.path().join("scripts");
    let conda_workflow = conda_dir.path().join("wf.oxoflow");
    std::fs::write(
        &conda_workflow,
        "[workflow]\nname = \"wf\"\n\
         [[rules]]\nname = \"qc\"\nshell = \"fastqc in.fq\"\n\
         output = [\"qc.html\"]\nenvironment = { conda = \"envs/qc.yaml\" }\n",
    )
    .unwrap();
    run(submit_action(
        conda_workflow,
        conda_scripts.clone(),
        "kubernetes",
        true,
    ))
    .unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(conda_scripts.join("qc.json")).unwrap())
            .unwrap();
    let submitted = executed(&manifest);
    assert!(
        submitted.contains("conda run"),
        "the fallback must keep the wrapper: {submitted}"
    );
    assert_eq!(
        manifest["metadata"]["annotations"]["oxoflow.io/environment-render"],
        "wrapper-fallback"
    );
}

#[test]
fn cluster_submit_refuses_a_localrule_workflow() {
    // E2: a `localrule = true` rule used to get a rendered cluster
    // script like any other — the directive's whole promise broken by
    // the next `bash submit.sh`. Submit must refuse instead.
    let dir = tempfile::tempdir().unwrap();
    let scripts = dir.path().join("scripts");
    let workflow = localrule_workflow_file(dir.path());
    let err = run(submit_action(workflow, scripts.clone(), "slurm", false)).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("stage_refs") && msg.contains("localrule"),
        "the refusal must name the rule and the directive: {msg}"
    );
    assert!(
        msg.contains("oxo-flow run"),
        "the refusal must point at the local path: {msg}"
    );
    assert!(
        !scripts.join("stage_refs.sh").exists(),
        "no cluster script may be written for a localrule rule"
    );
}

/// SLURM-only: straight array chains go element-wise via `aftercorr`;
/// every guardrail shape keeps the ready-batch `afterok`.
#[test]
fn wrapper_chains_aftercorr_only_for_straight_array_pairs() {
    use oxo_flow_core::backend::cluster::elementwise_aftercorr;

    let dir = tempfile::tempdir().unwrap();
    let order = vec!["align".to_string(), "stats".to_string()];
    let dag = dag_with(&["stats"], &["align"]);
    let out = dir.path();

    // Straight chain, both arrays with the same range → aftercorr.
    std::fs::write(
        out.join("align.sh"),
        "#!/bin/bash\n#SBATCH --array=1-3\ntrue\n",
    )
    .unwrap();
    std::fs::write(
        out.join("stats.sh"),
        "#!/bin/bash\n#SBATCH --array=1-3\ntrue\n",
    )
    .unwrap();
    let wrapper = generate_submit_wrapper(&ClusterBackend::Slurm, &order, &dag, out, None).unwrap();
    assert!(
        wrapper.contains("JOB_IDS[stats]=$(oxo_submit --dependency=aftercorr:${JOB_IDS[align]}"),
        "straight array chain must go element-wise:\n{wrapper}"
    );
    assert!(
        !wrapper.contains("afterok:"),
        "no fallback may remain:\n{wrapper}"
    );

    // Mismatched range → afterok.
    std::fs::write(
        out.join("stats.sh"),
        "#!/bin/bash\n#SBATCH --array=1-4\ntrue\n",
    )
    .unwrap();
    let wrapper = generate_submit_wrapper(&ClusterBackend::Slurm, &order, &dag, out, None).unwrap();
    assert!(
        wrapper.contains("JOB_IDS[stats]=$(oxo_submit --dependency=afterok:${JOB_IDS[align]}"),
        "mismatched range must keep the ready-batch chain:\n{wrapper}"
    );

    // Scalar downstream → afterok.
    std::fs::write(out.join("stats.sh"), "#!/bin/bash\necho hi\n").unwrap();
    let wrapper = generate_submit_wrapper(&ClusterBackend::Slurm, &order, &dag, out, None).unwrap();
    assert!(
        wrapper.contains("afterok:"),
        "scalar downstream must keep afterok:\n{wrapper}"
    );

    // Non-SLURM backends never use aftercorr, arrays or not.
    std::fs::write(
        out.join("stats.sh"),
        "#!/bin/bash\n#SBATCH --array=1-3\ntrue\n",
    )
    .unwrap();
    for backend in [
        ClusterBackend::Pbs,
        ClusterBackend::Sge,
        ClusterBackend::Lsf,
    ] {
        let wrapper = generate_submit_wrapper(&backend, &order, &dag, out, None).unwrap();
        assert!(
            !wrapper.contains("aftercorr"),
            "{backend} must not emit aftercorr:\n{wrapper}"
        );
    }

    // The decision function itself stays honest: a fan-in (two deps) can
    // never be element-wise — `elementwise_aftercorr` is only reached
    // with one dep, and the wrapper's per-dep check below covers that.
    assert!(elementwise_aftercorr(
        "#SBATCH --array=1-3\n",
        "#SBATCH --array=1-3\n"
    ));
}

#[test]
fn wrapper_falls_back_to_afterok_for_fan_in_and_missing_scripts() {
    let dir = tempfile::tempdir().unwrap();
    let order = vec!["merge".to_string()];
    let dag = dag_with(&["merge"], &["a", "b"]);
    let out = dir.path();
    std::fs::write(out.join("a.sh"), "#!/bin/bash\n#SBATCH --array=1-3\ntrue\n").unwrap();
    std::fs::write(out.join("b.sh"), "#!/bin/bash\n#SBATCH --array=1-3\ntrue\n").unwrap();
    std::fs::write(
        out.join("merge.sh"),
        "#!/bin/bash\n#SBATCH --array=1-3\ntrue\n",
    )
    .unwrap();
    // Even with every script present and all three ranges identical, a
    // downstream with TWO dependencies must never go element-wise —
    // aftercorr can only pair one upstream per downstream.
    let wrapper = generate_submit_wrapper(&ClusterBackend::Slurm, &order, &dag, out, None).unwrap();
    assert!(
        wrapper.contains("--dependency=afterok:${JOB_IDS[a]}:${JOB_IDS[b]}")
            || wrapper.contains("--dependency=afterok:${JOB_IDS[b]}:${JOB_IDS[a]}"),
        "fan-in keeps the ready-batch chain:\n{wrapper}"
    );

    // A missing script must also degrade to afterok, never break
    // wrapper generation.
    std::fs::remove_file(out.join("merge.sh")).unwrap();
    let wrapper = generate_submit_wrapper(&ClusterBackend::Slurm, &order, &dag, out, None).unwrap();
    assert!(
        wrapper.contains("--dependency=afterok:${JOB_IDS[a]}:${JOB_IDS[b]}")
            || wrapper.contains("--dependency=afterok:${JOB_IDS[b]}:${JOB_IDS[a]}"),
        "missing merge.sh degrades to afterok:\n{wrapper}"
    );
}

// ── Run-aware status/logs (issue #1085) ───────────────────────────

/// A realistic `run --profile` layout: two instances under
/// `.oxo-flow/runs/<stamp>/jobs/`, plus the engine's captured logs.
fn run_dir_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let wf = root.path().join("wf");
    let run_dir = wf.join(".oxo-flow/runs/2026-01-01T00-00-00-000");
    std::fs::create_dir_all(run_dir.join("jobs/mixcr_all_S1")).unwrap();
    std::fs::create_dir_all(run_dir.join("jobs/trust4_all_S1")).unwrap();
    std::fs::create_dir_all(wf.join("logs")).unwrap();
    std::fs::write(run_dir.join("jobs/mixcr_all_S1/job.id"), "1400_1\n").unwrap();
    std::fs::write(
        run_dir.join("jobs/mixcr_all_S1/status.json"),
        r#"{"state":"PENDING","job_id":"1400_1","command":"mixcr run"}"#,
    )
    .unwrap();
    std::fs::write(run_dir.join("jobs/trust4_all_S1/job.id"), "1401_2").unwrap();
    std::fs::write(
        run_dir.join("jobs/trust4_all_S1/status.json"),
        r#"{"state":"COMPLETED","job_id":"1401_2","submitted_at":"2026-01-01T00:00:00.000Z","finished_at":"2026-01-01T00:02:05.000Z","exit_code":0,"elapsed_secs":125}"#,
    )
    .unwrap();
    std::fs::write(wf.join("logs/mixcr_all_S1.out"), "alignment 93%\n").unwrap();
    std::fs::write(wf.join("logs/mixcr_all_S1.err"), "warn: low reads\n").unwrap();
    // Array-submission bookkeeping: a template container with a chunk
    // script and no per-instance files. It must not surface as a rule
    // instance.
    let chunk = run_dir.join("jobs/mixcr_template/chunk-1");
    std::fs::create_dir_all(&chunk).unwrap();
    std::fs::write(chunk.join("job.sh"), "#!/bin/bash\ntrue\n").unwrap();
    (root, wf, run_dir)
}

#[test]
fn run_dir_maps_instances_to_scheduler_ids() {
    // Issue #1085 C2: `jobs/<instance>/job.id` already records the
    // mapping — status just never used it.
    let (_root, wf, run_dir) = run_dir_fixture();
    let mut instances = load_run_instances(&run_dir).unwrap();
    assert_eq!(
        instances.len(),
        2,
        "array chunk containers are not instances: {instances:?}"
    );
    assert_eq!(instances[0].instance, "mixcr_all_S1");
    assert_eq!(instances[0].job_id.as_deref(), Some("1400_1"));
    assert_eq!(instances[0].state, "pending");
    assert_eq!(instances[1].exit_code, Some(0));
    assert_eq!(instances[1].elapsed_label(), "0:02:05");
    assert_eq!(
        run_workdir(&run_dir),
        Some(wf.canonicalize().unwrap()),
        "the run directory must resolve back to its workflow workdir"
    );

    // The live scheduler overlays only its own verdicts; an Unknown
    // answer (job already left the queue) leaves the recorded state.
    overlay_scheduler_states(
        &mut instances,
        &[("1400_1".to_string(), BackendJobStatus::Running)],
    );
    assert_eq!(instances[0].state, "running");

    let counts = state_counts(&instances);
    assert_eq!(counts.get("running"), Some(&1));
    assert_eq!(counts.get("completed"), Some(&1));
    assert!(
        instance_tsv(&instances[0]).starts_with("mixcr_all_S1\t1400_1\trunning\t"),
        "machine row must carry instance/id/state: {}",
        instance_tsv(&instances[0])
    );
}

#[test]
fn captured_logs_prefer_child_output_and_apply_tail() {
    // Issue #1085 C3: the engine writes logs/<instance>.out/.err for
    // every job, accounting or not.
    let (_root, wf, _run_dir) = run_dir_fixture();
    let logs = read_captured_logs(&wf, "mixcr_all_S1", None, ClusterBackend::Slurm).unwrap();
    assert!(logs.contains("alignment 93%"));
    assert!(logs.contains("warn: low reads"));
    assert!(read_captured_logs(&wf, "no_such_instance", None, ClusterBackend::Slurm).is_none());
    assert_eq!(tail_lines("a\nb\nc\n", Some(2)), "b\nc\n");
    assert_eq!(tail_lines("a\nb\n", None), "a\nb\n");
}

#[test]
fn array_instance_logs_resolve_from_the_rendered_script() {
    // Real deployments submit thousands of sibling instances as
    // scheduler arrays; the log directive then carries `%A_%a`, not the
    // instance name (issue #1085 C3 — the capture must still be found).
    let root = tempfile::tempdir().unwrap();
    let wf = root.path().join("wf");
    let instance_dir = wf.join(".oxo-flow/runs/2026-01-01/jobs/mixcr_all_S1");
    std::fs::create_dir_all(&instance_dir).unwrap();
    std::fs::create_dir_all(wf.join("logs")).unwrap();
    std::fs::write(instance_dir.join("job.id"), "1401_2").unwrap();
    std::fs::write(
        instance_dir.join("job.sh"),
        "#!/bin/bash\n#SBATCH --output=logs/mixcr.%A_%a.out\n#SBATCH --error=logs/mixcr.%A_%a.err\n",
    )
    .unwrap();
    std::fs::write(wf.join("logs/mixcr.1401_2.out"), "array element output\n").unwrap();

    let logs = read_captured_logs(
        &wf,
        "mixcr_all_S1",
        Some(&instance_dir),
        ClusterBackend::Slurm,
    )
    .unwrap();
    assert!(logs.contains("array element output"), "{logs}");
    assert!(
        logs.contains("mixcr.1401_2.out"),
        "source must be named: {logs}"
    );
}

#[test]
fn logs_fallback_chain_skips_failed_sources() {
    // Issue #1085 C3: without sacct the command must fall through to
    // the next source, not exit with "failed to fetch job logs".
    assert_eq!(
        first_log_source(vec![
            ("run-dir", Some("captured".into())),
            ("accounting", Some("sacct".into())),
        ]),
        Some(("run-dir", "captured".to_string()))
    );
    assert_eq!(
        first_log_source(vec![
            ("run-dir", None),
            ("accounting", Some("   ".into())),
            ("scontrol", Some("JobState=RUNNING".into())),
        ]),
        Some(("scontrol", "JobState=RUNNING".to_string()))
    );
    assert_eq!(
        first_log_source(vec![("run-dir", None), ("accounting", None)]),
        None
    );
}

/// The dependency-aware submit wrapper shells the same CLI grammar the
/// executor issues. The GCP helper used to call
/// `gcloud batch jobs submit "$@" --query 'name' --format=…`: `--query`
/// is an AWS CLI flag gcloud rejects as an unknown argument, the script
/// path landed in the positional JOB slot, `--config` was missing, and
/// `id="$out"` recorded the printed Job resource (not a bare id) as the
/// dependency key. Pin the corrected shape, and check AWS/Tencent for
/// the same class of bug.
#[test]
fn cloud_submit_helpers_match_the_vendor_cli_grammar() {
    let gcp = generate_submit_helper(&ClusterBackend::GcpBatch, Some("us-central1"));
    assert!(
        gcp.contains("gcloud batch jobs submit \"$id\" --config \"$1\""),
        "the id is positional and the manifest is a plain --config path: {gcp}"
    );
    assert!(
        !gcp.contains("--query"),
        "gcloud has no --query flag (AWS only): {gcp}"
    );
    assert!(
        !gcp.contains("file://"),
        "gcloud --config takes no URI scheme: {gcp}"
    );
    assert!(
        gcp.contains("--location 'us-central1'"),
        "the location resolves the bare id: {gcp}"
    );
    let aws = generate_submit_helper(&ClusterBackend::AwsBatch, None);
    assert!(
        aws.contains("--query 'jobId' --output text"),
        "aws-cli's --query is the real flag and yields the bare id: {aws}"
    );
    let tencent = generate_submit_helper(&ClusterBackend::TencentBatch, Some("ap-shanghai-5"));
    assert!(
        !tencent.contains("--query"),
        "tccli has no --query flag: {tencent}"
    );
    assert!(
        tencent.contains("--region 'ap-shanghai'"),
        "the zone-derived region scopes the call: {tencent}"
    );
    assert!(
        tencent.contains("JobId"),
        "the JobId is parsed out of the unwrapped tccli body: {tencent}"
    );
}
