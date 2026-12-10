//! Provider accounts (subscriptions): add, see usage, remove, and the native login flow
//! (SPEC-001 ROT-001/002/009, ACC-009; SPEC-002 ADR-05, ADR-17, §7.2 "Login", §8). There are no
//! priorities or switches to manage: the pool policy decides (F 2026-10-10).
//!
//! Each login runs the provider CLI's own sign-in (`claude setup-token`, or `codex login
//! --device-auth` for a Codex account, SPEC-503 CDX-005) in a server-owned PTY through the process
//! host, with a temporary config directory under `<data_dir>/logins/<login_id>/`. A Codex account
//! may instead be given an OpenAI API key, which becomes its `auth.json` without a sign-in. Viewers (instance administrators) watch it
//! through a [`Hub`]; every output chunk passes through the harness masker first, so a Claude
//! token never reaches a browser. A bounded copy of the raw output is kept in memory for token
//! extraction. On exit the credential is sealed into the account, the temporary directory is
//! overwritten and removed, and `account.updated` is published.
//!
//! A subscription can also be connected, or repaired, with a token `claude setup-token` printed
//! elsewhere (SPEC-502, ADR-0352): its shape is checked, Claude's profile is asked once (a 401
//! refuses it), and it is sealed and stored exactly like a captured token, with no terminal.
//!
//! Bounds: one active login per account (a new one replaces the old), at most
//! [`MAX_ACTIVE_LOGINS`] at once, [`LOGIN_RAW_MAX`] bytes of raw output, [`LOGIN_TIMEOUT`] per
//! login, [`LOGIN_VIEWERS_MAX`] viewers per login.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use yulius_contracts::api::admin::{
    AccountLoginStarted, AccountUsageView, AccountView, CreateAccount, ImportAccountAuth,
    ReplaceAccountToken, TokenTotalsView, UpdateAccount, UsageWindowView,
};
use yulius_contracts::events::UiEvent;
use yulius_contracts::terminal::TerminalServerMsg;
use yulius_domain::harness::{
    CLAUDE_TOKEN_MIN_BODY, CLAUDE_TOKEN_PREFIX, CODEX_AUTH_MAX_BYTES as CODEX_LOGIN_AUTH_MAX,
    DEFAULT_CLAUDE_MODEL, Harness, OFFERED_CLAUDE_MODELS, Provider,
};
use yulius_domain::ids::AccountId;
use yulius_domain::time::Timestamp;
use yulius_domain::usage::{AccountUsage, ModelFamily, UsageWindow};
use zeroize::{Zeroize, Zeroizing};

use crate::auth::{AuthContext, rfc3339};
use crate::context::App;
use crate::error::{AppError, AppResult};
use crate::hub::{Hub, Subscription};
use crate::model::{AccountChange, AccountRecord, AccountStatus, AttemptRecord, Sealed, Secret};
use crate::ports::harness::OutputMasker;
use crate::ports::session::{
    Containment, LaunchPlan, PlannedFile, RunEvent, RunExit, RunInspection, RunReader, RunSignal,
    RunWriter,
};
use crate::ports::usage::{EMAIL_MAX, UsageFailure, UsageFailureKind, plausible_email};
use crate::usage_json;

/// Maximum duration of one login before its process is stopped.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long a sign-in may run on after its output first held a complete token before it is
/// stopped and the token sealed (SPEC-243 LGN-001). `claude setup-token` exits by itself 500 ms
/// after printing the token.
pub const TOKEN_EXIT_GRACE: Duration = Duration::from_secs(5);
/// PTY width of login terminals: wide enough that tokens and URLs never wrap (the Antigravity
/// CLI's Google sign-in link is 704 characters, and the CLI breaks it at the width; SPEC-505),
/// and no wider than the process host accepts (#1414).
pub const LOGIN_COLS: u16 = yulius_contracts::ptyhost::MAX_DIMENSION;
/// PTY height of login terminals.
pub const LOGIN_ROWS: u16 = 40;
/// Raw output kept in memory for token extraction (the newest bytes win).
pub const LOGIN_RAW_MAX: usize = 64 * 1024;
/// Logins running at the same time (instance-wide).
pub const MAX_ACTIVE_LOGINS: usize = 8;
/// Viewers per login terminal.
pub const LOGIN_VIEWERS_MAX: u64 = 16;
/// How long a finished login stays visible to (re)connecting viewers.
pub const FINISHED_LOGIN_RETENTION_MS: i64 = 10 * 60 * 1000;
/// Logins kept in memory (running plus recently finished).
pub const MAX_RETAINED_LOGINS: usize = 32;
/// Largest keyboard input frame accepted from a viewer.
pub const LOGIN_INPUT_MAX: usize = 64 * 1024;
/// Longest account label.
pub const LABEL_MAX: usize = 80;
/// Longest pasted token, prefix included (SPEC-502 TKP-003).
pub const PASTED_TOKEN_MAX: usize = 512;
/// Why a pasted token was not taken: its shape (never the token itself).
const PASTED_TOKEN_SHAPE: &str = "the token must be what claude setup-token prints: \
     sk-ant-oat01- followed by letters, digits, - and _ (at most 512 characters)";
/// The refusal of a pasted token for a Codex subscription (SPEC-503 CDX-015).
const PASTED_TOKEN_CLAUDE_ONLY: &str = "a pasted token is only for an anthropic (Claude) account";
/// Why a pasted token was not taken: Claude refused it.
const PASTED_TOKEN_REFUSED: &str = "Claude did not accept this token; make a new one with \
     claude setup-token and paste it again";

/// Wait for the process to exit after a stop request before killing its host.
const STOP_WAIT: Duration = Duration::from_secs(10);
/// How long a cancel request waits for the sign-in to end (stop, seal or wipe included).
const CANCEL_WAIT: Duration = Duration::from_secs(15);
/// Raw bytes before a new output chunk that are scanned with it for a token: at least the token
/// prefix plus its minimum body, so a token split across chunks is found.
const TOKEN_LOOKBACK: usize = 64;
/// Grace given to the process on a stop request before the host escalates.
const STOP_GRACE_MS: u32 = 2_000;
/// Secure-deletion walk bounds.
const WIPE_MAX_DEPTH: usize = 16;
const WIPE_MAX_ENTRIES: usize = 10_000;

/// Phase of a login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginPhase {
    /// The CLI is running.
    Running,
    /// A credential was sealed into the account.
    Succeeded,
    /// The login ended without a credential.
    Failed,
    /// Replaced by a newer login or the account was deleted.
    Cancelled,
}

impl LoginPhase {
    /// Wire name used in terminal `state`/`exit` frames.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "ok",
            Self::Failed => "error",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Raw login output, bounded to the newest [`LOGIN_RAW_MAX`] bytes. It holds the token in
/// plaintext, so it is one allocation of the bound that never grows (growing would free an
/// earlier copy unzeroed) and is zeroed whole when wiped or dropped (SPEC-404 ALG-001, #731).
struct RawOutput {
    bytes: Vec<u8>,
}

impl Default for RawOutput {
    fn default() -> Self {
        Self {
            bytes: Vec::with_capacity(LOGIN_RAW_MAX),
        }
    }
}

impl RawOutput {
    fn push(&mut self, chunk: &[u8]) {
        let chunk = &chunk[chunk.len().saturating_sub(LOGIN_RAW_MAX)..];
        let excess = (self.bytes.len() + chunk.len()).saturating_sub(LOGIN_RAW_MAX);
        self.bytes.drain(..excess);
        self.bytes.extend_from_slice(chunk);
    }

    /// Overwrites the whole allocation with zeros (volatile writes), past the end of the output
    /// too; the output reads as zeros afterwards.
    fn wipe(&mut self) {
        self.bytes.resize(self.bytes.capacity(), 0);
        self.bytes.as_mut_slice().zeroize();
    }
}

impl Drop for RawOutput {
    fn drop(&mut self) {
        self.wipe();
    }
}

/// One running or recently finished login.
pub struct LoginSession {
    id: String,
    account_id: AccountId,
    provider: Provider,
    dir: PathBuf,
    hub: Hub,
    raw: Mutex<RawOutput>,
    writer: tokio::sync::Mutex<Option<Box<dyn RunWriter>>>,
    phase: Mutex<(LoginPhase, Option<i32>)>,
    /// Why the sign-in failed, once it did: its viewers are told this, whatever the account's
    /// own error says (a refused subscription keeps Claude's reason, SPEC-483 SGN-001).
    failure: Mutex<Option<String>>,
    cancelled: AtomicBool,
    /// The Antigravity CLI wrote its token file and runs on for the rest of its setup, until the
    /// person ends the sign-in (SPEC-515): its terminal's state says `signed_in`.
    signed_in: AtomicBool,
    /// An imported `auth.json` replaced the account's sign-in: whatever this one holds is not
    /// stored (SPEC-503 IMP-001).
    superseded: AtomicBool,
    cancel: Notify,
    /// Notified once the sign-in has ended (its phase is final).
    ended: Notify,
    finished_at: AtomicI64,
}

impl LoginSession {
    fn phase(&self) -> (LoginPhase, Option<i32>) {
        self.phase
            .lock()
            .map(|p| *p)
            .unwrap_or((LoginPhase::Failed, None))
    }

    fn is_running(&self) -> bool {
        self.phase().0 == LoginPhase::Running
    }

    fn failure(&self) -> Option<String> {
        self.failure.lock().ok().and_then(|why| why.clone())
    }

    fn request_cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel.notify_one();
    }
}

/// In-memory registry of logins (owned by [`App`]).
#[derive(Default)]
pub struct LoginRegistry {
    sessions: Mutex<HashMap<String, Arc<LoginSession>>>,
    /// Serializes login starts so the per-account and global bounds hold under races.
    start: tokio::sync::Mutex<()>,
    timeout_ms: AtomicU64,
    token_grace_ms: AtomicU64,
}

/// A viewer's handle on a login terminal (used by the WebSocket route).
pub struct LoginTerminal {
    session: Arc<LoginSession>,
}

impl LoginTerminal {
    /// Subscribes a viewer: masked snapshot plus subsequent masked frames.
    #[must_use]
    pub fn subscribe(&self) -> Subscription {
        self.session.hub.subscribe()
    }

    /// Marks a viewer gone.
    pub fn unsubscribe(&self) {
        self.session.hub.unsubscribe();
    }

    /// Current `state` frame: its status is the phase, or `signed_in` while an Antigravity
    /// sign-in that holds its token file runs on for its setup (SPEC-515).
    #[must_use]
    pub fn state(&self) -> TerminalServerMsg {
        let (phase, _) = self.session.phase();
        let status =
            if phase == LoginPhase::Running && self.session.signed_in.load(Ordering::SeqCst) {
                "signed_in"
            } else {
                phase.as_str()
            };
        TerminalServerMsg::State {
            parked_screen: false,
            attempt_seq: None,
            harness: Some(self.session.provider.harness().as_str().to_owned()),
            cols: LOGIN_COLS,
            rows: LOGIN_ROWS,
            can_write: phase == LoginPhase::Running,
            controller: true,
            status: status.to_owned(),
        }
    }

    /// The `exit` frame once the login has finished.
    #[must_use]
    pub fn exit(&self) -> Option<TerminalServerMsg> {
        let (phase, code) = self.session.phase();
        (phase != LoginPhase::Running).then(|| TerminalServerMsg::Exit {
            status: phase.as_str().to_owned(),
            code,
            cause: self.session.failure(),
        })
    }

    /// Writes viewer keyboard input to the login process.
    ///
    /// # Errors
    /// `Invalid` for oversized input, `Conflict` once the login has ended.
    pub async fn input(&self, data: &[u8]) -> AppResult<()> {
        if data.len() > LOGIN_INPUT_MAX {
            return Err(AppError::Invalid("input frame too large".into()));
        }
        if !self.session.is_running() {
            return Err(AppError::Conflict("the sign-in has ended".into()));
        }
        let mut writer = self.session.writer.lock().await;
        match writer.as_mut() {
            Some(w) => w.input(data).await,
            None => Err(AppError::Conflict("the sign-in has ended".into())),
        }
    }
}

/// The credentials file a Codex sign-in wrote at `path`, when it is a plain file within
/// [`CODEX_LOGIN_AUTH_MAX`] and `problem` finds none in it. It is opened without following a link
/// and read bounded, as the sign-in's process writes it; a refused copy is zeroed.
fn read_login_file(
    path: &Path,
    problem: impl FnOnce(&[u8]) -> Option<String>,
) -> Result<Vec<u8>, String> {
    use crate::files::Bounded;
    let missing = || "the Codex sign-in did not store credentials".to_owned();
    let unusable = || "the Codex credentials file is not usable".to_owned();
    let unreadable = || "the Codex credentials file could not be read".to_owned();
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(missing());
    };
    let dir = crate::files::open_dirs_below(folder, &[], false).map_err(|_| missing())?;
    let bytes = match crate::files::read_bounded_at(&dir, name, CODEX_LOGIN_AUTH_MAX) {
        Ok(Bounded::Bytes(mut bytes)) => std::mem::take(&mut *bytes),
        Ok(Bounded::NotPlain) => return Err(unusable()),
        Ok(Bounded::TooLarge) => return Err("the Codex credentials file is too large".into()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(missing()),
        // A link, or a socket (which cannot be opened).
        Err(err)
            if matches!(
                err.raw_os_error(),
                Some(nix::libc::ELOOP | nix::libc::ENXIO)
            ) =>
        {
            return Err(unusable());
        }
        Err(_) => return Err(unreadable()),
    };
    match problem(&bytes) {
        None => Ok(bytes),
        Some(why) => {
            scrub(Some(bytes));
            Err(why)
        }
    }
}

/// Best-effort zeroing of a plaintext copy before it is freed.
fn scrub(bytes: Option<Vec<u8>>) {
    if let Some(mut bytes) = bytes {
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

/// How the login process ended.
enum Ending {
    Exited(RunExit),
    /// A complete token was in the output and the CLI ran on past [`TOKEN_EXIT_GRACE`] (not for
    /// Antigravity, whose setup goes on after its token file: SPEC-515).
    Captured,
    TimedOut,
    Cancelled,
    Lost,
}

fn window_view(w: &UsageWindow) -> UsageWindowView {
    UsageWindowView {
        used_percent: w.known_percent(),
        resets_at: w.resets_at.map(rfc3339),
        window_minutes: w.window_minutes,
    }
}

/// API view of a usage snapshot; unknown windows stay `null`.
#[must_use]
pub fn usage_view(usage: &AccountUsage) -> AccountUsageView {
    AccountUsageView {
        primary: usage.primary.as_ref().map(window_view),
        secondary: usage.secondary.as_ref().map(window_view),
        weekly_opus: usage.weekly_opus.as_ref().map(window_view),
        weekly_sonnet: usage.weekly_sonnet.as_ref().map(window_view),
        weekly_fable: usage.weekly_fable.as_ref().map(window_view),
        limit_reached: usage.limit_reached,
        limit_resets_at: usage.limit_resets_at.map(rfc3339),
        observed_at: usage.observed_at.map(rfc3339),
    }
}

/// Parsed usage of an account record (absent or malformed → unknown).
#[must_use]
pub fn account_usage(account: &AccountRecord) -> AccountUsage {
    account
        .usage_json
        .as_deref()
        .map(usage_json::from_json)
        .unwrap_or_default()
}

/// Attempts in `live` that use `account`. The counts people see pass working attempts, so a Done
/// task does not count on its subscription (SPEC-057).
#[must_use]
pub fn in_use_count(account: &AccountId, live: &[AttemptRecord]) -> u32 {
    u32::try_from(
        live.iter()
            .filter(|a| a.account_id.as_ref() == Some(account))
            .count(),
    )
    .unwrap_or(u32::MAX)
}

/// Full API view of an account.
#[must_use]
pub fn account_view(account: &AccountRecord, live: &[AttemptRecord]) -> AccountView {
    AccountView {
        id: account.id.to_string(),
        provider: account.provider.as_str().to_owned(),
        label: account.label.clone(),
        status: account.status.as_str().to_owned(),
        usage: usage_view(&account_usage(account)),
        last_error: account.last_error.clone(),
        email: account.email.clone(),
        email_typed: account.email_typed,
        in_use_by: in_use_count(&account.id, live),
        tokens_24h: None,
        tokens_7d: None,
        billing: None,
        usage_read: None,
    }
}

fn totals_view(tokens: Option<&crate::model::AccountTokens>) -> TokenTotalsView {
    tokens.map_or_else(TokenTotalsView::default, |t| TokenTotalsView {
        runs: t.runs,
        tasks: t.tasks,
        input: t.input,
        output: t.output,
        cache_read: t.cache_read,
        cache_write: t.cache_write,
        cost_usd: None,
    })
}

/// What the runs started on `account` since `since` would cost at standard API list prices
/// (SPEC-110 TUS-004): the runs that reported usage and whose model has a price; `None` when
/// none did.
fn account_cost(
    runs: &[crate::model::TokenRunRecord],
    account: &AccountId,
    since: Timestamp,
) -> Option<f64> {
    runs.iter()
        .filter(|r| r.account_id.as_ref() == Some(account) && r.started_at >= since)
        .filter_map(|r| {
            let m = r.metrics.as_ref()?;
            let used = [m.input_tokens, m.output_tokens, m.cache_read, m.cache_write];
            if used.iter().all(Option::is_none) {
                return None;
            }
            let totals = yulius_domain::usage::TokenUsage {
                input: m.input_tokens,
                output: m.output_tokens,
                cache_read: m.cache_read,
                cache_write: m.cache_write,
            };
            // A Codex subagent's part at its own model (SPEC-619 CSA-4). The time only dates the
            // Ultrafast rate, which this Standard cost does not use.
            yulius_domain::pricing::run_cost(m.model.as_deref(), totals, &m.parts, since)
                .map(|cost| cost.standard)
        })
        .reduce(|a, b| a + b)
}

/// One day in milliseconds.
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Prefix of an account's `last_error` that is a note about reading its usage, not a broken
/// account (the UI shows it quietly, ROT-009).
pub const USAGE_NOTE_PREFIX: &str = "usage: ";
/// Back-off after a failed usage request that gave no `Retry-After` (ROT-009).
pub const USAGE_BACKOFF_MS: i64 = 30 * 60 * 1000;
/// A usage round skips a subscription whose usage was read (by a session or the provider) this
/// recently ([`AccountUsage::observed_at`]).
pub const USAGE_FRESH_MS: i64 = 90 * 1000;
/// Opening the subscriptions list asks for a usage round at most this often (F 2026-10-11:
/// "usage should be updated more often + every time someone loads its screen").
pub const USAGE_ON_DEMAND_MS: i64 = 30 * 1000;
/// Back-off after the usage endpoint refused a sign-in that may not read usage (a
/// `setup-token`, ADR-17): asked again once a day in case the sign-in changed.
pub const USAGE_NOT_SHARED_BACKOFF_MS: i64 = DAY_MS;
/// How soon after a successful reading an account is asked again (each reading of an idle
/// subscription is one real request).
pub const USAGE_READ_EVERY_MS: i64 = 5 * 60 * 1000;
/// Longest back-off taken from a provider's `Retry-After`.
pub const USAGE_BACKOFF_MAX_MS: i64 = 2 * 60 * 60 * 1000;
/// The longest a refresh waits for the provider (SPEC-473 RFR-003): under the 30 s the web
/// client waits for an answer, so the page always gets one.
pub const USAGE_REFRESH_DEADLINE: Duration = Duration::from_secs(25);
/// What a refresh says when the subscription was signed in again while its usage was read
/// (SPEC-473 RFR-005).
pub const SIGNED_IN_MEANWHILE: &str =
    "This subscription was signed in again while its usage was read; refresh it once more.";
/// What a refresh says when its deadline passed (SPEC-473 RFR-003).
pub const REFRESH_TOO_SLOW: &str =
    "Claude took too long to answer; what it had answered by then is stored.";
/// What a refresh says when the provider did not answer the question about a stored limit
/// (SPEC-473 RFR-004).
pub const LIMIT_UNASKED: &str =
    "Claude did not answer when asked whether the limit still holds; the limit stays as it was.";

fn validate_label(label: &str) -> AppResult<String> {
    let label = label.trim();
    if label.is_empty() || label.chars().count() > LABEL_MAX || label.chars().any(char::is_control)
    {
        return Err(AppError::Invalid(format!(
            "label must be 1 to {LABEL_MAX} printable characters"
        )));
    }
    Ok(label.to_owned())
}

/// The email a person typed for an account (SPEC-463 EML-003), trimmed: `None` when it is empty
/// (the email is removed), else an address by the rule Claude's own answer passes.
fn validate_typed_email(email: &str) -> AppResult<Option<String>> {
    if email.trim().is_empty() {
        return Ok(None);
    }
    plausible_email(email).map(Some).ok_or_else(|| {
        AppError::Invalid(format!(
            "email must be an address like name@example.com, at most {EMAIL_MAX} characters \
             (empty removes it)"
        ))
    })
}

/// A pasted token's working copy, zeroed when it is dropped: also when the request is dropped
/// while Claude's profile is asked (a client that goes away).
struct PastedToken(Secret);

impl PastedToken {
    fn wipe(&mut self) {
        self.0.zeroize();
        #[cfg(test)]
        PASTED_WIPES.with(|wipes| wipes.set(wipes.get() + 1));
    }
}

impl Drop for PastedToken {
    fn drop(&mut self) {
        self.wipe();
    }
}

#[cfg(test)]
thread_local! {
    /// Wipes of pasted tokens on this thread, so a test sees that dropping one wipes it.
    static PASTED_WIPES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The pasted token, trimmed, when it has the shape `claude setup-token` prints (SPEC-502
/// TKP-003); `Invalid` otherwise, with a message that never holds the input.
fn pasted_token(token: &str) -> AppResult<PastedToken> {
    let token = token.trim();
    let shaped = token.len() <= PASTED_TOKEN_MAX
        && token.strip_prefix(CLAUDE_TOKEN_PREFIX).is_some_and(|body| {
            body.len() >= CLAUDE_TOKEN_MIN_BODY
                && body
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    if shaped {
        Ok(PastedToken(Secret::new(token.to_owned())))
    } else {
        Err(AppError::Invalid(PASTED_TOKEN_SHAPE.into()))
    }
}

fn human_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 60 {
        format!("{} minutes", secs.div_ceil(60))
    } else {
        format!("{} ms", d.as_millis())
    }
}

pub(crate) fn actor(ctx: &AuthContext) -> String {
    ctx.user.label()
}

fn mask_whole(masker: &mut dyn OutputMasker, bytes: &[u8]) -> Vec<u8> {
    let mut out = masker.push(bytes);
    out.extend(masker.finish());
    out
}

fn create_private_dir(path: &Path) -> AppResult<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path).map_err(AppError::internal)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
        .map_err(AppError::internal)
}

/// Overwrites every regular file under `dir` with zeros, syncs it, then removes the tree.
/// Symlinks are removed, never followed. Best effort: on copy-on-write or flash storage the old
/// blocks may survive; the plaintext never leaves the data directory either way.
pub fn secure_delete(dir: &Path) {
    fn wipe(path: &Path, depth: usize, budget: &mut usize) {
        if depth > WIPE_MAX_DEPTH || *budget == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            if *budget == 0 {
                return;
            }
            *budget -= 1;
            let Ok(meta) = entry.file_type() else {
                continue;
            };
            let p = entry.path();
            if meta.is_dir() {
                wipe(&p, depth + 1, budget);
            } else if meta.is_file() {
                overwrite(&p);
            }
        }
    }
    fn overwrite(path: &Path) {
        use std::io::Write as _;
        let Ok(mut file) = std::fs::OpenOptions::new().write(true).open(path) else {
            return;
        };
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        let zeros = [0u8; 8192];
        let mut left = len;
        while left > 0 {
            let n = usize::try_from(left.min(zeros.len() as u64)).unwrap_or(zeros.len());
            if file.write_all(&zeros[..n]).is_err() {
                break;
            }
            left -= n as u64;
        }
        let _ = file.sync_all();
    }
    if std::fs::symlink_metadata(dir).is_err() {
        return;
    }
    let mut budget = WIPE_MAX_ENTRIES;
    wipe(dir, 0, &mut budget);
    if let Err(err) = std::fs::remove_dir_all(dir) {
        tracing::warn!(error = %err, "could not remove a login directory");
    }
}

impl App {
    fn login_timeout(&self) -> Duration {
        match self.logins.timeout_ms.load(Ordering::SeqCst) {
            0 => LOGIN_TIMEOUT,
            ms => Duration::from_millis(ms),
        }
    }

    /// Overrides [`LOGIN_TIMEOUT`] for this instance (configuration and tests).
    pub fn set_account_login_timeout(&self, timeout: Duration) {
        let ms = u64::try_from(timeout.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        self.logins.timeout_ms.store(ms, Ordering::SeqCst);
    }

    fn token_grace(&self) -> Duration {
        match self.logins.token_grace_ms.load(Ordering::SeqCst) {
            0 => TOKEN_EXIT_GRACE,
            ms => Duration::from_millis(ms),
        }
    }

    /// Overrides [`TOKEN_EXIT_GRACE`] for this instance (tests).
    pub fn set_account_login_token_grace(&self, grace: Duration) {
        let ms = u64::try_from(grace.as_millis()).unwrap_or(u64::MAX).max(1);
        self.logins.token_grace_ms.store(ms, Ordering::SeqCst);
    }

    fn usage_refresh_deadline(&self) -> Duration {
        match self.capacity.refresh_deadline_ms.load(Ordering::SeqCst) {
            0 => USAGE_REFRESH_DEADLINE,
            ms => Duration::from_millis(ms),
        }
    }

    /// Overrides [`USAGE_REFRESH_DEADLINE`] for this instance (tests).
    pub fn set_usage_refresh_deadline(&self, deadline: Duration) {
        let ms = u64::try_from(deadline.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        self.capacity
            .refresh_deadline_ms
            .store(ms, Ordering::SeqCst);
    }

    fn logins_dir(&self) -> PathBuf {
        self.config.data_dir.join("logins")
    }

    pub(crate) fn publish_account(&self, view: AccountView) {
        self.events.publish(
            None,
            true,
            UiEvent::AccountUpdated {
                account: Box::new(view),
            },
        );
    }

    pub(crate) async fn publish_account_id(&self, id: &AccountId) {
        let store = &self.deps.store;
        if let (Ok(Some(account)), Ok(live)) =
            (store.account(id).await, self.working_attempts().await)
            && let Ok(view) = self.account_view_with_billing(&account, &live).await
        {
            self.publish_account(view);
        }
    }

    pub(crate) async fn load_account(&self, id: &str) -> AppResult<AccountRecord> {
        let id = AccountId::parse(id).map_err(|_| AppError::NotFound)?;
        self.deps
            .store
            .account(&id)
            .await?
            .ok_or(AppError::NotFound)
    }

    /// Lists accounts with usage and live use (ROT-009).
    ///
    /// # Errors
    /// `Forbidden` for non-administrators.
    pub async fn list_accounts(self: &Arc<Self>, ctx: &AuthContext) -> AppResult<Vec<AccountView>> {
        self.require_instance_admin(ctx)?;
        let store = &self.deps.store;
        let live = self.working_attempts().await?;
        let now = self.now();
        // Opening the list reads usage again in the background (within each subscription's
        // back-off); the cards update as the readings arrive.
        let due = self
            .capacity
            .usage_asked
            .lock()
            .map(|mut last| {
                let due = last.is_none_or(|at| now.millis_since(at) >= USAGE_ON_DEMAND_MS);
                if due {
                    *last = Some(now);
                }
                due
            })
            .unwrap_or(false);
        if due {
            let app = Arc::clone(self);
            tokio::spawn(async move { app.refresh_usage_shared().await });
        }
        let day = store.account_tokens(now.plus_millis(-DAY_MS)).await?;
        let week = store.account_tokens(now.plus_millis(-7 * DAY_MS)).await?;
        let runs = store.token_runs(now.plus_millis(-7 * DAY_MS)).await?;
        let mut billing = self.billing_views().await?;
        let find = |list: &[crate::model::AccountTokens], id: &str| {
            list.iter().find(|t| t.account_id == id).cloned()
        };
        Ok(store
            .accounts()
            .await?
            .iter()
            .map(|a| {
                let mut view = account_view(a, &live);
                view.billing = billing.remove(&a.id);
                let cost = |days: i64| account_cost(&runs, &a.id, now.plus_millis(-days * DAY_MS));
                view.tokens_24h = Some(TokenTotalsView {
                    cost_usd: cost(1),
                    ..totals_view(find(&day, a.id.as_str()).as_ref())
                });
                view.tokens_7d = Some(TokenTotalsView {
                    cost_usd: cost(7),
                    ..totals_view(find(&week, a.id.as_str()).as_ref())
                });
                view
            })
            .collect())
    }

    /// Asks the provider for the account's current usage windows and stores them (ROT-009),
    /// then asks it about each usage limit stored for the account, so that a limit a person
    /// lifted ends now and one recorded without a reset gets it (SPEC-473,
    /// `ask_about_limits`). A failure of either is recorded as the account's usage note
    /// and returned; what was stored about the limit stays.
    ///
    /// # Errors
    /// `Forbidden` for non-admins, `NotFound`, `Conflict` without a credential, `Upstream` when
    /// the provider does not answer usefully.
    pub async fn refresh_account_usage(
        &self,
        ctx: &AuthContext,
        id: &str,
    ) -> AppResult<AccountView> {
        self.require_instance_admin(ctx)?;
        let id = AccountId::parse(id).map_err(|_| AppError::NotFound)?;
        let store = &self.deps.store;
        let account = store.account(&id).await?.ok_or(AppError::NotFound)?;
        if account.credential.is_none() {
            return Err(AppError::Conflict(
                "the account is not signed in yet".into(),
            ));
        }
        // One deadline for the reading and the questions: a provider that hangs ends the
        // refresh with a sentence, and what its finished steps stored stays (each one stores
        // under the usage lock, or nothing).
        let refreshed = tokio::time::timeout(
            self.usage_refresh_deadline(),
            self.read_usage_and_limits(&account),
        )
        .await;
        let refreshed = match refreshed {
            Ok(refreshed) => refreshed,
            Err(_) => {
                self.note_usage(&account, Some(REFRESH_TOO_SLOW)).await;
                Err(UsageFailure::new(REFRESH_TOO_SLOW))
            }
        };
        let usage_read = refreshed.map_err(|failure| AppError::Upstream(failure.message))?;
        let updated = store.account(&id).await?.ok_or(AppError::NotFound)?;
        let mut view = self
            .account_view_with_billing(&updated, &self.working_attempts().await?)
            .await?;
        view.usage_read = Some(usage_read);
        let now = self.now();
        view.tokens_24h = Some(totals_view(
            store
                .account_tokens(now.plus_millis(-DAY_MS))
                .await?
                .iter()
                .find(|t| t.account_id == id.as_str()),
        ));
        view.tokens_7d = Some(totals_view(
            store
                .account_tokens(now.plus_millis(-7 * DAY_MS))
                .await?
                .iter()
                .find(|t| t.account_id == id.as_str()),
        ));
        Ok(view)
    }

    /// A refresh's two steps (SPEC-473): the usage is read, then the provider is asked about
    /// each limit stored for the account. A reading the provider will not give for now (the
    /// sign-in may not read usage, or the request is throttled) does not stop the questions; a
    /// refused sign-in or a request that failed does. A sign-in that may not read usage is not
    /// a failure: its sessions report it (ADR-17).
    ///
    /// `Ok` says whether the usage was read: by the reading, or with an answer that carried
    /// both of the subscription's windows.
    async fn read_usage_and_limits(&self, account: &AccountRecord) -> Result<bool, UsageFailure> {
        let (reading, unread) = match self.fetch_and_record_usage(account, true).await {
            // The reading came back for a sign-in that is no longer the stored one: nothing
            // was stored, and nothing is asked with a sign-in the person just replaced.
            Ok(None) => return Err(UsageFailure::new(SIGNED_IN_MEANWHILE)),
            Ok(reading) => (reading, None),
            Err(failure)
                if matches!(
                    failure.kind,
                    UsageFailureKind::NotShared | UsageFailureKind::Throttled
                ) =>
            {
                (None, Some(failure))
            }
            Err(failure) => return Err(failure),
        };
        // Only Claude reports a limit of one model's family, which a question settles; a Codex
        // subscription's limit is its windows', which the reading itself says (SPEC-503 CDX-008).
        let answered = match account.provider {
            Provider::Anthropic => self.ask_about_limits(&account.id, reading.as_ref()).await?,
            Provider::OpenAi | Provider::Google => false,
        };
        match unread {
            Some(failure) if failure.kind == UsageFailureKind::Throttled => Err(failure),
            _ => Ok(reading.is_some() || answered),
        }
    }

    /// One provider's reading of `id`'s usage now, as the background round makes it: no
    /// back-off, no skip of a fresh reading, and no question about the stored limits (that is
    /// [`Self::refresh_account_usage`]).
    ///
    /// # Errors
    /// The provider's failure; one for an account that is gone or not signed in.
    pub async fn read_account_usage(&self, id: &AccountId) -> Result<(), UsageFailure> {
        let account = self
            .deps
            .store
            .account(id)
            .await
            .ok()
            .flatten()
            .ok_or_else(|| UsageFailure::new("the account is not there"))?;
        self.fetch_and_record_usage(&account, false)
            .await
            .map(|_| ())
    }

    /// Sets the usage note of `account` (`Some`: one sentence, stored with its prefix) or
    /// clears it (`None`), unless the subscription was signed in again since `account` was
    /// read: the note would be about the previous sign-in. Under the usage lock, which a
    /// sign-in takes too.
    async fn note_usage(&self, account: &AccountRecord, sentence: Option<&str>) {
        let _writing = self.capacity.usage_writes.lock().await;
        let store = &self.deps.store;
        match store.account(&account.id).await {
            Ok(Some(current)) if current.credential == account.credential => {}
            _ => return,
        }
        let _ = match sentence {
            Some(sentence) => {
                let note = format!("{USAGE_NOTE_PREFIX}{sentence}");
                store.set_usage_error(&account.id, &note, self.now()).await
            }
            None => store.clear_usage_error(&account.id, self.now()).await,
        };
    }

    /// The account's stored credential, opened.
    pub(crate) fn usage_credential(&self, account: &AccountRecord) -> Result<Secret, UsageFailure> {
        let sealed = account
            .credential
            .as_ref()
            .ok_or_else(|| UsageFailure::new("the account is not signed in yet"))?;
        self.deps
            .crypto
            .open(sealed)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(Secret::new)
            .ok_or_else(|| UsageFailure::new("the stored credential cannot be read"))
    }

    /// Asks the provider about each usage limit stored for the account `id` and in effect,
    /// with the model that limit binds (SPEC-473 RFR-003): a model of each family whose own
    /// weekly window is used up, and the default model for a limit of the whole subscription.
    /// The answer ends the limit or gives it its reset
    /// ([`AccountUsage::record_model_answer`]). At most one request per family that has a
    /// window, one after another. A family a waiting task left out is also asked about
    /// if the reading did not carry it, even after a previous reading cleared its limit.
    ///
    /// Each question is asked with the sign-in stored at that moment, about the limit stored at
    /// that moment, and its answer is applied under the usage lock only while both are still
    /// the ones stored: a limit Claude reported to a session meanwhile is newer than the
    /// answer, and a new sign-in's limits are not the previous one's (RFR-005). A failure stops
    /// the questions, becomes the account's usage note and leaves what is stored.
    ///
    /// A window that `reading`, the usage reading of this refresh, itself carried is not asked
    /// about: the reading is the provider's word on it, and an answer "the model ran" (on
    /// credits a person bought) would end a window the next reading stores again.
    ///
    /// `Ok` says whether an answer that carried both of the subscription's windows was
    /// applied: that is a reading of the usage too.
    async fn ask_about_limits(
        &self,
        id: &AccountId,
        reading: Option<&AccountUsage>,
    ) -> Result<bool, UsageFailure> {
        let default = crate::capacity::default_family();
        let stored = || async { self.deps.store.account(id).await.ok().flatten() };
        let mut families = match stored().await {
            Some(record) => account_usage(&record).families_at_a_limit(self.now(), default),
            None => return Ok(false),
        };
        let excluded = self.excluded_families(id).await;
        for family in &excluded {
            if !families.contains(family) {
                families.push(*family);
            }
        }
        let mut read = false;
        for family in families {
            if reading.is_some_and(|reading| reading.model_window(family).is_some()) {
                continue;
            }
            let Some(record) = stored().await else {
                return Ok(read);
            };
            let asked_about = account_usage(&record);
            // The default model for its own family, else the first one offered of the family.
            let model = std::iter::once(DEFAULT_CLAUDE_MODEL)
                .chain(OFFERED_CLAUDE_MODELS)
                .find(|model| ModelFamily::of(Some(model)) == family);
            let (Some(model), true) = (
                model,
                excluded.contains(&family)
                    || asked_about
                        .families_at_a_limit(self.now(), default)
                        .contains(&family),
            ) else {
                continue;
            };
            let credential = self.usage_credential(&record)?;
            let answer = match self
                .deps
                .usage
                .model_answer(record.provider, &credential, model)
                .await
            {
                Ok(answer) => answer,
                Err(mut failure) => {
                    if failure.kind != UsageFailureKind::Rejected {
                        LIMIT_UNASKED.clone_into(&mut failure.message);
                    }
                    self.note_usage(&record, Some(&failure.message)).await;
                    return Err(failure);
                }
            };
            let now = self.now();
            let applied = self
                .change_usage_of(id, |current, mut usage| {
                    let same = current.credential == record.credential
                        && usage.stored_limit(family) == asked_about.stored_limit(family);
                    same.then(|| {
                        usage.record_model_answer(answer, family, now);
                        usage
                    })
                })
                .await;
            if applied.is_some() && answer.refused.is_none() {
                self.model_available(id, family);
            }
            read |= applied.is_some() && answer.five_hour.is_some() && answer.seven_day.is_some();
        }
        Ok(read)
    }

    /// Asks the provider for one account's usage and stores it (`Ok(Some)` with the reading as
    /// the provider gave it; `Ok(None)` when the subscription was signed in again during the
    /// request, so the reading was not stored); a failure becomes the account's
    /// last error and keeps the last known usage (ROT-009). `asking`: Claude is asked about
    /// the stored limits next, so the reading leaves a model's limit without a reset to that
    /// answer ([`AccountUsage::keeping_asked`]).
    async fn fetch_and_record_usage(
        &self,
        account: &AccountRecord,
        asking: bool,
    ) -> Result<Option<AccountUsage>, UsageFailure> {
        let credential = self.usage_credential(account)?;
        match self.deps.usage.fetch(account.provider, &credential).await {
            Ok(mut reading) => {
                let now = self.now();
                reading.observed_at = Some(now);
                // A reading replaces the windows it carries; a model's own window it does not
                // carry (a limit Claude reported for it) stays until its reset (SPEC-464). What
                // is stored is read now, under the lock: a limit may have been recorded during
                // the request (#72). A reading is the sign-in's it was asked with: when the
                // subscription was signed in again meanwhile, it is not stored (SPEC-473).
                let stored = self
                    .change_usage_of(&account.id, |current, stored| {
                        (current.credential == account.credential).then(|| {
                            if asking {
                                reading.keeping_asked(&stored, now)
                            } else {
                                reading.keeping_unread(&stored, now)
                            }
                        })
                    })
                    .await;
                if stored.is_none() {
                    return Ok(None);
                }
                // What the provider said, not what was kept beside it.
                self.record_usage_samples(&account.id, &reading, crate::model::USAGE_FROM_PROBE)
                    .await;
                Ok(Some(reading))
            }
            Err(failure) if failure.kind == UsageFailureKind::NotShared => {
                // Not an error: the sessions on this subscription report its usage. An earlier
                // note about usage goes away; other errors stay.
                self.note_usage(account, None).await;
                Err(failure)
            }
            Err(failure) if failure.kind == UsageFailureKind::Throttled => {
                // Not an error: the provider asks to wait (the round backs off for its
                // Retry-After) and the last reading stays with its time. A note here sat on
                // every subscription at once (F 2026-10-11); an earlier one goes away.
                self.note_usage(account, None).await;
                Err(failure)
            }
            Err(failure) => {
                // Only the error: the status and usage may have changed since `account` was
                // read (a task's limit hit during the request), and must stay (#72). The
                // `usage:` prefix marks it as a note about usage, not a broken account; it never
                // replaces a sign-in or re-login error written meanwhile.
                self.note_usage(account, Some(&failure.message)).await;
                Err(failure)
            }
        }
    }

    /// A usage round with the back-off shared by the background loop and on-demand reads; one
    /// round at a time.
    pub async fn refresh_usage_shared(&self) {
        let mut not_before = self.capacity.usage_not_before.lock().await;
        self.refresh_usage_round(&mut not_before).await;
    }

    /// One background usage round (ROT-009): asks the provider about every signed-in account
    /// whose back-off has passed, so routing and the account cards stay current without
    /// pressing Refresh. A failure backs that account off for the provider's `Retry-After`, or
    /// [`USAGE_BACKOFF_MS`] without one (at most [`USAGE_BACKOFF_MAX_MS`]).
    pub async fn refresh_usage_round(&self, not_before: &mut HashMap<AccountId, Timestamp>) {
        let Ok(accounts) = self.deps.store.accounts().await else {
            return;
        };
        for account in accounts
            .iter()
            .filter(|a| a.credential.is_some() && a.status.healthy())
        {
            let now = self.now();
            if not_before.get(&account.id).is_some_and(|at| *at > now) {
                continue;
            }
            // A reading from moments ago needs no request. That covers a running session, which
            // reports as it works; a running task that is idle reports nothing, so its reading
            // ages and is asked for again (production, #4: a task in use is no reason to skip).
            // A session that reports one window only does not make the reading fresh
            // (`App::session_usage`), so what it does not report is asked for (SPEC-473
            // RFR-006).
            if account_usage(account)
                .observed_at
                .is_some_and(|at| now.millis_since(at) < USAGE_FRESH_MS)
            {
                continue;
            }
            match self.fetch_and_record_usage(account, false).await {
                Ok(_) => {
                    // An idle subscription is read from a real request: ask again in minutes.
                    not_before.insert(account.id.clone(), now.plus_millis(USAGE_READ_EVERY_MS));
                }
                Err(failure) => {
                    let wait = match (failure.kind, failure.retry_after) {
                        (UsageFailureKind::NotShared, _) => USAGE_NOT_SHARED_BACKOFF_MS,
                        (_, Some(d)) => i64::try_from(d.as_millis())
                            .unwrap_or(USAGE_BACKOFF_MAX_MS)
                            .clamp(60_000, USAGE_BACKOFF_MAX_MS),
                        (_, None) => USAGE_BACKOFF_MS,
                    };
                    not_before.insert(account.id.clone(), now.plus_millis(wait));
                }
            }
        }
        // Emails never answered for the current sign-in (SPEC-244 SUB-004), after the usage reads
        // so a slow profile request never delays them.
        self.backfill_account_emails(&mut *self.capacity.email_not_before.lock().await)
            .await;
    }

    /// Installs the agent CLIs Yulius provides in the background, each when a subscription of
    /// its provider exists, so the first Codex or Antigravity task does not wait for its download
    /// (SPEC-503 CLI-001, SPEC-505 AGY-007); an instance without one downloads nothing. The
    /// installs run on their own task: the server's start never waits for them.
    pub fn warm_agent_clis(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let app = Arc::clone(self);
        tokio::spawn(async move {
            let accounts = app.deps.store.accounts().await.unwrap_or_default();
            let has = |provider: Provider| accounts.iter().any(|a| a.provider == provider);
            if has(Provider::OpenAi)
                && let Err(error) = app.deps.harness.provide_cli(Harness::Codex, true).await
            {
                tracing::warn!(%error, "the Codex CLI is not ready; the next Codex start tries again");
            }
            if has(Provider::Google)
                && let Err(error) = app
                    .deps
                    .harness
                    .provide_cli(Harness::Antigravity, true)
                    .await
            {
                tracing::warn!(%error, "the Antigravity CLI is not ready; the next Antigravity start tries again");
            }
        })
    }

    /// Creates an account in `pending_login` and starts its login terminal (ROT-001/002).
    ///
    /// The creation is undone when the login cannot be started.
    ///
    /// # Errors
    /// `Invalid` provider/label, `Forbidden`, `Capacity` when too many logins run, `Upstream`
    /// when the process host fails.
    /// With a `token` the account is created signed in with it instead, `ok` and with no login
    /// terminal (SPEC-502 TKP-001); see [`App::replace_account_token`] for its checks.
    pub async fn create_account(
        self: &Arc<Self>,
        ctx: &AuthContext,
        mut req: CreateAccount,
    ) -> AppResult<AccountLoginStarted> {
        // A pasted token, an API key and an imported `auth.json` are zeroed when they go,
        // whichever way this ends.
        let token = req.token.take().map(Zeroizing::new);
        let api_key = req.api_key.take().map(Zeroizing::new);
        let auth_json = req.auth_json.take().map(Zeroizing::new);
        self.require_instance_admin(ctx)?;
        let provider = Provider::parse(req.provider.trim()).map_err(|_| {
            AppError::Invalid(
                "provider must be anthropic (Claude), openai (Codex) or google (Antigravity)"
                    .into(),
            )
        })?;
        let label = validate_label(&req.label)?;
        if let Some(token) = token {
            // A pasted token is a Claude credential (SPEC-502); a Codex account takes an API key
            // or an `auth.json` instead (SPEC-503 CDX-005, CDX-011).
            if provider != Provider::Anthropic {
                return Err(AppError::Invalid(PASTED_TOKEN_CLAUDE_ONLY.into()));
            }
            if api_key.is_some() || auth_json.is_some() {
                return Err(AppError::Invalid(
                    "give either a token, an API key or an auth.json, not more than one".into(),
                ));
            }
            let secret = pasted_token(&token)?;
            return self
                .create_account_with_token(ctx, provider, label, secret)
                .await;
        }
        // An API key or an imported `auth.json` is a Codex account's credential at once: no
        // sign-in runs (CDX-005, CDX-011). One given empty is refused, never taken for a request
        // without one (a device sign-in).
        if api_key.as_ref().is_some_and(|k| k.trim().is_empty()) {
            return Err(AppError::Invalid("the API key is empty".into()));
        }
        if auth_json.as_ref().is_some_and(|a| a.trim().is_empty()) {
            return Err(AppError::Invalid("the auth.json is empty".into()));
        }
        let immediate = match (api_key.as_deref(), auth_json.as_deref()) {
            (None, None) => None,
            (Some(_), Some(_)) => {
                return Err(AppError::Invalid(
                    "give either an API key or an auth.json, not both".into(),
                ));
            }
            // A Gemini API key is an Antigravity account's credential at once (SPEC-505
            // AGY-008).
            (Some(key), None) if provider == Provider::Google => Some((
                self.deps
                    .harness
                    .api_key_credential(Harness::Antigravity, key.trim())
                    .ok_or_else(|| {
                        AppError::Invalid("the API key is not a Gemini API key".into())
                    })?,
                "api_key",
            )),
            _ if provider != Provider::OpenAi => {
                return Err(AppError::Invalid(
                    "an API key is only for an openai (Codex) or google (Antigravity) account, \
                     an auth.json only for an openai one"
                        .into(),
                ));
            }
            (Some(key), None) => Some((
                self.deps
                    .harness
                    .api_key_credential(Harness::Codex, key.trim())
                    .ok_or_else(|| {
                        AppError::Invalid("the API key is not an OpenAI API key (sk-…)".into())
                    })?,
                "api_key",
            )),
            (None, Some(auth)) => Some((self.codex_import(auth)?, "auth_json")),
        };
        drop((api_key, auth_json));
        let sealed = match immediate {
            Some((mut auth, via)) => {
                let sealed = self.deps.crypto.seal(&auth);
                auth.zeroize();
                Some((sealed?, via))
            }
            None => None,
        };
        // A Codex or Antigravity sign-in needs its CLI: installed before the account exists, so a
        // request that waits for it and goes away leaves no account without a sign-in.
        if sealed.is_none() {
            self.deps
                .harness
                .provide_cli(provider.harness(), true)
                .await?;
        }
        let store = &self.deps.store;
        let now = self.now();
        let account = AccountRecord {
            id: AccountId::parse(&self.deps.crypto.new_id()).map_err(AppError::internal)?,
            provider,
            label: label.clone(),
            credential: sealed.as_ref().map(|(sealed, _)| sealed.clone()),
            status: if sealed.is_some() {
                AccountStatus::Ok
            } else {
                AccountStatus::PendingLogin
            },
            usage_json: None,
            last_error: None,
            created_at: now,
            updated_at: now,
            email: None,
            email_checked_at: None,
            email_typed: false,
        };
        store.insert_account(&account).await?;
        if let Some((_, via)) = sealed {
            store
                .audit(
                    now,
                    &actor(ctx),
                    "account.created",
                    Some(account.id.as_str()),
                    Some(&format!(
                        "provider={} label={label:?} via={via}",
                        provider.as_str()
                    )),
                )
                .await?;
            let view = account_view(&account, &[]);
            self.publish_account(view.clone());
            self.capacity_changed();
            // No sign-in installed the CLI: its install starts now, so the account's first task
            // does not wait for it (SPEC-503 CLI-001, SPEC-505 AGY-007).
            let app = Arc::clone(self);
            tokio::spawn(async move {
                if let Err(err) = app.deps.harness.provide_cli(provider.harness(), true).await {
                    tracing::warn!(error = %err, "the agent CLI is not ready; the next start tries again");
                }
            });
            return Ok(AccountLoginStarted {
                account: view,
                login_id: None,
            });
        }
        let session = match self.start_login(&account).await {
            Ok(s) => s,
            Err(err) => {
                store.delete_account(&account.id).await?;
                return Err(err);
            }
        };
        store
            .audit(
                now,
                &actor(ctx),
                "account.created",
                Some(account.id.as_str()),
                Some(&format!("provider={} label={label}", provider.as_str())),
            )
            .await?;
        let view = account_view(&account, &[]);
        self.publish_account(view.clone());
        Ok(AccountLoginStarted {
            account: view,
            login_id: Some(session.id.clone()),
        })
    }

    /// Creates an account signed in with a pasted token (SPEC-502 TKP-001): checked with Claude's
    /// profile first, so a refused token creates nothing.
    async fn create_account_with_token(
        self: &Arc<Self>,
        ctx: &AuthContext,
        provider: Provider,
        label: String,
        secret: PastedToken,
    ) -> AppResult<AccountLoginStarted> {
        let checked = self.check_pasted_token(provider, &secret.0).await;
        let sealed = checked.and_then(|email| {
            self.deps
                .crypto
                .seal(secret.0.expose().as_bytes())
                .map(|sealed| (email, sealed))
        });
        drop(secret);
        let (email, sealed) = sealed?;
        let store = &self.deps.store;
        let now = self.now();
        let account = AccountRecord {
            id: AccountId::parse(&self.deps.crypto.new_id()).map_err(AppError::internal)?,
            provider,
            label: label.clone(),
            credential: Some(sealed.clone()),
            status: AccountStatus::Ok,
            usage_json: None,
            last_error: None,
            created_at: now,
            updated_at: now,
            email: None,
            email_checked_at: None,
            email_typed: false,
        };
        store.insert_account(&account).await?;
        store
            .audit(
                now,
                &actor(ctx),
                "account.created",
                Some(account.id.as_str()),
                Some(&format!(
                    "provider={} label={label:?} via=token",
                    provider.as_str()
                )),
            )
            .await?;
        let view = self
            .pasted_token_stored(&account.id, &sealed, email)
            .await?;
        Ok(AccountLoginStarted {
            account: view,
            login_id: None,
        })
    }

    /// Replaces an account's credential with a pasted token (SPEC-502 TKP-002, re-sign-in by
    /// paste). The token must have the shape `claude setup-token` prints and Claude's profile must
    /// not refuse it (a 401); its 403, normal for a `setup-token`, and a temporary failure accept
    /// it. A running sign-in of the account is cancelled and waited for (at most 15 s) first, so
    /// its token cannot overwrite this one; one still running then is a `Conflict`. The token is
    /// sealed and stored like a captured one; it is never echoed, logged or audited.
    ///
    /// # Errors
    /// `Forbidden`, `NotFound`, `Invalid` for a Codex account or a malformed or refused token,
    /// `Conflict` when a running sign-in did not stop in time.
    pub async fn replace_account_token(
        self: &Arc<Self>,
        ctx: &AuthContext,
        id: &str,
        mut req: ReplaceAccountToken,
    ) -> AppResult<AccountView> {
        // A pasted token is zeroed when it goes, whichever way this ends.
        let token = Zeroizing::new(std::mem::take(&mut req.token));
        self.require_instance_admin(ctx)?;
        let account = self.load_account(id).await?;
        // A Codex subscription signs in again by device code, an `auth.json` or an API key
        // (SPEC-503 CDX-015); nothing running for it is touched.
        if account.provider != Provider::Anthropic {
            return Err(AppError::Invalid(PASTED_TOKEN_CLAUDE_ONLY.into()));
        }
        let secret = pasted_token(&token)?;
        let checked = self.check_pasted_token(account.provider, &secret.0).await;
        let sealed = checked.and_then(|email| {
            self.deps
                .crypto
                .seal(secret.0.expose().as_bytes())
                .map(|sealed| (email, sealed))
        });
        drop(secret);
        let (email, sealed) = sealed?;
        // Every running sign-in of the account is cancelled and waited out, within one bound: a
        // "Sign in again" replaces a sign-in without waiting, so two may still run.
        let running = self.active_logins(&account.id);
        let mut ends = Vec::with_capacity(running.len());
        for active in &running {
            let mut ended = Box::pin(active.ended.notified());
            ended.as_mut().enable();
            ends.push(ended);
        }
        for active in &running {
            active.request_cancel();
        }
        let deadline = tokio::time::Instant::now() + CANCEL_WAIT;
        for (active, ended) in running.iter().zip(ends) {
            if active.is_running() {
                let _ = tokio::time::timeout_at(deadline, ended).await;
            }
        }
        // A sign-in that has not ended (or one started meanwhile) could still seal a token it
        // captured over this one.
        if !self.active_logins(&account.id).is_empty() {
            return Err(AppError::Conflict(
                "the sign-in running for this subscription has not stopped yet; try again".into(),
            ));
        }
        // A new sign-in like the terminal's: the old one's model limits go (SPEC-464 UCL-004).
        self.store_sealed_credential(&account.id, &sealed).await?;
        let store = &self.deps.store;
        let now = self.now();
        store
            .audit(
                now,
                &actor(ctx),
                "account.token_replaced",
                Some(account.id.as_str()),
                None,
            )
            .await?;
        self.pasted_token_stored(&account.id, &sealed, email).await
    }

    /// Asks Claude's profile once with a pasted token (SPEC-502 TKP-004): `Invalid` when Claude
    /// refused it (401); otherwise the email answer to store (`Some`: an email or none, when the
    /// profile may not be read), or `None` when there was no answer for now.
    async fn check_pasted_token(
        &self,
        provider: Provider,
        secret: &Secret,
    ) -> AppResult<Option<Option<String>>> {
        match self.deps.usage.account_email(provider, secret).await {
            Ok(email) => Ok(Some(email.as_deref().and_then(plausible_email))),
            Err(failure) => match failure.kind {
                UsageFailureKind::Rejected => Err(AppError::Invalid(PASTED_TOKEN_REFUSED.into())),
                UsageFailureKind::NotShared => Ok(Some(None)),
                UsageFailureKind::Throttled | UsageFailureKind::Unavailable => Ok(None),
            },
        }
    }

    /// After a pasted token was stored as `sealed`: its email answer is stored, the pool is told
    /// (waiting tasks may continue on it, ROT-010), its usage is read in the background and the
    /// account is published (SPEC-502 TKP-005). Returns its view.
    async fn pasted_token_stored(
        self: &Arc<Self>,
        id: &AccountId,
        sealed: &Sealed,
        email: Option<Option<String>>,
    ) -> AppResult<AccountView> {
        let store = &self.deps.store;
        if let Some(email) = email {
            let now = self.now();
            store
                .set_account_email(id, sealed, email.as_deref(), Some(now), now)
                .await?;
        }
        self.capacity_changed();
        let account = store.account(id).await?.ok_or(AppError::NotFound)?;
        let view = self
            .account_view_with_billing(&account, &self.working_attempts().await?)
            .await?;
        self.publish_account(view.clone());
        let app = Arc::clone(self);
        let id = account.id.clone();
        tokio::spawn(async move {
            let _ = app.read_account_usage(&id).await;
        });
        Ok(view)
    }

    /// Renames an account, sets the email a person typed for it or removes that email (SPEC-463):
    /// all there is to change, the pool has no priorities or switches. Both fields are checked
    /// before either is written, and the audit entry never holds the address.
    ///
    /// # Errors
    /// `NotFound`, `Invalid` (a bad name or address, or nothing to change), `Forbidden`.
    pub async fn update_account(
        &self,
        ctx: &AuthContext,
        id: &str,
        req: &UpdateAccount,
    ) -> AppResult<AccountView> {
        self.require_instance_admin(ctx)?;
        let account = self.load_account(id).await?;
        let change = AccountChange {
            label: req.label.as_deref().map(validate_label).transpose()?,
            email: req.email.as_deref().map(validate_typed_email).transpose()?,
        };
        let mut changed = Vec::new();
        if let Some(label) = &change.label {
            changed.push(format!("label={label:?}"));
        }
        match &change.email {
            Some(Some(_)) => changed.push("email=set".to_owned()),
            Some(None) => changed.push("email=removed".to_owned()),
            None => {}
        }
        if changed.is_empty() {
            return Err(AppError::Invalid(
                "nothing to change: give `label`, `email` or both".into(),
            ));
        }
        let now = self.now();
        let store = &self.deps.store;
        store.update_account(&account.id, &change, now).await?;
        store
            .audit(
                now,
                &actor(ctx),
                "account.updated",
                Some(account.id.as_str()),
                Some(&changed.join(" ")),
            )
            .await?;
        let updated = store
            .account(&account.id)
            .await?
            .ok_or(AppError::NotFound)?;
        let view = self
            .account_view_with_billing(&updated, &self.working_attempts().await?)
            .await?;
        self.publish_account(view.clone());
        Ok(view)
    }

    /// Deletes an account and its sealed credential, also while tasks run or wait on it (SPEC-447
    /// MOV-003). It is deleted first, so nothing chooses it from then on (a launch that chose it
    /// just before chooses again); Done tasks' idle sessions on it are closed, as archiving does
    /// (SPEC-057 SUB-003), and every other task with a run on it moves to another subscription in
    /// the same session, or waits for one. Every run on it ends. A running login of the account is
    /// cancelled. The closes and moves go on by themselves after the answer.
    ///
    /// # Errors
    /// `NotFound`, `Forbidden`, store failures before the deletion.
    pub async fn delete_account(self: &Arc<Self>, ctx: &AuthContext, id: &str) -> AppResult<()> {
        self.require_instance_admin(ctx)?;
        let account = self.load_account(id).await?;
        let store = &self.deps.store;
        if let Some(active) = self.active_login(&account.id) {
            active.request_cancel();
        }
        store.delete_account(&account.id).await?;
        self.capacity_changed();
        store
            .audit(
                self.now(),
                &actor(ctx),
                "account.deleted",
                Some(account.id.as_str()),
                Some(&account.label),
            )
            .await?;
        let on_it: Vec<_> = match store.live_attempts().await {
            Ok(live) => live
                .into_iter()
                .filter(|a| a.account_id.as_ref() == Some(&account.id))
                .map(|a| a.task_id)
                .collect(),
            Err(err) => {
                tracing::error!(error = %err, "listing the runs on a removed subscription failed");
                Vec::new()
            }
        };
        // Done sessions close together, so removal takes one close escalation, not one per task,
        // and answers once they are closed. Moves go on by themselves: a switch under way may
        // take its time, and a closed request does not cut them short.
        let mut closes = Vec::new();
        for task in on_it {
            let app = Arc::clone(self);
            let gone = (account.id.clone(), account.label.clone());
            let record = match store.task(&task).await {
                Ok(Some(record)) => record,
                _ => continue,
            };
            if let Ok(delivery) = store.delivery(&task).await
                && self.task_is_done_locally(&record).await
            {
                closes.push(tokio::spawn(async move {
                    // A session that could not be closed (typed into meanwhile, or not ending in
                    // time) still never stays on it: it moves, or stops.
                    if let Err(err) = app.close_selected_and_wait(&task, Some((&record, delivery.as_ref()))).await {
                        tracing::warn!(task = %task, error = %err, "closing a Done task on a removed subscription failed; moving it");
                        app.move_off_removed(&task, &gone.0, gone.1).await;
                    }
                }));
            } else {
                tokio::spawn(async move { app.move_off_removed(&task, &gone.0, gone.1).await });
            }
        }
        for close in closes {
            let _ = close.await;
        }
        Ok(())
    }

    /// Moves a task off a removed subscription (MOV-003) and says so (MOV-006). A start, switch or
    /// stop under way is let finish first, and the task is looked at again: only a run still on
    /// the removed subscription moves. A task its person paused, or one whose move is refused
    /// (ROT-014), is stopped instead: nothing runs on a removed subscription, and an
    /// administrator's removal never resumes a person's pause.
    async fn move_off_removed(
        self: &Arc<Self>,
        task: &yulius_domain::ids::TaskId,
        removed: &yulius_domain::ids::AccountId,
        label: String,
    ) {
        let left = crate::moves::Left::Removed { label };
        let deadline = tokio::time::Instant::now()
            + std::time::Duration::from_millis(
                u64::try_from(yulius_domain::task::SWITCH_TIMEOUT_MS).unwrap_or(120_000),
            );
        let stop_why = loop {
            match self.deps.store.live_attempt(task).await {
                Ok(Some(attempt)) if attempt.account_id.as_ref() == Some(removed) => {}
                _ => return,
            }
            if self.is_paused_by_person(task).await {
                break "while you paused it, so it stopped here".to_owned();
            }
            match self.move_task(task, None, "removed").await {
                Ok(()) => {
                    self.tell_left(task, &left).await;
                    return;
                }
                // Another start, switch or stop holds the task: look again once it settles.
                Err(AppError::Conflict(_)) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                Err(err) => {
                    tracing::warn!(task = %task, error = %err, "moving a task off a removed subscription failed; stopping it");
                    break format!(
                        "and this session could not move to another one ({}), so it stopped",
                        err.public_message()
                    );
                }
            }
        };
        self.runtime(task).hub.notice(format!(
            "■ {} {stop_why}. Continue starts it on another subscription.",
            left.said()
        ));
        if let Err(err) = self.stop_task_now(task).await {
            tracing::warn!(task = %task, error = %err, "stopping a task on a removed subscription failed");
        }
    }

    /// The bytes of an imported `auth.json`, checked to be a full ChatGPT sign-in of Codex
    /// (CDX-011); the refusal never quotes it.
    fn codex_import(&self, auth_json: &str) -> AppResult<Vec<u8>> {
        let bytes = auth_json.trim().as_bytes().to_vec();
        match self.deps.harness.codex_import_problem(&bytes) {
            None => Ok(bytes),
            Some(problem) => {
                scrub(Some(bytes));
                Err(AppError::Invalid(format!(
                    "the auth.json cannot be imported: {problem}"
                )))
            }
        }
    }

    /// Signs a Codex account in again from an imported `auth.json` (SPEC-503 CDX-011): it
    /// replaces the credential at once and the account is `ok`; a sign-in running for it is
    /// cancelled. The audit names the import, never its content.
    ///
    /// # Errors
    /// `Forbidden`, `NotFound`, `Invalid` for a Claude account or a file that is not a full
    /// ChatGPT sign-in.
    pub async fn import_account_auth(
        self: &Arc<Self>,
        ctx: &AuthContext,
        id: &str,
        mut req: ImportAccountAuth,
    ) -> AppResult<AccountLoginStarted> {
        // The imported file is zeroed when it goes, whichever way this ends.
        let auth_json = Zeroizing::new(std::mem::take(&mut req.auth_json));
        self.require_instance_admin(ctx)?;
        let account = self.load_account(id).await?;
        if account.provider != Provider::OpenAi {
            return Err(AppError::Invalid(
                "an auth.json is only for an openai (Codex) account".into(),
            ));
        }
        let mut auth = self.codex_import(&auth_json)?;
        let sealed = self.deps.crypto.seal(&auth);
        auth.zeroize();
        let sealed = sealed?;
        // A sign-in still running would replace the import when it ends; a "Sign in again"
        // replaces one without waiting, so every running one is flagged and cancelled.
        for active in self.active_logins(&account.id) {
            active.superseded.store(true, Ordering::SeqCst);
            active.request_cancel();
        }
        // Stored as a pasted token is, under the usage lock: a usage reading never writes back
        // the state it read over the new sign-in.
        self.store_sealed_credential(&account.id, &sealed).await?;
        self.deps
            .store
            .audit(
                self.now(),
                &actor(ctx),
                "account.imported",
                Some(account.id.as_str()),
                Some("auth_json"),
            )
            .await?;
        let account = self.load_account(account.id.as_str()).await?;
        let view = self
            .account_view_with_billing(&account, &self.working_attempts().await?)
            .await?;
        self.publish_account(view.clone());
        self.capacity_changed();
        Ok(AccountLoginStarted {
            account: view,
            login_id: None,
        })
    }

    /// Starts a new login for an existing account (replacing a running one).
    ///
    /// # Errors
    /// `NotFound`, `Forbidden`, `Capacity`, `Upstream`.
    pub async fn relogin_account(
        self: &Arc<Self>,
        ctx: &AuthContext,
        id: &str,
    ) -> AppResult<AccountLoginStarted> {
        self.require_instance_admin(ctx)?;
        let account = self.load_account(id).await?;
        let session = self.start_login(&account).await?;
        let store = &self.deps.store;
        store
            .audit(
                self.now(),
                &actor(ctx),
                "account.relogin",
                Some(account.id.as_str()),
                None,
            )
            .await?;
        Ok(AccountLoginStarted {
            account: self
                .account_view_with_billing(&account, &self.working_attempts().await?)
                .await?,
            login_id: Some(session.id.clone()),
        })
    }

    /// Opens a login terminal for a viewer.
    ///
    /// # Errors
    /// `Forbidden` for non-administrators, `NotFound` for unknown or expired logins,
    /// `Capacity` when the viewer bound is reached.
    pub fn login_terminal(&self, ctx: &AuthContext, login_id: &str) -> AppResult<LoginTerminal> {
        self.require_instance_admin(ctx)?;
        self.prune_logins();
        let session = self
            .logins
            .sessions
            .lock()
            .map_err(AppError::internal)?
            .get(login_id)
            .cloned()
            .ok_or(AppError::NotFound)?;
        if session.hub.viewer_count() >= LOGIN_VIEWERS_MAX {
            return Err(AppError::Capacity(
                "too many viewers on this sign-in".into(),
            ));
        }
        Ok(LoginTerminal { session })
    }

    /// The periodic re-check of an open login terminal, run beside its socket (SPEC-295, #759):
    /// `Some(reason)` to close it once the viewer's sign-in has ended (see
    /// [`App::still_signed_in`]) or they are no longer an instance administrator.
    pub fn login_terminal_recheck(
        self: &Arc<Self>,
        ctx: &AuthContext,
    ) -> impl std::future::Future<Output = Option<&'static str>> + Send + 'static {
        let (app, ctx) = (Arc::clone(self), ctx.clone());
        async move {
            match app.signed_in_user(&ctx).await {
                None => Some("signed out"),
                Some(user) if !user.is_admin() => Some("access revoked"),
                Some(_) => None,
            }
        }
    }

    /// Cancels a running login (SPEC-243 LGN-002) and waits (at most 15 s) until
    /// it has ended: its process is stopped, its temporary directory removed, and the account
    /// keeps its state, unless a complete token had already been captured, which is sealed
    /// (`ok`). A login that has already ended is left as it is. Returns how it ended.
    ///
    /// # Errors
    /// `Forbidden` for non-administrators, `NotFound` for unknown or expired logins.
    pub async fn cancel_login(&self, ctx: &AuthContext, login_id: &str) -> AppResult<LoginPhase> {
        self.require_instance_admin(ctx)?;
        self.prune_logins();
        let session = self
            .logins
            .sessions
            .lock()
            .map_err(AppError::internal)?
            .get(login_id)
            .cloned()
            .ok_or(AppError::NotFound)?;
        let ended = session.ended.notified();
        tokio::pin!(ended);
        ended.as_mut().enable();
        if session.is_running() {
            session.request_cancel();
            // The cancel has happened: a failed audit write is logged, not answered.
            if let Err(err) = self
                .deps
                .store
                .audit(
                    self.now(),
                    &actor(ctx),
                    "account.login_cancelled",
                    Some(session.account_id.as_str()),
                    None,
                )
                .await
            {
                tracing::error!(error = %err, "could not audit a cancelled sign-in");
            }
            let _ = tokio::time::timeout(CANCEL_WAIT, ended).await;
        }
        Ok(session.phase().0)
    }

    /// Removes login directories left by a previous server process (their hosts are stopped
    /// first). Call once at startup, before serving requests.
    pub async fn cleanup_stale_logins(&self) {
        let dir = self.logins_dir();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        let active: Vec<PathBuf> = self
            .logins
            .sessions
            .lock()
            .map(|m| m.values().map(|s| s.dir.clone()).collect())
            .unwrap_or_default();
        for entry in entries.flatten().take(WIPE_MAX_ENTRIES) {
            let path = entry.path();
            if active.contains(&path) {
                continue;
            }
            if matches!(
                self.deps.session_host.inspect(&path),
                RunInspection::Recorded {
                    host_alive: true,
                    ..
                }
            ) {
                let _ = self.deps.session_host.terminate(&path);
            }
            let _ = tokio::task::spawn_blocking(move || secure_delete(&path)).await;
        }
    }

    /// Every sign-in of the account still running (a replaced one runs on while it stops).
    fn active_logins(&self, account: &AccountId) -> Vec<Arc<LoginSession>> {
        self.logins
            .sessions
            .lock()
            .map(|m| {
                m.values()
                    .filter(|s| &s.account_id == account && s.is_running())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn active_login(&self, account: &AccountId) -> Option<Arc<LoginSession>> {
        self.logins.sessions.lock().ok().and_then(|m| {
            m.values()
                .find(|s| &s.account_id == account && s.is_running())
                .cloned()
        })
    }

    /// Drops finished logins older than the retention period, and the oldest finished ones
    /// beyond [`MAX_RETAINED_LOGINS`].
    fn prune_logins(&self) {
        let now = self.now().0;
        if let Ok(mut map) = self.logins.sessions.lock() {
            map.retain(|_, s| {
                let finished = s.finished_at.load(Ordering::SeqCst);
                finished == 0 || now.saturating_sub(finished) < FINISHED_LOGIN_RETENTION_MS
            });
            let mut finished: Vec<(i64, String)> = map
                .iter()
                .map(|(id, s)| (s.finished_at.load(Ordering::SeqCst), id.clone()))
                .filter(|(at, _)| *at != 0)
                .collect();
            finished.sort();
            let excess = map.len().saturating_sub(MAX_RETAINED_LOGINS);
            for (_, id) in finished.into_iter().take(excess) {
                map.remove(&id);
            }
        }
    }

    /// Spawns the provider CLI login for `account` and starts its output pump.
    async fn start_login(
        self: &Arc<Self>,
        account: &AccountRecord,
    ) -> AppResult<Arc<LoginSession>> {
        // Codex and Antigravity sign in with the CLI Yulius provides, installed before the start
        // lock so a first install holds no other sign-in.
        let program = self
            .deps
            .harness
            .provide_cli(account.provider.harness(), true)
            .await?
            .map(|cli| cli.program);
        let _serialized = self.logins.start.lock().await;
        self.prune_logins();
        let replaced = {
            let map = self.logins.sessions.lock().map_err(AppError::internal)?;
            let previous = map
                .values()
                .find(|s| s.account_id == account.id && s.is_running())
                .cloned();
            let running = map.values().filter(|s| s.is_running()).count();
            if running.saturating_sub(usize::from(previous.is_some())) >= MAX_ACTIVE_LOGINS {
                return Err(AppError::Capacity(
                    "too many sign-ins are running; finish or wait for one".into(),
                ));
            }
            previous
        };
        if let Some(previous) = replaced {
            previous.request_cancel();
        }

        let login_id = self.deps.crypto.new_id();
        let dir = self.logins_dir().join(&login_id);
        let home = dir.join("home");
        let config_dir = dir.join(match account.provider {
            Provider::Anthropic => "claude",
            Provider::OpenAi => "codex",
            Provider::Google => "antigravity",
        });
        create_private_dir(&self.logins_dir())?;
        for d in [&dir, &home, &config_dir] {
            create_private_dir(d)?;
        }
        // The Antigravity CLI keeps its sign-in in `$HOME/.gemini/antigravity-cli` (SPEC-505).
        if account.provider == Provider::Google {
            let mut folder = home.clone();
            for name in yulius_domain::agent_cli::antigravity::TOKEN_DIRS {
                folder.push(name);
                create_private_dir(&folder)?;
            }
        }
        let mut plan = self.login_plan(account.provider, &home, &config_dir);
        if let (Some(program), Some(first)) = (program, plan.argv.first_mut()) {
            *first = program.to_string_lossy().into_owned();
        }
        let token = self.deps.crypto.random_bytes();
        let host = &self.deps.session_host;
        let started = async {
            host.spawn(
                &dir,
                &login_id,
                &format!("login-{}", account.id),
                &plan,
                &token,
                (LOGIN_COLS, LOGIN_ROWS),
            )
            .await?;
            host.attach(&dir, &token).await
        }
        .await;
        let attached = match started {
            Ok(a) => a,
            Err(err) => {
                let _ = host.terminate(&dir);
                let wipe_dir = dir.clone();
                let _ = tokio::task::spawn_blocking(move || secure_delete(&wipe_dir)).await;
                return Err(err);
            }
        };
        let session = Arc::new(LoginSession {
            id: login_id.clone(),
            account_id: account.id.clone(),
            provider: account.provider,
            dir,
            hub: Hub::new(LOGIN_COLS, LOGIN_ROWS),
            raw: Mutex::new(RawOutput::default()),
            writer: tokio::sync::Mutex::new(Some(attached.writer)),
            phase: Mutex::new((LoginPhase::Running, None)),
            failure: Mutex::new(None),
            cancelled: AtomicBool::new(false),
            signed_in: AtomicBool::new(false),
            superseded: AtomicBool::new(false),
            cancel: Notify::new(),
            ended: Notify::new(),
            finished_at: AtomicI64::new(0),
        });
        let mut masker = self.deps.harness.masker();
        if let Some(snapshot) = &attached.welcome.snapshot {
            session.hub.reset(
                attached.welcome.seq,
                &mask_whole(masker.as_mut(), snapshot),
                LOGIN_COLS,
                LOGIN_ROWS,
            );
        }
        self.logins
            .sessions
            .lock()
            .map_err(AppError::internal)?
            .insert(login_id, session.clone());
        let app = self.clone();
        let pumped = session.clone();
        let reader = attached.reader;
        let seq = attached.welcome.seq;
        tokio::spawn(async move { app.run_login(pumped, reader, seq).await });
        Ok(session)
    }

    fn login_plan(&self, provider: Provider, home: &Path, config_dir: &Path) -> LaunchPlan {
        let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
        let mut files = Vec::new();
        let mut env = vec![
            ("HOME".to_owned(), home.to_string_lossy().into_owned()),
            ("PATH".to_owned(), path),
            ("TERM".to_owned(), "xterm-256color".to_owned()),
            ("COLORTERM".to_owned(), "truecolor".to_owned()),
            ("LANG".to_owned(), "C.UTF-8".to_owned()),
            ("COLUMNS".to_owned(), LOGIN_COLS.to_string()),
            // The sign-in CLI must not try to update itself either (#45).
            ("DISABLE_AUTOUPDATER".to_owned(), "1".to_owned()),
        ];
        match provider {
            Provider::Anthropic => env.push((
                "CLAUDE_CONFIG_DIR".to_owned(),
                config_dir.to_string_lossy().into_owned(),
            )),
            Provider::OpenAi => {
                env.push((
                    "CODEX_HOME".to_owned(),
                    config_dir.to_string_lossy().into_owned(),
                ));
                // Credentials stay in CODEX_HOME/auth.json, never the OS keyring, so they can be
                // moved into the vault (SPEC-503 CDX-005).
                files.push(PlannedFile {
                    path: config_dir.join("config.toml"),
                    contents: self.deps.harness.codex_login_config(),
                    mode: 0o600,
                });
            }
            // The Antigravity CLI keeps its sign-in in a file of its home when no keyring is
            // reachable (none is: no D-Bus session here), and must not update itself (SPEC-505).
            Provider::Google => {
                let (name, value) = yulius_domain::agent_cli::antigravity::NO_UPDATE_ENV;
                env.push((name.to_owned(), value.to_owned()));
            }
        }
        LaunchPlan {
            argv: self.deps.harness.login_argv(provider.harness()),
            cwd: home.to_path_buf(),
            env,
            secret_env: Vec::new(),
            files,
            containment: Containment::None,
        }
    }

    /// Pumps masked output to viewers until the process ends, then stores the credential.
    async fn run_login(
        self: Arc<Self>,
        session: Arc<LoginSession>,
        mut reader: Box<dyn RunReader>,
        mut seq: u64,
    ) {
        let mut masker = self.deps.harness.masker();
        let deadline = tokio::time::Instant::now() + self.login_timeout();
        // Once the output holds a complete token, the CLI gets a short grace to exit by itself.
        let mut captured: Option<tokio::time::Instant> = None;
        let ending = loop {
            let grace = async {
                match captured {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = session.cancel.notified() => break Ending::Cancelled,
                () = grace => break Ending::Captured,
                event = tokio::time::timeout_at(deadline, reader.next()) => match event {
                    Err(_) => break Ending::TimedOut,
                    Ok(Ok(Some(event))) => {
                        let fresh = match &event {
                            RunEvent::Output { bytes, .. } => bytes.len(),
                            _ => 0,
                        };
                        if let Some(exit) = self.login_event(&session, masker.as_mut(), &mut seq, event) {
                            break Ending::Exited(exit);
                        }
                        let signed_in = session.signed_in.load(Ordering::SeqCst);
                        if fresh > 0 && captured.is_none() && !signed_in && self.holds_credential(&session, fresh) {
                            if session.provider == Provider::Google {
                                // The Antigravity CLI writes its token file before the rest of
                                // its setup (the data-use choice and more), so it runs on until
                                // the person ends the sign-in, it exits, or the timeout; the
                                // file there then is sealed (SPEC-515).
                                session.signed_in.store(true, Ordering::SeqCst);
                                session.hub.state_changed();
                            } else {
                                captured = Some(tokio::time::Instant::now() + self.token_grace());
                            }
                        }
                    }
                    Ok(Ok(None) | Err(_)) => break Ending::Lost,
                },
            }
        };
        if matches!(
            ending,
            Ending::Captured | Ending::TimedOut | Ending::Cancelled
        ) {
            let stopped = self
                .stop_login(&session, masker.as_mut(), &mut seq, reader.as_mut())
                .await;
            tracing::info!(
                exited = stopped.is_some(),
                timed_out = matches!(ending, Ending::TimedOut),
                captured = matches!(ending, Ending::Captured),
                "login process stopped"
            );
        }
        let ending = match ending {
            Ending::Lost => match self.deps.session_host.inspect(&session.dir) {
                RunInspection::Exited(exit) => Ending::Exited(exit),
                _ => {
                    let _ = self.deps.session_host.terminate(&session.dir);
                    Ending::Lost
                }
            },
            other => other,
        };
        let tail = masker.finish();
        if !tail.is_empty() {
            session.hub.output(seq, &tail);
        }
        *session.writer.lock().await = None;
        self.finish_login(&session, ending).await;
        if session.phase().0 == LoginPhase::Succeeded {
            // A new or repaired subscription: paused tasks may resume on it at once (ROT-010),
            // and its usage is read right away (after viewers got the exit frame).
            self.capacity_changed();
            if let Ok(Some(account)) = self.deps.store.account(&session.account_id).await {
                // The email of the Claude account just signed in (SPEC-244 SUB-003); a
                // temporary failure is left to the background round.
                self.record_account_email(&account).await;
                let _ = self.read_account_usage(&account.id).await;
            }
        }
    }

    /// Handles one host event; returns the exit when the process ended.
    fn login_event(
        &self,
        session: &LoginSession,
        masker: &mut dyn OutputMasker,
        seq: &mut u64,
        event: RunEvent,
    ) -> Option<RunExit> {
        match event {
            RunEvent::Output { seq: s, bytes } => {
                *seq = s;
                if let Ok(mut raw) = session.raw.lock() {
                    raw.push(&bytes);
                }
                let masked = masker.push(&bytes);
                if !masked.is_empty() {
                    session.hub.output(s, &masked);
                }
                scrub(Some(bytes));
                None
            }
            RunEvent::Snapshot { seq: s, bytes } => {
                *seq = s;
                // The screen already contains any held-back bytes; restart masking after it.
                let _ = masker.finish();
                let mut fresh = self.deps.harness.masker();
                session.hub.reset(
                    s,
                    &mask_whole(fresh.as_mut(), &bytes),
                    LOGIN_COLS,
                    LOGIN_ROWS,
                );
                None
            }
            RunEvent::Exit(exit) => Some(exit),
        }
    }

    /// Whether the newest `fresh` raw bytes, with [`TOKEN_LOOKBACK`] bytes before them, hold a
    /// complete credential (SPEC-243 LGN-001). Only the new output is scanned, so a long
    /// sign-in costs no rescans of the whole buffer. The temporary plaintext copies are
    /// scrubbed before they are freed.
    fn holds_credential(&self, session: &LoginSession, fresh: usize) -> bool {
        let Ok(raw) = session.raw.lock() else {
            return false;
        };
        let from = raw.bytes.len().saturating_sub(fresh + TOKEN_LOOKBACK);
        match session.provider {
            Provider::Anthropic => {
                let text = String::from_utf8_lossy(&raw.bytes[from..]);
                let found = self.deps.harness.extract_claude_token(&text);
                let held = found.is_some();
                scrub(found.map(String::into_bytes));
                if let Cow::Owned(copy) = text {
                    scrub(Some(copy.into_bytes()));
                }
                held
            }
            // Codex writes its credentials to a file, not its output: the sign-in holds one
            // once that file is a usable `auth.json`. The copy read to check it is scrubbed.
            Provider::OpenAi => match self.codex_login_auth(session) {
                Ok(bytes) => {
                    scrub(Some(bytes));
                    true
                }
                Err(_) => false,
            },
            // The Antigravity CLI's sign-in is the token file it writes in its home (AGY-008).
            Provider::Google => match self.antigravity_login_token(session) {
                Ok(bytes) => {
                    scrub(Some(bytes));
                    true
                }
                Err(_) => false,
            },
        }
    }

    /// The token file the Antigravity sign-in of `session` wrote in its home (SPEC-505 AGY-008),
    /// read below the sign-in's folder without following a link or waiting on a FIFO, bounded:
    /// the sign-in's process could make any of its folders a link out of its home.
    fn antigravity_login_token(&self, session: &LoginSession) -> Result<Vec<u8>, String> {
        let bytes = match crate::supervisor::read_antigravity_token_in(&session.dir, "home") {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Err("the Antigravity sign-in did not store credentials".into()),
            Err(_) => return Err("the Antigravity credentials file could not be read".into()),
        };
        match self.deps.harness.antigravity_sign_in_credential(&bytes) {
            Some(mut envelope) => {
                envelope.zeroize();
                Ok(bytes)
            }
            None => {
                scrub(Some(bytes));
                Err("the Antigravity sign-in file is not usable".into())
            }
        }
    }

    /// The `auth.json` the Codex sign-in of `session` wrote, validated (SPEC-503 CDX-005).
    fn codex_login_auth(&self, session: &LoginSession) -> Result<Vec<u8>, String> {
        read_login_file(&session.dir.join("codex").join("auth.json"), |bytes| {
            self.deps.harness.codex_auth_problem(bytes)
        })
    }

    /// The credential in the whole raw output, which is wiped afterwards, with the temporary
    /// plaintext copy that extraction may make (SPEC-404 ALG-001).
    fn take_credential(&self, session: &LoginSession) -> Option<String> {
        // Nothing under this lock panics; were it poisoned, the buffer is still wiped.
        let mut raw = session
            .raw
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let found = match session.provider {
            Provider::Anthropic => {
                let text = String::from_utf8_lossy(&raw.bytes);
                let found = self.deps.harness.extract_claude_token(&text);
                if let Cow::Owned(copy) = text {
                    scrub(Some(copy.into_bytes()));
                }
                found
            }
            Provider::OpenAi => {
                let auth = self.codex_login_auth(session).ok();
                auth.and_then(|bytes| String::from_utf8(bytes).ok())
            }
            Provider::Google => self
                .antigravity_login_token(session)
                .ok()
                .and_then(|mut token| {
                    let envelope = self.deps.harness.antigravity_sign_in_credential(&token);
                    token.zeroize();
                    envelope.and_then(|bytes| String::from_utf8(bytes).ok())
                }),
        };
        raw.wipe();
        found
    }

    /// Asks the process to stop and waits (bounded) for its exit; kills the host otherwise.
    async fn stop_login(
        &self,
        session: &LoginSession,
        masker: &mut dyn OutputMasker,
        seq: &mut u64,
        reader: &mut dyn RunReader,
    ) -> Option<RunExit> {
        if let Some(writer) = session.writer.lock().await.as_mut() {
            let _ = writer.signal(RunSignal::Terminate).await;
            let _ = writer.shutdown(STOP_GRACE_MS).await;
        }
        let deadline = tokio::time::Instant::now() + STOP_WAIT;
        while let Ok(Ok(Some(event))) = tokio::time::timeout_at(deadline, reader.next()).await {
            if let Some(exit) = self.login_event(session, masker, seq, event) {
                return Some(exit);
            }
        }
        if let RunInspection::Exited(exit) = self.deps.session_host.inspect(&session.dir) {
            return Some(exit);
        }
        let _ = self.deps.session_host.terminate(&session.dir);
        None
    }

    /// Extracts and seals the credential (or records the failure), wipes the temporary
    /// directory and tells viewers and the UI.
    async fn finish_login(&self, session: &LoginSession, ending: Ending) {
        let exit_code = match &ending {
            Ending::Exited(exit) => exit.code,
            _ => None,
        };
        // Replaced by an import, the sign-in's own credentials are dropped unread, and it ends
        // as cancelled even when it ended by itself as the import came: the import flags it
        // before it cancels it, and its failure would be recorded on the imported sign-in.
        let superseded = session.superseded.load(Ordering::SeqCst);
        let cancelled = superseded
            || matches!(ending, Ending::Cancelled)
            || session.cancelled.load(Ordering::SeqCst);
        let credential = if superseded {
            Err("the sign-in was replaced by an imported auth.json".to_owned())
        } else {
            self.take_credential(session)
                .map(Secret::new)
                .ok_or_else(|| "the sign-in ended without producing a token".to_owned())
        };
        // A cancel that comes after the token was printed still keeps it: the sign-in had
        // succeeded (SPEC-243 LGN-002).
        let result: Option<Result<Secret, String>> = match credential {
            Err(_) if cancelled => None,
            credential => Some(credential.map_err(|reason| match &ending {
                Ending::TimedOut => format!(
                    "the sign-in timed out after {}",
                    human_duration(self.login_timeout())
                ),
                Ending::Lost => format!("the sign-in process was lost; {reason}"),
                Ending::Exited(exit) if !exit.is_clean() => match (exit.code, exit.signal) {
                    (Some(code), _) => format!("{reason} (exit code {code})"),
                    (None, Some(signal)) => format!("{reason} (stopped by signal {signal})"),
                    (None, None) => reason,
                },
                _ => reason,
            })),
        };
        let mut failure = None;
        let phase = match result {
            None => LoginPhase::Cancelled,
            Some(Ok(mut secret)) => {
                let stored = self.store_credential(&session.account_id, &secret).await;
                // The plaintext copy goes once the credential is sealed (or could not be).
                secret.zeroize();
                match stored {
                    Ok(()) => LoginPhase::Succeeded,
                    // The account was removed meanwhile: nothing to sign in.
                    Err(AppError::NotFound) => LoginPhase::Cancelled,
                    Err(err) => {
                        tracing::error!(error = %err, "could not store an account credential");
                        let reason = "the credential could not be stored";
                        self.record_login_failure(&session.account_id, reason).await;
                        failure = Some(reason.to_owned());
                        LoginPhase::Failed
                    }
                }
            }
            Some(Err(reason)) => {
                self.record_login_failure(&session.account_id, &reason)
                    .await;
                failure = Some(reason);
                LoginPhase::Failed
            }
        };
        let dir = session.dir.clone();
        let _ = tokio::task::spawn_blocking(move || secure_delete(&dir)).await;
        if let Ok(mut why) = session.failure.lock() {
            why.clone_from(&failure);
        }
        if let Ok(mut p) = session.phase.lock() {
            *p = (phase, exit_code);
        }
        session.finished_at.store(self.now().0, Ordering::SeqCst);
        session.hub.state_changed();
        session
            .hub
            .exit_at(phase.as_str(), exit_code, failure.as_deref());
        session.ended.notify_waiters();
        if phase != LoginPhase::Cancelled {
            let _ = self
                .deps
                .store
                .audit(
                    self.now(),
                    "system",
                    if phase == LoginPhase::Succeeded {
                        "account.login_succeeded"
                    } else {
                        "account.login_failed"
                    },
                    Some(session.account_id.as_str()),
                    None,
                )
                .await;
            self.publish_account_id(&session.account_id).await;
        }
    }

    async fn store_credential(&self, account: &AccountId, secret: &Secret) -> AppResult<()> {
        let sealed = self.deps.crypto.seal(secret.expose().as_bytes())?;
        self.store_sealed_credential(account, &sealed).await
    }

    /// Stores a new sign-in's sealed credential as `ok`, the terminal's or a pasted one
    /// (SPEC-502 TKP-005), under the lock every write of a subscription's state takes.
    async fn store_sealed_credential(&self, account: &AccountId, sealed: &Sealed) -> AppResult<()> {
        let store = &self.deps.store;
        let _writing = self.capacity.usage_writes.lock().await;
        let Some(record) = store.account(account).await? else {
            return Err(AppError::NotFound);
        };
        // A model's limit Claude reported to the previous sign-in is not this one's (it may be
        // another Claude account, or the same one with credits again), and no usage reading
        // would end it before its reset (SPEC-464 UCL-004). Dropped before the credential is
        // stored, so the new sign-in is never seen with the old one's limit.
        let usage = account_usage(&record);
        let known = usage.without_model_windows();
        if known != usage {
            store
                .set_account_state(
                    account,
                    record.status,
                    Some(&usage_json::to_json(&known)),
                    record.last_error.as_deref(),
                    self.now(),
                )
                .await?;
        }
        store
            .set_account_credential(account, sealed, AccountStatus::Ok, self.now())
            .await
    }

    /// Records a failed login. An account that still holds a usable credential keeps its
    /// status (a failed re-login must not take a working account out of rotation). One that
    /// needs a new sign-in keeps needing it, and the reason it had: as `error` it would be a
    /// status that nothing takes for "needs a sign-in" (SPEC-483 SGN-001). Only a first sign-in
    /// that fails is an `error`.
    async fn record_login_failure(&self, account: &AccountId, reason: &str) {
        let store = &self.deps.store;
        // Under the lock every write of a subscription's status takes: this one reads the
        // status and writes it back, and would write `ok` over a refusal recorded in between.
        let _writing = self.capacity.usage_writes.lock().await;
        let Ok(Some(record)) = store.account(account).await else {
            return;
        };
        let (status, message) = match record.status {
            status if record.credential.is_some() && status.healthy() => {
                (status, format!("re-login failed: {reason}"))
            }
            AccountStatus::Relogin => (
                AccountStatus::Relogin,
                record.last_error.unwrap_or_else(|| reason.to_owned()),
            ),
            _ => (AccountStatus::Error, reason.to_owned()),
        };
        if let Err(err) = store
            .set_account_state(account, status, None, Some(&message), self.now())
            .await
        {
            tracing::error!(error = %err, "could not record a login failure");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPEC-503 CDX-005: the `auth.json` a Codex sign-in wrote is read only when it is a plain
    /// file within the credential bound: a larger one, a link or a folder is refused unread.
    #[test]
    fn a_codex_sign_ins_file_is_read_within_its_bound() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let usable = |_: &[u8]| None;
        let path = dir.path().join("auth.json");
        std::fs::write(&path, br#"{"OPENAI_API_KEY":"sk-x"}"#)?;
        assert_eq!(
            read_login_file(&path, usable).as_deref(),
            Ok(&br#"{"OPENAI_API_KEY":"sk-x"}"#[..])
        );
        let large = std::fs::File::create(&path)?;
        large.set_len(u64::try_from(CODEX_LOGIN_AUTH_MAX)? + 1)?;
        let read = Cell::new(false);
        let watched = |_: &[u8]| {
            read.set(true);
            None
        };
        assert!(read_login_file(&path, watched).is_err());
        assert!(!read.get(), "a file over the bound is not read");
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&path, &link)?;
        assert!(read_login_file(&link, usable).is_err());
        assert!(read_login_file(dir.path(), usable).is_err());
        Ok(())
    }

    /// Each kind of unusable sign-in file keeps its own refusal: a socket and a link are "not
    /// usable" like a folder, a missing file is not stored, a larger one is too large.
    #[test]
    fn a_codex_sign_ins_unusable_file_says_why() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let usable = |_: &[u8]| None;
        let unusable = Err("the Codex credentials file is not usable".to_owned());
        let path = dir.path().join("auth.json");
        assert_eq!(
            read_login_file(&path, usable),
            Err("the Codex sign-in did not store credentials".to_owned())
        );
        let socket = dir.path().join("socket.json");
        let _listener = std::os::unix::net::UnixListener::bind(&socket)?;
        assert_eq!(read_login_file(&socket, usable), unusable);
        std::fs::write(&path, b"{}")?;
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&path, &link)?;
        assert_eq!(read_login_file(&link, usable), unusable);
        assert_eq!(read_login_file(dir.path(), usable), unusable);
        std::fs::File::create(&path)?.set_len(u64::try_from(CODEX_LOGIN_AUTH_MAX)? + 1)?;
        assert_eq!(
            read_login_file(&path, usable),
            Err("the Codex credentials file is too large".to_owned())
        );
        Ok(())
    }
    use std::cell::Cell;
    use yulius_domain::time::Timestamp;

    /// SPEC-110 TUS-004: a subscription's cost is of its runs started in the window that reported
    /// usage and whose model has a price; none such is `None`, never $0.
    #[test]
    fn a_subscriptions_cost_counts_only_priced_runs_with_usage()
    -> Result<(), Box<dyn std::error::Error>> {
        let a = AccountId::parse("a")?;
        let run = |account: &str,
                   at: i64,
                   model: &str,
                   tokens: Option<u64>|
         -> Result<crate::model::TokenRunRecord, Box<dyn std::error::Error>> {
            Ok(crate::model::TokenRunRecord {
                account_id: Some(AccountId::parse(account)?),
                started_at: Timestamp(at),
                ended_at: None,
                metrics: Some(crate::model::MetricsRecord {
                    model: Some(model.into()),
                    input_tokens: tokens,
                    output_tokens: tokens,
                    ..crate::model::MetricsRecord::default()
                }),
            })
        };
        let runs = vec![
            run("a", 100, "claude-opus-5-5", Some(1_000_000))?, // $4 + $20
            run("a", 50, "claude-opus-5-5", Some(1_000_000))?,  // before the window
            run("b", 100, "claude-opus-5-5", Some(1_000_000))?, // another subscription
        ];
        assert_eq!(account_cost(&runs, &a, Timestamp(60)), Some(24.0));
        let silent = vec![run("a", 100, "claude-opus-5-5", None)?];
        assert_eq!(
            account_cost(&silent, &a, Timestamp(60)),
            None,
            "no usage is not $0"
        );
        let unpriced = vec![run("a", 100, "mystery-model", Some(5))?];
        assert_eq!(account_cost(&unpriced, &a, Timestamp(60)), None);
        let codex = vec![run("a", 100, "gpt-6.2-astra", Some(1_000_000))?];
        assert_eq!(account_cost(&codex, &a, Timestamp(60)), Some(48.0));
        // SPEC-619 AC-4: a Codex subagent's part at its own model, the rest at the run's.
        let mut spawned = run("a", 100, "gpt-6.2-sol", Some(1_000_000))?;
        if let Some(metrics) = &mut spawned.metrics {
            metrics.parts = vec![yulius_domain::usage::ModelTokens {
                model: "gpt-6.2-astra".into(),
                usage: yulius_domain::usage::TokenUsage {
                    input: Some(500_000),
                    output: Some(500_000),
                    cache_read: None,
                    cache_write: None,
                },
            }];
        }
        assert_eq!(
            account_cost(&[spawned], &a, Timestamp(60)),
            Some(6.0 + 24.0)
        );
        Ok(())
    }

    #[test]
    fn raw_output_keeps_the_newest_bytes() {
        let mut raw = RawOutput::default();
        raw.push(&vec![b'a'; LOGIN_RAW_MAX]);
        raw.push(b"tail");
        assert_eq!(raw.bytes.len(), LOGIN_RAW_MAX);
        assert!(raw.bytes.ends_with(b"tail"));
        assert!(raw.bytes.starts_with(b"aaaa"));
    }

    /// SPEC-404 ALG-001 (#731): the wipe zeroes the whole allocation, whether the output filled
    /// it (and pushed the token's start out) or not.
    #[test]
    fn wiping_raw_output_zeroes_its_whole_allocation() {
        let token = b"sk-ant-oat01-AAAAAAAAAAAAAAAAAAAAAAAA";
        let mut short = RawOutput::default();
        short.push(token);
        let mut full = RawOutput::default();
        full.push(token);
        full.push(&vec![b'a'; LOGIN_RAW_MAX - 20]);
        assert!(
            full.bytes.starts_with(b"AAAA"),
            "the token's start was pushed out"
        );
        for mut raw in [short, full] {
            let at = raw.bytes.as_ptr();
            raw.wipe();
            assert_eq!(raw.bytes.as_ptr(), at, "the one allocation");
            assert_eq!(raw.bytes.len(), raw.bytes.capacity());
            assert!(raw.bytes.len() >= LOGIN_RAW_MAX);
            assert!(raw.bytes.iter().all(|&b| b == 0));
        }
    }

    /// SPEC-404 ALG-001 (#731): growing would free an earlier copy of the token unzeroed, so the
    /// buffer keeps its one allocation, whatever the chunk sizes.
    #[test]
    fn raw_output_never_reallocates() {
        let mut raw = RawOutput::default();
        raw.push(b"sk-ant-oat01-");
        let (at, capacity) = (raw.bytes.as_ptr(), raw.bytes.capacity());
        for size in [
            1,
            4096,
            LOGIN_RAW_MAX - 1,
            LOGIN_RAW_MAX,
            3 * LOGIN_RAW_MAX,
            7,
        ] {
            raw.push(&vec![b'x'; size]);
            assert!(raw.bytes.len() <= LOGIN_RAW_MAX);
            assert_eq!(raw.bytes.as_ptr(), at, "after a chunk of {size} bytes");
            assert_eq!(raw.bytes.capacity(), capacity);
        }
        assert!(raw.bytes.ends_with(b"xxxxxxx"));
        // A chunk larger than the bound keeps its newest bytes.
        let mut oversized = vec![b'o'; LOGIN_RAW_MAX];
        oversized.extend_from_slice(b"newest");
        raw.push(&oversized);
        assert_eq!(raw.bytes.len(), LOGIN_RAW_MAX);
        assert!(raw.bytes.ends_with(b"newest"));
        assert_eq!(raw.bytes.as_ptr(), at);
    }

    /// SPEC-502 TKP-003: only the shape `claude setup-token` prints is taken, trimmed; the
    /// refusal never holds the input.
    #[test]
    fn pasted_tokens_must_have_the_setup_token_shape() {
        let body = "SYNTHETICpaste0123456789-_abcdefXYZ";
        let good = format!("sk-ant-oat01-{body}");
        assert_eq!(
            pasted_token(&format!("  {good}\n"))
                .ok()
                .map(|s| s.0.expose().to_owned()),
            Some(good.clone())
        );
        let longest = format!("sk-ant-oat01-{}", "a".repeat(PASTED_TOKEN_MAX - 13));
        assert!(pasted_token(&longest).is_ok());
        let too_long = format!("{longest}a");
        let refused = [
            String::new(),
            "   ".into(),
            body.into(),
            format!("sk-ant-api03-{body}"),
            "sk-ant-oat01-short".into(),
            format!("sk-ant-oat01-{}", "a".repeat(CLAUDE_TOKEN_MIN_BODY - 1)),
            format!("{good} {good}"),
            format!("{good}!"),
            format!("{good}\u{e9}"),
            format!("Your token: {good}"),
            too_long,
        ];
        for input in &refused {
            assert!(
                matches!(pasted_token(input), Err(AppError::Invalid(ref m)) if !m.contains("SYNTHETIC")),
                "{input:?} was taken"
            );
        }
        assert!(
            pasted_token(&format!(
                "sk-ant-oat01-{}",
                "a".repeat(CLAUDE_TOKEN_MIN_BODY)
            ))
            .is_ok()
        );
    }

    /// SPEC-502 TKP-006: a pasted token's working copy is wiped whenever it is dropped (also with
    /// a request dropped while Claude's profile is asked), and a wipe leaves nothing of it.
    #[test]
    fn a_pasted_token_is_wiped_when_it_is_dropped() -> Result<(), Box<dyn std::error::Error>> {
        let good = format!("sk-ant-oat01-{}", "SYNTHETICwipe0123456789");
        let mut token = pasted_token(&good).map_err(|_| "a token of the right shape")?;
        token.wipe();
        assert!(token.0.expose().is_empty());
        let before = PASTED_WIPES.with(Cell::get);
        drop(pasted_token(&good));
        assert_eq!(
            PASTED_WIPES.with(Cell::get),
            before + 1,
            "dropping it wipes it"
        );
        Ok(())
    }

    #[test]
    fn labels_are_validated() {
        assert_eq!(
            validate_label("  Claude #1 ").ok().as_deref(),
            Some("Claude #1")
        );
        assert!(validate_label("   ").is_err());
        assert!(validate_label("bad\nlabel").is_err());
        assert!(validate_label(&"x".repeat(LABEL_MAX + 1)).is_err());
    }

    #[test]
    fn unknown_usage_stays_null() {
        let empty = usage_view(&AccountUsage::default());
        assert_eq!(empty, AccountUsageView::default());
        let known = usage_view(&AccountUsage {
            primary: Some(UsageWindow {
                used_percent: Some(f64::NAN),
                window_minutes: Some(300),
                resets_at: Some(Timestamp(0)),
            }),
            ..AccountUsage::default()
        });
        let primary = known.primary.as_ref();
        assert_eq!(primary.and_then(|w| w.used_percent), None, "NaN is unknown");
        assert_eq!(
            primary.and_then(|w| w.resets_at.clone()).as_deref(),
            Some("1970-01-01T00:00:00Z")
        );
        assert!(known.secondary.is_none());
        // A model's own weekly window is shown as its own, never as the week (SPEC-464).
        let fable = usage_view(&AccountUsage {
            weekly_fable: Some(UsageWindow {
                used_percent: Some(100.0),
                window_minutes: Some(10_080),
                resets_at: Some(Timestamp(0)),
            }),
            ..AccountUsage::default()
        });
        assert_eq!(
            fable.weekly_fable.as_ref().and_then(|w| w.used_percent),
            Some(100.0)
        );
        assert!(fable.secondary.is_none() && fable.weekly_opus.is_none());
        assert!(
            !fable.limit_reached,
            "a model's limit is not the subscription's"
        );
        // A limit of the whole subscription is shown as one, with its end when Claude named it:
        // "Run #N on…" refuses every task for it (SPEC-464).
        let whole = usage_view(&AccountUsage {
            limit_reached: true,
            limit_resets_at: Some(Timestamp(0)),
            ..AccountUsage::default()
        });
        assert!(whole.limit_reached);
        assert_eq!(
            whole.limit_resets_at.as_deref(),
            Some("1970-01-01T00:00:00Z")
        );
    }

    #[test]
    fn secure_delete_removes_files_and_does_not_follow_symlinks()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("yulius-wipe-{}", std::process::id()));
        let outside = root.with_extension("outside");
        std::fs::create_dir_all(root.join("nested"))?;
        std::fs::write(&outside, b"keep me")?;
        std::fs::write(root.join("nested").join("auth.json"), b"secret")?;
        std::os::unix::fs::symlink(&outside, root.join("link"))?;
        secure_delete(&root);
        assert!(!root.exists());
        assert_eq!(std::fs::read(&outside)?, b"keep me");
        std::fs::remove_file(&outside)?;
        Ok(())
    }
}
