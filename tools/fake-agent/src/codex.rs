//! Codex rollouts: the records the fake writes for `--transcript-kind codex`.

use super::*;

impl Transcript {
    /// A Codex rollout at `path` (SPEC-503).
    pub(super) fn open_codex(path: PathBuf, session_id: &str) -> io::Result<Self> {
        let mut transcript = Self::open(path, session_id)?;
        transcript.kind = TranscriptKind::Codex;
        Ok(transcript)
    }

    /// Appends Codex records, after the rollout's `session_meta` when it is new (Codex writes the
    /// file at the session's first turn).
    pub(super) fn append_codex(&self, records: &[Value]) -> io::Result<()> {
        let empty = std::fs::metadata(&self.path).map_or(true, |m| m.len() == 0);
        if empty {
            let now = rfc3339(now_ms());
            self.append(&[
                json!({"timestamp": now, "ordinal": 0, "type": "session_meta",
                "payload": {"session_id": self.session_id, "id": self.session_id,
                    "timestamp": now, "cwd": self.cwd, "originator": "fake-agent",
                    "cli_version": "0.0.0-fake", "model_provider": "openai",
                    "history_mode": "paginated"}}),
            ])?;
        }
        self.append(records)
    }

    pub(super) fn codex_event(timestamp: &str, payload: Value) -> Value {
        json!({"timestamp": timestamp, "type": "event_msg", "payload": payload})
    }

    fn codex_message(timestamp: &str, role: &str, kind: &str, text: &str) -> Value {
        json!({"timestamp": timestamp, "type": "response_item", "payload": {
            "type": "message", "role": role, "content": [{"type": kind, "text": text}]}})
    }

    /// The start of a Codex turn: `task_started`, `turn_context` and the user's message.
    pub(super) fn codex_begin(&mut self, prompt: &str) -> io::Result<()> {
        let timestamp = rfc3339(now_ms());
        let turn = self.turns.to_string();
        self.append_codex(&[
            Self::codex_event(&timestamp, json!({"type": "task_started", "turn_id": turn})),
            json!({"timestamp": timestamp, "type": "turn_context", "payload": {
                "turn_id": turn, "cwd": self.cwd, "model": "fake-codex-model"}}),
            Self::codex_message(&timestamp, "user", "input_text", prompt),
        ])
    }

    /// The end of a Codex turn: the answer, its usage and rate limits, and `task_complete`.
    pub(super) fn codex_answer(&mut self, prompt: &str, answer: &str) -> io::Result<()> {
        let timestamp = rfc3339(now_ms());
        let (input, output) = (10 + prompt.len() as u64, 4 + answer.len() as u64);
        self.total_tokens += input + output;
        let used = (10.0 * self.turns as f64).min(99.0);
        let usage = json!({"input_tokens": input, "cached_input_tokens": 0,
            "cache_write_input_tokens": 0, "output_tokens": output,
            "reasoning_output_tokens": 0, "total_tokens": input + output});
        // Each response's usage is its own record, by an id no other response has, as Codex
        // 0.169.0 writes it; `token_count` repeats the session's totals (SPEC-503 CDX-004).
        let response = format!("resp_fake_{}_{}", now_ms(), self.turns);
        self.append_codex(&[
            Self::codex_message(&timestamp, "assistant", "output_text", answer),
            json!({"timestamp": timestamp, "type": "token_usage_record", "payload": {
                "turn_id": self.turns.to_string(), "response_id": response, "usage": usage}}),
            Self::codex_event(
                &timestamp,
                json!({"type": "token_count",
                "info": {"total_token_usage": {"total_tokens": self.total_tokens},
                    "last_token_usage": usage, "model_context_window": 200_000},
                "rate_limits": self.codex_rate_limits(used, None)}),
            ),
            Self::codex_event(
                &timestamp,
                json!({"type": "task_complete",
                "turn_id": self.turns.to_string(), "last_agent_message": answer,
                "duration_ms": 1}),
            ),
        ])
    }

    pub(super) fn codex_rate_limits(&self, used: f64, reached: Option<&str>) -> Value {
        json!({"limit_id": "codex", "primary": {"used_percent": used, "window_minutes": 300,
            "resets_at": now_ms() / 1000 + 3600}, "secondary": null, "plan_type": "plus",
            "rate_limit_reached_type": reached})
    }
}
