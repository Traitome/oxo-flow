use crate::format::{Diagnostic, Severity};
use regex::Regex;
use std::sync::LazyLock;

/// Scan text for common secret patterns (API keys, passwords, tokens).
///
/// Returns a list of warnings for any potential secrets found.
#[must_use]
pub fn scan_for_secrets(text: &str) -> Vec<Diagnostic> {
    // Key-shaped patterns are anchored and require a credential body: the
    // bare `sk-` substring test flagged `task-list` / `disk-usage` as
    // Stripe keys on every lint (issue #324 finding 3), and a token
    // pattern with no body is not evidence of a secret. The word patterns
    // stay substring tests — they name a credential by itself.
    static TOKEN_PATTERNS: LazyLock<Vec<(Regex, &'static str, &'static str)>> =
        LazyLock::new(|| {
            [
                (r"\bakia[0-9a-z]{12,}", "AKIA", "Possible AWS Access Key"),
                (
                    r"\bsk-[a-z0-9_-]{8,}",
                    "sk-",
                    "Possible Stripe/OpenAI secret key",
                ),
                (
                    r"\bghp_[a-z0-9]{8,}",
                    "ghp_",
                    "Possible GitHub personal access token",
                ),
                (
                    r"\bglpat-[a-z0-9_-]{8,}",
                    "glpat-",
                    "Possible GitLab personal access token",
                ),
            ]
            .into_iter()
            .map(|(pattern, display, description)| {
                (
                    Regex::new(pattern).expect("valid secret pattern"),
                    display,
                    description,
                )
            })
            .collect()
        });
    static WORD_PATTERNS: [(&str, &str); 5] = [
        ("password", "Possible password in configuration"),
        ("secret", "Possible secret in configuration"),
        ("api_key", "Possible API key in configuration"),
        ("access_token", "Possible access token in configuration"),
        ("private_key", "Possible private key in configuration"),
    ];

    // One lowercase pass for the whole scan (it ran per pattern before).
    let lower = text.to_lowercase();
    let mut diagnostics = Vec::new();
    let mut push = |pattern: &str, description: &str| {
        diagnostics.push(Diagnostic {
            code: "S008".to_string(),
            severity: Severity::Warning,
            message: format!("{}: found pattern matching '{}'", description, pattern),
            rule: None,
            suggestion: Some(
                "Remove secrets from workflow files and use environment variables instead"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    };
    for (re, display, description) in TOKEN_PATTERNS.iter() {
        if re.is_match(&lower) {
            push(display, description);
        }
    }
    for (pattern, description) in WORD_PATTERNS {
        if lower.contains(pattern) {
            push(pattern, description);
        }
    }
    diagnostics
}
