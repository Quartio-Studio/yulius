//! Superagent chats (SPEC-708, ADR-0490): a person's independent conversations with Yulius, each
//! able to work in every sandbox they can access.
//!
//! Contract:
//! - a chat is its owner's only: anyone else's id is not found; at most [`MAX_OPEN_CHATS`] not
//!   archived per person (CHT-001);
//! - each chat runs as a Global Superagent session (SPEC-427) in its own folder
//!   (`users/<id>/superagent/<folder>`), so the newest Claude Code conversation there is its own
//!   and resumes on its next open (CHT-003); at most [`MAX_LIVE_CHATS`] run per person (CHT-004);
//! - archiving ends its session, so its bearer is refused from then on (CHT-005).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde::Serialize;
use yulius_domain::ids::{SandboxId, UserId};
use yulius_domain::permission::{AccessLevel, Action};
use yulius_domain::time::Timestamp;

use crate::auth::{AuthContext, rfc3339};
use crate::cockpit::Seat;
use crate::context::App;
use crate::error::{AppError, AppResult};
use crate::model::{SandboxRecord, UserRecord};
use crate::shells::{ShellInfo, ShellRuntime};

/// The most chats not archived one person has (CHT-001).
pub const MAX_OPEN_CHATS: usize = 200;
/// The most chat sessions of one person that run at a time (CHT-004).
pub const MAX_LIVE_CHATS: usize = 3;
/// The longest title, in characters.
pub const MAX_TITLE_CHARS: usize = 80;
/// A chat's title until its person names it.
pub const NEW_CHAT_TITLE: &str = "New chat";
/// The title of the chat the Global Superagent's conversation becomes (CHT-006).
pub const GLOBAL_CHAT_TITLE: &str = "Global Superagent";
/// The folder of that chat: the Global Superagent's working folder before chats.
pub const GLOBAL_CHAT_FOLDER: &str = "work";
/// The import mark of that chat.
pub const GLOBAL_SOURCE: &str = "global";
/// The largest sandbox Superagent transcript brought over as a chat (CHT-007).
pub const MAX_BROUGHT_OVER_BYTES: u64 = 16 * 1024 * 1024;

/// One chat as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatRecord {
    /// Its id (16 hex digits).
    pub id: String,
    /// Its owner.
    pub user: UserId,
    /// Its title.
    pub title: String,
    /// Whether it is pinned to the top of the list.
    pub pinned: bool,
    /// Its folder, relative to its person's `superagent` folder.
    pub folder: String,
    /// The sandbox whose Superagent conversation it was brought over from (CHT-007).
    pub origin_sandbox: Option<SandboxId>,
    /// When it was started.
    pub created_at: Timestamp,
    /// When it was opened last.
    pub opened_at: Timestamp,
    /// When it was archived.
    pub archived_at: Option<Timestamp>,
}

/// A change to a chat; `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatChange {
    /// A new title (already cleaned).
    pub title: Option<String>,
    /// Pinned or not.
    pub pinned: Option<bool>,
    /// Archived at this time (`Some(Some(_))`) or restored (`Some(None)`).
    pub archived_at: Option<Option<Timestamp>>,
    /// Opened at this time.
    pub opened_at: Option<Timestamp>,
}

/// `title` trimmed, checked as CHT-001 says.
///
/// # Errors
/// `Invalid` when it is empty, longer than [`MAX_TITLE_CHARS`] or holds a control character.
pub fn clean_title(title: &str) -> AppResult<String> {
    let title = title.trim();
    if title.is_empty()
        || title.chars().count() > MAX_TITLE_CHARS
        || title.chars().any(char::is_control)
    {
        return Err(AppError::Invalid(format!(
            "a chat title has 1 to {MAX_TITLE_CHARS} characters and no control characters"
        )));
    }
    Ok(title.to_owned())
}

/// The folder of a chat: `chats/<id>`.
#[must_use]
pub fn new_chat_folder(id: &str) -> String {
    format!("chats/{id}")
}

/// What a person is told when all their live chats are in a turn (CHT-004).
const ALL_WORKING: &str =
    "Three chats are working: wait for one to finish its turn, or archive one";
/// What opening an archived chat says (CHT-002).
pub(crate) const ARCHIVED: &str = "Restore this chat first";
/// What opening a chat brought over from a sandbox its person no longer sees says (CHT-005).
const LOST_ORIGIN: &str = "You no longer have access to the sandbox this conversation began in";
/// What an open says when the session that would make room could not be ended (CHT-004).
const NOT_ENDED: &str = "Another chat could not be ended to make room: try again";

/// One chat as the API shows it (CHT-002).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChatView {
    /// Its id.
    pub id: String,
    /// Its title.
    pub title: String,
    /// Whether it is pinned.
    pub pinned: bool,
    /// The sandbox its conversation was brought over from (CHT-007).
    pub origin_sandbox: Option<String>,
    /// Whether its person still sees that sandbox, so it opens (CHT-005); true without one.
    pub origin_access: bool,
    /// When it was started (RFC 3339).
    pub created_at: String,
    /// When it was opened last (RFC 3339).
    pub opened_at: String,
    /// When it was archived (RFC 3339).
    pub archived_at: Option<String>,
    /// Whether its session runs.
    pub running: bool,
}

/// A change a person asks for (`PATCH /api/superagent/chats/{id}`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatPatch {
    /// A new title.
    pub title: Option<String>,
    /// Pin or unpin.
    pub pinned: Option<bool>,
    /// Archive or restore.
    pub archived: Option<bool>,
}

/// Whether `folder` is one a chat may have: [`GLOBAL_CHAT_FOLDER`] or `chats/<16 hex digits>`.
fn valid_folder(folder: &str) -> bool {
    folder == GLOBAL_CHAT_FOLDER
        || folder.strip_prefix("chats/").is_some_and(|id| {
            id.len() == 16
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

impl App {
    /// The working folder of `user`'s `chat`: its own, under their Global Superagent folder.
    pub(crate) fn chat_work(&self, user: &UserId, chat: &ChatRecord) -> PathBuf {
        self.global_superagent_dir(user).join(&chat.folder)
    }

    /// [`Self::chat_work`], made (owner-only) when missing.
    ///
    /// # Errors
    /// `Internal` when it cannot be made or the stored folder is not a chat's.
    pub(crate) fn chat_folder(&self, user: &UserId, chat: &ChatRecord) -> AppResult<PathBuf> {
        if !valid_folder(&chat.folder) {
            return Err(AppError::Internal(format!(
                "chat {} has no valid folder",
                chat.id
            )));
        }
        let dir = self.global_superagent_dir(user);
        crate::remote_files::private_dir(&dir)?;
        if chat.folder != GLOBAL_CHAT_FOLDER {
            crate::remote_files::private_dir(&dir.join("chats"))?;
        }
        let work = self.chat_work(user, chat);
        crate::remote_files::private_dir(&work)?;
        Ok(work)
    }

    /// The chat of a running chat session, still there and not archived; `None` for another
    /// Cockpit.
    ///
    /// # Errors
    /// `NotFound` when its chat is gone, `Conflict` when it is archived, `Forbidden` when its
    /// person no longer sees the sandbox it was brought over from (CHT-005); store and GitHub
    /// failures.
    pub(crate) async fn runtime_chat(
        &self,
        user: &UserRecord,
        runtime: &ShellRuntime,
    ) -> AppResult<Option<ChatRecord>> {
        let Some(id) = runtime.chat.as_deref() else {
            return Ok(None);
        };
        let chat = self
            .deps
            .store
            .superagent_chat(runtime.creator(), id)
            .await?
            .ok_or(AppError::NotFound)?;
        if chat.archived_at.is_some() {
            return Err(AppError::Conflict(ARCHIVED.into()));
        }
        if self.origin_lost(user, &chat).await? {
            return Err(AppError::Forbidden(LOST_ORIGIN.into()));
        }
        Ok(Some(chat))
    }

    /// The chat a running session's record names (`Some`), or for a record from before chats
    /// its person's Global Superagent chat (CHT-006), not archived.
    ///
    /// # Errors
    /// `NotFound` when there is none.
    pub(crate) async fn adopted_chat(
        &self,
        user: &UserId,
        chat: Option<&str>,
    ) -> AppResult<ChatRecord> {
        let found = match chat {
            Some(id) => self.deps.store.superagent_chat(user, id).await?,
            None => self.global_chat(user).await?,
        };
        let chat = found
            .filter(|chat| chat.archived_at.is_none())
            .ok_or(AppError::NotFound)?;
        // Nor one whose origin its person no longer sees (CHT-005); a failed lookup keeps it.
        if chat.origin_sandbox.is_some()
            && let Some(person) = self.deps.store.user(user).await?
            && matches!(self.origin_lost(&person, &chat).await, Ok(true))
        {
            return Err(AppError::NotFound);
        }
        Ok(chat)
    }

    /// `user`'s Global Superagent chat (CHT-006): the Global Superagent's folder from before
    /// chats, made a chat the first time it is looked for; `None` when they never had one.
    ///
    /// # Errors
    /// Store failures.
    pub(crate) async fn global_chat(&self, user: &UserId) -> AppResult<Option<ChatRecord>> {
        let store = &self.deps.store;
        if !store.superagent_chat_imported(user, GLOBAL_SOURCE).await?
            && self
                .global_superagent_dir(user)
                .join(GLOBAL_CHAT_FOLDER)
                .is_dir()
        {
            let now = self.now();
            let chat = ChatRecord {
                id: self.new_shell_id(),
                user: user.clone(),
                title: GLOBAL_CHAT_TITLE.into(),
                pinned: false,
                folder: GLOBAL_CHAT_FOLDER.into(),
                origin_sandbox: None,
                created_at: now,
                opened_at: now,
                archived_at: None,
            };
            // Brought over once; another request may have just done it.
            store
                .insert_superagent_chat(&chat, MAX_OPEN_CHATS, Some(GLOBAL_SOURCE))
                .await?;
        }
        store.superagent_chat_in(user, GLOBAL_CHAT_FOLDER).await
    }

    /// The caller as a person who may have chats: they must be able to work in some sandbox,
    /// as the Global Superagent (GSA-001), and what was there before chats is brought over.
    async fn chat_person(&self, ctx: &AuthContext) -> AppResult<()> {
        self.global_host(&ctx.user, None).await?;
        self.global_chat(&ctx.user.id).await?;
        Ok(())
    }

    /// `chat` as the API shows it; `running` names the chats of its person with a session,
    /// `lost` the origin sandboxes they no longer see.
    fn chat_view(
        chat: &ChatRecord,
        running: &HashSet<String>,
        lost: &HashSet<SandboxId>,
    ) -> ChatView {
        ChatView {
            id: chat.id.clone(),
            title: chat.title.clone(),
            pinned: chat.pinned,
            origin_sandbox: chat.origin_sandbox.as_ref().map(|s| s.as_str().to_owned()),
            origin_access: chat
                .origin_sandbox
                .as_ref()
                .is_none_or(|s| !lost.contains(s)),
            created_at: rfc3339(chat.created_at),
            opened_at: rfc3339(chat.opened_at),
            archived_at: chat.archived_at.map(rfc3339),
            running: running.contains(&chat.id),
        }
    }

    /// `GET /api/superagent/chats[?archived=1]` (CHT-002).
    ///
    /// # Errors
    /// `Conflict` without a sandbox the caller can work in.
    pub async fn chats_list(
        self: &Arc<Self>,
        ctx: &AuthContext,
        archived: bool,
    ) -> AppResult<Vec<ChatView>> {
        self.chat_person(ctx).await?;
        let visible = self.visible_sandboxes(&ctx.user).await?;
        self.bring_over_sandbox_chats(&ctx.user, &visible).await?;
        let chats = self
            .deps
            .store
            .superagent_chats(&ctx.user.id, archived)
            .await?;
        let lost = self.lost_origins(&ctx.user, &chats, &visible).await;
        let running = self.running_chat_ids(&ctx.user.id);
        let views: Vec<ChatView> = chats
            .iter()
            .map(|chat| Self::chat_view(chat, &running, &lost))
            .collect();
        // A running chat whose origin is out of sight ends (CHT-005).
        for view in &views {
            if view.running && !view.origin_access {
                self.end_chat_detached(&ctx.user.id, &view.id);
            }
        }
        Ok(views)
    }

    /// `POST /api/superagent/chats {title?}`: a new chat, not started yet (CHT-002).
    ///
    /// # Errors
    /// `Invalid` for a bad title, `Conflict` without a sandbox the caller can work in or past
    /// [`MAX_OPEN_CHATS`].
    pub async fn chat_create(&self, ctx: &AuthContext, title: Option<&str>) -> AppResult<ChatView> {
        let title = title.map(clean_title).transpose()?;
        self.chat_person(ctx).await?;
        let chat = self.new_chat(&ctx.user.id, title).await?;
        Ok(Self::chat_view(&chat, &HashSet::new(), &HashSet::new()))
    }

    async fn new_chat(&self, user: &UserId, title: Option<String>) -> AppResult<ChatRecord> {
        let now = self.now();
        let id = self.new_shell_id();
        let chat = ChatRecord {
            folder: new_chat_folder(&id),
            id,
            user: user.clone(),
            title: title.unwrap_or_else(|| NEW_CHAT_TITLE.into()),
            pinned: false,
            origin_sandbox: None,
            created_at: now,
            opened_at: now,
            archived_at: None,
        };
        if !self
            .deps
            .store
            .insert_superagent_chat(&chat, MAX_OPEN_CHATS, None)
            .await?
        {
            return Err(AppError::Conflict(format!(
                "you have {MAX_OPEN_CHATS} chats; archive one to start another"
            )));
        }
        Ok(chat)
    }

    /// `PATCH /api/superagent/chats/{id}`: renames, pins or unpins, archives or restores the
    /// caller's chat (CHT-002); archiving ends its session (CHT-005).
    ///
    /// # Errors
    /// `NotFound` for a chat not theirs, `Invalid` for a bad title, `Conflict` without a
    /// sandbox they can work in or when a restore passes [`MAX_OPEN_CHATS`].
    pub async fn chat_update(
        self: &Arc<Self>,
        ctx: &AuthContext,
        id: &str,
        patch: &ChatPatch,
    ) -> AppResult<ChatView> {
        let change = ChatChange {
            title: patch.title.as_deref().map(clean_title).transpose()?,
            pinned: patch.pinned,
            archived_at: patch.archived.map(|archived| archived.then(|| self.now())),
            opened_at: None,
        };
        self.chat_person(ctx).await?;
        let store = &self.deps.store;
        let before = store
            .superagent_chat(&ctx.user.id, id)
            .await?
            .ok_or(AppError::NotFound)?;
        // Archiving an archived chat keeps when it was archived.
        let change = ChatChange {
            archived_at: change
                .archived_at
                .filter(|at| at.is_none() || before.archived_at.is_none()),
            ..change
        };
        let chat = store
            .update_superagent_chat(&ctx.user.id, id, &change, MAX_OPEN_CHATS)
            .await?
            .ok_or(AppError::NotFound)?;
        if chat.archived_at.is_some() {
            // Detached, so a request dropped now still ends it.
            let app = Arc::clone(self);
            let (user, id) = (ctx.user.id.clone(), id.to_owned());
            Self::run_detached(async move {
                app.end_archived_chat(&user, &id).await;
                Ok(())
            })
            .await?;
        }
        let visible = self.visible_sandboxes(&ctx.user).await?;
        let lost = self
            .lost_origins(&ctx.user, std::slice::from_ref(&chat), &visible)
            .await;
        Ok(Self::chat_view(
            &chat,
            &self.running_chat_ids(&ctx.user.id),
            &lost,
        ))
    }

    /// Ends the session of `user`'s archived chat `id`, after a start of it under way: a start
    /// reads its chat again under the same lock, so none registers after this (CHT-005).
    async fn end_archived_chat(&self, user: &UserId, id: &str) {
        let Ok(_starting) = self
            .cockpit_start_slot(user, Seat::Chat(id.to_owned()))
            .await
        else {
            return;
        };
        if let Some(running) = self.running_chat(user, id)
            && !self.end_shells(std::slice::from_ref(&running)).await
        {
            // Its bearer is refused anyway: its chat is archived or its origin out of sight.
            tracing::warn!(shell = %running.id(), chat = %id, "a chat's session could not be ended yet");
        }
    }

    /// `POST /api/superagent/chats/{id}/open`: the caller's chat's running session, or a new
    /// one resuming its conversation; marks it opened (CHT-002, CHT-003).
    ///
    /// # Errors
    /// `NotFound` for a chat not theirs, `Conflict` for an archived one, without a sandbox they
    /// can work in or with three of their chats in a turn; as the Global Superagent's start.
    pub async fn chat_open(self: &Arc<Self>, ctx: &AuthContext, id: &str) -> AppResult<ShellInfo> {
        self.chat_person(ctx).await?;
        let store = &self.deps.store;
        let chat = store
            .superagent_chat(&ctx.user.id, id)
            .await?
            .ok_or(AppError::NotFound)?;
        if chat.archived_at.is_some() {
            return Err(AppError::Conflict(ARCHIVED.into()));
        }
        if self.origin_lost(&ctx.user, &chat).await? {
            self.end_chat_detached(&ctx.user.id, id);
            return Err(AppError::Forbidden(LOST_ORIGIN.into()));
        }
        let opened = ChatChange {
            opened_at: Some(self.now()),
            ..ChatChange::default()
        };
        store
            .update_superagent_chat(&ctx.user.id, id, &opened, MAX_OPEN_CHATS)
            .await?;
        if let Some(running) = self.running_chat(&ctx.user.id, id)
            && self
                .require_for(
                    ctx,
                    running.sandbox(),
                    yulius_domain::permission::Action::Work,
                )
                .await
                .is_ok()
        {
            return Ok(running.info());
        }
        // Detached from the request, as the sandbox Superagent's start (SPEC-077 DRS-001).
        let app = Arc::clone(self);
        let user = ctx.user.clone();
        Self::run_detached(async move { app.start_requested_chat(&user, &chat).await }).await
    }

    /// The caller's chat opened last, a new one when they have none (CHT-008).
    pub(crate) async fn last_opened_chat(&self, ctx: &AuthContext) -> AppResult<ChatRecord> {
        self.chat_person(ctx).await?;
        // Two opens at once start one chat, not one each.
        let _room = self.chat_room_slot(&ctx.user.id).await?;
        let chats = self
            .deps
            .store
            .superagent_chats(&ctx.user.id, false)
            .await?;
        let mut chats = chats;
        chats.sort_by_key(|chat| std::cmp::Reverse((chat.opened_at.0, chat.created_at.0)));
        // Not one brought over from a sandbox they no longer see (CHT-005); a failed lookup
        // is the open's error, not a new chat.
        for chat in chats {
            if !self.origin_lost(&ctx.user, &chat).await? {
                return Ok(chat);
            }
        }
        self.new_chat(&ctx.user.id, None).await
    }

    /// Makes room for `user`'s chat `chat` to start (CHT-004): with [`MAX_LIVE_CHATS`] others
    /// running, the one opened least recently whose turn is not open ends (as many as it takes,
    /// should more run). The caller holds [`Self::chat_room_slot`].
    ///
    /// # Errors
    /// `Conflict` when too many are in a turn, or one chosen could not be ended.
    pub(crate) async fn make_room_for_chat(&self, user: &UserId, chat: &str) -> AppResult<()> {
        let others: Vec<Arc<ShellRuntime>> = self
            .running_chats(user)
            .into_iter()
            .filter(|shell| shell.chat.as_deref() != Some(chat))
            .collect();
        let Some(over) = (others.len() + 1)
            .checked_sub(MAX_LIVE_CHATS)
            .filter(|n| *n > 0)
        else {
            return Ok(());
        };
        let opened: std::collections::HashMap<String, i64> = self
            .deps
            .store
            .superagent_chats(user, false)
            .await?
            .into_iter()
            .map(|chat| (chat.id, chat.opened_at.0))
            .collect();
        let mut idle: Vec<Arc<ShellRuntime>> = others
            .into_iter()
            .filter(|shell| !shell.turn_open.load(Ordering::SeqCst))
            .collect();
        // Archived or gone chats first (0), then by when they were opened, then started; a
        // total order, so ties never fall to the map's.
        idle.sort_by_key(|shell| {
            (
                shell
                    .chat
                    .as_ref()
                    .and_then(|id| opened.get(id).copied())
                    .unwrap_or(0),
                shell.started_ms(),
                shell.id().to_owned(),
            )
        });
        if idle.len() < over {
            return Err(AppError::Conflict(ALL_WORKING.into()));
        }
        for oldest in &idle[..over] {
            tracing::info!(shell = %oldest.id(), user = %user, "a Superagent chat ends to make room for another");
            if !self.end_shells(std::slice::from_ref(oldest)).await {
                return Err(AppError::Conflict(NOT_ENDED.into()));
            }
        }
        Ok(())
    }

    /// Whether the Cockpit `shell` may be in a turn, as its watch last read it (tests,
    /// diagnostics); `None` for no such shell.
    #[must_use]
    pub fn cockpit_turn_open(&self, shell: &str) -> Option<bool> {
        self.shell(shell)
            .map(|runtime| runtime.turn_open.load(Ordering::SeqCst))
    }

    /// The origin sandboxes of `chats` that `user` no longer sees (CHT-005): those not among
    /// the live sandboxes of `visible` (which leaves out a sandbox whose lookup failed), each
    /// confirmed by [`Self::origin_lost`]; a failed lookup is not a lost sight.
    async fn lost_origins(
        &self,
        user: &UserRecord,
        chats: &[ChatRecord],
        visible: &[(SandboxRecord, AccessLevel)],
    ) -> HashSet<SandboxId> {
        let seen: HashSet<&SandboxId> = visible
            .iter()
            .filter(|(sandbox, _)| sandbox.removed_at.is_none())
            .map(|(sandbox, _)| &sandbox.id)
            .collect();
        let mut checked = HashSet::new();
        let mut lost = HashSet::new();
        for chat in chats {
            let Some(origin) = &chat.origin_sandbox else {
                continue;
            };
            if seen.contains(origin) || !checked.insert(origin.clone()) {
                continue;
            }
            if matches!(self.origin_lost(user, chat).await, Ok(true)) {
                lost.insert(origin.clone());
            }
        }
        lost
    }

    /// Whether `user` no longer sees the sandbox `chat` was brought over from (CHT-005): false
    /// for a chat started in Yulius. A failed lookup (GitHub unreachable) is its error, not a
    /// loss of access.
    ///
    /// # Errors
    /// Store and GitHub failures other than "no access".
    pub(crate) async fn origin_lost(
        &self,
        user: &UserRecord,
        chat: &ChatRecord,
    ) -> AppResult<bool> {
        let Some(origin) = &chat.origin_sandbox else {
            return Ok(false);
        };
        match self.require(user, origin, Action::View).await {
            Ok(_) => Ok(false),
            Err(AppError::NotFound | AppError::Forbidden(_)) => Ok(true),
            Err(err) => Err(err),
        }
    }

    /// Ends `user`'s chat `id`'s session, if any, detached (CHT-005): its origin sandbox is out
    /// of their sight.
    fn end_chat_detached(self: &Arc<Self>, user: &UserId, id: &str) {
        let (app, user, id) = (Arc::clone(self), user.clone(), id.to_owned());
        tokio::spawn(async move { app.end_archived_chat(&user, &id).await });
    }

    /// The ids of `user`'s chats with a running session.
    fn running_chat_ids(&self, user: &UserId) -> HashSet<String> {
        self.running_chats(user)
            .into_iter()
            .filter_map(|shell| shell.chat.clone())
            .collect()
    }

    /// How many hold or wait for `user`'s chats' room lock (tests, diagnostics).
    #[must_use]
    pub fn chat_room_holders(&self, user: &UserId) -> usize {
        let key = (user.clone(), Seat::ChatRoom);
        self.shells
            .cockpit_start
            .lock()
            .ok()
            .and_then(|starts| starts.get(&key).map(|lock| Arc::strong_count(lock) - 1))
            .unwrap_or(0)
    }

    /// The start lock of `user`'s chats as a whole, held while one makes room and starts
    /// (CHT-004), so two opens at once cannot pass the bound.
    pub(crate) async fn chat_room_slot(
        &self,
        user: &UserId,
    ) -> AppResult<crate::cockpit::CockpitStartSlot<'_>> {
        self.cockpit_start_slot(user, Seat::ChatRoom).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_trimmed_and_bounded() {
        assert_eq!(
            clean_title("  Sync clients ").ok().as_deref(),
            Some("Sync clients")
        );
        assert!(clean_title("   ").is_err());
        assert!(clean_title("a\u{7}b").is_err());
        assert!(clean_title(&"x".repeat(MAX_TITLE_CHARS)).is_ok());
        assert!(clean_title(&"x".repeat(MAX_TITLE_CHARS + 1)).is_err());
    }
}
