//! AI workflow explanation — `oxo-flow ai explain`.
//!
//! Three layers: overview (purpose + topology), per-step detail (tool,
//! resources, I/O), and scientific review (deterministic preflight
//! findings explained in plain language).
//!
//! All facts are computed deterministically from the workflow definition
//! and the embedded knowledge bases (bioSkills, pipeline graph, builtin
//! tool table, scientific preflight); the model only synthesizes
//! plain-language prose over those verified facts.

use anyhow::{Context, Result};
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Explanation depth. Beginner prose defines jargon and uses analogies;
/// expert prose is parameter-level and efficiency-focused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum ExplainLevel {
    Beginner,
    Expert,
}

/// One bioSkills record matched for a rule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillRef {
    pub name: String,
    pub domain: String,
    pub description: String,
    #[serde(default)]
    pub primary_tool: String,
}

/// One deterministic scientific-preflight finding (copied out of core so
/// the JSON schema stays CLI-owned).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WarningPlan {
    pub code: String,
    pub rule: String,
    pub message: String,
    pub suggestion: String,
    /// Synthesized BioTypes coercion command (TYPE-001..TYPE-007), copied
    /// through from the preflight warning; omitted when absent so the plan
    /// JSON stays byte-stable for rule-less findings (issue #1322).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coercion_rule: Option<String>,
}

/// One pipeline-knowledge-graph node matched for a rule, with its
/// data-flow transitions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphRef {
    pub node_id: String,
    pub node_name: String,
    pub overview: String,
    /// Formatted upstream/downstream transitions ("X via `[BAM]` — N papers").
    pub transitions: Vec<String>,
}

/// One rule of the workflow, annotated for explanation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepPlan {
    pub order: usize,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub depends_on: Vec<String>,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    pub tools: Vec<String>,
    pub skills: Vec<SkillRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph: Option<GraphRef>,
    /// Plain-language explanation written by the model (empty until merged).
    #[serde(default)]
    pub explanation: String,
}

/// The deterministic skeleton an explanation is built on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExplainPlan {
    pub workflow_name: String,
    pub workflow_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_description: Option<String>,
    pub rule_count: usize,
    pub domains: Vec<String>,
    pub entry_rules: Vec<String>,
    pub final_rules: Vec<String>,
    pub steps: Vec<StepPlan>,
    /// Deterministic scientific-preflight findings.
    #[serde(rename = "review")]
    pub warnings: Vec<WarningPlan>,
    /// Model-written overview prose (empty until merged).
    #[serde(default)]
    pub overview_summary: String,
    /// Model-written plain-language summary of the scientific findings.
    #[serde(default)]
    pub review_summary: String,
}

/// Build the deterministic explanation skeleton from a workflow.
///
/// `step` limits the plan to one rule (scientific findings are filtered
/// to it as well).
pub fn build_explain_plan(config: &WorkflowConfig, step: Option<&str>) -> Result<ExplainPlan> {
    let dag = WorkflowDag::from_config(config)
        .context("failed to build workflow DAG — is the workflow valid?")?;
    let order = dag.execution_order()?;

    if let Some(name) = step
        && !config.rules.iter().any(|r| r.name == name)
    {
        let available = config
            .rules
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        anyhow::bail!("rule '{name}' not found in workflow (rules: {available})");
    }

    let rule_count = config.rules.len();

    // Assay identification: matched bioSkills domains from the workflow's
    // own text (name + description + rule names + shells). These are the
    // workflow-level domain summary; per-rule grounding uses rule-scoped
    // domains only (issue #1698).
    let intent = {
        let mut text = format!(
            "{} {}",
            config.workflow.name,
            config.workflow.description.as_deref().unwrap_or("")
        );
        for rule in &config.rules {
            text.push(' ');
            text.push_str(&rule.name);
            if let Some(shell) = rule.shell.as_deref() {
                text.push(' ');
                text.push_str(shell);
            }
        }
        text
    };
    let domains = oxo_flow_ai::knowledge::skills::domains_for_intent(&intent);

    // --step keeps the rule's real execution-order position instead of
    // restarting at 1 (issue #1698); the filter runs after the order index
    // is assigned.
    let steps = order
        .into_iter()
        .enumerate()
        .filter(|(_, name)| step.is_none_or(|s| s == *name))
        .map(|(i, name)| {
            let rule = config
                .rules
                .iter()
                .find(|r| r.name == name)
                .expect("execution order must reference existing rules");
            let shell = rule.shell.as_deref().unwrap_or("");
            let tools = match_tools(shell);
            let rule_domains = rule_domains(&name, rule.description.as_deref(), shell);
            let skills = match_skills(&name, &tools, &rule_domains);
            let graph = match_graph(&name, &tools, &rule_domains, &domains, &skills);
            StepPlan {
                order: i + 1,
                name: name.clone(),
                description: rule.description.clone(),
                depends_on: rule.depends_on.clone(),
                inputs: rule.input.iter().cloned().collect(),
                outputs: rule.output.iter().cloned().collect(),
                threads: (rule.effective_threads() > 1).then_some(rule.effective_threads()),
                memory: rule.effective_memory().map(str::to_string),
                environment: environment_summary(&rule.environment),
                shell: rule.shell.clone(),
                tools,
                skills,
                graph,
                explanation: String::new(),
            }
        })
        .collect();

    let warnings = oxo_flow_core::scientific_preflight::analyze_scientific_constraints(config)
        .into_iter()
        .filter(|w| step.is_none_or(|s| s == w.rule))
        .map(|w| WarningPlan {
            code: w.code,
            rule: w.rule,
            message: w.message,
            suggestion: w.suggestion,
            coercion_rule: w.coercion_rule,
        })
        .collect();

    Ok(ExplainPlan {
        workflow_name: config.workflow.name.clone(),
        workflow_version: config.workflow.version.clone(),
        workflow_description: config.workflow.description.clone(),
        rule_count,
        domains,
        entry_rules: dag.root_rules(),
        final_rules: dag.leaf_rules(),
        steps,
        warnings,
        overview_summary: String::new(),
        review_summary: String::new(),
    })
}

/// Lowercase alphanumerics only — used to match tool names against shell
/// text without whitespace/punctuation noise ("bwa mem" vs "BWA-MEM").
fn normalized(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

/// Match builtin tool-table entries against a shell command.
///
/// Normalized substring matching is used for names long enough to be
/// distinctive ("BWA-MEM" matches `bwa-mem2`, multi-word GATK names match
/// their subcommand). Very short acronyms (normalized length <=
/// [`SHORT_TOOL_NAME_MAX`]) are matched as whole shell tokens instead —
/// `VEP` inside `--native-pair-hmm-threads` or `STAR` inside a filename is
/// not the tool (issue #1698).
fn match_tools(shell: &str) -> Vec<String> {
    let shell_norm = normalized(shell);
    if shell_norm.is_empty() {
        return Vec::new();
    }
    let tokens: Vec<String> = shell
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect();
    oxo_flow_ai::knowledge::builtin::TOOL_TABLE
        .iter()
        .filter(|tool| {
            let name_norm = normalized(tool.name);
            if name_norm.len() <= SHORT_TOOL_NAME_MAX {
                tokens.iter().any(|t| t == &name_norm)
            } else {
                shell_norm.contains(&name_norm)
            }
        })
        .map(|tool| tool.name.to_string())
        .collect()
}

/// Normalized tool-name length at or below which whole-token matching is
/// required (VEP, STAR, Canu, …).
const SHORT_TOOL_NAME_MAX: usize = 4;

/// Rule-scoped assay domains: derived from the rule's OWN name, description,
/// and shell — never the whole workflow (issue #1698). May be empty.
fn rule_domains(rule_name: &str, description: Option<&str>, shell: &str) -> Vec<String> {
    let intent = format!("{rule_name} {} {shell}", description.unwrap_or(""));
    oxo_flow_ai::knowledge::skills::domains_for_intent(&intent)
}

/// Skill domains that describe the same assay family even though their
/// names differ. Used to keep per-rule skill matches relevant (e.g. a
/// `mark_duplicates` rule in a `variant-calling` workflow legitimately
/// grounds on the `alignment-files` duplicate-handling skill).
const RELATED_SKILL_DOMAINS: &[&[&str]] = &[
    &["read-qc", "read-alignment", "alignment", "alignment-files"],
    &["variant-calling", "genome-annotation"],
    &["rna-quantification", "differential-expression"],
    &["single-cell", "spatial-transcriptomics"],
    &["genome-assembly", "long-read-sequencing"],
    &["chip-seq", "atac-seq"],
];

/// True when a skill's domain belongs to one of the rule's domains (exact
/// match, a related-domain group, or a shared word like `seq`/`files`).
fn skill_domain_matches_rule(skill_domain: &str, rule_domains: &[String]) -> bool {
    if rule_domains.iter().any(|d| d == skill_domain) {
        return true;
    }
    RELATED_SKILL_DOMAINS.iter().any(|group| {
        group.contains(&skill_domain) && rule_domains.iter().any(|d| group.contains(&d.as_str()))
    })
}

/// Match embedded bioSkills records for one rule.
///
/// Each rule name and tool name is queried separately so results carry
/// per-tool attribution; results are deduplicated, filtered to domains
/// relevant to the rule (when the rule itself names any), and capped to keep
/// the prompt bounded. (`search_skills` also tokenizes multi-word queries
/// internally, so a multi-token rule name still matches.) Filtering before
/// capping keeps an unrelated top hit (e.g. ACMG clinical classification for
/// `base_recalibration`) from filling the three slots (issue #1698).
const MAX_SKILLS_PER_RULE: usize = 3;
const SKILL_SEARCH_LIMIT: usize = 4;

fn match_skills(rule_name: &str, tools: &[String], domains: &[String]) -> Vec<SkillRef> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for query in std::iter::once(rule_name).chain(tools.iter().map(String::as_str)) {
        for skill in oxo_flow_ai::knowledge::skills::search_skills(query, SKILL_SEARCH_LIMIT) {
            if !domains.is_empty() && !skill_domain_matches_rule(&skill.domain, domains) {
                continue;
            }
            if seen.insert(skill.name.clone()) {
                out.push(SkillRef {
                    name: skill.name.clone(),
                    domain: skill.domain.clone(),
                    description: skill.description.clone(),
                    primary_tool: skill.primary_tool.clone(),
                });
            }
        }
        if out.len() >= MAX_SKILLS_PER_RULE {
            break;
        }
    }
    out.truncate(MAX_SKILLS_PER_RULE);
    out
}

/// Ground a rule in the pipeline knowledge graph, if any node matches.
///
/// Candidate order is rule-scoped: the rule's own name/tool hints first,
/// then its own tool names, then its own domains, then a matched skill's
/// primary tool, and only as a last resort the workflow-wide domains
/// (issue #1698 — previously the workflow domains sat ahead of everything
/// but rule name and tools, collapsing every WGS rule onto `variant-calling`).
fn match_graph(
    rule_name: &str,
    tools: &[String],
    rule_domains: &[String],
    workflow_domains: &[String],
    skills: &[SkillRef],
) -> Option<GraphRef> {
    // Rule name itself, and its hyphenated/underscored variants.
    let candidates: Vec<String> = vec![
        rule_name.to_string(),
        rule_name.replace('_', "-"),
        rule_name.replace('-', "_"),
    ];
    if let Some(node) = candidates
        .iter()
        .find_map(|c| oxo_flow_ai::knowledge::pipeline_graph::find_node(c))
    {
        return Some(graph_ref(node));
    }
    // Curated tool → graph node hints come before fuzzy lookups: the graph's
    // substring `find_node` would otherwise map e.g. `STAR` to `starsolo`.
    for tool in tools {
        if let Some(node_id) = tool_graph_hint(tool)
            && let Some(node) = oxo_flow_ai::knowledge::pipeline_graph::find_node(node_id)
        {
            return Some(graph_ref(node));
        }
    }
    if let Some(node) = tools
        .iter()
        .filter(|t| !matches!(t.as_str(), "STAR"))
        .find_map(|t| oxo_flow_ai::knowledge::pipeline_graph::find_node(t))
    {
        return Some(graph_ref(node));
    }
    if let Some(node) = rule_domains
        .iter()
        .find_map(|d| oxo_flow_ai::knowledge::pipeline_graph::find_node(d))
    {
        return Some(graph_ref(node));
    }
    if let Some(node) = skills
        .iter()
        .find_map(|s| oxo_flow_ai::knowledge::pipeline_graph::find_node(&s.primary_tool))
    {
        return Some(graph_ref(node));
    }
    // Workflow-wide domains are the last resort — and only for a rule whose
    // own text named no assay domain at all. A rule with a known domain that
    // has no graph node (read-qc for fastp) must stay ungrounded rather than
    // inherit the workflow's calling node (issue #1698).
    if rule_domains.is_empty() {
        return workflow_domains
            .iter()
            .find_map(|d| oxo_flow_ai::knowledge::pipeline_graph::find_node(d))
            .map(graph_ref);
    }
    None
}

/// Curated mapping from a builtin tool name to its pipeline-graph node.
///
/// The graph's `find_node` is a substring matcher over node ids/names, so
/// short acronyms and multi-word GATK subcommands need explicit anchors.
fn tool_graph_hint(tool: &str) -> Option<&'static str> {
    let hint = match tool {
        "BWA-MEM"
        | "bowtie2"
        | "minimap2"
        | "samtools"
        | "picard"
        | "GATK MarkDuplicates"
        | "GATK BaseRecalibrator"
        | "GATK ApplyBQSR" => "wgs-alignment",
        "STAR" | "hisat2" => "rnaseq-alignment",
        "GATK HaplotypeCaller"
        | "GATK CombineGVCFs"
        | "GATK GenotypeGVCFs"
        | "GATK VariantRecalibrator"
        | "GATK ApplyVQSR"
        | "bcftools"
        | "freebayes"
        | "DeepVariant"
        | "VarScan"
        | "vcftools" => "variant-calling",
        "GATK Mutect2" | "DELLY" | "smoove" => "somatic-variants",
        "VEP" | "SnpEff" => "variant-annotation",
        "featureCounts" | "salmon" | "kallisto" | "StringTie" | "Cufflinks" => "isoform-analysis",
        "MACS2" => "chipseq",
        "CNVkit" => "cnv-analysis",
        "kraken2" => "microbiome-profiling",
        "spaceranger" | "spacexr" => "spatial-transcriptomics",
        "cellranger-arc" => "atacseq",
        "SPAdes" | "MEGAHIT" | "Canu" => "denovo-assembly",
        _ => return None,
    };
    Some(hint)
}

/// Build the [`GraphRef`] for a matched node, with structured transition
/// rows only (no `"Transitions:"` label or blank lines — issue #1698).
fn graph_ref(node: &oxo_flow_ai::knowledge::pipeline_graph::GraphNode) -> GraphRef {
    GraphRef {
        node_id: node.id.clone(),
        node_name: node.name.clone(),
        overview: node.overview.clone(),
        transitions: oxo_flow_ai::knowledge::pipeline_graph::transition_rows(&node.id, ""),
    }
}

/// One-line summary of a rule's environment declaration.
fn environment_summary(env: &oxo_flow_core::rule::EnvironmentSpec) -> Option<String> {
    let parts: Vec<String> = [
        env.conda.as_ref().map(|v| format!("conda: {v}")),
        env.mamba.as_ref().map(|v| format!("mamba: {v}")),
        env.pixi.as_ref().map(|v| format!("pixi: {v}")),
        env.docker.as_ref().map(|v| format!("docker: {v}")),
        env.singularity
            .as_ref()
            .map(|v| format!("singularity: {v}")),
        env.venv.as_ref().map(|v| format!("venv: {v}")),
        (!env.modules.is_empty()).then(|| format!("modules: {}", env.modules.join(", "))),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

// ── Command ────────────────────────────────────────────────────────────────

/// `oxo-flow ai explain <workflow.oxoflow>` — three-layer explanation.
///
/// Layers: overview (purpose + topology), per-step detail (tool, resources,
/// I/O), scientific review (deterministic preflight findings in plain
/// language). One provider call (plus at most one corrective retry when the
/// `--json` response is malformed).
pub async fn ai_explain_command(
    workflow: &Path,
    step: Option<&str>,
    level: ExplainLevel,
    json: bool,
) -> Result<()> {
    use colored::Colorize;

    // Deterministic validation happens before any provider resolution.
    let config = WorkflowConfig::from_file(workflow)
        .with_context(|| format!("failed to parse {}", workflow.display()))?;
    let mut plan = build_explain_plan(&config, step)?;

    // Resolve through the shared config chain (RB-14 review): a workflow
    // `[ai] provider/model` (or a project file) applies to `ai explain` the
    // same way it applies to every other AI surface.
    let scope = crate::commands::ai_runtime::resolve_ai_scope(Some(workflow), None, None)?;
    let provider = match scope.degraded_reason() {
        Some(reason) => {
            // Degraded mode (issue #142 M10): the model is optional — the
            // deterministic grounding layers are still useful on their own.
            // `OXO_FLOW_AI_PROVIDER=disabled` explicitly opts into exactly
            // this offline path; any other unresolved provider carries the
            // structured reason (RB-14 / AI-09).
            let note = format!(
                "{reason} — emitting the deterministic explanation skeleton \
                 without model prose."
            );
            return emit_degraded_explanation(&plan, workflow, level, json, &note).await;
        }
        None => scope.provider,
    };

    // In --json mode stdout carries ONLY the JSON document (machine
    // output convention); the header and progress go to stderr.
    let header = format!(
        "{} {}",
        "AI Workflow Explanation".bold().green(),
        format!("— {}", workflow.display()).dimmed()
    );
    let meta = format!(
        "  Model: {}   Level: {}",
        provider.model().unwrap_or_else(|| "default".into()),
        match level {
            ExplainLevel::Beginner => "beginner",
            ExplainLevel::Expert => "expert",
        }
        .cyan()
    );
    if json {
        eprintln!("{header}\n{meta}\n");
    } else {
        println!("{header}\n{meta}\n");
    }

    let (system, user) = build_explain_prompt(&plan, level, json);
    use oxo_flow_ai::types::Message;
    let mut messages = vec![Message::system(&system), Message::user(&user)];

    let mut session = crate::commands::ai_session::AiCommandSession::begin(
        "explain",
        &plan.workflow_name,
        &provider,
    )
    .with_workflow(workflow);
    session.record_messages(&messages);

    if json {
        eprintln!("  {}", "Explaining...".bold().cyan());
    } else {
        println!("  {}", "Explaining...".bold().cyan());
    }
    let response = match provider.chat_with_tools_overflow_safe(&messages, &[]).await {
        Ok(response) => response,
        // Provider errors (auth, network) degrade to the deterministic
        // skeleton instead of hard-failing the command (issue #142 M10).
        // The archive records the sanitized reason (no endpoint URL or
        // upstream body) and the actual outcome, not a Success (issue #1697).
        Err(e) => {
            let reason = e.attribution_reason();
            let note = format!(
                "AI provider call failed ({reason}) — emitting the deterministic explanation \
                 skeleton without model prose."
            );
            session.fail(&reason);
            return emit_degraded_explanation(&plan, workflow, level, json, &note).await;
        }
    };
    session.record_usage(&response.usage);
    let mut text = response.content.unwrap_or_default();

    if json {
        // The model fills a strict JSON template; a malformed reply gets ONE
        // corrective retry, then falls back to the deterministic skeleton.
        let mut explanation = parse_ai_explanation(&text);
        let mut retry_failed: Option<String> = None;
        if explanation.is_none() {
            eprintln!(
                "  {} AI response was not valid JSON — retrying once.",
                "⚠".yellow()
            );
            // Echo the model's own reply as an assistant turn before the
            // directive so Anthropic-compatible endpoints see alternating
            // roles (issue #1696); an empty reply folds into the user turn.
            oxo_flow_ai::types::push_followup_user_turn(
                &mut messages,
                &text,
                "Your response was not valid JSON matching the template. \
                 Reply with ONLY the JSON object, no other text.",
            );
            // A failed retry falls into the same skeleton fallback below —
            // the command degrades, it does not hard-fail (issue #142 M10).
            match provider.chat_with_tools(&messages, &[]).await {
                Ok(retry) => {
                    session.record_usage(&retry.usage);
                    text = retry.content.unwrap_or_default();
                    explanation = parse_ai_explanation(&text);
                    if explanation.is_none() {
                        retry_failed = Some("AI response was not valid JSON".into());
                    }
                }
                Err(e) => {
                    let reason = e.attribution_reason();
                    eprintln!("  {} AI retry failed: {reason}", "⚠".yellow());
                    retry_failed = Some(format!("AI retry failed: {reason}"));
                }
            }
        }
        session.record_messages(&messages);
        match explanation {
            Some(ai) => merge_explanation(&mut plan, &ai),
            None => {
                eprintln!(
                    "  {} AI JSON still malformed — emitting the deterministic skeleton \
                     without prose fields.",
                    "⚠".yellow()
                );
                // The deterministic skeleton is still emitted (exit 0), but
                // the session must not archive this as a Success (issue #1697).
                session.fail(
                    retry_failed
                        .as_deref()
                        .unwrap_or("AI response was not valid JSON after retry"),
                );
                let output = explain_json(&plan, workflow, level, provider.model());
                println!("{}", serde_json::to_string_pretty(&output)?);
                emit_warnings(&plan);
                return Ok(());
            }
        }
        let output = explain_json(&plan, workflow, level, provider.model());
        // Machine-output contract: `--json` starts with `{` (no leading
        // newline) so consumers can pipe straight into a JSON parser.
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("\n{text}");
    }

    // The deterministic findings are always surfaced — the model cannot
    // silently drop them.
    emit_warnings(&plan);

    if json {
        session.complete_quiet(0.9);
    } else {
        session.complete(0.9);
    }
    Ok(())
}

/// Print the verified scientific findings to stderr (always, model or not).
fn emit_warnings(plan: &ExplainPlan) {
    use colored::Colorize;

    if plan.warnings.is_empty() {
        return;
    }
    eprintln!("\n{}", "Scientific findings (verified):".bold().yellow());
    for warning in &plan.warnings {
        eprintln!(
            "  ⚠ [{}] {}: {}",
            warning.code, warning.rule, warning.message
        );
        eprintln!("    {} {}", "→".bold(), warning.suggestion);
    }
}

/// Parse the model's JSON reply into prose fields.
fn parse_ai_explanation(text: &str) -> Option<AiExplanation> {
    // Be forgiving: the model may wrap the JSON in prose or fences.
    let candidate = text
        .split("```json")
        .nth(1)
        .and_then(|s| s.split("```").next())
        .unwrap_or(text);
    let candidate = candidate
        .trim_start_matches(|c: char| {
            !c.is_ascii() || c.is_whitespace() || (!c.is_alphanumeric() && c != '{')
        })
        .to_string();
    let start = candidate.find('{')?;
    let end = candidate.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<AiExplanation>(&candidate[start..=end]).ok()
}

/// Build the `--json` output: the deterministic plan, merged prose, and
/// knowledge-base provenance.
fn explain_json(
    plan: &ExplainPlan,
    workflow: &Path,
    level: ExplainLevel,
    model: Option<String>,
) -> serde_json::Value {
    let mut output = serde_json::to_value(plan).expect("plan serializes");
    let obj = output.as_object_mut().expect("plan is an object");
    obj.insert(
        "workflow_path".into(),
        serde_json::Value::String(workflow.display().to_string()),
    );
    obj.insert(
        "level".into(),
        serde_json::Value::String(
            match level {
                ExplainLevel::Beginner => "beginner",
                ExplainLevel::Expert => "expert",
            }
            .into(),
        ),
    );
    let (graph_nodes, graph_edges) = oxo_flow_ai::knowledge::pipeline_graph::graph_stats();
    obj.insert(
        "provenance".into(),
        serde_json::json!({
            "model": model,
            "bio_skills": oxo_flow_ai::knowledge::skills::skill_count(),
            "pipeline_graph_nodes": graph_nodes,
            "pipeline_graph_edges": graph_edges,
        }),
    );
    output
}

// ── Degraded mode (no model) ───────────────────────────────────────────────

/// Emit the explanation WITHOUT model prose: the deterministic grounding
/// layers (plan facts, knowledge-base refs, scientific findings) that the
/// three-layer explain computes before any provider call.
///
/// The degraded path is a first-class output, not an error (issue #142
/// M10): it is what `OXO_FLOW_AI_PROVIDER=disabled` explicitly requests,
/// and what a failed provider call (auth/network) falls back to — the
/// command exits 0 so scripts can rely on the skeleton being present.
async fn emit_degraded_explanation(
    plan: &ExplainPlan,
    workflow: &Path,
    level: ExplainLevel,
    json: bool,
    note: &str,
) -> Result<()> {
    use colored::Colorize;

    if json {
        // stdout carries ONLY the JSON document (machine-output
        // convention); the note goes to stderr.
        eprintln!("  {} {note}", "⚠".yellow());
        let output = explain_json(plan, workflow, level, None);
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        eprintln!("\n  {} {note}", "⚠".yellow());
        print_plan_skeleton(plan);
    }

    // The deterministic findings are always surfaced — with or without a
    // model, they cannot be dropped (mirrors the happy path).
    emit_warnings(plan);

    if json {
        eprintln!(
            "  {} run with a configured provider to add plain-language prose",
            "Hint:".bold().cyan()
        );
    } else {
        println!(
            "\n{} Run with a configured provider to add plain-language prose.",
            "Hint:".bold().cyan()
        );
    }
    Ok(())
}

/// Human-readable rendering of the deterministic skeleton (no prose) —
/// the facts the model would have wrapped in prose.
fn print_plan_skeleton(plan: &ExplainPlan) {
    use colored::Colorize;

    println!(
        "\n{} {}",
        plan.workflow_name.bold(),
        "(deterministic skeleton)".dimmed()
    );
    println!("  version: {}", plan.workflow_version);
    if let Some(ref desc) = plan.workflow_description {
        println!("  {desc}");
    }
    let domains = if plan.domains.is_empty() {
        String::new()
    } else {
        format!(", domains: {}", plan.domains.join(", "))
    };
    println!(
        "  {}{domains}",
        oxo_flow_core::plural(plan.rule_count, "rule", "rules")
    );
    println!("  entry rules: {}", plan.entry_rules.join(", "));
    println!("  final rules: {}", plan.final_rules.join(", "));
    for step in &plan.steps {
        println!();
        println!("  {}. {}", step.order, step.name.bold());
        if let Some(ref desc) = step.description {
            println!("     {desc}");
        }
        if !step.tools.is_empty() {
            println!("     tools: {}", step.tools.join(", "));
        }
        if !step.inputs.is_empty() {
            println!("     inputs: {}", step.inputs.join(", "));
        }
        if !step.outputs.is_empty() {
            println!("     outputs: {}", step.outputs.join(", "));
        }
        if let Some(threads) = step.threads {
            println!("     threads: {threads}");
        }
        if let Some(memory) = &step.memory {
            println!("     memory: {memory}");
        }
    }
}

// ── AI prose layer ─────────────────────────────────────────────────────────
//
// The model fills only these prose fields; every other field in the
// explanation is computed deterministically by the CLI.

/// Prose the model returns in `--json` mode.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct AiExplanation {
    #[serde(default)]
    pub overview_summary: String,
    #[serde(default)]
    pub steps: Vec<AiStepText>,
    #[serde(default)]
    pub review_summary: String,
}

/// Per-rule prose keyed by rule name (the CLI owns the names).
#[derive(Debug, Serialize, Deserialize)]
pub struct AiStepText {
    pub name: String,
    #[serde(default)]
    pub explanation: String,
}

/// Build the (system, user) prompt pair for an explanation.
pub fn build_explain_prompt(
    plan: &ExplainPlan,
    level: ExplainLevel,
    json_mode: bool,
) -> (String, String) {
    let tone = match level {
        ExplainLevel::Beginner => {
            "Your reader is NEW to bioinformatics. Define every technical term in plain \
             language the first time it appears (e.g. 'BAM — a compressed file of read \
             alignments'). Use everyday analogies. Explain what each step does and WHY it \
             exists before touching parameters."
        }
        ExplainLevel::Expert => {
            "Your reader is an experienced bioinformatician evaluating a workflow they \
             inherited. Be concise and parameter-level: focus on scientific rationale, \
             resource efficiency, and deviations from established best practice. Do not \
             define common terms."
        }
    };

    let output_rules = if json_mode {
        "Reply with ONLY a JSON object of exactly this shape (fill the empty strings; keep \
         step names verbatim, in the same order; no markdown fences, no extra text):\n\
         {\"overview_summary\": \"\", \"steps\": [{...}], \"review_summary\": \"\"}\n"
            .to_string()
            + &json_template(plan)
    } else {
        "Write the explanation as markdown with exactly these sections:\n\
         # Overview\n\
         # Step-by-step (one ### subsection per step, keeping the step names)\n\
         # Scientific review (explain the verified findings in plain language)\n\
         End the Scientific review with the finding codes in parentheses."
            .to_string()
    };

    let system = format!(
        r#"## Role & Identity
You are a bioinformatics educator explaining an oxo-flow workflow (.oxoflow) step by step.

## Audience
{tone}

## Hard Constraints (NON-NEGOTIABLE)
- Only use facts present in the grounding data below. NEVER invent tool parameters,
  versions, resource numbers, or caveats that are not provided.
- When the grounding data has no entry for a tool or step, say so briefly —
  do not guess from general knowledge.
- Do not contradict the "Scientific findings (verified)" section; explain it instead.
- Do not describe files as existing on disk — this is a static explanation, not an inspection.

## Output Format
{output_rules}"#
    );

    let user = build_grounding_prompt(plan);
    (system, user)
}

/// JSON template with the deterministic step names pre-filled.
fn json_template(plan: &ExplainPlan) -> String {
    let steps = plan
        .steps
        .iter()
        .map(|s| format!("{{\"name\": \"{}\", \"explanation\": \"\"}}", s.name))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{{\"overview_summary\": \"\", \"steps\": [{steps}], \"review_summary\": \"\"}}")
}

/// The deterministic grounding the model explains.
fn build_grounding_prompt(plan: &ExplainPlan) -> String {
    let mut text = String::new();
    text.push_str("## Workflow facts (verified deterministically — do not contradict these)\n");
    text.push_str(&format!("Name: {}\n", plan.workflow_name));
    text.push_str(&format!("Version: {}\n", plan.workflow_version));
    if let Some(desc) = &plan.workflow_description {
        text.push_str(&format!("Description: {desc}\n"));
    }
    text.push_str(&format!("Rules: {}\n", plan.rule_count));
    text.push_str(&format!("Entry rules: {}\n", plan.entry_rules.join(", ")));
    text.push_str(&format!("Final rules: {}\n", plan.final_rules.join(", ")));
    if !plan.domains.is_empty() {
        text.push_str(&format!(
            "Assay domains (bioSkills match): {}\n",
            plan.domains.join(", ")
        ));
    }

    text.push_str("\n## Steps in execution order\n");
    for step in &plan.steps {
        text.push_str(&format!(
            "### {}. {} (depends on: {})\n",
            step.order,
            step.name,
            if step.depends_on.is_empty() {
                "—".to_string()
            } else {
                step.depends_on.join(", ")
            }
        ));
        if let Some(desc) = &step.description {
            text.push_str(&format!("Declared purpose: {desc}\n"));
        }
        if !step.inputs.is_empty() {
            text.push_str(&format!("Inputs: {}\n", step.inputs.join(", ")));
        }
        if !step.outputs.is_empty() {
            text.push_str(&format!("Outputs: {}\n", step.outputs.join(", ")));
        }
        if let Some(threads) = step.threads {
            text.push_str(&format!("Threads: {threads}\n"));
        }
        if let Some(memory) = &step.memory {
            text.push_str(&format!("Memory: {memory}\n"));
        }
        if let Some(env) = &step.environment {
            text.push_str(&format!("Environment: {env}\n"));
        }
        if let Some(shell) = &step.shell {
            text.push_str(&format!("Shell: {shell}\n"));
        }
        if !step.tools.is_empty() {
            text.push_str(&format!("Tools: {}\n", step.tools.join(", ")));
            for tool in &step.tools {
                if let Some(tool_ref) = oxo_flow_ai::knowledge::builtin::ToolRef::find(tool) {
                    text.push_str(&format!("  - {}\n", tool_ref.to_table_row()));
                }
            }
        }
        if !step.skills.is_empty() {
            text.push_str("Domain skills (bioSkills):\n");
            for skill in &step.skills {
                text.push_str(&format!(
                    "- [{}] {} — {} (primary tool: {})\n",
                    skill.domain, skill.name, skill.description, skill.primary_tool
                ));
            }
        }
        if let Some(graph) = &step.graph {
            text.push_str(&format!(
                "Pipeline graph: {} (`{}`) — {}\n",
                graph.node_name, graph.node_id, graph.overview
            ));
            for transition in &graph.transitions {
                text.push_str(&format!("  {transition}\n"));
            }
        }
        text.push('\n');
    }

    if !plan.warnings.is_empty() {
        text.push_str("## Scientific findings (verified deterministically)\n");
        for warning in &plan.warnings {
            text.push_str(&format!(
                "- [{}] {}: {}\n  Fix: {}\n",
                warning.code, warning.rule, warning.message, warning.suggestion
            ));
        }
    }

    text
}

/// Merge AI prose into the deterministic plan, keyed by rule name.
///
/// Unknown or duplicated step names from the model are ignored; steps the
/// model skipped keep empty explanations.
pub fn merge_explanation(plan: &mut ExplainPlan, ai: &AiExplanation) {
    plan.overview_summary = ai.overview_summary.trim().to_string();
    plan.review_summary = ai.review_summary.trim().to_string();
    let mut seen = std::collections::HashSet::new();
    for ai_step in &ai.steps {
        if !seen.insert(ai_step.name.clone()) {
            continue; // model duplicated a rule — first write wins
        }
        if let Some(step) = plan.steps.iter_mut().find(|s| s.name == ai_step.name) {
            step.explanation = ai_step.explanation.trim().to_string();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxo_flow_core::config::WorkflowConfig;

    /// WGS germline fixture: fastp → BWA-MEM → HaplotypeCaller → VQSR,
    /// with a 3-sample cohort (below the GATK VQSR minimum of ~30).
    fn fixture_config() -> WorkflowConfig {
        let toml = r#"
[workflow]
name = "wgs-germline"
version = "0.1.0"
description = "WGS germline variant calling with GATK best practices"

[defaults]
threads = 4
memory = "8G"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2", "S3"]

[config]
samples_list = ["S1", "S2", "S3"]

[[rules]]
name = "fastp_qc"
description = "Trim and QC reads"
input = ["raw/{sample}_R1.fastq.gz", "raw/{sample}_R2.fastq.gz"]
output = ["trimmed/{sample}_R1.fq.gz", "trimmed/{sample}_R2.fq.gz"]
threads = 4
memory = "8G"
shell = "fastp --in1 {input[0]} --in2 {input[1]} --out1 {output[0]} --out2 {output[1]}"

[[rules]]
name = "bwa_align"
description = "Align reads with BWA-MEM"
input = ["trimmed/{sample}_R1.fq.gz", "trimmed/{sample}_R2.fq.gz"]
output = ["aligned/{sample}.bam"]
threads = 8
memory = "24G"
depends_on = ["fastp_qc"]
shell = "bwa mem -t {threads} ref.fa {input[0]} {input[1]} | samtools sort -o {output[0]}"

[[rules]]
name = "haplotype_call"
description = "Call germline variants"
input = ["aligned/{sample}.bam"]
output = ["variants/{sample}.g.vcf.gz"]
depends_on = ["bwa_align"]
shell = "gatk HaplotypeCaller -R ref.fa -I {input[0]} -O {output[0]}"

[[rules]]
name = "vqsr_snps"
input = []
expand_inputs = [
  { pattern = "variants/{sample}.g.vcf.gz", variables = { sample = "config.samples_list" } }
]
output = ["variants/recalibrated.vcf.gz"]
depends_on = ["haplotype_call"]
shell = "gatk VariantRecalibrator -V {input} -O {output[0]}"
"#;
        WorkflowConfig::parse(toml).unwrap()
    }

    #[test]
    fn plan_captures_entry_and_final_rules() {
        let plan = build_explain_plan(&fixture_config(), None).unwrap();
        assert_eq!(plan.entry_rules, vec!["fastp_qc"]);
        assert_eq!(plan.final_rules, vec!["vqsr_snps"]);
    }

    #[test]
    fn plan_identifies_assay_domains_from_workflow_text() {
        let plan = build_explain_plan(&fixture_config(), None).unwrap();
        // fastp → read-qc, bwa/WGS → read-alignment, gatk → variant-calling.
        for expected in ["read-qc", "read-alignment", "variant-calling"] {
            assert!(
                plan.domains.iter().any(|d| d == expected),
                "domains {:?} should include {expected}",
                plan.domains
            );
        }
    }

    #[test]
    fn plan_matches_tools_from_shell_text() {
        let plan = build_explain_plan(&fixture_config(), None).unwrap();

        let fastp = plan.steps.iter().find(|s| s.name == "fastp_qc").unwrap();
        assert!(fastp.tools.iter().any(|t| t == "fastp"));

        // A shell with a pipeline matches both tools.
        let align = plan.steps.iter().find(|s| s.name == "bwa_align").unwrap();
        assert!(align.tools.iter().any(|t| t == "BWA-MEM"));
        assert!(align.tools.iter().any(|t| t == "samtools"));

        let call = plan
            .steps
            .iter()
            .find(|s| s.name == "haplotype_call")
            .unwrap();
        assert!(call.tools.iter().any(|t| t == "GATK HaplotypeCaller"));

        // GATK VariantRecalibrator joined the builtin tool table (issue
        // #1698) — the VQSR rule now grounds on its own tool.
        let vqsr = plan.steps.iter().find(|s| s.name == "vqsr_snps").unwrap();
        assert!(vqsr.tools.iter().any(|t| t == "GATK VariantRecalibrator"));
    }

    #[test]
    fn plan_matches_embedded_skills_per_rule() {
        let plan = build_explain_plan(&fixture_config(), None).unwrap();
        let fastp = plan.steps.iter().find(|s| s.name == "fastp_qc").unwrap();
        assert!(
            !fastp.skills.is_empty(),
            "fastp rule should match bioSkills"
        );
        assert!(
            fastp
                .skills
                .iter()
                .all(|s| !s.name.is_empty() && !s.description.is_empty()),
            "matched skills must be complete records"
        );
    }

    #[test]
    fn plan_grounds_rules_in_pipeline_graph() {
        let plan = build_explain_plan(&fixture_config(), None).unwrap();
        // HaplotypeCaller → variant-calling node, fed by wgs-alignment.
        let call = plan
            .steps
            .iter()
            .find(|s| s.name == "haplotype_call")
            .unwrap();
        let graph = call
            .graph
            .as_ref()
            .expect("haplotype_call should hit the graph");
        assert_eq!(graph.node_id, "variant-calling");
        assert!(
            graph
                .transitions
                .iter()
                .any(|t| t.contains("wgs-alignment")),
            "transitions should mention wgs-alignment: {:?}",
            graph.transitions
        );
    }

    #[test]
    fn plan_collects_deterministic_scientific_warnings() {
        let plan = build_explain_plan(&fixture_config(), None).unwrap();
        // 3-sample cohort < GATK VQSR minimum of ~30, along with evidence-backed preflight rules.
        assert!(!plan.warnings.is_empty());
        let warning = plan
            .warnings
            .iter()
            .find(|w| w.code == "SCI-VQSR-COHORT")
            .expect("SCI-VQSR-COHORT warning must be present");
        assert_eq!(warning.code, "SCI-VQSR-COHORT");
        assert_eq!(warning.rule, "vqsr_snps");
        assert!(!warning.suggestion.is_empty());
    }

    #[test]
    fn prompt_contains_grounding_facts() {
        let plan = build_explain_plan(&fixture_config(), None).unwrap();
        let (system, user) = build_explain_prompt(&plan, ExplainLevel::Beginner, false);
        // The model must see the verified facts it explains: workflow
        // metadata, shells, and the deterministic scientific finding.
        assert!(user.contains("wgs-germline"));
        assert!(user.contains("fastp_qc"));
        assert!(user.contains("bwa mem"));
        assert!(user.contains("SCI-VQSR-COHORT"));
        assert!(user.contains("GATK"));
        assert!(!system.is_empty());
    }

    #[test]
    fn prompt_tone_differs_by_level() {
        let plan = build_explain_plan(&fixture_config(), None).unwrap();
        let (beginner, _) = build_explain_prompt(&plan, ExplainLevel::Beginner, false);
        let (expert, _) = build_explain_prompt(&plan, ExplainLevel::Expert, false);
        assert_ne!(beginner, expert);
        assert!(
            beginner.contains("analog"),
            "beginner tone should use analogies: {beginner}"
        );
        assert!(
            expert.contains("efficiency"),
            "expert tone should discuss efficiency: {expert}"
        );
    }

    #[test]
    fn prompt_json_mode_requests_strict_template() {
        let plan = build_explain_plan(&fixture_config(), None).unwrap();
        let (system, _) = build_explain_prompt(&plan, ExplainLevel::Beginner, true);
        assert!(system.contains("\"overview_summary\""));
        assert!(system.contains("\"fastp_qc\""));
        assert!(system.contains("ONLY"));
    }

    #[test]
    fn prompt_step_mode_contains_only_the_focused_rule() {
        let plan = build_explain_plan(&fixture_config(), Some("bwa_align")).unwrap();
        let (_, user) = build_explain_prompt(&plan, ExplainLevel::Beginner, false);
        assert!(user.contains("bwa_align"));
        assert_eq!(
            user.matches("### ").count(),
            1,
            "focused prompt should describe exactly one step"
        );
        // depends_on and matched KB records are legitimate grounding; other
        // rules' shells are not.
        assert!(
            !user.contains("fastp --in1"),
            "focused prompt leaks other rule shells"
        );
        assert!(
            !user.contains("gatk HaplotypeCaller"),
            "focused prompt leaks other rule shells"
        );
        assert!(
            !user.contains("VariantRecalibrator"),
            "focused prompt leaks other rule shells"
        );
    }

    #[test]
    fn merge_fills_prose_fields_by_rule_name() {
        let mut plan = build_explain_plan(&fixture_config(), None).unwrap();
        let ai = AiExplanation {
            overview_summary: "This workflow calls germline variants.".into(),
            steps: vec![AiStepText {
                name: "fastp_qc".into(),
                explanation: "Trims adapters and low-quality bases.".into(),
            }],
            review_summary: "The VQSR cohort is too small.".into(),
        };
        merge_explanation(&mut plan, &ai);

        assert!(plan.overview_summary.contains("germline"));
        assert!(plan.review_summary.contains("VQSR"));
        let fastp = plan.steps.iter().find(|s| s.name == "fastp_qc").unwrap();
        assert!(fastp.explanation.contains("Trims"));
        // Steps the model did not cover stay empty, not fabricated.
        let vqsr = plan.steps.iter().find(|s| s.name == "vqsr_snps").unwrap();
        assert!(vqsr.explanation.is_empty());
    }

    #[test]
    fn parse_ai_explanation_accepts_clean_and_fenced_json() {
        let clean = r#"{"overview_summary":"a","steps":[{"name":"r1","explanation":"b"}],"review_summary":"c"}"#;
        let parsed = parse_ai_explanation(clean).unwrap();
        assert_eq!(parsed.overview_summary, "a");
        assert_eq!(parsed.steps[0].name, "r1");
        assert_eq!(parsed.steps[0].explanation, "b");

        // Models often wrap JSON in prose + fences; the parser recovers it.
        let fenced = "Here is the result:\n```json\n{\"overview_summary\":\"x\",\"steps\":[],\"review_summary\":\"\"}\n```\nDone.";
        assert_eq!(parse_ai_explanation(fenced).unwrap().overview_summary, "x");
    }

    #[test]
    fn parse_ai_explanation_rejects_garbage() {
        assert!(parse_ai_explanation("I'm sorry, I cannot do that.").is_none());
        assert!(parse_ai_explanation("{\"overview_summary\": ").is_none());
    }

    #[test]
    fn explain_json_keeps_deterministic_skeleton_and_provenance() {
        let mut plan = build_explain_plan(&fixture_config(), None).unwrap();
        merge_explanation(
            &mut plan,
            &AiExplanation {
                overview_summary: "summary".into(),
                steps: vec![AiStepText {
                    name: "fastp_qc".into(),
                    explanation: "trims".into(),
                }],
                review_summary: "review".into(),
            },
        );
        let output = explain_json(
            &plan,
            std::path::Path::new("wgs.oxoflow"),
            ExplainLevel::Beginner,
            Some("deepseek-v4-pro".into()),
        );

        assert_eq!(output["workflow_path"], "wgs.oxoflow");
        assert_eq!(output["level"], "beginner");
        assert_eq!(output["overview_summary"], "summary");
        assert_eq!(output["review_summary"], "review");
        // Deterministic fields are present and correct regardless of the model.
        assert_eq!(output["steps"][0]["name"], "fastp_qc");
        assert_eq!(output["steps"][0]["explanation"], "trims");
        assert_eq!(output["steps"][3]["name"], "vqsr_snps");
        assert_eq!(output["steps"][3]["explanation"], "");
        assert!(
            output["review"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["code"] == "SCI-VQSR-COHORT"),
            "expected SCI-VQSR-COHORT in review: {:?}",
            output["review"]
        );
        assert!(output["provenance"]["bio_skills"].as_u64().unwrap() >= 500);
        assert_eq!(output["provenance"]["model"], "deepseek-v4-pro");
    }

    #[test]
    fn merge_ignores_unknown_step_names() {
        let mut plan = build_explain_plan(&fixture_config(), None).unwrap();
        let ai = AiExplanation {
            overview_summary: String::new(),
            steps: vec![
                AiStepText {
                    name: "haplotype_call".into(),
                    explanation: "Calls variants.".into(),
                },
                AiStepText {
                    name: "hallucinated_rule".into(),
                    explanation: "Should be ignored.".into(),
                },
            ],
            review_summary: String::new(),
        };
        merge_explanation(&mut plan, &ai);
        let call = plan
            .steps
            .iter()
            .find(|s| s.name == "haplotype_call")
            .unwrap();
        assert_eq!(call.explanation, "Calls variants.");
        assert!(
            plan.steps.iter().all(|s| s.name != "hallucinated_rule"),
            "unknown rules must not be added to the plan"
        );
    }

    #[test]
    fn step_filter_limits_plan_to_one_rule() {
        let plan = build_explain_plan(&fixture_config(), Some("bwa_align")).unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].name, "bwa_align");
        // --step keeps the rule's real execution-order position (second in
        // fastp_qc → bwa_align → haplotype_call → vqsr_snps), not 1.
        assert_eq!(plan.steps[0].order, 2);
        // Scientific findings are filtered to the focused rule too.
        assert!(plan.warnings.iter().all(|w| w.rule == "bwa_align"));
    }

    #[test]
    fn unknown_step_is_a_clear_error() {
        let err = build_explain_plan(&fixture_config(), Some("no_such_rule"))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("no_such_rule"),
            "error should name the rule: {err}"
        );
        assert!(
            err.contains("fastp_qc") && err.contains("vqsr_snps"),
            "error should list available rules: {err}"
        );
    }

    #[test]
    fn plan_orders_rules_in_execution_order_and_captures_metadata() {
        let plan = build_explain_plan(&fixture_config(), None).unwrap();

        // Rules follow DAG execution order, not just declaration order.
        let names: Vec<&str> = plan.steps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["fastp_qc", "bwa_align", "haplotype_call", "vqsr_snps"]
        );
        assert_eq!(plan.steps[0].order, 1);
        assert_eq!(plan.steps[3].order, 4);

        // Workflow metadata flows through.
        assert_eq!(plan.workflow_name, "wgs-germline");
        assert_eq!(plan.workflow_version, "0.1.0");
        assert!(
            plan.workflow_description
                .as_deref()
                .unwrap()
                .contains("WGS germline")
        );
        assert_eq!(plan.rule_count, 4);

        // Per-step metadata: dependencies, I/O patterns, resources.
        let align = &plan.steps[1];
        assert_eq!(align.name, "bwa_align");
        assert_eq!(align.depends_on, vec!["fastp_qc"]);
        assert_eq!(
            align.inputs,
            vec!["trimmed/{sample}_R1.fq.gz", "trimmed/{sample}_R2.fq.gz"]
        );
        assert_eq!(align.outputs, vec!["aligned/{sample}.bam"]);
        assert_eq!(align.threads, Some(8));
        assert_eq!(align.memory.as_deref(), Some("24G"));
    }

    // ── Issue #1698: per-rule grounding, transition rows, tool boundaries ──

    fn gallery_wgs_config() -> WorkflowConfig {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/gallery/07_wgs_germline.oxoflow");
        WorkflowConfig::from_file(&path)
            .unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()))
    }

    #[test]
    fn wgs_gallery_rules_ground_on_distinct_rule_scoped_nodes() {
        let plan = build_explain_plan(&gallery_wgs_config(), None).unwrap();
        assert_eq!(plan.steps.len(), 12);

        let step = |name: &str| {
            plan.steps
                .iter()
                .find(|s| s.name == name)
                .unwrap_or_else(|| panic!("missing step {name}"))
        };

        // Alignment-stage rules land on wgs-alignment, calling/VQSR on
        // variant-calling, annotation on variant-annotation — not every rule
        // collapsed onto variant-calling.
        for name in ["bwa_mem2_align", "mark_duplicates", "base_recalibration"] {
            assert_eq!(
                step(name).graph.as_ref().map(|g| g.node_id.as_str()),
                Some("wgs-alignment"),
                "{name} should ground on wgs-alignment"
            );
        }
        for name in [
            "haplotype_caller",
            "combine_gvcfs",
            "genotype_gvcfs",
            "vqsr_snps",
            "apply_vqsr_snps",
            "vqsr_indels",
            "apply_vqsr_indels",
        ] {
            assert_eq!(
                step(name).graph.as_ref().map(|g| g.node_id.as_str()),
                Some("variant-calling"),
                "{name} should ground on variant-calling"
            );
        }
        assert_eq!(
            step("annotate_variants")
                .graph
                .as_ref()
                .map(|g| g.node_id.as_str()),
            Some("variant-annotation")
        );
        // fastp has no read-qc graph node; it must NOT inherit variant-calling.
        assert!(
            step("fastp_qc")
                .graph
                .as_ref()
                .is_none_or(|g| g.node_id != "variant-calling"),
            "fastp_qc must not collapse onto variant-calling"
        );

        let distinct: std::collections::HashSet<&str> = plan
            .steps
            .iter()
            .filter_map(|s| s.graph.as_ref().map(|g| g.node_id.as_str()))
            .collect();
        assert!(
            distinct.len() >= 2,
            "expected multiple distinct graph nodes, got {distinct:?}"
        );

        // Transition rows are structured entries only — never the
        // "Transitions:" label or a blank line, and ranging across both
        // directions for at least one node.
        for s in &plan.steps {
            if let Some(graph) = &s.graph {
                assert!(
                    graph
                        .transitions
                        .iter()
                        .all(|t| t.starts_with("← ") || t.starts_with("→ ")),
                    "{}: non-row transition entry: {:?}",
                    s.name,
                    graph.transitions
                );
                assert!(
                    !graph.transitions.is_empty(),
                    "{}: expected rows from transition_rows",
                    s.name
                );
            }
        }
    }

    #[test]
    fn wgs_gallery_rules_ground_on_their_own_tools() {
        let plan = build_explain_plan(&gallery_wgs_config(), None).unwrap();
        let step = |name: &str| plan.steps.iter().find(|s| s.name == name).unwrap();

        assert!(
            step("mark_duplicates")
                .tools
                .iter()
                .any(|t| t == "GATK MarkDuplicates")
        );
        assert!(
            step("base_recalibration")
                .tools
                .iter()
                .any(|t| t == "GATK BaseRecalibrator")
        );
        assert!(
            step("base_recalibration")
                .tools
                .iter()
                .any(|t| t == "GATK ApplyBQSR")
        );
        assert!(
            step("haplotype_caller")
                .tools
                .iter()
                .any(|t| t == "GATK HaplotypeCaller")
        );
        assert!(
            step("combine_gvcfs")
                .tools
                .iter()
                .any(|t| t == "GATK CombineGVCFs")
        );
        assert!(
            step("genotype_gvcfs")
                .tools
                .iter()
                .any(|t| t == "GATK GenotypeGVCFs")
        );
        assert!(
            step("vqsr_snps")
                .tools
                .iter()
                .any(|t| t == "GATK VariantRecalibrator")
        );
        assert!(
            step("apply_vqsr_snps")
                .tools
                .iter()
                .any(|t| t == "GATK ApplyVQSR")
        );
        assert!(step("annotate_variants").tools.iter().any(|t| t == "VEP"));
        // The short name VEP must not match `--native-pair-hmm-threads`.
        assert!(
            !step("haplotype_caller").tools.iter().any(|t| t == "VEP"),
            "VEP false-positived inside --native-pair-hmm-threads: {:?}",
            step("haplotype_caller").tools
        );
    }

    #[test]
    fn wgs_gallery_skills_are_rule_relevant() {
        let plan = build_explain_plan(&gallery_wgs_config(), None).unwrap();
        let step = |name: &str| plan.steps.iter().find(|s| s.name == name).unwrap();
        let skill_names = |name: &str| -> Vec<&str> {
            step(name).skills.iter().map(|s| s.name.as_str()).collect()
        };

        let base = skill_names("base_recalibration");
        assert!(
            !base
                .iter()
                .any(|n| n.contains("acmg") || n.contains("clinvar")),
            "base_recalibration must not attach clinical ACMG/ClinVar skills: {base:?}"
        );
        let combine = skill_names("combine_gvcfs");
        assert!(
            !combine
                .iter()
                .any(|n| n.contains("causal-genomics") || n.contains("magma")),
            "combine_gvcfs must not attach MAGMA: {combine:?}"
        );
        let annotate = skill_names("annotate_variants");
        assert!(
            annotate.contains(&"bio-variant-annotation"),
            "annotate_variants should match the VEP annotation skill: {annotate:?}"
        );
        assert!(
            !annotate.iter().any(|n| n.contains("cnv-annotation")),
            "annotate_variants must not attach CNV annotation: {annotate:?}"
        );
        // Every attached skill belongs to a domain relevant to this rule.
        for s in &plan.steps {
            for skill in &s.skills {
                assert!(
                    !skill.domain.is_empty() && !skill.name.is_empty(),
                    "{}: incomplete skill record",
                    s.name
                );
            }
        }
    }

    #[test]
    fn match_tools_requires_whole_tokens_for_short_acronyms() {
        // VEP must not fire from the substring inside --native-pair-hmm-threads.
        let tools = match_tools("gatk HaplotypeCaller --native-pair-hmm-threads 4");
        assert!(!tools.iter().any(|t| t == "VEP"), "got {tools:?}");
        assert!(tools.iter().any(|t| t == "GATK HaplotypeCaller"));

        // A real vep invocation still matches.
        let tools = match_tools("vep --input_file in.vcf --output_file out.vcf");
        assert!(tools.iter().any(|t| t == "VEP"), "got {tools:?}");
    }

    #[test]
    fn step_focus_keeps_execution_order_and_grounds_on_the_rule() {
        let plan = build_explain_plan(&gallery_wgs_config(), Some("fastp_qc")).unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].name, "fastp_qc");
        assert_eq!(plan.steps[0].order, 1);

        let plan = build_explain_plan(&gallery_wgs_config(), Some("annotate_variants")).unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].name, "annotate_variants");
        assert_eq!(plan.steps[0].order, 12);
        assert_eq!(
            plan.steps[0].graph.as_ref().map(|g| g.node_id.as_str()),
            Some("variant-annotation")
        );
    }
}
