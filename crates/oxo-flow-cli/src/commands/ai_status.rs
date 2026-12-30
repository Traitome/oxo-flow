//! AI status, setup, and diagnostic commands.
//!
//! Three subcommands:
//! - `oxo-flow ai`       — quick status + connectivity check
//! - `oxo-flow ai test`  — comprehensive self-test (ping + generate + analyze)
//! - `oxo-flow ai setup` — interactive wizard to configure AI provider

use anyhow::Result;
use colored::Colorize;
use oxo_flow_ai::error::AiError;
use oxo_flow_ai::provider;

/// Carry an already-configured endpoint over a setup run that supplies none.
///
/// The wizard never asks for an endpoint, so a re-run used to persist
/// `api_url = ""` and silently drop a custom one. The saved URL is kept —
/// but only while the provider kind is unchanged, since an endpoint belongs
/// to the provider it was configured for.
fn keep_saved_api_url(
    kind: &str,
    new_url: Option<&str>,
    saved_kind: Option<&str>,
    saved_url: Option<&str>,
) -> Option<String> {
    match new_url {
        Some(url) => Some(url.to_string()),
        None if saved_kind.is_some_and(|saved| saved.eq_ignore_ascii_case(kind)) => {
            saved_url.filter(|url| !url.is_empty()).map(String::from)
        }
        None => None,
    }
}

/// Persist the setup wizard's selections through the shared config writer
/// (which honors `OXO_FLOW_AI_CONFIG`, so tests can redirect the file).
///
/// The wizard never asks for an endpoint, so keep the one already persisted
/// (for this provider) instead of wiping it.
fn persist_setup_config(provider_name: &str, api_key: Option<&str>, model: Option<&str>) {
    let saved = provider::load_ai_config();
    let api_url = keep_saved_api_url(
        provider_name,
        None,
        saved.as_ref().map(|saved| saved.provider.as_str()),
        saved.as_ref().map(|saved| saved.api_url.as_str()),
    );
    provider::save_ai_config(
        provider_name,
        api_key,
        api_url.as_deref(),
        model,
        saved.as_ref().and_then(|saved| saved.temperature),
    );
}

/// The one sanitized reason for a failed connectivity probe: the attribution
/// category only (`e.attribution_reason()`) — never the endpoint URL or
/// upstream response body. Shared by `oxo-flow ai` quick status, `oxo-flow ai
/// setup` (issue #1780), and the [`connectivity_outcome`] exit contract.
fn connectivity_failure_reason(probe: &Result<String, AiError>) -> Option<String> {
    probe.as_ref().err().map(AiError::attribution_reason)
}

/// The shared non-zero-exit contract for a failed connectivity probe: the
/// probe is a real network call, and a FAIL must surface as a non-zero exit
/// so scripts can rely on `oxo-flow ai` and `oxo-flow ai setup` — the same
/// contract `ai test` follows.
fn connectivity_outcome(probe: &Result<String, AiError>) -> Result<()> {
    match connectivity_failure_reason(probe) {
        None => Ok(()),
        Some(reason) => anyhow::bail!(
            "Connectivity check failed: {reason} — run 'oxo-flow ai test' for the full self-test"
        ),
    }
}

/// Console line for a failed `oxo-flow ai setup` connectivity probe (issue
/// #1780): `Failed (<sanitized category>)`, matching the `ai test` verdict
/// style. `None` means the probe succeeded (caller prints `Connected!`).
fn setup_connectivity_line(probe: &Result<String, AiError>) -> Option<String> {
    connectivity_failure_reason(probe).map(|reason| format!("{} ({reason})", "Failed".red()))
}

/// Verdict of one `ai test` check.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TestVerdict {
    Pass,
    Warn(String),
    Fail(String),
}

/// First line of a reply, truncated for one-line console output (char-safe).
fn first_line_preview(reply: &str) -> String {
    let line = reply.lines().next().unwrap_or("").trim();
    line.chars().take(80).collect()
}

/// One word token of a model reply with the clause-boundary context needed to
/// tell whether a FAIL-family word is negated (`no FAIL`, `no failed checks`).
struct ReplyWord<'a> {
    text: &'a str,
    /// True when punctuation (`:`, `.`, `,`, `-`, `—`, ...) separates this
    /// word from the preceding one — i.e. this word opens a new clause.
    starts_clause: bool,
}

/// Tokenize a reply into words. A word is a maximal run of alphanumeric
/// characters or `_`, so identifiers like `fail_safe` stay ONE token; every
/// non-whitespace separator (including `-`, `:`, `,`, `(`, em dashes, `_` is
/// NOT a separator) ends the word and marks the start of a new clause.
fn reply_words(reply: &str) -> Vec<ReplyWord<'_>> {
    let is_word_char = |c: char| c.is_alphanumeric() || c == '_';
    let mut words = Vec::new();
    let mut clipboard: Option<usize> = None; // start byte index of current word
    let mut saw_boundary = false;
    for (idx, ch) in reply.char_indices() {
        if is_word_char(ch) {
            if clipboard.is_none() {
                clipboard = Some(idx);
            }
        } else {
            if let Some(start) = clipboard.take() {
                words.push(ReplyWord {
                    text: &reply[start..idx],
                    starts_clause: std::mem::take(&mut saw_boundary),
                });
            }
            if !ch.is_whitespace() {
                saw_boundary = true;
            }
        }
    }
    if let Some(start) = clipboard {
        words.push(ReplyWord {
            text: &reply[start..],
            starts_clause: saw_boundary,
        });
    }
    words
}

/// Whole-word FAIL verdict tokens (issue #1733): `FAIL`, `FAILS`, `FAILED`,
/// and `FAILURE` all report a failing audit. `fail_safe` is a single token and
/// never matches; `fail-fast` splits on `-` and does match.
const FAIL_VERDICT_WORDS: &[&str] = &["fail", "fails", "failed", "failure"];

/// Negation words that cancel a FAIL token when they precede it in the same
/// clause (e.g. `PASS — no FAIL`, `no failed checks`).
const NEGATION_WORDS: &[&str] = &[
    "no", "not", "never", "without", "none", "zero", "nor", "neither",
];

/// How many preceding words in the same clause are scanned for a negation.
const NEGATION_LOOKBACK_WORDS: usize = 3;

/// Is the word at `index` negated within its clause?
fn is_negated(words: &[ReplyWord<'_>], index: usize) -> bool {
    for (checked, j) in (0..index).rev().enumerate() {
        if checked >= NEGATION_LOOKBACK_WORDS || words[j + 1].starts_clause {
            break;
        }
        let prev = &words[j];
        if NEGATION_WORDS
            .iter()
            .any(|neg| prev.text.eq_ignore_ascii_case(neg))
        {
            return true;
        }
    }
    false
}

/// Does the reply carry an un-negated FAIL-family verdict token (whole word,
/// case-insensitive; issue #1733)? `FAIL`, `FAIL:`, `FAILED: ...`, `Failure:`
/// and `PASS but actually FAIL` all count; `fail_safe` does not (it is one
/// word), and `PASS — no FAIL` / `no failed checks` are negated. A hyphen still
/// separates words, so `fail-fast` remains detectable.
fn has_fail_verdict(reply: &str) -> bool {
    let words = reply_words(reply);
    words.iter().enumerate().any(|(index, word)| {
        FAIL_VERDICT_WORDS
            .iter()
            .any(|verdict| word.text.eq_ignore_ascii_case(verdict))
            && !is_negated(&words, index)
    })
}

/// Does the reply START with the word `PASS` (as its first token)?
fn starts_with_pass_word(reply: &str) -> bool {
    reply_words(reply)
        .first()
        .is_some_and(|word| word.text.eq_ignore_ascii_case("pass"))
}

/// Classify the analysis-test reply (issue #1699).
///
/// Before: any reply containing the substring `PASS` passed, so
/// `This run did NOT PASS: cannot PASS the check` and even
/// `FAIL: cannot audit` (which quoted "PASS or FAIL" in prose) were PASS.
/// Contract: a reply carrying a non-negated FAIL-family verdict word
/// (`fail`/`fails`/`failed`/`failure`, see [`has_fail_verdict`]) is a FAIL; a
/// PASS must START with the word `PASS` (equals `PASS` or `PASS ...`) and
/// carry no such verdict; anything else is a WARN — and WARN is not a pass.
fn classify_audit_reply(reply: &str) -> TestVerdict {
    let trimmed = reply.trim();
    if has_fail_verdict(trimmed) {
        return TestVerdict::Fail(first_line_preview(trimmed));
    }
    if starts_with_pass_word(trimmed) {
        return TestVerdict::Pass;
    }
    TestVerdict::Warn(first_line_preview(trimmed))
}

/// Classify the connectivity-test reply: `OK` (trimmed) passes, a reply with
/// a FAIL-family verdict word is a failure (models refusing the probe), and
/// anything else is an unexpected WARN.
fn classify_connectivity_reply(reply: &str) -> TestVerdict {
    let trimmed = reply.trim();
    if has_fail_verdict(trimmed) {
        return TestVerdict::Fail(first_line_preview(trimmed));
    }
    if trimmed == "OK" {
        return TestVerdict::Pass;
    }
    TestVerdict::Warn(format!(
        "unexpected: {}",
        // #541: byte slicing panicked on multi-byte replies (CJK).
        trimmed.chars().take(20).collect::<String>()
    ))
}

/// Classify the generation-test reply: TOML markers pass, a FAIL-family
/// verdict word fails, anything else lacks TOML (WARN).
fn classify_generation_reply(reply: &str) -> TestVerdict {
    if has_fail_verdict(reply) {
        return TestVerdict::Fail(first_line_preview(reply));
    }
    if reply.contains("[workflow]") && reply.contains("[[rules]]") {
        return TestVerdict::Pass;
    }
    TestVerdict::Warn("no TOML in response".into())
}

/// Print the verdict for one check and fold it into the running counts.
fn record_verdict(
    verdict: TestVerdict,
    passed: &mut usize,
    failed: &mut usize,
    warned: &mut usize,
) {
    match verdict {
        TestVerdict::Pass => {
            *passed += 1;
            println!("{}", "PASS".green());
        }
        TestVerdict::Warn(detail) => {
            *warned += 1;
            println!("{} ({detail})", "WARN".yellow());
        }
        TestVerdict::Fail(detail) => {
            *failed += 1;
            println!("{} ({detail})", "FAIL".red());
        }
    }
}

/// The checklist Test 3 asks the model to audit against. Before (issue
/// #1699) the prompt handed the model a workflow and asked PASS/FAIL with
/// no schema at all, so a model legitimately answered
/// `FAIL: cannot audit — no workflow schema/spec`.
const AUDIT_CHECKLIST_PROMPT: &str = r#"You are an oxo-flow workflow auditor. Audit the .oxoflow TOML below against this schema checklist:
1. A `[workflow]` table exists with a non-empty `name`.
2. At least one `[[rules]]` table exists.
3. Every rule has a non-empty `name`, an `output` list, and a `shell`.
4. Dependencies between rules are declared with `depends_on`, and a rule that reads another rule's output also lists that file under `input`; the dependency graph must not form a cycle. A single-rule workflow has no dependency to declare and satisfies this item.
5. Every rule declares resources under `[rules.resources]` with `threads` (integer) and `memory` (string such as "1G"). Top-level `threads`/`memory` on a rule is deprecated shorthand.
Reply ONLY with 'PASS' if the workflow satisfies every checklist item, or 'FAIL: <reason>' naming the first violated item."#;

/// Small workflow audited by Test 3, written in canonical (non-deprecated)
/// `[rules.resources]` form. It has two rules wired both ways — an explicit
/// `depends_on` and a matching input/output file — so checklist item 4 has
/// something real to verify: a single unwired rule made strict models answer
/// `FAIL: missing depends_on` against a workflow that satisfied the checklist.
const AUDIT_SAMPLE_WORKFLOW: &str = r#"[workflow]
name = "self-test"

[[rules]]
name = "step1"
description = "Write the intermediate file"
output = ["out.txt"]
shell = "echo ok > out.txt"

[rules.resources]
threads = 1
memory = "1G"

[[rules]]
name = "step2"
description = "Consume the intermediate file"
depends_on = ["step1"]
input = ["out.txt"]
output = ["final.txt"]
shell = "cat {input[0]} > {output[0]}"

[rules.resources]
threads = 1
memory = "1G"
"#;

/// Quick AI status + connectivity test.
pub async fn ai_status_command() -> Result<()> {
    println!("{}", "AI Status".bold().green().underline());
    println!();

    let provider = provider::create_provider_from_env()?;
    let name = provider.name();
    let model = provider.model().unwrap_or_else(|| "default".into());

    // Discovered user-defined skills (read-only listing — discovery never
    // activates; activation requires [ai] skills = [...] in the workflow).
    let project_dir = std::env::current_dir().ok();
    let discovered = oxo_flow_ai::skill::discover_skills(project_dir.as_deref());
    println!();
    println!("{}", "Custom skills:".bold().cyan());
    if discovered.is_empty() {
        println!(
            "  None discovered. Add *.skill.toml files to ~/.oxo-flow/skills/\n  or <project>/.oxo-flow/skills/, then activate them with\n  [ai] skills = [...] in the workflow. See the Custom Skills reference."
        );
    } else {
        for skill in &discovered {
            println!(
                "  {} ({}) — {}{}",
                skill.name.cyan(),
                skill.skill_type.dimmed(),
                skill.description,
                if skill.domains.is_empty() {
                    String::new()
                } else {
                    format!(" [domains: {}]", skill.domains.join(", "))
                }
            );
        }
    }
    println!();

    // Embedded knowledge freshness (knowledge_meta.json): per-source record
    // count, generation date, staleness, and auto/manual origin.
    println!("{}", "Knowledge freshness:".bold().cyan());
    match oxo_flow_ai::knowledge::meta::embedded_meta() {
        Some(meta) => {
            let now = chrono::Utc::now();
            if meta.sources.is_empty() {
                println!("  (no sources recorded in knowledge_meta.json)");
            }
            for src in &meta.sources {
                let row = oxo_flow_ai::knowledge::meta::format_source_row(src, now);
                let staleness = src.is_stale(now);
                println!(
                    "  {}{}",
                    row,
                    if staleness {
                        format!(" {}", "STALE".yellow().bold())
                    } else {
                        String::new()
                    }
                );
            }
            println!(
                "  {}",
                "Auto-updated sources older than 60 days are flagged STALE and block releases."
                    .dimmed()
            );
        }
        None => println!(
            "  {}",
            "(knowledge_meta.json not embedded in this build — update the pipeline first)".dimmed()
        ),
    }
    println!();

    if name == "disabled" {
        println!("  Status: {}", "DISABLED".yellow().bold());
        println!();
        println!("  To configure AI, run:");
        println!("    {}", "oxo-flow ai setup".bold().cyan());
        println!();
        println!("  Or manually set environment variables:");
        println!(
            "    export OXO_FLOW_AI_PROVIDER=<deepseek|openai|openai-responses|claude|ollama>"
        );
        println!("  then set the matching credential for that provider:");
        println!("    deepseek:         export DEEPSEEK_API_KEY=sk-...");
        println!("    openai:           export OPENAI_API_KEY=sk-...");
        println!("    openai-responses: export OPENAI_API_KEY=sk-...");
        println!(
            "                      (POST /v1/responses; OPENAI_BASE_URL / OPENAI_MODEL are honored)"
        );
        println!("    claude:           export ANTHROPIC_AUTH_TOKEN=sk-...");
        println!("                      (ANTHROPIC_BASE_URL / ANTHROPIC_MODEL are honored)");
        println!("    ollama:           export OLLAMA_HOST=http://localhost:11434 (no key needed)");
        return Ok(());
    }

    println!("  Provider:  {}", name.green());
    println!("  Model:     {}", model);
    if let Some(url) = provider.api_url() {
        println!("  Endpoint:  {}", url.dimmed());
    }

    // Connectivity
    println!();
    print!("  Connectivity ... ");
    let connectivity = provider.chat("You are helpful.", "Say OK").await;
    match &connectivity {
        Ok(_) => println!("{}", "OK".green()),
        Err(e) => println!("{} ({})", "FAIL".red(), e.attribution_reason()),
    }

    // Sessions
    let sessions_dir = oxo_flow_ai::session::sessions_dir();
    let count = std::fs::read_dir(&sessions_dir)
        .map(|e| e.filter_map(|x| x.ok()).count())
        .unwrap_or(0);
    println!("  Sessions:   {}", count.to_string().cyan());
    println!(
        "  Storage:    {}",
        sessions_dir.display().to_string().dimmed()
    );

    println!(
        "  Run {} for comprehensive self-test.",
        "oxo-flow ai test".bold()
    );

    connectivity_outcome(&connectivity)
}

/// Comprehensive self-test: connectivity + generation + analysis.
pub async fn ai_test_command() -> Result<()> {
    println!("{}", "AI Self-Test".bold().green().underline());
    println!();

    let provider = provider::create_provider_from_env()?;
    if provider.name() == "disabled" {
        anyhow::bail!("AI is disabled. Run 'oxo-flow ai setup' first.");
    }

    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut warned = 0usize;
    let total = 3usize;

    // Test 1: Connectivity
    print!("  [1/3] Connectivity ... ");
    match provider
        .chat("You are helpful.", "Reply with just the word OK")
        .await
    {
        Ok(r) => record_verdict(
            classify_connectivity_reply(&r),
            &mut passed,
            &mut failed,
            &mut warned,
        ),
        Err(e) => {
            let reason = e.attribution_reason();
            println!("{} ({})", "FAIL".red(), reason);
            anyhow::bail!("Connectivity test failed ({reason}) — check API key and network");
        }
    }

    // Test 2: Template generation
    print!("  [2/3] Generation ... ");
    let test_intent = "a single rule that writes hello world to a file";
    let system = r#"Generate a minimal .oxoflow workflow. Output ONLY the TOML inside ```toml fences.
The workflow should be: [workflow] name="test", [[rules]] name="hello", output=["hello.txt"],
threads=1, memory="1G", shell="echo hello > hello.txt".
No explanation, just the TOML."#;
    let user_msg = format!("Generate: {test_intent}");
    match provider.chat(system, &user_msg).await {
        Ok(response) => record_verdict(
            classify_generation_reply(&response),
            &mut passed,
            &mut failed,
            &mut warned,
        ),
        Err(e) => {
            let reason = e.attribution_reason();
            println!("{} ({})", "FAIL".red(), reason);
            anyhow::bail!("Generation test failed ({reason})");
        }
    }

    // Test 3: Analysis (dry-run) on a trivial workflow
    print!("  [3/3] Analysis ... ");
    let system = AUDIT_CHECKLIST_PROMPT;
    let user = format!("Audit this workflow:\n```toml\n{AUDIT_SAMPLE_WORKFLOW}\n```");
    match provider.chat(system, &user).await {
        Ok(response) => record_verdict(
            classify_audit_reply(&response),
            &mut passed,
            &mut failed,
            &mut warned,
        ),
        Err(e) => {
            // A FAIL must end the command non-zero: it used to print FAIL
            // and then "All tests completed." with exit 0, so CI and scripts
            // read a broken provider as healthy (audit finding).
            let reason = e.attribution_reason();
            println!("{} ({})", "FAIL".red(), reason);
            anyhow::bail!(
                "AI self-test failed ({reason}) — the analysis test could not reach the provider"
            );
        }
    }

    // Issue #1699: exit 0 means every check PASSED. Any FAIL or WARN makes
    // the self-test exit non-zero and the summary says so — it no longer
    // printed "All tests completed." on a broken run.
    println!();
    if failed == 0 && warned == 0 && passed == total {
        println!("{}", format!("All {total} tests passed.").bold().green());
        println!("  Run 'oxo-flow ai' for quick status anytime.");
        return Ok(());
    }
    println!(
        "{}",
        format!("Self-test failed: {passed}/{total} passed, {failed} failed, {warned} warning(s).")
            .red()
            .bold()
    );
    println!("  Fix the failing checks above, then re-run 'oxo-flow ai test'.");
    anyhow::bail!(
        "AI self-test failed: {passed}/{total} checks passed ({failed} failed, {warned} warning(s))"
    );
}

/// Interactive setup wizard.
pub async fn ai_setup_command() -> Result<()> {
    // Detect non-interactive environments (CI, pipes, cargo run without TTY)
    if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        println!(
            "{}",
            "AI Setup — Non-Interactive Mode".bold().green().underline()
        );
        println!();
        println!("  The interactive wizard requires a terminal.");
        println!();
        println!("  To configure AI non-interactively, set environment variables:");
        println!(
            "    export OXO_FLOW_AI_PROVIDER=<deepseek|openai|openai-responses|claude|ollama>"
        );
        println!(
            "    export DEEPSEEK_API_KEY=sk-...     # or OPENAI_API_KEY, ANTHROPIC_AUTH_TOKEN"
        );
        println!();
        println!("  Or edit the config file directly:");
        println!(
            "    {}",
            provider::ai_config_path().display().to_string().dimmed()
        );
        println!();
        println!("  See docs: https://traitome.github.io/oxo-flow/latest/reference/ai-cli/");
        return Ok(());
    }

    println!("{}", "AI Setup Wizard".bold().green().underline());
    println!();
    println!("  This will configure AI for oxo-flow and save to:");
    println!(
        "    {}",
        provider::ai_config_path().display().to_string().dimmed()
    );
    println!();

    // Step 1: Choose provider
    println!("{}", "Step 1: Choose Provider".bold());
    println!("  [1] DeepSeek (OpenAI-compatible, recommended)");
    println!("  [2] OpenAI / OpenAI-compatible (Groq, Together, Azure, etc.)");
    println!("  [3] Anthropic Claude / Anthropic-compatible");
    println!("  [4] Ollama (local)");
    println!("  [5] OpenAI Responses API (POST /v1/responses)");
    print!("\n  Select [1-5]: ");

    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    let choice = input.trim();

    let (provider_name, key_env, key_prompt) = match choice {
        "1" => ("deepseek", "DEEPSEEK_API_KEY", "Enter DeepSeek API key"),
        "2" => ("openai", "OPENAI_API_KEY", "Enter OpenAI API key"),
        "3" => ("claude", "ANTHROPIC_AUTH_TOKEN", "Enter Anthropic API key"),
        "4" => ("ollama", "", ""),
        "5" => ("openai-responses", "OPENAI_API_KEY", "Enter OpenAI API key"),
        _ => anyhow::bail!("Invalid choice: {choice}"),
    };

    // Step 2: API key (skip for Ollama)
    let api_key = if choice == "4" {
        None
    } else {
        println!();
        println!("{}", "Step 2: API Key".bold());
        println!("  {}:", key_prompt);
        print!("  ");
        let mut key = String::new();
        std::io::stdin().read_line(&mut key)?;
        let key = key.trim().to_string();
        if key.is_empty() {
            anyhow::bail!("API key is required");
        }
        Some(key)
    };

    // Step 3: Model (optional)
    println!();
    println!(
        "{}",
        "Step 3: Model (optional, press Enter for default)".bold()
    );
    print!("  Model name: ");
    let mut model = String::new();
    std::io::stdin().read_line(&mut model)?;
    let model = model.trim().to_string();
    let model = if model.is_empty() { None } else { Some(model) };

    persist_setup_config(provider_name, api_key.as_deref(), model.as_deref());

    println!();
    println!(
        "{} Configuration saved to {}",
        "✓".green(),
        provider::ai_config_path().display()
    );
    if api_key.is_some() {
        println!();
        println!("  {} To use in current terminal, run:", "💡".bold());
        println!("    export OXO_FLOW_AI_PROVIDER={provider_name}");
        println!("    export {key_env}=\"<your-key>\"");
    }

    // Test connectivity (provider picks up from saved config)
    print!("  Testing connectivity ... ");
    let provider = provider::create_provider_from_env()?;
    let probe = provider.chat("You are helpful.", "Say OK").await;
    match setup_connectivity_line(&probe) {
        // Never echo the raw `AiError` Display (endpoint URL + upstream
        // body): the line carries the sanitized attribution category only
        // (issue #1780).
        Some(line) => println!("{line}"),
        None => println!("{}", "Connected!".green()),
    }

    println!();
    println!(
        "  Run {} for comprehensive self-test.",
        "oxo-flow ai test".bold()
    );
    println!("  Run {} anytime to check status.", "oxo-flow ai".bold());

    // A failed connectivity probe exits non-zero like `oxo-flow ai` / `ai test`.
    connectivity_outcome(&probe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_without_url_keeps_saved_endpoint_for_same_provider() {
        assert_eq!(
            keep_saved_api_url(
                "deepseek",
                None,
                Some("deepseek"),
                Some("https://api.example.com/v1")
            ),
            Some("https://api.example.com/v1".to_string())
        );
    }

    #[test]
    fn setup_switching_provider_does_not_inherit_endpoint() {
        assert_eq!(
            keep_saved_api_url(
                "ollama",
                None,
                Some("deepseek"),
                Some("https://api.example.com/v1")
            ),
            None
        );
        // Case differences in the provider spelling are the same provider.
        assert_eq!(
            keep_saved_api_url(
                "DeepSeek",
                None,
                Some("deepseek"),
                Some("https://api.example.com/v1")
            )
            .as_deref(),
            Some("https://api.example.com/v1")
        );
    }

    #[test]
    fn setup_explicit_url_wins_and_empty_saved_url_is_ignored() {
        assert_eq!(
            keep_saved_api_url(
                "deepseek",
                Some("https://new.example.com/v1"),
                Some("deepseek"),
                Some("https://old.example.com/v1")
            ),
            Some("https://new.example.com/v1".to_string())
        );
        assert_eq!(
            keep_saved_api_url("deepseek", None, Some("deepseek"), Some("")),
            None
        );
        assert_eq!(keep_saved_api_url("deepseek", None, None, None), None);
    }

    #[test]
    fn connectivity_outcome_propagates_probe_failure() {
        assert!(connectivity_outcome(&Ok("OK".to_string())).is_ok());

        let err = AiError::Auth {
            provider: "openai".into(),
            message: "HTTP 401: bad key at https://internal.example/secret".into(),
        };
        let outcome = connectivity_outcome(&Err(err)).unwrap_err().to_string();
        assert!(
            outcome.contains("Connectivity check failed"),
            "unexpected message: {outcome}"
        );
        // Issue #1697: the failure line names the category, never the URL.
        assert!(outcome.contains("authentication failed"), "{outcome}");
        assert!(!outcome.contains("internal.example"), "{outcome}");
    }

    #[test]
    fn setup_connectivity_failure_line_is_sanitized_and_exits_non_zero() {
        // Issue #1780: the setup probe used to print the raw AiError Display
        // (endpoint URL + upstream body) and still exit 0. The shared
        // helpers make the failure line category-only and the outcome Err.
        let ok = Ok("OK".to_string());
        assert_eq!(setup_connectivity_line(&ok), None);
        assert!(connectivity_outcome(&ok).is_ok());

        let failed = Err(AiError::Provider {
            provider: "openai".into(),
            message: "HTTP 502: <html>upstream-body-marker</html> at \
                      https://internal-proxy.example:8443/v1/chat/completions"
                .into(),
        });
        let line = setup_connectivity_line(&failed).expect("failure must produce a line");
        assert!(line.contains("Failed"), "{line}");
        assert!(line.contains("provider error (HTTP 502)"), "{line}");
        for forbidden in [
            "http",
            "internal-proxy.example",
            "/v1/chat/completions",
            "upstream-body-marker",
        ] {
            assert!(
                !line.contains(forbidden),
                "setup failure line leaked {forbidden:?}: {line}"
            );
        }
        let outcome = connectivity_outcome(&failed)
            .expect_err("a failed setup probe must exit non-zero")
            .to_string();
        assert!(outcome.contains("provider error (HTTP 502)"), "{outcome}");
        for forbidden in ["http", "internal-proxy.example", "upstream-body-marker"] {
            assert!(
                !outcome.contains(forbidden),
                "setup exit error leaked {forbidden:?}: {outcome}"
            );
        }

        // A dead host (transport/network class) is sanitized the same way.
        let unreachable = Err(AiError::Network {
            message: "error sending request for url (http://127.0.0.1:9/v1/chat)".into(),
        });
        let line = setup_connectivity_line(&unreachable).expect("failure line");
        assert!(!line.contains("127.0.0.1"), "{line}");
        assert!(!line.contains("http"), "{line}");
        assert!(line.contains("network error"), "{line}");
        assert!(connectivity_outcome(&unreachable).is_err());
    }

    #[test]
    fn audit_reply_requires_leading_pass_and_no_fail_token() {
        assert_eq!(classify_audit_reply("PASS"), TestVerdict::Pass);
        assert_eq!(classify_audit_reply("  pass  "), TestVerdict::Pass);
        assert_eq!(
            classify_audit_reply("PASS — the workflow is valid."),
            TestVerdict::Pass
        );
        assert!(matches!(
            classify_audit_reply("FAIL: no [workflow] table"),
            TestVerdict::Fail(_)
        ));
        assert!(matches!(
            classify_audit_reply("fail: missing shell"),
            TestVerdict::Fail(_)
        ));
        // Issue #1699 evidence: neither of these may be a PASS.
        assert!(matches!(
            classify_audit_reply("This run did NOT PASS: cannot PASS the check"),
            TestVerdict::Warn(_)
        ));
        assert!(matches!(
            classify_audit_reply("FAIL: synthetic connectivity reason"),
            TestVerdict::Fail(_)
        ));
        // A FAIL token anywhere beats a PASS prefix.
        assert!(matches!(
            classify_audit_reply("PASS but actually FAIL"),
            TestVerdict::Fail(_)
        ));
        // PASSED is not the PASS verdict word.
        assert!(matches!(
            classify_audit_reply("PASSED"),
            TestVerdict::Warn(_)
        ));
        assert!(matches!(classify_audit_reply(""), TestVerdict::Warn(_)));
    }

    #[test]
    fn connectivity_reply_classification() {
        assert_eq!(classify_connectivity_reply("OK"), TestVerdict::Pass);
        assert_eq!(classify_connectivity_reply("  OK\n"), TestVerdict::Pass);
        assert!(matches!(
            classify_connectivity_reply("ok"),
            TestVerdict::Warn(_)
        ));
        assert!(matches!(
            classify_connectivity_reply("FAIL: synthetic connectivity reason"),
            TestVerdict::Fail(_)
        ));
        assert!(matches!(
            classify_connectivity_reply("hello there"),
            TestVerdict::Warn(_)
        ));
    }

    #[test]
    fn generation_reply_classification() {
        assert_eq!(
            classify_generation_reply("[workflow]\nname = \"test\"\n[[rules]]\nname = \"hello\""),
            TestVerdict::Pass
        );
        assert!(matches!(
            classify_generation_reply("FAIL: I cannot generate that"),
            TestVerdict::Fail(_)
        ));
        assert!(matches!(
            classify_generation_reply("[workflow]\nname = \"test\""),
            TestVerdict::Warn(_)
        ));
    }

    /// Issue #1733: the FAIL verdict is a whole-word family
    /// (`fail`/`fails`/`failed`/`failure`) so `FAILED: ...` and `Failure: ...`
    /// are failures, identifiers like `fail_safe` stay one word and do not
    /// fail a PASS reply, and an explicit negation (`no FAIL`, `no failed
    /// checks`) does not flip a PASS reply to FAIL.
    #[test]
    fn audit_reply_fail_family_tokens_and_negation() {
        // FAILED / Failure / FAILS are FAIL verdicts, not WARN.
        for reply in [
            "FAILED: missing [workflow] table",
            "Failure: rule step1 has no shell",
            "fails: item 4 (dependency cycle)",
            "FAILURE — item 3 violated",
            "FAIL - missing depends_on",
            "(FAIL) missing output",
            "FAIL, item 5",
        ] {
            assert!(
                matches!(classify_audit_reply(reply), TestVerdict::Fail(_)),
                "{reply:?} must classify as Fail"
            );
        }

        // fail_safe-style identifiers are ONE word and never a verdict; a
        // PASS-leading reply that mentions them still passes.
        for reply in [
            "PASS — the workflow uses a fail_safe mode.",
            "PASS: fail_safe and fail_fast are not used; workflow is valid.",
            "PASS — no FAIL.",
            "PASS — no failed checks; every checklist item holds.",
            "PASS: the workflow does not fail any item.",
            "PASS — without failure, all items hold.",
            "PASS. Zero fails recorded.",
        ] {
            assert_eq!(
                classify_audit_reply(reply),
                TestVerdict::Pass,
                "{reply:?} must stay Pass"
            );
        }

        // Hyphens still separate words: fail-fast remains detectable.
        assert!(matches!(
            classify_audit_reply("PASS — fail-fast mode breaks item 4"),
            TestVerdict::Fail(_)
        ));
        // Negation does not carry across a clause boundary: a later
        // un-negated FAIL is still a failure.
        assert!(matches!(
            classify_audit_reply("PASS — no problem. FAIL: missing shell"),
            TestVerdict::Fail(_)
        ));

        // Connectivity and generation share the classifier.
        assert!(matches!(
            classify_connectivity_reply("FAILED: refused"),
            TestVerdict::Fail(_)
        ));
        assert!(matches!(
            classify_connectivity_reply("OK — fail_safe is irrelevant"),
            TestVerdict::Warn(_)
        ));
        assert!(matches!(
            classify_generation_reply("Failure: cannot generate that"),
            TestVerdict::Fail(_)
        ));
        assert_eq!(
            classify_generation_reply(
                "[workflow]\nname = \"test\"\n[[rules]]\nname = \"hello\"\n# fail_safe"
            ),
            TestVerdict::Pass
        );
    }

    #[test]
    fn audit_prompt_carries_the_schema_checklist() {
        for needle in [
            "[workflow]",
            "[[rules]]",
            "depends_on",
            "[rules.resources]",
            "threads",
            "memory",
            "FAIL: <reason>",
        ] {
            assert!(
                AUDIT_CHECKLIST_PROMPT.contains(needle),
                "audit prompt must mention {needle}"
            );
        }
        // The sample workflow is canonical (non-deprecated) TOML and parses
        // as a real oxo-flow workflow.
        let config = oxo_flow_core::config::WorkflowConfig::parse(AUDIT_SAMPLE_WORKFLOW)
            .expect("self-test sample workflow must parse");
        assert_eq!(config.workflow.name, "self-test");
        // Item 4 must be verifiable in the sample: a second rule that
        // declares `depends_on` AND reads the first rule's output as input.
        // Without that, strict models answer `FAIL: missing depends_on`
        // against a workflow that satisfies the checklist.
        assert_eq!(config.rules.len(), 2, "sample must have a wired pair");
        let producer = &config.rules[0];
        let consumer = &config.rules[1];
        assert_eq!(producer.name, "step1");
        assert_eq!(consumer.name, "step2");
        assert!(
            consumer.depends_on.iter().any(|d| d == &producer.name),
            "consumer must declare depends_on = [\"step1\"]"
        );
        let producer_outputs = producer.output.to_vec();
        let consumer_inputs = consumer.input.to_vec();
        assert!(
            consumer_inputs
                .iter()
                .any(|i| producer_outputs.iter().any(|o| o == i)),
            "consumer input must read the producer output: {consumer_inputs:?} vs {producer_outputs:?}"
        );
        for rule in &config.rules {
            assert!(rule.resources.threads >= 1, "{} needs threads", rule.name);
            assert!(
                rule.resources.memory.is_some(),
                "{} needs memory",
                rule.name
            );
        }
        // The checklist wording must state that a single-rule workflow
        // satisfies the dependency item (it has no dependency to declare).
        assert!(AUDIT_CHECKLIST_PROMPT.contains("A single-rule workflow"));
    }
}
