//! What starts an agent run, shared by the harness planner and the application: how its session
//! starts, and the files written before it.

use std::fmt;
use std::path::PathBuf;

/// How the session starts: a new one or a native resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionMode {
    /// A new session.
    New {
        /// Session id to assign (Claude Code `--session-id`).
        session_id: Option<String>,
        /// Initial prompt.
        prompt: Option<String>,
    },
    /// Native resume of an existing session.
    Resume {
        /// Provider session id to resume.
        session_id: String,
        /// Continuation prompt.
        prompt: Option<String>,
        /// Continue the turn the transcript left unfinished (SPEC-034): Claude Code resubmits an
        /// unanswered prompt or goes on after a tool result by itself, and the prompt is not sent;
        /// Codex and Antigravity are sent "Continue from where you left off." (the harness's
        /// `RESUME_INTERRUPTED_TURN_ENV` and `CONTINUE_PROMPT`). The caller steps the transcript
        /// back over a usage limit first (`yulius_harness::step_back`).
        continue_interrupted: bool,
        /// Continue a copy of the session under a new id instead (SPEC-628 FRK-006): Claude Code
        /// `--fork-session`, Codex `fork`; the Antigravity CLI cannot. A forked task's first
        /// launch; the original session is never written.
        fork: Option<SessionFork>,
    },
}

/// A forked resume (SPEC-628): the session continues as a copy, and the original is untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFork {
    /// The new session's id where the CLI lets Yulius name it (Claude Code `--session-id`);
    /// `None` lets the CLI name it (Codex), learnt from its hook or rollout.
    pub session_id: Option<String>,
}

/// A file the run needs (configuration, hooks, credentials), written before it starts.
#[derive(Clone, PartialEq, Eq)]
pub struct PlannedFile {
    /// Absolute path.
    pub path: PathBuf,
    /// Contents (may be secret; never printed by `Debug`).
    pub contents: Vec<u8>,
    /// Unix permission bits (`0o600` for secrets).
    pub mode: u32,
}

impl fmt::Debug for PlannedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlannedFile")
            .field("path", &self.path)
            .field("bytes", &self.contents.len())
            .field("mode", &format_args!("{:o}", self.mode))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_planned_file_never_prints_its_contents() {
        let file = PlannedFile {
            path: PathBuf::from("/run/auth.json"),
            contents: b"synthetic-secret".to_vec(),
            mode: 0o600,
        };
        let debug = format!("{file:?}");
        assert!(!debug.contains("synthetic-secret"), "{debug}");
        assert!(
            debug.contains("bytes: 16") && debug.contains("mode: 600"),
            "{debug}"
        );
    }
}
