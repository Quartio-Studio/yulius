//! Antigravity transcripts: one step per line, for `--transcript-kind antigravity`.

use super::*;

impl Transcript {
    /// An Antigravity transcript at `path` (SPEC-505); a resumed conversation's steps go on from
    /// the ones it has.
    pub(super) fn open_antigravity(path: PathBuf, session_id: &str) -> io::Result<Self> {
        let mut transcript = Self::open(path, session_id)?;
        transcript.kind = TranscriptKind::Antigravity;
        transcript.steps =
            std::fs::read_to_string(&transcript.path).map_or(0, |text| text.lines().count() as u64);
        Ok(transcript)
    }

    /// One Antigravity step: its index, source, type and fields.
    pub(super) fn agy_step(&mut self, source: &str, kind: &str, fields: Value) -> io::Result<()> {
        let mut step = json!({"step_index": self.steps, "source": source, "type": kind,
            "status": "DONE", "created_at": rfc3339(now_ms())});
        if let (Some(step), Some(fields)) = (step.as_object_mut(), fields.as_object()) {
            step.extend(fields.clone());
        }
        self.steps += 1;
        self.append(&[step])
    }

    /// The step of a typed prompt, written once per turn.
    pub(super) fn agy_prompt(&mut self, prompt: &str) -> io::Result<()> {
        if self.prompt_written {
            return Ok(());
        }
        self.prompt_written = true;
        self.agy_step(
            "USER_EXPLICIT",
            "USER_INPUT",
            json!({"content": format!("<USER_REQUEST>\n{prompt}\n</USER_REQUEST>")}),
        )
    }

    /// The model's answer that ends an Antigravity turn, with its tokens.
    pub(super) fn agy_answer(&mut self, prompt: &str, answer: &str) -> io::Result<()> {
        self.agy_prompt(prompt)?;
        self.prompt_written = false;
        self.agy_step(
            "MODEL",
            "PLANNER_RESPONSE",
            json!({"model": "gemini-4-carbon-high", "input_tokens": 10 + prompt.len() as u64,
                "cache_read_tokens": 0, "output_tokens": 4 + answer.len() as u64,
                "content": answer}),
        )
    }
}
