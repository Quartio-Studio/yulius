//! A sandbox's Backlog (SPEC-703 BKL-001..006): things to do written down without starting a
//! task, shared by the people who can see the sandbox. Viewers read it, writers add and remove
//! items, and each change is announced to the sandbox's viewers. Saving an item starts nothing.

use yulius_contracts::api::backlog::{BacklogItem, NewBacklogItem};
use yulius_contracts::events::UiEvent;
use yulius_domain::ids::SandboxId;
use yulius_domain::permission::Action;
use yulius_domain::time::Timestamp;

use crate::auth::{AuthContext, rfc3339};
use crate::context::App;
use crate::error::{AppError, AppResult};

/// Longest item, in characters (BKL-002).
pub const MAX_BACKLOG_CHARS: usize = 2_000;
/// Most items one sandbox keeps (BKL-002).
pub const MAX_BACKLOG_ITEMS: u32 = 200;

/// A stored item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklogRecord {
    /// `bl_` and 16 hex digits.
    pub id: String,
    /// Its sandbox.
    pub sandbox_id: SandboxId,
    /// The text, trimmed.
    pub text: String,
    /// Who wrote it down.
    pub created_by: String,
    /// When.
    pub created_at: Timestamp,
}

fn view(record: BacklogRecord) -> BacklogItem {
    BacklogItem {
        id: record.id,
        text: record.text,
        created_by: record.created_by,
        created_at: rfc3339(record.created_at),
    }
}

impl App {
    async fn backlog_sandbox(
        &self,
        ctx: &AuthContext,
        sandbox: &str,
        action: Action,
    ) -> AppResult<SandboxId> {
        let sid = SandboxId::parse(sandbox).map_err(|_| AppError::NotFound)?;
        self.require_for(ctx, &sid, action).await?;
        Ok(sid)
    }

    fn backlog_changed(&self, sid: &SandboxId) {
        self.events.publish(
            Some(sid.clone()),
            false,
            UiEvent::BacklogChanged {
                sandbox_id: sid.to_string(),
            },
        );
    }

    /// `GET /api/sandboxes/{sid}/backlog`: the items, oldest first.
    ///
    /// # Errors
    /// `NotFound` without read access to the sandbox.
    pub async fn backlog(&self, ctx: &AuthContext, sandbox: &str) -> AppResult<Vec<BacklogItem>> {
        let sid = self.backlog_sandbox(ctx, sandbox, Action::View).await?;
        let items = self.deps.store.backlog_items(&sid).await?;
        Ok(items.into_iter().map(view).collect())
    }

    /// `POST /api/sandboxes/{sid}/backlog`: stores an item and announces it.
    ///
    /// # Errors
    /// `NotFound` without read access, `Forbidden` without write access, `Invalid` for an empty
    /// text or one over [`MAX_BACKLOG_CHARS`], `Conflict` when the sandbox holds
    /// [`MAX_BACKLOG_ITEMS`] already.
    pub async fn backlog_add(
        &self,
        ctx: &AuthContext,
        sandbox: &str,
        input: &NewBacklogItem,
    ) -> AppResult<BacklogItem> {
        let sid = self.backlog_sandbox(ctx, sandbox, Action::Work).await?;
        let text = input.text.trim();
        if text.is_empty() {
            return Err(AppError::Invalid("write what is to be done".into()));
        }
        if text.chars().count() > MAX_BACKLOG_CHARS {
            return Err(AppError::Invalid(format!(
                "a backlog item holds at most {MAX_BACKLOG_CHARS} characters"
            )));
        }
        let hex: String = self
            .deps
            .crypto
            .random_bytes()
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        let record = BacklogRecord {
            id: format!("bl_{hex}"),
            sandbox_id: sid.clone(),
            text: text.to_owned(),
            created_by: ctx
                .user
                .github_login
                .clone()
                .unwrap_or_else(|| ctx.user.display_name.clone()),
            created_at: self.now(),
        };
        if !self
            .deps
            .store
            .insert_backlog_item(&record, MAX_BACKLOG_ITEMS)
            .await?
        {
            return Err(AppError::Conflict(format!(
                "this backlog is full ({MAX_BACKLOG_ITEMS} items); remove done ones first"
            )));
        }
        self.backlog_changed(&sid);
        Ok(view(record))
    }

    /// `DELETE /api/sandboxes/{sid}/backlog/{id}`: removes an item and announces it.
    ///
    /// # Errors
    /// `NotFound` without read access or for an item this sandbox does not have, `Forbidden`
    /// without write access.
    pub async fn backlog_remove(
        &self,
        ctx: &AuthContext,
        sandbox: &str,
        id: &str,
    ) -> AppResult<()> {
        let sid = self.backlog_sandbox(ctx, sandbox, Action::Work).await?;
        if !self.deps.store.delete_backlog_item(&sid, id).await? {
            return Err(AppError::NotFound);
        }
        self.backlog_changed(&sid);
        Ok(())
    }
}
