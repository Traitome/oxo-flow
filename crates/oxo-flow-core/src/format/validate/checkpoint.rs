use crate::config::WorkflowConfig;
use crate::format::{Diagnostic, Severity};

pub(super) fn check_checkpoint_manifest(
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // E013: checkpoint rule without a re-entry manifest (issue #78 P3).
    // A warning, not an error: `checkpoint = true` predates the manifest
    // field (v0.11), so erroring here would break every pre-v0.12 workflow
    // at upgrade. The run itself fails loudly for the missing manifest, so
    // nothing executes silently.
    for rule in &config.rules {
        if rule.checkpoint && rule.checkpoint_manifest.is_none() {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: "checkpoint rule must declare checkpoint_manifest — the TOML file it writes at runtime to declare new re-entry values".to_string(),
                rule: Some(rule.name.clone()),
                code: "E013".to_string(),
                suggestion: Some(
                    "add `checkpoint_manifest = \"discover.toml\"` (the rule must write [reentry] sample = [...] to that file), or remove checkpoint = true".to_string(),
                ),
                coercion_rule: None,
            });
        }
    }
}

pub(super) fn check_checkpoint_fanout(config: &WorkflowConfig, diagnostics: &mut Vec<Diagnostic>) {
    // E014: checkpoint rule parameterized by sample/group/pair wildcards
    // (bounded re-entry: checkpoint rules never re-expand themselves)
    for rule in &config.rules {
        // #529: the fan-out trigger set is input/output/shell/when/
        // output_pattern (plus script/log for completeness) — a checkpoint
        // rule whose only wildcard reference sits in `when` or the
        // output_pattern escaped E014 and re-expanded unboundedly.
        let text = format!(
            "{} {} {} {} {} {} {}",
            rule.shell.as_deref().unwrap_or(""),
            rule.script.as_deref().unwrap_or(""),
            rule.input.to_vec().join(" "),
            rule.output.to_vec().join(" "),
            rule.when.as_deref().unwrap_or(""),
            rule.output_pattern.as_deref().unwrap_or(""),
            [rule.log.as_deref(), rule.benchmark.as_deref(),]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ")
        );
        let sample_wildcard = text.contains("{sample}") || text.contains("{group}");
        // Pair-driven re-entry (issue #80 item 3) is bounded the same way:
        // a checkpoint rule parameterized by pair values would re-expand
        // itself when new pairs arrive.
        let pair_wildcard = text.contains("{pair_id}")
            || text.contains("{experiment}")
            || text.contains("{tumor}")
            || text.contains("{control}")
            || text.contains("{normal}")
            || text.contains("{experiment_type}")
            || text.contains("{tumor_type}");
        if rule.checkpoint && (sample_wildcard || pair_wildcard) {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: "checkpoint rule cannot be parameterized by {sample}/{group}/{pair_id} — re-entry re-expansion is bounded to non-checkpoint rules".to_string(),
                rule: Some(rule.name.clone()),
                code: "E014".to_string(),
                suggestion: Some(
                    "move the wildcard into a downstream rule; the checkpoint rule itself runs once per round-0 plan".to_string(),
                ),
                coercion_rule: None,
            });
        }
    }
}
