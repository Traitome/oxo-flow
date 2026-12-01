use crate::format::{Diagnostic, Severity};
use crate::rule::Rule;

pub(super) fn check_high_threads(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W005: High thread count without memory specification
    if rule.effective_threads() > 8 && rule.effective_memory().is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: "rule uses >8 threads but has no memory specification".to_string(),
            rule: Some(rule.name.clone()),
            code: "W005".to_string(),
            suggestion: Some(
                "add memory = \"32G\" or appropriate memory specification".to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_deprecated_resources(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W025: Deprecated rule-level threads/memory keys (issue #142 M12).
    // `threads`/`memory` at rule level were superseded by
    // `resources.threads`/`resources.memory` in v0.4 and are never
    // flagged — a deprecated key that silently passes lint invites
    // new workflows to keep using it.
    if rule.threads.is_some() || rule.memory.is_some() {
        diagnostics.push(Diagnostic {
            severity: Severity::Info,
            message: "rule uses deprecated rule-level threads/memory — move them under \
                      [rules.resources]"
                .to_string(),
            rule: Some(rule.name.clone()),
            code: "W025".to_string(),
            suggestion: Some(
                "replace `threads = N` / `memory = \"8G\"` with \
                 `resources.threads = N` / `resources.memory = \"8G\"` under this rule"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_gpu_metadata(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W044 (issue #1486 D1): `resources.gpu` / `resources.gpu_spec` drive
    // cluster scheduler directives and container-image selection, but a
    // default local run has no GPU capacity — the declaration is metadata
    // there and never gates dispatch (three `gpu = 1` rules run
    // concurrently). Advisory (Info), not Warning: the declaration is
    // legitimate for cluster-targeted workflows, so `lint --strict` must
    // not fail them. Local enforcement is opt-in: `--max-gpus N` /
    // `OXO_FLOW_MAX_GPUS` (capacity-level, issue #1486 D1) or a
    // `[resource_groups]` pool consumed through `resources.groups`; the
    // same predicate drives the local-executor run-time warning.
    let requested_gpus = rule.resources.requested_gpu_count();
    if requested_gpus > 0 {
        diagnostics.push(Diagnostic {
            severity: Severity::Info,
            message: format!(
                "rule declares a GPU requirement ({requested_gpus} GPU(s)) but GPU is not \
                 a local scheduling constraint by default — the local executor treats it as \
                 metadata and does not serialize GPU rules or gate dispatch unless the run \
                 sets a local GPU capacity with --max-gpus / OXO_FLOW_MAX_GPUS"
            ),
            rule: Some(rule.name.clone()),
            code: "W044".to_string(),
            suggestion: Some(
                "for local enforcement pass --max-gpus N (or set OXO_FLOW_MAX_GPUS=N), or \
                 declare [resource_groups.<pool>] max = <n> and consume it via \
                 resources.groups = { <pool> = <n> }; cluster mapping is \
                 per backend — SLURM/PBS/SGE prefer resources.gpu_spec when present, LSF \
                 reads resources.gpu only, Kubernetes/AWS Batch prefer resources.gpu, and \
                 GCP Batch/Tencent Batch do not map GPU (see the execution-backends GPU \
                 mapping)"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_resource_hint(
    rule: &Rule,
    executes: bool,
    can_never_run: bool,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W037: `resource_hint.runtime` / `resource_hint.io_bound` are
    // parsed and round-tripped but consumed by nothing — the memory
    // estimator reads only `input_size` and `memory_scale`. A workflow
    // author setting them expects scheduler behavior that does not
    // exist; naming the reserved knobs at lint time keeps the gap
    // visible (issue #1013 E7).
    if let Some(hint) = &rule.resource_hint
        && (hint.runtime.is_some() || hint.io_bound.is_some())
        && executes
        && !can_never_run
    {
        let fields = match (hint.runtime.is_some(), hint.io_bound.is_some()) {
            (true, true) => "runtime and io_bound",
            (true, false) => "runtime",
            _ => "io_bound",
        };
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: format!(
                "resource_hint {fields} parsed but not consumed — the scheduler only uses input_size and memory_scale today"
            ),
            rule: Some(rule.name.clone()),
            code: "W037".to_string(),
            suggestion: Some(
                "declare enforced limits instead (resources.time_limit, resources.memory, resources.threads) — runtime and io_bound are reserved for future scheduler work"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_format_hint(
    rule: &Rule,
    executes: bool,
    can_never_run: bool,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W038: `format_hint` is parsed and round-tripped but consumed by
    // nothing — no I/O optimization or validation reads it. An author
    // setting it expects behavior that does not exist; naming the
    // reserved knob at lint time keeps the gap visible (issue #1013
    // E4). `pipe` is NOT flagged: since #997 it selects
    // `staging_mode = "stream_fifo"` by default for remote inputs.
    let has_format_hint = !rule.format_hint.is_empty();
    if has_format_hint && executes && !can_never_run {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message:
                "format_hint parsed but not consumed — the engine performs no format-specific I/O today"
                    .to_string(),
            rule: Some(rule.name.clone()),
            code: "W038".to_string(),
            suggestion: Some(
                "remove the directive, or rely on staging_mode = \"stream_fifo\" for real FIFO staging — format_hint is reserved for future I/O work"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_very_high_threads(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W009: Very high thread count (>32) without memory specification
    if rule.effective_threads() > 32 && rule.effective_memory().is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: "rule uses >32 threads but has no memory specification — high-thread jobs typically need significant memory".to_string(),
            rule: Some(rule.name.clone()),
            code: "W009".to_string(),
            suggestion: Some("add memory = \"64G\" or appropriate value for high-thread workloads".to_string()),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_checkpoint_outputs(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W010: Rule has checkpoint = true but no output files
    if rule.checkpoint && rule.output.is_empty() {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: "rule has checkpoint = true but no output files".to_string(),
            rule: Some(rule.name.clone()),
            code: "W010".to_string(),
            suggestion: Some(
                "add output files to the checkpoint rule, or remove checkpoint = true".to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_retry_delay(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W012: Rule has retries but no retry_delay
    if rule.retries > 0 && rule.retry_delay.is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Info,
            message: "rule has retries but no retry_delay — retries will execute immediately"
                .to_string(),
            rule: Some(rule.name.clone()),
            code: "W012".to_string(),
            suggestion: Some(
                "add retry_delay = \"10s\" to add a backoff between retry attempts".to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_on_failure_retries(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W013: Rule has on_failure but no retries
    if rule.on_failure.is_some() && rule.retries == 0 {
        diagnostics.push(Diagnostic {
            severity: Severity::Info,
            message: "rule has on_failure hook but no retries — on_failure runs on first failure"
                .to_string(),
            rule: Some(rule.name.clone()),
            code: "W013".to_string(),
            suggestion: Some(
                "consider adding retries = 1 or more before triggering on_failure".to_string(),
            ),
            coercion_rule: None,
        });
    }
}
