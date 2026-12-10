//! Sandbox shells: the user's own terminals in a sandbox, separate from every agent terminal
//! (SPEC-001 UI-015, UI-016, AC-UI-7, AC-UI-8, U-11; SPEC-002 §7.2).
//!
//! Contract:
//! - only users with write access to the sandbox create shells, and a shell is private to the
//!   user who opened it: nobody else (administrators included) can list, attach to, rename or
//!   close it, and it belongs to one sandbox (UI-016);
//! - a user may keep several shells per sandbox (tabs in the web UI), at most
//!   [`MAX_SHELLS_PER_SANDBOX`] live ones, each with a name ("Terminal 1" by default) that
//!   only its owner sees and can change; [`MAX_SHELL_VIEWERS`] viewers per shell;
//! - a shell is the user's login shell (`$SHELL`, else `/bin/bash`, else `/bin/sh`, unless
//!   [`App::set_shell_program`] configured one) started through the session host in the sandbox
//!   repository or a task worktree of that sandbox, as the user's sandbox identity
//!   ([`App::user_space`]: their own home, root in the sandbox, Git as their GitHub account); it
//!   gets no task token or hooks;
//! - shells outlive the server like agent sessions: their detached hosts keep running across a
//!   restart, and the next server process adopts them from their run directory
//!   (`shells/<id>/shell.json`: owner, sandbox, name and the sealed host token) at start
//!   ([`App::start_workspace_services`]); a run directory it cannot adopt is ended and removed;
//! - a shell ends when its process exits, when its owner closes it ([`App::shell_close`]) or
//!   after [`SHELL_IDLE_MS`] without viewers ([`App::reap_idle_shells`]);
//! - shells never read or write task state (HRN-002): the task terminal stays the agent's.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use yulius_domain::ids::{AccountId, SandboxId, TaskId, UserId};
use yulius_domain::permission::Action;
use yulius_domain::time::Timestamp;

use crate::auth::{AuthContext, hex_token};
use crate::cockpit::Seat;
use crate::context::App;
use crate::error::{AppError, AppResult};
use crate::hub::{Hub, Subscription};
use crate::identity::UserSpace;
use crate::model::{SandboxRecord, Sealed};
use crate::ports::Clock;
use crate::ports::session::{LaunchPlan, RunEvent, RunExit, RunInspection, RunReader, RunWriter};
use crate::write_grant::WriteGrant;

/// Prefix of a Cockpit's Yulius MCP bearer (SPEC-037).
pub const COCKPIT_TOKEN_PREFIX: &str = "ck_";
/// Prefix of a Global Superagent's Yulius MCP bearer (SPEC-427 GSA-003).
pub const GLOBAL_TOKEN_PREFIX: &str = "gs_";
/// The exit status a Cockpit's viewers get when it ended to start again on another subscription
/// (SPEC-074 SUP-004): the panel follows it to the new one.
pub const SWITCHED_STATUS: &str = "switched";
/// A terminal whose host could not be terminated stays live (SPEC-146 SHE-003).
const TERMINAL_NOT_ENDED: &str =
    "This terminal's process could not be ended, so it keeps running. Close it again to retry.";
/// The Superagent whose host could not be terminated stays live (SPEC-146 SHE-003).
const COCKPIT_NOT_ENDED: &str = "The Superagent's process could not be ended, so it keeps running.";
/// The Superagent whose host could not be terminated is not moved past a usage limit (SPEC-146
/// SHE-002).
pub(crate) const COCKPIT_NOT_MOVED: &str = "The Superagent could not move to another subscription: its \
     process could not be ended, so it stays on this one.";
/// What a Cockpit's bearer is derived for, hashed with its host token.
const COCKPIT_TOKEN_LABEL: &[u8] = b"yulius-cockpit-mcp\0";
/// What a Global Superagent's bearer is derived from instead (SPEC-427).
const GLOBAL_TOKEN_LABEL: &[u8] = b"yulius-global-superagent-mcp\0";

/// Live shells allowed per user and sandbox.
pub const MAX_SHELLS_PER_SANDBOX: usize = 8;
/// Viewers allowed per shell.
pub const MAX_SHELL_VIEWERS: u64 = 16;
/// A shell without viewers for this long is ended (a day: a terminal outlives a closed laptop
/// and a night, like a local terminal tab, but not a forgotten week).
pub const SHELL_IDLE_MS: i64 = 24 * 60 * 60 * 1000;
/// Longest shell name, in characters.
pub const MAX_SHELL_NAME_CHARS: usize = 40;
/// Largest accepted input frame.
pub const MAX_SHELL_INPUT_BYTES: usize = 64 * 1024;
/// Interval of the idle reaper for shells and browsers.
pub const REAP_INTERVAL: Duration = Duration::from_secs(60);
/// Reaper rounds between purges of the attachments trash (an hour).
const TRASH_PURGE_ROUNDS: u64 = 60;
/// Grace per escalation step of a shutdown request (Ctrl-C, then SIGTERM, then SIGKILL;
/// interactive shells ignore SIGTERM, so ending a shell takes about two steps).
const SHUTDOWN_GRACE_MS: u32 = 500;
/// Wait for the exit of a shell that was asked to stop before it is terminated; the default of
/// [`crate::context::AppConfig::shell_exit_ms`].
pub const SHELL_EXIT_WAIT: Duration = Duration::from_secs(10);
/// Reattach attempts after an unexpected host disconnect.
const REATTACH_ATTEMPTS: u32 = 3;
/// Initial PTY size before the first viewer reports its size.
const DEFAULT_SIZE: (u16, u16) = (120, 40);
/// bash's `PROMPT_COMMAND` in sandbox shells: OSC 7 (`ESC ] 7 ; file://host/cwd ESC \`) at
/// every prompt, the working directory the web terminal resolves printed paths against.
pub const OSC7_PROMPT_COMMAND: &str = r#"printf '\033]7;file://%s%s\033\\' "${HOSTNAME:-}" "$PWD""#;
/// Shell run directories inspected at startup.
const MAX_ORPHANS: usize = 1024;
/// The shell's record in its run directory.
const SHELL_FILE: &str = "shell.json";
/// Version of [`ShellFile`].
const SHELL_FILE_VERSION: u32 = 1;
/// A Superagent chat's record (SPEC-708 CHT-003), naming its chat: a Yulius from before chats
/// ends and removes the record it cannot read, instead of adopting it as the Global Superagent.
const GLOBAL_SHELL_FILE_VERSION: u32 = 3;
/// A Global Superagent's record from before chats (SPEC-427): adopted as its person's Global
/// Superagent chat (SPEC-708 CHT-006).
const PRE_CHAT_GLOBAL_SHELL_FILE_VERSION: u32 = 2;
/// Time allowed to reattach to one surviving shell at startup.
const ADOPT_TIMEOUT: Duration = Duration::from_secs(5);

/// What runs in a shell: the user's login shell (a terminal), or their Cockpit, a plain Claude
/// Code session that is not a terminal (SPEC-021: never listed, renamed or closed as one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellKind {
    /// A terminal tab of the Shell panel.
    #[default]
    Terminal,
    /// The user's Cockpit ([`crate::cockpit`]).
    Cockpit,
}

/// Registry of live shells. The registry is process-local; the shells themselves survive a
/// server restart and are adopted again from their run directories.
#[derive(Default)]
pub struct ShellState {
    shells: Mutex<HashMap<String, Arc<ShellRuntime>>>,
    program: OnceLock<PathBuf>,
    /// The Cockpit's program instead of `claude` (tests).
    pub(crate) cockpit_program: OnceLock<PathBuf>,
    /// Serialises the Cockpit starts of one user in one sandbox (one Cockpit each); other users
    /// and sandboxes never wait for them.
    #[allow(clippy::type_complexity)]
    pub(crate) cockpit_start: Mutex<HashMap<(UserId, Seat), Arc<tokio::sync::Mutex<()>>>>,
    /// The conversation each user's Cockpit could not resume (it exited at once), by sandbox:
    /// the next start begins a fresh one instead of failing the same way.
    pub(crate) cockpit_unresumable: Mutex<HashMap<(UserId, Seat), String>>,
    /// The Cockpits a usage limit ended whose start on another subscription failed: the next
    /// start still continues the cut turn (SPEC-074 SUP-004).
    pub(crate) cockpit_continue: Mutex<std::collections::HashSet<(UserId, Seat)>>,
    /// The next creation number (tab order among shells created in the same millisecond).
    next_seq: AtomicU64,
}

/// One live shell.
pub struct ShellRuntime {
    id: String,
    pub(crate) kind: ShellKind,
    /// The conversation a Cockpit was started to resume, and when its process was spawned.
    pub(crate) resumed: OnceLock<(String, Timestamp)>,
    /// A Cockpit started to redo the turn its predecessor was cut in (a move past a usage
    /// limit): it is in that turn from its start (SPEC-688 SCF-001). Kept with its record.
    pub(crate) redoes: AtomicBool,
    /// The pool subscription a Cockpit runs on (SPEC-074 SUP-001); unknown for records written
    /// before it was kept.
    pub(crate) account: OnceLock<AccountId>,
    /// The model a Cockpit was launched with when it is not the default one: the fallback while
    /// no subscription could run the default (SPEC-482 FBK-011). A limit it reports binds that
    /// model.
    pub(crate) model: OnceLock<String>,
    /// A Cockpit ended to start again on another subscription (SPEC-074 SUP-004): its viewers
    /// are told `switched`, and its quick end says nothing about its conversation.
    pub(crate) switching: AtomicBool,
    /// When the last usage limit a Cockpit acted on was recorded (ms; 0 for none): limits up to
    /// it are history, also after `/clear` and back or a server restart (SPEC-074 SUP-002).
    pub(crate) limit_handled_ms: AtomicI64,
    /// The launch digest a Cockpit was started with (SPEC-186 SAV-006); unknown for records
    /// written before it was kept.
    pub(crate) launch: OnceLock<String>,
    /// Whether an adopted Cockpit is to start again to get what this Yulius serves:
    /// [`crate::cockpit::REFRESH_NONE`], `REFRESH_DUE`, `REFRESH_WAITING` (for its turn) or
    /// `REFRESH_HELD` (by its person's draft, SPEC-487 SES-002).
    pub(crate) refresh: AtomicU8,
    /// A Cockpit that is one of its person's Superagent chats (SPEC-427, SPEC-708): `sandbox`
    /// only hosts it.
    pub(crate) global: bool,
    /// That chat's id (SPEC-708); `None` for every other shell.
    pub(crate) chat: Option<String>,
    /// Whether a Cockpit may be in a turn: `false` only once its watch read its conversation
    /// and found no turn or background work open (SPEC-708 CHT-004).
    pub(crate) turn_open: AtomicBool,
    sandbox: SandboxId,
    creator: UserId,
    task: Option<TaskId>,
    /// The folder it started in (the sandbox repository or the task's worktree), as its
    /// processes see it.
    folder: PathBuf,
    name: Mutex<String>,
    created_at: Timestamp,
    /// Creation number, persisted with the shell (stable tab order).
    seq: u64,
    pub(crate) run_dir: PathBuf,
    token: [u8; 32],
    hub: Hub,
    /// A Cockpit's screen is redacted of agent secrets, as a task's (SPEC-147 SAM-004).
    scrub: crate::vault::TerminalScrub,
    pub(crate) writer: tokio::sync::Mutex<Option<Box<dyn RunWriter>>>,
    ended: AtomicBool,
    /// Its owner closed it: hidden and refused while it ends.
    closing: AtomicBool,
    ended_tx: watch::Sender<bool>,
    /// Clock time (ms) when the last viewer left; meaningful only without viewers.
    idle_since_ms: AtomicI64,
    /// A Cockpit's prompt box (SPEC-487 SES-002): the count of its person's keystroke frames
    /// that changed it, the one that last typed into it and when, the one that last emptied it
    /// (Enter, Ctrl-C), and whether a bracketed paste is still coming. Text typed after the last
    /// emptying is a draft, which an update's restart does not throw away.
    pub(crate) key_seq: AtomicU64,
    pub(crate) typed_seq: AtomicU64,
    pub(crate) typed_ms: AtomicI64,
    pub(crate) emptied_seq: AtomicU64,
    pub(crate) key_state: Mutex<crate::cockpit::KeyState>,
    /// When its person's last keystroke frame came, and when a draft's mark was last kept.
    pub(crate) last_key_ms: AtomicI64,
    pub(crate) draft_saved_ms: AtomicI64,
    /// When Yulius last typed one of its checks into this Cockpit, or tried to (SPEC-487
    /// CHK-003).
    pub(crate) check_typed_ms: AtomicI64,
    /// Yulius let go of the terminal's connection, a write having been cut in it: the
    /// reconnect that follows is none of the shell's reattaches (SPEC-688 SCF-005).
    pub(crate) let_go: AtomicBool,
    /// The task that forwards the host's output; aborted when the server lets go of the shell.
    pump: Mutex<Option<JoinHandle<()>>>,
    /// A Cockpit's usage-limit watch (SPEC-074); aborted with the pump.
    pub(crate) watch: Mutex<Option<JoinHandle<()>>>,
    /// The process its host runs (0 until attached): the root of a Cockpit's stray probe.
    pub(crate) child_pid: AtomicU32,
    /// A Cockpit's strays as last probed, by their first process `(pid, started)`, to when (ms)
    /// each was first seen (SPEC-355 SLR-004).
    pub(crate) strays_seen: Mutex<HashMap<(u32, u64), i64>>,
    /// A Cockpit's link to Yulius as last tested: [`crate::cockpit::LINK_UNKNOWN`], `LINK_OK` or
    /// `LINK_LOST` (SPEC-355 SLR-005).
    pub(crate) link: AtomicU8,
    /// When its link was last found lost (ms; 0: never since it started).
    pub(crate) link_lost_ms: AtomicI64,
    /// Failed link tests in a row.
    pub(crate) link_failures: AtomicU32,
}

/// A shell as its owner sees it (`GET /api/sandboxes/{sid}/shells`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellInfo {
    /// Shell id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// The task whose worktree it started in; `None` for the sandbox repository.
    pub task_id: Option<String>,
    /// Absolute path of the folder it started in, as its processes see it (file links in its
    /// output resolve against it, F 2026-10-10).
    pub folder: String,
    /// Creation time.
    pub created_at: Timestamp,
}

/// `shells/<id>/shell.json`: what a later server process needs to adopt a surviving shell.
/// Owner-only (0600) inside an owner-only run directory; the host token is sealed with the
/// instance master key, like an agent attempt's. (No `Debug`: records stay out of logs.)
#[derive(Serialize, Deserialize)]
struct ShellFile {
    version: u32,
    id: String,
    sandbox: String,
    creator: String,
    task: Option<String>,
    name: String,
    created_at: i64,
    #[serde(default)]
    seq: u64,
    /// Terminal or Cockpit (absent in records written before the Cockpit: a terminal).
    #[serde(default)]
    kind: ShellKind,
    /// A Cockpit's pool subscription (absent in older records and for terminals).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    /// The fallback model a Cockpit was launched with (absent for the default one, SPEC-482).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    /// When the last usage limit a Cockpit acted on was recorded (ms), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit_handled_at: Option<i64>,
    /// The launch digest a Cockpit was started with (absent in older records, SPEC-186).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    launch: Option<String>,
    /// When its person last typed a draft that is still in its prompt box (SPEC-487 SES-002).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft_typed_at: Option<i64>,
    /// A Global Superagent's record (absent for every other shell, SPEC-427).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    global: bool,
    /// Its chat (SPEC-708 CHT-003; absent before chats and for every other shell).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chat: Option<String>,
    /// A Cockpit started to redo the turn its predecessor was cut in (SPEC-688 SCF-001).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    redoes: bool,
    /// Sealed host token, lowercase hex.
    token: String,
}

/// What sets one shell apart from another when it is built; the rest of a [`ShellRuntime`]
/// starts empty.
struct ShellSeed {
    id: String,
    kind: ShellKind,
    /// A Superagent chat's id (SPEC-708): the shell is a Global Superagent session.
    chat: Option<String>,
    sandbox: SandboxId,
    creator: UserId,
    task: Option<TaskId>,
    folder: PathBuf,
    name: String,
    created_at: Timestamp,
    seq: u64,
    run_dir: PathBuf,
    token: [u8; 32],
}

impl ShellRuntime {
    /// A shell's runtime before it is attached: no viewers since `now`, no writer, no Cockpit
    /// state.
    fn new(seed: ShellSeed, now: Timestamp) -> Self {
        Self {
            id: seed.id,
            kind: seed.kind,
            resumed: OnceLock::new(),
            redoes: AtomicBool::new(false),
            account: OnceLock::new(),
            model: OnceLock::new(),
            switching: AtomicBool::new(false),
            limit_handled_ms: AtomicI64::new(0),
            launch: OnceLock::new(),
            refresh: AtomicU8::new(crate::cockpit::REFRESH_NONE),
            global: seed.chat.is_some(),
            chat: seed.chat,
            turn_open: AtomicBool::new(true),
            sandbox: seed.sandbox,
            creator: seed.creator,
            task: seed.task,
            folder: seed.folder,
            name: Mutex::new(seed.name),
            created_at: seed.created_at,
            seq: seed.seq,
            run_dir: seed.run_dir,
            token: seed.token,
            hub: Hub::new(DEFAULT_SIZE.0, DEFAULT_SIZE.1),
            scrub: crate::vault::TerminalScrub::default(),
            writer: tokio::sync::Mutex::new(None),
            ended: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            ended_tx: watch::channel(false).0,
            idle_since_ms: AtomicI64::new(now.0),
            key_seq: AtomicU64::new(0),
            typed_seq: AtomicU64::new(0),
            typed_ms: AtomicI64::new(0),
            emptied_seq: AtomicU64::new(0),
            key_state: Mutex::new(crate::cockpit::KeyState::default()),
            last_key_ms: AtomicI64::new(0),
            draft_saved_ms: AtomicI64::new(0),
            check_typed_ms: AtomicI64::new(0),
            let_go: AtomicBool::new(false),
            pump: Mutex::new(None),
            watch: Mutex::new(None),
            child_pid: AtomicU32::new(0),
            strays_seen: Mutex::new(HashMap::new()),
            link: AtomicU8::new(crate::cockpit::LINK_UNKNOWN),
            link_lost_ms: AtomicI64::new(0),
            link_failures: AtomicU32::new(0),
        }
    }

    /// The first sighting the Cockpit kept for this process identity (SPEC-355).
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn stray_seen_at(&self, pid: u32, started: u64) -> Option<i64> {
        self.strays_seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(pid, started))
            .copied()
    }

    /// Shell id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Owning sandbox (a Global Superagent's host).
    #[must_use]
    pub fn sandbox(&self) -> &SandboxId {
        &self.sandbox
    }

    /// Whether it is its person's Global Superagent (SPEC-427).
    #[must_use]
    pub fn is_global_superagent(&self) -> bool {
        self.kind == ShellKind::Cockpit && self.global
    }

    /// Where a Cockpit sits: its sandbox, or its chat (SPEC-708).
    pub(crate) fn seat(&self) -> Seat {
        if let Some(chat) = &self.chat {
            Seat::Chat(chat.clone())
        } else {
            Seat::Sandbox(self.sandbox.clone())
        }
    }

    /// When this shell started (ms), for a Cockpit the start of its process.
    pub(crate) fn started_ms(&self) -> i64 {
        self.created_at.0
    }

    /// The user who opened the shell.
    #[must_use]
    pub fn creator(&self) -> &UserId {
        &self.creator
    }

    /// Display name.
    #[must_use]
    pub fn name(&self) -> String {
        self.name.lock().map(|n| n.clone()).unwrap_or_default()
    }

    /// Whether the shell has ended.
    #[must_use]
    pub fn has_ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    /// The Cockpit's bearer for the Yulius MCP server (SPEC-037 MGT-005): `ck_` and the SHA-256
    /// of a fixed label and the host token. The host token is persisted with the shell, so the
    /// bearer survives a server restart with its Cockpit; the hash reveals nothing about it.
    /// A Global Superagent's is `gs_` of another label (SPEC-427 GSA-003).
    pub(crate) fn cockpit_token(&self, crypto: &dyn crate::ports::Crypto) -> String {
        let (prefix, label) = if self.global {
            (GLOBAL_TOKEN_PREFIX, GLOBAL_TOKEN_LABEL)
        } else {
            (COCKPIT_TOKEN_PREFIX, COCKPIT_TOKEN_LABEL)
        };
        let mut data = label.to_vec();
        data.extend_from_slice(&self.token);
        format!("{prefix}{}", crypto.sha256_hex(&data))
    }

    /// Tells the shell's viewers something (a short line beside the terminal).
    pub(crate) fn notice(&self, text: &str) {
        self.hub.notice(text);
    }

    /// Becomes `true` when the shell has ended.
    pub(crate) fn ended_signal(&self) -> watch::Receiver<bool> {
        self.ended_tx.subscribe()
    }

    /// Listed and attachable: not ended and not being closed.
    pub(crate) fn is_live(&self) -> bool {
        !self.has_ended() && !self.closing.load(Ordering::SeqCst)
    }

    /// Why nothing can be written to the shell's terminal: the shell has ended, or its
    /// connection was let go of and is being made anew (SPEC-688 SCF-005).
    fn no_terminal(&self) -> AppError {
        AppError::Conflict(if self.has_ended() {
            "the shell has ended".into()
        } else {
            "the shell's terminal is reconnecting: try again in a moment".into()
        })
    }

    pub(crate) fn info(&self) -> ShellInfo {
        ShellInfo {
            id: self.id.clone(),
            name: self.name(),
            task_id: self.task.as_ref().map(|t| t.as_str().to_owned()),
            folder: self.folder.to_string_lossy().into_owned(),
            created_at: self.created_at,
        }
    }

    /// Visible screen text (diagnostics and tests).
    #[must_use]
    pub fn screen_text(&self) -> String {
        self.hub.screen_text()
    }

    /// Connected viewers.
    #[must_use]
    pub fn viewer_count(&self) -> u64 {
        self.hub.viewer_count()
    }
}

/// An attached shell viewer; dropping it detaches (and starts the idle timer when it was the
/// last viewer).
pub struct ShellAttach {
    /// Shell id.
    pub shell_id: String,
    /// Snapshot + live frames.
    pub subscription: Subscription,
    runtime: Arc<ShellRuntime>,
    clock: Arc<dyn Clock>,
    /// Confirmed write access, so a keystroke does not wait for a check (SPEC-118).
    grant: Arc<WriteGrant>,
}

impl ShellAttach {
    /// PTY size (cols, rows).
    #[must_use]
    pub fn size(&self) -> (u16, u16) {
        self.runtime.hub.size()
    }

    /// Whether the shell has ended.
    #[must_use]
    pub fn has_ended(&self) -> bool {
        self.runtime.has_ended()
    }
}

impl Drop for ShellAttach {
    fn drop(&mut self) {
        self.runtime.hub.unsubscribe();
        if self.runtime.hub.viewer_count() == 0 {
            self.runtime
                .idle_since_ms
                .store(self.clock.now().0, Ordering::SeqCst);
        }
    }
}

/// Background reaper of idle shells and browsers; aborted on drop.
pub struct WorkspaceReaper {
    task: JoinHandle<()>,
}

impl Drop for WorkspaceReaper {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn shell_dir_root(data_dir: &Path) -> PathBuf {
    data_dir.join("shells")
}

/// A viewer's terminal size, kept within what a PTY is given: 10 to 1000 columns, 5 to 1000 rows.
fn shell_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(10, 1000), rows.clamp(5, 1000))
}

pub(crate) fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| {
            text.get(i..i + 2)
                .and_then(|b| u8::from_str_radix(b, 16).ok())
        })
        .collect()
}

/// A valid shell name: trimmed, 1..=[`MAX_SHELL_NAME_CHARS`] characters, no control characters.
fn clean_name(name: &str) -> AppResult<String> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_SHELL_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(AppError::Invalid(format!(
            "a shell name has 1 to {MAX_SHELL_NAME_CHARS} characters and no control characters"
        )));
    }
    Ok(name.to_owned())
}

/// Writes `shell.json` through a temporary file, an fsync and a rename (SPEC-002 §4), 0600.
fn write_shell_file(run_dir: &Path, file: &ShellFile) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let bytes = serde_json::to_vec(file).map_err(std::io::Error::other)?;
    let tmp = run_dir.join(format!("{SHELL_FILE}.tmp"));
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    out.write_all(&bytes)?;
    out.sync_all()?;
    std::fs::rename(&tmp, run_dir.join(SHELL_FILE))
}

impl App {
    /// Configures the login shell for sandbox shells (composition and tests); the first call
    /// wins. Returns whether it was applied.
    pub fn set_shell_program(&self, program: PathBuf) -> bool {
        self.shells.program.set(program).is_ok()
    }

    /// The configured shell, else `$SHELL` when it is an absolute executable, else
    /// `/bin/bash`, else `/bin/sh`.
    #[must_use]
    pub fn shell_program(&self) -> PathBuf {
        if let Some(program) = self.shells.program.get() {
            return program.clone();
        }
        if let Some(shell) = std::env::var_os("SHELL").map(PathBuf::from)
            && shell.is_absolute()
            && is_executable(&shell)
        {
            return shell;
        }
        ["/bin/bash", "/bin/sh"]
            .into_iter()
            .map(PathBuf::from)
            .find(|candidate| is_executable(candidate))
            .unwrap_or_else(|| PathBuf::from("/bin/sh"))
    }

    pub(crate) fn shell(&self, id: &str) -> Option<Arc<ShellRuntime>> {
        self.shells
            .shells
            .lock()
            .ok()
            .and_then(|map| map.get(id).cloned())
            .filter(|shell| shell.is_live())
    }

    /// Every live Cockpit of the instance.
    pub(crate) fn live_cockpits(&self) -> Vec<Arc<ShellRuntime>> {
        self.shells
            .shells
            .lock()
            .map(|map| {
                map.values()
                    .filter(|shell| shell.kind == ShellKind::Cockpit && shell.is_live())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Live shells of a sandbox (every user's; diagnostics and tests).
    #[must_use]
    pub fn sandbox_shells(&self, sandbox: &SandboxId) -> Vec<Arc<ShellRuntime>> {
        self.shells
            .shells
            .lock()
            .map(|map| {
                map.values()
                    .filter(|shell| &shell.sandbox == sandbox && shell.is_live())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The live shells and Cockpits of `sandbox` that one of `users` started (a playground's
    /// guests, whose work ends with their link, SPEC-410).
    pub(crate) fn shells_created_by(
        &self,
        sandbox: &SandboxId,
        users: &[UserId],
    ) -> Vec<Arc<ShellRuntime>> {
        self.sandbox_shells(sandbox)
            .into_iter()
            .filter(|shell| users.contains(&shell.creator))
            .collect()
    }

    /// The caller's live shells in `sandbox`, oldest first.
    fn own_shells(&self, user: &UserId, sandbox: &SandboxId) -> Vec<Arc<ShellRuntime>> {
        let mut own: Vec<Arc<ShellRuntime>> = self
            .sandbox_shells(sandbox)
            .into_iter()
            .filter(|shell| &shell.creator == user && shell.kind == ShellKind::Terminal)
            .collect();
        own.sort_by(|a, b| (a.created_at, a.seq, &a.id).cmp(&(b.created_at, b.seq, &b.id)));
        own
    }

    /// The caller's live terminal `id` of `sandbox` (write access required); never their
    /// Cockpit, which cannot be renamed or closed (SPEC-021 CKP-004).
    ///
    /// # Errors
    /// `NotFound` for unknown, ended or closing shells, Cockpits, other users' shells and shells
    /// of another sandbox; access errors.
    pub(crate) async fn own_shell(
        &self,
        ctx: &AuthContext,
        sandbox: &str,
        id: &str,
    ) -> AppResult<Arc<ShellRuntime>> {
        self.own_shell_of(ctx, sandbox, id, Some(ShellKind::Terminal))
            .await
    }

    /// The caller's live shell `id` of `sandbox`, of `kind` when given (write access required).
    ///
    /// # Errors
    /// As [`Self::own_shell`].
    pub(crate) async fn own_shell_of(
        &self,
        ctx: &AuthContext,
        sandbox: &str,
        id: &str,
        kind: Option<ShellKind>,
    ) -> AppResult<Arc<ShellRuntime>> {
        let sandbox_id = SandboxId::parse(sandbox).map_err(|_| AppError::NotFound)?;
        self.require_for(ctx, &sandbox_id, Action::Work).await?;
        self.shell(id)
            .filter(|shell| {
                shell.creator == ctx.user.id
                    && shell.sandbox == sandbox_id
                    && kind.is_none_or(|kind| shell.kind == kind)
            })
            .ok_or(AppError::NotFound)
    }

    /// The environment of a terminal or Cockpit starting in `cwd`: the user's own, the
    /// sandbox's ports, and its CPU and memory budget with the repository's `[resources.env]`
    /// there (SPEC-082 RES-005).
    pub(crate) fn shell_env(
        &self,
        sandbox: &SandboxRecord,
        space: &UserSpace,
        program: &Path,
        cwd: &Path,
    ) -> Vec<(String, String)> {
        let mut env = space.env.clone();
        env.extend([
            ("SHELL".into(), program.to_string_lossy().into_owned()),
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
            ("LANG".into(), "C.UTF-8".into()),
            ("YULIUS_PORT_BASE".into(), sandbox.port_base.to_string()),
            ("YULIUS_PORT_COUNT".into(), sandbox.port_count.to_string()),
            ("PORT".into(), sandbox.port_base.to_string()),
            ("YULIUS_SANDBOX".into(), sandbox.slug.clone()),
            // bash tells the terminal its working directory at every prompt (OSC 7), so paths
            // printed after a `cd` still link to the right files (F 2026-10-10). Other shells
            // ignore it; a user's own PROMPT_COMMAND replaces it.
            ("PROMPT_COMMAND".into(), OSC7_PROMPT_COMMAND.into()),
        ]);
        // A project whose Vidoc scans a person switched off, or Vidoc off for the instance: a
        // scan here says "disabled" too (SPEC-338 VOF-002, SPEC-356 VIO-002).
        if !self.vidoc_scans_on(sandbox) {
            env.push(("YULIUS_VIDOC".into(), "off".into()));
        }
        // Where its switch is, for a scan whose key fails to point to (SPEC-359 VSB-006).
        env.extend(self.vidoc_switch_env(sandbox));
        env.extend(self.agent_resource_env(cwd));
        env
    }

    /// The caller's live shells in a sandbox, oldest first (write access; UI-016: only their
    /// own, never another user's or another sandbox's).
    ///
    /// # Errors
    /// `NotFound`/`Forbidden` without write access.
    pub async fn shell_list(&self, ctx: &AuthContext, sandbox: &str) -> AppResult<Vec<ShellInfo>> {
        let sandbox_id = SandboxId::parse(sandbox).map_err(|_| AppError::NotFound)?;
        self.require_for(ctx, &sandbox_id, Action::Work).await?;
        Ok(self
            .own_shells(&ctx.user.id, &sandbox_id)
            .iter()
            .map(|shell| shell.info())
            .collect())
    }

    /// Opens a sandbox shell for a write user in the sandbox repository or the worktree of
    /// `task` (a task of that sandbox), named `name` or "Terminal N" (the lowest number free
    /// among the caller's shells there).
    ///
    /// # Errors
    /// `NotFound`/`Forbidden` without write access or for foreign tasks, `Invalid` for a bad
    /// name, `Conflict` when the folder does not exist yet, `Capacity` beyond
    /// [`MAX_SHELLS_PER_SANDBOX`], `Upstream` when the session host cannot start the shell.
    pub async fn shell_create(
        self: &Arc<Self>,
        ctx: &AuthContext,
        sandbox: &str,
        task: Option<&str>,
        name: Option<&str>,
    ) -> AppResult<ShellInfo> {
        let sandbox_id = SandboxId::parse(sandbox).map_err(|_| AppError::NotFound)?;
        let (record, _) = self.require_for(ctx, &sandbox_id, Action::Work).await?;
        let name = name.map(clean_name).transpose()?;
        let (cwd, task_id) = match task {
            Some(task) => (
                self.sandbox_worktree(&record, task, Some(ctx)).await?,
                Some(TaskId::parse(task).map_err(|_| AppError::NotFound)?),
            ),
            None => {
                let repo = self.sandbox_repo(&record.id);
                if !repo.is_dir() {
                    return Err(AppError::Conflict(
                        "the sandbox repository is not cloned yet".into(),
                    ));
                }
                (repo, None)
            }
        };
        let id = self.new_shell_id();
        let runtime = {
            let mut map = self.shells.shells.lock().map_err(AppError::internal)?;
            let own: Vec<String> = map
                .values()
                .filter(|shell| {
                    shell.sandbox == record.id
                        && shell.creator == ctx.user.id
                        && shell.kind == ShellKind::Terminal
                        && shell.is_live()
                })
                .map(|shell| shell.name())
                .collect();
            if own.len() >= MAX_SHELLS_PER_SANDBOX {
                return Err(AppError::Capacity(format!(
                    "at most {MAX_SHELLS_PER_SANDBOX} terminals per sandbox; close one first"
                )));
            }
            let name = name.unwrap_or_else(|| {
                (1..)
                    .map(|n| format!("Terminal {n}"))
                    .find(|candidate| !own.contains(candidate))
                    .unwrap_or_else(|| "Terminal".into())
            });
            let runtime = self.new_shell_runtime(
                &id,
                ShellKind::Terminal,
                &record.id,
                &ctx.user.id,
                task_id,
                &cwd,
                name,
                None,
            );
            map.insert(id.clone(), Arc::clone(&runtime));
            runtime
        };
        // Detached from the request: a client that goes away mid-start leaves the terminal live
        // or discarded, never registered without a process (SPEC-077 DRS-002).
        let app = Arc::clone(self);
        let ctx = ctx.clone();
        Self::run_detached(async move { app.start_shell(&ctx, &record, &runtime, &cwd).await })
            .await
    }

    /// Runs `start` to its end even when the request awaiting it is dropped (its client went
    /// away): the shell it starts ends registered or discarded, never half started (SPEC-077,
    /// ADR-0053).
    pub(crate) async fn run_detached<T: Send + 'static>(
        start: impl Future<Output = AppResult<T>> + Send + 'static,
    ) -> AppResult<T> {
        tokio::spawn(start).await.map_err(AppError::internal)?
    }

    /// Launches a registered terminal and starts its pump, or discards it.
    async fn start_shell(
        self: &Arc<Self>,
        ctx: &AuthContext,
        record: &SandboxRecord,
        runtime: &Arc<ShellRuntime>,
        cwd: &Path,
    ) -> AppResult<ShellInfo> {
        let launched = match self.isolation_join(record).await {
            Ok(joined) => {
                let (join, lease) = joined.unzip();
                match self.user_space(&ctx.user, record, join) {
                    Ok(space) => {
                        let launched = self.launch_shell(record, &space, runtime, cwd).await;
                        drop(lease);
                        match launched {
                            Ok(reader) => self.save_shell(runtime).map(|()| reader),
                            Err(err) => Err(err),
                        }
                    }
                    Err(err) => Err(err),
                }
            }
            Err(err) => Err(err),
        };
        match launched {
            Ok(reader) => {
                self.start_pump(runtime, reader);
                tracing::info!(shell = %runtime.id, sandbox = %record.slug, user = %ctx.user.id, "sandbox shell started");
                self.end_if_removed(runtime);
                Ok(runtime.info())
            }
            Err(err) => {
                self.discard_shell(runtime);
                Err(err)
            }
        }
    }

    /// Renames one of the caller's shells.
    ///
    /// # Errors
    /// `NotFound` for unknown, ended or closing shells, other users' shells and shells of
    /// another sandbox; access errors; `Invalid` for a bad name; `Internal` when the record
    /// cannot be written.
    pub async fn shell_rename(
        &self,
        ctx: &AuthContext,
        sandbox: &str,
        id: &str,
        name: &str,
    ) -> AppResult<ShellInfo> {
        let name = clean_name(name)?;
        let shell = self.own_shell(ctx, sandbox, id).await?;
        let previous = {
            let mut current = shell.name.lock().map_err(AppError::internal)?;
            std::mem::replace(&mut *current, name)
        };
        if let Err(err) = self.save_shell(&shell) {
            if let Ok(mut current) = shell.name.lock() {
                *current = previous;
            }
            return Err(err);
        }
        Ok(shell.info())
    }

    /// Closes one of the caller's shells: it disappears from the list at once and its process
    /// is ended in the background (Ctrl-C, SIGTERM, then SIGKILL; the host is terminated if it
    /// does not exit).
    ///
    /// # Errors
    /// `NotFound` for unknown, ended or closing shells, other users' shells and shells of
    /// another sandbox; access errors.
    pub async fn shell_close(
        self: &Arc<Self>,
        ctx: &AuthContext,
        sandbox: &str,
        id: &str,
    ) -> AppResult<()> {
        let shell = self.own_shell(ctx, sandbox, id).await?;
        if shell.closing.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        // Viewers learn at once; the exit frame follows when the process is gone.
        shell.hub.notice("Closing this terminal…");
        let app = Arc::clone(self);
        tokio::spawn(async move {
            app.end_shells(&[shell]).await;
        });
        Ok(())
    }

    /// Writes the shell's record for a later server process (see the module docs).
    pub(crate) fn save_shell(&self, runtime: &ShellRuntime) -> AppResult<()> {
        let sealed = self.deps.crypto.seal(&runtime.token)?;
        let file = ShellFile {
            version: if runtime.global {
                GLOBAL_SHELL_FILE_VERSION
            } else {
                SHELL_FILE_VERSION
            },
            id: runtime.id.clone(),
            sandbox: runtime.sandbox.as_str().to_owned(),
            creator: runtime.creator.as_str().to_owned(),
            task: runtime.task.as_ref().map(|t| t.as_str().to_owned()),
            name: runtime.name(),
            created_at: runtime.created_at.0,
            seq: runtime.seq,
            kind: runtime.kind,
            account: runtime.account.get().map(|a| a.as_str().to_owned()),
            model: runtime.model.get().cloned(),
            limit_handled_at: Some(runtime.limit_handled_ms.load(Ordering::SeqCst))
                .filter(|ms| *ms > 0),
            launch: runtime.launch.get().cloned(),
            draft_typed_at: yulius_domain::agent_cli::is_draft(
                i64::try_from(runtime.typed_seq.load(Ordering::SeqCst)).unwrap_or(i64::MAX),
                i64::try_from(runtime.emptied_seq.load(Ordering::SeqCst)).unwrap_or(i64::MAX),
            )
            .then(|| runtime.typed_ms.load(Ordering::SeqCst)),
            global: runtime.global,
            chat: runtime.chat.clone(),
            redoes: runtime.redoes.load(Ordering::SeqCst),
            token: hex_token(&sealed.0),
        };
        write_shell_file(&runtime.run_dir, &file).map_err(AppError::internal)
    }

    /// A new random shell id (16 hex digits).
    pub(crate) fn new_shell_id(&self) -> String {
        let random = self.deps.crypto.random_bytes();
        hex_token(random.get(..8).unwrap_or(&random))
    }

    /// A shell runtime not started yet (the caller registers it, then spawns it).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_shell_runtime(
        &self,
        id: &str,
        kind: ShellKind,
        sandbox: &SandboxId,
        creator: &UserId,
        task: Option<TaskId>,
        cwd: &Path,
        name: String,
        chat: Option<String>,
    ) -> Arc<ShellRuntime> {
        Arc::new(ShellRuntime::new(
            ShellSeed {
                id: id.to_owned(),
                kind,
                chat,
                sandbox: sandbox.clone(),
                creator: creator.clone(),
                task,
                folder: named_folder(&self.sandbox_dir(sandbox), cwd),
                name,
                created_at: self.now(),
                seq: self.shells.next_seq.fetch_add(1, Ordering::SeqCst),
                run_dir: shell_dir_root(&self.config.data_dir).join(id),
                token: self.deps.crypto.random_bytes(),
            },
            self.now(),
        ))
    }

    /// Registers a started shell (a Cockpit; terminals register under the creation check).
    pub(crate) fn register_shell(&self, runtime: &Arc<ShellRuntime>) -> AppResult<()> {
        self.shells
            .shells
            .lock()
            .map_err(AppError::internal)?
            .insert(runtime.id.clone(), Arc::clone(runtime));
        Ok(())
    }

    /// Forgets a shell that failed to start and removes whatever it left.
    pub(crate) fn discard_shell(&self, runtime: &ShellRuntime) {
        runtime.ended.store(true, Ordering::SeqCst);
        if let Ok(mut map) = self.shells.shells.lock() {
            map.remove(&runtime.id);
        }
        let _ = self.deps.session_host.terminate(&runtime.run_dir);
        let _ = std::fs::remove_dir_all(&runtime.run_dir);
    }

    async fn launch_shell(
        &self,
        record: &SandboxRecord,
        space: &UserSpace,
        runtime: &ShellRuntime,
        cwd: &Path,
    ) -> AppResult<Box<dyn RunReader>> {
        let program = self.shell_program();
        let plan = LaunchPlan {
            argv: vec![program.to_string_lossy().into_owned(), "-l".into()],
            cwd: cwd.to_path_buf(),
            env: self.shell_env(record, space, &program, cwd),
            secret_env: Vec::new(),
            files: Vec::new(),
            containment: space.containment.clone(),
        };
        self.spawn_shell(runtime, &plan).await
    }

    /// Starts `plan` in the shell's own run directory and attaches to it.
    pub(crate) async fn spawn_shell(
        &self,
        runtime: &ShellRuntime,
        plan: &LaunchPlan,
    ) -> AppResult<Box<dyn RunReader>> {
        std::fs::create_dir_all(&runtime.run_dir).map_err(AppError::internal)?;
        let _ = std::fs::set_permissions(&runtime.run_dir, std::fs::Permissions::from_mode(0o700));
        let host = &self.deps.session_host;
        host.spawn(
            &runtime.run_dir,
            &runtime.id,
            &runtime.id,
            plan,
            &runtime.token,
            DEFAULT_SIZE,
        )
        .await?;
        self.attach_shell(runtime).await
    }

    /// A whole screen of the shell as viewers see it: a Cockpit's redacted of agent secrets
    /// (SPEC-147 SAM-004), a terminal's as it is.
    async fn shell_screen(&self, runtime: &ShellRuntime, bytes: &[u8]) -> Vec<u8> {
        if runtime.kind == ShellKind::Cockpit {
            self.terminal_snapshot(&runtime.scrub, &runtime.sandbox, bytes)
                .await
        } else {
            bytes.to_vec()
        }
    }

    /// Connects to the shell's host and loads its screen into the hub.
    async fn attach_shell(&self, runtime: &ShellRuntime) -> AppResult<Box<dyn RunReader>> {
        let attached = self
            .deps
            .session_host
            .attach(&runtime.run_dir, &runtime.token)
            .await?;
        let welcome = attached.welcome;
        runtime.child_pid.store(welcome.child_pid, Ordering::SeqCst);
        let screen = self
            .shell_screen(runtime, welcome.snapshot.as_deref().unwrap_or_default())
            .await;
        runtime
            .hub
            .reset(welcome.seq, &screen, welcome.cols, welcome.rows);
        *runtime.writer.lock().await = Some(attached.writer);
        Ok(attached.reader)
    }

    pub(crate) fn start_pump(
        self: &Arc<Self>,
        runtime: &Arc<ShellRuntime>,
        reader: Box<dyn RunReader>,
    ) {
        let app = Arc::clone(self);
        let shell = Arc::clone(runtime);
        let task = tokio::spawn(async move { app.pump_shell(shell, reader).await });
        if let Ok(mut pump) = runtime.pump.lock() {
            *pump = Some(task);
        }
    }

    async fn pump_shell(
        self: Arc<Self>,
        runtime: Arc<ShellRuntime>,
        mut reader: Box<dyn RunReader>,
    ) {
        let mut reattaches = 0;
        let exit = loop {
            match reader.next().await {
                Ok(Some(RunEvent::Output { seq, bytes })) if runtime.kind == ShellKind::Cockpit => {
                    let shell = Arc::clone(&runtime);
                    self.scrub_output(
                        &runtime.scrub,
                        &runtime.sandbox,
                        seq,
                        &bytes,
                        move |seq, out, _tail| {
                            shell.hub.output(seq, out);
                        },
                    )
                    .await;
                }
                Ok(Some(RunEvent::Output { seq, bytes })) => runtime.hub.output(seq, &bytes),
                Ok(Some(RunEvent::Snapshot { seq, bytes })) => {
                    let (cols, rows) = runtime.hub.size();
                    let screen = self.shell_screen(&runtime, &bytes).await;
                    runtime.hub.reset(seq, &screen, cols, rows);
                }
                Ok(Some(RunEvent::Exit(exit))) => break Some(exit),
                Ok(None) | Err(_) => {
                    // A connection Yulius let go of itself is not a lost one: connecting
                    // anew for it spends none of the shell's reattaches (SPEC-688 SCF-005).
                    let let_go = runtime.let_go.swap(false, Ordering::SeqCst);
                    if (let_go || reattaches < REATTACH_ATTEMPTS) && !runtime.has_ended() {
                        if !let_go {
                            reattaches += 1;
                        }
                        let wait = 200 * u64::from(reattaches.max(1));
                        tokio::time::sleep(Duration::from_millis(wait)).await;
                        if let Ok(again) = self.attach_shell(&runtime).await {
                            reader = again;
                        }
                        continue;
                    }
                    break match self.deps.session_host.inspect(&runtime.run_dir) {
                        RunInspection::Exited(exit) => Some(exit),
                        // Its host or its process lives on: ended only once they are gone
                        // (SPEC-146 SHE-001).
                        RunInspection::Recorded {
                            host_alive,
                            child_alive,
                            ..
                        } if host_alive || child_alive => {
                            if let Err(err) = self.deps.session_host.terminate(&runtime.run_dir) {
                                self.keep_unended(&runtime, &err);
                                return;
                            }
                            None
                        }
                        _ => None,
                    };
                }
            }
        };
        self.finish_shell(&runtime, exit).await;
    }

    /// Marks a shell ended exactly once: tells viewers, forgets it and removes its run
    /// directory.
    async fn finish_shell(&self, runtime: &ShellRuntime, exit: Option<RunExit>) {
        // Before the shell reads as ended: a Cockpit opened again right after a failed resume
        // must see it, not resume the same conversation (it did on the fast VM, F 2026-10-13).
        // Recording twice is harmless.
        let switching = runtime.switching.load(Ordering::SeqCst);
        if !switching {
            self.note_cockpit_exit(runtime, exit.and_then(|e| e.code));
        }
        if runtime.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        *runtime.writer.lock().await = None;
        let status = if switching { SWITCHED_STATUS } else { "closed" };
        runtime.hub.exit(status, exit.and_then(|e| e.code));
        runtime.ended_tx.send_replace(true);
        if let Ok(mut map) = self.shells.shells.lock() {
            map.remove(&runtime.id);
        }
        let _ = std::fs::remove_dir_all(&runtime.run_dir);
        self.remove_shell_attachments(&runtime.sandbox, &runtime.id)
            .await;
        tracing::info!(shell = %runtime.id, sandbox = %runtime.sandbox, code = ?exit.and_then(|e| e.code), "sandbox shell ended");
    }

    /// Asks a shell to exit; the host escalates to signals after a grace period.
    async fn request_shell_exit(runtime: &ShellRuntime) {
        if let Some(writer) = runtime.writer.lock().await.as_mut() {
            let _ = writer.shutdown(SHUTDOWN_GRACE_MS).await;
        }
    }

    /// Waits until `deadline` for a shell's exit, then terminates its host and records the end
    /// (a timeout is not proof of exit, so the host is killed rather than forgotten). Returns
    /// whether the shell ended: when its host cannot be terminated it stays live, as a task run
    /// does (SPEC-146 SHE-001, ADR-0050): registered with its run directory, listed and closable
    /// again, its viewers told.
    async fn await_shell_exit(
        &self,
        runtime: &ShellRuntime,
        deadline: tokio::time::Instant,
    ) -> bool {
        let mut ended = runtime.ended_tx.subscribe();
        let exited = tokio::time::timeout_at(deadline, ended.wait_for(|ended| *ended))
            .await
            .is_ok_and(|result| result.is_ok());
        if exited {
            return true;
        }
        tracing::warn!(shell = %runtime.id, "shell did not exit after shutdown; terminating its host");
        match self.deps.session_host.terminate(&runtime.run_dir) {
            Ok(()) => {
                self.finish_shell(runtime, None).await;
                true
            }
            // It exited meanwhile: its pump recorded the end.
            Err(_) if runtime.has_ended() => true,
            Err(err) => {
                self.keep_unended(runtime, &err);
                false
            }
        }
    }

    /// A shell whose host or process could not be terminated stays live (SPEC-146 SHE-001):
    /// registered with its run directory, listed and closable again, its viewers told.
    fn keep_unended(&self, runtime: &ShellRuntime, err: &AppError) {
        tracing::error!(shell = %runtime.id, sandbox = %runtime.sandbox, error = %err, "the shell's host could not be terminated; it stays live");
        runtime.closing.store(false, Ordering::SeqCst);
        // A Superagent's move says so itself, once it decided (SPEC-146 SHE-002).
        match runtime.kind {
            ShellKind::Terminal => runtime.hub.notice(TERMINAL_NOT_ENDED),
            ShellKind::Cockpit if runtime.switching.load(Ordering::SeqCst) => {}
            ShellKind::Cockpit => runtime.hub.notice(COCKPIT_NOT_ENDED),
        }
    }

    /// Ends a shell that just started, in the background, when its sandbox was removed meanwhile
    /// (SPEC-206): the removal ended the shells registered before it was recorded, and this one
    /// registered first and reads the removal after, so one of the two ends it.
    pub(crate) fn end_if_removed(self: &Arc<Self>, runtime: &Arc<ShellRuntime>) {
        let app = Arc::clone(self);
        let shell = Arc::clone(runtime);
        tokio::spawn(async move {
            if app.sandbox_removed(&shell.sandbox).await {
                tracing::info!(shell = %shell.id, sandbox = %shell.sandbox, "ending a shell of a removed sandbox");
                app.end_shells(&[shell]).await;
            }
        });
    }

    /// Ends shells: every shell is asked first, then all are awaited against one deadline.
    /// Returns whether every one ended (see [`Self::await_shell_exit`]).
    pub(crate) async fn end_shells(&self, shells: &[Arc<ShellRuntime>]) -> bool {
        for shell in shells {
            Self::request_shell_exit(shell).await;
        }
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(self.config.shell_exit_ms);
        let mut all = true;
        for shell in shells {
            all &= self.await_shell_exit(shell, deadline).await;
        }
        all
    }

    /// Attaches a viewer to a shell: only its creator, while they keep write access to the
    /// shell's sandbox (UI-016). `size` (cols, rows), the viewer's terminal, is applied before
    /// the viewer's snapshot is taken.
    ///
    /// # Errors
    /// `NotFound` for unknown, ended or closing shells, other users' shells and invisible
    /// sandboxes, `Forbidden` for read users, `Capacity` beyond [`MAX_SHELL_VIEWERS`].
    pub async fn shell_open(
        &self,
        ctx: &AuthContext,
        shell_id: &str,
        size: Option<(u16, u16)>,
    ) -> AppResult<ShellAttach> {
        // Read before the checks below: a change of access while they run checks the first input.
        let epoch = self.deps.store.access_epoch();
        let checked_at = self.now().0;
        let runtime = self
            .shell(shell_id)
            .filter(|shell| shell.creator == ctx.user.id)
            .ok_or(AppError::NotFound)?;
        self.require_for(ctx, &runtime.sandbox, Action::Work)
            .await?;
        // A chat's session: its chat not archived, its origin still in sight (SPEC-708 CHT-005).
        self.runtime_chat(&ctx.user, &runtime).await?;
        if !self.owns_shell_task(ctx, &runtime).await {
            return Err(AppError::Forbidden(
                "the shell's task now belongs to someone else (SPEC-070)".into(),
            ));
        }
        if runtime.hub.viewer_count() >= MAX_SHELL_VIEWERS {
            return Err(AppError::Capacity("too many viewers on this shell".into()));
        }
        if let Some((cols, rows)) = size {
            // A failed resize leaves the shell at its size; the viewer still attaches.
            let _ = Self::resize_shell(&runtime, cols, rows).await;
        }
        let subscription = runtime.hub.subscribe();
        // The checks above are `shell_allowed`'s: they confirm this viewer's grant.
        let grant = Arc::new(WriteGrant::default());
        grant.settle(epoch, checked_at, true);
        Ok(ShellAttach {
            shell_id: runtime.id.clone(),
            subscription,
            runtime,
            clock: Arc::clone(&self.deps.clock),
            grant,
        })
    }

    /// The periodic re-check of a shell's viewer, to run beside its loop (it may wait for the
    /// database and GitHub; SPEC-118 KEY-005): `None` while the viewer may still use the shell,
    /// else why not.
    pub fn shell_recheck(
        self: &Arc<Self>,
        ctx: &AuthContext,
        attach: &ShellAttach,
    ) -> impl std::future::Future<Output = Option<&'static str>> + Send + 'static {
        let (app, ctx, runtime) = (Arc::clone(self), ctx.clone(), Arc::clone(&attach.runtime));
        async move {
            if !app.still_signed_in(&ctx).await {
                Some("signed out")
            } else if !app.shell_allowed(&ctx, &runtime).await {
                Some("access revoked")
            } else {
                None
            }
        }
    }

    /// Whether the viewer may still use the shell (checked periodically, and before input when
    /// access changed: [`Self::shell_may_write`]).
    async fn shell_allowed(&self, ctx: &AuthContext, runtime: &ShellRuntime) -> bool {
        ctx.user.disabled_at.is_none()
            && !runtime.closing.load(Ordering::SeqCst)
            && self
                .require_for(ctx, &runtime.sandbox, Action::Work)
                .await
                .is_ok()
            && self.runtime_chat(&ctx.user, runtime).await.is_ok()
            && self.owns_shell_task(ctx, runtime).await
    }

    /// Whether the viewer may type into the shell now: a closing shell never; otherwise its grant
    /// holds while nothing that decides access changed, so a keystroke waits for neither the
    /// database nor GitHub (SPEC-118 KEY-001).
    async fn shell_may_write(self: &Arc<Self>, ctx: &AuthContext, attach: &ShellAttach) -> bool {
        if ctx.user.disabled_at.is_some() || attach.runtime.closing.load(Ordering::SeqCst) {
            return false;
        }
        let (ctx, runtime) = (ctx.clone(), Arc::clone(&attach.runtime));
        // The full check also reads the user and the session again (the viewer's `ctx` is a copy
        // from when the socket opened).
        self.write_granted(&attach.grant, move |app| async move {
            app.still_signed_in(&ctx).await && app.shell_allowed(&ctx, &runtime).await
        })
        .await
    }

    /// Whether a shell in a task's worktree is still its creator's to use: they must own the
    /// task, whose agent commits and pushes there as its owner (SPEC-070). A shell in the
    /// sandbox repository, or of a task that is gone, has no such condition.
    async fn owns_shell_task(&self, ctx: &AuthContext, runtime: &ShellRuntime) -> bool {
        let Some(task) = runtime.task.as_ref() else {
            return true;
        };
        match self.deps.store.task(task).await {
            Ok(Some(task)) => crate::tasks::owns(&task, &ctx.user.id),
            Ok(None) => true,
            Err(_) => false,
        }
    }

    /// Viewer keyboard input.
    ///
    /// # Errors
    /// `Forbidden` after access was revoked, `Invalid` for oversized frames, `Conflict` once
    /// the shell ended.
    pub async fn shell_input(
        self: &Arc<Self>,
        ctx: &AuthContext,
        attach: &ShellAttach,
        data: &[u8],
    ) -> AppResult<()> {
        if data.len() > MAX_SHELL_INPUT_BYTES {
            return Err(AppError::Invalid("input frame too large".into()));
        }
        if !self.shell_may_write(ctx, attach).await {
            return Err(AppError::Forbidden("write access is required".into()));
        }
        if attach.runtime.kind == ShellKind::Cockpit && crate::terminal::is_typing(data) {
            self.note_cockpit_keys(&attach.runtime, data);
        }
        match attach.runtime.writer.lock().await.as_mut() {
            Some(writer) => writer.input(data).await,
            None => Err(attach.runtime.no_terminal()),
        }
    }

    /// Viewer resize (the last resizing viewer controls the size); the same size again is a
    /// no-op, so a reconnect does not make the shell redraw.
    ///
    /// # Errors
    /// As [`Self::shell_input`].
    pub async fn shell_resize(
        self: &Arc<Self>,
        ctx: &AuthContext,
        attach: &ShellAttach,
        cols: u16,
        rows: u16,
    ) -> AppResult<()> {
        if !self.shell_may_write(ctx, attach).await {
            return Err(AppError::Forbidden("write access is required".into()));
        }
        Self::resize_shell(&attach.runtime, cols, rows).await
    }

    async fn resize_shell(runtime: &ShellRuntime, cols: u16, rows: u16) -> AppResult<()> {
        let (cols, rows) = shell_size(cols, rows);
        if runtime.hub.size() == (cols, rows) {
            return Ok(());
        }
        match runtime.writer.lock().await.as_mut() {
            Some(writer) => writer.resize(cols, rows).await?,
            None => return Err(runtime.no_terminal()),
        }
        runtime.hub.resize(cols, rows);
        Ok(())
    }

    /// Ends shells that have had no viewer for [`SHELL_IDLE_MS`] (by the injected clock);
    /// returns how many were ended.
    pub async fn reap_idle_shells(&self) -> usize {
        let now = self.now().0;
        let idle: Vec<Arc<ShellRuntime>> = self
            .shells
            .shells
            .lock()
            .map(|map| {
                map.values()
                    .filter(|shell| {
                        !shell.has_ended()
                            && shell.hub.viewer_count() == 0
                            && now.saturating_sub(shell.idle_since_ms.load(Ordering::SeqCst))
                                >= SHELL_IDLE_MS
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for shell in &idle {
            tracing::info!(shell = %shell.id, "ending a shell without viewers");
        }
        self.end_shells(&idle).await;
        idle.iter().filter(|shell| shell.has_ended()).count()
    }

    /// Adopts the shells a previous server process left running (their detached hosts survive
    /// a restart): each run directory with a valid record whose sandbox still exists and whose
    /// host accepts the sealed token is registered again with its screen; every other run
    /// directory is ended and removed. Returns (adopted, removed).
    pub async fn adopt_shells(self: &Arc<Self>) -> (usize, usize) {
        let root = shell_dir_root(&self.config.data_dir);
        let Ok(entries) = std::fs::read_dir(&root) else {
            return (0, 0);
        };
        let live: Vec<String> = self
            .shells
            .shells
            .lock()
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default();
        let mut attempts = Vec::new();
        for entry in entries.flatten().take(MAX_ORPHANS) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if live.contains(&name) || !path.is_dir() {
                continue;
            }
            let app = Arc::clone(self);
            attempts.push(tokio::spawn(async move {
                let adopted = matches!(
                    tokio::time::timeout(ADOPT_TIMEOUT, app.adopt_shell(&name, &path)).await,
                    Ok(Ok(()))
                );
                if !adopted {
                    if let RunInspection::Recorded {
                        host_alive: true, ..
                    } = app.deps.session_host.inspect(&path)
                    {
                        let _ = app.deps.session_host.terminate(&path);
                    }
                    let _ = std::fs::remove_dir_all(&path);
                }
                adopted
            }));
        }
        let (mut adopted, mut removed) = (0, 0);
        for attempt in attempts {
            if attempt.await.unwrap_or(false) {
                adopted += 1;
            } else {
                removed += 1;
            }
        }
        (adopted, removed)
    }

    /// The folder an adopted shell started in: its task's worktree, else the repository, with only
    /// the sandbox directory resolved ([`named_folder`]).
    pub(crate) async fn shell_folder(&self, sandbox: &SandboxId, task: Option<&TaskId>) -> PathBuf {
        let worktree = match task {
            Some(task) => self
                .deps
                .store
                .task(task)
                .await
                .ok()
                .flatten()
                .and_then(|t| t.worktree_path)
                .map(PathBuf::from),
            None => None,
        };
        let folder = worktree.unwrap_or_else(|| self.sandbox_repo(sandbox));
        named_folder(&self.sandbox_dir(sandbox), &folder)
    }

    async fn adopt_shell(self: &Arc<Self>, dir_name: &str, run_dir: &Path) -> AppResult<()> {
        let bytes = std::fs::read(run_dir.join(SHELL_FILE)).map_err(AppError::internal)?;
        let file: ShellFile = serde_json::from_slice(&bytes).map_err(AppError::internal)?;
        let known = if file.global {
            (file.version == GLOBAL_SHELL_FILE_VERSION && file.chat.is_some())
                || (file.version == PRE_CHAT_GLOBAL_SHELL_FILE_VERSION && file.chat.is_none())
        } else {
            file.version == SHELL_FILE_VERSION
        };
        if !known || file.id != dir_name {
            return Err(AppError::Invalid("unknown shell record".into()));
        }
        let sandbox = SandboxId::parse(&file.sandbox).map_err(|_| AppError::NotFound)?;
        self.deps
            .store
            .sandbox(&sandbox)
            .await?
            .filter(|s| s.removed_at.is_none())
            .ok_or(AppError::NotFound)?;
        let sealed = hex_decode(&file.token).ok_or(AppError::NotFound)?;
        let token: [u8; 32] = self
            .deps
            .crypto
            .open(&Sealed(sealed))?
            .try_into()
            .map_err(|_| AppError::NotFound)?;
        let task = file
            .task
            .as_deref()
            .map(TaskId::parse)
            .transpose()
            .map_err(|_| AppError::NotFound)?;
        let creator = UserId::parse(&file.creator).map_err(|_| AppError::NotFound)?;
        let global = file.global && file.kind == ShellKind::Cockpit;
        // A chat's folder is its own; one from before chats is its person's Global Superagent
        // chat (SPEC-708 CHT-006). A chat gone or archived meanwhile is not adopted.
        let chat = if global {
            Some(self.adopted_chat(&creator, file.chat.as_deref()).await?)
        } else {
            None
        };
        let folder = if let Some(chat) = &chat {
            named_folder(&self.sandbox_dir(&sandbox), &self.chat_work(&creator, chat))
        } else {
            self.shell_folder(&sandbox, task.as_ref()).await
        };
        // A Cockpit started with another launch than this Yulius serves (an update, or a record
        // from before the digest) starts again once idle (SPEC-186 SAV-006).
        let refresh = if file.kind == ShellKind::Cockpit
            && file.launch.as_deref() != Some(self.cockpit_launch_digest(global).as_str())
        {
            crate::cockpit::REFRESH_DUE
        } else {
            crate::cockpit::REFRESH_NONE
        };
        let mut runtime = ShellRuntime::new(
            ShellSeed {
                id: file.id.clone(),
                kind: file.kind,
                chat: chat.map(|chat| chat.id),
                sandbox,
                creator,
                task,
                folder,
                name: clean_name(&file.name).unwrap_or_else(|_| "Terminal".into()),
                created_at: Timestamp(file.created_at),
                seq: file.seq,
                run_dir: run_dir.to_path_buf(),
                token,
            },
            self.now(),
        );
        if let Some(id) = file
            .account
            .as_deref()
            .and_then(|a| AccountId::parse(a).ok())
        {
            let _ = runtime.account.set(id);
        }
        if let Some(model) = file.model.clone() {
            let _ = runtime.model.set(model);
        }
        if let Some(digest) = file.launch.clone() {
            let _ = runtime.launch.set(digest);
        }
        *runtime.redoes.get_mut() = file.redoes;
        *runtime.limit_handled_ms.get_mut() = file.limit_handled_at.unwrap_or(0);
        *runtime.refresh.get_mut() = refresh;
        // A draft kept with its record.
        if let Some(typed_at) = file.draft_typed_at {
            *runtime.key_seq.get_mut() = 1;
            *runtime.typed_seq.get_mut() = 1;
            *runtime.typed_ms.get_mut() = typed_at;
        }
        let runtime = Arc::new(runtime);
        let reader = self.attach_shell(&runtime).await?;
        self.shells
            .next_seq
            .fetch_max(file.seq.saturating_add(1), Ordering::SeqCst);
        if let Ok(mut map) = self.shells.shells.lock() {
            map.insert(runtime.id.clone(), Arc::clone(&runtime));
        }
        self.start_pump(&runtime, reader);
        if runtime.kind == ShellKind::Cockpit {
            self.start_cockpit_watch(&runtime);
        }
        tracing::info!(shell = %runtime.id, sandbox = %runtime.sandbox, "adopted a running sandbox shell");
        Ok(())
    }

    /// Adopts the shells of a previous server process ([`Self::adopt_shells`]), then starts the
    /// periodic reaper of idle shells and browsers; call once at startup, before serving
    /// requests. The reaper stops when the handle is dropped or the app is gone.
    pub async fn start_workspace_services(self: &Arc<Self>) -> WorkspaceReaper {
        let (adopted, removed) = self.adopt_shells().await;
        self.prune_shell_attachments().await;
        self.purge_attachment_trash().await;
        if adopted + removed > 0 {
            tracing::info!(adopted, removed, "shells of the previous server process");
        }
        let app: Weak<Self> = Arc::downgrade(self);
        let task = tokio::spawn(async move {
            let mut tick = tokio::time::interval(REAP_INTERVAL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await;
            let mut rounds: u64 = 0;
            loop {
                tick.tick().await;
                let Some(app) = app.upgrade() else {
                    return;
                };
                app.reap_idle_shells().await;
                // Deleted tasks' attachments older than a week go hourly (SPEC-396 ATR-004).
                rounds = rounds.wrapping_add(1);
                if rounds.is_multiple_of(TRASH_PURGE_ROUNDS) {
                    app.purge_attachment_trash().await;
                }
                for sandbox in app.deps.browser.reap_idle().await {
                    tracing::info!(sandbox = %sandbox, "stopped an idle sandbox browser");
                }
            }
        });
        WorkspaceReaper { task }
    }

    /// Server shutdown: lets go of every shell — they keep running in their detached hosts for
    /// the next server process, like agent sessions — and stops every browser (browsers do not
    /// outlive the server; their processes are reaped).
    pub async fn stop_workspace_services(&self) {
        self.shutting_down
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let shells: Vec<Arc<ShellRuntime>> = self
            .shells
            .shells
            .lock()
            .map(|mut map| map.drain().map(|(_, shell)| shell).collect())
            .unwrap_or_default();
        for shell in &shells {
            for handle in [&shell.pump, &shell.watch] {
                if let Ok(mut handle) = handle.lock()
                    && let Some(task) = handle.take()
                {
                    task.abort();
                }
            }
            *shell.writer.lock().await = None;
        }
        let browsers = self.deps.browser.shutdown_all().await;
        if !browsers.is_empty() {
            tracing::error!(?browsers, "some browser processes could not be reaped");
        }
    }

    /// Ends every shell of this server process and waits for them (tests and maintenance;
    /// a normal shutdown keeps them running, [`Self::stop_workspace_services`]).
    pub async fn end_all_shells(&self) {
        let shells: Vec<Arc<ShellRuntime>> = self
            .shells
            .shells
            .lock()
            .map(|map| map.values().cloned().collect())
            .unwrap_or_default();
        self.end_shells(&shells).await;
    }
}

/// The folder a shell starts in, `cwd` with only `sandbox_dir` resolved: its real path (the data
/// directory may sit behind a host link, macOS `/var`) joined with the rest of `cwd` as named.
/// Every folder below the sandbox directory is the agent's to swap for a link, which the host never
/// resolves: the Superagent's launch keys its Claude Code trust by this folder (SPEC-398 VSH-003,
/// #801). A `cwd` outside the sandbox directory, or naming `..`, is resolved as before.
fn named_folder(sandbox_dir: &Path, cwd: &Path) -> PathBuf {
    let resolved = || std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let (Ok(real), Ok(rest)) = (
        std::fs::canonicalize(sandbox_dir),
        cwd.strip_prefix(sandbox_dir),
    ) else {
        return resolved();
    };
    if rest
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return resolved();
    }
    real.join(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shell takes the same sizes as a task's terminal: up to 1000 rows, not 500.
    #[test]
    fn a_shell_takes_the_task_terminals_sizes() {
        assert_eq!(shell_size(1, 1), (10, 5));
        assert_eq!(shell_size(200, 800), (200, 800));
        assert_eq!(shell_size(5000, 5000), (1000, 1000));
    }
}
