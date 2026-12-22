//! Task execution engine for oxo-flow.
//!
//! Executes workflow rules as local processes, handling concurrency,
//! status tracking, and environment activation.

use std::collections::HashMap;

pub mod artifact_closure;
pub mod checkpoint;
pub mod content_cache;
pub mod content_hash_memo;
pub mod env_create_lock;
pub mod env_store;
pub mod output_checksums;
pub mod output_invalidation;
pub mod pixi_lock_fallback;
pub mod placeholder_gate;
pub mod process;
pub mod rss;
pub mod rule_logs;
pub mod security;
pub mod staging;
pub mod timeout;
pub mod workdir_lock;

#[cfg(test)]
mod tests;

/// Maximum substitution passes for placeholder expansion before giving up on
/// a (presumably cyclic) reference.
const MAX_EXPANSION_ITERATIONS: usize = 32;

/// Expand `{key}` placeholders in `template` to a fixed point.
///
/// Substitution repeats until the string stops changing, so values that
/// themselves contain placeholders (nested `{config.x}` references) resolve
/// deterministically regardless of `HashMap` iteration order. The `render`
/// callback normalizes each value (e.g. shell-friendly array joining); pass an
/// identity such as `|value| value.to_owned()` when no normalization is needed.
///
/// A cyclic reference (`a = "{b}"` with `b = "{a}"`) never reaches a fixed
/// point; iteration is capped at [`MAX_EXPANSION_ITERATIONS`] and the
/// best-effort result is returned.
#[must_use]
pub(crate) fn expand_to_fixed_point(
    template: &str,
    values: &HashMap<String, String>,
    render: impl Fn(&str) -> String,
) -> String {
    // Pre-render every value and pre-compute its placeholder once, so the
    // convergence loop below performs no per-iteration allocation beyond the
    // substitutions themselves.
    let pairs: Vec<(String, String)> = values
        .iter()
        .map(|(key, value)| (format!("{{{key}}}"), render(value)))
        .collect();

    let mut result = template.to_string();
    for _ in 0..MAX_EXPANSION_ITERATIONS {
        let mut changed = false;
        for (placeholder, rendered) in &pairs {
            if result.contains(placeholder.as_str()) {
                let replaced = result.replace(placeholder.as_str(), rendered);
                changed |= replaced != result;
                result = replaced;
            }
        }
        if !changed {
            return result;
        }
    }
    // Did not converge: the template contains a cyclic reference (or a
    // dependency chain deeper than MAX_EXPANSION_ITERATIONS). Leave the
    // unresolved placeholder in place but surface it for diagnosis.
    tracing::warn!(
        iterations = MAX_EXPANSION_ITERATIONS,
        "placeholder expansion did not converge (cyclic or overly deep reference); leaving unresolved placeholders"
    );
    result
}

// Re-export common items for backward compatibility and convenience
pub use checkpoint::{
    BenchmarkRecord, CHECKPOINT_FORMAT_VERSION, CheckpointCompat, CheckpointState,
    merge_recorded_checksums, output_tail_bytes_from_env,
};
pub use process::{
    CONTAINER_DAEMON_ENV_VARS, ExecutionEvent, ExecutorConfig, JobRecord, JobStatus, LocalExecutor,
    RuleEnvCommand, apply_rule_env_allowlist, insert_tmpdir_vars, parse_env_passthrough,
};
pub use rule_logs::{
    DEFAULT_TAIL_EXCERPT_BYTES, TAIL_EXCERPT_BYTES_ENV, TailCapture, TailRead,
    tail_excerpt_bytes_from_env,
};
pub use security::{
    declared_output_root, sanitize_shell_command, validate_shell_safety,
    validate_shell_safety_in_workdir, validate_shell_safety_in_workdir_with_declared,
    validate_wildcard_injection,
};
pub use workdir_lock::WorkdirLock;
