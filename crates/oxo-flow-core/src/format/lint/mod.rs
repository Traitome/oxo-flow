//! Best-practice lint passes (W-code diagnostics) for `lint_format`.

mod collisions;
mod environment;
mod hooks;
mod paths;
mod placeholders;
mod resources;
mod script_edges;
mod secrets;
mod style;

use crate::config::WorkflowConfig;
use crate::dag::WorkflowDag;
use crate::format::Diagnostic;

/// Perform best-practice linting on a workflow configuration.
///
/// Checks for:
/// - Missing descriptions on rules
/// - Unused rules (no dependents and not a target)
/// - Naming convention violations
/// - Missing log files for complex rules
/// - Suboptimal resource allocations
pub fn lint_format(
    config: &WorkflowConfig,
    script_base: Option<&std::path::Path>,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();

    style::check_workflow_description(config, &mut diagnostics);
    style::check_workflow_author(config, &mut diagnostics);

    // Build DAG for dependency analysis — with config values, so
    // config-routed edges count for leaf/dependent lints (W007/W019) the
    // same way they exist at run time (issue #466).
    let dag =
        WorkflowDag::from_rules_with_config(&config.rules, &config.config_placeholder_values())
            .ok();

    // Wildcard sources the engine can actually expand (W024): the same
    // declaration model W041 uses (`declared_fanout_wildcards`), including
    // `sample_pattern`/`pairs_pattern` declarations even when the data is
    // not mounted — anything else referenced as `{name}` stays LITERAL at
    // run time.
    let declared_wildcards = config.declared_fanout_wildcards();
    // W045 (issue #1486 E2): config values `{config.*}` in a declared script
    // path expand before the existence check, the same values the executor
    // bakes into the path at run time.
    let script_vars = config.config_placeholder_values();

    for rule in &config.rules {
        style::check_rule_description(rule, &mut diagnostics);
        style::check_runnable_command(rule, &mut diagnostics);
        style::check_log(rule, &mut diagnostics);
        resources::check_high_threads(rule, &mut diagnostics);
        resources::check_deprecated_resources(rule, &mut diagnostics);

        // W034 (issue #830): input/output placeholders referencing an
        // index or named key the rule does not declare — statically
        // decidable, always a bug (the placeholder renders as literal
        // brace text and the tool fails on a path that looks valid).
        diagnostics.extend(placeholders::lint_io_placeholder_range(rule));

        // W039 (issue #142 H1 parity): dotted `{namespace.key}` tokens whose
        // namespace the engine does not recognize — like W034, statically
        // decidable and always a bug (the token renders as literal brace
        // text); the bare-token and [[values]] analogs already warn.
        diagnostics.extend(placeholders::lint_dotted_placeholders(rule));

        // W041 (issue #1078 F1): sample-domain placeholders with no
        // fan-out trigger field binding them run once with unbound tokens.
        diagnostics.extend(placeholders::lint_unbound_sample_domain(rule, config));

        style::check_naming(rule, &mut diagnostics);
        style::check_leaf_rule(rule, dag.as_ref(), &mut diagnostics);

        // A rule is executable when it has a shell, a script, or a transform
        // pipeline; W008/W019 and friends share this predicate.
        let executes = rule.shell.is_some() || rule.script.is_some() || rule.transform.is_some();

        environment::check_no_environment(rule, config, executes, &mut diagnostics);
        environment::check_empty_env_group(rule, config, &mut diagnostics);
        resources::check_gpu_metadata(rule, &mut diagnostics);

        // W019: Rule executes a command but declares no outputs. The engine's
        // correctness machinery is output-driven — freshness checks, dataflow
        // edges, failure invalidation (issue #118) — so an empty output list
        // means downstream rules can only order against this rule via an
        // explicit depends_on, and the produced files are invisible to the
        // planner (live: auto-sra's dumps declared output = [] while writing
        // the FASTQs merges consume — the missing edges fed a priority
        // starvation incident).
        //
        // Skipped when the rule has dependents — they already order against
        // it via depends_on (the only possible edge for an output-less
        // rule), so the old suggestion ("add depends_on to every consumer")
        // could never silence the warning — and when `when = "false"`: the
        // rule can never execute, so its missing outputs are moot (mirrors
        // the engine's evaluate_condition literal handling). Transform rules
        // are included — `transform.map` executes even though the rule
        // declares no outputs of its own.
        // "Can never run" is a gate verdict, not a literal-string match
        // (#739): a gate that evaluates false under the current [config]
        // means the rule never executes and W019/W024's run-time
        // consequences are moot — the same call the input-existence gate
        // above makes (#493). Conditions referencing wildcards or
        // `{meta.*}` columns bake per instance and stay conservatively
        // checkable here, matching deep_check's raw-config guard.
        let can_never_run = rule.when.as_deref().is_some_and(|when| {
            !when.contains('{')
                && !crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                    when,
                    &config.config,
                    &std::collections::HashMap::new(),
                    config.base_dir(),
                )
        });
        let has_dependents = dag
            .as_ref()
            .and_then(|d| d.dependents(&rule.name).ok())
            .is_some_and(|deps| !deps.is_empty());
        style::check_missing_outputs(
            rule,
            executes,
            can_never_run,
            has_dependents,
            &mut diagnostics,
        );

        paths::check_missing_script(
            rule,
            script_base,
            &script_vars,
            can_never_run,
            config,
            &mut diagnostics,
        );
        // W046 (issue #1621): a declared output that already exists as a
        // symlink with an absolute or `..` target passes local/Slurm
        // verification but breaks transferred-archive extraction and Web
        // delivery. Only inspectable when the caller supplied the workflow
        // base directory and the rule can run in this configuration.
        if let Some(base) = script_base
            && !can_never_run
            && !config.scatter_fan_out_is_empty(rule)
        {
            diagnostics.extend(crate::symlink_policy::rule_output_symlink_diagnostics(
                rule,
                base,
                &script_vars,
            ));
        }
        paths::check_glob_reads(rule, executes, can_never_run, &mut diagnostics);
        style::check_input_function(rule, executes, can_never_run, &mut diagnostics);
        resources::check_resource_hint(rule, executes, can_never_run, &mut diagnostics);
        resources::check_format_hint(rule, executes, can_never_run, &mut diagnostics);
        resources::check_very_high_threads(rule, &mut diagnostics);
        resources::check_checkpoint_outputs(rule, &mut diagnostics);
        resources::check_retry_delay(rule, &mut diagnostics);
        resources::check_on_failure_retries(rule, &mut diagnostics);
        style::check_unknown_depends_on(rule, config, &mut diagnostics);
        style::check_unknown_extends(rule, config, &mut diagnostics);
        environment::check_unpinned_environment(rule, &mut diagnostics);
        hooks::check_hook_safety(rule, &mut diagnostics);
        placeholders::check_unbound_when_wildcard(rule, &declared_wildcards, &mut diagnostics);
        placeholders::check_undeclared_wildcards(
            rule,
            config,
            &declared_wildcards,
            can_never_run,
            &mut diagnostics,
        );
    }

    script_edges::check_script_edges(config, dag.as_ref(), script_base, &mut diagnostics);
    collisions::check_gated_producer_consumers(config, &mut diagnostics);
    collisions::check_output_collisions(config, &mut diagnostics);
    secrets::check_sensitive_config_keys(config, &mut diagnostics);

    diagnostics
}
