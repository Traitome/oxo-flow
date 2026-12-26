//! AI-powered error recovery for run failures.

use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_ai::config::AutoFixMode;
use oxo_flow_ai::{knowledge::builtin, provider::AiProvider, session::archive_before_modify};
use std::path::{Path, PathBuf};

/// Diagnostic result from AI error analysis.
pub struct DiagnoseResult {
    pub root_cause: String,
    pub fix_action: String,
    pub modified_toml: Option<String>,
    pub safe_to_auto_apply: bool,
    /// ID of the archived AI session for this diagnosis. The before-fix
    /// workflow archive (`apply_fix` → `archive_before_modify`) carries the
    /// same id, so the session record and the snapshot stay linked.
    pub session_id: String,
}

/// Parse the model's safety verdict from the mandated output line
/// `- Safe to auto-apply: <yes/no>`.
///
/// The previous substring test (`contains("safe to auto-apply")`) matched
/// every conforming reply — including `- Safe to auto-apply: no` — so the
/// auto-apply gate in `run.rs` never blocked anything. Anything other than an
/// explicit `yes`/`true` verdict (missing, unparseable, or an explicit
/// `NOT safe to auto-apply` line) means: do not rewrite the user's workflow.
fn parse_safe_to_auto_apply(response_text: &str) -> bool {
    // An explicit refusal wins wherever it appears in the reply.
    if response_text
        .to_ascii_lowercase()
        .contains("not safe to auto-apply")
    {
        return false;
    }
    for line in response_text.lines() {
        // `to_ascii_lowercase` preserves byte length, so the index stays valid
        // on the original line.
        let lower = line.to_ascii_lowercase();
        let Some(idx) = lower.find("safe to auto-apply") else {
            continue;
        };
        let verdict = line[idx + "safe to auto-apply".len()..]
            .trim_start_matches(|c: char| c == ':' || c == '*' || c == '`' || c.is_whitespace())
            .trim_matches(|c: char| c == '*' || c == '_' || c == '`' || c.is_whitespace())
            .to_ascii_lowercase();
        if verdict.starts_with("yes") || verdict.starts_with("true") {
            return true;
        }
    }
    false
}

/// What the recovery path may do with an AI-proposed workflow patch.
///
/// The verdict is layered ON TOP of workflow validation (`WorkflowConfig::parse`)
/// — it never bypasses it. `ShowOnly` carries the reason the patch is only
/// displayed, so the console message can name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutoFixDecision {
    /// Write the patch (still subject to TOML validation).
    Apply,
    /// Prompt the user on an interactive terminal; denied elsewhere.
    Prompt,
    /// Display the proposal, never write it. The payload is the reason.
    ShowOnly(&'static str),
}

/// Decide what the recovery path may do with an AI-proposed patch, per the
/// resolved `[ai] auto_fix` mode (issue #1013 O1; audit RB-14/AI-08).
///
/// RB-14 exit evidence: `never`, `ask`, and `always` produce distinct write
/// behavior. The design-spec permission table
/// (`docs/superpowers/specs/2026-08-09-ai-native-cli-design.md`) is the
/// source of the semantics:
///
/// - `never` — only report, never modify (`ShowOnly` always)
/// - `ask` (documented default) — propose and wait for user confirmation
///   (`Prompt`; non-interactive sessions are denied, the same safe default
///   as tool-call approval)
/// - `always` — apply safe changes automatically (the pre-O1 behavior,
///   now opt-in instead of the silent default)
pub(crate) fn auto_fix_decision(mode: AutoFixMode, safe_to_auto_apply: bool) -> AutoFixDecision {
    match mode {
        AutoFixMode::Never => {
            AutoFixDecision::ShowOnly("auto_fix = \"never\" disables automatic writes")
        }
        AutoFixMode::Ask => AutoFixDecision::Prompt,
        // `always` still honors the model's own safety verdict — a patch
        // flagged unsafe is shown, never written, in every mode.
        AutoFixMode::Always if safe_to_auto_apply => AutoFixDecision::Apply,
        AutoFixMode::Always => AutoFixDecision::ShowOnly("flagged unsafe by the safety assessment"),
    }
}

/// Resolve the effective `[ai] auto_fix` mode for a workflow, mirroring the
/// `AiRuntime::new` config chain (global → project `.oxo-flow/ai.toml` →
/// workflow `[ai]`) so both surfaces agree on precedence. Missing layers
/// fall through to the documented `ask` default.
pub(crate) fn resolve_auto_fix_mode(workflow_path: &Path) -> AutoFixMode {
    let global = oxo_flow_ai::config::AiConfig::from_global_file();
    let project = workflow_path
        .parent()
        .and_then(oxo_flow_ai::config::AiConfig::from_project_file);
    let workflow = std::fs::read_to_string(workflow_path).ok().and_then(|c| {
        c.parse::<toml::Table>()
            .ok()
            .and_then(|t| oxo_flow_ai::config::AiConfig::from_workflow_toml(&t))
    });
    oxo_flow_ai::config::AiConfig::resolve_chain(
        global.as_ref(),
        project.as_ref(),
        workflow.as_ref(),
        None,
    )
    .auto_fix
}

/// Interactive confirmation for writing an AI-proposed workflow patch under
/// `auto_fix = "ask"` — the y/N pattern of `prompt_tool_approval_blocking`
/// (tool-call approval). The caller gates on interactivity first
/// (`stdin`/`stderr` `is_terminal`) and only prompts when both are
/// terminals; non-interactive sessions are denied before this runs — the
/// safe default, matching the trust boundary that AI never rewrites the
/// workflow autonomously. A `false` return here means the user (or EOF)
/// said no.
pub(crate) fn confirm_auto_fix_blocking() -> bool {
    use std::io::Write as _;

    eprintln!("  {} AI proposes a workflow fix:", "⚠".yellow());
    eprint!("  Apply the fix? [y/N] ");
    std::io::stderr().flush().ok();

    let mut input = String::new();
    if std::io::stdin().read_line(&mut input).is_ok() {
        let trimmed = input.trim();
        trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes")
    } else {
        false
    }
}

/// Analyze a pipeline failure using AI.
pub async fn diagnose_failure(
    workflow_path: &Path,
    failed_rule: &str,
    exit_code: i32,
    stderr: &str,
    provider: &AiProvider,
) -> Result<DiagnoseResult> {
    eprintln!();
    eprintln!("{}", "AI Error Recovery".bold().green());
    eprintln!("  Failed rule: {}", failed_rule.yellow());
    eprintln!("  Exit code: {}", exit_code.to_string().red());
    eprintln!(
        "  Model: {}\n",
        provider.model().unwrap_or_else(|| "default".into())
    );

    // Session archival is part of the "everything archived" contract: the
    // recovery diagnosis must leave a session record even when the provider
    // call fails, so the session is created before the call and failed
    // explicitly on the error path (preserving the `?`-equivalent
    // propagation the caller retries on).
    let mut session =
        crate::commands::ai_session::AiCommandSession::begin("recover", failed_rule, provider)
            .with_workflow(workflow_path);

    let system = build_diagnose_prompt();
    let toml_content =
        std::fs::read_to_string(workflow_path).unwrap_or_else(|_| "(unable to read)".into());

    let user = format!(
        "## Pipeline Failure\n\n\
         Rule: **{failed_rule}**\n\
         Exit code: {exit_code}\n\n\
         ## Error Output\n```\n{stderr}\n```\n\n\
         ## Current Workflow\n```toml\n{toml_content}\n```\n\n\
         ## Task\n\
         1. Match the error against known patterns\n\
         2. Identify the root cause\n\
         3. Propose a specific fix (change exact lines in the TOML)\n\
         4. Output the corrected TOML if changes are needed (inside ```toml fences)\n\
         5. State whether the fix is safe to auto-apply",
    );

    eprintln!("{}", "  Diagnosing...".bold().cyan());

    use oxo_flow_ai::types::Message;
    let mut messages = vec![Message::system(&system), Message::user(&user)];
    session.record_messages(&messages);
    let response = match provider.chat_with_tools(&messages, &[]).await {
        Ok(response) => response,
        Err(e) => {
            // Archive the sanitized reason (no endpoint URL / upstream body)
            // and propagate the same category string (issue #1697).
            let reason = e.attribution_reason();
            session.fail(&reason);
            return Err(anyhow::anyhow!("{reason}"));
        }
    };
    session.record_usage(&response.usage);
    let response_text = response.content.unwrap_or_default();

    // Record token usage
    tracing::info!(
        tokens_in = response.usage.prompt_tokens,
        tokens_out = response.usage.completion_tokens,
        "AI recovery analysis completed"
    );

    // Parse the AI response
    let mut root_cause = extract_section(&response_text, "Root Cause");
    let mut fix_action = extract_section(&response_text, "Fix");
    let mut safe = parse_safe_to_auto_apply(&response_text);

    // Extract modified TOML — only a complete replacement that survives
    // validation against the current workflow is accepted (issue #1110).
    let mut modified_toml = extract_toml_block(&response_text, &toml_content);

    // Format-compliance round (issue #1164 campaign finding): the live GLM
    // campaign measured 3/3 infra diagnoses CORRECT with `safe: yes` — but
    // no ```toml fence — so the mechanically applicable repair was lost
    // before the authorization layer ever ran and every case recorded
    // applied=false for the same reason. One corrective round on the SAME
    // conversation, mirroring the ai_explain malformed-JSON retry: a strict
    // re-ask for the complete corrected workflow. Safety can only be
    // lowered by the round, never raised: a reply that states any verdict
    // replaces the first-round one; a silent reply keeps it.
    if modified_toml.is_none() && safe {
        eprintln!(
            "  {} proposal carried no ```toml fence — one corrective round: \
             requesting the complete corrected workflow",
            "⚠".yellow()
        );
        let corrective = "Your diagnosis is accepted, but your reply contained \
no corrected workflow inside a ```toml fence, so no fix can be applied. Reply \
AGAIN: same verdict, then the COMPLETE corrected workflow — the entire file, \
unchanged parts included — inside a single ```toml fence. No prose after the \
fence.";
        // Echo the model's own reply as an assistant turn before the
        // corrective directive: a bare user push put two consecutive user
        // turns on the Anthropic wire (400 roles must alternate, issue
        // #1696). An empty reply is folded into the standing user turn.
        oxo_flow_ai::types::push_followup_user_turn(&mut messages, &response_text, corrective);
        match provider.chat_with_tools(&messages, &[]).await {
            Ok(retry) => {
                session.record_usage(&retry.usage);
                let retry_text = retry.content.unwrap_or_default();
                // Archive the retry reply as the closing assistant turn
                // (issue #1736); an empty reply is never pushed.
                if !retry_text.trim().is_empty() {
                    messages.push(Message::assistant(&retry_text));
                }
                root_cause = root_cause.or_else(|| extract_section(&retry_text, "Root Cause"));
                fix_action = fix_action.or_else(|| extract_section(&retry_text, "Fix"));
                if retry_text
                    .to_ascii_lowercase()
                    .contains("safe to auto-apply")
                {
                    safe = parse_safe_to_auto_apply(&retry_text);
                }
                modified_toml = extract_toml_block(&retry_text, &toml_content);
            }
            Err(e) => {
                let reason = e.attribution_reason();
                tracing::warn!(error = %reason, "corrective fence round failed; keeping the first-round diagnosis");
            }
        }
    } else if !response_text.trim().is_empty() {
        // No corrective round: archive the diagnosis reply as the assistant
        // turn so the session transcript is the full exchange (issue #1736).
        messages.push(Message::assistant(&response_text));
    }
    session.record_messages(&messages);

    // Capture the session id before `complete` consumes the tracker, so the
    // caller can link the before-fix workflow archive to this session.
    let session_id = session.session().id.clone();
    session.complete(0.9);

    eprintln!(
        "\n{}\n{}",
        "Root Cause:".bold().red(),
        root_cause
            .as_deref()
            .unwrap_or("Unknown — see full analysis below")
    );
    eprintln!(
        "{}\n{}",
        "Suggested Fix:".bold().yellow(),
        fix_action
            .as_deref()
            .unwrap_or("Manual review needed — see full analysis below")
    );
    eprintln!(
        "Safe to auto-apply: {}",
        if safe { "yes".green() } else { "no".red() }
    );
    // When section parsing failed the model answered off-format; surface the
    // raw analysis instead of a dead-end pointer (the old "see full analysis"
    // wording pointed at output that was never printed).
    if root_cause.is_none() || fix_action.is_none() {
        eprintln!(
            "\n{}\n{}",
            "Full Analysis:".bold().underline(),
            response_text
        );
    }

    Ok(DiagnoseResult {
        root_cause: root_cause.unwrap_or_else(|| "Unknown — see full analysis".into()),
        fix_action: fix_action.unwrap_or_else(|| "Manual review needed".into()),
        modified_toml,
        safe_to_auto_apply: safe,
        session_id,
    })
}

/// Compute the sibling `.bak` path that guards the pre-fix workflow
/// (`workflow.oxoflow` → `workflow.oxoflow.bak`).
fn workflow_backup_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "workflow.oxoflow".into());
    name.push(".bak");
    path.with_file_name(name)
}

/// Write `content` to `path` through the shared staged-write discipline
/// ([`oxo_flow_core::atomic_file::write_file_atomic`]): same-directory temp
/// sibling → fsync → rename over the target → fsync parent. This module
/// carries no atomic-write logic of its own — a crash mid-write must never
/// leave a truncated workflow, and that guarantee lives in exactly one place.
fn write_atomic(path: &Path, content: &str) -> Result<()> {
    oxo_flow_core::atomic_file::write_file_atomic(path, content)
        .map_err(|e| anyhow::anyhow!("failed to write {}: {e}", path.display()))
}

/// Validate an AI-proposed fix against the file it will replace (issue #1110,
/// audit ledger RB-11).
///
/// The diagnostic prompt invites the model to emit "only the changed
/// portions" — a `[workflow]`-only or `[[rules]]`-only fragment. Such a
/// fragment is a *valid* workflow on its own (zero rules is allowed), so a
/// standalone parse check cannot tell it apart from a complete document;
/// writing it verbatim silently drops every section the original carried.
/// Two gates, both required:
///
/// 1. the modified TOML must parse and validate as a workflow, via the same
///    entry point the run path uses (`oxo_flow_core::WorkflowConfig::parse`),
///    and
/// 2. it must not drop anything the original file declared, compared on the
///    parsed [`oxo_flow_core::WorkflowConfig`] shapes:
///
///    - every original rule **name** must still be present (a same-count
///      rename or a rule swap is refused, not just a count drop), and the
///      rule/include/reference **counts** may not shrink;
///    - the `[[values]]` / `[[sample_groups]]` / `[[pairs]]` fan-out tables
///      may not shrink in count;
///    - no `[config]` key may disappear.
///
/// A genuine minimal fix keeps every declared section; a fragment that would
/// drop any of them is refused rather than merged. Comparisons work on the
/// parsed structures so the "must be preserved" set is derived the same way
/// the run path derives it — never re-parsed by hand.
fn validate_fix(original: &str, modified: &str) -> std::result::Result<(), String> {
    use std::collections::BTreeSet;

    /// Record a shrink of a declared section count into `reasons`.
    fn dropped(reasons: &mut Vec<String>, what: &str, was: usize, now: usize) {
        if now < was {
            reasons.push(format!("the fix drops {what} ({was} → {now})"));
        }
    }

    let modified_config = oxo_flow_core::WorkflowConfig::parse(modified)
        .map_err(|e| format!("generated TOML failed validation ({e})"))?;

    // The original is the *shape baseline*. On the live path it parsed
    // already (the run that failed loaded it), so this branch is
    // unreachable in practice; it stays as a safety net so an original that
    // somehow does not parse can never be tightened into a false refusal.
    // With no baseline we can only enforce gate 1, so this is an explicit
    // accept rather than a silent fall-through.
    let original_config = match oxo_flow_core::WorkflowConfig::parse(original) {
        Ok(config) => config,
        Err(_) => return Ok(()),
    };

    let mut reasons = Vec::new();

    // Rule names, not just the count: a same-count rename or swap would
    // otherwise slip through the count gate while silently retargeting the
    // DAG.
    let original_rules: BTreeSet<&str> = original_config
        .rules
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    let modified_rules: BTreeSet<&str> = modified_config
        .rules
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    let missing: Vec<&str> = original_rules
        .difference(&modified_rules)
        .copied()
        .collect();
    if !missing.is_empty() {
        reasons.push(format!(
            "the fix removes rule(s) the original declared: {}",
            missing.join(", ")
        ));
    }
    dropped(
        &mut reasons,
        "rules",
        original_config.rules.len(),
        modified_config.rules.len(),
    );
    dropped(
        &mut reasons,
        "includes",
        original_config.includes.len(),
        modified_config.includes.len(),
    );
    dropped(
        &mut reasons,
        "references",
        original_config.references.len(),
        modified_config.references.len(),
    );

    // Wildcard fan-out tables: dropping one silently removes rule instances
    // (a cohort, a parameter sweep), which a same-count rule list hides.
    dropped(
        &mut reasons,
        "[[values]] tables",
        original_config.values.len(),
        modified_config.values.len(),
    );
    dropped(
        &mut reasons,
        "[[sample_groups]] tables",
        original_config.sample_groups.len(),
        modified_config.sample_groups.len(),
    );
    dropped(
        &mut reasons,
        "[[pairs]] tables",
        original_config.pairs.len(),
        modified_config.pairs.len(),
    );

    // `[config]` keys: each one may be referenced as `{config.<key>}` (and
    // `[config]` values drive resolved paths), so dropping a key breaks the
    // workflow even when every rule name survives.
    let missing_config: Vec<&str> = original_config
        .config
        .keys()
        .filter(|k| !modified_config.config.contains_key(*k))
        .map(String::as_str)
        .collect();
    if !missing_config.is_empty() {
        reasons.push(format!(
            "the fix drops [config] key(s): {}",
            missing_config.join(", ")
        ));
    }

    // Top-level sections (review of the v0.32.0 cycle): the structural
    // checks above cover rules/config, but a fragment that drops
    // `[engine]` (disk-pressure guard, tmp_dir), `[webhook]`, `[cluster]`,
    // `[[envs]]`, or `[ai]` would pass both gates and be written as a full
    // replacement. Comparing the RAW documents' top-level keys keeps this
    // guard generic — a future section needs no edit here. An original
    // that does not parse raw (the explicit-accept branch above) skips
    // the check rather than gaining a false refusal.
    if let (Ok(original_table), Ok(modified_table)) = (
        toml::from_str::<toml::Table>(original),
        toml::from_str::<toml::Table>(modified),
    ) {
        let missing_sections: Vec<&String> = original_table
            .keys()
            .filter(|key| !modified_table.contains_key(key.as_str()))
            .collect();
        if !missing_sections.is_empty() {
            reasons.push(format!(
                "the fix removes section(s): {}",
                missing_sections
                    .iter()
                    .map(|key| key.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }

    if reasons.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} — a partial document must be refused, not written as a full replacement",
            reasons.join("; ")
        ))
    }
}

/// Apply a fix to the workflow file, archiving the original.
///
/// The proposed TOML is validated against the file it replaces BEFORE any
/// mutation (issue #1110, audit ledger RB-11): a partial model reply that
/// would drop existing `[[rules]]` (or fail workflow validation) is refused
/// with a precise diagnostic and the workflow is left byte-identical. On a
/// genuine fix the original is archived through the shared machinery AND
/// written to a `.bak` beside the workflow; the fix itself lands atomically
/// (temp file + rename), so a crash mid-write can never truncate the file.
pub fn apply_fix(workflow_path: &Path, modified_toml: &str, session_id: &str) -> Result<PathBuf> {
    let original = std::fs::read_to_string(workflow_path)
        .with_context(|| format!("failed to read workflow {}", workflow_path.display()))?;

    // Validate BEFORE touching the file. A rejected fix must leave the
    // workflow exactly as it was.
    if let Err(reason) = validate_fix(&original, modified_toml) {
        anyhow::bail!(
            "refusing to apply AI fix to {}: {reason} — the workflow is left unchanged",
            workflow_path.display()
        );
    }

    // Archive original via the shared #544/P3-10 machinery: the snapshot
    // carries the full pre-fix workflow content, so it must land 0600 and
    // the per-workflow archive dir must stay pruned — `archive_dir_for`
    // used to hand-roll the layout with neither.
    let backup_path = archive_before_modify(workflow_path, &original, session_id)?;
    eprintln!(
        "{} Original archived to {}",
        "  ✓".green(),
        backup_path.display()
    );

    // A second, close-at-hand guard: the pre-fix bytes beside the workflow.
    // Both writes go through the shared staged-write discipline
    // (`oxo_flow_core::atomic_file::write_file_atomic`): stage into a
    // same-directory temp file, fsync it, rename it over the target, then
    // fsync the parent so the rename is durable — a crash mid-write can
    // never leave a truncated workflow.
    write_atomic(&workflow_backup_path(workflow_path), &original)?;

    // TOCTOU guard (mirrors `template --ai`'s pre-write re-check): the
    // workflow may have changed between the read at entry and this rename —
    // a manual edit does not respect the engine's workdir lock. Re-reading
    // and re-validating against the CURRENT bytes keeps the shape gate
    // honest about the file that is actually replaced; a mid-flight edit is
    // refused and the file keeps whatever the user wrote.
    let current = std::fs::read_to_string(workflow_path)
        .with_context(|| format!("failed to re-read workflow {}", workflow_path.display()))?;
    if current != original
        && let Err(reason) = validate_fix(&current, modified_toml)
    {
        anyhow::bail!(
            "refusing to apply AI fix to {}: the file changed since diagnosis ({reason})",
            workflow_path.display()
        );
    }

    // Write the fix atomically.
    write_atomic(workflow_path, modified_toml)?;
    eprintln!(
        "{} Fix applied to {}",
        "  ✓".green(),
        workflow_path.display()
    );

    Ok(backup_path)
}

fn build_diagnose_prompt() -> String {
    let error_patterns = builtin::format_error_patterns();

    format!(
        r#"## Role & Identity
You are a senior bioinformatics pipeline incident responder for oxo-flow. When a pipeline rule fails,
you diagnose the root cause with surgical precision and propose the minimal fix needed.
Your analysis must be specific, actionable, and safe.

## Error Pattern Reference (Common Failures)
{error_patterns}

## Diagnostic Protocol (Execute in Order)
### Step 1 — Triage
- Classify the failure: resource (OOM/timeout), data (missing/corrupt input), software (version/API change), configuration (wrong params/paths)
- Map exit code to category: 137=OOM, 139=segfault, 1=user error, 127=command not found

### Step 2 — Root Cause Analysis
- Read the error output CAREFULLY — the answer is usually in the last 5 lines
- Cross-reference against error patterns above
- Check: is the tool version compatible with the provided parameters?
- Check: are input files actually produced by the dependency rule?
- Check: does the working directory have sufficient disk space?

### Step 3 — Fix Proposal
- Identify the EXACT line(s) in the TOML that need changing
- Propose the MINIMAL change — do not restructure the workflow unless essential
- If the fix is a resource adjustment (threads/memory), specify EXACT new values
- If the fix requires a tool parameter change, verify against the tool's documentation
- NEVER propose removing QC steps, validation, or safety checks

### Step 4 — Safety Assessment
- **Safe to auto-apply**: parameter tuning (threads, memory), fixing a typo, adding a missing flag
- **NOT safe to auto-apply**: adding/removing rules, changing DAG edges, modifying shell logic, changing file paths

## Output Format
Respond in this exact structure:

```
## Root Cause
<1-2 sentences explaining WHY the failure occurred, citing specific evidence from the error output>

## Proposed Fix
<Specific action. If changing TOML parameters, list old→new values. Reference exact lines.>

## Corrected TOML
```toml
<complete corrected [workflow] section or [[rules]] block — only the changed portions>
```

## Safety Assessment
- Safe to auto-apply: <yes/no>
- Risk level: <low/medium/high>
- Rollback: <how to undo this change>

## Prevention
<1 sentence on how to prevent this failure in future pipelines>
```

⚠ ONLY propose changes that fix the reported error. Do NOT make unrelated improvements.
"#
    )
}

/// Extract the TOML code block from an AI response — but ONLY when it is a
/// complete, valid replacement for `original` (issue #1110, audit ledger
/// RB-11).
///
/// The diagnostic prompt invites "only the changed portions", so a model may
/// answer with a bare `[workflow]` or `[[rules]]` fragment. Such a fragment
/// is a *valid* workflow on its own, yet writing it verbatim would silently
/// drop every section the original carried — the failure this guards. There
/// is no hand-rolled merge: a candidate is accepted only if it is a full
/// document that survives [`validate_fix`] against `original` (parses, and
/// drops no rules/includes/references). Anything less is skipped, never
/// returned as a replacement; if no fence qualifies the model's proposal is
/// simply not applied.
///
/// Fence pairing is the shared state machine
/// (`pipeline_gen::fenced_segments`); the guard runs per segment so a first
/// fragment without anchors cannot hide a later complete fix block.
fn extract_toml_block(response: &str, original: &str) -> Option<String> {
    oxo_flow_ai::agent::pipeline_gen::fenced_segments(response)
        .into_iter()
        .find(|(tag, body)| {
            tag.eq_ignore_ascii_case("toml")
                && (body.contains("[workflow]") || body.contains("[[rules]"))
                && validate_fix(original, body).is_ok()
        })
        .map(|(_, body)| body)
}

/// Extract a named section from the AI response.
///
/// Tries the inline patterns first (`Marker:`, `**Marker**:`, ...), then the
/// markdown headings the diagnostic prompt itself mandates (`## Root Cause`,
/// `## Proposed Fix`). The heading form is what conforming replies actually
/// use — without it every well-formed answer fell through to the fallback
/// text and the real analysis was dropped.
fn extract_section(text: &str, marker: &str) -> Option<String> {
    let patterns = [
        format!("[{marker}]:"),
        format!("[{marker}]"),
        format!("**{marker}**:"),
        format!("{marker}:"),
    ];
    for pat in &patterns {
        if let Some(pos) = text.find(pat.as_str()) {
            let remainder = &text[pos + pat.len()..];
            let end = remainder
                .find("\n[")
                .or_else(|| remainder.find("\n**"))
                .or_else(|| remainder.find("\n```"))
                .unwrap_or(remainder.len());
            let found = remainder[..end].trim();
            if !found.is_empty() {
                return Some(found.to_string());
            }
        }
    }
    extract_heading_section(text, marker)
}

/// Capture the body under a markdown heading whose title contains `marker`
/// (case-insensitive), ending at the next heading of any level or a code fence.
fn extract_heading_section(text: &str, marker: &str) -> Option<String> {
    let marker_lower = marker.to_ascii_lowercase();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if !trimmed.starts_with('#') {
            continue;
        }
        let title = trimmed.trim_start_matches('#').trim().to_ascii_lowercase();
        if !title.contains(&marker_lower) {
            continue;
        }
        let body: String = text
            .lines()
            .skip(idx + 1)
            .take_while(|l| {
                let t = l.trim();
                !(t.starts_with('#') || t.starts_with("```"))
            })
            .collect::<Vec<_>>()
            .join("\n");
        let body = body.trim();
        if !body.is_empty() {
            return Some(body.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::apply_fix;
    use super::validate_fix;
    use super::{AutoFixDecision, resolve_auto_fix_mode};
    use super::{auto_fix_decision, extract_section, extract_toml_block, parse_safe_to_auto_apply};
    use oxo_flow_ai::config::AutoFixMode;
    use std::path::Path;

    #[test]
    fn safe_gate_requires_an_explicit_yes() {
        assert!(parse_safe_to_auto_apply("- Safe to auto-apply: yes"));
        assert!(parse_safe_to_auto_apply("- **Safe to auto-apply**: YES"));
        assert!(parse_safe_to_auto_apply("Safe to auto-apply: true"));
        // The regression: the old substring test matched this exact line.
        assert!(!parse_safe_to_auto_apply("- Safe to auto-apply: no"));
        assert!(!parse_safe_to_auto_apply("- Safe to auto-apply: <yes/no>"));
        assert!(!parse_safe_to_auto_apply(
            "- **NOT safe to auto-apply**: changing DAG edges"
        ));
        // Missing/unparseable verdicts must never authorize a rewrite.
        assert!(!parse_safe_to_auto_apply(
            "## Root Cause\nbwa ran out of memory"
        ));
        assert!(!parse_safe_to_auto_apply(""));
    }

    /// RB-14 exit evidence: `never`, `ask`, and `always` produce distinct
    /// write behavior for the same (safe) proposal.
    #[test]
    fn auto_fix_modes_produce_distinct_write_behavior() {
        // never: the patch is never written, whatever the model says.
        assert_eq!(
            auto_fix_decision(AutoFixMode::Never, true),
            AutoFixDecision::ShowOnly("auto_fix = \"never\" disables automatic writes")
        );
        // ask (the documented default): distinct from both — the patch is
        // held for an interactive confirmation, not written outright and
        // not hard-blocked.
        assert_eq!(
            auto_fix_decision(AutoFixMode::Ask, true),
            AutoFixDecision::Prompt
        );
        // always: the only mode that reaches a write — and only when the
        // model's own safety verdict passed.
        assert_eq!(
            auto_fix_decision(AutoFixMode::Always, true),
            AutoFixDecision::Apply
        );
        // always does NOT bypass the safety verdict: a patch flagged unsafe
        // is shown, never written, in every mode.
        assert_eq!(
            auto_fix_decision(AutoFixMode::Always, false),
            AutoFixDecision::ShowOnly("flagged unsafe by the safety assessment")
        );
        assert_eq!(
            auto_fix_decision(AutoFixMode::Never, false),
            AutoFixDecision::ShowOnly("auto_fix = \"never\" disables automatic writes")
        );
    }

    /// The documented default is `ask` — a workflow with no `[ai]` section
    /// at all must not silently upgrade to auto-apply.
    #[test]
    fn resolve_auto_fix_mode_defaults_to_ask_without_ai_section() {
        with_temp_cwd("autofix-default", |_| {
            let wf = Path::new("workflow.oxoflow");
            std::fs::write(wf, "[workflow]\nname = \"t\"\n").unwrap();
            assert_eq!(resolve_auto_fix_mode(wf), AutoFixMode::Ask);
        });
    }

    /// Precedence chain: workflow `[ai]` beats project `.oxo-flow/ai.toml`
    /// beats global config; a missing layer falls through (mirrors
    /// `AiRuntime::new`).
    #[test]
    fn resolve_auto_fix_mode_follows_config_chain_precedence() {
        with_temp_cwd("autofix-chain", |_| {
            let wf = Path::new("workflow.oxoflow");
            std::fs::write(wf, "[ai]\nauto_fix = \"never\"\n").unwrap();
            assert_eq!(resolve_auto_fix_mode(wf), AutoFixMode::Never);

            // Project layer wins when the workflow is silent.
            std::fs::write(wf, "[workflow]\nname = \"t\"\n").unwrap();
            std::fs::create_dir_all(".oxo-flow").unwrap();
            std::fs::write(".oxo-flow/ai.toml", "[ai]\nauto_fix = \"always\"\n").unwrap();
            assert_eq!(resolve_auto_fix_mode(wf), AutoFixMode::Always);

            // An invalid workflow value parses as the default (ask), so the
            // project layer's non-default setting survives.
            std::fs::write(wf, "[ai]\nauto_fix = \"suggest\"\n").unwrap();
            assert_eq!(resolve_auto_fix_mode(wf), AutoFixMode::Always);
        });
    }

    /// A fully-conforming reply uses the heading format the prompt mandates.
    #[test]
    fn section_extraction_matches_prompt_mandated_headings() {
        let reply = "## Root Cause\nThe rule requested 16 threads but the \
machine exposes 4; the scheduler killed it (exit 137).\n\n## Proposed Fix\n\
Change `threads = 16` to `threads = 4` in rule `align`.\n\n## Corrected TOML\n\
```toml\n[[rules]]\nname = \"align\"\nthreads = 4\n```\n\n## Safety Assessment\n\
- Safe to auto-apply: yes\n- Risk level: low\n";

        let cause = extract_section(reply, "Root Cause").expect("root cause parsed");
        assert!(cause.contains("exit 137"), "got: {cause}");
        let fix = extract_section(reply, "Fix").expect("fix parsed");
        assert!(fix.contains("threads = 4"), "got: {fix}");
    }

    #[test]
    fn section_extraction_stops_at_next_heading_or_fence() {
        let reply = "## Root Cause\nbad reference genome\n\n## Proposed Fix\npoint to hg38";
        assert_eq!(
            extract_section(reply, "Root Cause").as_deref(),
            Some("bad reference genome")
        );
        assert_eq!(
            extract_section(reply, "Fix").as_deref(),
            Some("point to hg38")
        );
    }

    #[test]
    fn section_extraction_still_supports_inline_markers() {
        assert_eq!(
            extract_section("**Root Cause**: typo in path", "Root Cause").as_deref(),
            Some("typo in path")
        );
        assert_eq!(
            extract_section("Root Cause: typo in path", "Root Cause").as_deref(),
            Some("typo in path")
        );
    }

    // A full workflow the model may legitimately return unchanged.
    const ORIGINAL: &str = "[workflow]\nname = \"t\"\n\n[[rules]]\nname = \"align\"\nthreads = 4\nshell = \"echo align\"\n";

    /// A fix that keeps every rule and config key but drops a top-level
    /// section (`[engine]`, `[webhook]`, `[[envs]]`, `[ai]`, …) must be
    /// refused like any other partial document (review of the v0.32.0
    /// cycle): the shape gate compares the RAW documents' top-level keys,
    /// so the guard covers sections the structural checks never named.
    #[test]
    fn validate_fix_refuses_a_dropped_top_level_section() {
        let original = "[workflow]\nname = \"t\"\n\n[engine]\nmin_free_disk = \"10G\"\n\n[webhook]\nurl = \"https://hooks.example\"\n\n[[rules]]\nname = \"align\"\nshell = \"echo align\"\n";

        // Keeping the section passes.
        let kept = "[workflow]\nname = \"t\"\n\n[engine]\nmin_free_disk = \"10G\"\n\n[webhook]\nurl = \"https://hooks.example\"\n\n[[rules]]\nname = \"align\"\nthreads = 2\nshell = \"echo align\"\n";
        validate_fix(original, kept).expect("a fix that keeps every section must be accepted");

        // Dropping `[engine]` (the thread fix is otherwise complete) is
        // refused with a section-specific reason.
        let no_engine = "[workflow]\nname = \"t\"\n\n[webhook]\nurl = \"https://hooks.example\"\n\n[[rules]]\nname = \"align\"\nthreads = 2\nshell = \"echo align\"\n";
        let err = validate_fix(original, no_engine).expect_err("engine drop must be refused");
        assert!(
            err.contains("section(s)") && err.contains("engine"),
            "the refusal must name the dropped section: {err}"
        );

        // Dropping two sections names both.
        let rules_only = "[workflow]\nname = \"t\"\n\n[[rules]]\nname = \"align\"\nthreads = 2\nshell = \"echo align\"\n";
        let err = validate_fix(original, rules_only)
            .expect_err("multiple dropped sections must be refused");
        assert!(
            err.contains("engine") && err.contains("webhook"),
            "the refusal must name every dropped section: {err}"
        );
    }

    /// A complete document is always a candidate; a fragment that drops the
    /// original's rules is rejected (issue #1110, audit ledger RB-11).
    #[test]
    fn toml_block_rejects_partial_fragments_and_keeps_complete_documents() {
        // A complete document (workflow + rules) passes. The fence body is
        // trimmed of its trailing newline by `fenced_segments`.
        let full = format!("```toml\n{ORIGINAL}```");
        assert_eq!(
            extract_toml_block(&full, ORIGINAL).as_deref(),
            Some(ORIGINAL.trim_end())
        );

        // A `[workflow]`-only fragment against a file with rules parses
        // standalone but would drop them — refused, never returned.
        let wf_only = "```toml\n[workflow]\nname = \"x\"\n```";
        assert!(extract_toml_block(wf_only, ORIGINAL).is_none());

        // A `[[rules]]`-only fragment has no `[workflow]` table, so it is not
        // a complete workflow — refused.
        let rules_only =
            "```toml\n[[rules]]\nname = \"align\"\nthreads = 2\nshell = \"echo x\"\n```";
        assert!(extract_toml_block(rules_only, ORIGINAL).is_none());

        // Non-TOML / unterminated blocks are still ignored.
        assert!(extract_toml_block("```toml\nnot toml at all\n```", ORIGINAL).is_none());
        assert!(extract_toml_block("no fence here", ORIGINAL).is_none());
    }

    /// `apply_fix` resolves the archive root from the process cwd, so these
    /// tests run inside a temp cwd (pattern from web `workspace.rs` tests).
    /// The cwd dance takes the crate-shared CWD_LOCK (commands/mod.rs,
    /// issue #982 P1-1) — run_preview's when-gate cwd test dances the same
    /// process state and must not interleave.
    fn with_temp_cwd(tag: &str, f: impl FnOnce(&Path)) {
        let _cwd = crate::commands::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::Builder::new()
            .prefix(&format!("oxo-recover-{tag}-"))
            .tempdir()
            .unwrap();
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(tmp.path()).unwrap();

        // A project-local `.oxo-flow` marker makes `resolve_oxo_flow_dir`
        // anchor here instead of falling back to the real `$HOME` — the
        // layout assertions below must never touch the developer's home.
        std::fs::create_dir_all(".oxo-flow").unwrap();
        std::fs::write("workflow.oxoflow", "[workflow]\nname = \"t\"\n").unwrap();

        let _restore = crate::commands::RestoreCwd(prev);

        f(tmp.path());
    }

    #[test]
    fn recovered_archive_is_owner_only() {
        // Issue #964: recover-side backups carry the full pre-fix workflow
        // content — they must land 0600 exactly like the orchestrator-side
        // archives (`archived_snapshot_is_owner_only` in oxo-flow-ai).
        with_temp_cwd("perm", |_| {
            let backup = apply_fix(
                Path::new("workflow.oxoflow"),
                "[workflow]\nname = \"fixed\"\n",
                "sess-964",
            )
            .unwrap();

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
                    0o600,
                    "recover archive must be owner-only"
                );
            }
            let _ = backup;
        });
    }

    #[test]
    fn recovered_archive_prunes_oldest_snapshots() {
        // Issue #964: repeated recover runs previously grew
        // `.oxo-flow/ai_archive/<stem>/` without bound; the shared machinery
        // caps it (200 kept here — verified via the prune contract on a
        // smaller keep by `archive_prune_keeps_the_newest_snapshots_per_workflow`,
        // so this test only pins that the cap applies on the recover path).
        with_temp_cwd("prune", |_| {
            // Pre-fill the per-workflow archive dir beyond the cap with
            // older-dated snapshots, then let apply_fix add one more.
            let dir = std::env::current_dir()
                .unwrap()
                .join(".oxo-flow/ai_archive/workflow");
            std::fs::create_dir_all(&dir).unwrap();
            for i in 0..200 {
                let p = dir.join(format!("20250101-0000{i:02}-old{i}-before.oxoflow"));
                std::fs::write(&p, "old").unwrap();
                // Distinct mtimes: a same-second batch would leave the sort
                // order to the filesystem.
                let t = filetime::FileTime::from_unix_time(1_700_000_000 + i as i64, 0);
                filetime::set_file_mtime(&p, t).unwrap();
            }

            apply_fix(
                Path::new("workflow.oxoflow"),
                "[workflow]\nname = \"fixed\"\n",
                "sess-prune",
            )
            .unwrap();

            let remaining: Vec<_> = std::fs::read_dir(&dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(
                remaining.len(),
                200,
                "recover archives must be pruned to the cap: got {}",
                remaining.len()
            );
            assert!(
                !remaining.iter().any(|n| n.contains("old0-")),
                "the oldest pre-filled snapshot must be pruned: {remaining:?}"
            );
            assert!(
                remaining.iter().any(|n| n.contains("sess-prune")),
                "the fresh snapshot must survive the prune: {remaining:?}"
            );
        });
    }

    #[test]
    fn recovered_archive_layout_matches_session_machinery() {
        // The recover path must not retype its own archive layout: the
        // backup lives under `.oxo-flow/ai_archive/<stem>/` with the
        // `{timestamp}-{session}-before.oxoflow` name the shared helper
        // owns (and the fix is actually written).
        with_temp_cwd("layout", |_| {
            let backup = apply_fix(
                Path::new("workflow.oxoflow"),
                "[workflow]\nname = \"fixed\"\n",
                "sess-layout",
            )
            .unwrap();

            let expected_parent = std::env::current_dir()
                .unwrap()
                .join(".oxo-flow/ai_archive/workflow");
            assert_eq!(
                backup.parent().unwrap(),
                expected_parent,
                "archive dir must come from the shared resolver"
            );
            assert!(
                backup
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .ends_with("-sess-layout-before.oxoflow"),
                "backup filename must follow the shared convention: {}",
                backup.display()
            );
            assert_eq!(
                std::fs::read_to_string("workflow.oxoflow").unwrap(),
                "[workflow]\nname = \"fixed\"\n",
                "the fix itself must be written"
            );
        });
    }

    /// RB-11 regression: a `[workflow]`-only model reply against a file that
    /// carried `[[rules]]` must be refused — the file stays byte-identical,
    /// never truncated to the fragment. (Both `apply_fix` and the extraction
    /// gate refuse; this pins the writer.)
    #[test]
    fn apply_fix_refuses_partial_document_and_leaves_file_untouched() {
        with_temp_cwd("refuse-partial", |_| {
            let original =
                "[workflow]\nname = \"t\"\n\n[[rules]]\nname = \"align\"\nshell = \"echo align\"\n";
            std::fs::write("workflow.oxoflow", original).unwrap();

            let err = apply_fix(
                Path::new("workflow.oxoflow"),
                "[workflow]\nname = \"x\"\n",
                "sess-1110",
            );
            assert!(
                err.is_err(),
                "a partial document must be refused, not written"
            );
            assert_eq!(
                std::fs::read_to_string("workflow.oxoflow").unwrap(),
                original,
                "the workflow must be left byte-identical after a refusal"
            );
            // No `.bak` is left behind: nothing was applied.
            assert!(!Path::new("workflow.oxoflow.bak").exists());
        });
    }

    /// Positive: a valid full-document fix still applies, and the `.bak`
    /// guard beside the workflow holds the ORIGINAL pre-fix bytes.
    #[test]
    fn apply_fix_writes_valid_fix_and_bak_holds_original() {
        with_temp_cwd("apply-full", |_| {
            let original = "[workflow]\nname = \"t\"\n\n[[rules]]\nname = \"align\"\nthreads = 4\nshell = \"echo align\"\n";
            std::fs::write("workflow.oxoflow", original).unwrap();
            // A genuine minimal fix: same rules, one changed parameter.
            let fixed = "[workflow]\nname = \"t\"\n\n[[rules]]\nname = \"align\"\nthreads = 1\nshell = \"echo align\"\n";

            apply_fix(Path::new("workflow.oxoflow"), fixed, "sess-apply").unwrap();

            assert_eq!(
                std::fs::read_to_string("workflow.oxoflow").unwrap(),
                fixed,
                "the valid fix must be written"
            );
            assert_eq!(
                std::fs::read_to_string("workflow.oxoflow.bak").unwrap(),
                original,
                "the .bak guard must hold the original pre-fix bytes"
            );
        });
    }

    /// F3: a same-count rule RENAME (or swap) must be refused — the count
    /// gate alone would accept it while the DAG silently retargets.
    #[test]
    fn apply_fix_refuses_same_count_rule_rename() {
        with_temp_cwd("refuse-rename", |_| {
            let original = "[workflow]\nname = \"t\"\n\n[[rules]]\nname = \"align\"\nshell = \"echo a\"\n\n[[rules]]\nname = \"call\"\nshell = \"echo c\"\n";
            std::fs::write("workflow.oxoflow", original).unwrap();
            // Same rule count (2), but `align` was renamed to `index`.
            let renamed = "[workflow]\nname = \"t\"\n\n[[rules]]\nname = \"index\"\nshell = \"echo a\"\n\n[[rules]]\nname = \"call\"\nshell = \"echo c\"\n";

            let err = apply_fix(Path::new("workflow.oxoflow"), renamed, "sess-rename");
            assert!(
                err.is_err(),
                "a same-count rename must be refused, not written"
            );
            let reason = err.unwrap_err().to_string();
            assert!(
                reason.contains("align"),
                "the refusal must name the removed rule: {reason}"
            );
            assert_eq!(
                std::fs::read_to_string("workflow.oxoflow").unwrap(),
                original,
                "the workflow must be left byte-identical after a refusal"
            );
            assert!(!Path::new("workflow.oxoflow.bak").exists());
        });
    }

    /// F3: dropping a `[[values]]` fan-out table or a `[config]` key must be
    /// refused — both silently change what the workflow executes.
    #[test]
    fn apply_fix_refuses_dropped_values_table_and_config_key() {
        with_temp_cwd("refuse-drop", |_| {
            let original = "[workflow]\nname = \"t\"\n\n[config]\nthreads = 4\n\n[[values]]\nname = \"assembler\"\nvalues = [\"spades\", \"megahit\"]\n\n[[rules]]\nname = \"align\"\nshell = \"echo a\"\n";
            std::fs::write("workflow.oxoflow", original).unwrap();

            // Same rule; the `[[values]]` table is gone.
            let no_values = "[workflow]\nname = \"t\"\n\n[config]\nthreads = 4\n\n[[rules]]\nname = \"align\"\nshell = \"echo a\"\n";
            assert!(
                apply_fix(Path::new("workflow.oxoflow"), no_values, "sess-noval").is_err(),
                "dropping the [[values]] table must be refused"
            );

            // Same rule + values; the `[config]` key is gone.
            let no_config = "[workflow]\nname = \"t\"\n\n[config]\n\n[[values]]\nname = \"assembler\"\nvalues = [\"spades\", \"megahit\"]\n\n[[rules]]\nname = \"align\"\nshell = \"echo a\"\n";
            let err = apply_fix(Path::new("workflow.oxoflow"), no_config, "sess-nocfg");
            assert!(err.is_err(), "dropping a [config] key must be refused");
            let reason = err.unwrap_err().to_string();
            assert!(
                reason.contains("threads"),
                "the refusal must name the dropped [config] key: {reason}"
            );

            assert_eq!(
                std::fs::read_to_string("workflow.oxoflow").unwrap(),
                original,
                "the workflow must be left byte-identical after refusals"
            );
            assert!(!Path::new("workflow.oxoflow.bak").exists());
        });
    }
}
