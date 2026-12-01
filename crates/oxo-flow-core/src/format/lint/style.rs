use crate::config::WorkflowConfig;
use crate::dag::WorkflowDag;
use crate::format::{Diagnostic, Severity};
use crate::rule::Rule;

pub(super) fn check_workflow_description(
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W001: Missing workflow description
    if config.workflow.description.is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: "workflow has no description".to_string(),
            rule: None,
            code: "W001".to_string(),
            suggestion: Some("add description = \"...\" to the [workflow] section".to_string()),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_workflow_author(config: &WorkflowConfig, diagnostics: &mut Vec<Diagnostic>) {
    // W002: Missing workflow author
    if config.workflow.author.is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: "workflow has no author".to_string(),
            rule: None,
            code: "W002".to_string(),
            suggestion: Some("add author = \"...\" to the [workflow] section".to_string()),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_rule_description(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W003: Missing rule description
    if rule.description.is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: "rule has no description".to_string(),
            rule: Some(rule.name.clone()),
            code: "W003".to_string(),
            suggestion: Some(format!(
                "add description = \"Brief one-line description of what {} does\" to this rule",
                rule.name
            )),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_runnable_command(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W040 (issue #1040): the lint mirror of E022 — the rule has no
    // non-empty shell and no script, so the engine will skip it at run
    // time ("no shell or script defined"). Transform rules are exempt
    // for the same reason as in E022.
    let has_non_empty_shell = rule
        .shell
        .as_deref()
        .is_some_and(|shell| !shell.trim().is_empty());
    let has_non_empty_script = rule
        .script
        .as_deref()
        .is_some_and(|script| !script.trim().is_empty());
    if !has_non_empty_shell && !has_non_empty_script && rule.transform.is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message:
                "rule has no runnable command — shell is missing or empty and no script is declared; the rule is skipped at run time"
                    .to_string(),
            rule: Some(rule.name.clone()),
            code: "W040".to_string(),
            suggestion: Some(
                "add a non-empty shell or script — `validate` reports the same condition as E022"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_log(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W004: Missing log file for rules with shell commands.
    // Info, not Warning (issue #375 D5): the engine always captures
    // stdout/stderr into job records regardless of `log`, and the
    // `{log}` placeholder is wired — so this is advisory polish, and
    // as a Warning it was 161 of the 240 lint findings on a
    // 27-rule pipeline port.
    if rule.shell.is_some() && rule.log.is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Info,
            message: "rule has a shell command but no log file specified".to_string(),
            rule: Some(rule.name.clone()),
            code: "W004".to_string(),
            suggestion: Some(format!("add log = \"logs/{}.log\"", rule.name)),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_naming(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W006: Naming convention (should use snake_case)
    if rule.name.contains('-') {
        diagnostics.push(Diagnostic {
            severity: Severity::Info,
            message: "consider using snake_case (underscores) instead of hyphens in rule names"
                .to_string(),
            rule: Some(rule.name.clone()),
            code: "W006".to_string(),
            suggestion: Some(format!("rename to \"{}\"", rule.name.replace('-', "_"))),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_leaf_rule(
    rule: &Rule,
    dag: Option<&WorkflowDag>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W007: Leaf rule without target flag
    if let Some(dag) = dag
        && let Ok(dependents) = dag.dependents(&rule.name)
        && dependents.is_empty()
        && !rule.target
        && !rule.output.is_empty()
    {
        diagnostics.push(Diagnostic {
            severity: Severity::Info,
            message: "leaf rule (no dependents) could be marked as target = true".to_string(),
            rule: Some(rule.name.clone()),
            code: "W007".to_string(),
            suggestion: Some("add target = true to this rule".to_string()),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_missing_outputs(
    rule: &Rule,
    executes: bool,
    can_never_run: bool,
    has_dependents: bool,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if rule.output.is_empty() && executes && !can_never_run && !has_dependents {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: "rule executes a command but declares no outputs".to_string(),
            rule: Some(rule.name.clone()),
            code: "W019".to_string(),
            suggestion: Some(
                "declare output = [...] naming the files this rule produces, or add a depends_on entry for this rule to each rule that consumes its files".to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_input_function(
    rule: &Rule,
    executes: bool,
    can_never_run: bool,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W036: `input_function` declared but never called. The field is
    // parsed, round-tripped, and impact-tracked, but no dynamic input
    // resolution exists — its only effect today is to suppress W035
    // above, which reads as if the engine would fill the input list at
    // run time. It never does, so a workflow author relying on it gets
    // neither edges nor inputs (issue #1013 E3). Fires alongside the
    // W035 suppression rather than instead of it: the glob read is
    // still real even though the nominal escape hatch is not.
    if rule.input_function.is_some() && executes && !can_never_run {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: format!(
                "input_function `{}` is parsed but no dynamic input resolution is performed by the engine — the input list will stay as declared",
                rule.input_function.as_deref().unwrap_or_default()
            ),
            rule: Some(rule.name.clone()),
            code: "W036".to_string(),
            suggestion: Some(
                "declare the inputs statically (`input = [...]`, glob inputs, or `expand_inputs`) — dynamic input functions are not supported yet"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_unknown_depends_on(
    rule: &Rule,
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W014: depends_on references non-existent rule
    for dep in &rule.depends_on {
        if !config.rules.iter().any(|r| r.name == *dep) {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!("depends_on references unknown rule '{}'", dep),
                rule: Some(rule.name.clone()),
                code: "W014".to_string(),
                suggestion: Some(format!("check that rule '{}' exists in the workflow", dep)),
                coercion_rule: None,
            });
        }
    }
}

pub(super) fn check_unknown_extends(
    rule: &Rule,
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W015: Rule extends a non-existent base rule
    if let Some(ref base) = rule.extends
        && !config.rules.iter().any(|r| r.name == *base)
    {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: format!("rule extends unknown base rule '{}'", base),
            rule: Some(rule.name.clone()),
            code: "W015".to_string(),
            suggestion: Some(format!("check that rule '{}' exists in the workflow", base)),
            coercion_rule: None,
        });
    }
}
