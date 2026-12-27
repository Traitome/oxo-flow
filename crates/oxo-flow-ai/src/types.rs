//! Shared AI types — message structures, tool definitions, responses.
//!
//! These types align with the OpenAI/DeepSeek API format for maximum
//! compatibility across providers.

use serde::{Deserialize, Serialize};

// ── Message types ──────────────────────────────────────────────────────────

/// A chat message in the OpenAI-compatible format.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: MessageRole,
    pub content: String,
    /// DeepSeek reasoning models emit `reasoning_content` for assistant turns.
    /// It must be echoed back verbatim on subsequent API calls, so we keep it
    /// in the transcript (ignored by non-DeepSeek providers).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Message {
    pub fn system(content: &str) -> Self {
        Self {
            role: MessageRole::System,
            content: content.to_string(),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn user(content: &str) -> Self {
        Self {
            role: MessageRole::User,
            content: content.to_string(),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn assistant(content: &str) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: content.to_string(),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn assistant_with_reasoning(content: &str, reasoning_content: &str) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: content.to_string(),
            reasoning_content: Some(reasoning_content.to_string()),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn assistant_with_tools(tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: String::new(),
            reasoning_content: None,
            tool_calls: Some(tool_calls),
            tool_call_id: None,
            name: None,
        }
    }

    pub fn assistant_with_tools_and_reasoning(
        tool_calls: Vec<ToolCall>,
        reasoning_content: &str,
    ) -> Self {
        Self::assistant_with_tools_reasoning_content("", tool_calls, reasoning_content)
    }

    /// Assistant tool-call turn that also carries the model's prose (`content`)
    /// beside any `reasoning_content` (issue #1749). Models that narrate a plan
    /// before calling tools return both; dropping the prose weakened
    /// multi-round coherence and left transcripts incomplete. An absent or
    /// whitespace-only prose argument is stored as an empty string so no empty
    /// text block is echoed back to Anthropic (see
    /// [`push_followup_user_turn`]).
    pub fn assistant_with_tools_reasoning_content(
        content: &str,
        tool_calls: Vec<ToolCall>,
        reasoning_content: &str,
    ) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: if content.trim().is_empty() {
                String::new()
            } else {
                content.to_string()
            },
            reasoning_content: Some(reasoning_content.to_string()),
            tool_calls: Some(tool_calls),
            tool_call_id: None,
            name: None,
        }
    }

    /// Tool result message. Content is bounded to
    /// [`MAX_TOOL_RESULT_BYTES`] with a truncation marker (issue #73) —
    /// every transcript built through this constructor stays within
    /// predictable context limits.
    pub fn tool(tool_call_id: &str, name: &str, content: &str) -> Self {
        Self {
            role: MessageRole::Tool,
            content: bound_tool_result(content),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: Some(tool_call_id.to_string()),
            name: Some(name.to_string()),
        }
    }
}

/// Append a follow-up user instruction after a model reply, keeping the
/// transcript wire-safe for providers with strict role alternation
/// (Anthropic Messages rejects two consecutive user turns with HTTP 400).
///
/// A non-whitespace reply is echoed as an assistant turn before the
/// instruction. An empty or whitespace-only reply is never echoed — an
/// empty assistant text block is itself rejected by Anthropic — instead the
/// instruction is folded into the trailing user message when there is one
/// (issue #1696), and otherwise pushed as a new user turn. A `Tool` message
/// is never rewritten: its content is the tool result, so the instruction
/// follows it as a user turn, which the Anthropic wire converter merges
/// into the same user message with the `tool_result` blocks first (issue
/// #1735). The orchestrator's separate in-place nudge on a tool message
/// (issue #542) is unchanged.
pub fn push_followup_user_turn(messages: &mut Vec<Message>, model_reply: &str, instruction: &str) {
    if !model_reply.trim().is_empty() {
        messages.push(Message::assistant(model_reply));
        messages.push(Message::user(instruction));
        return;
    }
    match messages.last_mut() {
        Some(last) if last.role == MessageRole::User => {
            last.content.push_str("\n\n");
            last.content.push_str(instruction);
        }
        _ => messages.push(Message::user(instruction)),
    }
}

/// Maximum bytes a single tool result may occupy in a transcript.
pub const MAX_TOOL_RESULT_BYTES: usize = 16 * 1024;

/// Bound a tool result to [`MAX_TOOL_RESULT_BYTES`], keeping the head and
/// tail (UTF-8 safe) and inserting a marker reporting the original size.
pub fn bound_tool_result(content: &str) -> String {
    if content.len() <= MAX_TOOL_RESULT_BYTES {
        return content.to_string();
    }
    let half = MAX_TOOL_RESULT_BYTES / 2;
    let head = truncate_utf8_from_start(content, half);
    let tail = truncate_utf8_from_end(content, half);
    format!(
        "{head}\n[... tool result truncated: {} bytes total; middle omitted ...]\n{tail}",
        content.len()
    )
}

/// Largest prefix of `s` with at most `max_bytes` bytes (char-boundary safe).
pub(crate) fn truncate_utf8_from_start(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Largest suffix of `s` with at most `max_bytes` bytes (char-boundary safe).
fn truncate_utf8_from_end(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len() - max_bytes;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageRole {
    #[serde(rename = "system")]
    System,
    #[serde(rename = "user")]
    User,
    #[serde(rename = "assistant")]
    Assistant,
    #[serde(rename = "tool")]
    Tool,
}

// ── Tool definitions ───────────────────────────────────────────────────────

/// A tool definition exposed to the AI model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDef {
    /// Tool name (must match the registry key).
    pub name: String,
    /// Human-readable description — the model uses this to decide when to call.
    pub description: String,
    /// JSON Schema for the tool's parameters.
    pub parameters: serde_json::Value,
}

/// A tool call issued by the AI model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    /// Unique call identifier (matches the response tool_call_id).
    pub id: String,
    /// Function name to invoke.
    pub name: String,
    /// JSON-encoded arguments string.
    pub arguments: String,
}

// ── AI response ────────────────────────────────────────────────────────────

/// Parsed response from an AI provider chat call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiResponse {
    /// Text content (None when the model issues a tool call instead).
    pub content: Option<String>,
    /// Reasoning content emitted by DeepSeek-style reasoning models; must be
    /// echoed back in the next request when it is non-empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    /// Tool calls requested by the model (None when returning text).
    pub tool_calls: Option<Vec<ToolCall>>,
    /// Token usage for this call.
    pub usage: Usage,
    /// Why the response ended: "stop", "tool_calls", "length", etc.
    pub finish_reason: String,
}

/// Token usage for a single AI call.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// Prompt tokens served from the provider's prompt cache
    /// (Anthropic `cache_read_input_tokens`). Billed below the input rate,
    /// so cost estimates must not treat them as full-price input tokens.
    #[serde(default)]
    pub cache_read_tokens: u64,
    /// Prompt tokens spent writing to the provider's prompt cache
    /// (Anthropic `cache_creation_input_tokens`). Billed above the input
    /// rate, so cost estimates must not treat them as full-price tokens.
    #[serde(default)]
    pub cache_creation_tokens: u64,
}

impl Usage {
    /// Estimated cost in USD for DeepSeek models.
    /// Pricing as of 2026-08: deepseek-v4-pro $0.28/M in, $1.10/M out.
    ///
    /// DeepSeek charges cache reads at 1/10 input price and cache writes at
    /// input price. Cache fields arrive from the provider — DeepSeek reports
    /// `prompt_cache_hit_tokens` natively (folded into `cache_read_tokens`),
    /// so the below-rate branch is live on real DeepSeek traffic; hand-built
    /// `Usage` values may still violate `cache_read_tokens <= prompt_tokens`
    /// because `Usage` deserializes without enforcing it (review finding on
    /// an earlier PR — a hand-built value must not panic the estimator).
    pub fn cost_deepseek_v4_pro(&self) -> f64 {
        self.prompt_tokens.saturating_sub(self.cache_read_tokens) as f64 * 0.28 / 1_000_000.0
            + self.cache_read_tokens as f64 * 0.028 / 1_000_000.0
            + self.completion_tokens as f64 * 1.10 / 1_000_000.0
    }

    /// Estimated cost in USD for DeepSeek flash models.
    /// Pricing as of 2026-08: deepseek-v4-flash $0.14/M in, $0.55/M out.
    pub fn cost_deepseek_v4_flash(&self) -> f64 {
        self.prompt_tokens.saturating_sub(self.cache_read_tokens) as f64 * 0.14 / 1_000_000.0
            + self.cache_read_tokens as f64 * 0.014 / 1_000_000.0
            + self.completion_tokens as f64 * 0.55 / 1_000_000.0
    }
}

// ── Serialization helpers ──────────────────────────────────────────────────

/// Convert tool calls to the native API format for OpenAI-compatible providers.
pub fn tool_calls_to_openai(tool_calls: &[ToolCall]) -> serde_json::Value {
    serde_json::Value::Array(
        tool_calls
            .iter()
            .map(|tc| {
                serde_json::json!({
                    "id": tc.id,
                    "type": "function",
                    "function": {
                        "name": tc.name,
                        "arguments": tc.arguments,
                    }
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assistant_with_tools_reasoning_content_keeps_prose_and_normalizes_blank() {
        let calls = vec![ToolCall {
            id: "call_1".into(),
            name: "lookup_tool".into(),
            arguments: "{}".into(),
        }];
        let msg = Message::assistant_with_tools_reasoning_content(
            "Checking the registry first.",
            calls.clone(),
            "step by step",
        );
        assert_eq!(msg.content, "Checking the registry first.");
        assert_eq!(msg.reasoning_content.as_deref(), Some("step by step"));
        assert_eq!(msg.tool_calls.as_ref().map(Vec::len), Some(1));

        // Whitespace-only prose must never be stored as content — an empty
        // assistant text block is rejected by Anthropic.
        let blank = Message::assistant_with_tools_reasoning_content("   \n\t", calls.clone(), "");
        assert!(blank.content.is_empty());

        // Legacy signature keeps an empty content and forwards reasoning.
        let legacy = Message::assistant_with_tools_and_reasoning(calls, "why");
        assert!(legacy.content.is_empty());
        assert_eq!(legacy.reasoning_content.as_deref(), Some("why"));
    }

    #[test]
    fn message_serialization_roundtrip() {
        let msg = Message::user("Hello");
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("\"role\":\"user\""));
        assert!(json.contains("Hello"));
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(back.role, MessageRole::User);
        assert_eq!(back.content, "Hello");
    }

    #[test]
    fn tool_call_serialization() {
        let calls = vec![ToolCall {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"/tmp/test.txt"}"#.into(),
        }];
        let json = tool_calls_to_openai(&calls);
        assert_eq!(json[0]["id"], "call_1");
        assert_eq!(json[0]["function"]["name"], "read_file");
    }

    #[test]
    fn bound_tool_result_keeps_short_content_unchanged() {
        let content = "short tool output";
        assert_eq!(bound_tool_result(content), content);
    }

    #[test]
    fn bound_tool_result_truncates_long_content_with_marker() {
        let content = "abcdef".repeat(10_000); // 60_000 bytes
        let bounded = bound_tool_result(&content);
        assert!(bounded.len() < content.len() + 128);
        assert!(
            bounded.contains("tool result truncated"),
            "marker required: {bounded}"
        );
        assert!(
            bounded.contains("60000 bytes total"),
            "marker must report the total size: {bounded}"
        );
        // Head and tail survive so the model keeps both the leading and
        // trailing context of the result.
        assert!(bounded.starts_with("abcdefabcdef"));
        assert!(bounded.ends_with("abcdefabcdef"));
        assert_eq!(bounded.matches("truncated").count(), 1);
    }

    #[test]
    fn bound_tool_result_is_utf8_safe_at_boundaries() {
        // Multi-byte characters straddling the byte budget must not panic
        // or produce replacement characters.
        let content = "测".repeat(60_000); // 3 bytes per char
        let bounded = bound_tool_result(&content);
        assert!(!bounded.contains('\u{FFFD}'), "no replacement chars");
        assert!(bounded.chars().all(|c| c == '测'
            || c.is_ascii()
            || c == '['
            || c == ']'
            || c == '.'
            || c == ' '
            || c == '\n'
            || c == ':'
            || c.is_ascii_digit()));
    }

    #[test]
    fn tool_message_bounds_content() {
        let content = "x".repeat(100_000);
        let msg = Message::tool("call_1", "lookup_tool", &content);
        assert!(msg.content.len() < content.len());
        assert!(msg.content.contains("tool result truncated"));
        assert_eq!(msg.tool_call_id.as_deref(), Some("call_1"));
    }

    #[test]
    fn usage_cost_is_positive() {
        let usage = Usage {
            prompt_tokens: 1000,
            completion_tokens: 500,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
        };
        assert!(usage.cost_deepseek_v4_pro() > 0.0);
        assert!(usage.cost_deepseek_v4_flash() > 0.0);
        assert!(usage.cost_deepseek_v4_pro() > usage.cost_deepseek_v4_flash());
    }

    #[test]
    fn usage_deserializes_without_cache_fields() {
        // Archived sessions written before cache accounting carry only the
        // two base counters — old JSON must keep loading (`#[serde(default)]`).
        let usage: Usage =
            serde_json::from_str(r#"{"prompt_tokens": 10, "completion_tokens": 5}"#).unwrap();
        assert_eq!(usage.cache_read_tokens, 0);
        assert_eq!(usage.cache_creation_tokens, 0);
    }

    #[test]
    fn usage_cache_read_tokens_are_billed_below_input() {
        // Cache reads bill at 1/10 the input rate on DeepSeek, so a Usage
        // with the same prompt_tokens but more of them cached must be
        // strictly cheaper — and cache_creation (billed at input price)
        // must not change the estimate.
        let plain = Usage {
            prompt_tokens: 1_000_000,
            completion_tokens: 0,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
        };
        let cached = Usage {
            cache_read_tokens: 800_000,
            ..plain.clone()
        };
        let written = Usage {
            cache_creation_tokens: 800_000,
            ..plain.clone()
        };
        assert!(
            cached.cost_deepseek_v4_pro() < plain.cost_deepseek_v4_pro(),
            "cache reads must bill below input rate"
        );
        assert_eq!(
            written.cost_deepseek_v4_pro(),
            plain.cost_deepseek_v4_pro(),
            "cache writes bill at input price on this estimator"
        );
    }

    #[test]
    fn followup_turn_echoes_a_nonempty_reply_as_assistant() {
        let mut messages = vec![Message::user("initial")];
        push_followup_user_turn(&mut messages, "not JSON", "reply with JSON");
        let roles: Vec<MessageRole> = messages.iter().map(|m| m.role.clone()).collect();
        assert_eq!(
            roles,
            vec![MessageRole::User, MessageRole::Assistant, MessageRole::User]
        );
        assert_eq!(messages[1].content, "not JSON");
        assert_eq!(messages[2].content, "reply with JSON");
    }

    #[test]
    fn followup_turn_folds_whitespace_reply_into_last_user_message() {
        // An empty reply must not become an empty assistant text block
        // (Anthropic rejects it), and a bare user push would create two
        // consecutive user turns (also 400).
        let mut messages = vec![Message::user("initial")];
        push_followup_user_turn(&mut messages, "", "retry");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, MessageRole::User);
        assert_eq!(messages[0].content, "initial\n\nretry");

        // Whitespace-only behaves like empty.
        let mut messages = vec![Message::user("initial")];
        push_followup_user_turn(&mut messages, "  \n\t", "retry");
        assert_eq!(messages.len(), 1);
        assert!(messages[0].content.ends_with("retry"));
    }

    #[test]
    fn followup_turn_after_tool_message_pushes_a_user_turn_not_a_tool_rewrite() {
        // A Tool message's content is the tool result and must never be
        // rewritten with a follow-up instruction (issue #1735). The new
        // User turn converts to a trailing text block after the tool_result
        // blocks on the Anthropic wire.
        let mut messages = vec![Message::tool("call_1", "lookup_tool", "found 8")];
        push_followup_user_turn(&mut messages, "   ", "retry");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, MessageRole::Tool);
        assert_eq!(messages[0].content, "found 8");
        assert_eq!(messages[1].role, MessageRole::User);
        assert_eq!(messages[1].content, "retry");
    }

    #[test]
    fn followup_turn_with_empty_history_pushes_a_user_message() {
        let mut messages = Vec::new();
        push_followup_user_turn(&mut messages, "", "retry");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, MessageRole::User);
        assert_eq!(messages[0].content, "retry");
    }
}
