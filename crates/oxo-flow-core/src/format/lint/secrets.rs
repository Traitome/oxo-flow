use crate::config::WorkflowConfig;
use crate::format::{Diagnostic, Severity};
use regex::Regex;
use std::sync::LazyLock;

pub(super) fn check_sensitive_config_keys(
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W032 (issue #324 F-5): config keys whose NAMES suggest secrets but
    // are not declared sensitive. Undeclared values land in plaintext in
    // command records, stderr tails, and the checkpoint — credential
    // leakage on shared clusters and in CI artifacts. The declared path
    // (sensitive = true) routes the value through env injection and masks
    // it everywhere, so this is a one-line declaration away.
    //
    // The pattern is anchored rather than a bare substring so that keys
    // like `tokenize` / `password_length_hint` don't false-positive
    // (issue #335 finding 1) while `api_token`, `db_password`, `ssh_key`
    // and even bare `token` / `secret` still match:
    // - `\b`-alternation covers bare and word-adjacent forms (`token`,
    //   `api_key`); `_` is a word character, so `tokenize` (no boundary
    //   before "ize") and `password_length_hint` (no boundary after
    //   "password") fall out naturally.
    // - The `[_-]`-prefixed segment alternative covers underscore-adjacent
    //   forms the \b pass misses (`db_password` — no \b before "password"
    //   mid-identifier) while still requiring the word to end at a segment
    //   boundary or key end, so `password_length_hint` stays unflagged.
    {
        static SECRET_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(?i)\b(token|secret|passwd|password|credential|api[_-]?key|access[_-]?key|private[_-]?key|ssh[_-]?key|key)\b|[_-](?i:token|secret|passwd|password|credential|key)([_-]|$)",
            )
            .expect("valid secret-key regex")
        });
        // Sorted: `config` is a HashMap and the diagnostic order must not
        // wobble between runs (consumer list outputs are diffed).
        let mut config_keys: Vec<&String> = config.config.keys().collect();
        config_keys.sort();
        for key in config_keys {
            let declared_sensitive = config.config_meta.get(key).is_some_and(|def| def.sensitive);
            if declared_sensitive || !SECRET_KEY_RE.is_match(key) {
                continue;
            }
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!(
                    "config key '{key}' looks like a secret but is not declared sensitive — its value lands in plaintext in command records, logs, and the checkpoint"
                ),
                rule: None,
                code: "W032".to_string(),
                suggestion: Some(format!(
                    "declare it as {key} = {{ default = \"...\", sensitive = true }} so the value is env-routed and masked on disk"
                )),
                coercion_rule: None,
            });
        }
    }
}
