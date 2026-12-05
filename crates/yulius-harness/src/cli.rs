//! One adapter per agent CLI, chosen once from its [`Harness`]: what differs between Claude
//! Code, Codex and Antigravity when Yulius builds a launch credential, reads a transcript line,
//! recounts a run, signs an account in or keeps a credential a run refreshed.

use std::io;
use std::path::Path;

use yulius_domain::harness::Harness;
use yulius_domain::time::Timestamp;

use crate::launch::Credential;
use crate::observe::{Observed, UsageAccumulator};
use crate::secret::Secret;
use crate::{antigravity, claude, codex, login, paths, recount};

/// What Yulius does differently for one agent CLI.
pub trait CliAdapter: Sync {
    /// The launch credential of an account whose stored credential is `text`.
    fn credential(&self, text: &str) -> Credential;
    /// What a line of a run's transcript says, with the CLI version it names, if any.
    fn observe(&self, line: &str) -> (Vec<Observed>, Option<String>);
    /// The model a line of the run's own thread asked for.
    fn requested_model(&self, line: &str) -> Option<String>;
    /// The usage of session `session_id` of the sandbox whose home is `sandbox_home`, between
    /// `since` and `until`; `None` when its transcript is gone.
    ///
    /// # Errors
    /// I/O errors reading the transcript (the count would be partial).
    fn recount(
        &self,
        sandbox_home: &Path,
        worktree: &Path,
        session_id: &str,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> io::Result<Option<UsageAccumulator>>;
    /// The command that signs an account in.
    fn login_argv(&self) -> Vec<String>;
    /// The credential of an account made of an API key, `None` for text that cannot be one.
    fn api_key_credential(&self, key: &str) -> Option<Vec<u8>>;
    /// The credential to store after a run left `fresh` in place of `held`; `None` keeps `held`.
    fn refreshed_credential(&self, fresh: &[u8], held: &[u8], now: Timestamp) -> Option<Vec<u8>>;
    /// Whether its subagents write rollouts of their own beside the run's.
    fn has_child_rollouts(&self) -> bool;
}

/// The adapter of `harness`'s CLI.
#[must_use]
pub fn adapter(harness: Harness) -> &'static dyn CliAdapter {
    match harness {
        Harness::ClaudeCode => &ClaudeCli,
        Harness::Codex => &CodexCli,
        Harness::Antigravity => &AntigravityCli,
    }
}

struct ClaudeCli;

impl CliAdapter for ClaudeCli {
    fn credential(&self, text: &str) -> Credential {
        Credential::ClaudeOauthToken(Secret::new(text.to_owned()))
    }

    fn observe(&self, line: &str) -> (Vec<Observed>, Option<String>) {
        claude::observe_versioned(line)
    }

    fn requested_model(&self, line: &str) -> Option<String> {
        claude::requested_model(line)
    }

    fn recount(
        &self,
        sandbox_home: &Path,
        worktree: &Path,
        session_id: &str,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> io::Result<Option<UsageAccumulator>> {
        let path =
            paths::claude_transcript_path(&sandbox_home.join(".claude"), worktree, session_id);
        recount::count_run(&path, since, until)
    }

    fn login_argv(&self) -> Vec<String> {
        login::claude_setup_token_argv()
    }

    fn api_key_credential(&self, _key: &str) -> Option<Vec<u8>> {
        None
    }

    fn refreshed_credential(
        &self,
        _fresh: &[u8],
        _held: &[u8],
        _now: Timestamp,
    ) -> Option<Vec<u8>> {
        None
    }

    fn has_child_rollouts(&self) -> bool {
        false
    }
}

struct CodexCli;

impl CliAdapter for CodexCli {
    fn credential(&self, text: &str) -> Credential {
        Credential::CodexAuthJson(Secret::bytes(text.as_bytes().to_vec()))
    }

    // A rollout's `session_meta` names its Codex CLI, which is not a Claude Code version.
    fn observe(&self, line: &str) -> (Vec<Observed>, Option<String>) {
        (codex::observe_line(line), None)
    }

    fn requested_model(&self, _line: &str) -> Option<String> {
        None
    }

    fn recount(
        &self,
        sandbox_home: &Path,
        _worktree: &Path,
        session_id: &str,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> io::Result<Option<UsageAccumulator>> {
        let sessions = paths::codex_sessions_of(sandbox_home);
        match paths::find_codex_rollout(&sessions, session_id)? {
            Some(path) => recount::count_codex_run(&path, since, until),
            None => Ok(None),
        }
    }

    fn login_argv(&self) -> Vec<String> {
        login::codex_device_login_argv()
    }

    fn api_key_credential(&self, key: &str) -> Option<Vec<u8>> {
        login::valid_openai_api_key(key).then(|| login::codex_api_key_auth(key))
    }

    fn refreshed_credential(&self, fresh: &[u8], held: &[u8], now: Timestamp) -> Option<Vec<u8>> {
        login::codex_auth_replaces(fresh, held, now).then(|| fresh.to_vec())
    }

    fn has_child_rollouts(&self) -> bool {
        true
    }
}

struct AntigravityCli;

impl CliAdapter for AntigravityCli {
    fn credential(&self, text: &str) -> Credential {
        Credential::Antigravity(Secret::bytes(text.as_bytes().to_vec()))
    }

    fn observe(&self, line: &str) -> (Vec<Observed>, Option<String>) {
        (antigravity::observe_line(line), None)
    }

    fn requested_model(&self, _line: &str) -> Option<String> {
        None
    }

    fn recount(
        &self,
        sandbox_home: &Path,
        _worktree: &Path,
        session_id: &str,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
    ) -> io::Result<Option<UsageAccumulator>> {
        let path = paths::antigravity_transcript_path(
            &paths::antigravity_brain_of(sandbox_home),
            session_id,
        );
        recount::count_antigravity_run(&path, since, until)
    }

    fn login_argv(&self) -> Vec<String> {
        login::antigravity_sign_in_argv()
    }

    fn api_key_credential(&self, key: &str) -> Option<Vec<u8>> {
        login::antigravity_api_key_credential(key)
    }

    fn refreshed_credential(&self, fresh: &[u8], held: &[u8], _now: Timestamp) -> Option<Vec<u8>> {
        login::antigravity_refreshed_credential(fresh, held)
    }

    fn has_child_rollouts(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_harness_gets_its_own_cli() {
        let claude = adapter(Harness::ClaudeCode);
        let codex = adapter(Harness::Codex);
        let agy = adapter(Harness::Antigravity);
        assert_eq!(claude.login_argv(), login::claude_setup_token_argv());
        assert_eq!(codex.login_argv(), login::codex_device_login_argv());
        assert_eq!(agy.login_argv(), login::antigravity_sign_in_argv());
        assert_eq!(
            claude.credential("t"),
            Credential::ClaudeOauthToken(Secret::new("t".to_owned()))
        );
        assert_eq!(
            codex.credential("{}"),
            Credential::CodexAuthJson(Secret::bytes(b"{}".to_vec()))
        );
        assert_eq!(
            agy.credential("{}"),
            Credential::Antigravity(Secret::bytes(b"{}".to_vec()))
        );
        assert!(codex.has_child_rollouts());
        assert!(!claude.has_child_rollouts() && !agy.has_child_rollouts());
        let key = "sk-proj-0123456789abcdefghijklmnopqrstuvwxyz";
        let auth = login::codex_api_key_auth(key);
        assert_eq!(codex.api_key_credential(key), Some(auth));
        assert_eq!(codex.api_key_credential("not a key"), None);
        assert_eq!(claude.api_key_credential(key), None);
        assert_eq!(claude.refreshed_credential(b"a", b"b", Timestamp(0)), None);
        let request = r#"{"type":"api-request","params":{"model":"claude-opus-5-5"}}"#;
        assert_eq!(
            claude.requested_model(request),
            Some("claude-opus-5-5".to_owned())
        );
        assert_eq!(codex.requested_model(request), None);
        assert_eq!(agy.requested_model(request), None);
    }
}
