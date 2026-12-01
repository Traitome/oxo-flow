use crate::config::WorkflowConfig;
use crate::format::{Diagnostic, Severity};
use crate::rule::Rule;

pub(super) fn check_missing_script(
    rule: &Rule,
    script_base: Option<&std::path::Path>,
    script_vars: &std::collections::HashMap<String, String>,
    can_never_run: bool,
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W045 (issue #1486 E2): the lint mirror of E025 — a `script =` file
    // that does not exist deterministically fails the rule at execution
    // (`python: can't open file`), yet the workflow validated green.
    // The shared resolver decides which file an interpreter-led
    // declaration executes; a dynamic token (`$PWD/…`, `~/…`, a
    // wildcard) or an interpreter-less form is skipped rather than
    // guessed at. Warning here (validate reports the hard error E025)
    // for the same reason W040 mirrors E022: lint stays advisory.
    if let (Some(base), Some(_script)) = (script_base, rule.script.as_deref())
        && !can_never_run
        && !config.scatter_fan_out_is_empty(rule)
        && let Some((declared, resolved)) =
            crate::deep_check::missing_script_file(rule, script_vars, base)
    {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: format!(
                "script file '{declared}' declared by rule '{}' does not exist — the rule fails at execution",
                rule.name
            ),
            rule: Some(rule.name.clone()),
            code: "W045".to_string(),
            suggestion: Some(format!(
                "create {} (resolved relative to the workflow directory) or correct the rule's `script` path — `validate` reports the same condition as E025",
                resolved.display()
            )),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_glob_reads(
    rule: &Rule,
    executes: bool,
    can_never_run: bool,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W035: Shell glob reads outside declared inputs. A glob in a
    // command (`cat stats/*.count.txt`) is expanded by the shell at run
    // time — the DAG builder never sees it, so a rule that declares no
    // inputs gets no edges against the rules that create those files and
    // can be scheduled before them (the command then fails with e.g.
    // `cat: 'stats/*.count.txt': No such file or directory`). Glob
    // inputs declared in `input` are different: the DAG builder
    // compiles them and links every matching producer output.
    if rule.input.is_empty()
        && rule.expand_inputs.is_empty()
        && rule.input_groups.is_empty()
        && rule.input_function.is_none()
        && executes
        && !can_never_run
    {
        let mut glob_reads: std::collections::BTreeSet<String> = Default::default();
        let cmd_texts = rule
            .shell
            .iter()
            .chain(rule.script.iter())
            .map(|text| crate::wildcard::strip_shell_comments(text));
        for text in cmd_texts {
            for line in text.lines() {
                let mut prev = "";
                for word in line.split_whitespace() {
                    let token = word
                        .trim_matches(|c| c == '"' || c == '\'')
                        .trim_end_matches([';', ',', ')']);
                    if token.contains('/')
                        && !word.starts_with('-')
                        && !prev.starts_with('-')
                        && prev != "rm"
                        && (token.contains('*') || token.contains('?') || token.contains('['))
                    {
                        glob_reads.insert(token.to_string());
                    }
                    prev = word;
                }
            }
        }
        for token in glob_reads {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!(
                    "command reads glob `{token}` but the rule declares no inputs — shell globs create no DAG dependency, so this rule may run before the files it reads exist"
                ),
                rule: Some(rule.name.clone()),
                code: "W035".to_string(),
                suggestion: Some(
                    "declare the glob in `input = [...]` (glob inputs are matched against producer outputs and create real DAG edges), or list the files via `expand_inputs` for gather steps"
                        .to_string(),
                ),
                coercion_rule: None,
            });
        }
    }
}
