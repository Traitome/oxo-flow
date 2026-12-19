use crate::config::WorkflowConfig;
use crate::dag::WorkflowDag;
use crate::format::{Diagnostic, Severity};

pub(super) fn check_script_edges(
    config: &WorkflowConfig,
    dag: Option<&WorkflowDag>,
    script_base: Option<&std::path::Path>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W021: a script rule consumes another rule's declared output without
    // any ordering edge. Scripts are opaque to the DAG builder — their file
    // references form no edges — so the producer can race or starve the
    // consumer (live: auto-sra's script rules polled 00_/01_/02_
    // directories for 90 minutes before the FIFO fair-dispatch exposed the
    // missing depends_on). The check reads each script's CONTENT (relative
    // to the workflow file) and matches the literal prefix of other rules'
    // output patterns (up to the first wildcard; fully literal paths match
    // whole). Excluded when the ordering already exists (depends_on or an
    // inferred DAG edge). Without a script base dir (e.g. bare-config
    // callers) the content scan is skipped — the script path itself is
    // still matched.
    //
    // This is a single cross-rule pass: it lived inside the per-rule loop
    // until the duplication it caused was caught live (an N-rule workflow
    // emitted the same diagnostic N times; pinned by
    // lint_w021_script_edge_reported_once_regardless_of_rule_count).
    {
        for rule in &config.rules {
            let Some(script_path) = rule.script.as_deref() else {
                continue;
            };
            // The DAG dependency set depends only on the consuming rule,
            // so resolve it once per rule instead of once per producer.
            let dag_deps: Option<Vec<String>> =
                dag.as_ref().and_then(|d| d.dependencies(&rule.name).ok());
            let has_edge = |producer: &str| {
                rule.depends_on.iter().any(|d| d == producer)
                    || dag_deps
                        .as_ref()
                        .is_some_and(|deps| deps.iter().any(|d| d == producer))
            };
            let mut scanned = script_path.to_string();
            if let Some(base) = script_base {
                // Read the file the declaration actually executes: the script
                // argument for an interpreter-led form (`python scripts/x.py`),
                // the bare path otherwise (shared resolver, issue #1486/#1623).
                let resolved_path = crate::deep_check::script_target(script_path)
                    .filter(|target| target.is_static())
                    .map_or_else(|| script_path.to_string(), |target| target.path);
                // Stat-first regular-file gate (issue #714, pattern from
                // #695/#706): read on a writer-less FIFO blocks the format
                // run.
                let script_file = base.join(&resolved_path);
                if std::fs::metadata(&script_file)
                    .map(|m| m.is_file())
                    .unwrap_or(false)
                    && let Ok(content) = std::fs::read_to_string(&script_file)
                {
                    scanned.push('\n');
                    scanned.push_str(&content);
                }
            }
            for producer in &config.rules {
                if producer.name == rule.name || has_edge(&producer.name) {
                    continue;
                }
                for output in &producer.output {
                    // The literal prefix up to the first wildcard; a
                    // fully literal path matches itself. Prefixes under
                    // 4 chars are too generic to flag.
                    let prefix: &str = output
                        .split(['{', '*', '['])
                        .next()
                        .unwrap_or(output)
                        .trim_end_matches('/');
                    if prefix.len() < 4 || !scanned.contains(prefix) {
                        continue;
                    }
                    diagnostics.push(Diagnostic {
                        severity: Severity::Warning,
                        message: format!(
                            "script of rule '{}' references output path '{}' of rule '{}' without an ordering edge",
                            rule.name, output, producer.name
                        ),
                        rule: Some(rule.name.clone()),
                        code: "W021".to_string(),
                        suggestion: Some(format!(
                            "add depends_on = [\"{}\"] to '{}' — script references form no DAG edges",
                            producer.name, rule.name
                        )),
                        coercion_rule: None,
                    });
                }
            }
        }
    }
}
