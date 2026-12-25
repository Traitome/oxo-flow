use anyhow::{Context, Result};
use colored::Colorize;
use std::path::{Path, PathBuf};

use crate::commands::print_banner;

pub fn init_command(name: String, dir: Option<PathBuf>, force: bool, agent: bool) -> Result<()> {
    print_banner();

    // Validate project name: must be non-empty and a valid identifier
    if name.trim().is_empty() {
        anyhow::bail!(
            "project name must not be empty. Provide a name, e.g.:\n  oxo-flow init my-pipeline"
        );
    }
    // Reject names that are only whitespace or contain path separators
    if name.contains('/') || name.contains('\\') {
        anyhow::bail!(
            "project name '{}' must not contain path separators. Use a simple name, e.g.: my-pipeline",
            name
        );
    }
    // The name is spliced into the generated workflow TOML as
    // `name = "{name}"` — a quote or control character would produce an
    // unparseable file, so reject it up front.
    if name.contains('"') || name.chars().any(char::is_control) {
        anyhow::bail!(
            "project name '{}' must not contain quotes or control characters",
            name
        );
    }

    let project_dir = dir.unwrap_or_else(|| PathBuf::from(&name));

    let workflow_path = project_dir.join(format!("{name}.oxoflow"));
    // Never clobber a user's edits: an existing workflow file aborts the
    // init unless --force says otherwise. The other starter files below
    // are only written when absent, so a re-init can never destroy work.
    if workflow_path.exists() && !force {
        anyhow::bail!(
            "workflow file '{}' already exists. Re-run with --force to overwrite it \
             (its current contents will be lost), or pick another name.",
            workflow_path.display()
        );
    }
    if project_dir.exists() && !force {
        eprintln!(
            "{} Directory '{}' already exists. Existing files are kept.",
            "Warning:".bold().yellow(),
            project_dir.display()
        );
    }

    std::fs::create_dir_all(&project_dir)?;

    let workflow_content = format!(
        r#"[workflow]
name = "{name}"
version = "0.1.0"
description = "A new oxo-flow pipeline"
author = ""

# Variables defined in [config] are interpolated as {{config.key}}
[config]
sample_name = "example"
greeting = "Hello from oxo-flow!"

[defaults]
threads = 1
memory = "1G"

# ── Rules ──────────────────────────────────────────────────────────────────
# Each rule is a single processing step with inputs, outputs, and a shell command.
#
# Shell template reference:
#   {{input[0]}}    — first input file    {{input}}  — all inputs (space-joined)
#   {{output[0]}}   — first output file   {{output}} — all outputs
#   {{threads}}     — CPU thread count    {{memory}} — memory limit
#   {{config.key}}  — config variable     {{sample}} — wildcard value

[[rules]]
name = "hello_world"
description = "A minimal rule that writes a greeting"
output = ["results/{{config.sample_name}}_output.txt"]
# NOTE: the value is passed via the environment rather than spliced into the
# shell string so values containing quotes or apostrophes stay shell-safe.
# Pass `--arg greeting=...` at run time to override the default.
envvars = {{ GREETING = "{{config.greeting}}" }}
shell = "echo \"$GREETING\" > {{output[0]}}"

# ── Adding a second rule with a dependency ─────────────────────────────────
# Uncomment the block below to create a two-step pipeline:
#
# [[rules]]
# name = "process_results"
# description = "Transform the output from hello_world"
# input = ["results/{{config.sample_name}}_output.txt"]
# output = ["results/final_report.txt"]
# shell = "wc -l {{input[0]}} > {{output[0]}}"
# [rules.environment]
# conda = "envs/example.yaml"
"#
    );

    std::fs::write(&workflow_path, workflow_content)?;

    // Create additional directories
    let envs_dir = project_dir.join("envs");
    let scripts_dir = project_dir.join("scripts");
    let data_dir = project_dir.join("data");
    let results_dir = project_dir.join("results");
    std::fs::create_dir_all(&envs_dir)?;
    std::fs::create_dir_all(&scripts_dir)?;
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&results_dir)?;

    // Create initial input file
    let input_path = data_dir.join("input.txt");
    if !input_path.exists() {
        std::fs::write(&input_path, "This is your starting input data.\n")?;
    }

    // Create starter environment file with China mirror channels
    let env_content = "\
# Example Conda environment specification
# For users in China, uncomment the mirror channels below for faster downloads
name: example-env
channels:
  # - https://mirrors.tuna.tsinghua.edu.cn/anaconda/cloud/bioconda
  # - https://mirrors.tuna.tsinghua.edu.cn/anaconda/cloud/conda-forge
  - bioconda
  - conda-forge
  - defaults
dependencies:
  - fastp=0.24.0
  - samtools=1.20
";
    let env_path = envs_dir.join("example.yaml");
    if !env_path.exists() {
        std::fs::write(&env_path, env_content)?;
    }

    // Create starter script
    let script_content = "\
#!/bin/bash
# Example helper script
echo \"Running helper script for $1\"
";
    let script_path = scripts_dir.join("example.sh");
    if !script_path.exists() {
        std::fs::write(&script_path, script_content)?;
    }

    // Create a .gitignore with common bioinformatics patterns
    let gitignore_content = "\
# Alignment files
*.bam
*.bam.bai
*.cram
*.cram.crai
*.sam

# Variant files
*.vcf.gz
*.vcf.gz.tbi
*.bcf

# Index files
*.fai
*.dict

# Workflow outputs
logs/
results/
benchmarks/

# oxo-flow internals
.oxo-flow/
.oxo-flow-cache/

# OS files
.DS_Store
Thumbs.db
";
    let gitignore_path = project_dir.join(".gitignore");
    if !gitignore_path.exists() {
        std::fs::write(&gitignore_path, gitignore_content)?;
    }

    // Agent docs are scaffolded only on request: AGENTS.md is an editable
    // project file, so init never overwrites it (no force here) even when
    // --force refreshed the workflow itself.
    if agent {
        if !crate::commands::is_quiet() {
            eprintln!(
                "\n  {} Scaffolding agent docs (AGENTS.md, CLAUDE.md, SKILL.md):",
                "Agent docs:".bold().cyan()
            );
        }
        crate::commands::agent_docs::write_agent_docs(&project_dir, false, Some(&name))?;
    }

    // --quiet omits the scaffold listing and next steps
    // (docs/commands/init.md); the created files are the command's result.
    if crate::commands::is_quiet() {
        return Ok(());
    }

    eprintln!(
        "{} Created new project at {}",
        "✓".green().bold(),
        project_dir.display()
    );
    // List every file the scaffold actually created (the starter
    // data/input.txt was omitted, so `init` appeared to skip it).
    eprintln!("  {}", workflow_path.display());
    eprintln!("  {}/example.yaml", envs_dir.display());
    eprintln!("  {}/example.sh", scripts_dir.display());
    eprintln!("  {}", input_path.display());
    eprintln!("  {}", gitignore_path.display());

    eprintln!(
        "\n  {} To run your first workflow:",
        "Next steps:".bold().cyan()
    );
    eprintln!("    cd {}", project_dir.display());
    eprintln!(
        "    oxo-flow run {}",
        workflow_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workflow.oxoflow")
    );

    Ok(())
}

// ---------------------------------------------------------------------------
// Gallery / template helpers
// ---------------------------------------------------------------------------

/// The workflow gallery embedded at build time — `template` works from an
/// installed binary, not only inside a repository checkout (issue #76).
///
/// The canonical source stays `examples/gallery/*.oxoflow`; this crate
/// mirrors it under `templates/` because `cargo package`/`cargo publish`
/// can only bundle files inside the crate root (the mirror is what makes
/// the gallery work from installed crates.io releases). A unit test guards
/// stems and content against the canonical directory, so drift fails CI.
const EMBEDDED_GALLERY: &[(&str, &str)] = &[
    (
        "01_hello_world",
        include_str!("../../templates/01_hello_world.oxoflow"),
    ),
    (
        "02_file_pipeline",
        include_str!("../../templates/02_file_pipeline.oxoflow"),
    ),
    (
        "03_parallel_samples",
        include_str!("../../templates/03_parallel_samples.oxoflow"),
    ),
    (
        "04_scatter_gather",
        include_str!("../../templates/04_scatter_gather.oxoflow"),
    ),
    (
        "05_conda_environments",
        include_str!("../../templates/05_conda_environments.oxoflow"),
    ),
    (
        "06_rnaseq_quantification",
        include_str!("../../templates/06_rnaseq_quantification.oxoflow"),
    ),
    (
        "07_wgs_germline",
        include_str!("../../templates/07_wgs_germline.oxoflow"),
    ),
    (
        "08_multiomics_integration",
        include_str!("../../templates/08_multiomics_integration.oxoflow"),
    ),
    (
        "09_single_cell_rnaseq",
        include_str!("../../templates/09_single_cell_rnaseq.oxoflow"),
    ),
    (
        "10_transform_operator",
        include_str!("../../templates/10_transform_operator.oxoflow"),
    ),
    (
        "11_conditional_workflow",
        include_str!("../../templates/11_conditional_workflow.oxoflow"),
    ),
    (
        "12_cohort_analysis",
        include_str!("../../templates/12_cohort_analysis.oxoflow"),
    ),
    (
        "13_simple_variant_calling",
        include_str!("../../templates/13_simple_variant_calling.oxoflow"),
    ),
    (
        "14_paired_experiment_control",
        include_str!("../../templates/14_paired_experiment_control.oxoflow"),
    ),
    (
        "15_paired_experiment_control_pairs",
        include_str!("../../templates/15_paired_experiment_control_pairs.oxoflow"),
    ),
    (
        "16_16s_qiime2_amplicon",
        include_str!("../../templates/16_16s_qiime2_amplicon.oxoflow"),
    ),
    (
        "17_typed_variant_calling",
        include_str!("../../templates/17_typed_variant_calling.oxoflow"),
    ),
];

/// Auxiliary files (scripts, report templates) referenced by gallery
/// workflows, embedded with the same include_str! mirroring so `template`
/// copies them next to the generated workflow. Keys are gallery-relative
/// paths — the canonical sources in `examples/gallery/` (the drift-guard
/// test compares both lists and contents against that directory).
const EMBEDDED_GALLERY_AUX: &[(&str, &str)] = &[
    (
        "scripts/_gallery_common.py",
        include_str!("../../templates/aux/scripts/_gallery_common.py"),
    ),
    (
        "scripts/report.py",
        include_str!("../../templates/aux/scripts/report.py"),
    ),
    (
        "scripts/generate_report.py",
        include_str!("../../templates/aux/scripts/generate_report.py"),
    ),
    (
        "scripts/seurat_analysis.R",
        include_str!("../../templates/aux/scripts/seurat_analysis.R"),
    ),
    (
        "templates/sc_report.Rmd",
        include_str!("../../templates/aux/templates/sc_report.Rmd"),
    ),
    // Environment YAMLs referenced by `conda = "envs/..."` in templates
    // 04-15 — without these the generated workflows fail out of the box.
    (
        "envs/alignment.yaml",
        include_str!("../../templates/aux/envs/alignment.yaml"),
    ),
    (
        "envs/analysis.yaml",
        include_str!("../../templates/aux/envs/analysis.yaml"),
    ),
    (
        "envs/bismark.yaml",
        include_str!("../../templates/aux/envs/bismark.yaml"),
    ),
    (
        "envs/bwa_mem2.yaml",
        include_str!("../../templates/aux/envs/bwa_mem2.yaml"),
    ),
    (
        "envs/bwa.yaml",
        include_str!("../../templates/aux/envs/bwa.yaml"),
    ),
    (
        "envs/fastp.yaml",
        include_str!("../../templates/aux/envs/fastp.yaml"),
    ),
    (
        "envs/fastqc.yaml",
        include_str!("../../templates/aux/envs/fastqc.yaml"),
    ),
    (
        "envs/gatk.yaml",
        include_str!("../../templates/aux/envs/gatk.yaml"),
    ),
    (
        "envs/mosdepth.yaml",
        include_str!("../../templates/aux/envs/mosdepth.yaml"),
    ),
    (
        "envs/multiqc.yaml",
        include_str!("../../templates/aux/envs/multiqc.yaml"),
    ),
    (
        "envs/qc.yaml",
        include_str!("../../templates/aux/envs/qc.yaml"),
    ),
    (
        "envs/report.yaml",
        include_str!("../../templates/aux/envs/report.yaml"),
    ),
    (
        "envs/rmarkdown.yaml",
        include_str!("../../templates/aux/envs/rmarkdown.yaml"),
    ),
    (
        "envs/samtools.yaml",
        include_str!("../../templates/aux/envs/samtools.yaml"),
    ),
    (
        "envs/seurat.yaml",
        include_str!("../../templates/aux/envs/seurat.yaml"),
    ),
    (
        "envs/star.yaml",
        include_str!("../../templates/aux/envs/star.yaml"),
    ),
    (
        "envs/subread.yaml",
        include_str!("../../templates/aux/envs/subread.yaml"),
    ),
    (
        "envs/venv-requirements.txt",
        include_str!("../../templates/aux/envs/venv-requirements.txt"),
    ),
    (
        "envs/vep.yaml",
        include_str!("../../templates/aux/envs/vep.yaml"),
    ),
];

/// Which templates reference which auxiliary files (by template stem).
/// One entry per template — scripts/report templates and `conda = "envs/..."`
/// environment files are merged into a single list.
const TEMPLATE_AUX_FILES: &[(&str, &[&str])] = &[
    ("04_scatter_gather", &["envs/gatk.yaml"]),
    (
        "05_conda_environments",
        &[
            "envs/qc.yaml",
            "envs/analysis.yaml",
            "envs/venv-requirements.txt",
        ],
    ),
    (
        "06_rnaseq_quantification",
        &[
            "envs/fastp.yaml",
            "envs/multiqc.yaml",
            "envs/samtools.yaml",
            "envs/star.yaml",
            "envs/subread.yaml",
        ],
    ),
    (
        "07_wgs_germline",
        &["envs/alignment.yaml", "envs/fastp.yaml", "envs/vep.yaml"],
    ),
    (
        "08_multiomics_integration",
        &[
            "envs/alignment.yaml",
            "envs/bismark.yaml",
            "envs/star.yaml",
            "envs/subread.yaml",
        ],
    ),
    (
        "09_single_cell_rnaseq",
        &[
            "scripts/seurat_analysis.R",
            "templates/sc_report.Rmd",
            "envs/rmarkdown.yaml",
            "envs/seurat.yaml",
        ],
    ),
    (
        "10_transform_operator",
        &["envs/gatk.yaml", "envs/samtools.yaml"],
    ),
    (
        "11_conditional_workflow",
        &[
            "scripts/report.py",
            "envs/bwa.yaml",
            "envs/fastqc.yaml",
            "envs/gatk.yaml",
            "envs/mosdepth.yaml",
            "envs/report.yaml",
            "envs/vep.yaml",
        ],
    ),
    (
        "12_cohort_analysis",
        &[
            "envs/bwa_mem2.yaml",
            "envs/fastp.yaml",
            "envs/gatk.yaml",
            "envs/multiqc.yaml",
        ],
    ),
    (
        "13_simple_variant_calling",
        &["envs/alignment.yaml", "envs/fastp.yaml", "envs/qc.yaml"],
    ),
    (
        "14_paired_experiment_control",
        &[
            "scripts/generate_report.py",
            "envs/bwa_mem2.yaml",
            "envs/fastp.yaml",
            "envs/gatk.yaml",
            "envs/report.yaml",
            "envs/vep.yaml",
        ],
    ),
    (
        "15_paired_experiment_control_pairs",
        &[
            "scripts/generate_report.py",
            "envs/bwa_mem2.yaml",
            "envs/fastp.yaml",
            "envs/gatk.yaml",
            "envs/report.yaml",
            "envs/vep.yaml",
        ],
    ),
    (
        "17_typed_variant_calling",
        &["envs/alignment.yaml", "envs/fastp.yaml", "envs/qc.yaml"],
    ),
];

/// Match an embedded template by its exact stem (`03_parallel_samples`) or
/// its descriptive name — the stem without the numeric prefix
/// (`parallel_samples`, the workflow name the generated file gets).
///
/// Partial suffixes are NOT aliases (issue #1707): `rnaseq` used to match
/// `09_single_cell_rnaseq` simply because that stem ends with `_rnaseq`.
/// An unknown name now gets nearest-name suggestions instead.
fn find_embedded_template<'a>(
    gallery: &'a [(&'a str, &'a str)],
    template_name: &str,
) -> Option<(&'a str, &'a str)> {
    gallery
        .iter()
        .copied()
        .find(|(stem, _)| *stem == template_name)
        .or_else(|| {
            gallery
                .iter()
                .copied()
                .find(|(stem, _)| descriptive_name_from_stem(stem) == template_name)
        })
}

/// Canonical stems that plausibly answer a mistyped `template <NAME>`
/// (issue #1707), mirroring the `debug -r` typo convention: names whose
/// descriptive name (or full stem, for a numeric prefix like `09`)
/// contains the query rank first, then names within a three-edit distance.
/// At most `limit` stems are returned, sorted within each tier.
fn suggest_templates(gallery: &[(&str, &str)], template_name: &str, limit: usize) -> Vec<String> {
    const MAX_EDIT_DISTANCE: usize = 3;
    let query = template_name.to_ascii_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut containing: Vec<&str> = Vec::new();
    let mut near: Vec<(usize, &str)> = Vec::new();
    for (stem, _) in gallery {
        let descriptive = descriptive_name_from_stem(stem).to_ascii_lowercase();
        let stem_lower = stem.to_ascii_lowercase();
        // Single-character queries match almost every name — not a hint.
        let contains =
            query.len() >= 2 && (descriptive.contains(&query) || stem_lower.contains(&query));
        if contains {
            containing.push(stem);
            continue;
        }
        // Compare against both the descriptive name and the full stem so a
        // mistyped numeric prefix (`03_paralel_samples`) still finds its
        // canonical stem.
        let distance =
            oxo_flow_core::config::edit_distance(&query, &descriptive, MAX_EDIT_DISTANCE).min(
                oxo_flow_core::config::edit_distance(&query, &stem_lower, MAX_EDIT_DISTANCE),
            );
        if distance <= MAX_EDIT_DISTANCE {
            near.push((distance, stem));
        }
    }
    containing.sort_unstable();
    containing.truncate(limit);
    near.sort_unstable();
    near.truncate(limit.saturating_sub(containing.len()));
    containing
        .into_iter()
        .chain(near.into_iter().map(|(_, stem)| stem))
        .map(str::to_string)
        .collect()
}

/// Extract a display title and one-line description from the leading comments
/// of a `.oxoflow` template file.
fn parse_template_header(content: &str) -> (String, String) {
    let mut title = String::new();
    let mut description = String::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('#') {
            break;
        }
        let comment = trimmed.trim_start_matches('#').trim();
        if comment.is_empty() {
            continue;
        }
        if title.is_empty() {
            title = comment.to_string();
        } else if description.is_empty() {
            description = comment.to_string();
        } else {
            break; // only need first two meaningful comment lines
        }
    }

    (title, description)
}

/// Replace the first `name = "..."` (the workflow name field) with `new_name`.
fn substitute_workflow_name(content: &str, new_name: &str) -> String {
    let marker = "name = \"";
    if let Some(start) = content.find(marker) {
        let after_equals = start + marker.len();
        if let Some(end) = content[after_equals..].find('"') {
            let mut result = content[..start].to_string();
            result.push_str(&format!("name = \"{}\"", new_name));
            result.push_str(&content[after_equals + end + 1..]);
            return result;
        }
    }
    content.to_string()
}

/// Derive a "descriptive name" from the file stem by stripping a leading
/// `XX_` number prefix (e.g. `01_hello_world` -> `hello_world`). Only a
/// non-empty all-digit prefix counts as numeric — a stem such as
/// `foo_bar` keeps its full name rather than aliasing to `bar`.
fn descriptive_name_from_stem(stem: &str) -> String {
    match stem.split_once('_') {
        Some((prefix, rest))
            if !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit()) =>
        {
            rest.to_string()
        }
        _ => stem.to_string(),
    }
}

// ---------------------------------------------------------------------------
// List all available templates
// ---------------------------------------------------------------------------

fn list_templates() -> Result<()> {
    let mut entries: Vec<(&str, String, String)> = EMBEDDED_GALLERY
        .iter()
        .map(|(stem, content)| {
            let (mut title, mut description) = parse_template_header(content);
            // Gallery files that open directly with prose (no `NN — Title`
            // heading, e.g. stamped fixtures whose bytes are frozen) get a
            // consistent `NN — <first sentence>` heading so every template
            // entry aligns cleanly.
            if !title.is_empty()
                && !title.contains('—')
                && let Some((prefix, _)) = stem.split_once('_')
                && prefix.chars().all(|c| c.is_ascii_digit())
            {
                let (lead, rest) = match title.split_once(". ") {
                    Some((first, tail)) => (first.trim().to_string(), tail.trim().to_string()),
                    None => (title.clone(), String::new()),
                };
                if !rest.is_empty() {
                    description = if description.is_empty() {
                        rest
                    } else {
                        format!("{rest} {description}")
                    };
                }
                title = format!("{prefix} — {lead}");
            }
            (*stem, title, description)
        })
        .collect();

    entries.sort_by(|a, b| a.0.cmp(b.0));

    eprintln!();
    eprintln!("{}", "Available templates:".bold().cyan());
    eprintln!();

    for (stem, title, description) in &entries {
        if !title.is_empty() {
            eprintln!("  {}  {}", stem.bold(), title.dimmed());
        } else {
            eprintln!("  {}", stem.bold());
        }
        if !description.is_empty() {
            eprintln!("      {}", description.dimmed());
        }
        eprintln!();
    }

    eprintln!(
        "{}  {} <NAME>  to generate a workflow from a template.",
        "Usage:".bold(),
        "oxo-flow template".bold().cyan()
    );
    eprintln!();

    Ok(())
}

// ---------------------------------------------------------------------------
// Apply a single template (copy + name substitution)
// ---------------------------------------------------------------------------

/// Copy the auxiliary files (scripts/report templates) a template
/// references next to the generated workflow. Returns the copied
/// gallery-relative paths. An existing file is only left untouched when
/// its content matches the embedded copy, so generating two templates that
/// share a script into the same directory stays safe.
fn copy_template_aux(template_stem: &str, dest_dir: &Path) -> Result<Vec<String>> {
    let Some((_, aux_files)) = TEMPLATE_AUX_FILES
        .iter()
        .find(|(stem, _)| *stem == template_stem)
    else {
        return Ok(Vec::new());
    };
    let mut copied = Vec::new();
    for rel_path in *aux_files {
        let (_, content) = EMBEDDED_GALLERY_AUX
            .iter()
            .find(|(path, _)| path == rel_path)
            .ok_or_else(|| anyhow::anyhow!("embedded aux file {rel_path} not found"))?;
        let dest = dest_dir.join(rel_path);
        if dest.exists() {
            let existing = std::fs::read_to_string(&dest)
                .with_context(|| format!("cannot read {}", dest.display()))?;
            if existing != *content {
                anyhow::bail!(
                    "{} already exists and differs from the template's copy — \
                     remove it or choose a different output location",
                    dest.display()
                );
            }
            copied.push(rel_path.to_string());
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        std::fs::write(&dest, content)
            .with_context(|| format!("cannot write {}", dest.display()))?;
        copied.push(rel_path.to_string());
    }
    Ok(copied)
}

fn apply_template(template_name: &str, output: Option<PathBuf>) -> Result<()> {
    let (template_stem, content) = match find_embedded_template(EMBEDDED_GALLERY, template_name) {
        Some(found) => found,
        None => {
            let suggestions = suggest_templates(EMBEDDED_GALLERY, template_name, 5);
            if suggestions.is_empty() {
                anyhow::bail!(
                    "template '{}' not found.\n  \
                     Use 'oxo-flow template' to list available templates.",
                    template_name
                );
            }
            anyhow::bail!(
                "template '{}' not found — did you mean: {}?\n  \
                 Use 'oxo-flow template' to list available templates.",
                template_name,
                suggestions.join(", ")
            );
        }
    };

    // Derive the new workflow name from the file stem (strip number prefix)
    let new_name = descriptive_name_from_stem(template_stem);

    // Substitute the `name` field
    let new_content = substitute_workflow_name(content, &new_name);

    // Write to specified output path, or current directory with template name.
    // A trailing slash (or backslash) is an explicit directory intent, even
    // when the directory does not exist yet.
    let output_path = match output {
        Some(p) => {
            let lossy = p.to_string_lossy();
            if p.is_dir() || lossy.ends_with('/') || lossy.ends_with('\\') {
                p.join(format!("{}.oxoflow", new_name))
            } else {
                p
            }
        }
        None => std::env::current_dir()
            .context("cannot determine current directory")?
            .join(format!("{}.oxoflow", new_name)),
    };

    if output_path.exists() {
        anyhow::bail!(
            "{} already exists.\n  \
             Remove it first or choose a different name.",
            output_path.display()
        );
    }

    // Create the destination directory when it does not exist yet (covers
    // both `-o projects/new/` and `-o projects/new.oxoflow`).
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }

    std::fs::write(&output_path, new_content)
        .with_context(|| format!("cannot write {}", output_path.display()))?;

    let copied_aux =
        copy_template_aux(template_stem, output_path.parent().unwrap_or(Path::new("")))
            .with_context(|| format!("cannot copy auxiliary files for template {template_stem}"))?;

    eprintln!();
    eprintln!(
        "{} Created workflow from template: {}",
        "\u{2713}".green().bold(),
        template_stem
    );
    eprintln!("  {}", output_path.display());
    for rel in copied_aux {
        eprintln!("  {}", rel.dimmed());
    }
    eprintln!();
    eprintln!("{}  To run this workflow:", "Next steps:".bold().cyan());
    eprintln!("    oxo-flow run {}", output_path.display());
    eprintln!();

    Ok(())
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// AI-generation knobs for `template --ai`, resolved from CLI flags over
/// the `[ai]` config (see [`crate::commands::ai_template::generate_workflow`]).
pub struct TemplateAiOptions {
    pub max_retries: Option<u32>,
    pub team_profile: Option<oxo_flow_ai::agent::team::TeamProfile>,
    pub attempts: u32,
    /// Arm C contract feedback (issue #1315): when set, the generation
    /// validator additionally feeds BioTypes (`TYPE-*`), scientific preflight
    /// (`SCI-*`), and deep check (`D00*`) findings back to the model. Opt-in;
    /// unset preserves the syntax/structural-only Arm B behavior.
    pub contract_feedback: bool,
}

pub async fn template_command(
    name: Option<String>,
    output: Option<PathBuf>,
    ai: bool,
    force: bool,
    from_url: Vec<String>,
    from_file: Vec<PathBuf>,
    options: TemplateAiOptions,
) -> Result<()> {
    print_banner();

    // AI-powered generation
    if ai {
        let intent = name.ok_or_else(|| {
            anyhow::anyhow!(
                "AI template generation requires a description.\n\
                 Example: oxo-flow template \"RNA-seq with STAR\" --ai"
            )
        })?;

        // Provider resolution happens inside generate_workflow from the
        // resolved config chain (`AiRuntime::new`), not here from the
        // environment — a workflow-less generation still honors the
        // global/project/env precedence, and an unresolvable provider
        // surfaces the structured degraded-mode reason (RB-14).
        //
        // `options.team_profile` (CLI flag) wins over `[ai] team_profile` —
        // the resolved-config value is merged inside generate_workflow from
        // the config chain.
        let team_profile = options.team_profile;

        crate::commands::ai_template::generate_workflow(
            &intent,
            &from_url,
            &from_file,
            output,
            force,
            options.max_retries,
            team_profile,
            options.attempts,
            options.contract_feedback,
        )
        .await?;
        return Ok(());
    }

    match name {
        None => list_templates(),
        Some(template_name) => apply_template(&template_name, output),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn embedded() -> Vec<(String, String)> {
        EMBEDDED_GALLERY
            .iter()
            .map(|(stem, content)| (stem.to_string(), content.to_string()))
            .collect()
    }

    #[test]
    fn embedded_gallery_is_non_empty_and_valid() {
        assert!(
            !EMBEDDED_GALLERY.is_empty(),
            "the gallery must ship inside the binary"
        );
        for (stem, content) in EMBEDDED_GALLERY {
            assert!(
                content.contains("[workflow]"),
                "embedded template {stem} has no [workflow] section"
            );
            assert!(
                !parse_template_header(content).0.is_empty(),
                "embedded template {stem} has no title comment"
            );
        }
    }

    #[test]
    fn embedded_gallery_matches_disk_gallery() {
        // Drift guard: the embedded gallery must stay in sync with
        // examples/gallery/ (the canonical source the docs and tests use).
        let disk_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("examples")
            .join("gallery");
        let mut disk_stems: Vec<String> = std::fs::read_dir(&disk_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "oxoflow"))
            .map(|p| {
                p.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string()
            })
            .collect();
        disk_stems.sort();

        let mut embedded_stems: Vec<String> = EMBEDDED_GALLERY
            .iter()
            .map(|(s, _)| s.to_string())
            .collect();
        embedded_stems.sort();

        assert_eq!(
            embedded_stems, disk_stems,
            "embedded gallery diverged from examples/gallery/ — add or remove \
             include_str! entries in EMBEDDED_GALLERY"
        );

        // Same content check: a rebuilt binary serves the same files.
        for (stem, content) in embedded() {
            let disk = std::fs::read_to_string(disk_dir.join(format!("{stem}.oxoflow"))).unwrap();
            assert_eq!(content, disk, "embedded content for {stem} diverged");
        }

        // Auxiliary files (scripts/, templates/) must stay in sync too —
        // comparing the full sorted (path, content) lists covers both
        // additions/removals and content drift.
        let mut disk_aux: Vec<(String, String)> = Vec::new();
        for sub in ["scripts", "templates", "envs"] {
            let sub_dir = disk_dir.join(sub);
            if !sub_dir.is_dir() {
                continue;
            }
            for entry in std::fs::read_dir(&sub_dir).unwrap().filter_map(|e| e.ok()) {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let rel = format!("{sub}/{}", path.file_name().unwrap().to_string_lossy());
                disk_aux.push((rel, std::fs::read_to_string(&path).unwrap()));
            }
        }
        disk_aux.sort();
        let mut embedded_aux: Vec<(String, String)> = EMBEDDED_GALLERY_AUX
            .iter()
            .map(|(path, content)| (path.to_string(), content.to_string()))
            .collect();
        embedded_aux.sort();
        assert_eq!(
            embedded_aux, disk_aux,
            "embedded aux files diverged from examples/gallery/scripts, \
             examples/gallery/templates and examples/gallery/envs — update \
             EMBEDDED_GALLERY_AUX and crates/oxo-flow-cli/templates/aux/"
        );
    }

    #[test]
    fn apply_template_copies_aux_files() {
        let dir = tempfile::tempdir().unwrap();

        apply_template("09_single_cell_rnaseq", Some(dir.path().to_path_buf())).unwrap();
        assert!(dir.path().join("scripts/seurat_analysis.R").exists());
        assert!(dir.path().join("templates/sc_report.Rmd").exists());
        assert!(dir.path().join("envs/seurat.yaml").exists());

        apply_template(
            "14_paired_experiment_control",
            Some(dir.path().to_path_buf()),
        )
        .unwrap();
        assert!(dir.path().join("scripts/generate_report.py").exists());
        assert!(dir.path().join("envs/vep.yaml").exists());

        // 15 shares scripts/generate_report.py with 14: re-writing the same
        // content must succeed, not bail.
        apply_template(
            "15_paired_experiment_control_pairs",
            Some(dir.path().to_path_buf()),
        )
        .unwrap();

        // Templates without aux files copy nothing extra.
        apply_template("01_hello_world", Some(dir.path().to_path_buf())).unwrap();
    }

    #[test]
    fn apply_template_treats_trailing_slash_output_as_directory() {
        // `-o projects/pipeline/` (nonexistent, trailing slash) must be
        // treated as a directory intent, not as a literal file path.
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("projects").join("new-pipeline");
        let out = format!("{}/", target.to_string_lossy());
        apply_template("01_hello_world", Some(PathBuf::from(out))).unwrap();
        let workflows: Vec<_> = std::fs::read_dir(&target)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "oxoflow"))
            .collect();
        assert_eq!(
            workflows.len(),
            1,
            "trailing-slash output must contain exactly one generated workflow"
        );
    }

    #[test]
    fn apply_template_embedded_matches_by_stem_and_descriptive_name() {
        // Exact stem or the stem's descriptive name (numeric prefix
        // stripped) — never a partial suffix (issue #1707).
        let gallery: Vec<(&str, &str)> = EMBEDDED_GALLERY.iter().map(|(s, c)| (*s, *c)).collect();
        let exact = find_embedded_template(&gallery, "03_parallel_samples");
        assert_eq!(exact.unwrap().0, "03_parallel_samples");
        let by_descriptive = find_embedded_template(&gallery, "parallel_samples");
        assert_eq!(by_descriptive.unwrap().0, "03_parallel_samples");
        let descriptive = find_embedded_template(&gallery, "single_cell_rnaseq");
        assert_eq!(descriptive.unwrap().0, "09_single_cell_rnaseq");
        assert!(find_embedded_template(&gallery, "no_such_template").is_none());
        // `rnaseq` is a tail of TWO stems, not a descriptive name: it must
        // not silently resolve to `09_single_cell_rnaseq` any more.
        assert!(find_embedded_template(&gallery, "rnaseq").is_none());
        assert!(find_embedded_template(&gallery, "quantification").is_none());
    }

    #[test]
    fn suggest_templates_names_near_misses_and_numeric_prefixes() {
        // `rnaseq` appears in two descriptive names — both are offered.
        let rnaseq = suggest_templates(EMBEDDED_GALLERY, "rnaseq", 5);
        assert_eq!(
            rnaseq,
            vec!["06_rnaseq_quantification", "09_single_cell_rnaseq"]
        );
        // A numeric prefix prefix-matches exactly the stem that carries it.
        assert_eq!(
            suggest_templates(EMBEDDED_GALLERY, "09", 5),
            vec!["09_single_cell_rnaseq"]
        );
        // A typo within three edits of a descriptive name is offered.
        let typo = suggest_templates(EMBEDDED_GALLERY, "paralel_samples", 5);
        assert!(
            typo.contains(&"03_parallel_samples".to_string()),
            "{typo:?}"
        );
        // A mistyped numeric prefix still finds the canonical stem.
        let prefixed_typo = suggest_templates(EMBEDDED_GALLERY, "03_paralel_samples", 5);
        assert!(
            prefixed_typo.contains(&"03_parallel_samples".to_string()),
            "{prefixed_typo:?}"
        );
        // Only a numeric prefix is stripped as a descriptive name.
        assert_eq!(
            descriptive_name_from_stem("03_parallel_samples"),
            "parallel_samples"
        );
        assert_eq!(descriptive_name_from_stem("hello_world"), "hello_world");
        // Nothing close: no suggestions rather than a flood.
        assert!(suggest_templates(EMBEDDED_GALLERY, "zzzzzz", 5).is_empty());
        // The limit holds across both tiers.
        assert!(suggest_templates(EMBEDDED_GALLERY, "a", 5).is_empty());
        assert!(suggest_templates(EMBEDDED_GALLERY, "variant", 1).len() <= 1);
    }
}
