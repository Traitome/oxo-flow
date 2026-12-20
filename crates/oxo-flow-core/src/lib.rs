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
