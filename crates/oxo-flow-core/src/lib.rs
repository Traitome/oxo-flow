#![forbid(unsafe_code)]
//! # oxo-flow-core
//!
//! Core library for the oxo-flow bioinformatics pipeline engine.
//!
//! oxo-flow is a Rust-native workflow engine purpose-built for
//! bioinformatics pipelines. It provides:
//!
//! - **DAG engine**: Build, validate, and execute directed acyclic graphs of tasks
//! - **Environment management**: First-class support for conda, pixi, docker, singularity, venv, and HPC modules
//! - **Wildcard expansion**: `{sample}` pattern substitution with regex constraints and automatic discovery
//! - **Resource scheduling**: CPU, memory, GPU-aware job scheduling with resource estimation hints
//! - **Report generation**: Modular HTML/JSON/Markdown reporting from execution truth — failure diagnosis, benchmark metrics, QC metrics parsed from tool outputs, and checkpoint-verified file manifests (no clinical data is generated)
//! - **Container packaging**: Package workflows into portable Docker/Singularity images
//! - **Checkpoint & lineage**: Persistent checkpoint state, data provenance, and output integrity verification
//! - **Multi-omics ready**: Format hints, metadata fields, and reference database tracking for any omics workflow
//!
//! # Quick Start
//!
//! ```rust
//! use oxo_flow_core::config::WorkflowConfig;
//! use oxo_flow_core::dag::WorkflowDag;
//!
//! let toml = r#"
//!     [workflow]
//!     name = "example"
//!     version = "1.0.0"
//!
//!     [[rules]]
//!     name = "step1"
//!     input = ["input.txt"]
//!     output = ["output.txt"]
//!     shell = "cat input.txt > output.txt"
//! "#;
//!
//! let config = WorkflowConfig::parse(toml).unwrap();
//! let dag = WorkflowDag::from_rules(&config.rules).unwrap();
//! let order = dag.execution_order().unwrap();
//! assert_eq!(order, vec!["step1"]);
//! ```

pub mod admission;
pub mod archive;
pub mod atomic_file;
pub mod audit_chain;
pub mod backend;
pub mod citation;
pub mod cluster;
pub mod config;
pub mod config_impact;
pub mod container;
pub mod cost_budget;
pub mod dag;
pub mod deep_check;
pub mod diagnostics;
pub mod env_lock;
pub mod environment;
pub mod error;
pub mod executor;
pub mod format;
pub mod git;
pub mod hardware;
pub mod lineage;
mod module_probe;
pub mod output_pattern;
pub mod placement;
pub mod plugin;
pub mod protected;
pub mod readiness;
pub mod reentry;
pub mod references;
pub mod resource_ledger;
pub mod result;

pub mod report;
pub mod report_metrics;
pub mod rule;
pub mod scheduler;
pub mod scientific_catalog;
pub mod scientific_data_checks;
pub mod scientific_preflight;
pub mod software_versions;
pub mod stage;
pub mod storage;
pub mod symlink_policy;
pub mod transpile;
pub mod types;
pub mod webhook;
pub mod wildcard;
pub mod workflow_lock;

// Re-export key types at the crate root for convenience.
pub use config::WorkflowConfig;
pub use config::{
    ExperimentControlPair, Parsed, Ready, ReferenceDatabase, RuleName, SampleGroup,
    TumorNormalPair, Validated, WildcardPattern, WorkflowState,
};
pub use dag::WorkflowDag;
pub use error::{OxoFlowError, Result};
pub use executor::{CheckpointState, ExecutionEvent, JobStatus};
pub use rule::Rule;
pub use rule::{CombineConfig, SplitConfig, TransformConfig};
pub use rule::{EnvironmentSpec, GpuSpec, ResourceHint, Resources, RuleBuilder};
pub use webhook::{WebhookClient, WebhookConfig, WebhookData, WebhookEvent, WebhookPayload};
pub use wildcard::{wildcard_combinations_from_groups, wildcard_combinations_from_pairs};

/// Return the parent directory of `path`, falling back to `"."` when the path
/// has no parent component (e.g., a bare filename like `workflow.oxoflow`).
///
/// Rust's `Path::parent()` returns `Some(Path::new(""))` for bare filenames,
/// which causes `Command::current_dir("")` to fail with "No such file or
/// directory". This helper converts the empty-path case to `"."`.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// let p = oxo_flow_core::parent_dir(Path::new("workflow.oxoflow"));
/// assert_eq!(p, Path::new("."));
///
/// let p = oxo_flow_core::parent_dir(Path::new("subdir/workflow.oxoflow"));
/// assert_eq!(p, Path::new("subdir"));
/// ```
#[must_use]
pub fn parent_dir(path: &std::path::Path) -> &std::path::Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => std::path::Path::new("."),
    }
}

/// Render `count` with the correct singular/plural form: `plural(n, "rule",
/// "rules")` yields `"1 rule"` / `"2 rules"`. Shared by every CLI/core
/// summary count so no message reads "1 rules" (persona-campaign string
/// batch; the CLI's `quality::plural` is the same shape — use this one).
#[must_use]
pub fn plural(count: usize, singular: &str, plural_form: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural_form}")
    }
}

/// Drop `.` components (including a leading `./`) from `path` lexically,
/// without touching the filesystem. `..` is preserved.
fn strip_cur_dir_components(path: &std::path::Path) -> std::path::PathBuf {
    let mut normalized = std::path::PathBuf::with_capacity(path.as_os_str().len());
    for component in path.components() {
        if !matches!(component, std::path::Component::CurDir) {
            normalized.push(component.as_os_str());
        }
    }
    normalized
}

/// Lexically strip the component prefix `base` from `path` after dropping `.`
/// components from both sides (issue #1671). Glob expansion normalizes a
/// leading `./` away, while `Path::strip_prefix` treats it as a distinct
/// `CurDir` component, so a `./sub`-spelled base failed to strip a
/// `sub/data/a.txt` match and produced inconsistent manifest/source keys.
///
/// This is a component-prefix operation, not a containment or safety check:
/// a base that normalizes to an empty path (`.`, `./`, or empty) matches
/// every path, and `..` is preserved verbatim both in the base and in the
/// returned remainder (so `("sub/../data/S1.fq", "sub")` returns
/// `Some("../data/S1.fq")`). Callers that must reject escaping targets check
/// the remainder themselves (as workdir source linking does). Returns `None`
/// only when the normalized `base` component sequence is not a prefix of the
/// normalized `path` sequence.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// assert_eq!(
///     oxo_flow_core::strip_prefix_normalized(Path::new("sub/data/a.txt"), Path::new("./sub")),
///     Some(Path::new("data/a.txt").to_path_buf())
/// );
/// assert_eq!(
///     oxo_flow_core::strip_prefix_normalized(Path::new("data/a.txt"), Path::new(".")),
///     Some(Path::new("data/a.txt").to_path_buf())
/// );
/// assert_eq!(
///     oxo_flow_core::strip_prefix_normalized(Path::new("/abs/x"), Path::new(".")),
///     Some(Path::new("/abs/x").to_path_buf())
/// );
/// assert_eq!(
///     oxo_flow_core::strip_prefix_normalized(Path::new("sub/../data/S1.fq"), Path::new("sub")),
///     Some(Path::new("../data/S1.fq").to_path_buf())
/// );
/// ```
#[must_use]
pub fn strip_prefix_normalized(
    path: &std::path::Path,
    base: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let path = strip_cur_dir_components(path);
    let base = strip_cur_dir_components(base);
    path.strip_prefix(&base).ok().map(|rel| rel.to_path_buf())
}

#[cfg(test)]
mod path_spelling_tests {
    use super::strip_prefix_normalized;
    use std::path::{Path, PathBuf};

    #[test]
    fn strip_prefix_normalized_ignores_curdir_spellings() {
        let cases: &[(&str, &str, Option<&str>)] = &[
            ("sub/data/a.txt", "./sub", Some("data/a.txt")),
            ("./sub/plain.txt", "./sub/", Some("plain.txt")),
            ("./sub/data/a.txt", "sub/.", Some("data/a.txt")),
            ("sub/data/a.txt", "sub", Some("data/a.txt")),
            ("data/a.txt", ".", Some("data/a.txt")),
            ("./data/a.txt", "./", Some("data/a.txt")),
            ("data/a.txt", "", Some("data/a.txt")),
            ("/abs/sub/data/a.txt", "/abs/sub", Some("data/a.txt")),
            ("/abs/other/a.txt", "/abs/sub", None),
            // A `.` base normalizes to an empty component sequence and
            // matches every path; this is lexical prefix stripping, not a
            // containment check.
            ("/abs/x", ".", Some("/abs/x")),
            ("../x", ".", Some("../x")),
            // `..` stays verbatim in the remainder rather than being
            // normalized or rejected.
            ("sub/../data/S1.fq", "sub", Some("../data/S1.fq")),
            ("sub/../data/S1.fq", "./sub/..", Some("data/S1.fq")),
        ];
        for (path, base, expected) in cases {
            let actual = strip_prefix_normalized(Path::new(path), Path::new(base));
            assert_eq!(
                actual,
                expected.map(PathBuf::from),
                "path={path:?} base={base:?}"
            );
        }
    }
}
