//! Orchestrator event stream — real-time observability for agent loops.
//!
//! The web chat forwards these over SSE; the CLI passes `None` and sees no
//! behavior change. Text events carry complete round responses (the agent
//! loop is full-response; token-level streaming is not implemented) —
//! including prose the model returns alongside tool calls (issue #1749).

use serde::Serialize;

/// Structured progress for one agent-loop round.
///
/// Emitted before each provider call and at every phase boundary so long
/// multi-round generations (8–14 minutes of tool + validation rounds) have
/// observable motion instead of a static "planning" label. The web chat
/// forwards this verbatim over SSE; the CLI ignores it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProgressEvent {
    /// 1-based loop round (0 for the initial plan phase).
    pub round: u32,
    /// Round budget for this generation.
    pub max_rounds: u32,
    /// Phase within the round: `plan`, `generate`, `tool`, `validate`.
    pub step: String,
    /// Tool name when `step == "tool"`.
    pub tool: Option<String>,
    /// Milliseconds since the loop started.
    pub elapsed_ms: u64,
    /// Cumulative prompt tokens billed so far.
    pub prompt_tokens: u64,
    /// Cumulative completion tokens billed so far.
    pub completion_tokens: u64,
}

/// One observable step in the agent loop.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum AgentEvent {
    /// The loop entered a phase (planning, executing tools, validating).
    Status(String),
    /// Structured round progress (round index, phase, elapsed, usage).
    Progress(ProgressEvent),
    /// The model requested a tool call.
    ToolCall { name: String, args: String },
    /// A tool call finished; `summary` is a truncated preview.
    ToolResult { name: String, summary: String },
    /// The model returned text this round (complete response) — including
    /// prose returned alongside tool calls, emitted before the
    /// `executing tools` status (issue #1749).
    Text(String),
    /// A structured action the caller may act on (reserved).
    Action(String, serde_json::Value),
    /// The loop finished.
    Done,
}

/// Sink receiving orchestrator events (mutable, single-threaded by the loop).
pub type AgentEventSink = dyn FnMut(AgentEvent) + Send;

/// Append one round's text to a multi-round buffer, keeping rounds on
/// separate lines.
///
/// `AgentEvent::Text` carries a complete round response and a generation
/// emits several — narrated tool-call rounds (issue #1749) and validation
/// retries. The line-anchored fence scan in `extract_toml` requires a fence
/// opener to start a line, so concatenating a round that lacks a trailing
/// newline with a following round that opens a ```toml fence would glue
/// prose to the fence. Every accumulator that buffers rounds across
/// `Text` events uses this instead of a bare `push_str`.
pub fn append_text_round(buf: &mut String, chunk: &str) {
    if !buf.is_empty() && !buf.ends_with('\n') {
        buf.push('\n');
    }
    buf.push_str(chunk);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_text_round_keeps_rounds_on_their_own_lines() {
        let mut buf = String::new();
        append_text_round(&mut buf, "first round");
        assert_eq!(buf, "first round");

        // A following round that opens a fence must start on its own line.
        append_text_round(&mut buf, "```toml\n[workflow]\n```");
        assert_eq!(buf, "first round\n```toml\n[workflow]\n```");

        // A round already ending in a newline is not padded further.
        let mut buf = String::from("done\n");
        append_text_round(&mut buf, "next");
        assert_eq!(buf, "done\nnext");
    }
}
