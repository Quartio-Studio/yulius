//! Launch plans for Claude Code, Codex and Antigravity sessions (SPEC-002 §7.2, ADR-05, ADR-07;
//! SPEC-503; SPEC-505).
//!
//! [`plan_launch`] is pure: it turns a [`LaunchRequest`] into the argv, environment and config
//! files of one run. The caller (supervisor) writes [`LaunchPlan::files`], adds the common
//! environment (`HOME`, `TERM`, `YULIUS_TASK_TOKEN`, git identity, ports, MCP server secrets)
//! and spawns `argv` without a shell in `cwd`.
//!
//! Secrets appear only in [`LaunchPlan::secret_env`] and in files with mode `0600`; never in
//! argv. `Debug` output of plans redacts both.

use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use yulius_domain::asari;
use yulius_domain::harness::Harness;
pub use yulius_domain::launch::{PlannedFile, SessionFork, SessionMode};

use crate::json::{toml_string, toml_string_array};
use crate::paths::valid_session_id;
use crate::secret::Secret;

/// Claude Code executable name (resolved through `PATH` by the spawner).
pub const CLAUDE_PROGRAM: &str = "claude";
/// Codex CLI executable name (resolved through `PATH` by the spawner).
pub const CODEX_PROGRAM: &str = "codex";
/// Codex's turn boundaries and the review subagent lifecycle (SPEC-503, SPEC-605).
pub const CODEX_HOOK_EVENTS: [&str; 6] = [
    "SessionStart",
    "UserPromptSubmit",
    "Stop",
    "SessionEnd",
    "SubagentStart",
    "SubagentStop",
];
/// The prompt a Codex or Antigravity session resumed after a usage limit gets: neither CLI has a
/// way to continue the cut turn by itself.
pub const CONTINUE_PROMPT: &str = "Continue from where you left off.";
/// Antigravity CLI executable name (resolved through `PATH` by the spawner; SPEC-505).
pub const ANTIGRAVITY_PROGRAM: &str = "agy";
/// Hook events registered for Antigravity (SPEC-505 AGY-006): its session start, the model call
/// that opens a turn (its `UserPromptSubmit`) and the end of a turn; `PreToolUse` apart.
pub const ANTIGRAVITY_HOOK_EVENTS: [&str; 3] = ["SessionStart", "PreInvocation", "Stop"];
/// Antigravity's turn boundaries, which Yulius may hold like [`HELD_HOOK_EVENTS`].
pub const ANTIGRAVITY_HELD_HOOK_EVENTS: [&str; 2] = ["PreInvocation", "Stop"];
/// The variable and value that keep the Antigravity CLI from updating itself (1.5.10 reads
/// `true` only).
pub const ANTIGRAVITY_NO_UPDATE_ENV: (&str, &str) =
    yulius_domain::agent_cli::antigravity::NO_UPDATE_ENV;
/// The variable an API-key run of the Antigravity CLI reads its Gemini API key from.
pub const GEMINI_API_KEY_ENV: &str = "GEMINI_API_KEY";
/// The Antigravity CLI's folder below its home.
pub const ANTIGRAVITY_DIR: &str = ".gemini";
/// Where the Antigravity CLI keeps a Google sign-in when no keyring is reachable, below its home
/// (1.5.10, seen with `strace`): `yulius_domain::agent_cli::antigravity`'s `TOKEN_DIRS` and
/// `TOKEN_NAME` (a test keeps them equal).
pub const ANTIGRAVITY_TOKEN_FILE: &str = ".gemini/antigravity-cli/antigravity-oauth-token";
pub use yulius_domain::harness::{DEFAULT_ANTIGRAVITY_EFFORT, DEFAULT_ANTIGRAVITY_MODEL};
/// The default Codex model and the fallback effort for other models.
pub use yulius_domain::harness::{DEFAULT_CODEX_EFFORT, DEFAULT_CODEX_MODEL};
/// Codex caps the timeout of its `SessionEnd` hook at 3 s (0.167).
pub const CODEX_SESSION_END_TIMEOUT_SECONDS: u64 = 3;
/// Environment variable holding the per-attempt Yulius bearer token (set by the supervisor).
pub const TASK_TOKEN_ENV: &str = yulius_domain::agent_endpoint::TOKEN_ENV;
/// Environment variable holding the internal Yulius listener URL.
pub const YULIUS_URL_ENV: &str = yulius_domain::agent_endpoint::URL_ENV;
/// Environment variable holding the task's worktree: `yulius remove` removes the task's own files
/// there (SPEC-192 RMV-001).
pub const TASK_WORKTREE_ENV: &str = "YULIUS_TASK_WORKTREE";
/// A run's temporary directory: unset, `$TMPDIR/x` is `/x`, which Claude Code's removal check
/// refuses to remove without a person (SPEC-192). In a contained run `/tmp` is the run's own.
pub const TMPDIR_ENV: (&str, &str) = ("TMPDIR", "/tmp");
/// Turns off Claude Code's background self-update: the operator installs and updates the CLI
/// on the host, and a contained session cannot write there, so the update could only fail
/// (#45). Manual `claude update` is unaffected.
pub const DISABLE_AUTOUPDATER_ENV: (&str, &str) = ("DISABLE_AUTOUPDATER", "1");
/// Keeps Claude Code on its full-screen renderer in task runs and the Cockpit, which Yulius's
/// terminal needs: the wheel reaches it as mouse reports, and a late viewer gets the screen, never
/// a scrollback (SPEC-280). Tasks of a project share one config dir and are each pid 2 in their
/// own PID namespace, so Claude Code's boot canary took a sibling's start for its own failed one
/// and turned full screen off for the project after two (#898, ADR-0218).
pub const FULL_SCREEN_ENV: (&str, &str) = ("CLAUDE_CODE_NO_FLICKER", "1");
/// Claude Code's Bash timeouts for agents: 10 minutes by default, 30 at most.
pub const BASH_TIMEOUT_ENV: [(&str, &str); 2] = [
    ("BASH_DEFAULT_TIMEOUT_MS", "600000"),
    ("BASH_MAX_TIMEOUT_MS", "1800000"),
];
/// Claude Code's goal check-ins, in minutes: at a Stop with background work running it pauses
/// its goal judge and types a check-in after this long, then twice as long, up to three times
/// (30 by default; 0 would also end its retry of a goal turn an API error cut, ADR-0225). A
/// week is its maximum: the task's event is typed by Yulius instead (SPEC-706 AWK-005).
pub const GOAL_CHECKIN_ENV: (&str, &str) = ("CLAUDE_CODE_GOAL_CHECKIN_MINUTES", "10080");
/// The model and effort of a task that names none (Opus 5.5 at high effort).
pub use yulius_domain::harness::{DEFAULT_CLAUDE_EFFORT, DEFAULT_CLAUDE_MODEL};
/// Name of the always-attached Yulius MCP server.
pub const YULIUS_MCP_NAME: &str = "yulius";
/// Hook events registered for Claude Code. `SessionEnd` tells Yulius at once why a session ends
/// (`/exit`, Ctrl+C twice, `/clear`, a signal), before the process is gone. `SubagentStart` and
/// `SubagentStop` tell it which subagent a review round runs as and its report (SPEC-493).
pub const CLAUDE_HOOK_EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    "Stop",
    "Notification",
    "SessionEnd",
    "SubagentStart",
    "SubagentStop",
];
/// The pseudo-event of Claude Code's `statusLine` command (`yulius hook claude StatusLine`): it
/// prints the task's status line and forwards the plan usage Claude Code read from its own API
/// responses, the only usage a `claude setup-token` sign-in can see (SPEC-002 ADR-17).
pub const CLAUDE_STATUS_LINE_EVENT: &str = "StatusLine";
/// Claude settings file name inside the run directory.
pub const CLAUDE_SETTINGS_FILE: &str = "claude-settings.json";
/// Claude MCP config file name inside the run directory.
pub const CLAUDE_MCP_FILE: &str = "mcp.json";
/// Mode of every planned file (owner read/write only).
pub const PRIVATE_FILE_MODE: u32 = 0o600;
/// Hook timeout in seconds; the hook client itself gives up after 5 s (fail-open).
pub const HOOK_TIMEOUT_SECONDS: u64 = 15;
/// Timeout of the tool hooks (large tool results take a moment to scan).
pub const TOOL_HOOK_TIMEOUT_SECONDS: u64 = 60;
/// Claude Code's and Codex's hook events Yulius may hold while no subscription has capacity
/// (SPEC-002 ADR-17): the turn boundaries.
pub const HELD_HOOK_EVENTS: [&str; 2] = ["Stop", "UserPromptSubmit"];
/// The timeout of the held events: an hour longer than the hook client's own hold bound
/// ([`crate::hook_client::HOLD_MAX`], 8 days), so the client always gives up first and fails
/// open, and far below the 24.8 days at which a Node.js timer would overflow and fire at once.
pub const HELD_HOOK_TIMEOUT_SECONDS: u64 = 8 * 24 * 3600 + 3600;

/// Claude Code 2.1.292 continues an interrupted turn on `--resume` when this is set: an
/// unanswered prompt at the end of the transcript is submitted again, and a turn cut after a tool
/// result or a task notification goes on with a hidden "Continue from where you left off."
/// (undocumented; verified against the CLI with a local fake API, SPEC-034).
pub const RESUME_INTERRUPTED_TURN_ENV: (&str, &str) = ("CLAUDE_CODE_RESUME_INTERRUPTED_TURN", "1");

/// Transport of an attached MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpTransport {
    /// A local process speaking MCP on stdio.
    Stdio {
        /// Executable.
        command: String,
        /// Arguments.
        args: Vec<String>,
        /// The server's environment: each variable it reads with the run environment variable
        /// holding its value (supplied by the supervisor in the child environment). The two
        /// differ so that a server's variable never clashes with the agent's own environment,
        /// such as an agent secret's placeholder of the same name (SPEC-095).
        env_vars: Vec<(String, String)>,
    },
    /// A Streamable HTTP server.
    Http {
        /// Endpoint URL.
        url: String,
        /// Environment variable holding a bearer token, if the server needs one.
        bearer_env: Option<String>,
    },
}

/// An MCP server attached to every session (SPEC-001 MCP-001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerSpec {
    /// Server name: 1–64 ASCII letters, digits, `-` or `_`; `yulius` is reserved.
    pub name: String,
    /// Transport.
    pub transport: McpTransport,
}

/// The provider credential of the account the run uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credential {
    /// Claude long-lived OAuth token from `claude setup-token`.
    ClaudeOauthToken(Secret<String>),
    /// Contents of a Codex `auth.json` (SPEC-503 CDX-005).
    CodexAuthJson(Secret<Vec<u8>>),
    /// An Antigravity credential, as [`crate::login::antigravity_api_key_credential`] or
    /// [`crate::login::antigravity_sign_in_credential`] made it (SPEC-505 AGY-008).
    Antigravity(Secret<Vec<u8>>),
    /// The project's Asari AI key for a Claude Code run of an Asari model (SPEC-704 ASR-002). It
    /// holds no value: the run names the vault secret's placeholder, which the egress proxy
    /// replaces in requests to Asari's host only.
    AsariKey,
}

/// Everything needed to plan one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest {
    /// Harness to run.
    pub harness: Harness,
    /// New session or resume.
    pub mode: SessionMode,
    /// Task worktree (working directory of the run).
    pub worktree: PathBuf,
    /// Sandbox home; Claude's config dir is `<sandbox_home>/.claude`.
    pub sandbox_home: PathBuf,
    /// Run directory for generated config files.
    pub run_dir: PathBuf,
    /// Codex home of the (sandbox, account) pair; required for Codex (SPEC-503 CDX-003).
    pub codex_home: Option<PathBuf>,
    /// The Codex CLI Yulius provides, an absolute path (SPEC-503 CLI-002); `None`: [`CODEX_PROGRAM`]
    /// from `PATH`.
    pub codex_program: Option<PathBuf>,
    /// Antigravity home of the (sandbox, account) pair, the folder holding its `.gemini`;
    /// required for Antigravity (SPEC-505 AGY-003).
    pub antigravity_home: Option<PathBuf>,
    /// The Antigravity CLI Yulius provides, an absolute path (SPEC-505 AGY-007); `None`:
    /// [`ANTIGRAVITY_PROGRAM`] from `PATH`.
    pub antigravity_program: Option<PathBuf>,
    /// Model override.
    pub model: Option<String>,
    /// Reasoning effort override.
    pub effort: Option<String>,
    /// The run is inside an OS containment boundary; only then are approvals bypassed.
    pub contained: bool,
    /// Path of the `yulius` executable used by hooks.
    pub yulius_exe: PathBuf,
    /// Internal Yulius listener URL (`http://127.0.0.1:<port>`).
    pub yulius_url: String,
    /// Additional MCP servers.
    pub mcp_servers: Vec<McpServerSpec>,
    /// Provider credential.
    pub credential: Credential,
    /// Plugins of the sandbox home (`name@marketplace`) this run switches off whatever a settings
    /// file says: the ones that bring a language server (SPEC-485 LSP-003, ADR-0327).
    pub disabled_plugins: Vec<String>,
    /// Claude Code's auto-memory folder of the session, which Yulius keeps read-only (SPEC-652
    /// MEM-002, MEM-006): the run settings name it as `autoMemoryDirectory` and deny edits there,
    /// to `CLAUDE.md` and to `rules` in the configuration folder. `None`: neither.
    pub claude_memory_dir: Option<PathBuf>,
}

/// The argv, environment and files of one run.
#[derive(Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    /// Executable name followed by arguments; spawn without a shell.
    pub argv: Vec<String>,
    /// Working directory (the worktree).
    pub cwd: PathBuf,
    /// Non-secret environment variables specific to the harness.
    pub env: Vec<(String, String)>,
    /// Secret environment variables (never logged).
    pub secret_env: Vec<(String, String)>,
    /// Files to write before spawning.
    pub files: Vec<PlannedFile>,
    /// Session id the run will have, when known before spawning.
    pub session_id: Option<String>,
}

impl fmt::Debug for LaunchPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret_names: Vec<&str> = self.secret_env.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("LaunchPlan")
            .field("argv", &self.argv)
            .field("cwd", &self.cwd)
            .field("env", &self.env)
            .field("secret_env", &secret_names)
            .field("files", &self.files)
            .field("session_id", &self.session_id)
            .finish()
    }
}

/// A planned file only its owner reads and writes.
fn private_file(path: PathBuf, contents: Vec<u8>) -> PlannedFile {
    PlannedFile {
        path,
        contents,
        mode: PRIVATE_FILE_MODE,
    }
}

/// A request that cannot be planned. Messages name the field, never its value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaunchError {
    /// The credential kind does not belong to the harness.
    #[error("credential does not match harness {0}")]
    CredentialMismatch(Harness),
    /// Codex needs a `CODEX_HOME`.
    #[error("codex launch requires codex_home")]
    MissingCodexHome,
    /// Antigravity needs its home.
    #[error("antigravity launch requires antigravity_home")]
    MissingAntigravityHome,
    /// A path that must appear in argv or config is not valid UTF-8.
    #[error("path {0} is not valid UTF-8")]
    NonUtf8Path(&'static str),
    /// A field has a value that cannot be passed safely.
    #[error("invalid {0}")]
    Invalid(&'static str),
    /// Two MCP servers share a name, or a server uses the reserved name.
    #[error("duplicate or reserved MCP server name {0:?}")]
    DuplicateMcpServer(String),
    /// The harness's CLI cannot fork a session at launch (SPEC-628 FRK-003).
    #[error("{0} cannot fork a session at launch")]
    ForkUnsupported(Harness),
}

fn utf8<'a>(path: &'a Path, field: &'static str) -> Result<&'a str, LaunchError> {
    path.to_str().ok_or(LaunchError::NonUtf8Path(field))
}

fn check(ok: bool, field: &'static str) -> Result<(), LaunchError> {
    if ok {
        Ok(())
    } else {
        Err(LaunchError::Invalid(field))
    }
}

fn valid_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 128
        && !model.starts_with('-')
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:/@[]-".contains(&b))
}

fn valid_effort(effort: &str) -> bool {
    !effort.is_empty()
        && effort.len() <= 32
        && !effort.starts_with('-')
        && effort
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_env_name(name: &str) -> bool {
    name.len() <= 128 && shell_identifier(name)
}

pub(crate) fn shell_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn valid_server_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_url(url: &str) -> bool {
    (url.starts_with("http://") || url.starts_with("https://"))
        && url.len() <= 2048
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"' || c == '\'')
}

/// POSIX shell single-quoting (hook commands are run by the CLI through a shell).
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn validate(request: &LaunchRequest) -> Result<(), LaunchError> {
    let (session_id, prompt) = match &request.mode {
        SessionMode::New { session_id, prompt } => (session_id.as_deref(), prompt.as_deref()),
        SessionMode::Resume {
            session_id,
            prompt,
            fork,
            ..
        } => {
            if let Some(id) = fork.as_ref().and_then(|f| f.session_id.as_deref()) {
                check(valid_session_id(id), "session_id")?;
            }
            (Some(session_id.as_str()), prompt.as_deref())
        }
    };
    if let Some(id) = session_id {
        check(valid_session_id(id), "session_id")?;
    }
    if let Some(prompt) = prompt {
        check(!prompt.contains('\0'), "prompt")?;
    }
    if let Some(model) = &request.model {
        check(valid_model(model), "model")?;
    }
    if let Some(effort) = &request.effort {
        check(valid_effort(effort), "effort")?;
    }
    check(valid_url(&request.yulius_url), "yulius_url")?;
    validate_mcp_servers(&request.mcp_servers)
}

/// Checks MCP server definitions: valid names, unique and never `yulius`, and a command, URL and
/// variable names that can be passed safely.
fn validate_mcp_servers(servers: &[McpServerSpec]) -> Result<(), LaunchError> {
    let mut names = vec![YULIUS_MCP_NAME];
    for server in servers {
        check(valid_server_name(&server.name), "mcp server name")?;
        if names.contains(&server.name.as_str()) {
            return Err(LaunchError::DuplicateMcpServer(server.name.clone()));
        }
        names.push(&server.name);
        match &server.transport {
            McpTransport::Stdio {
                command, env_vars, ..
            } => {
                check(!command.is_empty(), "mcp server command")?;
                check(
                    env_vars
                        .iter()
                        .all(|(name, var)| valid_env_name(name) && valid_env_name(var)),
                    "mcp env name",
                )?;
            }
            McpTransport::Http { url, bearer_env } => {
                check(valid_url(url), "mcp server url")?;
                check(
                    bearer_env.as_deref().is_none_or(valid_env_name),
                    "mcp bearer env name",
                )?;
            }
        }
    }
    Ok(())
}

/// Builds the launch plan of one run.
///
/// # Errors
/// [`LaunchError`] when a path is not UTF-8, or a session id, model, effort, prompt, URL or MCP
/// server definition cannot be passed safely.
pub fn plan_launch(request: &LaunchRequest) -> Result<LaunchPlan, LaunchError> {
    validate(request)?;
    match request.harness {
        Harness::ClaudeCode => plan_claude(request),
        Harness::Codex => plan_codex(request),
        Harness::Antigravity => plan_antigravity(request),
    }
}

fn base_url(request: &LaunchRequest) -> &str {
    request.yulius_url.trim_end_matches('/')
}

/// An environment variable from a `(name, value)` constant.
fn var((name, value): (&str, &str)) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

/// The CLI Yulius provides, an absolute path, or `default` from `PATH`.
fn program(path: Option<&Path>, default: &str, field: &'static str) -> Result<String, LaunchError> {
    match path {
        Some(path) => {
            check(path.is_absolute(), field)?;
            Ok(utf8(path, field)?.to_owned())
        }
        None => Ok(default.to_owned()),
    }
}

/// `yulius hook <cli> <event>`, the hook client every CLI runs through a shell.
fn hook_line(exe: &Path, cli: &str, event: &str) -> Result<String, LaunchError> {
    let exe = utf8(exe, "yulius_exe")?;
    Ok(format!("{} hook {cli} {event}", shell_quote(exe)))
}

/// One hook command as the CLIs' hook files take it.
fn hook(command: String, timeout: u64) -> Value {
    json!({ "type": "command", "command": command, "timeout": timeout })
}

/// A group of one hook in the CLIs' hook files, for the tools `matcher` names
/// (`None`: a lifecycle event, which has no matcher).
fn hook_group(matcher: Option<&str>, command: String, timeout: u64) -> Value {
    match matcher {
        Some(matcher) => json!({ "matcher": matcher, "hooks": [hook(command, timeout)] }),
        None => json!({ "hooks": [hook(command, timeout)] }),
    }
}

/// The hooks of a CLI's lifecycle `events`, each timed out after `timeout(event)` seconds: in a
/// group (Claude Code, Codex) or bare (Antigravity).
fn hook_table(
    exe: &Path,
    cli: &str,
    events: &[&str],
    timeout: impl Fn(&str) -> u64,
    grouped: bool,
) -> Result<Map<String, Value>, LaunchError> {
    let mut hooks = Map::new();
    for &event in events {
        let command = hook_line(exe, cli, event)?;
        let entry = if grouped {
            hook_group(None, command, timeout(event))
        } else {
            hook(command, timeout(event))
        };
        hooks.insert(event.to_owned(), json!([entry]));
    }
    Ok(hooks)
}

/// A lifecycle event's timeout: one of the `held` turn boundaries waits as long as Yulius may
/// hold it.
fn held_timeout(held: &[&str], event: &str) -> u64 {
    if held.contains(&event) {
        HELD_HOOK_TIMEOUT_SECONDS
    } else {
        HOOK_TIMEOUT_SECONDS
    }
}

/// The `PostToolUse` redaction hook of agent secrets (SPEC-002 ADR-20): every tool result passes
/// `yulius hook claude PostToolUse`, which replaces one holding a value with its redacted copy.
fn redaction_hook(exe: &Path) -> Result<Value, LaunchError> {
    let command = hook_line(exe, "claude", "PostToolUse")?;
    Ok(json!([hook_group(
        Some("*"),
        command,
        TOOL_HOOK_TIMEOUT_SECONDS
    )]))
}

/// Yulius's own tools go through `yulius mcp`, a stdio bridge to `${YULIUS_URL}/mcp` that lives
/// as long as the session: Claude Code gives up on an HTTP server after a minute of failed
/// reconnects, so a Yulius restart would cut the session off until `/mcp` (SPEC-358 MSB-001,
/// ADR-0244). It reads Yulius's URL and the run's token from the run environment, under their
/// own names.
fn yulius_mcp(exe: &Path) -> Result<McpServerSpec, LaunchError> {
    Ok(McpServerSpec {
        name: YULIUS_MCP_NAME.to_owned(),
        transport: McpTransport::Stdio {
            command: utf8(exe, "yulius_exe")?.to_owned(),
            args: vec!["mcp".to_owned()],
            env_vars: [YULIUS_URL_ENV, TASK_TOKEN_ENV]
                .map(|name| (name.to_owned(), name.to_owned()))
                .into(),
        },
    })
}

/// A stdio server the CLI starts as it is, with no shell to rename its variables: one without
/// variables, or Yulius's own bridge, whose variables keep their names (a sandbox server cannot be
/// named `yulius`).
fn started_as_is(server: &McpServerSpec, env_vars: &[(String, String)]) -> bool {
    env_vars.is_empty() || server.name == YULIUS_MCP_NAME
}

/// The `mcpServers` of a JSON MCP configuration: each server `entry` can express, by name.
fn mcp_servers<'a>(
    servers: impl IntoIterator<Item = &'a McpServerSpec>,
    entry: impl Fn(&McpServerSpec) -> Option<Value>,
) -> Map<String, Value> {
    servers
        .into_iter()
        .filter_map(|server| Some((server.name.clone(), entry(server)?)))
        .collect()
}

/// Adds the words that resume or fork the session of a Codex or Antigravity launch to `argv`
/// (`resume` or `fork_word`, then the session id; `fork_word` `None`: the CLI cannot fork at
/// launch), and gives the session id the run will have and the prompt to send. Neither CLI
/// continues a cut turn by itself, so it is sent [`CONTINUE_PROMPT`].
fn session_args(
    request: &LaunchRequest,
    argv: &mut Vec<String>,
    resume: &str,
    fork_word: Option<&str>,
) -> Result<(Option<String>, Option<String>), LaunchError> {
    let (session_id, prompt, continue_interrupted, forked) = match &request.mode {
        SessionMode::New { prompt, .. } => return Ok((None, prompt.clone())),
        SessionMode::Resume {
            session_id,
            prompt,
            continue_interrupted,
            fork,
        } => (session_id, prompt, *continue_interrupted, fork.is_some()),
    };
    if forked {
        let word = fork_word.ok_or(LaunchError::ForkUnsupported(request.harness))?;
        argv.extend([word.to_owned(), session_id.clone()]);
        return Ok((None, prompt.clone()));
    }
    argv.extend([resume.to_owned(), session_id.clone()]);
    let prompt = continue_interrupted
        .then(|| CONTINUE_PROMPT.to_owned())
        .or_else(|| prompt.clone());
    Ok((Some(session_id.clone()), prompt))
}

/// A server's entry in Claude Code's MCP configuration: secret values only as `${VAR}`
/// references to the environment.
fn mcp_entry(server: &McpServerSpec) -> Value {
    match &server.transport {
        McpTransport::Stdio {
            command,
            args,
            env_vars,
        } => {
            let env: Map<String, Value> = env_vars
                .iter()
                .map(|(name, var)| (name.clone(), Value::String(format!("${{{var}}}"))))
                .collect();
            json!({ "type": "stdio", "command": command, "args": args, "env": env })
        }
        McpTransport::Http { url, bearer_env } => {
            let mut entry = json!({ "type": "http", "url": url });
            if let (Some(name), Some(object)) = (bearer_env, entry.as_object_mut()) {
                object.insert(
                    "headers".into(),
                    json!({ "Authorization": format!("Bearer ${{{name}}}") }),
                );
            }
            entry
        }
    }
}

/// Appends the prompt as the final argv element, preceded by `--` when it starts with `-` so
/// the CLI cannot read it as an option.
fn push_prompt(argv: &mut Vec<String>, prompt: Option<&str>) {
    if let Some(prompt) = prompt.filter(|p| !p.is_empty()) {
        if prompt.starts_with('-') {
            argv.push("--".into());
        }
        argv.push(prompt.to_owned());
    }
}

/// Claude Code's settings key of the plugins that are on (`true`) or off (`false`).
const ENABLED_PLUGINS: &str = "enabledPlugins";

/// `enabledPlugins` with `false` for each of `plugins`, `None` for none. In a run's own settings
/// (`--settings`) it outranks the home's `settings.json`, a repository's `.claude/settings.json`
/// and a worktree's `.claude/settings.local.json`, where a `/plugin` in any terminal or the Enter
/// that answers Claude Code's install dialog switches a plugin on for every session: with `true`
/// in the home's file and `false` here no language server of the plugin is loaded (measured on
/// 2.1.323, SPEC-485 LSP-003, ADR-0327).
fn plugins_off(plugins: &[String]) -> Option<Value> {
    (!plugins.is_empty()).then(|| {
        Value::Object(
            plugins
                .iter()
                .map(|plugin| (plugin.clone(), Value::Bool(false)))
                .collect(),
        )
    })
}

/// The independent code review's agents (`--agents`, SPEC-493 REV-001): each by its full model
/// id and at the reviewer's effort, with the reviewer's contract as its prompt. Claude Code
/// 2.1.325 runs a subagent of such a definition on its `model` and `effort`, whatever the
/// session runs, and a definition given at the launch outranks one of the same name in the
/// agent's home (measured with the real CLI, SPEC-493 Context).
///
/// An Asari run's reviewers run on its own Asari model, as Asari serves no Claude model
/// (SPEC-704 ASR-002).
fn reviewer_agents(asari: Option<&asari::Model>) -> Value {
    use yulius_domain::review::{REVIEWER_EFFORT, REVIEWER_MODELS, REVIEWER_PROMPT};
    let mut agents = Map::new();
    for (name, model) in REVIEWER_MODELS {
        let (model, model_name) = match asari {
            Some(asari) => (asari.id, asari.name.to_owned()),
            None => (model, yulius_domain::harness::claude_model_name(model)),
        };
        agents.insert(
            name.to_owned(),
            json!({
                "description": format!(
                    "Independent code review of a change (a diff range and its spec), read-only, \
                     on {model_name}. Yulius picks the round's model: start every review with \
                     yulius-reviewer."
                ),
                "prompt": REVIEWER_PROMPT,
                "model": model,
                "effort": REVIEWER_EFFORT,
            }),
        );
    }
    Value::Object(agents)
}

/// Run settings that keep a Claude Code session to the memory folder Yulius protects (SPEC-652
/// MEM-002, MEM-006): `autoMemoryDirectory` names it, so the session reads exactly the folder its
/// namespace binds read-only, and `permissions.deny` refuses Claude Code's own edits there and to
/// `CLAUDE.md` and `rules` in `config_dir` (an absolute path in a rule starts with `//`).
///
/// `claudeMdExcludes` names the instruction files of every folder above `project` (the session's
/// folder): Claude Code reads `CLAUDE.md`, `CLAUDE.local.md` and `.claude/` there up to `/`, and an
/// agent could write one above its worktree, in the sandbox folder it owns, that every later
/// session would load (review round 1, measured on 2.1.332). The project's own files still load.
fn memory_settings(
    settings: &mut Map<String, Value>,
    memory_dir: &Path,
    config_dir: &Path,
    project: &Path,
) -> Result<(), LaunchError> {
    let memory = utf8(memory_dir, "claude_memory_dir")?;
    let config = utf8(config_dir, "config_dir")?;
    check(
        memory_dir.is_absolute() && config_dir.is_absolute(),
        "claude_memory_dir",
    )?;
    settings.insert("autoMemoryDirectory".into(), json!(memory));
    settings.insert(
        "permissions".into(),
        json!({ "deny": [
            format!("Edit(/{memory}/**)"),
            format!("Edit(/{config}/CLAUDE.md)"),
            format!("Edit(/{config}/rules/**)"),
        ] }),
    );
    let mut excludes = Vec::new();
    for folder in project.ancestors().skip(1) {
        // The session's own configuration folder (the Global Superagent's is beside its working
        // folder) is not a folder above it: its `CLAUDE.md` and `rules` load (review round 2).
        let own = folder.join(".claude") == config_dir;
        let folder = glob_escaped(utf8(folder, "worktree")?.trim_end_matches('/'));
        for name in [
            "CLAUDE.md",
            "CLAUDE.local.md",
            ".claude/CLAUDE.md",
            ".claude/rules/**",
        ] {
            if !(own && name.starts_with(".claude/")) {
                excludes.push(Value::String(format!("{folder}/{name}")));
            }
        }
    }
    settings.insert("claudeMdExcludes".into(), Value::Array(excludes));
    // Claude Code takes the memory folder from this variable before `autoMemoryDirectory`, also
    // from the user's `settings.json` `env`, which the agent can write: the run's own settings
    // name the guarded folder there, and they outrank the user's (review round 2).
    let env = settings
        .entry("env")
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(env) = env {
        env.insert(MEMORY_PATH_OVERRIDE_ENV.into(), json!(memory));
        // Claude Code's memory instructions say it from the start (MEM-006).
        env.insert(
            MEMORY_GUIDELINES_ENV.into(),
            json!(yulius_contracts::hooks::MEMORY_READ_ONLY_SENTENCE),
        );
    }
    Ok(())
}

/// Claude Code's variable whose text it adds to its memory instructions (2.1.332).
pub const MEMORY_GUIDELINES_ENV: &str = "CLAUDE_COWORK_MEMORY_EXTRA_GUIDELINES";

/// Adds `yulius hook claude MemoryGuard` before the edit tools and after `Bash` to the hooks of
/// a Claude Code session whose memory is read-only (SPEC-652 MEM-006): a refused write is said
/// why in one sentence.
fn memory_guard_hooks(hooks: &mut Map<String, Value>, exe: &Path) -> Result<(), LaunchError> {
    let command = hook_line(exe, "claude", yulius_contracts::hooks::MEMORY_GUARD_EVENT)?;
    for (event, matcher) in [
        (
            "PreToolUse",
            crate::guard_client::EDIT_TOOLS
                .map(|(tool, _)| tool)
                .join("|"),
        ),
        ("PostToolUse", "Bash".to_owned()),
        // A command that fails runs these instead (2.1.332).
        ("PostToolUseFailure", "Bash".to_owned()),
    ] {
        let entry = hook_group(Some(&matcher), command.clone(), TOOL_HOOK_TIMEOUT_SECONDS);
        match hooks.entry(event).or_insert_with(|| json!([])) {
            Value::Array(entries) => entries.push(entry),
            other => *other = json!([entry]),
        }
    }
    Ok(())
}

/// Claude Code's variable that names the auto-memory folder before `autoMemoryDirectory`
/// (2.1.332).
pub const MEMORY_PATH_OVERRIDE_ENV: &str = "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE";

/// `path` with picomatch's special characters escaped, so it matches only itself.
fn glob_escaped(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if "\\*?[](){}!+@|^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The subscription's token of a Claude Code session, checked.
fn claude_token(credential: &Credential) -> Result<&str, LaunchError> {
    let Credential::ClaudeOauthToken(token) = credential else {
        return Err(LaunchError::CredentialMismatch(Harness::ClaudeCode));
    };
    let token = token.expose();
    check(
        !token.is_empty() && !token.contains(['\0', '\n', '\r']),
        "credential",
    )?;
    Ok(token)
}

/// How a Claude Code task run reaches its model: a subscription's token, or Asari's key for an
/// Asari model (SPEC-704 ASR-002). Neither goes where the other belongs.
enum ClaudeAuth<'a> {
    Subscription(&'a str),
    Asari(&'static asari::Model),
}

fn claude_auth(request: &LaunchRequest) -> Result<ClaudeAuth<'_>, LaunchError> {
    match (
        &request.credential,
        request.model.as_deref().and_then(asari::model),
    ) {
        (Credential::AsariKey, Some(model)) => Ok(ClaudeAuth::Asari(model)),
        (Credential::AsariKey, None) | (_, Some(_)) => {
            Err(LaunchError::CredentialMismatch(Harness::ClaudeCode))
        }
        (credential, None) => claude_token(credential).map(ClaudeAuth::Subscription),
    }
}

/// The environment that sends a Claude Code run to Asari (Asari's Claude Code integration): its
/// Anthropic route, the key's placeholder, and the model for the session, for every alias Claude
/// Code 2.1.337 knows (its Agent tool offers sonnet, opus, haiku and fable) and, forced, for every
/// subagent, even one whose definition names a full Claude id: Asari serves no Claude model
/// (measured against a stub of the route, SPEC-704 review round 2).
fn asari_env(env: &mut Vec<(String, String)>, model: &asari::Model) {
    env.extend([
        (
            "ANTHROPIC_BASE_URL".into(),
            asari::ANTHROPIC_BASE_URL.into(),
        ),
        ("ANTHROPIC_API_KEY".into(), asari::key_placeholder()),
    ]);
    env.extend(
        [
            "ANTHROPIC_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
            "CLAUDE_CODE_SUBAGENT_MODEL",
        ]
        .map(|name| (name.to_owned(), model.id.to_owned())),
    );
    env.push(("CLAUDE_CODE_SUBAGENT_MODEL_FORCE".into(), "1".into()));
}

/// The run settings a task run and a Cockpit share: the plugins switched off and, with a memory
/// folder, its guard; `guard_exe` is the `yulius` of the hooks that say why a write was refused
/// (`None`: no such hooks).
fn claude_settings(
    settings: &mut Map<String, Value>,
    disabled_plugins: &[String],
    memory_dir: Option<&Path>,
    config_dir: &Path,
    project: &Path,
    guard_exe: Option<&Path>,
) -> Result<(), LaunchError> {
    if let Some(off) = plugins_off(disabled_plugins) {
        settings.insert(ENABLED_PLUGINS.into(), off);
    }
    if let Some(memory) = memory_dir {
        memory_settings(settings, memory, config_dir, project)?;
        if let Some(exe) = guard_exe
            && let Value::Object(hooks) = settings.entry("hooks").or_insert_with(|| json!({}))
        {
            memory_guard_hooks(hooks, exe)?;
        }
    }
    Ok(())
}

/// `--model`, the `--effort` Yulius gives the model (none for an Asari model, SPEC-704), and the
/// approval bypass.
fn claude_model_args(
    argv: &mut Vec<String>,
    model: &str,
    effort: Option<&str>,
    skip_permissions: bool,
) {
    argv.extend(["--model".into(), model.to_owned()]);
    let effort = yulius_domain::harness::claude_effort(model, effort)
        .filter(|_| asari::model(model).is_none());
    if let Some(effort) = effort {
        argv.extend(["--effort".into(), effort.to_owned()]);
    }
    if skip_permissions {
        argv.push("--dangerously-skip-permissions".into());
    }
}

/// The environment every Claude Code session gets: its config dir (`field` names it in an
/// error), Yulius's URL for a task run, no self-update and the full-screen renderer.
fn claude_env(
    config_dir: &Path,
    field: &'static str,
    yulius_url: Option<&str>,
) -> Result<Vec<(String, String)>, LaunchError> {
    let mut env = vec![(
        "CLAUDE_CONFIG_DIR".into(),
        utf8(config_dir, field)?.to_owned(),
    )];
    if let Some(url) = yulius_url {
        env.push((YULIUS_URL_ENV.into(), url.to_owned()));
    }
    env.extend([var(DISABLE_AUTOUPDATER_ENV), var(FULL_SCREEN_ENV)]);
    Ok(env)
}

fn plan_claude(request: &LaunchRequest) -> Result<LaunchPlan, LaunchError> {
    let auth = claude_auth(request)?;
    let asari = match auth {
        ClaudeAuth::Asari(model) => Some(model),
        ClaudeAuth::Subscription(_) => None,
    };
    let exe = &request.yulius_exe;
    let settings_path = request.run_dir.join(CLAUDE_SETTINGS_FILE);
    let mcp_path = request.run_dir.join(CLAUDE_MCP_FILE);
    let config_dir = request.sandbox_home.join(".claude");

    let mut hooks = hook_table(
        exe,
        "claude",
        &CLAUDE_HOOK_EVENTS,
        |event| held_timeout(&HELD_HOOK_EVENTS, event),
        true,
    )?;
    if request.contained {
        let command = hook_line(exe, "claude", "PermissionRequest")?;
        hooks.insert(
            "PermissionRequest".to_owned(),
            json!([hook_group(Some("Bash"), command, HOOK_TIMEOUT_SECONDS)]),
        );
    }
    // Every tool result passes the in-sandbox redaction of agent secrets (SPEC-002 ADR-20):
    // a result holding one is replaced by its redacted copy before the model reads it.
    hooks.insert("PostToolUse".to_owned(), redaction_hook(exe)?);
    // A Bash command that waits on or kills itself (`pgrep -f`/`pkill -f` matching its own
    // `bash -c` line) is refused before it runs (complaint 1, F 2026-10-12); an edit of the
    // task's code waits for its spec's Plan, decided by Yulius (SPEC-426 EDG-001); at a
    // subagent's start Yulius picks a review round's reviewer (SPEC-493 REV-002).
    let pre_tool_use = hook_line(exe, "claude", "PreToolUse")?;
    let edit_tools = crate::guard_client::EDIT_TOOLS
        .map(|(tool, _)| tool)
        .join("|");
    let agent_tools = crate::guard_client::AGENT_TOOLS.join("|");
    let groups = ["Bash", edit_tools.as_str(), agent_tools.as_str()].map(|matcher| {
        hook_group(
            Some(matcher),
            pre_tool_use.clone(),
            TOOL_HOOK_TIMEOUT_SECONDS,
        )
    });
    hooks.insert("PreToolUse".to_owned(), Value::Array(groups.into()));
    let mut settings = Map::new();
    settings.insert("hooks".into(), Value::Object(hooks));
    // A session whose context fills up compacts itself instead of answering "Prompt is too
    // long" to everything (F 2026-10-12: "auto compact can be enabled"). These run settings
    // outrank the sandbox's own settings.json, where `/config` may have turned it off.
    settings.insert("autoCompactEnabled".into(), json!(true));
    settings.insert(
        "statusLine".into(),
        json!({
            "type": "command",
            "command": hook_line(exe, "claude", CLAUDE_STATUS_LINE_EVENT)?,
            "padding": 0
        }),
    );
    claude_settings(
        &mut settings,
        &request.disabled_plugins,
        request.claude_memory_dir.as_deref(),
        &config_dir,
        &request.worktree,
        Some(exe),
    )?;

    let yulius = yulius_mcp(exe)?;
    let servers = mcp_servers(
        std::iter::once(&yulius).chain(&request.mcp_servers),
        |server| Some(mcp_entry(server)),
    );
    let mcp = json!({ "mcpServers": servers });

    let mut argv = vec![CLAUDE_PROGRAM.to_owned()];
    let (session_id, prompt, continue_interrupted) = match &request.mode {
        SessionMode::New { session_id, prompt } => {
            if let Some(id) = session_id {
                argv.extend(["--session-id".into(), id.clone()]);
            }
            (session_id.clone(), prompt.as_deref(), false)
        }
        SessionMode::Resume {
            session_id,
            prompt,
            continue_interrupted,
            fork: None,
        } => {
            argv.extend(["--resume".into(), session_id.clone()]);
            // Claude Code continues the cut turn itself: nothing is sent.
            let prompt = prompt.as_deref().filter(|_| !continue_interrupted);
            (Some(session_id.clone()), prompt, *continue_interrupted)
        }
        // A fork continues a copy of the session under the id Yulius names, so the lineage holds
        // the fork's session from the spawn (SPEC-628 FRK-006; `--session-id` with `--resume`
        // needs `--fork-session`, Claude Code 2.1.330).
        SessionMode::Resume {
            session_id,
            prompt,
            fork: Some(fork),
            ..
        } => {
            argv.extend([
                "--resume".into(),
                session_id.clone(),
                "--fork-session".into(),
            ]);
            if let Some(id) = &fork.session_id {
                argv.extend(["--session-id".into(), id.clone()]);
            }
            (fork.session_id.clone(), prompt.as_deref(), false)
        }
    };
    // `--mcp-config` takes several values; a following option ends the list, so it is never
    // directly followed by the prompt.
    argv.extend([
        "--settings".into(),
        utf8(&settings_path, "run_dir")?.to_owned(),
        "--mcp-config".into(),
        utf8(&mcp_path, "run_dir")?.to_owned(),
        "--strict-mcp-config".into(),
        // Yulius's reviewer agents, defined here out of the agent's reach (its home's agents
        // folder is its own): their model and effort are this launch's (SPEC-493 REV-001).
        "--agents".into(),
        reviewer_agents(asari).to_string(),
    ]);
    let model = asari.map_or_else(
        || request.model.as_deref().unwrap_or(DEFAULT_CLAUDE_MODEL),
        |model| model.id,
    );
    // Asari documents no reasoning effort for its models: Yulius passes no `--effort`, so the
    // task's effort does not apply and Claude Code sends its own default (`high` on 2.1.337).
    claude_model_args(
        &mut argv,
        model,
        request.effort.as_deref(),
        request.contained,
    );
    push_prompt(&mut argv, prompt);
    let mut env = claude_env(&config_dir, "sandbox_home", Some(base_url(request)))?;
    // A cold build or a test run takes minutes: a 2-minute Bash default pushed such commands
    // into the background mid-run, and agents then polled them (F 2026-10-12).
    env.extend(BASH_TIMEOUT_ENV.map(var));
    env.push(var(GOAL_CHECKIN_ENV));
    env.extend([
        (
            TASK_WORKTREE_ENV.into(),
            utf8(&request.worktree, "worktree")?.to_owned(),
        ),
        var(TMPDIR_ENV),
    ]);
    if continue_interrupted {
        env.push(var(RESUME_INTERRUPTED_TURN_ENV));
    }
    let secret_env = match auth {
        ClaudeAuth::Subscription(token) => {
            vec![("CLAUDE_CODE_OAUTH_TOKEN".into(), token.to_owned())]
        }
        ClaudeAuth::Asari(model) => {
            asari_env(&mut env, model);
            Vec::new()
        }
    };

    Ok(LaunchPlan {
        argv,
        cwd: request.worktree.clone(),
        env,
        secret_env,
        files: vec![
            private_file(settings_path, pretty(&Value::Object(settings))),
            private_file(mcp_path, pretty(&mcp)),
        ],
        session_id,
    })
}

/// The `config.toml` Yulius writes into a Codex home before each run: credentials stay in its
/// `auth.json` (the vault's copy, written back after the run), and Codex neither checks for
/// updates (the operator installs it, #45), asks to trust the worktree or offers to switch models
/// near the rate limit (SPEC-603). The agent's shell keeps
/// the run's environment (Codex's default) except `CODEX_HOME`: a `codex` the agent runs there
/// uses its own home, never this one with Yulius's hooks (SPEC-281 SSN-002).
fn codex_config(worktree: &str, pro_500: bool) -> Vec<u8> {
    let speed = if pro_500 {
        "service_tier = \"ultrafast\"\n"
    } else {
        ""
    };
    format!(
        "cli_auth_credentials_store = \"file\"\ncheck_for_update_on_startup = false\n{speed}\n\
         [notice]\nhide_rate_limit_model_nudge = true\n\n\
         [shell_environment_policy]\nignore_default_excludes = true\nexclude = [\"CODEX_HOME\"]\n\n\
         [projects.{}]\ntrust_level = \"trusted\"\n",
        toml_string(worktree)
    )
    .into_bytes()
}

/// The command, arguments and passed variables of a stdio MCP server whose variables are renamed
/// (`env_vars`: the server's name, the run variable holding its value): `sh -c` exports each from
/// its run variable and execs the server, its command and arguments being the shell's positional
/// arguments, never part of its script. Names are checked environment variable names.
fn codex_stdio_wrapper(
    server: &str,
    command: &str,
    args: &[String],
    env_vars: &[(String, String)],
) -> (String, Vec<String>, Vec<String>) {
    let exports: Vec<String> = env_vars
        .iter()
        .map(|(name, var)| format!("{name}=\"${var}\""))
        .collect();
    let script = format!("export {}; exec \"$@\"", exports.join(" "));
    let mut shell_args = vec![
        "-c".to_owned(),
        script,
        format!("mcp-{server}"),
        command.to_owned(),
    ];
    shell_args.extend(args.iter().cloned());
    let vars = env_vars.iter().map(|(_, var)| var.clone()).collect();
    ("sh".to_owned(), shell_args, vars)
}

fn plan_codex(request: &LaunchRequest) -> Result<LaunchPlan, LaunchError> {
    let Credential::CodexAuthJson(auth) = &request.credential else {
        return Err(LaunchError::CredentialMismatch(request.harness));
    };
    check(!auth.expose().is_empty(), "credential")?;
    let codex_home = request
        .codex_home
        .as_ref()
        .ok_or(LaunchError::MissingCodexHome)?;
    let worktree = utf8(&request.worktree, "worktree")?;
    let program = program(
        request.codex_program.as_deref(),
        CODEX_PROGRAM,
        "codex_program",
    )?;
    let exe = &request.yulius_exe;

    // The same hook client as Claude Code's (`yulius hook codex <event>`); the turn boundaries may
    // be held while no subscription has capacity (ADR-17).
    // Codex waits for its Stop and UserPromptSubmit hooks with no upper bound on `timeout`, and
    // ignores a hook that fails or times out (0.167).
    let mut hooks = hook_table(
        exe,
        "codex",
        &CODEX_HOOK_EVENTS,
        |event| match event {
            "SessionEnd" => CODEX_SESSION_END_TIMEOUT_SECONDS,
            event => held_timeout(&HELD_HOOK_EVENTS, event),
        },
        true,
    )?;
    // A shell command that waits on or kills itself is refused before it runs, as for Claude Code;
    // Codex names its shell tool `Bash` with the command in `tool_input.command` (0.167). Its file
    // edits are `apply_patch`, which Yulius's edit gate does not read.
    let command = hook_line(exe, "codex", "PreToolUse")?;
    hooks.insert(
        "PreToolUse".to_owned(),
        json!([hook_group(
            Some("^Bash$"),
            command,
            TOOL_HOOK_TIMEOUT_SECONDS
        )]),
    );
    // A shell result refused on its read-only instruction files or memories is said why
    // (SPEC-652 MEM-006).
    let command = hook_line(exe, "codex", yulius_contracts::hooks::MEMORY_GUARD_EVENT)?;
    hooks.insert(
        "PostToolUse".to_owned(),
        json!([hook_group(Some(".*"), command, TOOL_HOOK_TIMEOUT_SECONDS)]),
    );
    let hooks_json = json!({ "hooks": hooks });

    // `--no-daemon`: the session stays inside the process Yulius spawned and supervises; Codex
    // otherwise may run it in a shared background server (0.167 `daemon_auto_start`).
    let mut argv = vec![
        program,
        "--no-daemon".into(),
        "-C".into(),
        worktree.to_owned(),
    ];
    let mut config = |key: &str, value: String| {
        argv.extend(["-c".into(), format!("{key}={value}")]);
    };
    let yulius = yulius_mcp(exe)?;
    for server in std::iter::once(&yulius).chain(&request.mcp_servers) {
        let key = format!("mcp_servers.{}", server.name);
        match &server.transport {
            McpTransport::Stdio {
                command,
                args,
                env_vars,
            } if started_as_is(server, env_vars) => {
                config(&format!("{key}.command"), toml_string(command));
                config(&format!("{key}.args"), toml_string_array(args));
                if !env_vars.is_empty() {
                    let names: Vec<&str> = env_vars.iter().map(|(name, _)| name.as_str()).collect();
                    config(&format!("{key}.env_vars"), toml_string_array(&names));
                }
            }
            // Codex passes a server only variables of its own name: a shell gives each one the
            // run variable holding its value. Names are checked, and the command and its
            // arguments are the shell's arguments, never its script.
            McpTransport::Stdio {
                command,
                args,
                env_vars,
            } => {
                let (shell, shell_args, vars) =
                    codex_stdio_wrapper(&server.name, command, args, env_vars);
                config(&format!("{key}.command"), toml_string(&shell));
                config(&format!("{key}.args"), toml_string_array(&shell_args));
                config(&format!("{key}.env_vars"), toml_string_array(&vars));
            }
            McpTransport::Http { url, bearer_env } => {
                config(&format!("{key}.url"), toml_string(url));
                if let Some(name) = bearer_env {
                    config(&format!("{key}.bearer_token_env_var"), toml_string(name));
                }
            }
        }
    }
    // The model and effort on every launch: without them Codex runs the account's default model
    // at its own default effort (SPEC-511 CXD-001).
    let model = request.model.as_deref().unwrap_or(DEFAULT_CODEX_MODEL);
    let effort = yulius_domain::harness::codex_effort(request.effort.as_deref());
    config("model_reasoning_effort", toml_string(effort));
    argv.extend(["-m".into(), model.to_owned()]);
    if request.contained {
        argv.push("--dangerously-bypass-approvals-and-sandbox".into());
    }
    // Yulius writes the hooks itself, before every run: they need no trust a person grants.
    argv.push("--dangerously-bypass-hook-trust".into());
    // `codex fork <id>` writes a new rollout under an id of its own (SPEC-628 FRK-006).
    let (session_id, prompt) = session_args(request, &mut argv, "resume", Some("fork"))?;
    // Always after `--`: a prompt that is one of Codex's subcommand words (`completion`,
    // `review`, …) would run that subcommand (0.169.0).
    if let Some(prompt) = prompt.filter(|p| !p.is_empty()) {
        argv.extend(["--".into(), prompt]);
    }

    Ok(LaunchPlan {
        argv,
        cwd: request.worktree.clone(),
        env: vec![
            (
                "CODEX_HOME".into(),
                utf8(codex_home, "codex_home")?.to_owned(),
            ),
            (YULIUS_URL_ENV.into(), base_url(request).to_owned()),
            (TASK_WORKTREE_ENV.into(), worktree.to_owned()),
            var(TMPDIR_ENV),
        ],
        secret_env: Vec::new(),
        files: vec![
            private_file(codex_home.join("auth.json"), auth.expose().to_owned()),
            private_file(
                codex_home.join("config.toml"),
                codex_config(worktree, crate::login::codex_pro_500(auth.expose())),
            ),
            private_file(codex_home.join("hooks.json"), pretty(&hooks_json)),
        ],
        // Codex names its own session (no `--session-id`): a new one is learnt from its hook or
        // its rollout.
        session_id,
    })
}

/// The `settings.json` of an Antigravity home: the worktree trusted and the first-run screens
/// (colour scheme, tips, survey) left out, so the session starts at its prompt; an API key's
/// provider (SPEC-505 AGY-002). The CLI rewrites the file at its start; Yulius writes it again
/// before each run.
fn antigravity_settings(worktree: &str, api_key: bool) -> Value {
    let mut settings = Map::new();
    if api_key {
        settings.insert("modelProvider".into(), json!("gemini"));
    }
    settings.insert("colorScheme".into(), json!("terminal"));
    settings.insert("showTips".into(), json!(false));
    settings.insert("showFeedbackSurvey".into(), json!(false));
    settings.insert("notifications".into(), json!(false));
    settings.insert("trustedWorkspaces".into(), json!([worktree]));
    Value::Object(settings)
}

/// An MCP server in the Antigravity CLI's `mcp_config.json`: a stdio server inherits the
/// run's environment, so one with renamed variables is started through the same `sh` wrapper as
/// Codex's; an HTTP server that needs a bearer token is left out, since the CLI expands no
/// variable in a header (1.5.10) and its value would be written to the file.
fn antigravity_mcp_entry(server: &McpServerSpec) -> Option<Value> {
    match &server.transport {
        McpTransport::Stdio {
            command,
            args,
            env_vars,
        } if started_as_is(server, env_vars) => Some(json!({ "command": command, "args": args })),
        McpTransport::Stdio {
            command,
            args,
            env_vars,
        } => {
            let (shell, shell_args, _) = codex_stdio_wrapper(&server.name, command, args, env_vars);
            Some(json!({ "command": shell, "args": shell_args }))
        }
        McpTransport::Http {
            url,
            bearer_env: None,
        } => Some(json!({ "url": url })),
        McpTransport::Http { .. } => None,
    }
}

fn plan_antigravity(request: &LaunchRequest) -> Result<LaunchPlan, LaunchError> {
    use crate::login::{AntigravityCredential, parse_antigravity_credential};
    let Credential::Antigravity(envelope) = &request.credential else {
        return Err(LaunchError::CredentialMismatch(request.harness));
    };
    let credential = parse_antigravity_credential(envelope.expose())
        .ok_or(LaunchError::Invalid("credential"))?;
    let home = request
        .antigravity_home
        .as_ref()
        .ok_or(LaunchError::MissingAntigravityHome)?;
    let home_text = utf8(home, "antigravity_home")?;
    let worktree = utf8(&request.worktree, "worktree")?;
    let program = program(
        request.antigravity_program.as_deref(),
        ANTIGRAVITY_PROGRAM,
        "antigravity_program",
    )?;
    let exe = &request.yulius_exe;

    // The same hook client as Claude Code's (`yulius hook antigravity <event>`), which translates
    // the CLI's payloads and answers; the turn boundaries may be held while no subscription has
    // capacity (ADR-17). The CLI runs each through `sh -c` with its own environment.
    let mut hooks = hook_table(
        exe,
        "antigravity",
        &ANTIGRAVITY_HOOK_EVENTS,
        |event| held_timeout(&ANTIGRAVITY_HELD_HOOK_EVENTS, event),
        false,
    )?;
    // Its shell tool is `run_command` with the command in `CommandLine` (1.5.10). agy denies a
    // tool whose hook command fails (exit 127 when the client is missing, 1.5.10): one that
    // cannot run lets the agent work, as the client does.
    let command = format!(
        "{} || printf '{{\"decision\":\"allow\"}}'",
        hook_line(exe, "antigravity", "PreToolUse")?
    );
    let group = hook_group(Some("^run_command$"), command, TOOL_HOOK_TIMEOUT_SECONDS);
    hooks.insert("PreToolUse".to_owned(), json!([group]));
    let hooks_json = json!({ YULIUS_MCP_NAME: hooks });

    let yulius = yulius_mcp(exe)?;
    let servers = mcp_servers(
        std::iter::once(&yulius).chain(&request.mcp_servers),
        antigravity_mcp_entry,
    );
    let mcp_json = json!({ "mcpServers": servers });

    // The model on every launch: without it the CLI runs the account's saved one (1.5.10).
    let model = request
        .model
        .clone()
        .unwrap_or_else(|| DEFAULT_ANTIGRAVITY_MODEL.to_owned());
    let effort = request
        .effort
        .clone()
        .unwrap_or_else(|| DEFAULT_ANTIGRAVITY_EFFORT.to_owned());
    let mut argv = vec![program, "--model".into(), model, "--effort".into(), effort];
    if request.contained {
        argv.push("--dangerously-skip-permissions".into());
    }
    // Its `/fork` works only inside a running session (1.5.12): no launch forks.
    let (session_id, prompt) = session_args(request, &mut argv, "--conversation", None)?;
    // One argument with `=`: a prompt starting with `-` is never read as an option.
    if let Some(prompt) = prompt.filter(|p| !p.is_empty()) {
        argv.push(format!("--prompt-interactive={prompt}"));
    }

    let mut env = vec![
        var(ANTIGRAVITY_NO_UPDATE_ENV),
        (YULIUS_URL_ENV.into(), base_url(request).to_owned()),
        (TASK_WORKTREE_ENV.into(), worktree.to_owned()),
        var(TMPDIR_ENV),
    ];
    // The CLI reads only `$HOME/.gemini`. A contained run binds the home's `.gemini` over the
    // sandbox home's, so the agent's shell keeps the sandbox's HOME; an uncontained one has no
    // such bind (SPEC-505 AGY-003).
    if !request.contained {
        env.push(("HOME".into(), home_text.to_owned()));
    }
    let mut secret_env = Vec::new();
    let gemini = home.join(ANTIGRAVITY_DIR);
    let mut files = vec![
        private_file(
            gemini.join("antigravity-cli/settings.json"),
            pretty(&antigravity_settings(
                worktree,
                matches!(credential, AntigravityCredential::ApiKey(_)),
            )),
        ),
        private_file(
            gemini.join("antigravity-cli/cache/onboarding.json"),
            pretty(&json!({
                "consumerOnboardingComplete": true,
                "enterpriseOnboardingComplete": true,
                "onboardingComplete": true,
            })),
        ),
        private_file(gemini.join("config/hooks.json"), pretty(&hooks_json)),
        private_file(gemini.join("config/mcp_config.json"), pretty(&mcp_json)),
    ];
    match credential {
        AntigravityCredential::ApiKey(key) => {
            secret_env.push((GEMINI_API_KEY_ENV.to_owned(), key));
        }
        AntigravityCredential::SignIn(token) => {
            files.push(private_file(home.join(ANTIGRAVITY_TOKEN_FILE), token))
        }
    }
    Ok(LaunchPlan {
        argv,
        cwd: request.worktree.clone(),
        env,
        secret_env,
        files,
        // The CLI names its own conversation: a new one is learnt from its hook or its cache.
        session_id,
    })
}

/// A user's Cockpit (SPEC-021): a plain Claude Code session outside any task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CockpitRequest {
    /// Working directory (the sandbox repository).
    pub cwd: PathBuf,
    /// Claude's config dir as the session sees it (in the user's own home).
    pub config_dir: PathBuf,
    /// Conversation to resume.
    pub resume: Option<String>,
    /// The resumed conversation continues the turn a usage limit cut (SPEC-074 SUP-004,
    /// SPEC-034 LIM-002): the caller has stepped its transcript back.
    pub continue_interrupted: bool,
    /// The model it is launched with instead of the default one: the fallback while no
    /// subscription can run the default (SPEC-482 FBK-011). `None` for the default.
    pub model: Option<String>,
    /// Provider credential of the pool subscription.
    pub credential: Credential,
    /// The Yulius MCP server the Cockpit manages the project with (SPEC-037); `None` for none.
    pub yulius: Option<CockpitYulius>,
    /// Every server name in the repository's `.mcp.json`. Yulius attaches them itself, so Claude
    /// Code rejects them (`disabledMcpjsonServers`) instead of asking (SPEC-095 PMC-004).
    pub project_mcp_servers: Vec<String>,
    /// The sandbox's MCP servers, as a task run of the sandbox gets them (SPEC-147 SAM-001): the
    /// caller supplies their values in the secret environment.
    pub mcp_servers: Vec<McpServerSpec>,
    /// The `yulius` executable of the `PostToolUse` redaction hook (SPEC-147 SAM-002); `None` for
    /// no hook.
    pub redaction_exe: Option<PathBuf>,
    /// Bypass-permissions mode (`--dangerously-skip-permissions`, with `IS_SANDBOX=1`: a contained
    /// Cockpit is root of its sandbox), as a task run of a contained server has (SPEC-208).
    pub bypass_permissions: bool,
    /// Only the Yulius MCP and no built-in tools (`--strict-mcp-config --tools ""`), with these of
    /// its tools pre-allowed instead of the Cockpit's read tools: the Global Superagent (SPEC-427
    /// GSA-002). `None` for a sandbox's Cockpit.
    pub only_yulius: Option<Vec<String>>,
    /// Plugins of the config dir (`name@marketplace`) this session switches off whatever a
    /// settings file says: the ones that bring a language server (SPEC-485 LSP-003, ADR-0327).
    pub disabled_plugins: Vec<String>,
    /// Claude Code's auto-memory folder of the session, which Yulius keeps read-only (SPEC-652
    /// MEM-002, MEM-006): the run settings name it as `autoMemoryDirectory` and deny edits there,
    /// to `CLAUDE.md` and to `rules` in the configuration folder. `None`: neither.
    pub claude_memory_dir: Option<PathBuf>,
}

/// The Yulius MCP server of a Cockpit (SPEC-037 MGT-004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CockpitYulius {
    /// Base URL of the internal listener (`/mcp` is appended).
    pub url: String,
    /// The Cockpit's bearer (`ck_…`), passed in the secret environment only.
    pub token: Secret<String>,
}

/// Declares the session a sandbox, so Claude Code accepts `--dangerously-skip-permissions` as root.
pub const IS_SANDBOX_ENV: (&str, &str) = ("IS_SANDBOX", "1");
/// Environment variable holding a Cockpit's Yulius MCP bearer.
pub const COCKPIT_TOKEN_ENV: &str = "YULIUS_COCKPIT_TOKEN";
/// The Yulius tools a Cockpit may call without asking: they only read (`secret_verify` writes
/// nothing but its audit entry, SPEC-178 VAU-003; `task_delivery` is the task page's reading,
/// which may store the delivery stage it finds on GitHub, as opening that page does).
pub const COCKPIT_READ_ONLY_TOOLS: [&str; 30] = [
    "tasks_list",
    "task_get",
    "automations_list",
    "workflows_list",
    "sessions_search",
    "session_read",
    "secrets_list",
    "commands_list",
    "watches_list",
    "secret_verify",
    "sandboxes_list",
    "sandbox_task_get",
    "sandbox_tasks_list",
    "sandbox_requests",
    "superagent_checks",
    "browser_tabs",
    "browser_snapshot",
    "browser_screenshot",
    // The reading ones of the person's project tools (SPEC-487).
    "task_delivery",
    "merge_queue",
    "subscriptions",
    "instance",
    "notices_list",
    "ci_runs",
    "ci_run",
    "cd_status",
    "variables_list",
    "task_screen",
    "task_usage",
    "checkout",
];

/// Builds the launch plan of a Cockpit: `claude [--resume <id>] [--mcp-config <yulius and the
/// sandbox's servers>] [--allowedTools <read-only tools>] [--settings <redaction hook, rejected
/// .mcp.json servers>] --model <default> --effort <default> [--dangerously-skip-permissions]`
/// (SPEC-023 DEF-004) with the subscription's token (and the Cockpit's Yulius bearer) in the secret
/// environment and none of a task's lifecycle hooks, status line or briefing (SPEC-021 CKP-002,
/// SPEC-037 MGT-004 as amended by SPEC-147, ADR-0121). The approval bypass comes with
/// `bypass_permissions`, as a contained task run's does (SPEC-208, decision 0165). The MCP config
/// is inline JSON naming `${YULIUS_COCKPIT_TOKEN}` and the servers' `${VAR}` references, never a
/// value; it is not strict, so the person's own MCP servers keep working. The settings are the
/// `PostToolUse` redaction hook and `disabledMcpjsonServers` (SPEC-095 PMC-004).
///
/// # Errors
/// [`LaunchError`] for a non-UTF-8 config dir or executable, an unsafe session id, credential,
/// URL or token, or an MCP server a task run could not have.
pub fn plan_cockpit(request: &CockpitRequest) -> Result<LaunchPlan, LaunchError> {
    let token = claude_token(&request.credential)?;
    let mut argv = vec![CLAUDE_PROGRAM.to_owned()];
    if let Some(id) = &request.resume {
        check(valid_session_id(id), "session_id")?;
        argv.extend(["--resume".into(), id.clone()]);
    }
    validate_mcp_servers(&request.mcp_servers)?;
    let mut secret_env = vec![("CLAUDE_CODE_OAUTH_TOKEN".into(), token.to_owned())];
    let mut yulius_server = None;
    let mut allowed = None;
    if let Some(yulius) = &request.yulius {
        check(valid_url(&yulius.url), "yulius url")?;
        let bearer = yulius.token.expose();
        check(
            !bearer.is_empty() && bearer.chars().all(|c| c.is_ascii_graphic()),
            "yulius token",
        )?;
        yulius_server = Some(McpServerSpec {
            name: YULIUS_MCP_NAME.to_owned(),
            transport: McpTransport::Http {
                url: format!("{}/mcp", yulius.url.trim_end_matches('/')),
                bearer_env: Some(COCKPIT_TOKEN_ENV.to_owned()),
            },
        });
        let read_only = request.only_yulius.as_ref().map_or_else(
            || {
                COCKPIT_READ_ONLY_TOOLS
                    .iter()
                    .map(|t| (*t).to_owned())
                    .collect()
            },
            Clone::clone,
        );
        allowed = Some(
            read_only
                .iter()
                .map(|tool| format!("mcp__{YULIUS_MCP_NAME}__{tool}"))
                .collect::<Vec<_>>()
                .join(","),
        );
        secret_env.push((COCKPIT_TOKEN_ENV.into(), bearer.to_owned()));
    }
    // The sandbox's servers, as a task run gets them (SPEC-147 SAM-001).
    let servers = mcp_servers(yulius_server.iter().chain(&request.mcp_servers), |server| {
        Some(mcp_entry(server))
    });
    if !servers.is_empty() {
        let config = json!({ "mcpServers": servers });
        argv.extend(["--mcp-config".into(), config.to_string()]);
    }
    if let Some(allowed) = allowed {
        argv.extend(["--allowedTools".into(), allowed]);
    }
    let mut settings = Map::new();
    // The task runs' redaction of agent secrets, the Cockpit's only hook (SPEC-147 SAM-002).
    if let Some(exe) = &request.redaction_exe {
        settings.insert(
            "hooks".into(),
            json!({ "PostToolUse": redaction_hook(exe)? }),
        );
    }
    // Claude Code asks about every `.mcp.json` server it has neither approved nor rejected, and
    // an explicit `enableAllProjectMcpServers: false` still asks (measured on 2.1.292, SPEC-095).
    if !request.project_mcp_servers.is_empty() {
        settings.insert(
            "disabledMcpjsonServers".into(),
            json!(request.project_mcp_servers),
        );
    }
    // It reads and changes nothing but through Yulius (SPEC-427 GSA-002): no hook or status line
    // runs, and no settings file is read (hooks, plugins and permissions a person could add
    // there), so its Concise style comes from here.
    if request.only_yulius.is_some() {
        settings.insert("disableAllHooks".into(), json!(true));
        settings.insert("outputStyle".into(), json!("Concise"));
        // Claude Code keeps the accepted Bypass Permissions warning in the user settings file,
        // which it does not read here, so the warning would wait at every start (SPEC-430
        // GKY-004); flag settings are read whatever the setting sources (2.1.311).
        if request.bypass_permissions {
            settings.insert("skipDangerousModePermissionPrompt".into(), json!(true));
        }
    }
    claude_settings(
        &mut settings,
        &request.disabled_plugins,
        request.claude_memory_dir.as_deref(),
        &request.config_dir,
        &request.cwd,
        // A Superagent with tools (not the Global one) is said why a write fails (MEM-006).
        request
            .redaction_exe
            .as_deref()
            .filter(|_| request.only_yulius.is_none()),
    )?;
    if !settings.is_empty() {
        argv.extend(["--settings".into(), Value::Object(settings).to_string()]);
    }
    if request.only_yulius.is_some() {
        argv.extend([
            "--setting-sources".into(),
            String::new(),
            "--strict-mcp-config".into(),
            "--tools".into(),
            String::new(),
        ]);
    }
    // The person's own session still starts on Yulius's default model and effort (SPEC-023), or
    // on the fallback while no subscription can run the default (SPEC-482).
    let model = request.model.as_deref().unwrap_or(DEFAULT_CLAUDE_MODEL);
    check(valid_model(model), "model")?;
    // Bypass-permissions mode rather than Claude Code's auto mode (SPEC-208 BYP-001).
    claude_model_args(&mut argv, model, None, request.bypass_permissions);
    let mut env = claude_env(&request.config_dir, "config_dir", None)?;
    // As uid 0 Claude Code takes the flag only inside a declared sandbox.
    if request.bypass_permissions {
        env.push(var(IS_SANDBOX_ENV));
    }
    if request.continue_interrupted && request.resume.is_some() {
        env.push(var(RESUME_INTERRUPTED_TURN_ENV));
    }
    Ok(LaunchPlan {
        argv,
        cwd: request.cwd.clone(),
        env,
        secret_env,
        files: Vec::new(),
        session_id: request.resume.clone(),
    })
}

fn pretty(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(value).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPEC-505: the token file the plan writes is where the server reads it back.
    #[test]
    fn the_antigravity_token_file_is_the_domains() {
        use yulius_domain::agent_cli::antigravity;
        let parts = [
            antigravity::TOKEN_DIRS[0],
            antigravity::TOKEN_DIRS[1],
            antigravity::TOKEN_NAME,
        ];
        assert_eq!(ANTIGRAVITY_TOKEN_FILE, parts.join("/"));
        assert_eq!(ANTIGRAVITY_DIR, antigravity::TOKEN_DIRS[0]);
    }

    /// SPEC-503 CDX-002: the wrapper really gives the server its variable under the server's
    /// name, from the run variable, and passes its arguments untouched.
    #[test]
    fn the_codex_stdio_wrapper_renames_variables_for_the_server()
    -> Result<(), Box<dyn std::error::Error>> {
        let (shell, args, vars) = codex_stdio_wrapper(
            "apify",
            "sh",
            &[
                "-c".into(),
                "printf '%s|%s' \"$APIFY_TOKEN\" \"$1\"".into(),
                "x".into(),
                "a b; $(id)".into(),
            ],
            &[("APIFY_TOKEN".into(), "YULIUS_MCP_APIFY_APIFY_TOKEN".into())],
        );
        assert_eq!(vars, ["YULIUS_MCP_APIFY_APIFY_TOKEN"]);
        let out = std::process::Command::new(shell)
            .args(&args)
            .env_clear()
            .env("YULIUS_MCP_APIFY_APIFY_TOKEN", "synthetic-value")
            .output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8(out.stdout)?, "synthetic-value|a b; $(id)");
        Ok(())
    }

    #[test]
    fn shell_quote_handles_quotes() {
        assert_eq!(shell_quote("/opt/yulius"), "'/opt/yulius'");
        assert_eq!(shell_quote("/a b/it's"), r"'/a b/it'\''s'");
    }

    #[test]
    fn validators() {
        assert!(valid_model("claude-opus-4-1[1m]"));
        assert!(valid_model("claude-sonnet-5-5"));
        assert!(!valid_model("--help"));
        assert!(!valid_model("a b"));
        assert!(valid_effort("xhigh"));
        assert!(!valid_effort("-x"));
        assert!(valid_env_name("APIFY_TOKEN"));
        assert!(!valid_env_name("1X"));
        assert!(!valid_env_name("A-B"));
        assert!(valid_url("http://127.0.0.1:1/x"));
        assert!(!valid_url("ftp://x"));
        assert!(!valid_url("http://x\"y"));
    }
}
