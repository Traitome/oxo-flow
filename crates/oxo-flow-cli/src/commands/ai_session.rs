//! Shared AI session management — wired into all AI command paths.
//!
//! Ensures every AI interaction is logged with cost tracking and
//! session persistence to `.oxo-flow/ai_sessions/`.

use colored::Colorize;
use oxo_flow_ai::provider::AiProvider;
use oxo_flow_ai::session::AiSession;
use oxo_flow_ai::types::Usage;
use std::path::Path;

/// Run an AI operation with full session tracking.
///
/// Wraps the AI call, accumulates usage, saves the session, and
/// prints a cost summary. This is the SINGLE entry point for all
/// AI command interactions — ensuring Layers 1-2-3 are properly
/// connected for observability.
pub struct AiCommandSession {
    session: AiSession,
    provider_name: String,
    model_name: String,
}

impl AiCommandSession {
    /// Begin a new AI session for a command.
    pub fn begin(command: &str, intent: &str, provider: &AiProvider) -> Self {
        let session = AiSession::new(
            command,
            intent,
            provider.name(),
            &provider.model().unwrap_or_else(|| "default".into()),
        );
        Self {
            provider_name: provider.name().to_string(),
            model_name: provider.model().unwrap_or_else(|| "default".into()),
            session,
        }
    }

    /// Create with workflow path context.
    pub fn with_workflow(self, path: &Path) -> Self {
        let session = self.session.with_workflow(path);
        Self {
            session,
            provider_name: self.provider_name,
            model_name: self.model_name,
        }
    }

    /// Record usage from an AI call.
    pub fn record_usage(&mut self, usage: &Usage) {
        self.session.add_usage(usage);
    }

    /// Record the conversation transcript (system + user + any follow-up
    /// turns) on the session so the archive is not empty (issue #1697).
    pub fn record_messages(&mut self, messages: &[oxo_flow_ai::types::Message]) {
        self.session.messages = messages
            .iter()
            .map(oxo_flow_ai::session::SessionMessage::from_message)
            .collect();
    }

    /// Record a tool invocation made during the agent loop.
    pub fn record_tool_call(
        &mut self,
        name: &str,
        arguments: &str,
        result_preview: &str,
        success: bool,
        duration_ms: u64,
    ) {
        self.session
            .tool_calls
            .push(oxo_flow_ai::session::ToolCallRecord {
                timestamp: chrono::Utc::now(),
                tool_name: name.to_string(),
                arguments: arguments.to_string(),
                result_preview: result_preview.chars().take(200).collect(),
                success,
                duration_ms,
            });
    }

    /// Complete the session successfully, save to disk, and print a summary.
    pub fn complete(mut self, confidence: f64) {
        self.finish_successfully(confidence);
        let input_tokens = self.session.total_usage.prompt_tokens;
        let output_tokens = self.session.total_usage.completion_tokens;
        if input_tokens > 0 || output_tokens > 0 {
            println!(
                "{} AI session: {} | tokens: {} in + {} out",
                "  ✓".green(),
                self.session.id,
                input_tokens,
                output_tokens
            );
        } else {
            println!("{} AI session: {}", "  ✓".green(), self.session.id);
        }
    }

    /// Complete the session successfully and save to disk, without
    /// printing — for commands whose stdout must stay machine-readable.
    pub fn complete_quiet(mut self, confidence: f64) {
        self.finish_successfully(confidence);
    }

    fn finish_successfully(&mut self, confidence: f64) {
        // complete() consumes the session; clone keeps the borrow simple.
        self.session = self.session.clone().complete(confidence);
        if let Err(e) = oxo_flow_ai::session::save_session(&self.session) {
            tracing::warn!("Failed to save AI session: {e}");
        }
    }

    /// Mark the session as failed and save to disk.
    pub fn fail(mut self, error: &str) {
        self.session = self.session.fail(error);
        // The failure path is exactly the archive you most want on disk —
        // a silent save loss contradicts the auto-archival contract (M-6):
        // warn for the same reason finish_successfully warns.
        if let Err(e) = oxo_flow_ai::session::save_session(&self.session) {
            tracing::warn!("Failed to save AI session: {e}");
        }
        tracing::warn!("AI session failed: {} — {}", self.session.id, error);
    }

    /// Borrow the underlying session.
    pub fn session(&self) -> &AiSession {
        &self.session
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_creation() {
        let provider = AiProvider::Noop;
        let cmd = AiCommandSession::begin("test", "intent", &provider);
        assert_eq!(cmd.session.command, "test");
    }

    #[test]
    fn record_messages_populates_the_archived_transcript() {
        use oxo_flow_ai::types::Message;
        let mut cmd = AiCommandSession::begin("explain", "wgs", &AiProvider::Noop);
        assert!(cmd.session().messages.is_empty());
        cmd.record_messages(&[
            Message::system("system prompt"),
            Message::user("user prompt"),
        ]);
        let archived = &cmd.session().messages;
        assert_eq!(archived.len(), 2);
        assert_eq!(archived[0].role, "system");
        assert_eq!(archived[1].role, "user");
        assert!(archived[1].content_preview.contains("user prompt"));
        assert!(!archived[1].content_hash.is_empty());
    }
}
