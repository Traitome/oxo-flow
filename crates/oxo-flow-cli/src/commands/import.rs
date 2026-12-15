/// CLI command: oxo-flow import <source> [--from nextflow|snakemake|cff] [-o <output>] [--into <existing.oxoflow>] [--json]
/// (`--from` also accepts the aliases `nf`, `smk`, and `citation-cff`.)
use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::citation::{
    import_cff_with_warnings, render_minimal_workflow_with_citation,
    update_workflow_toml_with_citation,
};
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::transpile::{SourceFormat, transpile_with_warnings};
use serde::Serialize;
use std::fs;
use std::path::Path;

/// A source format accepted by `oxo-flow import`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFormat {
    /// Nextflow DSL2 pipeline.
    Nextflow,
    /// Snakemake pipeline.
    Snakemake,
    /// Citation File Format (`CITATION.cff`, 1.2.0).
    Cff,
}

impl ImportFormat {
    /// Stable lowercase name used in `--json` output.
    fn name(self) -> &'static str {
        match self {
            Self::Nextflow => "nextflow",
            Self::Snakemake => "snakemake",
            Self::Cff => "cff",
        }
    }
}

/// Detect the import format from the path, then the content.
fn detect_import_format(source_path: &Path, content: &str) -> Option<ImportFormat> {
    let looks_like_cff_path = source_path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("CITATION.cff"))
        || source_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cff"));
    if looks_like_cff_path
        || content
            .lines()
            .any(|line| line.trim_start().starts_with("cff-version:"))
    {
        return Some(ImportFormat::Cff);
    }
    SourceFormat::detect_from_path(source_path)
        .or_else(|| SourceFormat::detect_from_content(content))
        .map(|f| match f {
            SourceFormat::Nextflow => ImportFormat::Nextflow,
            SourceFormat::Snakemake => ImportFormat::Snakemake,
        })
}

/// Derive a `[workflow] name` for a minimal workflow built from a CFF file.
///
/// A file literally named `CITATION.cff` uses its parent directory name (the
/// conventional pattern: `<project>/CITATION.cff`); any other file uses its
/// stem; the fallback is `workflow`.
fn derive_workflow_name(source_path: &Path) -> String {
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if stem.eq_ignore_ascii_case("citation") {
        if let Some(parent) = source_path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            && !parent.is_empty()
        {
            return parent.to_string();
        }
        return "workflow".to_string();
    }
    if stem.is_empty() {
        "workflow".to_string()
    } else {
        stem.to_string()
    }
}

/// One translation warning in the `import --json` document.
///
/// The transpiler surfaces warnings as free-text strings with no embedded
/// diagnostic code, so the object carries only `message`. A `code` field is
/// deliberately absent rather than invented (no fabricated codes); a consumer
/// can add one when the transpiler grows stable codes.
#[derive(Serialize)]
struct JsonWarning<'a> {
    message: &'a str,
}

/// The `import --json` document: one machine-readable description of a
/// translation. Field order is fixed by declaration here (serde keeps struct
/// field order), so two runs over the same source emit byte-identical JSON.
#[derive(Serialize)]
struct ImportJson<'a> {
    tool: &'static str,
    source: String,
    format: &'static str,
    accepted: bool,
    warnings: Vec<JsonWarning<'a>>,
    toml: &'a str,
}

/// Handle `oxo-flow import` command.
///
/// With `--json`, one machine-readable document is emitted on stdout
/// describing the translation: the tool name, source path, source format,
/// whether every construct was mapped (`accepted`), the ordered list of
/// translation warnings, and the generated TOML. Colored human text is
/// suppressed and the raw TOML is not also dumped — stdout stays a single
/// JSON document. The non-JSON path is byte-identical to before (warnings on
/// stderr, raw TOML on stdout), and the exit code is unchanged in both modes.
pub fn handle_import(
    source_path: &Path,
    from: Option<ImportFormat>,
    output: Option<&Path>,
    into: Option<&Path>,
    json: bool,
) -> Result<()> {
    let source_content = fs::read_to_string(source_path)
        .with_context(|| format!("failed to read source file '{}'", source_path.display()))?;

    let format = match from {
        Some(f) => f,
        None => detect_import_format(source_path, &source_content).ok_or_else(|| {
            anyhow::anyhow!(
                "could not auto-detect workflow format for '{}'; please specify --from nextflow, --from snakemake, or --from cff",
                source_path.display()
            )
        })?,
    };

    let (toml, warnings): (String, Vec<String>) = match format {
        ImportFormat::Cff => {
            let (citation, warnings) = import_cff_with_warnings(&source_content).map_err(|e| {
                anyhow::anyhow!(
                    "failed to import CITATION.cff '{}': {e}",
                    source_path.display()
                )
            })?;
            let rendered = match into {
                Some(existing) => {
                    let existing_content = fs::read_to_string(existing).with_context(|| {
                        format!(
                            "failed to read existing workflow '{}' for --into",
                            existing.display()
                        )
                    })?;
                    WorkflowConfig::parse(&existing_content).with_context(|| {
                        format!(
                            "failed to parse existing workflow '{}' for --into",
                            existing.display()
                        )
                    })?;
                    update_workflow_toml_with_citation(&existing_content, &citation)
                        .map_err(|e| anyhow::anyhow!(e))?
                }
                None => {
                    let name = derive_workflow_name(source_path);
                    render_minimal_workflow_with_citation(&name, &citation)
                        .map_err(|e| anyhow::anyhow!(e))?
                }
            };
            (rendered, warnings)
        }
        ImportFormat::Nextflow | ImportFormat::Snakemake => {
            if into.is_some() {
                anyhow::bail!("--into is only supported when importing CITATION.cff (--from cff)");
            }
            let dsl_format = match format {
                ImportFormat::Nextflow => SourceFormat::Nextflow,
                ImportFormat::Snakemake => SourceFormat::Snakemake,
                ImportFormat::Cff => anyhow::bail!("unreachable CFF in DSL arm"),
            };
            let transpiled = transpile_with_warnings(&source_content, dsl_format)
                .with_context(|| format!("failed to transpile '{}'", source_path.display()))?;
            (transpiled.toml, transpiled.warnings)
        }
    };

    // `--json` (issue #1332): emit ONE machine-readable document on stdout so
    // CI and tooling can consume a structured "what was accepted / what was
    // lost" verdict instead of regexing colored stderr. The human path is
    // skipped entirely (no colored warnings, no raw TOML echo) so stdout stays
    // pure JSON; the exit code semantics are unchanged.
    if json {
        return emit_import_json(source_path, format, &toml, &warnings, output);
    }

    // Translation losses are loud, not silent: a construct the importer could
    // not map is reported on stderr before the workflow is written.
    for warning in &warnings {
        eprintln!("{} {}", "warning:".yellow().bold(), warning);
    }

    // Validate generated workflow TOML with oxo-flow parser
    WorkflowConfig::parse(&toml)
        .with_context(|| "generated workflow failed oxo-flow parse validation")?;

    match output {
        Some(out_path) => {
            // Same "generators never clobber" convention as init
            // (--force) and `report --init-template`: silently overwriting
            // a hand-edited pipeline destroys work with no undo.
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
            fs::write(out_path, &toml)
                .with_context(|| format!("failed to write output to '{}'", out_path.display()))?;
            eprintln!(
                "{} {} {} ({}) -> {}",
                "✓".green().bold(),
                if format == ImportFormat::Cff {
                    "Imported"
                } else {
                    "Transpiled"
                },
                source_path.display(),
                format.name(),
                out_path.display().to_string().cyan()
            );
        }
        None => {
            println!("{toml}");
        }
    }

    Ok(())
}

/// Emit the machine-readable import document (`import --json`, issue #1332).
///
/// Shape (stable, struct-ordered):
///
/// ```json
/// {
///   "tool": "oxo-flow import",
///   "source": "main.nf",
///   "format": "nextflow",
///   "accepted": true,
///   "warnings": [ { "message": "..." } ],
///   "toml": "[[rules]]\n..."
/// }
/// ```
///
/// `accepted` is `warnings.is_empty()`: a warning means a source construct was
/// not mapped faithfully. A consumer that later wants codes can extend the
/// warning object; today the transpiler emits free-text only, so no code is
/// fabricated. When `-o` was given, the file is written exactly as in the
/// human path (same refusal to clobber, same directory creation) — the document
/// is still emitted, so machine consumers need not read the filesystem.
///
/// A CFF import reports `format: "cff"`; `warnings` lists unmapped CFF fields
/// (including unknown author fields) and a non-default `message`, so
/// `accepted` is `true` only when no such content was dropped. `toml` is the
/// rendered workflow either standalone or merged through `--into`.
fn emit_import_json(
    source_path: &Path,
    format: ImportFormat,
    toml: &str,
    warnings: &[String],
    output: Option<&Path>,
) -> Result<()> {
    // Persist the workflow first when `-o` is set: a failure to write is a hard
    // error and must not be masked by a success-looking JSON document.
    if let Some(out_path) = output {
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
        fs::write(out_path, toml)
            .with_context(|| format!("failed to write output to '{}'", out_path.display()))?;
    }

    let document = ImportJson {
        tool: "oxo-flow import",
        source: source_path.display().to_string(),
        format: format.name(),
        accepted: warnings.is_empty(),
        warnings: warnings
            .iter()
            .map(|message| JsonWarning {
                message: message.as_str(),
            })
            .collect(),
        toml,
    };
    println!("{}", serde_json::to_string_pretty(&document)?);
    Ok(())
}
