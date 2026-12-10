//! English task names (SPEC-709, ADR-0491): every new task but a fork is named in the
//! background by the task namer (a headless Claude Code run), whatever language its request is
//! in. The namer's brief is stored beside the request, which is never rewritten; its title
//! replaces the one derived from the request (and that title's branch, while the task has no
//! worktree), never a title a person or the task's creator gave.
//!
//! Creation never waits for the namer. A launch does, before it creates the task's worktree, at
//! most [`NAMING_WAIT`]: the branch and the spec file are then named after the English title.
//! A launch that stopped waiting marks the naming abandoned under the slot's lock, so a late
//! namer no longer moves the branch (its title and brief still land).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use yulius_domain::harness::Provider;
use yulius_domain::ids::TaskId;
use yulius_domain::intake::{TaskName, check_name};
use yulius_domain::usage::ModelFamily;

use crate::context::App;
use crate::error::{AppError, AppResult};
use crate::model::TaskRecord;
use crate::ports::store::TaskNaming;
use crate::supervisor::branch_for;

/// How long a launch waits for its task's naming before it names the worktree's branch: past
/// the namer's own bound (30 s) and its reaping.
pub const NAMING_WAIT: Duration = Duration::from_secs(45);

/// The namings running in this process, by task.
#[derive(Default)]
pub struct Namings {
    slots: Mutex<HashMap<TaskId, Arc<Slot>>>,
}

struct Slot {
    /// `true` once the naming ended (applied, failed or abandoned).
    done: tokio::sync::watch::Sender<bool>,
    /// Held while the namer writes; a launch that stopped waiting sets it, so the branch stays.
    abandoned: tokio::sync::Mutex<bool>,
}

impl Namings {
    fn slot(&self, task: &TaskId) -> Option<Arc<Slot>> {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(task)
            .cloned()
    }

    fn insert(&self, task: &TaskId) -> Arc<Slot> {
        let slot = Arc::new(Slot {
            done: tokio::sync::watch::channel(false).0,
            abandoned: tokio::sync::Mutex::new(false),
        });
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(task.clone(), Arc::clone(&slot));
        slot
    }

    fn remove(&self, task: &TaskId) {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(task);
    }
}

impl App {
    /// Starts naming a new task in the background (SPEC-709 ENG-002) when a namer is configured:
    /// `derived` says its title was derived from the request, so the English title may replace
    /// it. The slot is registered before this returns, so a launch that follows waits for it.
    pub(crate) fn begin_naming(self: &Arc<Self>, task: &TaskRecord, derived: bool) {
        let Some(services) = self.intake.get() else {
            return;
        };
        let Some(namer) = services.namer.clone() else {
            return;
        };
        let request = yulius_domain::request::Request::parse(&task.prompt).text;
        if request.trim().is_empty() {
            return;
        }
        let slot = services.namings.insert(&task.id);
        let app = Arc::clone(self);
        let (id, number, title) = (task.id.clone(), task.number, task.title.clone());
        tokio::spawn(async move {
            let name = app.ask_name(namer.as_ref(), &request).await;
            {
                let abandoned = slot.abandoned.lock().await;
                if let Some(name) = name {
                    let naming = TaskNaming {
                        derived_title: derived.then(|| title.clone()),
                        branch: (!*abandoned).then(|| branch_for(number, &name.title)),
                        title: name.title,
                        brief: name.brief,
                    };
                    match app
                        .deps
                        .store
                        .apply_task_naming(&id, &naming, app.now())
                        .await
                    {
                        Ok(_) => app.publish_task(&id).await,
                        Err(err) => {
                            tracing::warn!(task = %id, error = %err, "storing the task's English name failed");
                        }
                    }
                }
            }
            if let Some(services) = app.intake.get() {
                services.namings.remove(&id);
            }
            slot.done.send_replace(true);
        });
    }

    /// The namer's checked answer for `request` on a Claude subscription of the pool; `None`
    /// for no subscription, a failed run or an unusable answer (the task keeps its title).
    async fn ask_name(
        &self,
        namer: &dyn crate::ports::intake::TaskNamer,
        request: &str,
    ) -> Option<TaskName> {
        let credential = match self
            .pool_account(Provider::Anthropic, ModelFamily::Any)
            .await
        {
            Ok(account) => self.open_credential(&account),
            Err(err) => Err(err),
        };
        let credential = match credential {
            Ok(credential) => credential,
            Err(err) => {
                tracing::info!(error = %err, "no Claude subscription names the task");
                return None;
            }
        };
        match namer.name(&credential, request).await {
            Ok((title, brief)) => {
                let checked = check_name(&title, &brief);
                if checked.is_none() {
                    tracing::info!("the task namer's answer was not usable");
                }
                checked
            }
            Err(failure) => {
                tracing::info!(%failure, "the task namer gave no name");
                None
            }
        }
    }

    /// The task as it stands once its naming ended, waiting at most `wait` (ENG-003); a wait
    /// that ran out abandons the naming's branch, so the one read here stays the task's.
    ///
    /// # Errors
    /// Store failures; `NotFound` for a task deleted meanwhile.
    pub async fn after_naming(&self, task: &TaskRecord, wait: Duration) -> AppResult<TaskRecord> {
        let Some(slot) = self
            .intake
            .get()
            .and_then(|services| services.namings.slot(&task.id))
        else {
            return Ok(task.clone());
        };
        let mut done = slot.done.subscribe();
        if tokio::time::timeout(wait, done.wait_for(|done| *done))
            .await
            .is_err()
        {
            *slot.abandoned.lock().await = true;
            tracing::info!(task = %task.id, "the launch stopped waiting for the task's name");
        }
        self.deps
            .store
            .task(&task.id)
            .await?
            .ok_or(AppError::NotFound)
    }
}
