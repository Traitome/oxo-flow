//! Shared structured JSON failure output for `--json` commands.
//!
//! `validate --json` and `lint --json` already emit a machine-readable
//! document when the workflow cannot be parsed. `dry-run --json` and
//! `status --json` used to exit 1 with EMPTY stdout on exactly those failure
//! paths, forcing every consumer to special-case them. This module is the
//! single envelope those commands reuse:
//!
//! ```json
//! {
//!   "command": "<command>",
//!   "errors": [ { "code": "<CODE>", "message": "<detail>" } ]
//! }
//! ```
//!
//! Command-specific context (workflow/checkpoint paths) is merged in as
//! additional top-level fields. The command still exits non-zero — the
//! dispatcher propagates the original error.

use serde_json::{Value, json};

/// Emit the failure envelope on stdout.
///
/// `context` must be a JSON object (or `Value::Null`); its fields are merged
/// into the envelope. The document is always printed — a JSON consumer must
/// never receive an empty stdout.
pub fn emit(command: &str, code: &str, message: &str, context: Value) {
    write_document(
        command,
        vec![json!({"code": code, "message": message})],
        context,
    );
}

/// Emit a failure envelope carrying several diagnostics, one `{code, message}`
/// entry in `errors` per finding (`env list` E026, issue #1648).
pub fn emit_many(command: &str, errors: Vec<(&str, String)>, context: Value) {
    let errors = errors
        .into_iter()
        .map(|(code, message)| json!({"code": code, "message": message}))
        .collect();
    write_document(command, errors, context);
}

fn write_document(command: &str, errors: Vec<Value>, context: Value) {
    let mut document = json!({
        "command": command,
        "errors": errors,
    });
    if let (Some(object), Value::Object(extra)) = (document.as_object_mut(), context) {
        for (key, value) in extra {
            object.insert(key, value);
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&document).expect("JSON document is serializable")
    );
}

/// Best-effort machine code for a CLI failure.
///
/// Workflow parse/deserialization failures use `PARSE` and a missing workflow
/// file uses `NOT_FOUND` — the codes `validate --json` and `lint --json`
/// report — so a consumer can branch on one spelling across commands. A
/// typo'd path is never mislabeled as a syntax problem (the core contract of
/// `OxoFlowError::WorkflowNotFound`, issue #142). Everything else falls back
/// to the caller's code.
pub fn code_for(error: &anyhow::Error, fallback: &'static str) -> &'static str {
    for cause in error.chain() {
        if let Some(core) = cause.downcast_ref::<oxo_flow_core::error::OxoFlowError>() {
            return core_code(core).unwrap_or(fallback);
        }
    }
    fallback
}

/// [`code_for`] for an unwrapped core error (`validate --json` / `lint --json`
/// report the `WorkflowConfig::from_file` failure directly).
pub fn core_code_for(
    core: &oxo_flow_core::error::OxoFlowError,
    fallback: &'static str,
) -> &'static str {
    core_code(core).unwrap_or(fallback)
}

fn core_code(core: &oxo_flow_core::error::OxoFlowError) -> Option<&'static str> {
    use oxo_flow_core::error::OxoFlowError;
    match core {
        OxoFlowError::WorkflowNotFound(_) => Some("NOT_FOUND"),
        OxoFlowError::Parse { .. } | OxoFlowError::Toml(_) | OxoFlowError::Config { .. } => {
            Some("PARSE")
        }
        // Issue #1844: a checkpoint resolution/load failure is `CHECKPOINT`
        // (the code `status --json` and `wait --json` already report), never
        // `PARSE` — `PARSE` stays for workflow/config syntax problems.
        OxoFlowError::Checkpoint { .. } => Some("CHECKPOINT"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxo_flow_core::error::OxoFlowError;
    use std::path::PathBuf;

    #[test]
    fn missing_workflow_file_maps_to_not_found() {
        let error = anyhow::Error::new(OxoFlowError::WorkflowNotFound(PathBuf::from(
            "nope.oxoflow",
        )))
        .context("failed to parse nope.oxoflow");

        assert_eq!(code_for(&error, "ERROR"), "NOT_FOUND");
    }

    #[test]
    fn syntax_error_stays_parse_and_other_failures_use_the_fallback() {
        let parse = anyhow::Error::new(OxoFlowError::Parse {
            path: PathBuf::from("broken.oxoflow"),
            message: "unterminated table".into(),
        });
        assert_eq!(code_for(&parse, "ERROR"), "PARSE");

        let other = anyhow::Error::new(OxoFlowError::Execution {
            rule: "align".into(),
            message: "boom".into(),
        });
        assert_eq!(code_for(&other, "CHECKPOINT"), "CHECKPOINT");
    }

    #[test]
    fn core_code_for_matches_code_for() {
        let missing = OxoFlowError::WorkflowNotFound(PathBuf::from("nope.oxoflow"));
        assert_eq!(core_code_for(&missing, "ERROR"), "NOT_FOUND");
        assert_eq!(code_for(&anyhow::Error::new(missing), "ERROR"), "NOT_FOUND");

        let config = OxoFlowError::Config {
            message: "bad".into(),
        };
        assert_eq!(core_code_for(&config, "ERROR"), "PARSE");
        assert_eq!(code_for(&anyhow::Error::new(config), "ERROR"), "PARSE");

        // Issue #1844: a checkpoint load/resolution failure is CHECKPOINT
        // (wrapped in context or not), while Config stays PARSE.
        let checkpoint = OxoFlowError::Checkpoint {
            message: "failed to read checkpoint from x: No such file".into(),
            path: Some(PathBuf::from("x")),
        };
        assert_eq!(core_code_for(&checkpoint, "ERROR"), "CHECKPOINT");
        let wrapped = anyhow::Error::new(checkpoint).context("failed to load checkpoint");
        assert_eq!(code_for(&wrapped, "ERROR"), "CHECKPOINT");

        let other = OxoFlowError::CycleDetected {
            details: "a -> b -> a".into(),
        };
        assert_eq!(core_code_for(&other, "ERROR"), "ERROR");
    }
}
