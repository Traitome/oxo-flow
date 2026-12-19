//! Reference/prune bookkeeping: rule_resource_rows, RefRecord, source_content_sig, free_kilobytes, age_ready_list, suggest_jobs (#948 P2-5).

use super::*;

/// Per-rule resource rows for the `--json` summary (issue #163): the same
/// data the report's Benchmarks table shows — wall time, sampled peak RSS,
/// sampled CPU seconds, retries — keyed by rule, deterministic order.
/// Empty for aborted paths where no checkpoint summary is meaningful.
pub(crate) fn rule_resource_rows(
    checkpoint: &oxo_flow_core::executor::checkpoint::CheckpointState,
) -> Vec<serde_json::Value> {
    let mut names: Vec<&String> = checkpoint.benchmarks.keys().collect();
    names.sort_unstable();
    names
        .into_iter()
        .map(|name| {
            let b = &checkpoint.benchmarks[name];
            // Issue #690: a stale failed_rules entry with a recorded
            // when-false verdict was gated off, not failed.
            let status = if checkpoint.completed_rules.contains(name) {
                "completed"
            } else if checkpoint.failed_rules.contains(name) {
                if checkpoint.when_verdicts.get(name) == Some(&false) {
                    "skipped_by_when"
                } else {
                    "failed"
                }
            } else {
                "running"
            };
            serde_json::json!({
                "rule": name,
                "status": status,
                "wall_time_secs": b.wall_time_secs,
                // Synthetic up-to-date records (issue #324 F-1) carry a 0.0
                // placeholder wall time — JSON consumers can distinguish
                // them from real measurements via this marker.
                "recorded_as": b.recorded_as,
                "peak_rss_mb": b.max_memory_mb,
                "cpu_seconds": b.cpu_seconds,
                "retries": b.retries,
            })
        })
        .collect()
}

/// Stored reference state: the decision fingerprint plus the source's
/// content signature (size + full content hash for small files) at the
/// time it was recorded. The signature enables the path-migration
/// exemption — identical content at a new path skips the rebuild.
#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
pub(crate) struct RefRecord {
    pub(crate) fingerprint: String,
    pub(crate) content_sig: Option<String>,
    /// The source path as declared in the workflow (the input needed to
    /// reconstruct the resolved path) this record was computed against —
    /// re-resolved with config/wildcard expansion anchored to the workflow
    /// directory, the exemption re-fingerprints with it to prove a
    /// fingerprint change is a PURE path migration.
    pub(crate) source_path: Option<String>,
}

/// Resolve a declared reference source the way freshness checks see it:
/// config/wildcard-expanded, with relative paths anchored to the workflow
/// directory (issue #427; outputs stay anchored to the run workdir).
fn resolve_reference_source(
    source: &str,
    workflow_dir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> std::path::PathBuf {
    let expanded =
        oxo_flow_core::executor::checkpoint::expand_config_in_path(source, wildcard_values);
    let path = Path::new(&expanded);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        workflow_dir.join(path)
    }
}

/// Content signature of a reference SOURCE: `size:<bytes>` plus
/// `|hash:<sha256>` for files under the manifest hash cap. Directories
/// and large files return `None` — the path-migration exemption requires
/// the strong hash component, so anything weaker never skips a rebuild.
pub(crate) fn source_content_sig(path: &std::path::Path) -> Option<String> {
    let md = std::fs::metadata(path).ok()?;
    if !md.is_file() {
        return None;
    }
    let mut sig = format!("size:{}", md.len());
    if let Some(hash) = oxo_flow_core::executor::checkpoint::content_hash_if_small(path, &md) {
        sig.push_str(&format!("|hash:{hash}"));
    }
    Some(sig)
}

/// Persist the reference-checkpoint state map (`auto_build_references`
/// persists after every mutation so a crash never loses an adoption or a
/// rebuild's fingerprint). Best-effort: a failed write degrades to an
/// in-memory-only state, matching the other checkpoint writes.
fn persist_ref_state(ref_checkpoint: &std::path::Path, ref_state: &HashMap<String, RefRecord>) {
    if let Some(parent) = ref_checkpoint.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Ordered keys: this file is an auditable artifact (users diff/resume
    // from it), so HashMap iteration order must not scramble it between runs.
    let ordered: std::collections::BTreeMap<&String, &RefRecord> = ref_state.iter().collect();
    let body = match serde_json::to_string(&ordered) {
        Ok(json) => json,
        Err(e) => {
            tracing::warn!("reference checkpoint serialization failed: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(ref_checkpoint, body) {
        tracing::warn!("reference checkpoint write failed: {e}");
    }
}

/// Free disk space in KiB on the filesystem holding `path`, read from
/// `df -Pk` (the portable POSIX form; parses the Available column of the
/// mount line). `None` when df is unavailable or the output is unparsable —
/// the pre-flight degrades to no check rather than blocking the run.
pub(crate) fn free_kilobytes(path: &std::path::Path) -> Option<u64> {
    let out = std::process::Command::new("df")
        .args(["-Pk", path.to_str()?])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    // The last line is the mount that actually holds the path.
    let line = stdout.lines().next_back()?;
    line.split_whitespace().nth(3)?.parse().ok()
}

/// Sorts the scheduler's ready list by effective priority: declared priority
/// plus rounds already waited (the aging counter of issue #123). Effective
/// priority ties follow `dispatch` — name order by default, sample-aware
/// ordering under `[engine] dispatch_order = "sample"` (issue #1089). Pure
/// and unit-tested — the dispatch loop feeds it the live ready list every
/// round, so passed-over rules gain priority until submitted.
pub(crate) fn age_ready_list(
    mut ready: Vec<String>,
    order_set: &std::collections::HashSet<String>,
    submitted: &std::collections::HashSet<String>,
    priority_map: &std::collections::HashMap<String, i32>,
    waited: &std::collections::HashMap<String, i32>,
    dispatch: &oxo_flow_core::scheduler::DispatchKeys,
) -> Vec<String> {
    ready.retain(|name| order_set.contains(name) && !submitted.contains(name));
    ready.sort_by(|a, b| {
        let pa = priority_map.get(a).copied().unwrap_or(0) + waited.get(a).copied().unwrap_or(0);
        let pb = priority_map.get(b).copied().unwrap_or(0) + waited.get(b).copied().unwrap_or(0);
        pb.cmp(&pa).then_with(|| dispatch.cmp_names(a, b))
    });
    ready
}

/// Suggest a `-j` (max concurrent jobs) value for the workflow on this
/// machine, evaluated **per parallel group** (issue #361).
///
/// For every wave: the wider of (wave width) and (cores ÷ heaviest rule in
/// that wave) is the number of jobs that wave can sustain. The suggestion
/// is the maximum across waves, so a light wide wave is never starved by
/// an unrelated heavy wave elsewhere in the DAG — the old global
/// `cores / max_threads_per_rule` formula measured 1.7–3.7× makespan loss
/// on mixed DAGs. The engine's resource pool already enforces declared
/// threads, so a generous suggestion is safe: this is a performance hint,
/// not an oversubscription gate.
pub(crate) fn suggest_jobs(
    config: &WorkflowConfig,
    groups: &[Vec<String>],
    system_threads: u32,
) -> u32 {
    let system_threads = system_threads.max(1);
    let wave_capacity = |names: &[String]| -> u32 {
        let max_threads = names
            .iter()
            .filter_map(|n| config.get_rule(n))
            .map(|r| r.effective_threads())
            .max()
            .unwrap_or(1)
            .max(1);
        (system_threads / max_threads)
            .min(names.len() as u32)
            .max(1)
    };
    groups
        .iter()
        .map(|g| wave_capacity(g))
        .max()
        .unwrap_or(1)
        .clamp(1, system_threads)
}

/// Effective thread ceiling for a LOCAL run: host-detected threads bounded
/// by `[resource_budget] max_threads` and, when supplied, the `--max-threads`
/// request (`0` = auto/unset). This is the same ceiling `dry-run` previews
/// (issue #1080), factored out so `-j 0` auto (issue #1562) cannot propose
/// more concurrency than the run is actually allowed to use.
pub(crate) fn effective_thread_ceiling(config: &WorkflowConfig, cli_max_threads: u32) -> u32 {
    let detected = oxo_flow_core::executor::process::detect_system_threads();
    let budget_cap = config
        .resource_budget
        .as_ref()
        .and_then(|budget| budget.max_threads);
    let ceiling = budget_cap.map_or(detected, |cap| detected.min(cap));
    let ceiling = if cli_max_threads > 0 {
        ceiling.min(cli_max_threads)
    } else {
        ceiling
    };
    ceiling.max(1)
}

/// Resolve the requested `-j` value. `0` is the "auto" sentinel (issue
/// #1562): it becomes the per-wave parallel width from [`suggest_jobs`],
/// bounded by `system_threads`. Any other value is honored verbatim. The
/// caller is responsible for the `>= 1` clamp.
pub(crate) fn resolve_jobs(
    requested: usize,
    config: &WorkflowConfig,
    groups: &[Vec<String>],
    system_threads: u32,
) -> usize {
    if requested == 0 {
        suggest_jobs(config, groups, system_threads) as usize
    } else {
        requested
    }
}

/// The width `dry-run` advertises and `run -j 0` resolves to: the
/// per-wave suggestion bounded by the same `[resource_budget] max_jobs`
/// clamp the run applies. Keeping this in one helper prevents the preview
/// from advertising more concurrency than the run will actually use.
pub(crate) fn suggest_jobs_for_preview(
    config: &WorkflowConfig,
    groups: &[Vec<String>],
    system_threads: u32,
) -> u32 {
    let mut jobs = suggest_jobs(config, groups, system_threads) as usize;
    clamp_jobs_to_budget(config, &mut jobs);
    jobs.min(u32::MAX as usize) as u32
}

/// Clamp the effective job count to `[resource_budget] max_jobs` (issue
/// #1013 E1). The cap is on TOTAL concurrency, so it is re-applied after
/// `-j 0` auto-resolution — otherwise auto could propose more jobs than the
/// workflow budget allows (issue #1562).
pub(crate) fn clamp_jobs_to_budget(config: &WorkflowConfig, jobs: &mut usize) {
    if let Some(max_jobs) = config.resource_budget.as_ref().and_then(|b| b.max_jobs)
        && *jobs > max_jobs
    {
        eprintln!(
            "  {} [resource_budget] max_jobs = {} caps the requested -j {} — running at most {} jobs concurrently",
            "Warning:".bold().yellow(),
            max_jobs,
            jobs,
            max_jobs
        );
        *jobs = max_jobs;
    }
}

/// Path of the reference-state checkpoint beside the run checkpoint.
fn reference_checkpoint_path(checkpoint_path: &Path) -> PathBuf {
    checkpoint_path
        .parent()
        .unwrap_or(Path::new("."))
        .join("reference-checkpoint.json")
}

/// Pre-migration nested location of the reference checkpoint.
fn legacy_reference_checkpoint_path(ref_checkpoint: &Path) -> PathBuf {
    ref_checkpoint
        .parent()
        .unwrap_or(Path::new("."))
        .join(".oxo-flow/reference-checkpoint.json")
}

/// Load the reference-state map from `ref_checkpoint`, accepting every
/// historical format (current `RefRecord` map, legacy name→fingerprint
/// map, and bare name list). Read-only: migration/adoption writes stay in
/// `auto_build_references`.
fn load_ref_checkpoint_state(ref_checkpoint: &Path) -> HashMap<String, RefRecord> {
    if !ref_checkpoint.exists() {
        return HashMap::new();
    }
    let raw = std::fs::read_to_string(ref_checkpoint).unwrap_or_default();
    serde_json::from_str::<HashMap<String, RefRecord>>(&raw)
        .ok()
        .or_else(|| {
            // Legacy formats: a plain name→fingerprint map, or a
            // bare name list — adopted with no content signature.
            serde_json::from_str::<HashMap<String, String>>(&raw)
                .ok()
                .map(|m| {
                    m.into_iter()
                        .map(|(k, v)| {
                            (
                                k,
                                RefRecord {
                                    fingerprint: v,
                                    content_sig: None,
                                    source_path: None,
                                },
                            )
                        })
                        .collect()
                })
        })
        .or_else(|| {
            serde_json::from_str::<Vec<String>>(&raw)
                .map(|names| {
                    names
                        .into_iter()
                        .map(|n| {
                            (
                                n,
                                RefRecord {
                                    fingerprint: String::new(),
                                    content_sig: None,
                                    source_path: None,
                                },
                            )
                        })
                        .collect::<HashMap<String, RefRecord>>()
                })
                .ok()
        })
        .unwrap_or_default()
}

/// Freshness verdict for one `[[references]]` entry, shared by the build
/// phase and the read-only `dry-run` preview so both can never disagree.
#[derive(Debug)]
enum RefDecision {
    /// Existing artifact is current (or untracked but present) — no build.
    UpToDate,
    /// Legacy entry with an empty fingerprint: adopt the current state
    /// WITHOUT rebuilding (the caller persists the adoption).
    AdoptLegacy,
    /// Fingerprint changed only because the source moved to a new path with
    /// byte-identical content: update the record WITHOUT rebuilding.
    AdoptMoved,
    /// The artifact must be rebuilt for the given reason.
    Build(&'static str),
}

/// Everything the freshness decision computed for one reference, passed back
/// to the caller so fingerprints/signatures are never computed twice.
struct RefEvaluation {
    output_path: String,
    resolved_source: Option<std::path::PathBuf>,
    current_fp: String,
    current_sig: Option<String>,
    stored: Option<RefRecord>,
    decision: RefDecision,
}

/// The backend the resolver selects for a reference's environment on this
/// host (issue #1605): author `prefer` + operator preference + capability.
fn reference_selected_backend(
    config: &WorkflowConfig,
    ref_def: &oxo_flow_core::config::ReferenceDef,
) -> Option<String> {
    let env = ref_def.environment.as_ref()?;
    if env.is_empty() {
        return None;
    }
    let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer_lenient(config);
    let resolver = oxo_flow_core::environment::EnvironmentResolver::new()
        .with_operator_prefer(operator_prefer);
    Some(resolver.selected_backend_or_offline(env).to_string())
}

/// Decide whether one `[[references]]` entry needs a (re)build. Pure/read-only:
/// performs no filesystem writes. Both `auto_build_references` (which then
/// acts on the decision) and `references_needing_build` call this, so the
/// preview reports exactly what the run will build.
fn evaluate_reference_freshness(
    config: &WorkflowConfig,
    ref_def: &oxo_flow_core::config::ReferenceDef,
    ref_workdir: &Path,
    workflow_dir: &Path,
    wildcard_values: &HashMap<String, String>,
    ref_state: &HashMap<String, RefRecord>,
) -> RefEvaluation {
    let output_path = oxo_flow_core::executor::checkpoint::expand_config_in_path(
        &ref_def.output,
        wildcard_values,
    );
    let output_full = ref_workdir.join(&output_path);
    // Issue #427: the SOURCE is a workflow-shipped file — anchor it to the
    // workflow directory, not the run workdir, so existence probes,
    // fingerprints, and content signatures all see the same file regardless
    // of --workdir. (Outputs stay anchored to the run workdir: they are run
    // artifacts.)
    let resolved_source = ref_def
        .source
        .as_deref()
        .map(|source| resolve_reference_source(source, workflow_dir, wildcard_values));
    let selected_backend = reference_selected_backend(config, ref_def);
    let current_fp = oxo_flow_core::config_impact::reference_fingerprint_with_selected(
        ref_def,
        &config.config,
        resolved_source.as_deref(),
        selected_backend.as_deref(),
    );
    let stored: Option<RefRecord> = ref_state.get(&ref_def.name).cloned();
    // Content signature of the CURRENT source (size + full content hash for
    // small files). Equality with the stored signature means the source is a
    // byte-identical copy at a new path — the fingerprint differs only in the
    // path string, so a rebuild would reproduce identical output (issue #142
    // follow-up).
    let current_sig = resolved_source.as_deref().and_then(source_content_sig);

    // The freshness check comes FIRST so an mtime-only touch reports the
    // accurate reason; a fingerprint mismatch then covers definition edits,
    // referenced-config changes, and content changes the freshness check
    // cannot see (same-path, timestamp-preserving rewrites).
    let source_newer = resolved_source.as_deref().is_some_and(|p| {
        p.exists() && oxo_flow_core::executor::checkpoint::file_is_newer(p, &output_full)
    });
    let decision = if !output_full.exists() {
        RefDecision::Build("output missing")
    } else if stored.as_ref().is_some_and(|r| r.fingerprint.is_empty()) {
        // Legacy entry: adopt the current fingerprint without rebuilding. The
        // caller must PERSIST the adoption — an in-memory-only adopt would
        // leave the entry "" forever: every future run would silently
        // re-adopt the CURRENT source state and the content guard could
        // never engage.
        RefDecision::AdoptLegacy
    } else if source_newer {
        RefDecision::Build("source is newer than output")
    } else if stored.as_ref().is_some_and(|r| r.fingerprint != current_fp) {
        // The fingerprint changed. One benign cause: a pure PATH migration —
        // the same byte content now lives at a new location (live:
        // --arg index=/new/path where /new/path is a content copy). PROOF of
        // purity: re-fingerprinting the definition with the STORED source
        // path must reproduce the stored fingerprint (so the build/output/
        // config did NOT change), AND the content signatures must match with
        // a full hash component (size-only is too weak).
        let pure_path_migration = (|| {
            let rec = stored.as_ref()?;
            let old_path_str = rec.source_path.as_deref()?;
            let old_def = oxo_flow_core::config::ReferenceDef {
                source: Some(old_path_str.to_string()),
                ..ref_def.clone()
            };
            let old_resolved =
                resolve_reference_source(old_path_str, workflow_dir, wildcard_values);
            let fp_at_old_path = oxo_flow_core::config_impact::reference_fingerprint_with_selected(
                &old_def,
                &config.config,
                Some(&old_resolved),
                selected_backend.as_deref(),
            );
            if fp_at_old_path != rec.fingerprint {
                return None; // definition or config really changed
            }
            let cur = current_sig.as_deref()?;
            if !cur.contains("|hash:") {
                return None; // no strong hash — never exempt
            }
            (rec.content_sig.as_deref() == Some(cur)).then_some(())
        })()
        .is_some();
        if pure_path_migration {
            RefDecision::AdoptMoved
        } else {
            RefDecision::Build("definition, source content, or referenced config changed")
        }
    } else {
        RefDecision::UpToDate
    };
    RefEvaluation {
        output_path,
        resolved_source,
        current_fp,
        current_sig,
        stored,
        decision,
    }
}

/// Read-only preview of `auto_build_references`: the names of references whose
/// artifact the run would rebuild, in declaration order. Uses the exact same
/// freshness decision (missing output, source newer, fingerprint change, and
/// the legacy-adoption / path-migration exemptions) without renaming files,
/// persisting state, or building anything. `--skip-ref-build` is the caller's
/// concern.
pub(crate) fn references_needing_build(
    config: &WorkflowConfig,
    workdir: &Path,
    workflow_dir: &Path,
    wildcard_values: &HashMap<String, String>,
    checkpoint_path: &Path,
) -> Vec<String> {
    if config.references.is_empty() {
        return Vec::new();
    }
    let ref_checkpoint = reference_checkpoint_path(checkpoint_path);
    // Mirror the run's one-time migration WITHOUT renaming: if the new path
    // does not exist yet, read the legacy location so the preview verdict
    // matches what the run will see after its rename.
    let legacy_ref_checkpoint = legacy_reference_checkpoint_path(&ref_checkpoint);
    let state_path = if ref_checkpoint.exists() {
        ref_checkpoint
    } else {
        legacy_ref_checkpoint
    };
    let ref_state = load_ref_checkpoint_state(&state_path);
    config
        .references
        .iter()
        .filter(|ref_def| {
            matches!(
                evaluate_reference_freshness(
                    config,
                    ref_def,
                    workdir,
                    workflow_dir,
                    wildcard_values,
                    &ref_state
                )
                .decision,
                RefDecision::Build(_)
            )
        })
        .map(|ref_def| ref_def.name.clone())
        .collect()
}

/// The `[[references]]` auto-build phase: materialize declared index/data
/// artifacts in the run workdir when missing or stale (fingerprint +
/// content-signature compare, with the legacy-state migrations), then
/// invalidate the rules that consume a rebuilt artifact through declared
/// inputs plus their DAG downstream — the checkpoint pre-process would
/// otherwise skip them as "already completed" without consulting input
/// freshness. Shell-only reads of a reference cannot be tracked; declare
/// reference artifacts in a rule's `input` list.
#[allow(clippy::too_many_arguments)] // phase plumbing: detection inputs + persistence + narration target
pub(crate) async fn auto_build_references(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    checkpoint: &Mutex<CheckpointState>,
    checkpoint_path: &Path,
    workdir: &Path,
    workflow_dir: &Path,
    wildcard_values: &HashMap<String, String>,
    sensitive_values: &[String],
    env_cache_dir: &Path,
    json_summary: &mut RunJsonSummary,
    skip_ref_build: bool,
    tmp_dir: Option<&Path>,
) -> anyhow::Result<()> {
    if skip_ref_build || config.references.is_empty() {
        return Ok(());
    }
    // Issue #1605: reference-build environments obey the operator backend
    // preference list exactly like rule environments.
    let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer(config)?;
    let ref_workdir = workdir;

    let ref_checkpoint = reference_checkpoint_path(checkpoint_path);
    // Migration: versions before this fix wrote the state one level
    // deeper (the checkpoint parent already ends in `.oxo-flow`, so
    // the old join produced `.oxo-flow/.oxo-flow/`). Move the old file
    // over once so stored fingerprints survive the upgrade.
    let legacy_ref_checkpoint = legacy_reference_checkpoint_path(&ref_checkpoint);
    if !ref_checkpoint.exists() && legacy_ref_checkpoint.exists() {
        let _ = std::fs::rename(&legacy_ref_checkpoint, &ref_checkpoint);
        // The rename runs under the workdir lock (acquired above); the
        // now-empty nested directory is removed so no shadow path stays
        // behind for a future reader to mistake for the real one.
        if let Some(parent) = legacy_ref_checkpoint.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
    let mut ref_state: HashMap<String, RefRecord> = load_ref_checkpoint_state(&ref_checkpoint);

    // Artifacts actually rebuilt in THIS run — consumers (rules whose
    // declared inputs match) are invalidated afterwards.
    let mut rebuilt_outputs: Vec<String> = Vec::new();

    for ref_def in &config.references {
        let eval = evaluate_reference_freshness(
            config,
            ref_def,
            ref_workdir,
            workflow_dir,
            wildcard_values,
            &ref_state,
        );
        let output_path = eval.output_path;
        let resolved_source = eval.resolved_source;
        let current_fp = eval.current_fp;
        let current_sig = eval.current_sig;
        let stored = eval.stored;
        let rebuild_reason = match eval.decision {
            RefDecision::UpToDate => None,
            RefDecision::AdoptLegacy => {
                // Legacy entry: persist the adopted fingerprint without
                // rebuilding. An in-memory-only adopt would leave the
                // entry "" forever and the content guard could never
                // engage.
                ref_state.insert(
                    ref_def.name.clone(),
                    RefRecord {
                        fingerprint: current_fp.clone(),
                        content_sig: current_sig.clone(),
                        source_path: ref_def.source.clone(),
                    },
                );
                persist_ref_state(&ref_checkpoint, &ref_state);
                None
            }
            RefDecision::AdoptMoved => {
                tracing::info!(
                    reference = %ref_def.name,
                    "reference source moved to a new path with identical content — keeping the existing artifact"
                );
                ref_state.insert(
                    ref_def.name.clone(),
                    RefRecord {
                        fingerprint: current_fp.clone(),
                        content_sig: current_sig.clone(),
                        source_path: ref_def.source.clone(),
                    },
                );
                persist_ref_state(&ref_checkpoint, &ref_state);
                None
            }
            RefDecision::Build(reason) => Some(reason),
        };

        if let Some(reason) = rebuild_reason {
            // Issue #427: the synthetic `{input}` is the reference
            // source — a workflow-shipped file. When the run workdir
            // differs from the workflow dir, render it workflow-absolute
            // so the build shell (cwd = ref_workdir) can read it.
            let source_rendered: Option<String> = ref_def.source.as_ref().map(|source| {
                let expanded = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                    source,
                    wildcard_values,
                );
                if std::path::Path::new(&expanded).is_absolute() || workflow_dir == ref_workdir {
                    expanded
                } else {
                    workflow_dir.join(expanded).to_string_lossy().into_owned()
                }
            });
            let synthetic_rule = oxo_flow_core::rule::Rule {
                name: format!("ref:{}", ref_def.name),
                // `{input}` is the renderer's alias for the reference
                // source (documented in config_impact::reference_fingerprint).
                input: source_rendered
                    .as_deref()
                    .map(|s| vec![s.to_string()].into())
                    .unwrap_or_default(),
                output: vec![output_path.clone()].into(),
                ..Default::default()
            };
            let mut build_cmd = oxo_flow_core::executor::process::render_shell_command(
                &ref_def.build,
                &synthetic_rule,
                wildcard_values,
                oxo_flow_core::scheduler::detect_system_limits(),
            );
            // `{source}` is the builder-template spelling of the same
            // thing; render it too (live evidence: tcasia's STAR
            // genomeGenerate died with 'could not open genomeFastaFile:
            // {source}' — the placeholder was never substituted). The
            // path is shell-quoted — a bare splice breaks reference
            // builds whose source path contains spaces (issue #136
            // tier-2 audit).
            if let Some(expanded) = source_rendered.as_deref() {
                build_cmd = substitute_source_placeholder(&build_cmd, expanded);
            }
            // References take the same shell prelude as rules (issue #92),
            // before the environment wrapper resolves.
            build_cmd = config.defaults.apply_shell_prelude(&build_cmd);
            // References that need workflow tools (bowtie2-build, STAR
            // genomeGenerate, …) declare an `environment` — same spec as
            // `[rules.environment]`. The env is created on first use and
            // the build command runs inside it; without one, the build
            // runs in the bare system shell as before.
            if let Some(ref env) = ref_def.environment
                && !env.is_empty()
            {
                let resolver =
                    oxo_flow_core::environment::EnvironmentResolver::with_cache_dir(env_cache_dir)
                        .with_operator_prefer(operator_prefer.clone());
                // Issue #427: file-backed env specs (`conda = "envs/x.yaml"`)
                // resolve against the workflow directory — the build shell's
                // cwd is the ref workdir, so a workflow-relative spec would
                // not resolve from there. One resolved spec feeds cache_key,
                // setup, and wrap so all three agree on the same environment.
                let resolved_env = env.resolve_relative_paths(Some(workflow_dir));
                // Issue #1656 review: module verification must run on every
                // reference build, including when the environment cache is
                // already warm — a cached ready key does not prove the
                // declared modules still resolve on this host. Run it on the
                // blocking pool before the synchronous setup path.
                resolver
                    .prepare_module_probe_async(&resolved_env, &std::collections::HashMap::new())
                    .await?;
                let key = resolver.cache_key(&resolved_env);
                if !resolver.cache_is_ready(&key).await {
                    let setup = resolver.setup_command(&resolved_env)?;
                    let out = tokio::process::Command::new("sh")
                        .arg("-c")
                        .arg(&setup)
                        .current_dir(ref_workdir)
                        .output()
                        .await;
                    match out {
                        Ok(o) if o.status.success() => {
                            resolver.cache_mark_ready(&key).await;
                        }
                        Ok(o) => {
                            let stderr = String::from_utf8_lossy(&o.stderr).into_owned();
                            // Pre-execution abort — the summary still
                            // reports the failed run (issue #142 H6).
                            json_summary.emit("failed", &RunCounts::default(), vec![]);
                            return Err(anyhow::anyhow!(
                                "failed to set up the environment for reference '{}': {}",
                                ref_def.name,
                                stderr.trim()
                            ));
                        }
                        Err(e) => {
                            json_summary.emit("failed", &RunCounts::default(), vec![]);
                            return Err(anyhow::anyhow!(
                                "failed to run the environment setup for reference '{}': {e}",
                                ref_def.name
                            ));
                        }
                    }
                }
                build_cmd = resolver.wrap_command(&build_cmd, &resolved_env, None, ref_workdir)?;
            }
            eprintln!(
                "  {} Building {}: {} ({})",
                "⚙".cyan().bold(),
                ref_def.name,
                ref_def.description.as_deref().unwrap_or(&ref_def.output),
                reason
            );
            // bash first, sh fallback — mirrors the rule executor
            // (spawn_rule_shell): `set -o pipefail` in a shell prelude
            // is invalid under dash, which /bin/sh is on Debian-family
            // systems (review finding on issue #92).
            //
            // RB-15 (#1233): the comment above claims this "mirrors the
            // rule executor", but it used to spawn with the parent
            // environment untouched. Route it through the SAME
            // `apply_rule_env_allowlist` helper the rule shell uses so a
            // reference build cannot read ambient secrets
            // (`ANTHROPIC_AUTH_TOKEN`, …) the engine deliberately hides
            // from rules. The declared environment (if any) is already
            // baked into `build_cmd` by `resolver.wrap_command` above, so
            // it is not undone here.
            let mut ref_envs = HashMap::new();
            oxo_flow_core::executor::insert_tmpdir_vars(&mut ref_envs, tmp_dir);
            // Issue #1605: derive the daemon-env decision from the backend
            // the resolver selects (operator preference + host capability),
            // matching the wrapper built for this reference build.
            let container_daemon = matches!(
                reference_selected_backend(config, ref_def).as_deref(),
                Some("docker" | "singularity")
            );
            async fn run_ref_shell(
                shell: &str,
                cmd: &str,
                dir: &Path,
                envs: &HashMap<String, String>,
                container_daemon: bool,
            ) -> std::io::Result<std::process::ExitStatus> {
                let mut command = tokio::process::Command::new(shell);
                command.arg("-c").arg(cmd).current_dir(dir);
                oxo_flow_core::executor::apply_rule_env_allowlist(
                    &mut command,
                    envs,
                    container_daemon,
                );
                command.status().await
            }
            let status =
                match run_ref_shell("bash", &build_cmd, ref_workdir, &ref_envs, container_daemon)
                    .await
                {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        run_ref_shell("sh", &build_cmd, ref_workdir, &ref_envs, container_daemon)
                            .await
                    }
                    other => other,
                };
            match status {
                Ok(s) if s.success() => {
                    // Store the POST-build fingerprint: the decision
                    // fingerprint above was computed before the build
                    // ran, and a build that creates or rewrites its own
                    // source (download-then-index) changes the source
                    // state DURING the build — storing the pre-build
                    // state would mismatch on every subsequent run and
                    // rebuild forever.
                    let post_fp = oxo_flow_core::config_impact::reference_fingerprint_with_selected(
                        ref_def,
                        &config.config,
                        resolved_source.as_deref(),
                        reference_selected_backend(config, ref_def).as_deref(),
                    );
                    ref_state.insert(
                        ref_def.name.clone(),
                        RefRecord {
                            fingerprint: post_fp,
                            content_sig: resolved_source.as_deref().and_then(source_content_sig),
                            source_path: ref_def.source.clone(),
                        },
                    );
                    rebuilt_outputs.push(output_path.clone());
                    persist_ref_state(&ref_checkpoint, &ref_state);
                    eprintln!("    {} {} built", "✓".green(), ref_def.name);
                }
                Ok(s) => {
                    anyhow::bail!(
                        "failed to build reference '{}' (exit {}). Command: {}",
                        ref_def.name,
                        s.code().unwrap_or(-1),
                        oxo_flow_core::executor::process::mask_sensitive(
                            &build_cmd,
                            sensitive_values
                        )
                    );
                }
                Err(e) => {
                    anyhow::bail!("failed to run build command for '{}': {}", ref_def.name, e);
                }
            }
        } else if stored.is_none() {
            // Output exists but not tracked — adopt as built.
            ref_state.insert(
                ref_def.name.clone(),
                RefRecord {
                    fingerprint: current_fp,
                    content_sig: current_sig,
                    source_path: ref_def.source.clone(),
                },
            );
            persist_ref_state(&ref_checkpoint, &ref_state);
        }
    }

    // A rebuilt reference invalidates the rules that consume it through
    // declared inputs (plus their DAG downstream). The checkpoint
    // pre-process would otherwise skip them as "already completed"
    // without consulting input freshness; after invalidation the
    // executor's mtime gate sees the rebuilt artifact and re-runs them.
    // Shell-only reads of a reference cannot be tracked — declare
    // reference artifacts in a rule's `input` list.
    if !rebuilt_outputs.is_empty() {
        let mut consumers: HashSet<String> = HashSet::new();
        for rule in &config.rules {
            let inputs: Vec<String> = rule
                .input
                .to_vec()
                .into_iter()
                .map(|i| {
                    oxo_flow_core::executor::checkpoint::expand_config_in_path(&i, wildcard_values)
                })
                .collect();
            if inputs.iter().any(|input| {
                !input.contains('{') && rebuilt_outputs.iter().any(|rebuilt| rebuilt == input)
            }) {
                consumers.insert(rule.name.clone());
            }
        }
        if !consumers.is_empty() {
            let mut ck = checkpoint.lock().await;
            let invalidated =
                crate::commands::run_preview::invalidate_with_downstream(&mut ck, dag, &consumers);
            if let Err(e) = ck.save_to_file(checkpoint_path) {
                tracing::warn!(error = %e, "failed to save checkpoint after reference rebuild");
            }
            eprintln!(
                "  {} reference rebuild invalidated {}: {}",
                "↻".yellow(),
                oxo_flow_core::plural(invalidated.len(), "rule", "rules"),
                invalidated.join(", ")
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxo_flow_core::config::WorkflowConfig;
    use std::collections::HashSet;

    fn config_with_rules(rules_toml: &str) -> WorkflowConfig {
        WorkflowConfig::parse(rules_toml).unwrap()
    }

    #[test]
    fn suggest_jobs_evaluates_each_wave_against_its_own_heaviest_rule() {
        // Waves: 20×t1, 2×t16, 20×t1 on a 64-core box. The old global
        // formula suggested 4; the per-group form keeps the wide light
        // waves at 20 (issue #361 measured 11.0 s vs 3.0 s makespan on
        // this exact shape).
        let mut toml = String::from("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        for i in 0..20 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"a{i}\"\noutput = [\"a{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 1\n"
            ));
        }
        for i in 0..2 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"b{i}\"\noutput = [\"b{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 16\n"
            ));
        }
        for i in 0..20 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"c{i}\"\noutput = [\"c{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 1\n"
            ));
        }
        let config = config_with_rules(&toml);
        let groups = vec![
            (0..20).map(|i| format!("a{i}")).collect::<Vec<_>>(),
            (0..2).map(|i| format!("b{i}")).collect::<Vec<_>>(),
            (0..20).map(|i| format!("c{i}")).collect::<Vec<_>>(),
        ];
        assert_eq!(suggest_jobs(&config, &groups, 64), 20);
        // The old global formula would have said 4 here.
        assert_ne!(suggest_jobs(&config, &groups, 64), 4);
    }

    #[test]
    fn suggest_jobs_clamps_to_the_wave_width_and_system_threads() {
        // A single wave of 5 heavy rules on 4 cores: 4/16 → 0 → clamped
        // to at least 1 job, and never above the wave width (5).
        let mut toml = String::from("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        for i in 0..5 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"h{i}\"\noutput = [\"h{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 16\n"
            ));
        }
        let config = config_with_rules(&toml);
        let groups = vec![(0..5).map(|i| format!("h{i}")).collect::<Vec<_>>()];
        assert_eq!(suggest_jobs(&config, &groups, 4), 1);
        // Wide light wave on a big machine: the 16-job legacy ceiling is gone.
        let mut toml = String::from("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        for i in 0..20 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"l{i}\"\noutput = [\"l{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 1\n"
            ));
        }
        let config = config_with_rules(&toml);
        let groups = vec![(0..20).map(|i| format!("l{i}")).collect::<Vec<_>>()];
        assert_eq!(suggest_jobs(&config, &groups, 64), 20);
    }

    #[test]
    fn suggest_jobs_defaults_to_one_without_rules() {
        let config = config_with_rules("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        assert_eq!(suggest_jobs(&config, &[], 64), 1);
        assert_eq!(suggest_jobs(&config, &[vec![]], 64), 1);
    }

    #[test]
    fn resolve_jobs_treats_zero_as_auto_and_honors_explicit_values() {
        // Issue #1562: `-j 0` was clamped to 1 (serial) while the help text
        // claimed "no explicit limit". It is now the auto sentinel and must
        // resolve to the same width `suggest_jobs` computes.
        let mut toml = String::from("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        for i in 0..8 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"a{i}\"\noutput = [\"a{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 1\n"
            ));
        }
        let config = config_with_rules(&toml);
        let groups = vec![(0..8).map(|i| format!("a{i}")).collect::<Vec<_>>()];
        assert_eq!(resolve_jobs(0, &config, &groups, 4), 4);
        // An explicit request is never rewritten by auto resolution.
        assert_eq!(resolve_jobs(3, &config, &groups, 64), 3);
        assert_eq!(resolve_jobs(1, &config, &groups, 64), 1);
    }

    #[test]
    fn effective_thread_ceiling_honors_budget_and_cli_caps() {
        // A declared budget cap must bound the auto width; `--max-threads`
        // wins when tighter (issue #1080 semantics, shared with dry-run).
        let config = config_with_rules(
            "[workflow]\nname = \"t\"\nversion = \"0.1\"\n\n[resource_budget]\nmax_threads = 2\n",
        );
        assert_eq!(effective_thread_ceiling(&config, 0), 2);
        assert_eq!(effective_thread_ceiling(&config, 1), 1);
        // 0 on both means the host detection, which is always >= 1.
        let no_budget = config_with_rules("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        assert!(effective_thread_ceiling(&no_budget, 0) >= 1);
    }

    #[test]
    fn clamp_jobs_to_budget_caps_auto_after_resolution() {
        // Issue #1562: `-j 0` skips the pre-expansion clamp (0 > max_jobs is
        // false), so the resolved auto width must be clamped afterwards.
        let config = config_with_rules(
            "[workflow]\nname = \"t\"\nversion = \"0.1\"\n\n[resource_budget]\nmax_jobs = 2\n",
        );
        let mut jobs = 8;
        clamp_jobs_to_budget(&config, &mut jobs);
        assert_eq!(jobs, 2);
        // A value already within the cap is untouched (no spurious warning).
        let mut jobs = 2;
        clamp_jobs_to_budget(&config, &mut jobs);
        assert_eq!(jobs, 2);
    }

    #[test]
    fn preview_suggestion_is_bounded_by_max_jobs() {
        // The dry-run preview and `run -j 0` must advertise the same width:
        // `[resource_budget] max_jobs` caps the auto suggestion too.
        let config = config_with_rules(
            "[workflow]\nname = \"t\"\nversion = \"0.1\"\n\n[resource_budget]\nmax_jobs = 2\n",
        );
        let groups = vec![
            vec!["a".to_string(), "b".to_string(), "c".to_string()],
            vec!["d".to_string(), "e".to_string(), "f".to_string()],
        ];
        assert_eq!(suggest_jobs(&config, &groups, 64), 3);
        assert_eq!(suggest_jobs_for_preview(&config, &groups, 64), 2);
    }

    fn map_of(pairs: &[(&str, i32)]) -> std::collections::HashMap<String, i32> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn set_of(names: &[&str]) -> HashSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn name_dispatch() -> oxo_flow_core::scheduler::DispatchKeys {
        oxo_flow_core::scheduler::DispatchKeys::default()
    }

    #[test]
    fn age_ready_list_orders_by_declared_priority_then_name() {
        // Arrange
        let priority = map_of(&[("high", 20), ("low", 10)]);
        // Act
        let ready = age_ready_list(
            vec!["low".into(), "high".into()],
            &set_of(&["high", "low"]),
            &HashSet::new(),
            &priority,
            &std::collections::HashMap::new(),
            &name_dispatch(),
        );
        // Assert
        assert_eq!(ready, vec!["high", "low"]);
    }

    #[test]
    fn age_ready_list_aged_rule_overtakes_higher_declared_priority() {
        // The starvation cure (issue #123): a producer passed over for many
        // rounds must eventually outrank the higher-priority rules that keep
        // re-occupying the slots.
        // Arrange
        let priority = map_of(&[("merge", 20), ("dump", 10)]);
        let waited = map_of(&[("dump", 15)]);
        // Act
        let ready = age_ready_list(
            vec!["merge".into(), "dump".into()],
            &set_of(&["merge", "dump"]),
            &HashSet::new(),
            &priority,
            &waited,
            &name_dispatch(),
        );
        // Assert
        assert_eq!(ready, vec!["dump", "merge"]);
    }

    #[test]
    fn age_ready_list_drops_submitted_and_out_of_scope_rules() {
        // Arrange
        let priority = map_of(&[("a", 5), ("b", 5), ("c", 5)]);
        let submitted = set_of(&["b"]);
        // Act
        let ready = age_ready_list(
            vec!["c".into(), "b".into(), "a".into()],
            &set_of(&["a", "b", "c"]),
            &submitted,
            &priority,
            &std::collections::HashMap::new(),
            &name_dispatch(),
        );
        // Assert — b is already submitted, so it cannot be dispatched again.
        assert_eq!(ready, vec!["a", "c"]);
    }

    #[test]
    fn age_ready_list_treats_missing_priority_and_waits_as_zero() {
        // Arrange — neither rule appears in the maps.
        // Act
        let ready = age_ready_list(
            vec!["z".into(), "a".into()],
            &set_of(&["a", "z"]),
            &HashSet::new(),
            &std::collections::HashMap::new(),
            &std::collections::HashMap::new(),
            &name_dispatch(),
        );
        // Assert — equal effective priority (0), name tie-break.
        assert_eq!(ready, vec!["a", "z"]);
    }

    #[test]
    fn age_ready_list_sample_dispatch_breaks_ties_by_sample_then_rule_order() {
        // Issue #1089: equal effective priority, but the sample binding and
        // the workflow declaration order decide — not the instance name.
        // `align_s2` must not jump ahead of sample 1's whole pipeline just
        // because "align" sorts before "merge".
        // Arrange
        let keys = [
            ("align_s1", ("s1", 0)),
            ("merge_s1", ("s1", 1)),
            ("align_s2", ("s2", 0)),
            ("merge_s2", ("s2", 1)),
        ]
        .into_iter()
        .map(|(name, (key, index))| (name.to_string(), (key.to_string(), index)))
        .collect();
        let dispatch = oxo_flow_core::scheduler::DispatchKeys::new(
            oxo_flow_core::scheduler::DispatchOrder::Sample,
            keys,
        );
        // Act
        let ready = age_ready_list(
            vec![
                "align_s2".into(),
                "merge_s1".into(),
                "align_s1".into(),
                "merge_s2".into(),
            ],
            &set_of(&["align_s1", "merge_s1", "align_s2", "merge_s2"]),
            &HashSet::new(),
            &map_of(&[
                ("align_s1", 0),
                ("merge_s1", 0),
                ("align_s2", 0),
                ("merge_s2", 0),
            ]),
            &std::collections::HashMap::new(),
            &dispatch,
        );
        // Assert — all of s1 before s2; declaration order inside a sample.
        assert_eq!(ready, vec!["align_s1", "merge_s1", "align_s2", "merge_s2"]);
    }

    #[test]
    fn age_ready_list_sample_dispatch_keeps_priority_primary() {
        // Issue #1089: priority remains the primary key; the sample binding
        // only breaks effective-priority ties.
        // Arrange
        let keys = [
            ("align_s1", ("s1", 0)),
            ("merge_s1", ("s1", 1)),
            ("align_s2", ("s2", 0)),
            ("merge_s2", ("s2", 1)),
        ]
        .into_iter()
        .map(|(name, (key, index))| (name.to_string(), (key.to_string(), index)))
        .collect();
        let dispatch = oxo_flow_core::scheduler::DispatchKeys::new(
            oxo_flow_core::scheduler::DispatchOrder::Sample,
            keys,
        );
        // Act
        let ready = age_ready_list(
            vec!["align_s1".into(), "merge_s2".into(), "align_s2".into()],
            &set_of(&["align_s1", "merge_s2", "align_s2"]),
            &HashSet::new(),
            &map_of(&[("align_s1", 0), ("merge_s2", 10), ("align_s2", 0)]),
            &std::collections::HashMap::new(),
            &dispatch,
        );
        // Assert — merge_s2's higher priority wins over every sample-1 rule.
        assert_eq!(ready, vec!["merge_s2", "align_s1", "align_s2"]);
    }

    fn reference_fixture(source: &str, build_cmd: &str) -> (tempfile::TempDir, WorkflowConfig) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("genome.fa"), ">chr1\nACGT\n").unwrap();
        std::fs::write(dir.path().join(source), ">chr1\nACGT\n").unwrap();
        let toml = format!(
            r#"[workflow]
name = "t"
version = "0.1.0"

[config]
ref_dir = "refs"

[[references]]
name = "genome_idx"
source = "{source}"
output = "{{config.ref_dir}}/genome.idx"
build = "{build_cmd}"

[[rules]]
name = "use_ref"
input = ["{{config.ref_dir}}/genome.idx"]
output = ["result.txt"]
shell = "true"
"#
        );
        (dir, config_with_rules(&toml))
    }

    fn write_ref_state(dir: &std::path::Path, state: &HashMap<String, RefRecord>) {
        let cp = oxo_flow_core::executor::checkpoint::CheckpointState::default_path(dir);
        persist_ref_state(&reference_checkpoint_path(&cp), state);
    }

    fn state_from_eval(
        config: &WorkflowConfig,
        eval: &RefEvaluation,
    ) -> HashMap<String, RefRecord> {
        let mut state = HashMap::new();
        state.insert(
            config.references[0].name.clone(),
            RefRecord {
                fingerprint: eval.current_fp.clone(),
                content_sig: eval.current_sig.clone(),
                source_path: config.references[0].source.clone(),
            },
        );
        state
    }

    fn needs_build(dir: &std::path::Path, config: &WorkflowConfig) -> Vec<String> {
        let wildcard = config_placeholder_values(&config.config);
        let cp = oxo_flow_core::executor::checkpoint::CheckpointState::default_path(dir);
        references_needing_build(config, dir, dir, &wildcard, &cp)
    }

    fn current_eval(dir: &std::path::Path, config: &WorkflowConfig) -> RefEvaluation {
        let wildcard = config_placeholder_values(&config.config);
        evaluate_reference_freshness(
            config,
            &config.references[0],
            dir,
            dir,
            &wildcard,
            &HashMap::new(),
        )
    }

    fn write_output(dir: &std::path::Path, body: &str) {
        std::fs::create_dir_all(dir.join("refs")).unwrap();
        std::fs::write(dir.join("refs/genome.idx"), body).unwrap();
    }

    fn reference_config(source: &str, build_cmd: &str) -> WorkflowConfig {
        let toml = format!(
            r#"[workflow]
name = "t"
version = "0.1.0"

[config]
ref_dir = "refs"

[[references]]
name = "genome_idx"
source = "{source}"
output = "{{config.ref_dir}}/genome.idx"
build = "{build_cmd}"

[[rules]]
name = "use_ref"
input = ["{{config.ref_dir}}/genome.idx"]
output = ["result.txt"]
shell = "true"
"#
        );
        config_with_rules(&toml)
    }

    #[test]
    fn references_needing_build_reports_missing_output() {
        let (dir, config) = reference_fixture("genome.fa", "echo v1 > {output}");
        assert_eq!(needs_build(dir.path(), &config), vec!["genome_idx"]);
    }

    #[test]
    fn references_needing_build_matches_build_decisions_for_fresh_and_stale() {
        // Fresh: stored fingerprint/signature matches and output exists.
        let (dir, config) = reference_fixture("genome.fa", "echo v1 > {output}");
        write_output(dir.path(), "built-v1\n");
        let eval = current_eval(dir.path(), &config);
        assert!(matches!(eval.decision, RefDecision::UpToDate));
        let state = state_from_eval(&config, &eval);
        write_ref_state(dir.path(), &state);
        assert!(needs_build(dir.path(), &config).is_empty());
        // The helper must be read-only: state file stays put and no artifact
        // is touched.
        assert!(
            dir.path()
                .join(".oxo-flow/reference-checkpoint.json")
                .exists()
        );

        // Untracked existing output is adopted, not rebuilt.
        let (dir2, config2) = reference_fixture("genome.fa", "echo v1 > {output}");
        write_output(dir2.path(), "built-v1\n");
        assert!(needs_build(dir2.path(), &config2).is_empty());

        // Definition edit invalidates the stored fingerprint.
        let edited = reference_config("genome.fa", "echo v2 > {output}");
        assert_eq!(
            needs_build(dir.path(), &edited),
            vec!["genome_idx"],
            "changed build definition must be reported as needing a rebuild"
        );

        // Source newer than the output.
        let src = dir.path().join("genome.fa");
        std::fs::File::open(&src)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30))
            .unwrap();
        assert_eq!(
            needs_build(dir.path(), &config),
            vec!["genome_idx"],
            "source mtime newer than output must be reported as needing a rebuild"
        );
    }

    #[test]
    fn references_needing_build_exempts_legacy_and_pure_path_migration() {
        // Legacy empty fingerprint is adopted without rebuilding.
        let (dir, config) = reference_fixture("genome.fa", "echo v1 > {output}");
        write_output(dir.path(), "built-v1\n");
        let mut legacy = HashMap::new();
        legacy.insert(
            "genome_idx".to_string(),
            RefRecord {
                fingerprint: String::new(),
                content_sig: None,
                source_path: Some("genome.fa".to_string()),
            },
        );
        write_ref_state(dir.path(), &legacy);
        let eval = evaluate_reference_freshness(
            &config,
            &config.references[0],
            dir.path(),
            dir.path(),
            &config_placeholder_values(&config.config),
            &legacy,
        );
        assert!(matches!(eval.decision, RefDecision::AdoptLegacy));
        assert!(needs_build(dir.path(), &config).is_empty());

        // Pure path migration: byte-identical source at a new path updates the
        // record without rebuilding (fingerprint differs only in the path).
        let (dir2, config2) = reference_fixture("genome.fa", "echo v1 > {output}");
        std::fs::create_dir_all(dir2.path().join("moved")).unwrap();
        std::fs::copy(
            dir2.path().join("genome.fa"),
            dir2.path().join("moved/genome.fa"),
        )
        .unwrap();
        write_output(dir2.path(), "built-v1\n");
        let old_eval = current_eval(dir2.path(), &config2);
        let state = state_from_eval(&config2, &old_eval);
        write_ref_state(dir2.path(), &state);
        let moved = reference_config("moved/genome.fa", "echo v1 > {output}");
        let moved_eval = evaluate_reference_freshness(
            &moved,
            &moved.references[0],
            dir2.path(),
            dir2.path(),
            &config_placeholder_values(&moved.config),
            &state,
        );
        assert!(matches!(moved_eval.decision, RefDecision::AdoptMoved));
        assert!(needs_build(dir2.path(), &moved).is_empty());
    }

    #[test]
    fn references_needing_build_path_migration_with_distinct_workdir_and_config_placeholder() {
        // Issue #1588 defect 5: freshness anchors relative sources to the
        // workflow dir, and the stored source may carry a `{config.x}`
        // placeholder. The AdoptMoved proof must re-resolve the stored path
        // the same way — anchoring to --workdir or using the raw declared
        // string miscomputes the old fingerprint and forces a rebuild.
        let wf = tempfile::tempdir().unwrap();
        let run = tempfile::tempdir().unwrap();
        let source_name = "genome.fa";
        std::fs::write(wf.path().join(source_name), ">chr1\nACGT\n").unwrap();
        std::fs::create_dir_all(wf.path().join("moved")).unwrap();
        std::fs::copy(
            wf.path().join(source_name),
            wf.path().join("moved/genome.fa"),
        )
        .unwrap();
        // Output artifact lives in the run workdir (anchored there).
        std::fs::create_dir_all(run.path().join("refs")).unwrap();
        std::fs::write(run.path().join("refs/genome.idx"), "built-v1\n").unwrap();

        let toml = format!(
            r#"[workflow]
name = "t"
version = "0.1.0"

[config]
ref_dir = "refs"
genome = "{source_name}"

[[references]]
name = "genome_idx"
source = "{{config.genome}}"
output = "{{config.ref_dir}}/genome.idx"
build = "echo v1 > {{output}}"

[[rules]]
name = "use_ref"
input = ["{{config.ref_dir}}/genome.idx"]
output = ["result.txt"]
shell = "true"
"#
        );
        let config = config_with_rules(&toml);
        let wildcard = config_placeholder_values(&config.config);

        // Record the pre-move state as auto_build_references stores it: the
        // declared source string, which contains a `{config.genome}` reference.
        let old_eval = evaluate_reference_freshness(
            &config,
            &config.references[0],
            run.path(),
            wf.path(),
            &wildcard,
            &HashMap::new(),
        );
        assert!(matches!(old_eval.decision, RefDecision::UpToDate));
        let mut state = HashMap::new();
        state.insert(
            "genome_idx".to_string(),
            RefRecord {
                fingerprint: old_eval.current_fp.clone(),
                content_sig: old_eval.current_sig.clone(),
                source_path: config.references[0].source.clone(),
            },
        );
        assert_eq!(
            state["genome_idx"].source_path.as_deref(),
            Some("{config.genome}")
        );

        // Move the source: edit the workflow to point at the byte-identical
        // copy while leaving the referenced config value unchanged. The
        // stored fingerprint was computed for the `{config.genome}` form.
        let moved_toml = toml.replace(
            r#"source = "{config.genome}""#,
            r#"source = "moved/genome.fa""#,
        );
        let moved = config_with_rules(&moved_toml);
        let moved_wildcard = config_placeholder_values(&moved.config);
        let moved_eval = evaluate_reference_freshness(
            &moved,
            &moved.references[0],
            run.path(),
            wf.path(),
            &moved_wildcard,
            &state,
        );
        assert!(
            matches!(moved_eval.decision, RefDecision::AdoptMoved),
            "byte-identical moved source with distinct workdir must be a pure path migration"
        );

        // Same via the read-only preview helper (dry-run --profile --json).
        let cp = oxo_flow_core::executor::checkpoint::CheckpointState::default_path(run.path());
        write_ref_state(run.path(), &state);
        assert!(
            references_needing_build(&moved, run.path(), wf.path(), &moved_wildcard, &cp)
                .is_empty()
        );
    }

    #[test]
    fn references_needing_build_reads_legacy_checkpoint_location() {
        let (dir, config) = reference_fixture("genome.fa", "echo v1 > {output}");
        write_output(dir.path(), "built-v1\n");
        let eval = current_eval(dir.path(), &config);
        let mut stale = HashMap::new();
        stale.insert(
            "genome_idx".to_string(),
            RefRecord {
                fingerprint: "sha256:stale".to_string(),
                content_sig: eval.current_sig.clone(),
                source_path: config.references[0].source.clone(),
            },
        );
        let cp = oxo_flow_core::executor::checkpoint::CheckpointState::default_path(dir.path());
        let legacy = legacy_reference_checkpoint_path(&reference_checkpoint_path(&cp));
        persist_ref_state(&legacy, &stale);
        assert!(!reference_checkpoint_path(&cp).exists());
        assert_eq!(
            needs_build(dir.path(), &config),
            vec!["genome_idx"],
            "preview must read the legacy checkpoint location when the new path is absent"
        );
    }
}
