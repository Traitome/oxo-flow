//! Logic for output-related subcommands: graph, report, diff, export.

use crate::commands::{print_banner, resolve_workflow};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use clap::ValueEnum;
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::{MetroGranularity, WorkflowDag};
use oxo_flow_core::executor::CheckpointState;
use oxo_flow_core::report::{Report, ReportContent, ReportSection, TemplateEngine};
use oxo_flow_core::resource_ledger::{
    LedgerTotals, RawSchedulerTotals, ResourceSource, TotalsSample, build_resource_ledger,
    executed_rule_names, totals_from_samples,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Output format for the `graph` subcommand.
///
/// `metro` additionally takes `--granularity`; every other format renders
/// the template DAG as-is (use `--expanded` for the runtime DAG).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum GraphFormat {
    /// Terminal ASCII DAG with level grouping and metrics box.
    Ascii,
    /// Graphviz digraph (machine-consumable).
    Dot,
    /// Graphviz digraph grouped into level clusters.
    DotClustered,
    /// Indented dependency tree.
    Tree,
    /// Standard Mermaid `graph LR` (GitHub/VS Code/MkDocs).
    Mermaid,
    /// nf-metro transit map (`%%metro` line/section directives).
    Metro,
}

/// Station granularity for the `metro` graph format.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum MetroArg {
    /// Every rule is one station (default).
    #[default]
    Rule,
    /// Rules chain-connected within a section and driven by the same tool
    /// collapse into tool-named stations (the nf-core idiom:
    /// `samtools sort`/`samtools index` → one "SAMtools" stop).
    Process,
    /// One station per module section: the publication/overview tier —
    /// a compact module-level transit map (each section becomes a
    /// station, colored by its dominant stage line).
    Module,
}

impl From<MetroArg> for MetroGranularity {
    fn from(arg: MetroArg) -> Self {
        match arg {
            MetroArg::Rule => MetroGranularity::Rule,
            MetroArg::Process => MetroGranularity::Process,
            MetroArg::Module => MetroGranularity::Module,
        }
    }
}

pub fn handle_graph(
    workflow: PathBuf,
    format: GraphFormat,
    output: Option<PathBuf>,
    expanded: bool,
    granularity: Option<MetroArg>,
    json: bool,
) -> Result<()> {
    // `--granularity` is a metro-only zoom. A non-metro format silently
    // ignoring it would look like the zoom applied, so fail fast before
    // the workflow is even parsed. The value's spelling comes from clap
    // itself (single source of truth for the allowed values).
    if let Some(level) = granularity
        && format != GraphFormat::Metro
    {
        let level = clap::ValueEnum::to_possible_value(&level).expect("ValueEnum value");
        anyhow::bail!(
            "--granularity '{}' only applies to the metro format; pass -f metro or drop the option",
            level.get_name()
        );
    }
    // `--json` is a document, not a diagram: combining it with an explicit
    // `-f <diagram>` (or a metro `--granularity`) would otherwise silently
    // ignore the requested format. Reject the combination instead of
    // emitting JSON the caller did not ask for.
    if json && (format != GraphFormat::Ascii || granularity.is_some()) {
        anyhow::bail!(
            "--json emits the machine-readable DAG document and cannot be combined with \
             a non-default diagram format (-f dot/dot-clustered/tree/mermaid/metro) or \
             --granularity; the default ascii format is accepted — drop the format option \
             (or drop --json to render a diagram)"
        );
    }
    print_banner();
    let workflow = resolve_workflow(Some(workflow))?;
    let mut config = WorkflowConfig::from_file(&workflow)
        .with_context(|| format!("failed to parse {}", workflow.display()))?;

    // --expanded: show the runtime DAG after wildcard/sample/scatter
    // expansion — the actual DAG that `run` executes.
    if expanded {
        config.apply_defaults();
        config
            .expand_wildcards()
            .context("failed to expand wildcard rules")?;
    }

    // Same DAG construction as `run` (config placeholders expanded): with an
    // empty config map an output like `{config.outdir}/x.txt` never matches a
    // consumer's concrete input, so `--expanded` showed fewer edges than the
    // runtime DAG it promises (audit finding).
    let dag = WorkflowDag::from_config(&config).context("failed to build workflow DAG")?;
    if dag.node_count() == 0 {
        // An empty export (bare "graph LR") is indistinguishable from a
        // successful render downstream — fail loudly instead.
        anyhow::bail!("workflow '{}' has no rules to graph", workflow.display());
    }

    // Machine-readable document: the SAME assembly the web API returns
    // (`{nodes, edges, parallel_groups, critical_path, metrics}`), built from
    // the SAME core primitives via the one shared owner in the web service —
    // never a hand-recomputed depth/width/critical path (reuse, never retype).
    if json {
        let doc = oxo_flow_web::domains::workflow::service::dag_json(&config, &dag);
        // Persisted artifacts are order-independent (AGENTS.md): sort the
        // node/edge lists so the document is byte-stable across runs and
        // platforms (petgraph neighbour order is not deterministic).
        let text = render_graph_json(doc)?;
        match output {
            Some(path) if path.as_os_str() == "-" => println!("{text}"),
            Some(path) => {
                std::fs::write(&path, format!("{text}\n"))?;
                eprintln!("{} Graph saved to {}", "✓".green(), path.display());
            }
            None => println!("{text}"),
        }
        return Ok(());
    }

    let result = match format {
        GraphFormat::Ascii => {
            // Colour only for terminal stdout: `-o FILE` and `-o -` piped
            // elsewhere must stay plain text, so the file branch forces it
            // off even when stdout is a TTY. `should_colorize` already
            // honours --no-color / NO_COLOR.
            let writes_to_file = output
                .as_deref()
                .is_some_and(|path| path.as_os_str() != "-");
            let color = !writes_to_file && colored::control::SHOULD_COLORIZE.should_colorize();
            dag.to_ascii(color).map_err(|e| anyhow::anyhow!(e))
        }
        GraphFormat::Dot => Ok(dag.to_dot()),
        GraphFormat::DotClustered => dag.to_dot_clustered().map_err(|e| anyhow::anyhow!(e)),
        GraphFormat::Tree => dag.to_ascii_tree().map_err(|e| anyhow::anyhow!(e)),
        GraphFormat::Mermaid => Ok(dag.to_mermaid()),
        GraphFormat::Metro => {
            // The module tier groups by module sections. On a workflow with
            // no module structure (no `module::` prefixes, no [[include]]
            // modules) every rule lands in one stage section, so the whole
            // DAG collapses into a single station with zero edges — silent
            // total topology loss. Fall back to the process tier (the next
            // coarsest grouping: same-tool chains) and say so.
            let selected = granularity.unwrap_or_default();
            let selected = if selected == MetroArg::Module && !has_module_structure(&config) {
                eprintln!(
                    "  {} --granularity module needs module structure (module:: rule prefixes \
                     or [[include]] modules); falling back to process granularity",
                    "Note:".yellow()
                );
                MetroArg::Process
            } else {
                selected
            };
            dag.to_metro(&config.rules, Some(&config.module_rules), selected.into())
                .map_err(|e| anyhow::anyhow!(e))
        }
    }?;

    match output {
        // "-o -" targets stdout explicitly, exactly like `report -o -`
        // (audit finding: it used to create a file literally named `-`).
        Some(path) if path.as_os_str() == "-" => println!("{result}"),
        Some(path) => {
            // Same bytes as stdout: `println!` terminates the document with a
            // newline, so the file must too (a writer that strips it makes
            // `graph -o` output differ from the piped form for no reason).
            std::fs::write(&path, format!("{result}\n"))?;
            eprintln!("{} Graph saved to {}", "✓".green(), path.display());
        }
        None => println!("{result}"),
    }

    Ok(())
}

/// Render the machine-readable `graph --json` document as stable, sorted
/// pretty JSON. Node and edge lists are sorted so the output is byte-stable
/// across runs and platforms (petgraph neighbour order is not deterministic;
/// AGENTS.md "persisted artifacts are order-independent").
fn render_graph_json(
    doc: oxo_flow_web::domains::workflow::types::DagJsonResponse,
) -> Result<String> {
    let mut doc = doc;
    doc.nodes.sort_by(|a, b| a.id.cmp(&b.id));
    doc.edges.sort_by(|a, b| {
        a.from
            .cmp(&b.from)
            .then_with(|| a.to.cmp(&b.to))
            .then_with(|| a.kind.cmp(&b.kind))
    });
    Ok(serde_json::to_string_pretty(&doc)?)
}

/// Whether the workflow carries module structure the metro module tier can
/// group by: namespaced rule names (`module::rule`) or `[[include]]` modules
/// with at least one member.
fn has_module_structure(config: &WorkflowConfig) -> bool {
    config.rules.iter().any(|rule| rule.name.contains("::"))
        || config
            .module_rules
            .values()
            .any(|members| !members.is_empty())
}

/// Grouped arguments for the report command — keeps the handler
/// signature small under `-D warnings` (clippy::too_many_arguments).
pub struct ReportArgs {
    pub workflow: Option<PathBuf>,
    pub format: Option<String>,
    pub output: Option<PathBuf>,
    pub checkpoint_path: Option<PathBuf>,
    pub ai: bool,
    pub workdir: Option<PathBuf>,
    pub ci: bool,
    pub no_timestamps: bool,
    pub strict: bool,
    pub list_sections: bool,
    pub run_dir: Option<PathBuf>,
    pub failed: bool,
    pub plan: bool,
    pub init_template: bool,
    pub list_templates: bool,
    pub r_data: Option<PathBuf>,
    pub diff: Option<PathBuf>,
    pub acct: Option<PathBuf>,
    pub resource_ledger: bool,
    pub versions_yml: Option<PathBuf>,
}

/// Auto-discover a workflow file for `report` (issue #83 WS5).
///
/// Unlike `commands::discover_workflow_file_in` (alphabetically-first), an
/// ambiguous directory is an error: a report is a one-shot artifact and the
/// user must pick the workflow explicitly rather than get a silent arbitrary
/// choice.
fn discover_report_workflow_in(dir: &Path, plan: bool) -> Result<PathBuf> {
    // Priority: main.oxoflow (the conventional single-entry workflow).
    let main_workflow = dir.join("main.oxoflow");
    if main_workflow.exists() {
        return Ok(main_workflow);
    }

    let mut oxoflow_files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read directory {}", dir.display()))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "oxoflow"))
        .collect();
    oxoflow_files.sort();

    match oxoflow_files.len() {
        0 if plan => anyhow::bail!(
            "no workflow found in {} — pass WORKFLOW explicitly to choose the workflow the template report describes",
            dir.display()
        ),
        0 => anyhow::bail!(
            "no workflow found in {} — pass WORKFLOW explicitly, or use --plan for a template-only report",
            dir.display()
        ),
        1 => Ok(oxoflow_files.pop().expect("len == 1")),
        _ => anyhow::bail!(
            "multiple .oxoflow files found in {} — pass WORKFLOW explicitly to choose one",
            dir.display()
        ),
    }
}

/// Load the checkpoint at `path`, honoring `--strict` (exit 2 when the data
/// source is unavailable, issue #83 P1-17). Returns `None` when absent and
/// not strict — the report degrades to template-level data.
///
/// `quiet_missing` suppresses the "report will show template-level data"
/// notice for callers that have no template-level fallback (`--resource-ledger`
/// exits on a missing checkpoint, so announcing a report it will never
/// produce is misleading — task-7c M-6).
fn load_checkpoint(
    path: &Path,
    strict: bool,
    quiet_missing: bool,
) -> Result<Option<oxo_flow_core::executor::CheckpointState>> {
    match oxo_flow_core::executor::CheckpointState::load_from_file(path) {
        Ok(cp) => Ok(Some(cp)),
        Err(_) => {
            if strict {
                // Exit code 2 = data source unavailable — CI can tell a
                // template-only report from a complete one (issue #83 P1-17).
                eprintln!("  {} No checkpoint found at {}", "✗".red(), path.display());
                eprintln!(
                    "  Run the workflow first, or drop --strict to allow a template-level report."
                );
                std::process::exit(2);
            }
            if !quiet_missing {
                eprintln!(
                    "  {} No checkpoint found at {}",
                    "Note:".yellow(),
                    path.display()
                );
                eprintln!(
                    "  {} Report will show template-level data only. Run the workflow first for execution metrics.",
                    "Info:".dimmed()
                );
            }
            Ok(None)
        }
    }
}

/// Result of workflow resolution for `report`.
struct ResolvedReportWorkflow {
    workflow: PathBuf,
    /// Some when the workflow was auto-discovered (zero-arg or --run): the
    /// directory whose `.oxo-flow/` anchors the checkpoint and the default
    /// report output.
    discovery_dir: Option<PathBuf>,
    /// Checkpoint already loaded during discovery — either the workflow
    /// came from its workflow_path, or the checkpoint exists but cannot
    /// pin the workflow. Carried forward so the reporting phase never
    /// loads (or warns about) it twice.
    checkpoint: Option<oxo_flow_core::executor::CheckpointState>,
    /// Path of that pre-loaded checkpoint.
    checkpoint_path: Option<PathBuf>,
}

/// Resolve the workflow for `report` (issue #83 WS5): explicit path wins;
/// otherwise auto-discovery — `--run DIR` > `--workdir` > cwd — via the
/// discovery-relative checkpoint's workflow_path (falling back to a unique
/// `*.oxoflow` in the directory). `--plan` skips the checkpoint load.
fn resolve_report_workflow(
    workflow: Option<PathBuf>,
    run_dir: Option<&Path>,
    workdir: Option<&Path>,
    checkpoint_path: Option<&Path>,
    plan: bool,
) -> Result<ResolvedReportWorkflow> {
    let cwd = std::env::current_dir().context("cannot determine current directory")?;
    let discovery_dir: Option<PathBuf> = match (&workflow, run_dir) {
        (Some(_), _) => None,
        (None, Some(dir)) => Some(dir.to_path_buf()),
        (None, None) => Some(match workdir {
            Some(dir) => dir.to_path_buf(),
            None => cwd,
        }),
    };

    let mut checkpoint: Option<oxo_flow_core::executor::CheckpointState> = None;
    let mut discovered_checkpoint_path: Option<PathBuf> = None;

    let workflow = match workflow {
        Some(path) => {
            // A checkpoint passed as the workflow argument fails later as a
            // baffling raw TOML parse error (tx-ubuntu user-sim finding).
            // Name the actual mistake and the flags that carry both inputs.
            if path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("checkpoint.json"))
            {
                anyhow::bail!(
                    "{} is a checkpoint, not a workflow — pass the workflow file \
                     (e.g. `oxo-flow report workflow.oxoflow`) and the checkpoint \
                     with `--checkpoint {}` (or let discovery find it).",
                    path.display(),
                    path.display()
                );
            }
            path
        }
        None => {
            let discovery_dir = discovery_dir
                .as_ref()
                .expect("None only for explicit workflows");
            let disc_cp = checkpoint_path
                .map(Path::to_path_buf)
                .unwrap_or_else(|| discovery_dir.join(".oxo-flow").join("checkpoint.json"));
            // --plan ignores execution data: no checkpoint load, straight
            // to workflow discovery.
            let loaded = if plan {
                None
            } else {
                oxo_flow_core::executor::CheckpointState::load_from_file(&disc_cp).ok()
            };
            match loaded {
                Some(cp) => {
                    // Carry the loaded checkpoint forward even when it
                    // cannot pin the workflow (missing workflow_path) —
                    // the reporting phase must not reload or double-warn.
                    discovered_checkpoint_path = Some(disc_cp);
                    if let Some(wp) = cp.workflow_path.clone()
                        && Path::new(&wp).is_file()
                    {
                        checkpoint = Some(cp);
                        PathBuf::from(wp)
                    } else {
                        checkpoint = Some(cp);
                        discover_report_workflow_in(discovery_dir, plan)?
                    }
                }
                None => discover_report_workflow_in(discovery_dir, plan)?,
            }
        }
    };

    Ok(ResolvedReportWorkflow {
        workflow,
        discovery_dir,
        checkpoint,
        checkpoint_path: discovered_checkpoint_path,
    })
}

/// Resolve a `[report].template` entry and render the report through it.
///
/// `"report.html"` selects the built-in Tera template; anything else is a
/// template file path, resolved relative to the workflow's directory first
/// (a template next to the workflow works from any cwd), then the process
/// cwd. Files must be UTF-8 text.
///
/// The template is registered under a name with an autoescape-suffixed
/// extension so Tera escapes `{{ variables }}` exactly like the built-in
/// template — a hostile workflow name must not render raw HTML into a
/// shareable report. Any failure propagates for the caller to fall back on.
fn render_with_custom_template(
    template: &str,
    report: &oxo_flow_core::report::Report,
    workflow_dir: &Path,
) -> Result<String> {
    let mut engine = TemplateEngine::new()?;
    if template == "report.html" {
        Ok(engine.render_report(report)?)
    } else {
        let path = Path::new(template);
        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            let next_to_workflow = workflow_dir.join(path);
            if next_to_workflow.is_file() {
                next_to_workflow
            } else {
                path.to_path_buf()
            }
        };
        let content = std::fs::read_to_string(&resolved)
            .with_context(|| format!("failed to read template {}", resolved.display()))?;
        // Tera autoescapes only names ending in .html/.htm/.xml; the
        // --init-template scaffold is report-template.tera, so fall back
        // to "custom.html" unless the file name already carries an
        // autoescape suffix.
        let name = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| n.ends_with(".html") || n.ends_with(".htm") || n.ends_with(".xml"))
            .map(str::to_string)
            .unwrap_or_else(|| "custom.html".to_string());
        engine.add_template(&name, &content)?;
        Ok(engine.render_with_template(&name, report)?)
    }
}

/// Render `[report].template` for the effective output format (issue #83
/// P0-9).
///
/// Templates apply to HTML output only: with `-f json`/`-f md` (or pdf)
/// the template is skipped with a stderr note — never rendered, so a
/// broken template cannot warn or exit 2 (under --strict) for a format
/// that would not use it. Render failures fall back to the default
/// renderer, or exit 2 under --strict.
fn render_template_for_format(
    config: &WorkflowConfig,
    format: &str,
    strict: bool,
    report: &oxo_flow_core::report::Report,
    workflow: &Path,
) -> Option<String> {
    let template = config.report.as_ref().and_then(|r| r.template.clone())?;
    if !matches!(format, "html" | "htm") {
        eprintln!(
            "  {} template applies to HTML output only",
            "Note:".yellow()
        );
        return None;
    }
    match render_with_custom_template(&template, report, oxo_flow_core::parent_dir(workflow)) {
        Ok(html) => Some(html),
        Err(e) => {
            eprintln!(
                "  {} template render failed — falling back to the default renderer: {e}",
                "⚠".yellow()
            );
            if strict {
                std::process::exit(2);
            }
            None
        }
    }
}

pub async fn handle_report(args: ReportArgs) -> Result<()> {
    let ReportArgs {
        workflow,
        format,
        output,
        checkpoint_path,
        ai,
        workdir,
        ci,
        no_timestamps,
        strict,
        list_sections,
        run_dir,
        failed,
        plan,
        init_template,
        list_templates,
        r_data,
        diff,
        acct,
        resource_ledger,
        versions_yml,
    } = args;

    // Issue #1840: `--resource-ledger` conflicts with the report-only flags,
    // and `--run` conflicts with an explicit WORKFLOW. Both are validated
    // here (usage errors, exit 1 — like every other report usage error)
    // rather than in clap (`conflicts_with_all`, exit 2), because exit 2 on
    // `report` is reserved for "data source unavailable". Checked before the
    // banner and every early-exit path so a conflict never falls through to
    // one of the flags' own early returns.
    if let Some(dir) = run_dir.as_deref()
        && workflow.is_some()
    {
        anyhow::bail!(
            "--run {} cannot be combined with an explicit WORKFLOW — pass one or the other \
             (--run discovers the workflow and checkpoint in a previous run's workdir)",
            dir.display()
        );
    }
    if resource_ledger {
        let conflicts: Vec<&str> = [
            (ai, "--ai"),
            (plan, "--plan"),
            (failed, "--failed"),
            (r_data.is_some(), "--r-data"),
            (diff.is_some(), "--diff"),
            (versions_yml.is_some(), "--versions-yml"),
            (list_sections, "--list-sections"),
            (list_templates, "--list-templates"),
            (init_template, "--init-template"),
        ]
        .into_iter()
        .filter_map(|(set, name)| set.then_some(name))
        .collect();
        if !conflicts.is_empty() {
            anyhow::bail!(
                "--resource-ledger emits the ledger document and cannot be combined with \
                 report-only flag(s) {} — drop one of them",
                conflicts.join(", ")
            );
        }
    }

    print_banner();

    // --list-sections: enumerate the registry and exit (issue #83 P2-7).
    // Before workflow resolution/discovery — listing sections needs no
    // workflow file, so it must succeed in an empty directory too.
    if list_sections {
        let registry = oxo_flow_core::report::SectionRegistry::with_defaults();
        for (name, description) in registry.sections() {
            println!("{name:<24} {description}");
        }
        return Ok(());
    }

    // --list-templates: enumerate available templates and exit (issue #83
    // P2-7). Early return — no workflow needed.
    if list_templates {
        println!("report.html  built-in default");
        eprintln!(
            "  Custom templates load from [report].template — \"report.html\" (built-in) or a \
             template file path resolved relative to the workflow file."
        );
        return Ok(());
    }

    // --init-template: scaffold the built-in Tera template (issue #83
    // P2-7). Refuses to overwrite an existing file. Early return.
    if init_template {
        let path = Path::new("report-template.tera");
        if path.exists() {
            anyhow::bail!(
                "{} already exists — refusing to overwrite. Move it aside or delete it first.",
                path.display()
            );
        }
        std::fs::write(path, oxo_flow_core::report::builtin_template())?;
        println!("{}", path.display());
        return Ok(());
    }

    // --versions-yml: export the static software-versions document (issue
    // #280) and exit — a CI diffing artifact, so it needs no full report.
    // Still requires a workflow (the versions come from its rules).
    if let Some(path) = versions_yml {
        let resolved = resolve_report_workflow(
            workflow,
            run_dir.as_deref(),
            workdir.as_deref(),
            checkpoint_path.as_deref(),
            plan,
        )?;
        let workflow_file = resolved.workflow;
        let config = WorkflowConfig::from_file(&workflow_file)
            .with_context(|| format!("failed to parse {}", workflow_file.display()))?;
        // Explicit --checkpoint wins; otherwise fall back to the
        // checkpoint discovery already loaded (its workflow_git_sha feeds
        // the document's provenance field) — the same precedence the full
        // report path uses below.
        let checkpoint = match checkpoint_path.as_deref() {
            Some(p) => load_checkpoint(p, strict, false)?,
            None => resolved.checkpoint,
        };
        let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer_lenient(&config);
        let doc = oxo_flow_core::software_versions::collect_software_versions_with_prefer(
            &config,
            checkpoint.as_ref(),
            Some(&workflow_file),
            operator_prefer.as_deref(),
        );
        let yaml = doc.to_yaml();
        if path == Path::new("-") {
            print!("{yaml}");
        } else {
            std::fs::write(&path, yaml)?;
            println!("{}", path.display());
        }
        return Ok(());
    }

    // ── Workflow resolution ─────────────────────────────────────────────
    // Explicit WORKFLOW wins; otherwise auto-discovery (issue #83 WS5) —
    // see resolve_report_workflow.
    let resolved = resolve_report_workflow(
        workflow,
        run_dir.as_deref(),
        workdir.as_deref(),
        checkpoint_path.as_deref(),
        plan,
    )?;
    let discovery_dir = resolved.discovery_dir;
    let workflow = resolved.workflow;
    let config = WorkflowConfig::from_file(&workflow)
        .with_context(|| format!("failed to parse {}", workflow.display()))?;

    // [report].format is consumed now (issue #1013 H2): its first entry
    // supplies the default output format when neither -f nor a recognizable
    // -o extension selects one. A single entry is used silently; multiple
    // entries can only be honored one-at-a-time, so the extras warn instead
    // of being silently dropped (issue #83 P0-9's "say so" principle).
    if let Some(report_cfg) = &config.report
        && report_cfg.format.len() > 1
    {
        let msg = format!(
            "[report].format lists {} formats ({}) — only the first ('{}') is used; \
             pass -f to select one explicitly",
            report_cfg.format.len(),
            report_cfg.format.join(", "),
            report_cfg.format[0]
        );
        if strict {
            anyhow::bail!(msg);
        }
        eprintln!("  {} {}", "⚠".yellow(), msg);
    }

    // The resource ledger accepts only json/csv and never falls back to the
    // report format tiers, so keep the raw -f value before it is resolved.
    let explicit_format = format.clone();

    // Format: explicit -f wins; otherwise infer from the -o extension;
    // otherwise the first [report].format entry; otherwise html
    // (issue #83 P2-2; the config tier added by issue #1013 H2).
    let format = resolve_report_format(
        format,
        output
            .as_deref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str()),
        config
            .report
            .as_ref()
            .map(|r| r.format.as_slice())
            .unwrap_or(&[]),
    );

    // Determine checkpoint path: explicit --checkpoint > discovery-loaded >
    // base-relative (#541 — the old precedence rendered the WRONG run's
    // report with no warning when a local .oxo-flow/checkpoint.json
    // shadowed the explicit flag). The base is --workdir when given (even
    // with an explicit WORKFLOW — issue #68 semantics), else the
    // auto-discovered directory, else the workflow's directory (issue #83
    // WS5).
    let checkpoint_path = checkpoint_path.unwrap_or_else(|| {
        resolved.checkpoint_path.unwrap_or_else(|| {
            let base = workdir
                .clone()
                .or(discovery_dir.clone())
                .unwrap_or_else(|| oxo_flow_core::parent_dir(&workflow).to_path_buf());
            base.join(".oxo-flow").join("checkpoint.json")
        })
    });

    // --plan skips execution data entirely (checkpoint = None): the UNRUN
    // dashboard is the honest representation, and no "no checkpoint"
    // warning is printed. Discovery may have already loaded it.
    let checkpoint = if plan {
        None
    } else if resolved.checkpoint.is_some() {
        resolved.checkpoint
    } else {
        load_checkpoint(&checkpoint_path, strict, resource_ledger)?
    };

    // ── Normalized resource ledger (issue #1371) ─────────────────────────
    // A read-only view over the checkpoint: one document (JSON or CSV) with
    // per-rule metrics, run totals, source metadata, and reconciliation
    // conflicts against an optional raw `--acct` export. Unknown metrics are
    // absent, never zero. A ledger without a checkpoint is meaningless, so
    // it is a data-source failure (exit 2, the `--strict` contract).
    if resource_ledger {
        let ledger_format = resolve_ledger_format(explicit_format.as_deref(), output.as_deref())?;
        // CSV carries per-rule rows and a TOTAL row only — it cannot
        // represent scheduler totals, reconciliation, or conflicts, so a
        // supplied `--acct` would be validated and then silently discarded
        // (task-7c I-2). Fail closed as a usage error before the export is
        // read: a missing/malformed file must not mask the format contract.
        if ledger_format == "csv" && acct.is_some() {
            anyhow::bail!(
                "--acct reconciliation is only available with -f json; CSV cannot represent \
                 scheduler totals, reconciliation, or conflicts — drop --acct or pass -f json"
            );
        }
        let Some(cp) = checkpoint.as_ref() else {
            eprintln!(
                "  {} No checkpoint found at {} — the resource ledger describes an \
                 executed run; run the workflow first.",
                "✗".red(),
                checkpoint_path.display()
            );
            std::process::exit(2);
        };
        // The raw export is reduced to the rules that actually executed in
        // this checkpoint: a whole-account `sacct -a` export must not
        // inflate the raw side with unrelated jobs (review I2).
        let executed = executed_rule_names(cp);
        let raw = acct
            .as_deref()
            .map(|path| load_raw_accounting_totals(path, &executed))
            .transpose()?;
        // The workflow's declared `[resource_budget] max_cost` (issue #1400),
        // if any, is attached to the ledger so the document reports the
        // budget and the cost accrued against it. `None` leaves the ledger
        // byte-identical to a pre-#1400 render.
        let max_cost = config
            .resource_budget
            .as_ref()
            .and_then(|b| b.max_cost.as_ref());
        let ledger =
            build_resource_ledger(cp, Some(workflow.display().to_string()), None, raw.as_ref())
                .with_cost_budget(max_cost);
        let rendered = match ledger_format.as_str() {
            "csv" => ledger.to_csv(),
            _ => ledger.to_json().map_err(|e| anyhow::anyhow!(e))?,
        };
        let to_stdout = output.as_deref().is_none_or(|path| path == Path::new("-"));
        if to_stdout {
            print!("{rendered}");
        } else if let Some(path) = output.as_deref() {
            std::fs::write(path, &rendered).with_context(|| {
                format!("failed to write resource ledger to {}", path.display())
            })?;
            eprintln!(
                "  {} Resource ledger written to {}",
                "✓".green(),
                path.display()
            );
        }
        return Ok(());
    }

    // AI result interpretation: plain-language summary of outcomes,
    // caveats, and next steps. It goes to stderr (never pollutes the
    // stdout pipeline) AND into the report as a marked section. A missing
    // provider degrades to the standard report instead of aborting
    // (issue #83 P1-2).
    let mut ai_section: Option<ReportSection> = None;
    if let Some(provider) = crate::commands::ai_template::try_resolve_ai(Some(&workflow), ai) {
        // A failed AI call must not cost the user their report: warn and
        // fall back to the standard report.
        match interpret_report_with_ai(&workflow, &config, checkpoint.as_ref(), &provider).await {
            Ok((model, text)) => {
                eprintln!("{}", "AI Result Interpretation".bold().green().underline());
                eprintln!("  Model: {model}\n");
                eprintln!("{text}");
                ai_section = Some(ReportSection {
                    title: "AI Interpretation".into(),
                    id: "ai-interpretation".into(),
                    content: ReportContent::Markdown { markdown: text },
                    subsections: vec![ReportSection {
                        title: "About This Section".into(),
                        id: "ai-about".into(),
                        content: ReportContent::Text {
                            text: format!(
                                "Generated by an AI model ({model}). Machine-generated \
                                 content — review it before relying on it."
                            ),
                        },
                        subsections: vec![],
                    }],
                });
            }
            Err(e) => eprintln!(
                "  {} AI interpretation failed — continuing with the standard report: {e}",
                "⚠".yellow()
            ),
        }
    } else if ai {
        eprintln!(
            "  {} --ai requested but no AI provider is configured (OXO_FLOW_AI_PROVIDER) — \
             generating the standard report.",
            "⚠".yellow()
        );
    }

    // ── R-friendly TSV exports (issue #83 P1-15) ─────────────────────────
    // Additional output, orthogonal to -f: a sample table and a per-rule
    // metrics table for downstream R analysis.
    if let Some(ref dir) = r_data {
        write_r_data(dir, &config, checkpoint.as_ref())?;
    }

    // ── Checkpoint diff (issue #83 P1-6) ─────────────────────────────────
    // Model-level diff against another checkpoint, printed to stderr so the
    // stdout report pipe stays clean. Both checkpoints must exist — a diff
    // without both sides is a usage error (exit 1), not a report.
    if let Some(ref other_path) = diff {
        let other = CheckpointState::load_from_file(other_path).with_context(|| {
            format!(
                "cannot load checkpoint for --diff: {} \
                 (a diff needs both this report's checkpoint and the one passed to --diff)",
                other_path.display()
            )
        })?;
        let current = match &checkpoint {
            Some(cp) => cp,
            None => {
                anyhow::bail!(
                    "no checkpoint found at {} — a diff needs this report's checkpoint AND the \
                     one passed to --diff. Run the workflow first.",
                    checkpoint_path.display()
                );
            }
        };
        print_checkpoint_diff(current, &checkpoint_path, &other, other_path);
    }

    // ── sacct resource accounting import (issue #83 P1-13) ───────────────
    // Parse the CSV up front (fail fast on a malformed file); the section
    // itself is appended to the report after the standard build.
    let acct_section = if let Some(ref csv_path) = acct {
        let rows = parse_acct_csv(csv_path)?;
        let rule_names: Vec<String> = config.rules.iter().map(|r| r.name.clone()).collect();
        let merged = merge_acct_rows(rows, &rule_names);
        Some(resource_accounting_section(&merged, &rule_names, csv_path))
    } else {
        None
    };

    // ── Build report using the pluggable section system ──
    // Domain auto-detection tailors sections to the workflow type.
    // Users can override via [report].sections in their .oxoflow file.
    let generated_at = if no_timestamps {
        None
    } else if ci {
        Some(pinned_timestamp())
    } else {
        Some(Utc::now())
    };

    let mut report = build_report(
        &config,
        checkpoint.as_ref(),
        Some(checkpoint_path.as_path()),
        workflow.as_path(),
        generated_at,
    );

    // Additional user-requested sections (post-build, like --ai): the AI
    // interpretation (--ai) and the sacct resource-accounting import
    // (--acct). Never filtered by [report].sections — explicitly asked for.
    if let Some(ai_sec) = ai_section {
        report.add_section(ai_sec);
    }
    if let Some(acct_sec) = acct_section {
        report.add_section(acct_sec);
    }

    // --failed: failure diagnosis is the first screen (issue #83 P2-5).
    // Stable order otherwise; with no checkpoint or no failures the section
    // does not exist and the order is unchanged.
    if failed
        && let Some(pos) = report
            .sections
            .iter()
            .position(|s| s.id == "failure-diagnosis")
    {
        let diagnosis = report.sections.remove(pos);
        report.sections.insert(0, diagnosis);
    }

    // ── Custom template (issue #83 P0-9) ────────────────────────────────
    // [report].template applies to HTML output only: for json/md/pdf it is
    // skipped with a stderr note (never rendered, so a broken template
    // cannot fail a format that would not use it); for html the rendered
    // string replaces to_html(), falling back on error (exit 2 under
    // --strict). See render_template_for_format.
    let template_html = render_template_for_format(&config, &format, strict, &report, &workflow);

    let content = match format.as_str() {
        "html" | "htm" => template_html.unwrap_or_else(|| report.to_html()),
        "json" => report.to_json().map_err(|e| anyhow::anyhow!(e))?,
        "md" | "markdown" => report.to_markdown(),
        "pdf" => {
            // `-o -` means stdout (audit finding: it wrote a file named `-`).
            // The renderer writes a file, so stdout is served through a
            // scratch file that is read back and removed.
            let to_stdout = output.as_deref().is_some_and(|p| p.as_os_str() == "-");
            // The stdout scratch file used to be a predictable
            // `temp_dir()/oxo-flow-report-<pid>.pdf` — pre-creatable by
            // another user on a shared machine, and PIDs are reused (same
            // rationale as the bundle/publish temp-dir fixes) — so it is a
            // NamedTempFile instead: random name, exclusive creation, 0600.
            // Its guard removes the file on drop, success or error.
            let scratch_pdf = to_stdout
                .then(|| {
                    tempfile::Builder::new()
                        .prefix("oxo-flow-report-")
                        .suffix(".pdf")
                        .tempfile()
                })
                .transpose()?;
            let pdf_output = match &scratch_pdf {
                Some(file) => file.path().to_path_buf(),
                None => output.clone().unwrap_or_else(|| {
                    PathBuf::from(format!("{}_report.pdf", config.workflow.name))
                }),
            };
            if wkhtmltopdf_available() {
                report.to_pdf(&pdf_output).await?;
                if let Some(file) = scratch_pdf {
                    // Read back and stream to stdout; the guard removes the
                    // scratch file afterwards (success or error).
                    let bytes = std::fs::read(file.path())?;
                    std::io::Write::write_all(&mut std::io::stdout(), &bytes)?;
                } else {
                    eprintln!(
                        "{} PDF report written to {}",
                        "✓".green(),
                        pdf_output.display()
                    );
                }
            } else if to_stdout {
                // wkhtmltopdf's upstream is archived; when it is absent,
                // degrade to printable HTML instead of failing (issue #83
                // P1-7) — on stdout the fallback replaces the PDF bytes.
                print!("{}", report.to_printable_html());
                eprintln!(
                    "{} wkhtmltopdf not found — wrote printable HTML to stdout instead. \
                     Install wkhtmltopdf (note: upstream archived) for PDF output.",
                    "⚠".yellow()
                );
            } else {
                let fallback = pdf_output.with_extension("html");
                std::fs::write(&fallback, report.to_printable_html())?;
                eprintln!(
                    "{} wkhtmltopdf not found — wrote printable HTML to {} instead. \
                     Install wkhtmltopdf (note: upstream archived) for PDF output.",
                    "⚠".yellow(),
                    fallback.display()
                );
            }
            return Ok(());
        }
        "pdf-command" => {
            let pdf_output = output
                .clone()
                .unwrap_or_else(|| PathBuf::from(format!("{}_report.pdf", config.workflow.name)));
            println!(
                "{}",
                report.to_pdf_command(&pdf_output.to_string_lossy(), vec![])
            );
            return Ok(());
        }
        other => anyhow::bail!(
            "unsupported report format: '{}'. Supported formats: html, json, md, pdf, pdf-command",
            other
        ),
    };

    match output {
        // "-o -" targets stdout explicitly (issue #83 P2-2).
        Some(path) if path.as_os_str() == "-" => {
            println!("{content}");
        }
        Some(path) => {
            std::fs::write(&path, &content)?;
            eprintln!("Report written to {}", path.display());
        }
        None => match &discovery_dir {
            // Auto-discovered workflow (zero-arg or --run): write the report
            // next to the checkpoint instead of dumping HTML to stdout
            // (issue #83 WS5). The timestamp is deterministic enough — the
            // CLI has no run-id concept.
            Some(dir) => {
                let reports_dir = dir.join(".oxo-flow").join("reports");
                std::fs::create_dir_all(&reports_dir)?;
                let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
                // The extension follows the requested format: the path used
                // to be hard-coded `.html`, so `report -f json` wrote a JSON
                // document into a file named `report-<stamp>.html` (audit
                // finding).
                let path =
                    reports_dir.join(format!("report-{stamp}.{}", report_extension(&format)));
                std::fs::write(&path, &content)?;
                eprintln!("Report written to {}", path.display());
            }
            None => {
                println!("{content}");
            }
        },
    };

    Ok(())
}

// ── Report construction (shared by `report` and the run snapshot) ───────────

/// Build a report from workflow + checkpoint state.
///
/// Shared by `handle_report` and [`snapshot_report`] (issue #83 P1-14):
/// domain detection, registry generation honoring `[report].sections`, the
/// fluent builder, and provenance wiring. The `generated_at` timestamp is a
/// parameter so callers control reproducibility (`--ci` / `--no-timestamps`
/// / snapshot-now).
pub fn build_report(
    config: &WorkflowConfig,
    checkpoint: Option<&CheckpointState>,
    checkpoint_path: Option<&Path>,
    workflow_path: &Path,
    generated_at: Option<DateTime<Utc>>,
) -> Report {
    use oxo_flow_core::report::{ReportBuilder, ReportContext, SectionRegistry, WorkflowDomain};

    let domain = WorkflowDomain::detect(&config.rules);
    let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer_lenient(config);
    let ctx = ReportContext {
        config,
        checkpoint,
        domain,
        workflow_path: Some(workflow_path),
        checkpoint_path,
        operator_prefer: operator_prefer.as_deref(),
    };

    // Resolve section filter from [report].sections config (if present).
    let section_filter: Option<HashSet<String>> = config.report.as_ref().and_then(|r| {
        let sections = &r.sections;
        if sections.is_empty() {
            None
        } else {
            Some(sections.iter().cloned().collect())
        }
    });

    let registry = SectionRegistry::with_defaults();
    let sections = registry.generate(&ctx, section_filter.as_ref());

    let mut report = ReportBuilder::new(
        &format!("{} Report", config.workflow.name),
        &config.workflow.name,
        &config.workflow.version,
    )
    .workflow_path(Some(workflow_path.display().to_string()))
    .checkpoint_path(
        checkpoint
            .is_some()
            .then(|| checkpoint_path.map(|p| p.display().to_string()))
            .flatten(),
    )
    .workflow_git_sha(checkpoint.and_then(|c| c.workflow_git_sha.clone()))
    .generated_at(generated_at);
    for section in sections {
        report = report.section(section);
    }
    report.build()
}

/// Snapshot the final checkpoint as a JSON report (issue #83 P1-14).
///
/// Writes `<workdir>/.oxo-flow/reports/report-<UTC yyyyMMdd-HHmmss>.json`
/// (a `-N` suffix when the same second is taken — two runs cannot collide
/// under the workdir lock, but sequential runs can) and appends
/// `{generated_at, workflow, checkpoint, report}` to `index.json` — a JSON
/// array, created when absent, read-modify-written, sorted by generated_at.
///
/// Callers treat errors as warnings: a reporting hiccup must never fail a
/// run. Prints `✓ Report snapshot: <path>` to stderr.
pub fn snapshot_report(
    workflow_path: &Path,
    workdir: &Path,
    checkpoint: &CheckpointState,
) -> Result<PathBuf> {
    // Secondary parse after a run that already emitted the duplicate-owner
    // warning at setup (issue #1678).
    let config = WorkflowConfig::from_file_without_duplicate_owner_warning(workflow_path)
        .with_context(|| format!("failed to parse {}", workflow_path.display()))?;
    let checkpoint_path = workdir.join(".oxo-flow").join("checkpoint.json");
    let generated_at = Utc::now();
    let report = build_report(
        &config,
        Some(checkpoint),
        Some(&checkpoint_path),
        workflow_path,
        Some(generated_at),
    );
    let json = report.to_json().map_err(|e| anyhow::anyhow!(e))?;

    let reports_dir = workdir.join(".oxo-flow").join("reports");
    std::fs::create_dir_all(&reports_dir)?;

    let stamp = generated_at.format("%Y%m%d-%H%M%S");
    let mut path = reports_dir.join(format!("report-{stamp}.json"));
    let mut suffix = 1;
    while path.exists() {
        path = reports_dir.join(format!("report-{stamp}-{suffix}.json"));
        suffix += 1;
    }
    std::fs::write(&path, &json)?;

    // Index: JSON array of {generated_at, workflow, checkpoint, report},
    // kept sorted by generated_at so consumers can take the last entry as
    // the newest snapshot.
    let index_path = reports_dir.join("index.json");
    let mut entries: Vec<serde_json::Value> = if index_path.exists() {
        let raw = std::fs::read_to_string(&index_path)?;
        serde_json::from_str(&raw).with_context(|| {
            format!(
                "report index {} is not a JSON array — refusing to overwrite it",
                index_path.display()
            )
        })?
    } else {
        Vec::new()
    };
    let entry = serde_json::json!({
        "generated_at": generated_at.to_rfc3339(),
        "workflow": workflow_path.display().to_string(),
        "checkpoint": checkpoint_path.display().to_string(),
        "report": path.file_name().map(|f| f.to_string_lossy().to_string()),
    });
    entries.push(entry);
    entries.sort_by(|a, b| {
        // RFC3339 UTC strings sort lexicographically in chronological order
        // (fixed-width date/time fields; fractional seconds compare digit by
        // digit with equal-length integer parts). Unparseable entries sort
        // first — they predate the format, roughly.
        a["generated_at"]
            .as_str()
            .unwrap_or("")
            .cmp(b["generated_at"].as_str().unwrap_or(""))
    });
    std::fs::write(&index_path, serde_json::to_string_pretty(&entries)?)?;

    // --quiet omits the confirmation line (the snapshot is still written;
    // snapshot failures stay visible as warnings at the call sites).
    if !crate::commands::is_quiet() {
        eprintln!("{} Report snapshot: {}", "✓".green(), path.display());
    }
    Ok(path)
}

// ── R-friendly TSV exports (issue #83 P1-15) ─────────────────────────────────

/// Replace TSV-hostile characters (tabs, newlines, carriage returns) with
/// spaces so a rule/sample name can never break the column layout.
fn sanitize_tsv(value: &str) -> String {
    value.replace(['\t', '\n', '\r'], " ")
}

/// Print the per-file confirmation line for `--r-data` exports.
fn announce_r_data_written(path: &Path) {
    eprintln!("  {} R data written to {}", "✓".green(), path.display());
}

/// Write `sample_table.tsv` (sample → group) and `metrics.tsv` (rule →
/// wall/memory/status) into `dir` for downstream R analysis. Headers first,
/// deterministic order, one path per line on stderr. With no checkpoint the
/// files carry headers only and a stderr note explains why.
fn write_r_data(
    dir: &Path,
    config: &WorkflowConfig,
    checkpoint: Option<&CheckpointState>,
) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;

    // sample_table.tsv — sample_groups plus pairs (a pair's group label is
    // its experiment_type when present, else "-"; pairs have no group).
    let mut rows: Vec<(String, String)> = Vec::new();
    for group in &config.sample_groups {
        for sample in &group.samples {
            rows.push((sample.clone(), group.name.clone()));
        }
    }
    for pair in &config.pairs {
        let group = pair
            .experiment_type
            .clone()
            .unwrap_or_else(|| "-".to_string());
        rows.push((pair.experiment.clone(), group.clone()));
        if let Some(control) = &pair.control {
            rows.push((control.clone(), group.clone()));
        }
    }
    // Deterministic: group first, then sample name; exact duplicates from
    // overlapping group/pair definitions collapse.
    rows.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    rows.dedup();

    let mut sample_table = String::from("sample\tgroup\n");
    for (sample, group) in &rows {
        sample_table.push_str(&format!(
            "{}\t{}\n",
            sanitize_tsv(sample),
            sanitize_tsv(group)
        ));
    }
    let sample_path = dir.join("sample_table.tsv");
    std::fs::write(&sample_path, &sample_table)?;
    announce_r_data_written(&sample_path);

    // metrics.tsv — one row per benchmark record, plus failed rules that
    // have no benchmark (wall/memory "-"), sorted by rule.
    let mut metric_rows: Vec<(String, String, String, String)> = Vec::new();
    if let Some(cp) = checkpoint {
        let mut names: Vec<&String> = cp.benchmarks.keys().collect();
        names.extend(
            cp.failed_rules
                .iter()
                .filter(|r| !cp.benchmarks.contains_key(*r)),
        );
        names.sort_unstable();
        names.dedup();
        for name in names {
            let (wall, mem) = match cp.benchmarks.get(name) {
                Some(b) => (
                    // Synthetic up-to-date records (issue #324 F-1) carry a
                    // 0.0 placeholder, not a measurement — show "-" like
                    // un-benchmarked failed rules instead of a fake 0.0.
                    // Adopted cluster benchmarks are measured wall times.
                    if b.is_synthetic_up_to_date() {
                        "-".to_string()
                    } else {
                        b.wall_time_secs.to_string()
                    },
                    b.max_memory_mb
                        .map(|m| m.to_string())
                        .unwrap_or_else(|| "-".to_string()),
                ),
                None => ("-".to_string(), "-".to_string()),
            };
            // Issue #690: a failed_rules entry whose when-gate evaluated
            // false was skipped by the gate, not failed — report it as such
            // instead of the misleading "failed".
            let status = if cp.completed_rules.contains(name) {
                "success"
            } else if cp.failed_rules.contains(name) {
                if cp.when_verdicts.get(name) == Some(&false) {
                    "skipped_by_when"
                } else {
                    "failed"
                }
            } else {
                "-"
            };
            metric_rows.push((name.clone(), wall, mem, status.to_string()));
        }
    }

    let mut metrics = String::from("rule\twall_time_secs\tmax_memory_mb\tstatus\n");
    for (rule, wall, mem, status) in &metric_rows {
        metrics.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            sanitize_tsv(rule),
            wall,
            mem,
            status
        ));
    }
    let metrics_path = dir.join("metrics.tsv");
    std::fs::write(&metrics_path, &metrics)?;
    announce_r_data_written(&metrics_path);

    if checkpoint.is_none() {
        eprintln!(
            "  {} No checkpoint found — TSV files contain headers only",
            "Note:".yellow()
        );
    } else if metric_rows.is_empty() {
        eprintln!(
            "  {} No execution metrics in the checkpoint — metrics.tsv contains headers only",
            "Note:".yellow()
        );
    }

    Ok(())
}

// ── Checkpoint diff (issue #83 P1-6) ─────────────────────────────────────────

/// Sorted, deduplicated union of checkpoint rule-name sets — the iteration
/// order for every diff axis (deterministic output).
fn sorted_union(sets: &[&std::collections::BTreeSet<String>]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for set in sets {
        names.extend(set.iter().cloned());
    }
    names.sort_unstable();
    names.dedup();
    names
}

/// Sorted, deduplicated union of map keys — the iteration order for the
/// checksum diff axis (deterministic output).
fn sorted_map_keys(maps: &[&std::collections::BTreeMap<String, String>]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for map in maps {
        keys.extend(map.keys().cloned());
    }
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// File extension for a report format, used when the report path is derived
/// (auto-discovery). Mirrors the `-f` value set of `handle_report`.
fn report_extension(format: &str) -> &str {
    match format {
        "md" | "markdown" => "md",
        "json" => "json",
        "pdf" => "pdf",
        _ => "html",
    }
}

/// Resolve the report output format (issue #1013 H2): an explicit `-f` wins;
/// otherwise the `-o` extension is recognized (`json`, `md`/`markdown`,
/// `pdf`); otherwise the first `[report].format` entry is used; otherwise
/// `html` (issue #83 P2-2).
fn resolve_report_format(
    explicit: Option<String>,
    output_ext: Option<&str>,
    config_formats: &[String],
) -> String {
    if let Some(f) = explicit {
        return f;
    }
    match output_ext {
        Some("json") => return "json".to_string(),
        Some("md") | Some("markdown") => return "md".to_string(),
        Some("pdf") => return "pdf".to_string(),
        _ => {}
    }
    if let Some(first) = config_formats.first() {
        return first.clone();
    }
    "html".to_string()
}

/// Abbreviate a `sha256:<hex>` checksum for diff lines.
///
/// The cut is made on a char boundary: a hand-edited checkpoint can carry a
/// non-ASCII value, and byte-slicing at a fixed offset panicked (audit
/// finding).
fn short_checksum(value: &str) -> String {
    let bare = value.strip_prefix("sha256:").unwrap_or(value);
    let end = bare
        .char_indices()
        .nth(12)
        .map(|(index, _)| index)
        .unwrap_or(bare.len());
    bare[..end].to_string()
}

/// Model-level diff of a checkpoint against another, printed to stderr with
/// terminal highlighting (green + / red - / yellow ~, like `handle_diff`).
/// stdout stays the report's pipe; the exit code stays 0 — a diff is
/// information, not failure.
fn print_checkpoint_diff(
    current: &CheckpointState,
    current_path: &Path,
    other: &CheckpointState,
    other_path: &Path,
) {
    let mut lines: Vec<(char, String)> = Vec::new();

    // Completed / failed rule membership changes (other → current).
    for rule in sorted_union(&[&current.completed_rules, &other.completed_rules]) {
        match (
            current.completed_rules.contains(&rule),
            other.completed_rules.contains(&rule),
        ) {
            (true, false) => lines.push(('+', format!("completed: {rule}"))),
            (false, true) => lines.push(('-', format!("completed: {rule}"))),
            _ => {}
        }
    }
    for rule in sorted_union(&[&current.failed_rules, &other.failed_rules]) {
        match (
            current.failed_rules.contains(&rule),
            other.failed_rules.contains(&rule),
        ) {
            (true, false) => lines.push(('+', format!("failed: {rule}"))),
            (false, true) => lines.push(('-', format!("failed: {rule}"))),
            _ => {}
        }
    }

    // Status flips: completed ↔ failed between the two checkpoints.
    for rule in sorted_union(&[
        &current.completed_rules,
        &current.failed_rules,
        &other.completed_rules,
        &other.failed_rules,
    ]) {
        let now_done = current.completed_rules.contains(&rule);
        let now_failed = current.failed_rules.contains(&rule);
        let before_done = other.completed_rules.contains(&rule);
        let before_failed = other.failed_rules.contains(&rule);
        match (before_done, before_failed, now_done, now_failed) {
            (true, _, false, true) => lines.push(('~', format!("{rule}: completed → failed"))),
            (_, true, true, false) => lines.push(('~', format!("{rule}: failed → completed"))),
            _ => {}
        }
    }

    // Benchmark deltas for rules present in BOTH checkpoints (old → new).
    let mut bench_names: Vec<String> = current
        .benchmarks
        .keys()
        .filter(|n| other.benchmarks.contains_key(*n))
        .cloned()
        .collect();
    bench_names.sort_unstable();
    for name in bench_names {
        let now = &current.benchmarks[&name];
        let before = &other.benchmarks[&name];
        // A synthetic "outputs up-to-date" placeholder is not a measurement;
        // render it `-` so a placeholder↔measurement change never reads as a
        // wall-time delta from 0.00s (adopted cluster benchmarks are real).
        let wall = |b: &oxo_flow_core::executor::BenchmarkRecord| {
            if b.is_synthetic_up_to_date() {
                "-".to_string()
            } else {
                format!("{:.2}s", b.wall_time_secs)
            }
        };
        let now_wall = wall(now);
        let before_wall = wall(before);
        if now_wall != before_wall {
            lines.push((
                '~',
                format!("benchmark {name}: wall time {before_wall} → {now_wall}"),
            ));
        }
        if now.max_memory_mb != before.max_memory_mb {
            let fmt = |m: Option<u64>| {
                m.map(|v| format!("{v}MB"))
                    .unwrap_or_else(|| "-".to_string())
            };
            lines.push((
                '~',
                format!(
                    "benchmark {name}: memory {} → {}",
                    fmt(before.max_memory_mb),
                    fmt(now.max_memory_mb)
                ),
            ));
        }
    }

    // Output checksum changes (added / removed / changed). Each side merges
    // `checksums` + `cleaned_checksums` (issue #315 F2): a chunk moved into
    // the cleaned bucket is a bookkeeping change, not a file change — and a
    // diff against a legacy checkpoint (whose chunks still sit under
    // `checksums`) must not report spurious removals. The merge is SHARED with
    // `provenance diff` (issue #1320, `merge_recorded_checksums`), so both
    // surfaces classify the same input pair identically.
    let current_merged = current.merged_checksums();
    let other_merged = other.merged_checksums();
    for path in sorted_map_keys(&[&current_merged, &other_merged]) {
        match (current_merged.get(&path), other_merged.get(&path)) {
            (Some(_), None) => lines.push(('+', format!("checksum: {path}"))),
            (None, Some(_)) => lines.push(('-', format!("checksum: {path}"))),
            (Some(a), Some(b)) if a != b => lines.push((
                '~',
                format!(
                    "checksum: {path} {} → {}",
                    short_checksum(b),
                    short_checksum(a)
                ),
            )),
            _ => {}
        }
    }

    if lines.is_empty() {
        eprintln!("{} Checkpoints are identical", "✓".green().bold());
        return;
    }
    eprintln!(
        "{} {} difference(s) between {} and {}:",
        "Diff:".bold().yellow(),
        lines.len(),
        current_path.display(),
        other_path.display()
    );
    for (marker, text) in lines {
        let colored = match marker {
            '+' => format!("{} {}", "+".green(), text),
            '-' => format!("{} {}", "-".red(), text),
            _ => format!("{} {}", "~".yellow(), text),
        };
        eprintln!("  {colored}");
    }
}

// ── resource ledger helpers (issue #1371) ────────────────────────────────────

/// Resolve the ledger output format from `-f` (or the `-o` extension),
/// defaulting to JSON. Report-only formats are rejected instead of being
/// silently reinterpreted — `-f html --resource-ledger` is a usage error.
fn resolve_ledger_format(explicit: Option<&str>, output: Option<&Path>) -> Result<String> {
    let format = match explicit {
        Some(value) => value.to_ascii_lowercase(),
        None => match output
            .and_then(|path| path.extension())
            .and_then(|ext| ext.to_str())
        {
            Some("csv") => "csv".to_string(),
            _ => "json".to_string(),
        },
    };
    match format.as_str() {
        "json" | "csv" => Ok(format),
        other => {
            anyhow::bail!("--resource-ledger emits json or csv (got -f {other}); omit -f for json")
        }
    }
}

/// Raw scheduler totals from an sacct-style CSV export: one merged record per
/// executed rule (each job's allocation/`.batch`/step rows aggregated, and a
/// retried rule's latest attempt selected, by the shared merge), summed into
/// the same shape the ledger uses.
///
/// This is an INDEPENDENT observation — the checkpoint's numbers came from
/// `sacct` at settle time, this export is whatever the user collected later —
/// which is exactly what makes reconciling them meaningful. Rows whose
/// `JobName` is not an executed rule of this checkpoint (a whole-account
/// export) are excluded and counted in the source note, so they can neither
/// inflate `scheduler_totals` nor manufacture conflicts (review I2).
fn load_raw_accounting_totals(
    path: &Path,
    executed: &std::collections::BTreeSet<String>,
) -> Result<RawSchedulerTotals> {
    let rows = parse_acct_csv(path)?;
    let mut ignored: Vec<String> = rows
        .iter()
        .filter(|row| !executed.contains(&row.rule))
        .map(|row| row.rule.clone())
        .collect();
    ignored.sort_unstable();
    ignored.dedup();
    let rows: Vec<AcctRow> = rows
        .into_iter()
        .filter(|row| executed.contains(&row.rule))
        .collect();
    let mut names: Vec<String> = rows.iter().map(|row| row.rule.clone()).collect();
    names.sort_unstable();
    names.dedup();
    let merged = merge_acct_rows(rows, &names);

    let mut note = format!("imported from {}", path.display());
    if !ignored.is_empty() {
        let shown = ignored
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let more = ignored.len().saturating_sub(5);
        // "Not matched", not "not executed": a legitimately executed rule can
        // carry a different sacct JobName (site truncation, or array elements
        // sharing one base name), so the cause is not knowable here
        // (issue #1371 re-review N3).
        note.push_str(&format!(
            "; ignored {} job name(s) not matched to an executed rule: {shown}{}",
            ignored.len(),
            if more > 0 {
                format!(" (+{more} more)")
            } else {
                String::new()
            }
        ));
    }
    Ok(RawSchedulerTotals {
        totals: acct_rows_totals(&merged),
        source: ResourceSource {
            backend: "slurm".to_string(),
            tool: "sacct-csv".to_string(),
            version: None,
            note: Some(note),
            raw_fields: BTreeMap::new(),
        },
        rules: merged.iter().map(|row| row.rule.clone()).collect(),
    })
}

/// Totals over raw accounting rows through the ledger's shared accumulator,
/// so additive/peak/completeness semantics cannot drift from the
/// checkpoint side (review M4). I/O and scheduler wait are absent because
/// the sacct CSV columns this importer accepts do not carry them.
fn acct_rows_totals(rows: &[AcctRow]) -> LedgerTotals {
    let samples: Vec<TotalsSample> = rows
        .iter()
        .map(|row| TotalsSample {
            wall_time_secs: row.elapsed_secs,
            cpu_seconds: row.cpu_secs,
            max_rss_bytes: row.max_rss_mb.map(|mb| mb.saturating_mul(1024 * 1024)),
            ..TotalsSample::default()
        })
        .collect();
    totals_from_samples(rows.len(), rows.len(), &samples)
}

// ── sacct CSV accounting import (issue #83 P1-13) ────────────────────────────

/// One parsed sacct row, matched to a workflow rule by JobName.
struct AcctRow {
    rule: String,
    jobid: String,
    state: String,
    elapsed_secs: Option<f64>,
    cpu_secs: Option<f64>,
    max_rss_mb: Option<u64>,
}

/// Parse an sacct Elapsed/CPUTime string to seconds.
///
/// Delegates to the shared core parser
/// ([`oxo_flow_core::backend::cluster::parse_accounting_duration_secs_f64`])
/// so this importer and the scheduler adapters cannot disagree about a
/// duration (issue #1774 — the two hand-copied parsers used to diverge on
/// sub-second precision). Accepted forms are documented there:
/// `[D-]HH:MM:SS`, `HH:MM:SS`, `MM:SS`, or bare seconds, with an optional
/// fractional tail on the seconds field (`"00:00:01.5"` → `1.5`), empty /
/// `UNLIMITED` / `INVALID` → `None`. The cluster accounting records truncate
/// the same grammar to whole seconds at the `TerminalRecord` boundary; this
/// reconciliation surface (`--acct`) keeps the fraction.
fn parse_hms_to_secs(value: &str) -> Option<f64> {
    oxo_flow_core::backend::cluster::parse_accounting_duration_secs_f64(value)
}

/// Parse an sacct MaxRSS value to MB.
///
/// Delegates to the shared core parser
/// ([`oxo_flow_core::backend::cluster::parse_rss_mb`]) so this importer and
/// the scheduler adapter cannot disagree about a figure (task-7c M-3).
/// Accepted forms are documented there: `K`/`KB`, `M`/`MB`, `G`/`GB`,
/// `T`/`TB` (case-insensitive, base-1024), a trailing `n` as the per-node
/// qualifier, a positional `c` (`512Kc`/`512Mc` is the per-core qualifier;
/// directly after the number it is SLURM's byte unit, `2048c` = 2,048
/// bytes), and a bare number meaning kilobytes (sacct's convention). Zero
/// (`0`, `0K`, `0c`, …) is the "not reported" sentinel — unknown, not a
/// measured zero. MB rounds to the nearest whole MB, with a measured
/// sub-MiB peak reporting as 1 MB so a real measurement is never a
/// fabricated zero.
fn parse_maxrss_to_mb(value: &str) -> Option<u64> {
    oxo_flow_core::backend::cluster::parse_rss_mb(value)
}

/// Format seconds compactly: whole numbers drop the decimal tail.
fn format_secs(secs: f64) -> String {
    if secs.fract() == 0.0 {
        format!("{secs:.0}")
    } else {
        format!("{secs:.2}")
    }
}

/// Parse an sacct-style CSV into accounting rows.
///
/// Column detection is header-based and case-insensitive (jobname, state,
/// elapsed, cputime, maxrss; jobid optional — used to group a job's
/// allocation/`.batch`/step rows into one submission and to select a retried
/// rule's latest attempt). A missing required column is a hard error:
/// silently dropping a column would fake a complete table.
fn parse_acct_csv(path: &Path) -> Result<Vec<AcctRow>> {
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_path(path)
        .with_context(|| format!("failed to read sacct CSV {}", path.display()))?;

    let headers: Vec<String> = reader
        .headers()
        .with_context(|| format!("sacct CSV {} has no header row", path.display()))?
        .iter()
        .map(|h| h.trim().to_lowercase())
        .collect();
    let col = |name: &str| headers.iter().position(|h| h == name);

    let required = ["jobname", "state", "elapsed", "cputime", "maxrss"];
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|c| col(c).is_none())
        .collect();
    if !missing.is_empty() {
        anyhow::bail!(
            "sacct CSV {} is missing required column(s): {} — found headers: {}",
            path.display(),
            missing.join(", "),
            headers.join(", ")
        );
    }

    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record?;
        // jobid is optional — col() is None for it, so the closure must
        // degrade gracefully; required columns were checked above.
        let get = |name: &str| col(name).and_then(|i| record.get(i));
        let rule = get("jobname").unwrap_or("").trim().to_string();
        if rule.is_empty() {
            continue;
        }
        rows.push(AcctRow {
            rule,
            jobid: get("jobid").unwrap_or("").trim().to_string(),
            state: get("state").unwrap_or("").trim().to_string(),
            elapsed_secs: get("elapsed").and_then(parse_hms_to_secs),
            cpu_secs: get("cputime").and_then(parse_hms_to_secs),
            max_rss_mb: get("maxrss").and_then(parse_maxrss_to_mb),
        });
    }
    Ok(rows)
}

/// Merge sacct rows into one accounting record per workflow rule, sorted by
/// rule name.
///
/// A job is several rows — the allocation row (bare job id), `.batch`,
/// `.extern`, and one per step — and the columns are split across them:
/// `MaxRSS`/`TotalCPU` are populated on the step rows while the allocation
/// row carries elapsed/state. A retried rule adds a second submission with
/// the same `JobName`. This merge therefore works per SUBMISSION and picks
/// the LATEST attempt (issue #1445 L1): the checkpoint's ledger describes
/// the latest attempt, so reconciling a retried rule against an earlier job
/// would compare the wrong run. Scheduler ids are allocated monotonically,
/// so the highest numeric base id wins (compared numerically — `100` beats
/// `99`); when any base id is non-numeric the last submission in file order
/// wins (sacct emits in job-id order).
fn merge_acct_rows(rows: Vec<AcctRow>, rule_names: &[String]) -> Vec<AcctRow> {
    let mut by_name: HashMap<String, Vec<AcctRow>> = HashMap::new();
    for row in rows {
        by_name.entry(row.rule.clone()).or_default().push(row);
    }
    let mut names: Vec<String> = rule_names.to_vec();
    names.sort_unstable();
    let mut merged: Vec<AcctRow> = Vec::new();
    for name in names {
        let Some(rows) = by_name.remove(&name) else {
            continue; // no accounting record for this rule — omitted
        };
        if let Some(attempt) = select_latest_attempt(rows) {
            merged.push(attempt);
        }
    }
    merged
}

/// Base scheduler job id: a step row's `.batch`/`.extern`/`.N` suffix and an
/// array element's `_N` suffix are removed. `12345`, `12345.batch`,
/// `12345.extern`, `12345.0`, and `12345_1` all name submission `12345`.
fn base_job_id(jobid: &str) -> &str {
    let end = jobid.find(['.', '_']).unwrap_or(jobid.len());
    &jobid[..end]
}

/// Group one rule's rows by scheduler submission and merge the latest one.
///
/// A blank JobID cell names no submission; when the export also carries real
/// ids, the unattributable rows are ignored rather than folded into another
/// attempt. Without any JobID the rows form a single attempt and every row
/// is aggregated.
fn select_latest_attempt(rows: Vec<AcctRow>) -> Option<AcctRow> {
    let mut groups: Vec<(String, Vec<AcctRow>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let base = base_job_id(&row.jobid).to_string();
        match index.get(&base) {
            Some(&i) => groups[i].1.push(row),
            None => {
                index.insert(base.clone(), groups.len());
                groups.push((base, vec![row]));
            }
        }
    }
    if groups.iter().any(|(base, _)| !base.is_empty()) {
        groups.retain(|(base, _)| !base.is_empty());
    }
    let all_numeric = groups.iter().all(|(base, _)| base.parse::<u64>().is_ok());
    let chosen = if all_numeric {
        groups
            .iter()
            .enumerate()
            .max_by_key(|(_, (base, _))| base.parse::<u64>().unwrap_or(0))
            .map(|(i, _)| i)
    } else {
        // File order is the only ordering a non-numeric id space offers;
        // sacct emits in job-id order, so the last group is the latest.
        groups.len().checked_sub(1)
    }?;
    let (base, rows) = groups.swap_remove(chosen);
    Some(merge_attempt(&base, &rows))
}

/// Merge one submission's rows into a single record.
///
/// Aggregates like the scheduler adapter's `parse_sacct`: `MaxRSS` and
/// `TotalCPU` are populated on step rows only, so the job's figures are the
/// MAX over every row (never a sum — the allocation and `.batch` rows
/// describe the same work); the allocation row supplies state and elapsed
/// time. When no allocation row exists (a bare step/array export) elapsed
/// falls back to the max reported value rather than a fabricated zero, and
/// every metric stays `None` when no row reported it.
fn merge_attempt(base: &str, rows: &[AcctRow]) -> AcctRow {
    // With no JobID at all (`base` empty) there is no allocation row — every
    // row is just an observation, so state/elapsed fall back below.
    let allocation = (!base.is_empty())
        .then(|| rows.iter().find(|row| row.jobid == base))
        .flatten();
    let state = allocation
        .map(|row| row.state.as_str())
        .filter(|state| !state.is_empty())
        .or_else(|| {
            rows.iter()
                .map(|row| row.state.as_str())
                .find(|state| !state.is_empty())
        })
        .unwrap_or_default()
        .to_string();
    let elapsed_secs = allocation.and_then(|row| row.elapsed_secs).or_else(|| {
        rows.iter()
            .filter_map(|row| row.elapsed_secs)
            .reduce(f64::max)
    });
    let cpu_secs = rows.iter().filter_map(|row| row.cpu_secs).reduce(f64::max);
    let max_rss_mb = rows.iter().filter_map(|row| row.max_rss_mb).max();
    AcctRow {
        rule: rows[0].rule.clone(),
        jobid: if allocation.is_some() {
            base.to_string()
        } else {
            rows[0].jobid.clone()
        },
        state,
        elapsed_secs,
        cpu_secs,
        max_rss_mb,
    }
}

/// Build the "Resource Accounting" report section from merged sacct rows:
/// a [Rule, State, Elapsed, CPU Time, Max RSS (MB)] table sorted by rule,
/// plus import provenance and an honest coverage note. User-provided data —
/// every value travels through the normal table path and is escaped at
/// render time.
fn resource_accounting_section(
    rows: &[AcctRow],
    rule_names: &[String],
    source: &Path,
) -> ReportSection {
    let table_rows: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            vec![
                r.rule.clone(),
                r.state.clone(),
                r.elapsed_secs
                    .map(format_secs)
                    .unwrap_or_else(|| "-".to_string()),
                r.cpu_secs
                    .map(format_secs)
                    .unwrap_or_else(|| "-".to_string()),
                r.max_rss_mb
                    .map(|m| m.to_string())
                    .unwrap_or_else(|| "-".to_string()),
            ]
        })
        .collect();

    let no_record: Vec<&String> = rule_names
        .iter()
        .filter(|r| !rows.iter().any(|row| &row.rule == *r))
        .collect();

    let mut subsections = vec![ReportSection {
        title: "Import".into(),
        id: "resource-accounting-import".into(),
        content: ReportContent::Text {
            text: format!("Imported from sacct CSV: {}", source.display()),
        },
        subsections: vec![],
    }];
    if !no_record.is_empty() {
        subsections.push(ReportSection {
            title: "Coverage".into(),
            id: "resource-accounting-coverage".into(),
            content: ReportContent::Text {
                text: format!(
                    "{} rules had no accounting record: {}",
                    no_record.len(),
                    no_record
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            },
            subsections: vec![],
        });
    }

    ReportSection {
        title: "Resource Accounting".into(),
        id: "resource-accounting".into(),
        content: ReportContent::Table {
            headers: vec![
                "Rule".into(),
                "State".into(),
                "Elapsed".into(),
                "CPU Time".into(),
                "Max RSS (MB)".into(),
            ],
            rows: table_rows,
        },
        subsections,
    }
}

/// Reproducible-build timestamp: `SOURCE_DATE_EPOCH` when set, otherwise
/// the Unix epoch (issue #83 P1-4).
fn pinned_timestamp() -> chrono::DateTime<chrono::Utc> {
    if let Ok(epoch) = std::env::var("SOURCE_DATE_EPOCH")
        && let Ok(secs) = epoch.parse::<i64>()
        && let Some(ts) = chrono::DateTime::from_timestamp(secs, 0)
    {
        return ts;
    }
    chrono::DateTime::from_timestamp(0, 0).expect("unix epoch is representable")
}

/// Whether the wkhtmltopdf binary is present and runnable.
fn wkhtmltopdf_available() -> bool {
    std::process::Command::new("wkhtmltopdf")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn handle_diff(workflow_a: PathBuf, workflow_b: PathBuf, json: bool) -> Result<()> {
    print_banner();
    let loaded = WorkflowConfig::from_file(&workflow_a)
        .with_context(|| format!("failed to parse {}", workflow_a.display()))
        .and_then(|config_a| {
            WorkflowConfig::from_file(&workflow_b)
                .with_context(|| format!("failed to parse {}", workflow_b.display()))
                .map(|config_b| (config_a, config_b))
        });
    let (config_a, config_b) = match loaded {
        Ok(pair) => pair,
        Err(error) => {
            // Issue #1843: a `--json` consumer must never receive an empty
            // stdout — emit the shared structured error envelope alongside
            // the propagated (stderr) error.
            if json {
                crate::commands::json_error::emit(
                    "diff",
                    crate::commands::json_error::code_for(&error, "ERROR"),
                    &format!("{error:#}"),
                    serde_json::json!({
                        "workflow_a": workflow_a.display().to_string(),
                        "workflow_b": workflow_b.display().to_string(),
                    }),
                );
            }
            return Err(error);
        }
    };

    let diffs = oxo_flow_core::format::diff_workflows(&config_a, &config_b);

    // `--json` (issue #1330): emit ONE machine-readable diff document on
    // stdout so CI and tooling can consume it, and still exit 1 when the
    // workflows differ (like `diff(1)`). The human/colored path is skipped
    // entirely so stdout stays pure JSON.
    if json {
        emit_diff_json(&workflow_a, &workflow_b, &diffs)?;
        if diffs.is_empty() {
            return Ok(());
        }
        std::process::exit(1);
    }

    // The diff IS the command's result, so it goes to stdout (audit finding:
    // everything went to stderr, leaving stdout empty), and a diff with
    // differences exits non-zero like `diff(1)` so scripts can branch on it.
    if diffs.is_empty() {
        println!("{} Workflows are identical", "✓".green().bold());
        return Ok(());
    }
    println!(
        "{} {} difference(s) between {} and {}:",
        "Diff:".bold().yellow(),
        diffs.len(),
        workflow_a.display(),
        workflow_b.display()
    );
    for diff in &diffs {
        let cat_color = match diff.category.as_str() {
            "added" | "rule added" => "✓".green(),
            "removed" | "rule removed" => "✗".red(),
            "changed" => "~".yellow(),
            _ => "•".cyan(),
        };
        println!(
            "  {} [{}] {}",
            cat_color,
            diff.category.cyan(),
            diff.description
        );
    }
    std::process::exit(1);
}

/// Emit the machine-readable diff document (`diff --json`, issue #1330).
///
/// The shape is stable and order-independent (AGENTS.md):
///
/// ```json
/// {
///   "tool": "oxo-flow diff",
///   "workflow_a": "a.oxoflow",
///   "workflow_b": "b.oxoflow",
///   "equal": false,
///   "difference_count": 2,
///   "differences": { "config": ["..."], "rules": ["..."] }
/// }
/// ```
///
/// `differences` is a `BTreeMap` keyed by the diff category so key order is
/// deterministic; the descriptions within each category are sorted, so two
/// runs on the same pair of workflows emit byte-identical JSON.
fn emit_diff_json(
    workflow_a: &Path,
    workflow_b: &Path,
    diffs: &[oxo_flow_core::format::WorkflowDiff],
) -> Result<()> {
    let mut by_category: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for diff in diffs {
        by_category
            .entry(diff.category.clone())
            .or_default()
            .push(diff.description.clone());
    }
    for descriptions in by_category.values_mut() {
        descriptions.sort();
    }

    let document = serde_json::json!({
        "tool": "oxo-flow diff",
        "workflow_a": workflow_a.display().to_string(),
        "workflow_b": workflow_b.display().to_string(),
        "equal": diffs.is_empty(),
        "difference_count": diffs.len(),
        "differences": by_category,
    });
    println!("{}", serde_json::to_string_pretty(&document)?);
    Ok(())
}

pub fn handle_export(workflow: PathBuf, format: String, output: Option<PathBuf>) -> Result<()> {
    print_banner();
    let workflow = resolve_workflow(Some(workflow))?;
    let config = WorkflowConfig::from_file(&workflow)
        .with_context(|| format!("failed to parse {}", workflow.display()))?;

    let content = match format.as_str() {
        "docker" => {
            let pkg = oxo_flow_core::container::PackageConfig::default();
            oxo_flow_core::container::generate_dockerfile(&config, &pkg)
                .map_err(|e| anyhow::anyhow!(e))?
        }
        "singularity" => {
            let pkg = oxo_flow_core::container::PackageConfig {
                format: oxo_flow_core::container::ContainerFormat::Singularity,
                ..Default::default()
            };
            oxo_flow_core::container::generate_singularity_def(&config, &pkg)
                .map_err(|e| anyhow::anyhow!(e))?
        }
        "compose" => {
            let pkg = oxo_flow_core::container::PackageConfig {
                format: oxo_flow_core::container::ContainerFormat::Compose,
                // The compose command must name the actual workflow file —
                // the old hardcoded "workflow.oxoflow" made every exported
                // stack fail to start (audit C10).
                workflow_file: workflow
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string()),
                ..Default::default()
            };
            oxo_flow_core::container::generate_compose_file(&config, &pkg)
                .map_err(|e| anyhow::anyhow!(e))?
        }
        "toml" => oxo_flow_core::format::format_workflow(&config),
        "cff" | "citation-cff" => {
            oxo_flow_core::citation::export_cff(&config).map_err(|e| anyhow::anyhow!(e))?
        }
        other => anyhow::bail!(
            "unsupported export format '{}'. Supported formats: docker, singularity, compose, toml, cff",
            other
        ),
    };

    match output {
        Some(path) => {
            if path.is_dir() {
                anyhow::bail!(
                    "output path {} is a directory — pass a file path (e.g. -o {}/Dockerfile)",
                    path.display(),
                    path.display()
                );
            }
            std::fs::write(&path, &content)?;
            eprintln!(
                "{} Exported {} to {}",
                "✓".green().bold(),
                format,
                path.display()
            );
        }
        None => {
            println!("{content}");
        }
    }

    Ok(())
}

// ── AI result interpretation ───────────────────────────────────────────────

/// Cap on the stderr excerpt carried per rule into the interpretation
/// prompt. The checkpoint already bounds `stderr_tail`
/// (`DEFAULT_OUTPUT_TAIL_BYTES`, tunable via `OXO_FLOW_OUTPUT_TAIL_BYTES`);
/// this second bound keeps one pathological rule from dominating the prompt.
const INTERPRET_STDERR_CHARS: usize = 400;

/// Cap on the stdout excerpt carried per rule into the interpretation
/// prompt (issue #691): tools that print their diagnostics on stdout used to
/// be invisible to the interpreter.
const INTERPRET_STDOUT_CHARS: usize = 400;

/// Max rules carried into the interpretation prompt.
const INTERPRET_MAX_RULES: usize = 12;

/// Build the (system, user) prompt pair for AI result interpretation.
///
/// Split out from the provider call so the data actually fed to the model is
/// unit-testable. The prompt must carry each rule's exit status and stderr
/// tail: without them a failed run is interpreted with no error text at all
/// and the interpreter can only guess (issue #359 seeded-failure baseline:
/// 0/4 fault seeds diagnosed; the model itself reported that no error text
/// was included). Since #691 the prompt also carries a bounded stdout tail —
/// some tools print their root cause on stdout, not stderr.
fn build_interpretation_prompt(
    config: &WorkflowConfig,
    checkpoint: Option<&oxo_flow_core::executor::CheckpointState>,
) -> (String, String) {
    let total = config.rules.len();
    let (completed, failed) = match checkpoint {
        Some(cp) => (cp.completed_rules.len(), cp.failed_rules.len()),
        None => (0usize, 0usize),
    };

    let benchmarks: Vec<String> = checkpoint
        .map(|cp| {
            // Synthetic "outputs up-to-date" placeholders are not
            // measurements; feeding them to the model as `0.0s` would dress
            // up a bookkeeping marker as a timing.
            let mut names: Vec<&String> = cp
                .benchmarks
                .iter()
                .filter(|(_, b)| !b.is_synthetic_up_to_date())
                .map(|(name, _)| name)
                .collect();
            names.sort_unstable();
            names
                .into_iter()
                .map(|n| format!("- {n}: {:.1}s", cp.benchmarks[n].wall_time_secs))
                .take(20)
                .collect()
        })
        .unwrap_or_default();

    let mut per_rule: Vec<String> = Vec::new();
    if let Some(cp) = checkpoint {
        // OPT-02: the inline tails are bounded excerpts now; the diagnosis
        // prompt wants the newest output, so read the per-run sidecars
        // (gated reader) and fall back to the excerpt when no sidecar or
        // sidecar workdir exists. An unreadable sidecar degrades to the
        // excerpt's newest half — never to nothing.
        let sidecar_workdir =
            oxo_flow_core::executor::rule_logs::checkpoint_sidecar_workdir(cp, None);
        let mut names: Vec<&String> = cp.rule_runs.keys().collect();
        names.sort_unstable();
        for name in names.into_iter().take(INTERPRET_MAX_RULES) {
            let run = &cp.rule_runs[name];
            let status = if cp.failed_rules.contains(name) {
                "FAILED"
            } else {
                "succeeded"
            };
            per_rule.push(format!(
                "- {name}: {status}, exit {}",
                run.exit_code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "?".into())
            ));
            let resolve = |inline: Option<&str>,
                           sidecar: Option<&String>,
                           sidecar_bytes: Option<u64>,
                           max_chars: usize|
             -> Option<(Option<String>, bool)> {
                let full = match (&sidecar_workdir, sidecar) {
                    (Some(workdir), Some(rel)) => {
                        oxo_flow_core::executor::rule_logs::resolve_full_tail(
                            workdir,
                            inline,
                            Some(rel),
                            sidecar_bytes,
                        )
                    }
                    (None, Some(_)) | (_, None) => {
                        oxo_flow_core::executor::rule_logs::FullTail::Inline(
                            inline.unwrap_or_default().to_string(),
                        )
                    }
                };
                // The prompt quotes the NEWEST `max_chars` of the resolved
                // tail: stack traces and error lines live at the end, and
                // the historical first-N-chars-of-the-tail window could cut
                // a short rule's final error off entirely. Sidecar, legacy
                // inline tail, and degraded excerpt all resolve through the
                // same newest-chars window, and an unknown sidecar never
                // removes the text that IS available.
                let unknown = full.is_unknown();
                let text = full.text().unwrap_or_else(|| inline.unwrap_or(""));
                let trimmed = text.trim();
                if trimmed.is_empty() && !unknown {
                    return None;
                }
                let excerpt = if trimmed.is_empty() {
                    None
                } else {
                    Some(
                        trimmed
                            .chars()
                            .rev()
                            .take(max_chars)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect::<String>(),
                    )
                };
                Some((excerpt, unknown))
            };
            for (label, tail, sidecar, sidecar_bytes, max_chars) in [
                (
                    "stderr",
                    run.stderr_tail.as_deref(),
                    run.stderr_tail_sidecar.as_ref(),
                    run.stderr_tail_sidecar_bytes,
                    INTERPRET_STDERR_CHARS,
                ),
                (
                    "stdout",
                    run.stdout_tail.as_deref(),
                    run.stdout_tail_sidecar.as_ref(),
                    run.stdout_tail_sidecar_bytes,
                    INTERPRET_STDOUT_CHARS,
                ),
            ] {
                let Some((excerpt, unknown)) = resolve(tail, sidecar, sidecar_bytes, max_chars)
                else {
                    continue;
                };
                if let Some(text) = excerpt {
                    per_rule.push(format!("  {label}: {text}"));
                }
                if unknown {
                    // Never let an unreadable sidecar read as "the tool
                    // produced no output": the excerpt (if any) stands, and
                    // the model is told the full tail is unavailable.
                    per_rule.push(format!(
                        "  {label}: [the full recorded tail sidecar could not be read — \
                         only the inline excerpt is available]"
                    ));
                }
            }
        }
    }

    let system = r#"## Role
You are a senior bioinformatics analyst. Interpret workflow execution results
in plain language for a user who may not be a bioinformatics expert.

## Output Requirements
Provide:
1. **Summary** — 1-2 sentences: what ran and whether it succeeded
2. **Key metrics** — the 2-3 most important numbers and what they mean in plain language
3. **Caveats** — 1-2 limitations or things to check before trusting the results
4. **Next steps** — 1-2 concrete suggestions

## Diagnosis rules
- For a failed rule, name the actual cause and quote the decisive line from
  its stderr or stdout excerpt. Do not speculate past the evidence.
- A rule can report success while its stderr or stdout shows an error (for
  example, a failed command inside a pipeline whose last stage succeeded).
  Surface such warnings as caveats even when the exit status is success.
- Make next steps address the diagnosed cause, not generic advice.

Keep the total under 200 words. Use simple language; explain jargon.
"#;

    let user = format!(
        "## Workflow: {} (v{})\nDescription: {}\nRules: {total}, succeeded: {completed}, failed: {failed}\n\n## Per-rule outcomes\n{}\n\n## Per-rule timings\n{}\n\nInterpret these results.",
        config.workflow.name,
        config.workflow.version,
        config.workflow.description.as_deref().unwrap_or("(none)"),
        if per_rule.is_empty() {
            "(no per-rule execution records available — legacy checkpoint)".to_string()
        } else {
            per_rule.join("\n")
        },
        if benchmarks.is_empty() {
            "(no checkpoint benchmarks available — run the workflow first)".to_string()
        } else {
            benchmarks.join("\n")
        }
    );

    (system.to_string(), user)
}

/// Plain-language interpretation of execution outcomes: what succeeded,
/// what the key metrics mean, caveats, and suggested next steps.
///
/// Returns `(model_name, interpretation_text)` — the caller decides where
/// it goes (stderr + report section). Nothing is printed here: stdout is
/// reserved for the report body (issue #83 P1-2).
async fn interpret_report_with_ai(
    _workflow: &std::path::Path,
    config: &WorkflowConfig,
    checkpoint: Option<&oxo_flow_core::executor::CheckpointState>,
    provider: &oxo_flow_ai::provider::AiProvider,
) -> Result<(String, String)> {
    let model = provider.model().unwrap_or_else(|| "default".into());

    let (system, user) = build_interpretation_prompt(config, checkpoint);

    use oxo_flow_ai::types::Message;
    let messages = vec![Message::system(&system), Message::user(&user)];
    let response = provider.chat_with_tools(&messages, &[]).await?;
    let text = response.content.unwrap_or_default();

    Ok((model, text))
}

// ── Unit tests ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::{
        build_interpretation_prompt, parse_hms_to_secs, parse_maxrss_to_mb, report_extension,
        resolve_report_format, resolve_report_workflow, short_checksum,
    };

    fn config_for(rules_toml: &str) -> oxo_flow_core::config::WorkflowConfig {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(&wf, rules_toml).unwrap();
        // The returned config owns its data, so the tempdir can drop here.
        oxo_flow_core::config::WorkflowConfig::from_file(&wf).unwrap()
    }

    #[test]
    fn interpretation_prompt_carries_rule_outcomes_and_stderr() {
        let config = config_for(
            "[workflow]\nname = \"t\"\nversion = \"0.1\"\n\n[[rules]]\nname = \"count_reads\"\noutput = [\"out/x.txt\"]\nshell = \"true\"\n",
        );
        let mut cp = oxo_flow_core::executor::CheckpointState::new();
        cp.failed_rules.insert("count_reads".into());
        cp.rule_runs.insert(
            "count_reads".into(),
            oxo_flow_core::executor::checkpoint::RuleRunRecord {
                started_at: None,
                finished_at: None,
                status: None,
                skip_reason: None,
                signal: None,
                exit_code: Some(1),
                command: None,
                stderr_tail: Some(
                    "zcat: can't stat: data/reads/sample_R1.fastq.gz: No such file or directory\n"
                        .into(),
                ),
                stdout_tail: Some("Reads processed: 0 (input missing)\n".into()),
                caption: None,
                ..Default::default()
            },
        );
        let (system, user) = build_interpretation_prompt(&config, Some(&cp));
        assert!(user.contains("count_reads: FAILED, exit 1"));
        assert!(user.contains("zcat: can't stat"));
        // Issue #691: stdout excerpt reaches the prompt too.
        assert!(user.contains("Reads processed: 0 (input missing)"));
        // The model must be told to quote evidence, not guess.
        assert!(system.contains("Diagnosis rules"));
    }

    #[test]
    fn interpretation_prompt_reads_the_full_tail_from_the_sidecar() {
        // OPT-02: the prompt wants the NEWEST output. A record whose inline
        // tail is a 2 KiB excerpt and whose sidecar holds the full capped
        // tail feeds the model the sidecar text; a record whose sidecar is
        // MISSING falls back to the excerpt's newest half — never to
        // nothing, and never to the excerpt's oldest bytes.
        let config = config_for(
            "[workflow]\nname = \"t\"\nversion = \"0.1\"\n\n[[rules]]\nname = \"align\"\noutput = [\"out/x.txt\"]\nshell = \"true\"\n",
        );
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".oxo-flow").join("rule-logs")).unwrap();
        let full_tail: String = (0..200)
            .map(|i| format!("old progress line {i}\n"))
            .collect();
        let full_tail = format!("{full_tail}bwa: ERROR — index mismatch at the very end\n");
        std::fs::write(
            dir.path()
                .join(".oxo-flow")
                .join("rule-logs")
                .join("align.stderr.tail"),
            &full_tail,
        )
        .unwrap();
        let excerpt = format!(
            "old progress line 0\n\u{2026}\n{}",
            full_tail.lines().last().unwrap()
        );
        let mut cp = oxo_flow_core::executor::CheckpointState::new();
        cp.workdir = Some(dir.path().display().to_string());
        cp.failed_rules.insert("align".into());
        cp.rule_runs.insert(
            "align".into(),
            oxo_flow_core::executor::checkpoint::RuleRunRecord {
                exit_code: Some(2),
                stderr_tail: Some(excerpt.clone()),
                stderr_tail_sidecar: Some(".oxo-flow/rule-logs/align.stderr.tail".into()),
                stderr_tail_sidecar_bytes: Some(full_tail.len() as u64),
                ..Default::default()
            },
        );
        let (_, user) = build_interpretation_prompt(&config, Some(&cp));
        // The sidecar's END reached the prompt.
        assert!(
            user.contains("index mismatch at the very end"),
            "the full sidecar tail must reach the model"
        );
        // And a missing sidecar degrades to the excerpt's newest half.
        std::fs::remove_file(
            dir.path()
                .join(".oxo-flow")
                .join("rule-logs")
                .join("align.stderr.tail"),
        )
        .unwrap();
        let (_, user) = build_interpretation_prompt(&config, Some(&cp));
        assert!(
            user.contains("index mismatch at the very end"),
            "the excerpt's newest half must reach the model when the sidecar is gone"
        );
    }

    #[test]
    fn interpretation_prompt_marks_success_without_stderr() {
        let config = config_for(
            "[workflow]\nname = \"t\"\nversion = \"0.1\"\n\n[[rules]]\nname = \"greet\"\noutput = [\"out/x.txt\"]\nshell = \"true\"\n",
        );
        let mut cp = oxo_flow_core::executor::CheckpointState::new();
        cp.completed_rules.insert("greet".into());
        cp.rule_runs.insert(
            "greet".into(),
            oxo_flow_core::executor::checkpoint::RuleRunRecord {
                started_at: None,
                finished_at: None,
                status: None,
                skip_reason: None,
                signal: None,
                exit_code: Some(0),
                command: None,
                stderr_tail: None,
                stdout_tail: None,
                caption: None,
                ..Default::default()
            },
        );
        let (_, user) = build_interpretation_prompt(&config, Some(&cp));
        assert!(user.contains("greet: succeeded, exit 0"));
        assert!(!user.contains("stderr:"));
    }

    #[test]
    fn interpretation_prompt_degrades_gracefully_without_rule_runs() {
        let config = config_for(
            "[workflow]\nname = \"t\"\nversion = \"0.1\"\n\n[[rules]]\nname = \"greet\"\noutput = [\"out/x.txt\"]\nshell = \"true\"\n",
        );
        let cp = oxo_flow_core::executor::CheckpointState::new();
        let (_, user) = build_interpretation_prompt(&config, Some(&cp));
        assert!(user.contains("no per-rule execution records available"));
    }

    #[test]
    fn interpretation_prompt_excludes_synthetic_placeholders_but_keeps_adopted_measurements() {
        use oxo_flow_core::executor::checkpoint::BenchmarkRecord;
        let config = config_for(
            "[workflow]\nname = \"t\"\nversion = \"0.1\"\n\n[[rules]]\nname = \"align\"\nshell = \"true\"\n",
        );
        let mut cp = oxo_flow_core::executor::CheckpointState::new();
        let bench = |rule: &str, wall: f64, recorded_as: Option<&str>| BenchmarkRecord {
            rule: rule.to_string(),
            wall_time_secs: wall,
            max_memory_mb: None,
            memory_limit_mb: None,
            cpu_seconds: None,
            retries: 0,
            recorded_as: recorded_as.map(str::to_string),
        };
        cp.benchmarks.insert(
            "cached".into(),
            bench("cached", 0.0, Some("outputs up-to-date")),
        );
        cp.benchmarks.insert(
            "adopted".into(),
            bench("adopted", 12.0, Some("adopted from slurm job 101")),
        );
        cp.benchmarks
            .insert("local".into(), bench("local", 2.5, None));

        let (_, user) = build_interpretation_prompt(&config, Some(&cp));

        assert!(user.contains("- adopted: 12.0s"), "got: {user}");
        assert!(user.contains("- local: 2.5s"), "got: {user}");
        assert!(
            !user.contains("cached"),
            "synthetic placeholder must not be reported as a timing: {user}"
        );
    }

    #[test]
    fn report_extension_follows_the_requested_format() {
        // The auto-discovery path hard-coded `.html`, so `report -f json`
        // wrote a JSON document into `report-<stamp>.html` (audit finding).
        assert_eq!(report_extension("json"), "json");
        assert_eq!(report_extension("md"), "md");
        assert_eq!(report_extension("markdown"), "md");
        assert_eq!(report_extension("pdf"), "pdf");
        assert_eq!(report_extension("html"), "html");
        assert_eq!(report_extension("htm"), "html");
    }

    #[test]
    fn resolve_report_format_precedence_explicit_flag_then_extension_then_config() {
        // Issue #1013 H2: [report].format supplies the default when neither
        // -f nor a recognizable -o extension selects one.
        let f = |s: &str| s.to_string();
        // Explicit -f beats everything.
        assert_eq!(
            resolve_report_format(Some("md".to_string()), Some("json"), &[f("json"), f("pdf")]),
            "md"
        );
        // Recognized -o extension beats [report].format.
        assert_eq!(
            resolve_report_format(None, Some("json"), &[f("pdf")]),
            "json"
        );
        assert_eq!(
            resolve_report_format(None, Some("markdown"), &[f("pdf")]),
            "md"
        );
        assert_eq!(
            resolve_report_format(None, Some("pdf"), &[f("json")]),
            "pdf"
        );
        // Unrecognized extension falls through to the config default.
        assert_eq!(
            resolve_report_format(None, Some("txt"), &[f("json")]),
            "json"
        );
        // First config entry wins; the rest warn (multi-entry case).
        assert_eq!(
            resolve_report_format(None, Some("txt"), &[f("md"), f("json")]),
            "md"
        );
        // No flag, no extension, no config — html (issue #83 P2-2).
        assert_eq!(resolve_report_format(None, None, &[]), "html");
        // A config entry survives an absent -o entirely.
        assert_eq!(resolve_report_format(None, None, &[f("json")]), "json");
    }

    #[test]
    fn short_checksum_cuts_on_a_char_boundary() {
        // A hand-edited checkpoint can carry non-ASCII: byte-slicing at a
        // fixed offset panicked (audit finding).
        assert_eq!(short_checksum("sha256:abcdefghijklmnop"), "abcdefghijkl");
        assert_eq!(short_checksum("abcdefghijkl"), "abcdefghijkl");
        assert_eq!(short_checksum("short"), "short");
        // 12 bytes would split the 5th char here; the cut must back off.
        let value = "ααααααααααααα";
        let shortened = short_checksum(value);
        assert!(value.starts_with(&shortened));
        assert_eq!(shortened.chars().count(), 12);
    }

    /// With no explicit workflow, `report --versions-yml` must still pick
    /// up the auto-discovered checkpoint — its `workflow_git_sha` feeds the
    /// versions document (issue #280 follow-up: the early exit previously
    /// dropped `resolved.checkpoint`).
    #[test]
    fn versions_yml_resolution_carries_discovered_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(&wf, "[workflow]\nname = \"t\"\nversion = \"0.1\"\n").unwrap();
        // Discovering from the workflow's own directory with no
        // checkpoint on disk yields None — but the plumbing must be
        // exercised end-to-end (explicit --checkpoint is tested via
        // load_checkpoint; here we pin the None fallback path).
        let resolved =
            resolve_report_workflow(Some(wf.clone()), None, Some(dir.path()), None, false).unwrap();
        assert_eq!(resolved.workflow, wf);
        assert!(resolved.checkpoint.is_none());
        assert!(resolved.checkpoint_path.is_none());
    }

    #[test]
    fn hms_parser_handles_sacct_formats() {
        assert_eq!(parse_hms_to_secs("00:02"), Some(2.0));
        assert_eq!(parse_hms_to_secs("00:02:30"), Some(150.0));
        assert_eq!(parse_hms_to_secs("01:02:03"), Some(3723.0));
        assert_eq!(parse_hms_to_secs("1-00:00:00"), Some(86_400.0));
        assert_eq!(
            parse_hms_to_secs("2-12:30:15"),
            Some(2.0 * 86_400.0 + 12.0 * 3600.0 + 30.0 * 60.0 + 15.0)
        );
        assert_eq!(parse_hms_to_secs("00:00:00.5"), Some(0.5));
        assert_eq!(parse_hms_to_secs("00:00:01.25"), Some(1.25));
        assert_eq!(parse_hms_to_secs("  00:05  "), Some(5.0));
        assert_eq!(parse_hms_to_secs("0"), Some(0.0));
        assert_eq!(parse_hms_to_secs(""), None);
        assert_eq!(parse_hms_to_secs("abc"), None);
        assert_eq!(parse_hms_to_secs("1:2:3:4"), None);
    }

    /// Issue #1774: the `--acct` surface must not diverge from the scheduler
    /// adapter. `parse_hms_to_secs` delegates to the shared core parser;
    /// this table pins every grammar form on BOTH surfaces to one answer.
    #[test]
    fn hms_parser_matches_the_shared_core_parser() {
        use oxo_flow_core::backend::cluster::parse_accounting_duration_secs_f64;
        let cases = [
            "00:02",
            "00:02:30",
            "01:02:03",
            "1-00:00:00",
            "2-12:30:15",
            "00:00:00.5",
            "00:00:01.25",
            "00:00:04.500",
            "1-00:00:00.25",
            "  00:05  ",
            "0",
            "",
            "abc",
            "1:2:3:4",
            "UNLIMITED",
            "INVALID",
            "00:00:04.",
        ];
        for raw in cases {
            assert_eq!(
                parse_hms_to_secs(raw),
                parse_accounting_duration_secs_f64(raw),
                "surfaces disagree for {raw:?}"
            );
        }
        // Spot-check the shared answers so a simultaneous change to both
        // surfaces cannot silently move the contract.
        assert_eq!(parse_hms_to_secs("00:00:04.500"), Some(4.5));
        assert_eq!(parse_hms_to_secs("00:00:00.5"), Some(0.5));
        assert_eq!(parse_hms_to_secs("1-00:00:00.25"), Some(86_400.25));
        assert_eq!(parse_hms_to_secs("UNLIMITED"), None);
        assert_eq!(parse_hms_to_secs("INVALID"), None);
        // The scheduler adapters truncate the same grammar to whole seconds
        // at the u64 TerminalRecord boundary (issue #1774); `--acct` keeps
        // the fraction, which is the only difference between the surfaces.
    }

    #[test]
    fn maxrss_parser_matches_the_shared_core_parser() {
        // Task-7c M-3: the --acct surface must not diverge from the
        // scheduler adapter. `parse_maxrss_to_mb` delegates to the core
        // parser; this table pins every suffix form on BOTH surfaces to one
        // answer.
        let cases = [
            "1K", "1KB", "1M", "1MB", "1G", "1GB", "1T", "2048", "12345c", "12345C", "512Mn",
            "512Kc", "512Mc", "2048c", "0c", "2048kb", "128.2M", "1.5G", "0", "0K", "0C", "0.0G",
            "", "12X", "abc",
        ];
        for raw in cases {
            assert_eq!(
                parse_maxrss_to_mb(raw),
                oxo_flow_core::backend::cluster::parse_rss_mb(raw),
                "surfaces disagree for {raw:?}"
            );
        }
        // Spot-check the shared answers so a simultaneous change to both
        // surfaces cannot silently move the contract.
        assert_eq!(parse_maxrss_to_mb("2048K"), Some(2));
        assert_eq!(parse_maxrss_to_mb("512M"), Some(512));
        assert_eq!(parse_maxrss_to_mb("1G"), Some(1024));
        assert_eq!(parse_maxrss_to_mb("1.5G"), Some(1536));
        assert_eq!(parse_maxrss_to_mb("2k"), Some(1)); // 2 KiB rounds up to 1 MB
        // Bare = KB: sacct's convention and the backend TerminalRecord
        // parser agree, so both tables report the same job the same way
        // (issue #740 — they used to disagree 1024×).
        assert_eq!(parse_maxrss_to_mb("2048"), Some(2));
        assert_eq!(parse_maxrss_to_mb("123456789c"), Some(118)); // 117.7… rounds to 118
        assert_eq!(parse_maxrss_to_mb("1K"), Some(1)); // never a fabricated 0
        // Positional `c`: after a unit letter it is the per-core qualifier
        // (`512Mc` = 512 MiB); directly after the number it is bytes.
        assert_eq!(parse_maxrss_to_mb("512Kc"), Some(1));
        assert_eq!(parse_maxrss_to_mb("512Mc"), Some(512));
        assert_eq!(parse_maxrss_to_mb("2048c"), Some(1));
        // Zero is SLURM's "not reported" sentinel (review I3).
        assert_eq!(parse_maxrss_to_mb("0"), None);
        assert_eq!(parse_maxrss_to_mb("0K"), None);
        assert_eq!(parse_maxrss_to_mb("0.0G"), None);
        assert_eq!(parse_maxrss_to_mb("  8G  "), Some(8192));
        assert_eq!(parse_maxrss_to_mb(""), None);
        assert_eq!(parse_maxrss_to_mb("12X"), None);
        assert_eq!(parse_maxrss_to_mb("abc"), None);
    }

    /// Issue #1445 L1: a sacct export lists several rows per job (the
    /// allocation, `.batch`, `.extern`, and step rows) and — for a retried
    /// rule — several job ids under one JobName. The merge must aggregate
    /// like the scheduler adapter (`parse_sacct`): max `MaxRSS`/`TotalCPU`
    /// over every row of ONE attempt (those columns are populated on step
    /// rows only), the allocation row for elapsed/state, and the latest
    /// attempt (highest numeric job id) selected.
    #[test]
    fn acct_merge_aggregates_rows_and_selects_the_latest_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let csv = dir.path().join("sacct.csv");
        std::fs::write(
            &csv,
            "JobID,JobName,State,Elapsed,CPUTime,MaxRSS\n\
             101,align,FAILED,00:00:10,,\n\
             101.batch,align,FAILED,00:00:10,00:00:08,100M\n\
             102,align,COMPLETED,00:01:00,,\n\
             102.batch,align,COMPLETED,00:01:00,,\n\
             102.0,align,COMPLETED,00:01:00,00:04:00,700M\n",
        )
        .unwrap();

        let rows = super::parse_acct_csv(&csv).unwrap();
        let merged = super::merge_acct_rows(rows, &["align".to_string()]);
        assert_eq!(merged.len(), 1);
        let row = &merged[0];
        assert_eq!(
            row.jobid, "102",
            "the checkpoint describes the latest attempt; the highest job id is it"
        );
        assert_eq!(row.state, "COMPLETED");
        assert_eq!(
            row.elapsed_secs,
            Some(60.0),
            "allocation row carries elapsed"
        );
        assert_eq!(
            row.cpu_secs,
            Some(240.0),
            "TotalCPU is populated on step rows; take the max over the attempt's rows"
        );
        assert_eq!(
            row.max_rss_mb,
            Some(700),
            "MaxRSS is populated on step rows; take the max over the attempt's rows"
        );
    }

    /// Issue #1445 L1 review: the grouping boundaries the merge implements
    /// must be pinned — non-numeric job ids (file-order fallback), a blank
    /// JobID alongside real ids (ignored), array elements sharing a base id
    /// (one record, max over rows), and an export with no JobID at all
    /// (single attempt, max over rows).
    #[test]
    fn acct_merge_handles_non_numeric_blank_and_array_ids() {
        let dir = tempfile::tempdir().unwrap();
        let csv = dir.path().join("sacct.csv");
        std::fs::write(
            &csv,
            "JobID,JobName,State,Elapsed,CPUTime,MaxRSS\n\
             jobA,nonnum,FAILED,00:00:01,00:00:01,10M\n\
             jobB,nonnum,COMPLETED,00:00:09,00:00:09,90M\n\
             ,blank,COMPLETED,00:00:30,00:00:30,999M\n\
             777,blank,COMPLETED,00:00:02,00:00:02,20M\n\
             12345_0,array,COMPLETED,00:01:00,00:01:00,100M\n\
             12345_1,array,COMPLETED,00:03:00,00:03:00,300M\n\
             ,nojobid,COMPLETED,00:00:04,00:00:04,5M\n\
             ,nojobid,COMPLETED,00:00:06,00:00:06,50M\n",
        )
        .unwrap();

        let rows = super::parse_acct_csv(&csv).unwrap();
        let names = ["array", "blank", "nojobid", "nonnum"];
        let merged = super::merge_acct_rows(rows, &names.map(str::to_string));
        assert_eq!(merged.len(), names.len(), "one record per rule");
        let by_rule = |name: &str| {
            merged
                .iter()
                .find(|row| row.rule == name)
                .unwrap_or_else(|| panic!("no record for {name}"))
        };

        // Non-numeric ids: no numeric ordering exists, so the last
        // submission in file order is the latest.
        let nonnum = by_rule("nonnum");
        assert_eq!(nonnum.jobid, "jobB");
        assert_eq!(nonnum.state, "COMPLETED");
        assert_eq!(nonnum.elapsed_secs, Some(9.0));
        assert_eq!(nonnum.max_rss_mb, Some(90));

        // A blank JobID cell names no submission; with real ids present it
        // is ignored rather than merged into another attempt.
        let blank = by_rule("blank");
        assert_eq!(blank.jobid, "777");
        assert_eq!(blank.max_rss_mb, Some(20));
        assert_eq!(blank.elapsed_secs, Some(2.0));

        // Array elements share their base id: one submission, no allocation
        // row, so state/elapsed fall back to the rows themselves and every
        // metric is the max over rows.
        let array = by_rule("array");
        assert_eq!(array.jobid, "12345_0");
        assert_eq!(array.state, "COMPLETED");
        assert_eq!(array.elapsed_secs, Some(180.0));
        assert_eq!(array.cpu_secs, Some(180.0));
        assert_eq!(array.max_rss_mb, Some(300));

        // Without any JobID every row belongs to the single attempt.
        let nojobid = by_rule("nojobid");
        assert_eq!(nojobid.jobid, "");
        assert_eq!(nojobid.elapsed_secs, Some(6.0));
        assert_eq!(nojobid.cpu_secs, Some(6.0));
        assert_eq!(nojobid.max_rss_mb, Some(50));
    }

    /// Issue #1445 L1: with the batch/allocation `MaxRSS` cells empty (the
    /// typical export), the pre-fix merge reported no memory at all and
    /// reconciliation silently skipped `max_rss_bytes`. The step row's
    /// figure must reach the raw side so memory IS compared.
    #[test]
    fn acct_reconciliation_compares_memory_reported_only_on_step_rows() {
        let dir = tempfile::tempdir().unwrap();
        let csv = dir.path().join("sacct.csv");
        std::fs::write(
            &csv,
            "JobID,JobName,State,Elapsed,CPUTime,MaxRSS\n\
             101,align,COMPLETED,00:01:00,,\n\
             101.batch,align,COMPLETED,00:01:00,,\n\
             101.0,align,COMPLETED,00:01:00,00:04:00,500M\n",
        )
        .unwrap();

        let started = chrono::Utc::now() - chrono::Duration::seconds(60);
        let mut cp = oxo_flow_core::executor::CheckpointState::new();
        cp.mark_completed(
            "align",
            oxo_flow_core::executor::checkpoint::BenchmarkRecord {
                rule: "align".to_string(),
                wall_time_secs: 60.0,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: Some(240.0),
                retries: 0,
                recorded_as: None,
            },
        );
        cp.rule_runs.insert(
            "align".to_string(),
            oxo_flow_core::executor::checkpoint::RuleRunRecord {
                exit_code: Some(0),
                started_at: Some(started),
                finished_at: Some(started + chrono::Duration::seconds(60)),
                command: None,
                stderr_tail: None,
                stdout_tail: None,
                caption: None,
                status: Some("success".to_string()),
                skip_reason: None,
                signal: None,
                ..Default::default()
            },
        );
        cp.resource_usage.insert(
            "align".to_string(),
            oxo_flow_core::resource_ledger::ResourceUsage {
                max_rss_bytes: Some(500 * 1024 * 1024),
                cpu_seconds: Some(240.0),
                source: Some(super::ResourceSource {
                    backend: "slurm".to_string(),
                    tool: "sacct".to_string(),
                    ..super::ResourceSource::default()
                }),
                ..Default::default()
            },
        );

        let executed = super::executed_rule_names(&cp);
        let raw = super::load_raw_accounting_totals(&csv, &executed).unwrap();
        let ledger = super::build_resource_ledger(&cp, None, None, Some(&raw));
        let reconciliation = ledger.run.reconciliation.expect("raw side present");
        assert!(
            reconciliation
                .compared_metrics
                .iter()
                .any(|m| m == "max_rss_bytes"),
            "memory must be compared, not skipped: {:?}",
            reconciliation.skipped_metrics
        );
        assert!(
            !reconciliation
                .skipped_metrics
                .iter()
                .any(|m| m.starts_with("max_rss_bytes")),
            "memory reconciliation must not be skipped: {:?}",
            reconciliation.skipped_metrics
        );
        assert!(
            ledger.run.conflicts.is_empty(),
            "the two sides agree: {:?}",
            ledger.run.conflicts
        );
    }
}
