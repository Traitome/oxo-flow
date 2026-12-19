//! Dependency-aware submit-script generation for `cluster submit
//! --with-dependencies` (issue #1490 split). The helper and the wrapper must
//! agree with the live submit path's job-id grammar.

use anyhow::Result;
use oxo_flow_core::backend::cluster::elementwise_aftercorr;
use oxo_flow_core::cluster::ClusterBackend;
use oxo_flow_core::dag::WorkflowDag;
use std::path::Path;

/// Emit the `oxo_submit` shell helper: submits a script and echoes the bare
/// scheduler job id.
///
/// Only PBS's `qsub` prints an id a dependency flag can consume directly.
/// SLURM needs `--parsable`; SGE and LSF print sentences. Chaining raw
/// submit output into `--dependency=afterok:` produced
/// `afterok:Submitted batch job 12345` and broke silently (issue #74
/// phase-1 item 1). The patterns mirror `parse_job_id` in
/// `oxo_flow_core::backend::cluster` so the wrapper and the live submit
/// path agree on what a job id is.
///
/// `selector` is the profile's `queue` value where the cloud CLI needs it
/// to address the submission (GCP location, Tencent placement zone).
pub(super) fn generate_submit_helper(backend: &ClusterBackend, selector: Option<&str>) -> String {
    let quote = oxo_flow_core::environment::escape_for_sh_single_quote;
    let body: String = match backend {
        // `--parsable` prints a bare id, or `<id>;<cluster>` on federated
        // clusters — keep the id.
        ClusterBackend::Slurm => {
            "  out=$(sbatch --parsable \"$@\") || return $?\n  id=${out%%;*}\n".to_string()
        }
        // qsub already prints a bare id (`12345.headnode` is accepted
        // verbatim by `-W depend=`). Exactly one token, or fall through to
        // the error path — mashing multi-token output together would feed a
        // garbage id to the next job's `-W depend=`.
        ClusterBackend::Pbs => {
            "  out=$(qsub \"$@\") || return $?\n  set -- $out\n  if [ $# -eq 1 ]; then id=\"$1\"; else id=\"\"; fi\n".to_string()
        }
        // "Your job 12345 (\"align\") has been submitted"
        ClusterBackend::Sge => {
            "  out=$(qsub \"$@\") || return $?\n  id=$(printf '%s' \"$out\" | grep -oE 'Your job(-array)? [0-9]+' | grep -oE '[0-9]+$')\n".to_string()
        }
        // "Job <12345> is submitted to queue <normal>."
        ClusterBackend::Lsf => {
            "  out=$(bsub \"$@\") || return $?\n  id=$(printf '%s' \"$out\" | grep -oE 'Job <[0-9]+>' | grep -oE '[0-9]+')\n".to_string()
        }
        ClusterBackend::Kubernetes => {
            "  out=$(kubectl create -f \"$@\" -o jsonpath='{.metadata.name}') || return $?\n  id=\"$out\"\n".to_string()
        }
        ClusterBackend::AwsBatch => {
            "  out=$(aws batch submit-job --cli-input-json file://\"$@\" --query 'jobId' --output text) || return $?\n  id=\"$out\"\n".to_string()
        }
        ClusterBackend::GcpBatch => {
            // `gcloud batch jobs submit` takes a job id positionally and
            // the manifest via --config as a PLAIN local path (a `file://`
            // prefix fails with "file not found"). No `--query` flag exists
            // in gcloud — the id is minted here, submitted, and echoed.
            let location = selector
                .map(|loc| format!(" --location '{}'", quote(loc)))
                .unwrap_or_default();
            format!(
                "  id=\"oxoflow-$(basename \"$1\" .json | tr '[:upper:]_' '[:lower:]-' | \
                 sed 's/[^a-z0-9-]//g' | cut -c1-41)-$(date +%s)\"\n\
                 \x20 out=$(gcloud batch jobs submit \"$id\" --config \"$1\"{location}) || return $?\n"
            )
        }
        ClusterBackend::TencentBatch => {
            let region = selector
                .map(|zone| {
                    format!(
                        " --region '{}'",
                        quote(oxo_flow_core::backend::tencent_batch::region_from_zone(zone))
                    )
                })
                .unwrap_or_default();
            // tccli prints the unwrapped response body (`{"JobId": …}`);
            // the grep accepts that and the API envelope's spelling.
            format!(
                "  out=$(tccli batch SubmitJob --cli-input-json file://\"$@\" --output json{region}) || return $?\n\
                 \x20 id=$(printf '%s' \"$out\" | grep -oE '\"JobId\": ?\"[^\"]+\"' | grep -oE 'job-[a-z0-9]+')\n"
            )
        }
    };

    let mut helper = String::new();
    helper.push_str("# Submit one script and echo its scheduler job id.\n");
    helper.push_str("oxo_submit() {\n");
    helper.push_str("  local out id\n");
    helper.push_str(&body);
    helper.push_str("  if [ -z \"$id\" ]; then\n");
    helper.push_str("    echo \"oxo-flow: cannot parse job id from: $out\" >&2\n");
    helper.push_str("    return 1\n");
    helper.push_str("  fi\n");
    helper.push_str("  printf '%s' \"$id\"\n");
    helper.push_str("}\n\n");
    helper
}

/// Read a rendered script for the aftercorr decision. Failure is not an
/// error: the decision is an optimization on top of a correct default, so
/// an unreadable script just means the ready-batch dependency.
fn read_script(output_dir: &Path, rule: &str) -> String {
    std::fs::read_to_string(output_dir.join(format!("{rule}.sh"))).unwrap_or_default()
}

/// Generate a submit wrapper script. HPC wrappers track job IDs and wire
/// dependency flags; cloud wrappers submit manifests immediately in plan
/// order without dependency links.
pub(super) fn generate_submit_wrapper(
    backend: &ClusterBackend,
    order: &[String],
    dag: &WorkflowDag,
    output_dir: &Path,
    selector: Option<&str>,
) -> Result<String> {
    let mut script = String::new();
    script.push_str("#!/bin/bash\n");
    if backend.is_hpc_scheduler() {
        script.push_str("# Auto-generated dependency-aware submit script\n");
    } else {
        script.push_str("# Auto-generated submit script (no scheduler dependency links)\n");
    }
    script.push_str("# Generated by oxo-flow\n\n");
    script.push_str("set -e\n\n");
    script.push_str("# Track job IDs\ndeclare -A JOB_IDS\n\n");
    script.push_str(&generate_submit_helper(backend, selector));

    // Generate submit commands for each rule in order
    let ext = oxo_flow_core::cluster::job_file_extension(backend);
    for rule_name in order {
        let script_name = format!("{rule_name}.{ext}");
        let script_path = output_dir.join(&script_name);

        // Get dependencies for this rule
        let deps = dag.dependencies(rule_name).unwrap_or_default();
        let dep_job_refs: Vec<String> = deps
            .iter()
            .map(|d| format!("${{JOB_IDS[{}]}}", d))
            .collect();

        script.push_str(&format!("echo 'Submitting {}...'\n", rule_name));

        // Add dependency specification if there are dependencies
        if !dep_job_refs.is_empty() {
            match backend {
                ClusterBackend::Slurm => {
                    // Element-wise chaining (issue #371): when the single
                    // upstream and this rule are both straight arrays with
                    // the same index range, `aftercorr` pairs elements 1:1
                    // and pipelines the chain (a field trial recorded in
                    // issue #355 suggested a makespan reduction, but no
                    // benchmark artifact is committed, so this is a
                    // workload-dependent expectation, not a claimed
                    // speedup). The decision reads the WRITTEN scripts —
                    // the only source of truth for `--array` directives
                    // arriving via `--extra-arg`. Any other shape keeps the
                    // known-safe ready-batch `afterok:`.
                    let dep_flag = match deps.as_slice() {
                        [dep]
                            if elementwise_aftercorr(
                                &read_script(output_dir, dep),
                                &read_script(output_dir, rule_name),
                            ) =>
                        {
                            format!("aftercorr:${{JOB_IDS[{dep}]}}")
                        }
                        _ => format!("afterok:{}", dep_job_refs.join(":")),
                    };
                    script.push_str(&format!(
                        "JOB_IDS[{}]=$(oxo_submit --dependency={} {})\n",
                        rule_name,
                        dep_flag,
                        script_path.display()
                    ));
                }
                ClusterBackend::Pbs => {
                    // PBS uses -W depend=afterok:jobid
                    let dep_str = dep_job_refs.join(":");
                    script.push_str(&format!(
                        "JOB_IDS[{}]=$(oxo_submit -W depend=afterok:{} {})\n",
                        rule_name,
                        dep_str,
                        script_path.display()
                    ));
                }
                ClusterBackend::Sge => {
                    // SGE takes one comma-separated -hold_jid list; a repeated
                    // flag would keep only the last dependency.
                    let hold_jid = dep_job_refs.join(",");
                    script.push_str(&format!(
                        "JOB_IDS[{}]=$(oxo_submit -hold_jid {} {})\n",
                        rule_name,
                        hold_jid,
                        script_path.display()
                    ));
                }
                ClusterBackend::Lsf => {
                    // LSF uses -w 'ended(jobid)'. DOUBLE quotes in the
                    // generated script: single quotes would keep the
                    // ${JOB_IDS[..]} reference literal and the dependency
                    // chain would silently never chain (caught live on
                    // tx-ubuntu's mock bsub).
                    let dep_str = dep_job_refs
                        .iter()
                        .map(|d| format!("ended({})", d))
                        .collect::<Vec<_>>()
                        .join(" && ");
                    script.push_str(&format!(
                        "JOB_IDS[{}]=$(oxo_submit -w \"{}\" {})\n",
                        rule_name,
                        dep_str,
                        script_path.display()
                    ));
                }
                ClusterBackend::Kubernetes
                | ClusterBackend::AwsBatch
                | ClusterBackend::GcpBatch
                | ClusterBackend::TencentBatch => {
                    script.push_str(&format!(
                        "JOB_IDS[{}]=\"$(oxo_submit {})\"\n",
                        rule_name,
                        script_path.display()
                    ));
                }
            }
        } else {
            // No dependencies
            script.push_str(&format!(
                "JOB_IDS[{}]=$(oxo_submit {})\n",
                rule_name,
                script_path.display()
            ));
        }

        // Double quotes: the id has to expand, not print literally.
        script.push_str(&format!(
            "echo \"  Submitted {} as job ID: ${{JOB_IDS[{}]}}\"\n\n",
            rule_name, rule_name
        ));
    }

    script.push_str("echo 'All jobs submitted successfully!'\n");
    script.push_str("echo 'Job ID mapping:'\n");
    script.push_str("for name in \"${!JOB_IDS[@]}\"; do\n");
    script.push_str("  echo \"  $name: ${JOB_IDS[$name]}\"\n");
    script.push_str("done\n");

    Ok(script)
}
