//! The Cockpit: every user's permanent Claude Code session in a sandbox, for quick questions and
//! work that should not become a task (SPEC-021, ADR-0020).
//!
//! Contract:
//! - one Cockpit per user and sandbox, for users with write access; [`App::cockpit_open`] returns
//!   the running one or starts it, and concurrent calls start one (CKP-001, CKP-005);
//! - it is plain Claude Code: no Yulius hooks, settings, briefing or gates, the token of a pool
//!   subscription in its environment, its config in the user's own home, run in the sandbox
//!   repository as the user's sandbox identity (CKP-002);
//! - it manages the project through the Yulius MCP server with its own bearer, served only the
//!   management tools and acting for its owner, checked at every call (SPEC-037 MGT-004..007);
//! - a Cockpit started again resumes the user's newest conversation there, so `/clear`,
//!   `/exit`, an idle stop and a lost process never lose it (CKP-003);
//! - it is a shell of kind [`ShellKind::Cockpit`]: private, adopted after a restart and ended
//!   after a day without viewers like a terminal, but never listed, renamed or closed as one
//!   (CKP-004, CKP-006);
//! - one adopted from a Yulius that served it something else (an update) starts again once its
//!   conversation is idle, resuming it, so it gets the new tools and environment (SPEC-186
//!   SAV-006).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::json;

use yulius_domain::harness::Harness;
use yulius_domain::ids::{SandboxId, UserId};
use yulius_domain::permission::Action;
use yulius_domain::time::Timestamp;
use yulius_domain::usage::ReportedLimit;

use crate::auth::AuthContext;
use crate::context::App;
use crate::coordination::{Channel, ProjectCaller};
use crate::error::{AppError, AppResult};
use crate::model::{SandboxRecord, UserRecord};
use crate::ports::harness::{CockpitLaunch, Observation, TranscriptWatch, WatchFrom};
use crate::shells::{COCKPIT_NOT_MOVED, COCKPIT_TOKEN_PREFIX, ShellInfo, ShellKind, ShellRuntime};
use crate::superagent_chats::ChatRecord;
use crate::superagent_checks::{CHECK_GAP_MS, CheckWait};

/// The Cockpit's display name.
pub const COCKPIT_NAME: &str = "Cockpit";
/// A resumed Cockpit that fails within this time could not resume its conversation.
const QUICK_EXIT_MS: i64 = 10_000;
/// How often a running Cockpit's conversation is read for usage limits (SPEC-074 SUP-002).
const WATCH_INTERVAL: Duration = Duration::from_secs(1);
/// What a Cockpit's viewers are told when a usage limit cut its turn and no other subscription
/// has capacity (SPEC-074 SUP-005).
pub const NO_CAPACITY_NOTICE: &str = "Usage limit reached. No other subscription has capacity right now, so Claude Code continues when the limit resets.";
/// What a Cockpit's viewers are told when it starts again to get what an updated Yulius serves
/// (SPEC-186 SAV-006).
pub const REFRESH_NOTICE: &str = "Yulius was updated: the Superagent restarts to get its new tools, and its conversation continues.";
/// Bump when a Cockpit's launch changes in a way a running one must get (its environment,
/// settings or the tools it runs without asking): running ones then start again (SPEC-186
/// SAV-006). Its MCP instructions and tools are part of the digest by themselves.
/// 2: contained ones bypass approvals (SPEC-208).
/// 3: a fingerprint file for the Bash wrapper while Yulius restarts (SPEC-352).
const COCKPIT_LAUNCH_REVISION: u32 = 3;
/// An adopted Cockpit that needs no new start.
pub(crate) const REFRESH_NONE: u8 = 0;
/// An adopted Cockpit that starts again once its conversation is idle.
pub(crate) const REFRESH_DUE: u8 = 1;
/// [`REFRESH_DUE`], and its conversation is in a turn: it waits for the turn to end.
pub(crate) const REFRESH_WAITING: u8 = 2;
/// [`REFRESH_DUE`], and its person has text in its prompt box they did not send: it waits for
/// them (SPEC-487 SES-002).
pub(crate) const REFRESH_HELD: u8 = 3;
/// How long a refresh that could not start (no capacity, access lost) waits before it is tried
/// again.
const REFRESH_RETRY_MS: i64 = 60_000;
/// How often an idle Cockpit's process tree is probed for strays (SPEC-355 SLR-004).
const STRAY_PROBE_EVERY_MS: i64 = 60_000;
/// How often a Cockpit's link to Yulius is tested from its sandbox (SPEC-355 SLR-005).
const LINK_EVERY_MS: i64 = 60_000;
/// Longest wait for one link test (its own steps are bounded below it).
const LINK_TEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Failed link tests in a row before a link counts as lost: one can fail while a restarted server
/// still adopts its shells before it serves (review round 1).
const LINK_LOST_AFTER: u32 = 2;
/// What a Cockpit's viewers are told when its restart could not end it (SPEC-355 SLR-006).
const COCKPIT_NOT_RESTARTED: &str =
    "The Superagent could not restart: its process could not be ended, so it keeps running.";
/// A Cockpit whose link was not tested, or could not be told.
pub(crate) const LINK_UNKNOWN: u8 = 0;
/// A Cockpit whose last link test was answered.
pub(crate) const LINK_OK: u8 = 1;
/// A Cockpit whose last link test failed.
pub(crate) const LINK_LOST: u8 = 2;
/// What a Cockpit's viewers are told when its person restarts it (SPEC-355 SLR-006).
pub const RESTART_NOTICE: &str =
    "Restarting the Superagent: it reconnects to Yulius, and its conversation continues.";

/// A Cockpit's link to Yulius as its panel shows it (SPEC-355 SLR-006).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CockpitLink {
    /// `lost` (its last test failed), `recovered` (it failed since the Cockpit started, then
    /// worked), `ok`, or `unknown` (not tested, cannot be told, or no Cockpit runs).
    pub state: &'static str,
    /// When it was last found lost.
    pub lost_at: Option<Timestamp>,
}

/// How a refresh went ([`App::refresh_cockpit`]).
enum Refresh {
    /// The Cockpit has ended (started again, or it had ended already).
    Ended,
    /// Its conversation was written to since it was found idle: it stays, and is looked at again.
    Busy,
    /// It could not start again now: it stays, and is tried again later.
    Failed,
}

/// How long a background agent or workflow counts without a record of its end (SPEC-688
/// SCF-002), as for a task's proactive switch (SPEC-079 BGW-004): one lost with a notification
/// that never came would otherwise count for as long as its process lives.
pub(crate) const BACKGROUND_WORK_MAX_MS: i64 = 60 * 60_000;

/// One piece of background work Claude Code waits for.
struct Background {
    /// When it stops counting (ms): a Monitor's expiry, or the bound of an agent or workflow.
    until: i64,
    /// A background agent or workflow, which a turn's closing record counts; not a Monitor.
    agent: bool,
}

/// Whether a Cockpit's conversation is idle, from its transcript: no turn open and no background
/// work (a Monitor stream, a background agent) Claude Code waits for (SPEC-186 SAV-006).
///
/// Only what the running process recorded counts (SPEC-688 SCF-001). The transcript is read
/// from its start, and holds what earlier processes of the same conversation wrote: a turn
/// that was cut with its process has no closing record (Claude Code writes none when it
/// resumes), and background work went with the process that started it.
///
/// One process is in a turn it did not open: one started to redo the turn its predecessor
/// was cut in (a move past a usage limit). Claude Code's first record of the redo is its own
/// hidden prompt, which opens nothing here, and its first answer comes up to a minute later.
/// That process reads as in the turn from its start, until a record of its closes it.
struct TurnState {
    /// When the Cockpit's process started (ms): what was recorded before is history.
    started_ms: i64,
    /// The process was started to redo the turn its predecessor was cut in.
    redoes: bool,
    /// Whether the history, read so far, ends in an open turn.
    history_open: bool,
    /// The last record of that turn, in the history read so far, is a usage limit's: the
    /// closing record Claude Code writes after it does not close the turn for the process
    /// started to redo it. The step back removes both, and one that failed leaves them.
    limit_cut: bool,
    /// Since when a turn the running process opened is open (ms).
    open_since: Option<i64>,
    /// Background work of the running process, by id.
    background: HashMap<String, Background>,
}

/// The length of a conversation's transcript (0 when it cannot be read).
fn transcript_len(path: &std::path::Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
}

/// Whether the conversation found idle with transcript `seen` (path and length) still is: nothing
/// was written to it since, such as a prompt sent meanwhile (review round 1). No conversation:
/// nothing to cut.
/// How long after its person's last keystroke a draft in a Cockpit's prompt box holds an
/// update's restart (SPEC-487 SES-002): one left for longer is taken as abandoned.
pub(crate) const DRAFT_HOLDS_MS: i64 = 30 * 60 * 1000;

/// How often a growing draft's last keystroke is kept with the Cockpit's record.
const DRAFT_SAVE_EVERY_MS: i64 = 60_000;

/// What one frame of a person's keys does to Claude Code's prompt box (SPEC-487 SES-002).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BoxKeys {
    /// Text went in (characters, a paste, a line break that does not send).
    Typed,
    /// It was sent or cleared (Enter, Ctrl-C) and nothing was typed after.
    Emptied,
    /// Neither: Esc, Tab, arrows, editing keys.
    Neither,
}

/// What a Cockpit's key reader carries from one frame to the next: a bracketed paste not
/// ended yet (the page splits a long one), and a backslash typed last (a browser sends it and
/// the Enter after it as two frames; review of slice 9a, R1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeyState {
    pub(crate) in_paste: bool,
    pub(crate) after_backslash: bool,
    // Bytes already seen of the expected six-byte paste delimiter.
    marker_prefix: usize,
}

/// How long without a keystroke ends a paste whose end marker never came (a reconnect mid-paste;
/// review of slice 9a, R2): the next Enter sends again.
pub(crate) const PASTE_STALE_MS: i64 = 5_000;

/// The reader's state for a frame that comes `now_ms`, the last one having come `last_key_ms`.
fn settled(state: KeyState, last_key_ms: i64, now_ms: i64) -> KeyState {
    if now_ms.saturating_sub(last_key_ms) > PASTE_STALE_MS {
        KeyState::default()
    } else {
        state
    }
}

/// An edit the prompt box receives, after escape sequences and paste delimiters
/// have been interpreted. The observer need not retain the input itself.
#[derive(Clone, Copy)]
pub(crate) enum BoxEdit {
    Text(u8),
    Backspace,
    /// Completion, navigation or another provider-specific edit.
    Editor,
    Clear,
    Send,
}

/// Reads one frame of a person's keys. A bracketed paste's line breaks are text, also across
/// frames. Enter sends, unless it follows a backslash or comes with Alt (Claude Code's line
/// breaks); Ctrl-C clears the box. Escape sequences (arrows, function keys), Tab and other
/// control keys type nothing. Shift-Enter reaches the terminal as a plain Enter and reads as one.
pub(crate) fn read_box_keys(data: &[u8], state: &mut KeyState) -> BoxKeys {
    read_box_edits(data, state, |_| {})
}

pub(crate) fn read_box_edits(
    data: &[u8],
    state: &mut KeyState,
    mut edit: impl FnMut(BoxEdit),
) -> BoxKeys {
    const START: &[u8] = b"\x1b[200~";
    const END: &[u8] = b"\x1b[201~";
    let (mut typed, mut emptied) = (false, false);
    let in_paste = &mut state.in_paste;
    let after_backslash = &mut state.after_backslash;
    let mut i = 0;
    let prefix = std::mem::take(&mut state.marker_prefix);
    if prefix > 0 {
        let marker = if *in_paste { END } else { START };
        let remaining = &marker[prefix..];
        if data.starts_with(remaining) {
            *in_paste = !*in_paste;
            *after_backslash = false;
            typed = *in_paste;
            i = remaining.len();
        } else if remaining.starts_with(data) {
            state.marker_prefix = prefix + data.len();
            return BoxKeys::Neither;
        } else if *in_paste {
            // A partial closing escape that turned out to be literal paste text.
            for &byte in &marker[..prefix] {
                edit(BoxEdit::Text(byte));
            }
            typed = true;
            *after_backslash = false;
        }
    }
    while i < data.len() {
        let rest = &data[i..];
        let marker = if *in_paste { END } else { START };
        if rest.starts_with(marker) {
            *in_paste = !*in_paste;
            typed |= *in_paste;
            *after_backslash = false;
            i += marker.len();
        } else if marker.starts_with(rest) {
            state.marker_prefix = rest.len();
            break;
        } else if *in_paste {
            edit(BoxEdit::Text(data[i]));
            typed = true;
            *after_backslash = data[i] == b'\\';
            i += 1;
        } else {
            let backslash_before = std::mem::take(after_backslash);
            match data[i] {
                0x1b if data.get(i + 1) == Some(&b'\r') => {
                    edit(BoxEdit::Text(b'\n'));
                    typed = true;
                    i += 2;
                }
                0x1b => {
                    edit(BoxEdit::Editor);
                    i += 1;
                    if matches!(data.get(i), Some(b'[' | b'O')) {
                        i += 1;
                        while data.get(i).is_some_and(|b| !(0x40..=0x7e).contains(b)) {
                            i += 1;
                        }
                    }
                    i += 1;
                }
                b'\r' if backslash_before => {
                    edit(BoxEdit::Backspace);
                    edit(BoxEdit::Text(b'\n'));
                    typed = true;
                    i += 1;
                }
                b'\r' | 0x03 => {
                    edit(if data[i] == b'\r' {
                        BoxEdit::Send
                    } else {
                        BoxEdit::Clear
                    });
                    (typed, emptied) = (false, true);
                    i += 1;
                }
                0x08 | 0x7f => {
                    edit(BoxEdit::Backspace);
                    i += 1;
                }
                0x15 => {
                    edit(BoxEdit::Clear);
                    i += 1;
                }
                byte if byte >= 0x20 && byte != 0x7f => {
                    edit(BoxEdit::Text(byte));
                    typed = true;
                    *after_backslash = byte == b'\\';
                    i += 1;
                }
                b'\n' => i += 1,
                _ => {
                    edit(BoxEdit::Editor);
                    i += 1;
                }
            }
        }
    }
    if typed {
        BoxKeys::Typed
    } else if emptied {
        BoxKeys::Emptied
    } else {
        BoxKeys::Neither
    }
}

/// Whether a Cockpit's prompt box holds a draft its person typed (`typed_seq`, the keystroke it
/// was typed in) after it was last emptied (`emptied_seq`), recently enough to wait for
/// ([`DRAFT_HOLDS_MS`] after `typed_ms`). Keystrokes are ordered by their count, not by the
/// clock, which two of them can share.
fn draft_holds(typed_seq: u64, emptied_seq: u64, typed_ms: i64, now_ms: i64) -> bool {
    let (typed, emptied) = (
        i64::try_from(typed_seq).unwrap_or(i64::MAX),
        i64::try_from(emptied_seq).unwrap_or(i64::MAX),
    );
    yulius_domain::agent_cli::is_draft(typed, emptied)
        && now_ms.saturating_sub(typed_ms) < DRAFT_HOLDS_MS
}

/// Whether a Cockpit's conversation is as it was read idle: nothing was written to it since.
fn still_idle(seen: Option<(&std::path::Path, u64)>) -> bool {
    seen.is_none_or(|(path, len)| transcript_len(path) == len)
}

/// The usage limit `observation` says the Cockpit's own thread met, and when. A limit that
/// refused the agents of a dynamic workflow is not one (SPEC-486): the Cockpit's relaunch types
/// nothing (SPEC-074), so it could not tell the Superagent to resume the workflow the old
/// process takes with it; the paused workflow stays, and Claude Code continues it at the reset.
fn own_limit(observation: Observation) -> Option<(ReportedLimit, Option<Timestamp>)> {
    match observation {
        Observation::LimitReached {
            resets_at,
            window_minutes,
            scope,
            at,
            ..
        } => Some((
            ReportedLimit {
                scope,
                window_minutes,
                resets_at,
            },
            at,
        )),
        _ => None,
    }
}

impl TurnState {
    /// The state of a process started at `started_ms`, before anything of its conversation is
    /// read; `redoes` says it was started to redo the turn its predecessor was cut in.
    fn of(started_ms: i64, redoes: bool) -> Self {
        Self {
            started_ms,
            redoes,
            history_open: false,
            limit_cut: false,
            open_since: None,
            background: HashMap::new(),
        }
    }

    /// Takes `observation` in. A turn or background work recorded before the process started
    /// is history. `live` says the transcript's history has been read, so a record without a
    /// time is the running process's.
    fn observe(&mut self, observation: &Observation, now: Timestamp, live: bool) {
        let started_ms = self.started_ms;
        let own = |at: &Option<Timestamp>| at.map_or(live, |at| at.0 >= started_ms);
        match observation {
            Observation::UserTurn { at, .. } | Observation::AgentWork { at } => {
                if own(at) {
                    self.open_since.get_or_insert(at.map_or(now.0, |at| at.0));
                } else {
                    self.history_open = true;
                    self.limit_cut = false;
                }
            }
            Observation::LimitReached { at, .. } if !own(at) => {
                self.limit_cut = self.history_open;
            }
            // As the task reducer reads them (`finish.rs`): a full context ends a turn (#213).
            Observation::TurnComplete { at: at @ Some(_) }
            | Observation::TurnInterrupted { at } => {
                self.close(own(at));
            }
            Observation::ContextFull => self.close(true),
            Observation::TurnEnded {
                background_agents,
                at,
            } => {
                self.close(own(at));
                // Claude Code counts the agents and workflows it still waits for, and writes
                // no count when it waits for none: one whose end was never recorded ends here.
                if background_agents.is_none_or(|pending| pending == 0) {
                    self.background.retain(|_, work| !work.agent);
                }
            }
            Observation::BackgroundStarted {
                id,
                agent,
                expires_in_ms,
                at,
            } => {
                if own(at) {
                    let lasts = expires_in_ms.map_or(BACKGROUND_WORK_MAX_MS, |ms| {
                        i64::try_from(ms).unwrap_or(i64::MAX)
                    });
                    self.background.insert(
                        id.clone(),
                        Background {
                            until: at.unwrap_or(now).0.saturating_add(lasts),
                            agent: *agent,
                        },
                    );
                }
            }
            Observation::BackgroundEnded { id } => {
                self.background.remove(id);
            }
            _ => {}
        }
    }

    /// A closing record: no turn is open, in the history read so far or of the process.
    /// One of the history (not `own`) that follows a usage limit's record is that limit's
    /// end of the turn, and closes nothing: the turn is the one to redo.
    fn close(&mut self, own: bool) {
        if self.limit_cut && !own {
            return;
        }
        self.open_since = None;
        self.history_open = false;
        self.limit_cut = false;
    }

    /// Since when the running process is in a turn (ms), if it is: one it opened, or the one
    /// it was started to redo, from its start, while the history still ends in that turn.
    fn open_since(&self) -> Option<i64> {
        self.open_since
            .or((self.redoes && self.history_open).then_some(self.started_ms))
    }

    /// No turn open and no background work: the Cockpit may be started again, and its
    /// leftover processes are looked at.
    fn idle(&mut self, now: Timestamp) -> bool {
        self.background.retain(|_, work| work.until > now.0);
        self.open_since().is_none() && self.background.is_empty()
    }
}

/// Where a Cockpit sits, one per person each: a sandbox's Superagent, or one of the person's
/// Superagent chats, Global Superagent sessions a sandbox only hosts (SPEC-427, SPEC-708).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Seat {
    /// The Superagent of this sandbox.
    Sandbox(SandboxId),
    /// The chat of this id.
    Chat(String),
    /// A person's chats as a whole, while one makes room and starts (SPEC-708 CHT-004).
    ChatRoom,
}

/// The model a Cockpit was launched with: the default one, Opus 5.5 (SPEC-023, SPEC-493), or
/// the fallback of a default model that has one (SPEC-482 FBK-011; Opus 5.5 has none).
fn cockpit_model(runtime: &ShellRuntime) -> &str {
    runtime
        .model
        .get()
        .map_or(yulius_domain::harness::DEFAULT_CLAUDE_MODEL, String::as_str)
}

impl App {
    /// Configures the Cockpit's program instead of `claude` (tests); the first call wins.
    /// Returns whether it was applied.
    pub fn set_cockpit_program(&self, program: PathBuf) -> bool {
        self.shells.cockpit_program.set(program).is_ok()
    }

    /// Remembers a conversation a Cockpit could not resume: it exited with an error right after
    /// it started, so starting it the same way again would fail again.
    pub(crate) fn note_cockpit_exit(&self, runtime: &ShellRuntime, code: Option<i32>) {
        let Some((resumed, spawned)) = runtime.resumed.get() else {
            return;
        };
        // An error exit of Claude Code itself; a signal (the host ended) says nothing about it.
        let failed = code.is_some_and(|code| code != 0);
        let quick = self.now().millis_since(*spawned) < QUICK_EXIT_MS;
        if runtime.kind != ShellKind::Cockpit || !failed || !quick {
            return;
        }
        tracing::warn!(shell = %runtime.id(), conversation = %resumed, ?code, "the cockpit could not resume its conversation; the next start begins a fresh one");
        if let Ok(mut failed) = self.shells.cockpit_unresumable.lock() {
            failed.insert((runtime.creator().clone(), runtime.seat()), resumed.clone());
        }
    }

    /// How many (user, sandbox) pairs have a Cockpit start running or waiting (tests,
    /// diagnostics).
    #[must_use]
    pub fn cockpit_starts_pending(&self) -> usize {
        self.shells
            .cockpit_start
            .lock()
            .map_or(0, |starts| starts.len())
    }

    /// What a Cockpit this Yulius starts is served and started with, as a digest: its MCP
    /// instructions and tools, whether the egress proxy is wired and
    /// [`COCKPIT_LAUNCH_REVISION`] (SPEC-186 SAV-006); a Global Superagent's (`global`) are its
    /// own (SPEC-427).
    pub(crate) fn cockpit_launch_digest(&self, global: bool) -> String {
        let view = if global {
            json!({
                "revision": crate::global_superagent::GLOBAL_LAUNCH_REVISION,
                "instructions": crate::global_superagent::GLOBAL_INSTRUCTIONS,
                "tools": crate::global_superagent::global_tool_descriptors(),
            })
        } else {
            json!({
                "revision": COCKPIT_LAUNCH_REVISION,
                // Started without the egress proxy, it gets it once the proxy is wired.
                "egress": self.egress_wired(),
                "instructions": crate::mcp::COCKPIT_INSTRUCTIONS,
                "tools": crate::mcp::cockpit_tool_descriptors(),
            })
        };
        self.deps.crypto.sha256_hex(view.to_string().as_bytes())
    }

    /// Whether the Cockpit `shell`'s prompt box holds text its person typed and did not send
    /// (SPEC-487 SES-002). Public for tests.
    #[must_use]
    pub fn cockpit_has_draft(&self, shell: &str) -> bool {
        self.shell(shell).is_some_and(|s| self.holds_draft(&s))
    }

    fn holds_draft(&self, runtime: &ShellRuntime) -> bool {
        draft_holds(
            runtime.typed_seq.load(Ordering::SeqCst),
            runtime.emptied_seq.load(Ordering::SeqCst),
            runtime.typed_ms.load(Ordering::SeqCst),
            self.now().0,
        )
    }

    /// Records a person's keys into a Cockpit (SPEC-487 SES-002); a draft that starts or ends
    /// is kept with its record, so a server restarted for an update knows it (review of slice
    /// 9a, F1).
    pub(crate) fn note_cockpit_keys(&self, runtime: &ShellRuntime, data: &[u8]) {
        let now = self.now().0;
        let keys = {
            let mut state = runtime
                .key_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let last = runtime.last_key_ms.swap(now, Ordering::SeqCst);
            *state = settled(*state, last, now);
            read_box_keys(data, &mut state)
        };
        let was = self.holds_draft(runtime);
        let seq = || runtime.key_seq.fetch_add(1, Ordering::SeqCst) + 1;
        match keys {
            BoxKeys::Typed => {
                runtime.typed_seq.store(seq(), Ordering::SeqCst);
                runtime.typed_ms.store(now, Ordering::SeqCst);
            }
            BoxKeys::Emptied => runtime.emptied_seq.store(seq(), Ordering::SeqCst),
            BoxKeys::Neither => return,
        }
        // Kept when a draft starts or ends, and once a minute while it grows, so a restart
        // counts its half hour from a recent keystroke (review of slice 9a, R4).
        let holds = self.holds_draft(runtime);
        let saved = runtime.draft_saved_ms.load(Ordering::SeqCst);
        if (was != holds || (holds && now.saturating_sub(saved) >= DRAFT_SAVE_EVERY_MS))
            && let Err(err) = {
                runtime.draft_saved_ms.store(now, Ordering::SeqCst);
                self.save_shell(runtime)
            }
        {
            tracing::warn!(error = %err, shell = %runtime.id(), "the cockpit's draft mark was not kept");
        }
    }

    /// Whether the live Cockpit `shell` is to start again to get what this Yulius serves:
    /// `none`, `due`, `waiting` for its turn to end (tests, diagnostics; SPEC-186 SAV-006), or
    /// `held` by a draft in its prompt box (SPEC-487 SES-002).
    #[must_use]
    pub fn cockpit_refresh_state(&self, shell: &str) -> &'static str {
        match self.shell(shell).map(|s| s.refresh.load(Ordering::SeqCst)) {
            Some(REFRESH_DUE) => "due",
            Some(REFRESH_WAITING) => "waiting",
            Some(REFRESH_HELD) => "held",
            _ => "none",
        }
    }

    /// The Yulius MCP bearer of `user`'s running Cockpit in `sandbox` (SPEC-037 MGT-005).
    #[must_use]
    pub fn cockpit_mcp_token(&self, user: &UserId, sandbox: &SandboxId) -> Option<String> {
        self.running_cockpit(user, sandbox)
            .map(|cockpit| cockpit.cockpit_token(self.deps.crypto.as_ref()))
    }

    /// Resolves a Cockpit's bearer to a caller of the management tools acting for its owner
    /// (SPEC-037 MGT-005, MGT-007): the Cockpit must be live, its owner enabled and able to work
    /// in its project, checked at every call.
    ///
    /// # Errors
    /// `Unauthenticated` otherwise.
    pub async fn cockpit_caller(&self, token: &str) -> AppResult<ProjectCaller> {
        if !token.starts_with(COCKPIT_TOKEN_PREFIX) {
            return Err(AppError::Unauthenticated);
        }
        let crypto = self.deps.crypto.as_ref();
        // Compared as hashes, so the time taken says nothing about a token's characters.
        let wanted = crypto.sha256_hex(token.as_bytes());
        // A Global Superagent's bearer is not one (SPEC-427 GSA-003).
        let cockpit = self
            .live_cockpits()
            .into_iter()
            .filter(|cockpit| !cockpit.global)
            .find(|cockpit| crypto.sha256_hex(cockpit.cockpit_token(crypto).as_bytes()) == wanted)
            .ok_or(AppError::Unauthenticated)?;
        let user = self
            .deps
            .store
            .user(cockpit.creator())
            .await?
            .filter(|u| u.disabled_at.is_none())
            .ok_or(AppError::Unauthenticated)?;
        self.require(&user, cockpit.sandbox(), Action::Work)
            .await
            .map_err(|_| AppError::Unauthenticated)?;
        let login = self.login_of(&user.id).await;
        Ok(ProjectCaller {
            sandbox: cockpit.sandbox().clone(),
            user: user.id,
            task: None,
            channel: Channel::Superagent,
            actor: format!("cockpit:{login}"),
            detail: json!({"via": "cockpit", "shell": cockpit.id()}),
        })
    }

    /// The caller's running Cockpit in `sandbox`.
    pub(crate) fn running_cockpit(
        &self,
        user: &UserId,
        sandbox: &SandboxId,
    ) -> Option<Arc<ShellRuntime>> {
        self.sandbox_shells(sandbox).into_iter().find(|shell| {
            shell.kind == ShellKind::Cockpit && !shell.global && shell.creator() == user
        })
    }

    /// `POST /api/sandboxes/{sid}/cockpit`: the caller's Cockpit, started (resuming the newest
    /// conversation) when it is not running.
    ///
    /// # Errors
    /// `NotFound`/`Forbidden` without write access, `Conflict` before the repository is cloned,
    /// `AccountRequired` without a usable Claude account, `Capacity` while none has capacity,
    /// `Upstream` when the session cannot start.
    pub async fn cockpit_open(
        self: &Arc<Self>,
        ctx: &AuthContext,
        sandbox: &str,
    ) -> AppResult<ShellInfo> {
        let sandbox_id = SandboxId::parse(sandbox).map_err(|_| AppError::NotFound)?;
        let (record, _) = self.require_for(ctx, &sandbox_id, Action::Work).await?;
        // A running Cockpit is returned without waiting for anybody's start.
        if let Some(running) = self.running_cockpit(&ctx.user.id, &record.id) {
            return Ok(running.info());
        }
        // Detached from the request: a client that goes away mid-start leaves its Cockpit
        // registered (or discarded), and a second open waits for that start (SPEC-077 DRS-001).
        let app = Arc::clone(self);
        let user = ctx.user.clone();
        Self::run_detached(async move { app.start_requested_cockpit(&user, &record).await }).await
    }

    /// Starts `user`'s Cockpit unless another start of theirs in that sandbox just did.
    async fn start_requested_cockpit(
        self: &Arc<Self>,
        user: &UserRecord,
        record: &SandboxRecord,
    ) -> AppResult<ShellInfo> {
        let _starting = self
            .cockpit_start_slot(&user.id, Seat::Sandbox(record.id.clone()))
            .await?;
        if let Some(running) = self.running_cockpit(&user.id, &record.id) {
            return Ok(running.info());
        }
        if !self.sandbox_repo(&record.id).is_dir() {
            return Err(AppError::Conflict(
                "the sandbox repository is not cloned yet".into(),
            ));
        }
        self.start_on_account(user, record).await
    }

    /// Starts `user`'s Cockpit of sandbox `record` on a subscription with capacity, as
    /// [`Self::start_placed`]. The caller holds the start lock.
    pub(crate) async fn start_on_account(
        self: &Arc<Self>,
        user: &UserRecord,
        record: &SandboxRecord,
    ) -> AppResult<ShellInfo> {
        // The Cockpit runs the default model, Opus 5.5 (SPEC-023, SPEC-493); a default model
        // with a fallback would run that while no subscription can run it (SPEC-482).
        let account = self.place_default_run(None).await?;
        self.start_placed(user, record, None, &account).await
    }

    /// Starts `user`'s Cockpit hosted by `record` (its sandbox, or a chat's host) on `account`,
    /// placed already; one a usage limit ended, whose move failed, continues the cut turn now.
    /// The caller holds the start lock.
    pub(crate) async fn start_placed(
        self: &Arc<Self>,
        user: &UserRecord,
        record: &SandboxRecord,
        chat: Option<&ChatRecord>,
        account: &crate::supervisor::Placed,
    ) -> AppResult<ShellInfo> {
        let seat = match chat {
            Some(chat) => Seat::Chat(chat.id.clone()),
            None => Seat::Sandbox(record.id.clone()),
        };
        let key = (user.id.clone(), seat);
        let pending = |remove: bool| {
            self.shells.cockpit_continue.lock().is_ok_and(|mut set| {
                if remove {
                    set.remove(&key)
                } else {
                    set.contains(&key)
                }
            })
        };
        let started = self
            .start_cockpit(user, record, chat, account, pending(false))
            .await?;
        pending(true);
        Ok(started)
    }

    /// Starts `user`'s Cockpit in `record` (or their `chat`, a Global Superagent session hosted
    /// by it, SPEC-427, SPEC-708) on `account`, resuming the newest conversation; with
    /// `continue_interrupted`, it redoes the turn a usage limit cut (SPEC-074 SUP-004). The
    /// caller holds the start lock.
    async fn start_cockpit(
        self: &Arc<Self>,
        user: &UserRecord,
        record: &SandboxRecord,
        chat: Option<&ChatRecord>,
        placed: &crate::supervisor::Placed,
        continue_interrupted: bool,
    ) -> AppResult<ShellInfo> {
        let account = &placed.account;
        let global = chat.is_some();
        let folder = match chat {
            Some(chat) => self.chat_folder(&user.id, chat)?,
            None => self.sandbox_repo(&record.id),
        };
        let credential = self.open_credential(account)?;
        let id = self.new_shell_id();
        let runtime = self.new_shell_runtime(
            &id,
            ShellKind::Cockpit,
            &record.id,
            &user.id,
            None,
            &folder,
            COCKPIT_NAME.to_owned(),
            chat.map(|chat| chat.id.clone()),
        );
        let _ = runtime.account.set(account.id.clone());
        if let Some(fallback) = placed.fallback {
            let _ = runtime.model.set(fallback.to_owned());
        }
        let _ = runtime.launch.set(self.cockpit_launch_digest(global));
        let launched = if global {
            self.launch_global_superagent(user, &runtime, credential, continue_interrupted)
                .await
        } else {
            self.launch_cockpit(user, record, &runtime, credential, continue_interrupted)
                .await
        };
        match launched {
            Ok(reader) => match self.register_shell(&runtime) {
                Ok(()) => {
                    self.start_pump(&runtime, reader);
                    self.start_cockpit_watch(&runtime);
                    tracing::info!(shell = %id, sandbox = %record.slug, global, user = %user.id, account = %account.id, continue_interrupted, "cockpit started");
                    self.end_if_removed(&runtime);
                    Ok(runtime.info())
                }
                Err(err) => {
                    self.discard_shell(&runtime);
                    Err(err)
                }
            },
            Err(err) => {
                self.discard_shell(&runtime);
                Err(err)
            }
        }
    }

    /// Watches a running Cockpit's conversations for usage limits until it ends (SPEC-074
    /// SUP-002): every [`WATCH_INTERVAL`], the newest conversation in its folder, read from its
    /// start; a limit recorded before the Cockpit was created is history.
    pub(crate) fn start_cockpit_watch(self: &Arc<Self>, runtime: &Arc<ShellRuntime>) {
        let app = Arc::clone(self);
        let watched = Arc::clone(runtime);
        let task = tokio::spawn(async move { app.watch_cockpit(watched).await });
        if let Ok(mut watch) = runtime.watch.lock() {
            *watch = Some(task);
        }
    }

    /// Starts the watch of each live Cockpit whose watch has ended again (SPEC-688 SCF-004):
    /// the watch types its checks, sees its usage limits and restarts it after an update, and
    /// ends before its Cockpit only by a fault. Returns how many were started.
    pub(crate) fn revive_cockpit_watches(self: &Arc<Self>) -> usize {
        let mut revived = 0;
        for runtime in self.live_cockpits() {
            let ended = runtime.watch.lock().is_ok_and(|watch| {
                watch
                    .as_ref()
                    .is_some_and(tokio::task::JoinHandle::is_finished)
            });
            if ended && runtime.is_live() {
                tracing::warn!(shell = %runtime.id(), "the Superagent's watch had ended: started again");
                self.start_cockpit_watch(&runtime);
                revived += 1;
            }
        }
        revived
    }

    /// Ends the watch of the live Cockpit `shell` as a fault would (tests); whether it had one.
    pub async fn end_cockpit_watch(&self, shell: &str) -> bool {
        let Some(runtime) = self.shell(shell) else {
            return false;
        };
        let ended = runtime.watch.lock().is_ok_and(|watch| {
            watch.as_ref().is_some_and(|task| {
                task.abort();
                true
            })
        });
        while ended
            && !runtime.watch.lock().is_ok_and(|watch| {
                watch
                    .as_ref()
                    .is_none_or(tokio::task::JoinHandle::is_finished)
            })
        {
            tokio::task::yield_now().await;
        }
        ended
    }

    async fn watch_cockpit(self: Arc<Self>, runtime: Arc<ShellRuntime>) {
        // A Global Superagent's conversations are in its own folder (SPEC-427 GSA-002).
        let home = if runtime.global {
            self.global_superagent_dir(runtime.creator())
        } else {
            self.users_dir()
                .join(runtime.creator().as_str())
                .join("home")
        };
        let info = runtime.info();
        let folder = PathBuf::from(&info.folder);
        let started = info.created_at;
        let mut ended = runtime.ended_signal();
        let mut watched: Option<(PathBuf, Box<dyn TranscriptWatch>)> = None;
        // Whether the watched conversation's history has been read: a limit without a readable
        // time counts only after it.
        let mut history_read = false;
        // Started to redo the turn its predecessor was cut in, it is in that turn (SCF-001).
        let redoes = runtime.redoes.load(Ordering::SeqCst);
        let mut turn = TurnState::of(started.0, redoes);
        // A refresh that could not start is tried again from then on (ms).
        let mut refresh_from = 0_i64;
        // When its process tree was last probed for strays (ms).
        let mut strays_probed: Option<i64> = None;
        // When its link to Yulius was last tested (ms).
        let mut link_tested: Option<i64> = None;
        let mut interval = tokio::time::interval(WATCH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = interval.tick() => {}
                _ = ended.wait_for(|ended| *ended) => return,
            }
            if !runtime.is_live() {
                return;
            }
            let now = self.now().0;
            // A Global Superagent's link is the server's own, not its host sandbox's (SPEC-427).
            if !runtime.global
                && link_tested.is_none_or(|at| now.saturating_sub(at) >= LINK_EVERY_MS)
            {
                link_tested = Some(now);
                // Never past the Cockpit's end (review round 1).
                tokio::select! {
                    () = self.test_cockpit_link(&runtime) => {}
                    _ = ended.wait_for(|ended| *ended) => return,
                }
            }
            let newest = match self
                .deps
                .harness
                .newest_claude_session(&home, &folder, Timestamp(0))
            {
                Ok(newest) => newest.map(|(_, path)| path),
                Err(err) => {
                    tracing::debug!(error = %err, shell = %runtime.id(), "cockpit conversations unreadable");
                    None
                }
            };
            if let Some(path) = newest
                && watched.as_ref().is_none_or(|(current, _)| *current != path)
            {
                match self
                    .deps
                    .harness
                    .watch(Harness::ClaudeCode, &path, WatchFrom::Start)
                {
                    Ok(watch) => {
                        watched = Some((path, watch));
                        history_read = false;
                        turn = TurnState::of(started.0, redoes);
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, shell = %runtime.id(), "cockpit conversation not watchable");
                    }
                }
            }
            let Some((watched_path, watch)) = watched.as_mut() else {
                // No conversation, so no turn (SPEC-708 CHT-004).
                runtime.turn_open.store(false, Ordering::SeqCst);
                // No conversation yet: a new start cuts nothing (SPEC-186 SAV-006).
                if self
                    .cockpit_refresh_now(&runtime, &mut refresh_from, None)
                    .await
                {
                    return;
                }
                // No conversation, so no turn is open: a due check may start one (SPEC-487
                // CHK-003). A restart that could not start does not hold it (SPEC-688 SCF-003).
                self.type_due_check(&runtime).await;
                continue;
            };
            // Its length before the poll: everything up to it is read by the poll, so a prompt
            // written later shows as growth when the refresh checks again (review round 2).
            let polled_len = transcript_len(watched_path);
            let observations = match watch.poll() {
                Ok(observations) => observations,
                Err(err) => {
                    tracing::debug!(error = %err, shell = %runtime.id(), "cockpit conversation poll failed");
                    // Whether a turn is open cannot be told: a due check waits, and says so, and
                    // a chat is not ended to make room (SPEC-708 CHT-004).
                    runtime.turn_open.store(true, Ordering::SeqCst);
                    self.note_check_wait(&runtime, Some(CheckWait::Unreadable));
                    continue;
                }
            };
            let now = self.now();
            for observation in &observations {
                turn.observe(observation, now, history_read);
            }
            // New: recorded since the Cockpit was created and after the last limit it acted on,
            // and not reset already (SPEC-074 SUP-002).
            let handled = runtime.limit_handled_ms.load(Ordering::SeqCst);
            // Several read at once count as one, the newest (transcript order): its reset is the
            // subscription's, and the mark passes them all.
            let mut limit = observations.into_iter().filter_map(|o| {
                let (limit, at) = own_limit(o)?;
                (at.map_or(history_read, |at| at.0 >= started.0 && at.0 > handled)
                    && limit.resets_at.is_none_or(|resets| resets.0 > now.0))
                .then_some((limit, at))
            });
            let limit = limit.next_back();
            history_read = history_read || watch.caught_up();
            // A turn a usage limit cut is open until its move redoes it, although Claude Code
            // closes it after the limit's record: a chat waiting for its room to move is not
            // ended to make room (SPEC-708 CHT-004).
            runtime.turn_open.store(
                !(history_read && turn.idle(now)) || limit.is_some(),
                Ordering::SeqCst,
            );
            // SPEC-355 SLR-004: an idle Cockpit's leftover processes, as an idle task's.
            if history_read
                && turn.idle(now)
                && strays_probed.is_none_or(|at| now.0.saturating_sub(at) >= STRAY_PROBE_EVERY_MS)
            {
                strays_probed = Some(now.0);
                tokio::select! {
                    () = self.tend_cockpit_strays(&runtime, (watched_path.as_path(), polled_len)) => {
                        crate::race::reached(crate::race::Point::CockpitStraysProbed, watched_path);
                    }
                    _ = ended.wait_for(|ended| *ended) => return,
                }
            }
            if let Some((limit, at)) = limit {
                runtime
                    .limit_handled_ms
                    .fetch_max(at.unwrap_or(now).0, Ordering::SeqCst);
                if let Err(err) = self.save_shell(&runtime) {
                    tracing::warn!(error = %err, shell = %runtime.id(), "could not keep the cockpit's handled limit");
                }
                if self.cockpit_limit_reached(&runtime, limit).await {
                    return;
                }
            }
            // Once its history is read: idle, it starts again now; in a turn, it waits for the end.
            if history_read && runtime.refresh.load(Ordering::SeqCst) != REFRESH_NONE {
                if turn.idle(now) {
                    // What was read so far: a prompt written after it keeps the process.
                    let seen = (watched_path.as_path(), polled_len);
                    if self
                        .cockpit_refresh_now(&runtime, &mut refresh_from, Some(seen))
                        .await
                    {
                        return;
                    }
                } else {
                    runtime.refresh.store(REFRESH_WAITING, Ordering::SeqCst);
                }
            }
            // A due check is typed once no turn of this process is open (SPEC-487 CHK-003,
            // SPEC-688 SCF-003). Background work and a restart that waits or could not start
            // do not hold it: typing a prompt cuts neither.
            if !history_read {
                self.note_check_wait(&runtime, Some(CheckWait::Starting));
            } else if let Some(since) = turn.open_since() {
                self.note_check_wait(&runtime, Some(CheckWait::Turn(since)));
            } else if still_idle(Some((watched_path.as_path(), polled_len))) {
                self.type_due_check(&runtime).await;
            }
            // Written to since it was read: a prompt may have come, and the next pass reads it.
        }
    }

    /// Tests a Cockpit's link to Yulius from its sandbox (SPEC-355 SLR-005) and tells its panel
    /// when the answer changed. A link that cannot be told changes nothing.
    async fn test_cockpit_link(&self, runtime: &ShellRuntime) {
        let Some(isolation) = self.isolation.get() else {
            return;
        };
        let tested =
            tokio::time::timeout(LINK_TEST_TIMEOUT, isolation.link(runtime.sandbox())).await;
        let Ok(Some(ok)) = tested else {
            return;
        };
        let failures = if ok {
            runtime.link_failures.store(0, Ordering::SeqCst);
            0
        } else {
            runtime.link_failures.fetch_add(1, Ordering::SeqCst) + 1
        };
        if !ok && failures < LINK_LOST_AFTER {
            return;
        }
        let now = if ok { LINK_OK } else { LINK_LOST };
        let before = runtime.link.swap(now, Ordering::SeqCst);
        if before == now {
            return;
        }
        if ok {
            if before == LINK_LOST {
                tracing::info!(shell = %runtime.id(), sandbox = %runtime.sandbox(), "the Superagent's sandbox reaches Yulius again");
            }
        } else {
            runtime.link_lost_ms.store(self.now().0, Ordering::SeqCst);
            tracing::warn!(
                shell = %runtime.id(),
                sandbox = %runtime.sandbox(),
                "the Superagent's sandbox cannot reach Yulius: its relay may be full of leftover \
                 processes' connections (docs/operations.md, \"Leftover agent processes\")"
            );
        }
        self.events.publish_to_user(
            runtime.creator().clone(),
            yulius_contracts::events::UiEvent::SuperagentLink {
                sandbox_id: runtime.sandbox().as_str().to_owned(),
            },
        );
    }

    /// `GET /api/sandboxes/{sid}/cockpit/link`: the caller's Superagent's link to Yulius (SPEC-355
    /// SLR-006).
    ///
    /// # Errors
    /// `NotFound`/`Forbidden` without write access.
    pub async fn cockpit_link(&self, ctx: &AuthContext, sandbox: &str) -> AppResult<CockpitLink> {
        let sandbox_id = SandboxId::parse(sandbox).map_err(|_| AppError::NotFound)?;
        let (record, _) = self.require_for(ctx, &sandbox_id, Action::Work).await?;
        let Some(running) = self.running_cockpit(&ctx.user.id, &record.id) else {
            return Ok(CockpitLink {
                state: "unknown",
                lost_at: None,
            });
        };
        let lost_ms = running.link_lost_ms.load(Ordering::SeqCst);
        let lost_at = (lost_ms > 0).then_some(Timestamp(lost_ms));
        let state = match running.link.load(Ordering::SeqCst) {
            LINK_LOST => "lost",
            LINK_OK if lost_at.is_some() => "recovered",
            LINK_OK => "ok",
            _ => "unknown",
        };
        Ok(CockpitLink { state, lost_at })
    }

    /// `POST /api/sandboxes/{sid}/cockpit/restart`: ends the caller's Superagent and starts it
    /// again in place, resuming the same conversation (SPEC-355 SLR-006); its viewers follow it
    /// (`switched`). Starts it when none runs.
    ///
    /// # Errors
    /// As [`Self::cockpit_open`]; `Conflict` when its process could not be ended (it keeps
    /// running).
    pub async fn cockpit_restart(
        self: &Arc<Self>,
        ctx: &AuthContext,
        sandbox: &str,
    ) -> AppResult<ShellInfo> {
        let sandbox_id = SandboxId::parse(sandbox).map_err(|_| AppError::NotFound)?;
        let (record, _) = self.require_for(ctx, &sandbox_id, Action::Work).await?;
        let app = Arc::clone(self);
        let user = ctx.user.clone();
        Self::run_detached(async move {
            {
                let _starting = app
                    .cockpit_start_slot(&user.id, Seat::Sandbox(record.id.clone()))
                    .await?;
                if let Some(running) = app.running_cockpit(&user.id, &record.id) {
                    let account = app.place_default_run(None).await?;
                    running.notice(RESTART_NOTICE);
                    running.switching.store(true, Ordering::SeqCst);
                    if !app.end_shells(std::slice::from_ref(&running)).await {
                        running.switching.store(false, Ordering::SeqCst);
                        running.notice(COCKPIT_NOT_RESTARTED);
                        return Err(AppError::Conflict(COCKPIT_NOT_RESTARTED.into()));
                    }
                    tracing::info!(shell = %running.id(), user = %user.id, "the person restarts their Superagent");
                    return app.start_cockpit(&user, &record, None, &account, false).await;
                }
            }
            app.start_requested_cockpit(&user, &record).await
        })
        .await
    }

    /// Probes an idle Cockpit's process tree for strays (SPEC-355 SLR-004): logs the ones seen for
    /// the first time and reaps those seen for
    /// [`crate::context::AppConfig::stray_reap_after_ms`], while its conversation is still idle
    /// (`seen`: its transcript as it was found idle; a prompt written since keeps them). Processes
    /// under the agent are never strays.
    async fn tend_cockpit_strays(&self, runtime: &ShellRuntime, seen: (&std::path::Path, u64)) {
        let pid = runtime.child_pid.load(Ordering::SeqCst);
        if pid == 0 {
            return;
        }
        // Strays are seen when the probe was asked: time passing while it runs counts toward the
        // bound (#1110).
        let asked = self.now().0;
        let host = Arc::clone(&self.deps.session_host);
        let probe = tokio::task::spawn_blocking(move || host.background_probe(pid));
        let Ok(Ok(Some(found))) =
            tokio::time::timeout(crate::finish::SHELL_PROBE_TIMEOUT, probe).await
        else {
            return;
        };
        let (new, due) = {
            let mut seen_strays = runtime
                .strays_seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            crate::finish::sort_strays(
                &mut seen_strays,
                found.strays,
                asked,
                self.config.stray_reap_after_ms,
            )
        };
        if !new.is_empty() {
            tracing::warn!(
                shell = %runtime.id(),
                sandbox = %runtime.sandbox(),
                strays = new.len(),
                processes = new.iter().map(|s| s.processes.len()).sum::<usize>(),
                pids = ?crate::finish::first_pids(&new),
                "leftover processes in the Superagent's session: no shell of the agent owns them; \
                 they are ended once it has been idle with them for a while (docs/operations.md)"
            );
        }
        if due.is_empty() || !still_idle(Some(seen)) {
            return;
        }
        let strays = due.len();
        let pids = crate::finish::first_pids(&due);
        match self.reap_due_strays(due).await {
            Some(0) => {}
            Some(processes) => {
                tracing::warn!(shell = %runtime.id(), strays, processes, pids = ?pids, "reaped the Superagent's leftover processes");
            }
            None => {
                tracing::warn!(shell = %runtime.id(), strays, "the Superagent's leftover processes were not reaped in time");
            }
        }
    }

    /// Starts a Cockpit due for a refresh again now, unless a failed try asks to wait until
    /// `retry_from` (ms). Returns whether this Cockpit has ended.
    async fn cockpit_refresh_now(
        self: &Arc<Self>,
        runtime: &Arc<ShellRuntime>,
        retry_from: &mut i64,
        seen: Option<(&std::path::Path, u64)>,
    ) -> bool {
        let now = self.now().0;
        if runtime.refresh.load(Ordering::SeqCst) == REFRESH_NONE || now < *retry_from {
            return false;
        }
        // Held by its person's draft, before anything costly (review of slice 9a, F5).
        if self.holds_draft(runtime) {
            runtime.refresh.store(REFRESH_HELD, Ordering::SeqCst);
            return false;
        }
        runtime.refresh.store(REFRESH_DUE, Ordering::SeqCst);
        // A check just typed is not cut: its turn shows in the transcript only after a moment
        // (SPEC-688 SCF-003).
        if now.saturating_sub(runtime.check_typed_ms.load(Ordering::SeqCst)) < CHECK_GAP_MS {
            match seen {
                Some((transcript, _)) => {
                    crate::race::reached(crate::race::Point::CockpitRestartHeld, transcript);
                }
                None => crate::race::reached(
                    crate::race::Point::CockpitRestartHeld,
                    std::path::Path::new(&runtime.info().folder),
                ),
            }
            return false;
        }
        match self.refresh_cockpit(runtime, seen).await {
            Refresh::Ended => true,
            // The conversation moved on: the watch reads it and decides again.
            Refresh::Busy => false,
            Refresh::Failed => {
                *retry_from = now.saturating_add(REFRESH_RETRY_MS);
                false
            }
        }
    }

    /// Starts a Cockpit adopted from a Yulius that served it something else again, resuming its
    /// newest conversation, so it gets this Yulius' tools and environment (SPEC-186 SAV-006);
    /// its viewers are told why and follow it (`switched`). `seen` is the conversation's
    /// transcript as it was found idle: written to since, the Cockpit is busy again and stays.
    /// Otherwise the Cockpit stays running as it is when its owner lost access, no subscription
    /// has capacity or its process could not be ended (`Failed`).
    async fn refresh_cockpit(
        self: &Arc<Self>,
        runtime: &Arc<ShellRuntime>,
        seen: Option<(&std::path::Path, u64)>,
    ) -> Refresh {
        let Ok(_starting) = self
            .cockpit_start_slot(runtime.creator(), runtime.seat())
            .await
        else {
            return Refresh::Failed;
        };
        let Ok(_room) = self.chat_room_of(runtime).await else {
            return Refresh::Failed;
        };
        if !runtime.is_live() {
            return Refresh::Ended;
        }
        let owner = match self.deps.store.user(runtime.creator()).await {
            Ok(Some(user)) if user.disabled_at.is_none() => user,
            _ => return Refresh::Failed,
        };
        let Ok(record) = self.cockpit_host(&owner, runtime).await else {
            return Refresh::Failed;
        };
        let Ok(chat) = self.runtime_chat(&owner, runtime).await else {
            return Refresh::Failed;
        };
        let account = match self.place_default_run(None).await {
            Ok(account) => account,
            Err(err) => {
                tracing::info!(error = %err, shell = %runtime.id(), "the cockpit waits for a subscription to restart on");
                return Refresh::Failed;
            }
        };
        // Checked last, right before the end: a prompt sent meanwhile is not cut, nor text its
        // person is still typing into the prompt box (SPEC-487 SES-002).
        if !still_idle(seen) {
            return Refresh::Busy;
        }
        if self.holds_draft(runtime) {
            runtime.refresh.store(REFRESH_HELD, Ordering::SeqCst);
            return Refresh::Busy;
        }
        runtime.notice(REFRESH_NOTICE);
        runtime.switching.store(true, Ordering::SeqCst);
        if !self.end_shells(std::slice::from_ref(runtime)).await {
            // Its process may still run: a second one would write the same conversation.
            runtime.switching.store(false, Ordering::SeqCst);
            tracing::warn!(shell = %runtime.id(), "the cockpit is not restarted: its process could not be ended");
            return Refresh::Failed;
        }
        match self
            .start_cockpit(&owner, &record, chat.as_ref(), &account, false)
            .await
        {
            Ok(started) => {
                tracing::info!(from = %runtime.id(), to = %started.id, "cockpit restarted to get what this Yulius serves");
            }
            // The panel starts it again, resuming the conversation, when it asks for its Cockpit.
            Err(err) => {
                tracing::warn!(error = %err, shell = %runtime.id(), "the cockpit could not start again after an update");
            }
        }
        Refresh::Ended
    }

    /// A usage limit cut the Cockpit's turn (SPEC-074): records it on its subscription
    /// (SUP-003), then starts it again on one with capacity, continuing the turn (SUP-004), or
    /// tells its viewers there is none (SUP-005). Returns whether this Cockpit has ended.
    async fn cockpit_limit_reached(
        self: &Arc<Self>,
        runtime: &Arc<ShellRuntime>,
        limit: ReportedLimit,
    ) -> bool {
        let current = runtime.account.get().cloned();
        tracing::info!(shell = %runtime.id(), account = ?current, scope = ?limit.scope, "usage limit reached in the cockpit");
        // The limit of the model this Cockpit was launched with (SPEC-482 FBK-006), unless it
        // names another one: the model its person switched it to (`/model`, SPEC-493 MDL-002).
        let model = cockpit_model(runtime);
        let family = crate::capacity::model_family(Some(model));
        let ran = crate::supervisor::switched_model(&limit, family);
        if let Some(account) = &current {
            self.record_limit(account, limit, family).await;
        }
        let Ok(_starting) = self
            .cockpit_start_slot(runtime.creator(), runtime.seat())
            .await
        else {
            return false;
        };
        let Ok(_room) = self.chat_room_of(runtime).await else {
            return false;
        };
        if !runtime.is_live() {
            return true;
        }
        // Its owner, still allowed to work here, as at any start.
        let owner = match self.deps.store.user(runtime.creator()).await {
            Ok(Some(user)) if user.disabled_at.is_none() => user,
            _ => return false,
        };
        let Ok(record) = self.cockpit_host(&owner, runtime).await else {
            return false;
        };
        let Ok(chat) = self.runtime_chat(&owner, runtime).await else {
            return false;
        };
        // Off its subscription, unless the model changes: the fallback may run where the default
        // model was refused, and the other way round (SPEC-482 FBK-003); and the default model
        // runs where the model its person switched it to was refused.
        let on = current
            .clone()
            .map(|account| (account, ran.unwrap_or(family)));
        let Ok(account) = self.place_default_run(on).await else {
            runtime.notice(NO_CAPACITY_NOTICE);
            return false;
        };
        let default = yulius_domain::harness::DEFAULT_CLAUDE_MODEL;
        let next = account.fallback.unwrap_or(default);
        if let Some(ran) = ran {
            runtime.notice(&crate::supervisor::switched_back_notice(ran, next));
        } else if let Some(said) =
            crate::supervisor::model_change_notice(default, Some(model), next)
        {
            runtime.notice(&said);
        }
        runtime.switching.store(true, Ordering::SeqCst);
        if !self.end_shells(std::slice::from_ref(runtime)).await {
            // Its process may still run: a second one would write the same conversation, whose
            // transcript the move replaces (SPEC-146 SHE-002). It stays here, live.
            runtime.switching.store(false, Ordering::SeqCst);
            tracing::warn!(shell = %runtime.id(), "the cockpit stays on its subscription: its process could not be ended");
            runtime.notice(COCKPIT_NOT_MOVED);
            return false;
        }
        match self
            .start_cockpit(&owner, &record, chat.as_ref(), &account, true)
            .await
        {
            Ok(started) => {
                tracing::info!(from = %runtime.id(), to = %started.id, account = %account.account.id, model = next, "cockpit moved past a usage limit");
            }
            // The panel starts it again when it asks for its Cockpit, still continuing the turn.
            Err(err) => {
                tracing::warn!(error = %err, shell = %runtime.id(), "the cockpit could not start on another subscription");
                if let Ok(mut pending) = self.shells.cockpit_continue.lock() {
                    pending.insert((runtime.creator().clone(), runtime.seat()));
                }
            }
        }
        true
    }

    /// For a chat's session, its person's chat room lock (SPEC-708 CHT-004), taken after its own
    /// start lock as every start takes them: its restart replaces it while no other chat starts
    /// or makes room, so the bound of live chats holds.
    async fn chat_room_of(
        &self,
        runtime: &ShellRuntime,
    ) -> AppResult<Option<CockpitStartSlot<'_>>> {
        if runtime.chat.is_none() {
            return Ok(None);
        }
        self.chat_room_slot(runtime.creator()).await.map(Some)
    }

    /// The sandbox a running Cockpit starts again in for `owner`: its own, while they may work
    /// there, or for a Global Superagent its host or another (SPEC-427 GSA-005).
    async fn cockpit_host(
        &self,
        owner: &UserRecord,
        runtime: &ShellRuntime,
    ) -> AppResult<SandboxRecord> {
        if runtime.global {
            return self.global_host(owner, Some(runtime.sandbox())).await;
        }
        Ok(self
            .require(owner, runtime.sandbox(), Action::Work)
            .await?
            .0)
    }

    /// Takes the start lock of `user`'s Cockpit at `seat`: one start at a time per user and
    /// seat, other users and seats never wait (CKP-001, SPEC-077 DRS-004).
    pub(crate) async fn cockpit_start_slot(
        &self,
        user: &UserId,
        seat: Seat,
    ) -> AppResult<CockpitStartSlot<'_>> {
        let key = (user.clone(), seat);
        let lock = {
            let mut starts = self
                .shells
                .cockpit_start
                .lock()
                .map_err(AppError::internal)?;
            Arc::clone(starts.entry(key.clone()).or_default())
        };
        let mut slot = CockpitStartSlot {
            app: self,
            key,
            guard: None,
        };
        slot.guard = Some(lock.lock_owned().await);
        Ok(slot)
    }

    async fn launch_cockpit(
        &self,
        user: &UserRecord,
        record: &SandboxRecord,
        runtime: &ShellRuntime,
        credential: crate::model::Secret,
        continue_interrupted: bool,
    ) -> AppResult<Box<dyn crate::ports::session::RunReader>> {
        let (join, lease) = self.isolation_join(record).await?.unzip();
        let space = self.user_space(user, record, join)?;
        let folder = PathBuf::from(runtime.info().folder);
        // The newest conversation of this user here: after `/clear`, the cleared one's successor;
        // none when it could not be resumed last time.
        let newest = match self.deps.harness.newest_claude_session(
            &space.home_host,
            &folder,
            Timestamp(0),
        ) {
            Ok(found) => found.map(|(id, _)| id),
            Err(err) => {
                tracing::warn!(error = %err, user = %user.id, "cockpit conversations unreadable; starting a fresh one");
                None
            }
        };
        let unresumable = self
            .shells
            .cockpit_unresumable
            .lock()
            .ok()
            .and_then(|failed| {
                failed
                    .get(&(user.id.clone(), Seat::Sandbox(record.id.clone())))
                    .cloned()
            });
        let resume = newest.filter(|id| Some(id) != unresumable.as_ref());
        // Yulius attaches the repository's `.mcp.json` servers; Claude Code rejects them here
        // instead of asking the person (SPEC-095 PMC-001, PMC-004).
        let project_mcp_servers = self.import_project_mcp(record).await;
        // The sandbox's MCP servers as its person's task run gets them, the file's included
        // (SPEC-147, SPEC-332).
        let mcp = self
            .mcp_attachments(record, crate::vault::Holder::Person(&user.id))
            .await?;
        let bearer = runtime.cockpit_token(self.deps.crypto.as_ref());
        let memory_base = crate::memory_guard::sandbox_memory_base(&self.sandbox_dir(&record.id));
        runtime
            .redoes
            .store(continue_interrupted && resume.is_some(), Ordering::SeqCst);
        let mut plan = self.deps.harness.plan_cockpit(&CockpitLaunch {
            cwd: folder.clone(),
            sandbox_dir: self.sandbox_dir(&record.id),
            config_dir: space.home.join(".claude"),
            config_dir_host: space.home_host.join(".claude"),
            resume: resume.clone(),
            continue_interrupted: continue_interrupted && resume.is_some(),
            model: runtime.model.get().cloned(),
            credential,
            yulius: Some((
                self.config.internal_url.clone(),
                crate::model::Secret::new(bearer.clone()),
            )),
            project_mcp_servers,
            mcp,
            contained: self.config.contained,
            only_yulius: None,
            memory_base: memory_base.clone(),
        })?;
        if let Some(id) = resume {
            let _ = runtime.resumed.set((id, self.now()));
        }
        if let (Some(program), Some(first)) =
            (self.shells.cockpit_program.get(), plan.argv.first_mut())
        {
            *first = program.to_string_lossy().into_owned();
        }
        // The user's own environment (identity, Git as their GitHub account, ports), then the
        // session's; the shell its Bash tool uses stays the user's login shell.
        let mut env = self.shell_env(record, &space, &self.shell_program(), &folder);
        env.retain(|(key, _)| !plan.env.iter().any(|(k, _)| k == key));
        env.append(&mut plan.env);
        plan.env = env;
        plan.containment = space.containment.clone();
        // Its memory and user-level instructions, read-only (SPEC-652 MEM-001).
        if let crate::ports::session::Containment::Bubblewrap { guard, .. } = &mut plan.containment
        {
            *guard = crate::memory_guard::claude_guard(
                &space.home_host,
                &space.home_host.join(".claude"),
                &space.home.join(".claude"),
                &memory_base,
            )?;
            // Its hooks say why a write there fails (MEM-006).
            if let Some(var) = crate::memory_guard::readonly_paths_env(guard) {
                plan.env.push(var);
            }
        }
        // Behind the egress proxy as a task run is, with its own bearer (SPEC-186 SAV-001).
        self.vault_superagent_setup(record, &user.id, &runtime.run_dir, &bearer, &mut plan)
            .await?;
        let reader = self.spawn_shell(runtime, &plan).await;
        drop(lease);
        let reader = reader?;
        self.save_shell(runtime)?;
        Ok(reader)
    }
}

/// A held Cockpit start lock. Dropped, it forgets the lock when no other start holds or waits for
/// it, so the map keeps only pairs with a start running or waiting (SPEC-077 DRS-005).
pub(crate) struct CockpitStartSlot<'a> {
    app: &'a App,
    key: (UserId, Seat),
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Drop for CockpitStartSlot<'_> {
    fn drop(&mut self) {
        drop(self.guard.take());
        // Under the map's lock nobody can take a new handle on this mutex: a count of one is the
        // map's own.
        if let Ok(mut starts) = self.app.shells.cockpit_start.lock()
            && starts
                .get(&self.key)
                .is_some_and(|lock| Arc::strong_count(lock) == 1)
        {
            starts.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BoxKeys, DRAFT_HOLDS_MS, KeyState, Observation, PASTE_STALE_MS, ReportedLimit, Timestamp,
        TurnState, draft_holds, own_limit, read_box_keys, settled,
    };

    /// A [`TurnState`] read as the running process's own, with its history read: every record
    /// counts.
    struct Observed<'a>(&'a mut TurnState);

    impl Observed<'_> {
        fn observe(&mut self, observation: &Observation, now: Timestamp) {
            self.0.observe(observation, now, true);
        }

        fn idle(&mut self, now: Timestamp) -> bool {
            self.0.idle(now)
        }
    }

    /// SPEC-487 SES-002 (review of slice 9a, F2 to F4): Enter and Ctrl-C empty the prompt box;
    /// a paste's line breaks (also across the frames a long paste is split into), Alt-Enter and
    /// a backslash before Enter are text; Esc, Tab and arrows type nothing.
    #[test]
    fn a_draft_is_text_typed_since_the_box_was_emptied() {
        let read = |data: &[u8]| read_box_keys(data, &mut KeyState::default());
        assert_eq!(read(b"\r"), BoxKeys::Emptied);
        assert_eq!(read(b"deploy it\r"), BoxKeys::Emptied);
        assert_eq!(read(b"\x03"), BoxKeys::Emptied);
        assert_eq!(read(b"deploy"), BoxKeys::Typed);
        assert_eq!(read(b"a\rb"), BoxKeys::Typed, "sent, then typed again");
        assert_eq!(read(b"line one\x1b\r"), BoxKeys::Typed, "Alt-Enter");
        assert_eq!(read(b"\x1b\r"), BoxKeys::Typed, "Alt-Enter on its own");
        assert_eq!(
            read(b"line one\\\r"),
            BoxKeys::Typed,
            "a backslash before Enter"
        );
        for keys in [
            &b"\x1b"[..],
            b"\t",
            b"\x1b[A",
            b"\x1bOP",
            b"\x7f",
            b"\x1b[1;5D",
        ] {
            assert_eq!(read(keys), BoxKeys::Neither, "{keys:?}");
        }
        assert_eq!(read(b"\x1b[200~a\rb\x1b[201~"), BoxKeys::Typed);
        assert_eq!(
            read(b"\x1b[200~a\x1b[201~\r"),
            BoxKeys::Emptied,
            "pasted, then sent"
        );
        let mut state = KeyState::default();
        assert_eq!(
            read_box_keys(b"\x1b[200~first part", &mut state),
            BoxKeys::Typed
        );
        assert_eq!(
            read_box_keys(b"more\r", &mut state),
            BoxKeys::Typed,
            "inside the paste"
        );
        assert_eq!(read_box_keys(b"end\x1b[201~", &mut state), BoxKeys::Typed);
        assert!(!state.in_paste);
        assert_eq!(read_box_keys(b"\r", &mut state), BoxKeys::Emptied);
        // Review of slice 9a, R1: a backslash and the Enter after it, as two frames.
        assert_eq!(read_box_keys(b"line one\\", &mut state), BoxKeys::Typed);
        assert_eq!(
            read_box_keys(b"\r", &mut state),
            BoxKeys::Typed,
            "a line break"
        );
        assert_eq!(
            read_box_keys(b"\r", &mut state),
            BoxKeys::Emptied,
            "then sent"
        );
        // R2: a paste whose end never came is over after a pause without keys.
        let open = KeyState {
            in_paste: true,
            ..KeyState::default()
        };
        assert_eq!(settled(open, 1_000, 1_000 + PASTE_STALE_MS), open);
        assert_eq!(
            settled(open, 1_000, 1_001 + PASTE_STALE_MS),
            KeyState::default()
        );
        assert!(!draft_holds(0, 0, 0, 5));
        assert!(draft_holds(2, 1, 10, 20));
        assert!(!draft_holds(1, 2, 10, 10), "sent in the same millisecond");
        assert!(
            !draft_holds(2, 1, 10, 10 + DRAFT_HOLDS_MS),
            "left for half an hour"
        );
    }

    /// SPEC-486: the Cockpit acts on its own thread's limit, not on one that refused a
    /// workflow's agents (it could not have the workflow resumed after a move).
    #[test]
    fn a_workflow_agent_s_limit_is_not_the_cockpit_s_to_act_on() {
        let resets_at = Some(Timestamp(9_000));
        let at = Some(Timestamp(5_000));
        let scope = yulius_domain::usage::LimitScope::Account;
        let own = Observation::LimitReached {
            resets_at,
            message: "limit".into(),
            window_minutes: Some(300),
            scope,
            at,
        };
        let agents = Observation::WorkflowLimitReached {
            resets_at,
            message: "limit".into(),
            window_minutes: Some(300),
            scope,
            at,
        };
        let limit = ReportedLimit {
            scope,
            window_minutes: Some(300),
            resets_at,
        };
        assert_eq!(own_limit(own), Some((limit, at)));
        assert_eq!(own_limit(agents), None);
        assert_eq!(own_limit(Observation::ContextFull), None);
    }

    /// SPEC-186 SAV-006: a conversation is idle with no turn open and no background work Claude
    /// Code waits for; a Monitor stops counting once it expires. The records are the running
    /// process's: its history is read (`live`), and it started at 0.
    #[test]
    fn a_conversation_is_idle_without_a_turn_or_background_work() {
        let mut state = TurnState::of(0, false);
        let now = Timestamp(1_000);
        let mut turn = Observed(&mut state);
        assert!(turn.idle(now), "nothing happened yet");
        turn.observe(
            &Observation::UserTurn {
                at: None,
                wake: false,
            },
            now,
        );
        assert!(!turn.idle(now));
        turn.observe(&Observation::TurnComplete { at: None }, now);
        assert!(
            !turn.idle(now),
            "a sub-agent's turn ended, not the session's"
        );
        turn.observe(&Observation::TurnComplete { at: Some(now) }, now);
        assert!(turn.idle(now));

        let agent = Observation::BackgroundStarted {
            id: "agent-1".into(),
            agent: true,
            expires_in_ms: None,
            at: Some(now),
        };
        let monitor = Observation::BackgroundStarted {
            id: "monitor-1".into(),
            agent: false,
            expires_in_ms: Some(5_000),
            at: Some(now),
        };
        turn.observe(&agent, now);
        turn.observe(&monitor, now);
        assert!(!turn.idle(Timestamp(5_999)), "both run");
        turn.observe(
            &Observation::BackgroundEnded {
                id: "agent-1".into(),
            },
            now,
        );
        assert!(!turn.idle(Timestamp(5_999)), "the Monitor still runs");
        assert!(turn.idle(Timestamp(6_001)), "the Monitor expired");
        turn.observe(&agent, now);
        assert!(
            !turn.idle(Timestamp(100_000)),
            "an agent runs until it ends"
        );
        assert!(
            turn.idle(Timestamp(now.0 + super::BACKGROUND_WORK_MAX_MS)),
            "or for an hour without a word of its end (SPEC-688 SCF-002)"
        );
        turn.observe(&agent, now);
        turn.observe(
            &Observation::BackgroundEnded {
                id: "agent-1".into(),
            },
            now,
        );
        turn.observe(&Observation::AgentWork { at: None }, now);
        assert!(!turn.idle(now), "woken by a notification");
        turn.observe(&Observation::TurnInterrupted { at: None }, now);
        assert!(turn.idle(now));
        // The API rejected a prompt for a full context: that turn is over too (#213).
        turn.observe(
            &Observation::UserTurn {
                at: None,
                wake: false,
            },
            now,
        );
        turn.observe(&Observation::ContextFull, now);
        assert!(turn.idle(now), "a full context ends the turn");
    }

    /// SPEC-688 SCF-001: only the running process opens a turn or holds background work. A
    /// prompt and a background agent an earlier process recorded (before this one started) are
    /// history, also when nothing ever closed them; a record without a time counts once the
    /// history is read. A closing record closes whatever its time.
    #[test]
    fn what_an_earlier_process_left_open_is_history() {
        let started = 10_000;
        let now = Timestamp(20_000);
        let prompt = |at: Option<i64>| Observation::UserTurn {
            at: at.map(Timestamp),
            wake: false,
        };
        let agent = |at: i64| Observation::BackgroundStarted {
            id: "agent-1".into(),
            agent: true,
            expires_in_ms: None,
            at: Some(Timestamp(at)),
        };
        let mut turn = TurnState::of(started, false);
        turn.observe(&prompt(Some(9_999)), now, false);
        turn.observe(&agent(9_999), now, false);
        turn.observe(
            &Observation::AgentWork {
                at: Some(Timestamp(9_999)),
            },
            now,
            false,
        );
        assert_eq!(turn.open_since(), None, "cut with the earlier process");
        assert!(turn.idle(now), "its agent went with it");
        turn.observe(&prompt(None), now, false);
        assert_eq!(turn.open_since(), None, "no time, while history is read");

        turn.observe(&prompt(Some(started)), now, false);
        assert_eq!(turn.open_since(), Some(started), "this process's own turn");
        turn.observe(&prompt(Some(15_000)), now, true);
        assert_eq!(
            turn.open_since(),
            Some(started),
            "open since its first record"
        );
        turn.observe(
            &Observation::TurnComplete {
                at: Some(Timestamp(9_000)),
            },
            now,
            true,
        );
        assert_eq!(turn.open_since(), None, "a closing record closes");
        turn.observe(&prompt(None), now, true);
        assert_eq!(turn.open_since(), Some(now.0), "no time, read live: now");
        turn.observe(&Observation::TurnInterrupted { at: None }, now, true);
        turn.observe(&agent(started + 1), now, true);
        assert!(!turn.idle(now), "this process's own agent");
    }

    /// SPEC-688 SCF-001 (review of slice 3): a process started to redo the turn its
    /// predecessor was cut in is in that turn from its start, although every record of it is
    /// history and Claude Code's hidden prompt for the redo opens nothing here. A record of
    /// the process that closes the turn ends it. Started without that, the same history is
    /// only history.
    #[test]
    fn a_process_started_to_redo_a_cut_turn_is_in_it_from_its_start() {
        let started = 10_000;
        let now = Timestamp(40_000);
        let cut = [
            Observation::UserTurn {
                at: Some(Timestamp(5_000)),
                wake: false,
            },
            Observation::AgentWork {
                at: Some(Timestamp(6_000)),
            },
        ];
        let mut resumed = TurnState::of(started, false);
        let mut redoing = TurnState::of(started, true);
        for record in &cut {
            resumed.observe(record, now, false);
            redoing.observe(record, now, false);
        }
        assert_eq!(resumed.open_since(), None, "idle at its prompt box");
        assert!(resumed.idle(now));
        assert_eq!(redoing.open_since(), Some(started), "in the redone turn");
        assert!(!redoing.idle(now), "nor restarted for new tools");
        // Its first answer, then the turn's end.
        redoing.observe(
            &Observation::AgentWork {
                at: Some(Timestamp(35_000)),
            },
            now,
            true,
        );
        assert_eq!(redoing.open_since(), Some(35_000));
        redoing.observe(
            &Observation::TurnEnded {
                background_agents: None,
                at: Some(Timestamp(39_000)),
            },
            now,
            true,
        );
        assert_eq!(redoing.open_since(), None, "the redone turn ended");
        assert!(redoing.idle(now));
        // A history that ends in a closed turn leaves nothing to redo.
        let mut nothing = TurnState::of(started, true);
        nothing.observe(&cut[0], now, false);
        nothing.observe(
            &Observation::TurnComplete {
                at: Some(Timestamp(7_000)),
            },
            now,
            false,
        );
        assert_eq!(nothing.open_since(), None);
    }

    /// SPEC-688 SCF-001 (second review of slice 3): for a process started to redo, a turn that
    /// a usage limit ended is open. Claude Code writes the limit's record and then the turn's
    /// closing record; the step back removes both, and one that failed leaves them while Claude
    /// Code redoes the turn all the same. A record of the new process closes it. A turn that
    /// went on after an earlier limit and then ended is closed, and a process that redoes
    /// nothing reads the same records as history.
    #[test]
    fn a_turn_a_limit_ended_is_open_for_the_process_that_redoes_it() {
        let started = 10_000;
        let now = Timestamp(40_000);
        let at = |ms: i64| Some(Timestamp(ms));
        let limit = Observation::LimitReached {
            resets_at: at(90_000),
            message: "limit".into(),
            window_minutes: Some(300),
            scope: yulius_domain::usage::LimitScope::Account,
            at: at(7_000),
        };
        let ended = |ms: i64| Observation::TurnEnded {
            background_agents: None,
            at: at(ms),
        };
        let cut = [
            Observation::UserTurn {
                at: at(5_000),
                wake: false,
            },
            Observation::AgentWork { at: at(6_000) },
            limit,
            ended(7_001),
        ];
        let mut resumed = TurnState::of(started, false);
        let mut redoing = TurnState::of(started, true);
        for record in &cut {
            resumed.observe(record, now, false);
            redoing.observe(record, now, false);
        }
        assert_eq!(resumed.open_since(), None, "it redoes nothing: history");
        assert_eq!(
            redoing.open_since(),
            Some(started),
            "the limit's own end of the turn closes nothing"
        );
        assert!(!redoing.idle(now));
        redoing.observe(&ended(39_000), now, true);
        assert_eq!(redoing.open_since(), None, "a record of its own closes it");

        // After an earlier limit the turn went on and ended: nothing is left to redo.
        let mut later = TurnState::of(started, true);
        for record in &cut {
            later.observe(record, now, false);
        }
        later.observe(&Observation::AgentWork { at: at(8_000) }, now, false);
        later.observe(&Observation::TurnComplete { at: at(9_000) }, now, false);
        assert_eq!(later.open_since(), None, "it went on and ended");
    }

    /// SPEC-688 SCF-002: a turn's closing record says how many agents and workflows Claude Code
    /// still waits for, and nothing when it waits for none: an agent whose end was never
    /// recorded ends there. A count keeps it; a Monitor ends only by its own end or expiry.
    #[test]
    fn a_turn_s_end_that_waits_for_no_agent_ends_the_agents() {
        let now = Timestamp(1_000);
        let ended = |pending: Option<u32>| Observation::TurnEnded {
            background_agents: pending,
            at: Some(now),
        };
        let launch = |id: &str, agent: bool| Observation::BackgroundStarted {
            id: id.into(),
            agent,
            expires_in_ms: (!agent).then_some(60_000),
            at: Some(now),
        };
        let mut state = TurnState::of(0, false);
        let mut turn = Observed(&mut state);
        turn.observe(&launch("agent-1", true), now);
        turn.observe(&ended(Some(1)), now);
        assert!(!turn.idle(now), "Claude Code waits for it");
        turn.observe(&ended(None), now);
        assert!(turn.idle(now), "it waits for none");
        turn.observe(&launch("agent-2", true), now);
        turn.observe(&ended(Some(0)), now);
        assert!(turn.idle(now), "nor with a count of none");
        turn.observe(&launch("monitor-1", false), now);
        turn.observe(&ended(None), now);
        assert!(!turn.idle(now), "a Monitor is not an agent");
        assert!(turn.idle(Timestamp(now.0 + 60_000)), "it expires");
    }

    /// Review round 1: a conversation that grew after it was found idle (a prompt sent meanwhile)
    /// is not cut by the restart.
    #[test]
    fn a_transcript_that_grew_since_it_was_idle_is_not_cut()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("conv-1.jsonl");
        std::fs::write(&path, "{}\n")?;
        let seen = super::transcript_len(&path);
        assert!(super::still_idle(Some((path.as_path(), seen))));
        assert!(super::still_idle(None), "no conversation: nothing to cut");
        std::fs::write(&path, "{}\n{\"type\":\"user\"}\n")?;
        assert!(!super::still_idle(Some((path.as_path(), seen))));
        Ok(())
    }
}
