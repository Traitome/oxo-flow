//! CLI command: `oxo-flow export-cwl <workflow> [-o <output>]`
//!
//! The CWL v1.2 export surface (issue #1526): emit a parsed `.oxoflow`
//! workflow as one CWL v1.2 document — a `Workflow` skeleton plus one
//! `CommandLineTool` per rule, packaged in a `$graph`. Anything outside the
//! documented subset is a hard error naming the construct (with its source
//! line) — never silent loss — mirroring the importer's and `export-dsl`'s
//! policy.

use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::dag::WorkflowDag;
use oxo_flow_core::transpile::export_cwl;
use serde::Serialize;
use std::fs;
use std::path::Path;

/// One export warning in the `export-cwl --json` document — the same
/// free-text shape `import --json` uses (no invented diagnostic codes).
#[derive(Serialize)]
struct JsonWarning<'a> {
    message: &'a str,
}

/// The `export-cwl --json` document. Field order is fixed by declaration
/// here (serde keeps struct field order), so two runs over the same
/// workflow emit byte-identical JSON — the `export-dsl --json` precedent.
#[derive(Serialize)]
struct ExportCwlJson<'a> {
    tool: &'static str,
    workflow: String,
    format: &'static str,
    accepted: bool,
    warnings: Vec<JsonWarning<'a>>,
    cwl: &'a str,
}

/// Handle `oxo-flow export-cwl`.
///
/// The workflow is parsed and its DAG built before any emission; the
/// exporter itself folds `[defaults]` onto the rules with the engine's own
/// [`WorkflowConfig::apply_defaults`]. With `--json`, one machine-readable
/// document is emitted on stdout — stdout stays a single JSON document
/// (colored human text suppressed). The non-JSON path prints warnings on
/// stderr and the CWL on stdout (or writes `-o`), byte-identical in shape
/// to `export-dsl`.
pub fn handle_export_cwl(workflow_path: &Path, output: Option<&Path>, json: bool) -> Result<()> {
    let config = oxo_flow_core::config::WorkflowConfig::from_file(workflow_path)
        .with_context(|| format!("failed to parse {}", workflow_path.display()))?;
    let dag = WorkflowDag::from_rules(&config.rules)
        .with_context(|| format!("failed to build the DAG for {}", workflow_path.display()))?;
    // The authored document backs the refusals' source lines; parse errors
    // above already carry their own context.
    let source = fs::read_to_string(workflow_path)
        .with_context(|| format!("failed to read {}", workflow_path.display()))?;

    let (cwl, warnings) = export_cwl(&config, &dag, &source)
        .with_context(|| format!("failed to export {}", workflow_path.display()))?;

    if json {
        // Persist the CWL first when `-o` is set: a failure to write is a
        // hard error and must not be masked by a success-looking JSON
        // document (same reasoning as `export-dsl --json`).
        if let Some(out_path) = output {
            write_output(out_path, &cwl)?;
        }
        let document = ExportCwlJson {
            tool: "oxo-flow export-cwl",
            workflow: workflow_path.display().to_string(),
            format: "cwl",
            accepted: warnings.is_empty(),
            warnings: warnings
                .iter()
                .map(|message| JsonWarning { message })
                .collect(),
            cwl: &cwl,
        };
        println!("{}", serde_json::to_string_pretty(&document)?);
        return Ok(());
    }

    // Export losses that are survivable (`types` contracts have no CWL
    // counterpart) are loud, not silent: reported on stderr before the
    // document is written. Hard incompatibilities already aborted above.
    for warning in &warnings {
        eprintln!("{} {}", "warning:".yellow().bold(), warning);
    }

    match output {
        Some(out_path) => {
            write_output(out_path, &cwl)?;
            eprintln!(
                "{} Exported {} (CWL {}) -> {}",
                "✓".green().bold(),
                workflow_path.display(),
                oxo_flow_core::transpile::cwl_export::CWL_VERSION,
                out_path.display().to_string().cyan()
            );
        }
        None => {
            println!("{cwl}");
        }
    }

    Ok(())
}

/// Write the `-o` target with the same "generators never clobber"
/// convention as `export-dsl` / `import`: silently overwriting a
/// hand-edited file destroys work with no undo.
fn write_output(out_path: &Path, cwl: &str) -> Result<()> {
    if out_path.exists() {
        anyhow::bail!(
            "refusing to overwrite existing '{}' — move it away or pass a different -o path",
            out_path.display()
        );
    }
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(out_path, cwl)
        .with_context(|| format!("failed to write output to '{}'", out_path.display()))
}
