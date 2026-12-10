//! Sessions as read-only documents (SPEC-001 SES-001..006, IMP-004, IMP-007; SPEC-002 §6.8).
//!
//! A sandbox's session library holds two kinds of documents: the Claude Code session of every
//! Yulius task (synchronized lazily from `provider_sessions`, read from the live transcript) and
//! the sessions people upload from their computers with `yulius onboard` (immutable copies under
//! `<data>/sandboxes/<sid>/sessions/<doc>/`, one per (sandbox, harness, session id), attributed
//! to the uploader, replaced when the same person uploads a changed transcript). People list,
//! search and read them on the Sessions page (read access); agents search and read their own
//! sandbox's sessions with `sessions_search`/`session_read`. Everything served is redacted
//! ([`crate::transcripts`]); the index is SQLite FTS5, filled incrementally and bounded.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use yulius_contracts::api::common::UserRef;
use yulius_contracts::api::sessions::{
    SessionDoc, SessionHit, SessionList, SessionTask, SnippetPart, TaskTranscript, TranscriptBlock,
    TranscriptEntry, TranscriptPage,
};
use yulius_contracts::api::tasks::TaskSummary;
use yulius_contracts::import::SessionRef;
use yulius_domain::harness::Harness;
use yulius_domain::ids::{SandboxId, TaskId, UserId};
use yulius_domain::permission::{AccessLevel, Action};

use crate::auth::{AuthContext, rfc3339};
use crate::context::App;
use crate::coordination::ProjectCaller;
use crate::error::{AppError, AppResult};
use crate::imports::{aux_relative, copy_immutable, move_tree};
use crate::lifecycle::NewTask;
use crate::model::{ProviderSessionRecord, SandboxRecord, TaskOrigin, TaskRecord, UserRecord};
use crate::ports::session_docs::{IndexAdvance, SessionDocRecord, SessionKind};
use crate::ports::store::TaskFieldUpdate;
use crate::projects::blocking;
use crate::supervisor::RunStart;
use crate::transcripts::{self, MAX_PAGE_CHARS};
use yulius_domain::time::parse_rfc3339;

/// Most imported sessions one sandbox holds (SPEC-002 §9).
pub const MAX_IMPORTED_SESSIONS: u64 = 10_000;
/// Most bytes of imported transcripts one sandbox holds (SPEC-002 §9).
pub const MAX_IMPORTED_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Transcript bytes indexed per session; the rest is readable but not searchable.
pub const MAX_INDEXED_BYTES: u64 = 64 * 1024 * 1024;
/// Transcript bytes indexed per refresh (a search or a list), across sessions.
pub const INDEX_BYTES_PER_REFRESH: u64 = 32 * 1024 * 1024;
/// Most sessions in one search result.
pub const MAX_SEARCH_RESULTS: usize = 20;
/// Most matching passages shown per session.
pub const MAX_HITS_PER_SESSION: usize = 3;
/// Longest search text.
pub const MAX_QUERY_CHARS: usize = 200;
/// Most search terms used.
pub const MAX_QUERY_TERMS: usize = 12;
/// Most sessions in one list response.
pub const MAX_LIST: usize = 500;
/// Default and largest `session_read` text for agents.
pub const READ_CHARS_DEFAULT: usize = 24_000;
/// Largest `session_read` text for agents.
pub const READ_CHARS_MAX: usize = 100_000;

/// The entries a tail reads beyond twice `limit`, for notes that show no text (a system note,
/// an interruption), which `limit` does not count (SPEC-487 QST-003).
const TAIL_EXTRA: usize = 20;

/// Snippet match markers produced by the store.
const MARK_OPEN: char = '\u{2}';
const MARK_CLOSE: char = '\u{3}';

/// What happened to one uploaded session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreOutcome {
    /// Stored for the first time.
    New,
    /// The uploader's earlier copy was replaced.
    Updated,
    /// Already held with this transcript.
    Unchanged,
    /// Another person's session with this id is kept.
    Taken,
}

/// List filters (`GET /api/sandboxes/{sid}/sessions`).
#[derive(Debug, Clone, Default)]
pub struct SessionFilter {
    /// `task` or `imported`; all when `None`.
    pub kind: Option<SessionKind>,
    /// Author login.
    pub author: Option<String>,
    /// Full-text search.
    pub query: Option<String>,
    /// Most sessions returned (≤ [`MAX_LIST`]).
    pub limit: Option<usize>,
}

/// Builds an FTS5 query from free text: every word becomes a quoted prefix term (a word made of
/// several tokens, `create_import`, a phrase); terms are joined with AND (`any = false`) or OR.
/// `None` when nothing searchable is left.
#[must_use]
pub fn fts_query(text: &str, any: bool) -> Option<String> {
    let mut terms = Vec::new();
    for word in text.split_whitespace() {
        let tokens: Vec<String> = word
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(str::to_lowercase)
            .collect();
        if tokens.is_empty() {
            continue;
        }
        let term = format!("\"{}\"*", tokens.join(" "));
        if !terms.contains(&term) {
            terms.push(term);
        }
        if terms.len() >= MAX_QUERY_TERMS {
            break;
        }
    }
    if terms.is_empty() {
        return None;
    }
    Some(terms.join(if any { " OR " } else { " AND " }))
}

/// Splits a store snippet into marked parts.
#[must_use]
pub fn snippet_parts(snippet: &str) -> Vec<SnippetPart> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut hit = false;
    for ch in snippet.chars() {
        let toggle = match ch {
            MARK_OPEN => Some(true),
            MARK_CLOSE => Some(false),
            _ => None,
        };
        match toggle {
            Some(next) => {
                if !current.is_empty() {
                    parts.push(SnippetPart {
                        text: std::mem::take(&mut current),
                        hit,
                    });
                }
                hit = next;
            }
            None => current.push(if ch.is_control() && ch != '\n' {
                ' '
            } else {
                ch
            }),
        }
    }
    if !current.is_empty() {
        parts.push(SnippetPart { text: current, hit });
    }
    parts
}

fn snippet_text(parts: &[SnippetPart]) -> String {
    parts
        .iter()
        .map(|part| {
            if part.hit {
                format!("«{}»", part.text)
            } else {
                part.text.clone()
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn kind_arg(text: Option<&str>) -> AppResult<Option<SessionKind>> {
    match text.map(str::trim) {
        None | Some("" | "all") => Ok(None),
        Some(other) => SessionKind::parse(other)
            .map(Some)
            .ok_or_else(|| AppError::Invalid("kind must be all, task or imported".into())),
    }
}

/// The most transcripts whose read cursor is kept at once (one per watched session).
pub const MAX_TRANSCRIPT_CURSORS: usize = 256;

/// What a watcher asks of [`App::task_transcript`] (SPEC-179 WAT-001).
#[derive(Debug, Clone, Default)]
pub struct TranscriptRead {
    /// The line to read from; `None` for the tail.
    pub from: Option<u64>,
    /// Most entries.
    pub limit: usize,
    /// The transcript size the reader saw last.
    pub seen: Option<u64>,
    /// The session the reader saw last.
    pub session: Option<String>,
}

/// Parses the `kind` query parameter of the list endpoint.
///
/// # Errors
/// `Invalid` for anything but `all`, `task` and `imported`.
pub fn parse_kind(text: Option<&str>) -> AppResult<Option<SessionKind>> {
    kind_arg(text)
}

fn session_task(task: &TaskRecord) -> SessionTask {
    SessionTask {
        id: task.id.to_string(),
        number: task.number,
        title: task.title.clone(),
        status: task.status.as_str().to_owned(),
    }
}

/// Sort key: when the session was last active.
fn activity(doc: &SessionDocRecord, tasks: &HashMap<TaskId, TaskRecord>) -> i64 {
    let task_time = doc
        .task_id
        .as_ref()
        .and_then(|id| tasks.get(id))
        .map_or(0, |task| task.updated_at.0);
    doc.ended_at
        .map_or(doc.updated_at.0, |t| t.0)
        .max(task_time)
}

impl App {
    /// Directory of a sandbox's imported sessions.
    pub(crate) fn sessions_dir(&self, sandbox: &SandboxId) -> PathBuf {
        self.sandbox_dir(sandbox).join("sessions")
    }

    /// Creates documents for task lineage entries that have none yet.
    async fn sync_task_docs(&self, sandbox: &SandboxId) -> AppResult<()> {
        let store = &self.deps.store;
        let missing = store.task_sessions_without_doc(sandbox).await?;
        if missing.is_empty() {
            return Ok(());
        }
        for entry in missing {
            let Some(task) = store.task(&entry.task_id).await? else {
                continue;
            };
            let path = self.task_transcript_path(&task, &entry);
            let now = self.now();
            let doc = SessionDocRecord {
                id: self.deps.crypto.new_id(),
                sandbox_id: sandbox.clone(),
                kind: SessionKind::Task,
                task_id: Some(task.id.clone()),
                harness: entry.harness,
                session_id: entry.session_id.clone(),
                title: task.title.clone(),
                author_id: Some(task.created_by.clone()),
                git_branch: task.branch.clone(),
                cwd_relative: None,
                base: None,
                transcript_path: path.to_string_lossy().into_owned(),
                sha256: None,
                bytes: 0,
                redactions: 0,
                started_at: Some(entry.first_seen),
                ended_at: Some(entry.last_seen),
                continued_task_id: None,
                indexed_bytes: 0,
                indexed_lines: 0,
                index_full: false,
                created_at: now,
                updated_at: now,
            };
            match store.insert_session_doc(&doc).await {
                Ok(()) | Err(AppError::Conflict(_)) => {}
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    /// Where a task's session transcript lives: the harness's file under the sandbox home for
    /// the task worktree, or the stored copy of an imported lineage entry until the task has
    /// resumed it natively.
    pub(crate) fn task_transcript_path(
        &self,
        task: &TaskRecord,
        entry: &ProviderSessionRecord,
    ) -> PathBuf {
        let native = self.native_transcript(task, entry.harness, &entry.session_id);
        match &entry.transcript_ref {
            Some(stored) if !is_regular_file(&native) => PathBuf::from(stored),
            _ => native,
        }
    }

    pub(crate) fn native_transcript(
        &self,
        task: &TaskRecord,
        harness: Harness,
        session_id: &str,
    ) -> PathBuf {
        let worktree = task.worktree_path.as_ref().map_or_else(
            || {
                self.sandbox_dir(&task.sandbox_id)
                    .join("worktrees")
                    .join(task.id.as_str())
            },
            PathBuf::from,
        );
        self.transcript_path(&task.sandbox_id, &worktree, harness, session_id)
    }

    /// The native transcript of `session_id`, which the harness writes below the sandbox home.
    pub(crate) fn transcript_path(
        &self,
        sandbox: &SandboxId,
        worktree: &Path,
        harness: Harness,
        session_id: &str,
    ) -> PathBuf {
        match harness {
            Harness::ClaudeCode => self.deps.harness.claude_transcript(
                &self.sandbox_home(sandbox),
                worktree,
                session_id,
            ),
            Harness::Codex => self.codex_rollout(sandbox, session_id),
            Harness::Antigravity => self.antigravity_transcript(sandbox, session_id),
        }
    }

    /// A transcript rewritten in place (stepped back over a usage limit, SPEC-034) is indexed
    /// again from its start: the index reads transcripts as append-only.
    pub(crate) async fn reindex_session(&self, sandbox: &SandboxId, session_id: &str) {
        // Rewritten in place: no read goes on from where an earlier one ended.
        if let Ok(mut cursors) = self.transcript_cursors.lock() {
            cursors.clear();
        }
        let store = &self.deps.store;
        let Ok(docs) = store.session_docs(sandbox).await else {
            return;
        };
        for doc in docs.iter().filter(|d| d.session_id == session_id) {
            if let Err(err) = store.reset_session_index(&doc.id).await {
                tracing::warn!(error = %err, "could not reset a session's index");
            }
        }
    }

    /// A direct document read can precede an index refresh. Retry the bounded rollout lookup
    /// only for a task document still pointing at its Codex placeholder.
    async fn document_read_path(&self, doc: &SessionDocRecord) -> AppResult<PathBuf> {
        let saved = PathBuf::from(&doc.transcript_path);
        if let (SessionKind::Task, Harness::Codex) = (doc.kind, doc.harness) {
            let sessions = self.codex_sessions(&doc.sandbox_id);
            if saved == Self::missing_codex_rollout(&sessions, &doc.session_id) {
                let harness = Arc::clone(&self.deps.harness);
                let id = doc.session_id.clone();
                return blocking(move || {
                    Ok(harness
                        .find_codex_rollout(&sessions, &id)
                        .ok()
                        .flatten()
                        .unwrap_or(saved))
                })
                .await;
            }
        }
        Ok(saved)
    }

    /// Persist the native path once a stored copy resumes or a pending Codex rollout appears.
    async fn follow_native_transcripts(&self, docs: &mut [SessionDocRecord]) -> AppResult<()> {
        let stored_root = self.config.data_dir.join("transcripts");
        for doc in docs.iter_mut().filter(|doc| doc.kind == SessionKind::Task) {
            let saved = Path::new(&doc.transcript_path);
            let native = if saved.starts_with(&stored_root) {
                let Some(task_id) = &doc.task_id else {
                    continue;
                };
                let Some(task) = self.deps.store.task(task_id).await? else {
                    continue;
                };
                self.native_transcript(&task, doc.harness, &doc.session_id)
            } else {
                let resolved = self.document_read_path(doc).await?;
                if resolved == saved {
                    continue;
                }
                resolved
            };
            if is_regular_file(&native) {
                let path = native.to_string_lossy().into_owned();
                let store = &self.deps.store;
                if store
                    .set_session_doc_path(&doc.id, &doc.transcript_path, &path)
                    .await?
                {
                    doc.transcript_path = path;
                    doc.indexed_bytes = 0;
                    doc.indexed_lines = 0;
                } else if let Some(current) = store.session_doc(&doc.id).await? {
                    *doc = current;
                }
            }
        }
        Ok(())
    }

    /// Indexes new task sessions and grown transcripts with a shared [`INDEX_BYTES_PER_REFRESH`]
    /// budget. A started batch finishes its prefix replay and current line even if they exhaust it.
    ///
    /// # Errors
    /// Store failures (unreadable transcripts are skipped).
    pub async fn refresh_session_index(&self, sandbox: &SandboxId) -> AppResult<()> {
        self.sync_task_docs(sandbox).await?;
        let store = &self.deps.store;
        let mut docs: Vec<SessionDocRecord> = store
            .session_docs(sandbox)
            .await?
            .into_iter()
            .filter(|doc| !doc.index_full)
            .collect();
        self.follow_native_transcripts(&mut docs).await?;
        let paths: Vec<PathBuf> = docs
            .iter()
            .map(|doc| PathBuf::from(&doc.transcript_path))
            .collect();
        let anchor = self.sandbox_dir(sandbox);
        // The size of what would be read: a transcript that is no regular file has none.
        let sizes: Vec<Option<u64>> = blocking(move || {
            Ok(paths
                .iter()
                .map(|path| {
                    let file = transcripts::open(&anchor, path).ok()?;
                    file.metadata().ok().map(|meta| meta.len())
                })
                .collect())
        })
        .await?;
        let mut budget = INDEX_BYTES_PER_REFRESH;
        for (doc, size) in docs.into_iter().zip(sizes) {
            let Some(size) = size else { continue };
            if size == doc.indexed_bytes {
                continue;
            }
            if size < doc.indexed_bytes {
                store
                    .reset_session_index_at(&doc.id, Some(doc.indexed_bytes))
                    .await?;
                continue;
            }
            if budget == 0 {
                break;
            }
            let allowed = MAX_INDEXED_BYTES
                .saturating_sub(doc.indexed_bytes)
                .min(budget);
            if allowed == 0 {
                // The per-session bound: the rest stays readable, not searchable.
                store
                    .append_session_chunks(
                        &doc.id,
                        &[],
                        IndexAdvance {
                            expected_bytes: doc.indexed_bytes,
                            bytes: doc.indexed_bytes,
                            lines: doc.indexed_lines,
                            full: true,
                            size,
                            at: self.now(),
                        },
                    )
                    .await?;
                continue;
            }
            let path = PathBuf::from(&doc.transcript_path);
            let anchor = self.sandbox_dir(&doc.sandbox_id);
            let (from_byte, from_line) = (doc.indexed_bytes, doc.indexed_lines);
            let batch = match blocking(move || {
                let file = transcripts::open(&anchor, &path).map_err(AppError::internal)?;
                Ok(transcripts::read_for_index(
                    file,
                    from_byte,
                    from_line,
                    allowed,
                    usize::MAX,
                ))
            })
            .await
            {
                Ok(Ok(batch)) => batch,
                Ok(Err(err)) => {
                    // The reader may already have consumed the entire prefix and suffix allowance.
                    budget = budget.saturating_sub(from_byte).saturating_sub(allowed);
                    if err.kind() == std::io::ErrorKind::InvalidData {
                        store
                            .reset_session_index_at(&doc.id, Some(from_byte))
                            .await?;
                    }
                    tracing::debug!(doc = %doc.id, error = %err, "transcript index read failed");
                    continue;
                }
                Err(err) => {
                    tracing::debug!(doc = %doc.id, error = %err, "transcript not indexed");
                    continue;
                }
            };
            let read = batch.end_byte.saturating_sub(from_byte);
            budget = budget
                .saturating_sub(read.max(1))
                .saturating_sub(batch.replayed_bytes);
            if read == 0 && batch.chunks.is_empty() {
                continue;
            }
            let full = !batch.eof && batch.end_byte >= MAX_INDEXED_BYTES;
            store
                .append_session_chunks(
                    &doc.id,
                    &batch.chunks,
                    IndexAdvance {
                        expected_bytes: from_byte,
                        bytes: batch.end_byte,
                        lines: batch.end_line,
                        full,
                        size,
                        at: self.now(),
                    },
                )
                .await?;
        }
        Ok(())
    }

    /// Ranked matches in a sandbox's sessions, grouped per session (best first), excluding the
    /// sessions of `exclude` (the asking task).
    async fn search_docs(
        &self,
        sandbox: &SandboxId,
        query: &str,
        exclude: Option<&TaskId>,
    ) -> AppResult<Vec<(String, Vec<SessionHit>)>> {
        let query: String = query.chars().take(MAX_QUERY_CHARS).collect();
        let store = &self.deps.store;
        let mut hits = Vec::new();
        for any in [false, true] {
            let Some(fts) = fts_query(&query, any) else {
                return Ok(Vec::new());
            };
            hits = store.search_session_chunks(sandbox, &fts, 400).await?;
            if !hits.is_empty() || !fts.contains(" AND ") {
                break;
            }
        }
        let excluded: BTreeSet<String> = match exclude {
            Some(task) => store
                .session_docs(sandbox)
                .await?
                .into_iter()
                .filter(|doc| doc.task_id.as_ref() == Some(task))
                .map(|doc| doc.id)
                .collect(),
            None => BTreeSet::new(),
        };
        let mut grouped: Vec<(String, Vec<SessionHit>)> = Vec::new();
        for hit in hits {
            if excluded.contains(&hit.doc_id) {
                continue;
            }
            let entry = SessionHit {
                line: hit.line,
                role: hit.role,
                snippet: snippet_parts(&hit.snippet),
            };
            match grouped.iter_mut().find(|(id, _)| *id == hit.doc_id) {
                Some((_, list)) => {
                    if list.len() < MAX_HITS_PER_SESSION {
                        list.push(entry);
                    }
                }
                None => grouped.push((hit.doc_id, vec![entry])),
            }
        }
        Ok(grouped)
    }

    async fn sandbox_tasks(&self, sandbox: &SandboxId) -> AppResult<HashMap<TaskId, TaskRecord>> {
        let store = &self.deps.store;
        let mut tasks = store.tasks(sandbox, false).await?;
        tasks.extend(store.tasks(sandbox, true).await?);
        Ok(tasks.into_iter().map(|t| (t.id.clone(), t)).collect())
    }

    async fn doc_view(
        &self,
        doc: &SessionDocRecord,
        tasks: &HashMap<TaskId, TaskRecord>,
        logins: &mut HashMap<UserId, String>,
        viewer: Option<(&UserRecord, AccessLevel)>,
    ) -> SessionDoc {
        let task = doc.task_id.as_ref().and_then(|id| tasks.get(id));
        let author_id = match (doc.kind, task) {
            (SessionKind::Task, Some(task)) => Some(task.created_by.clone()),
            _ => doc.author_id.clone(),
        };
        let author = match author_id {
            Some(id) => {
                if !logins.contains_key(&id) {
                    let login = self.login_of(&id).await;
                    logins.insert(id.clone(), login);
                }
                logins.get(&id).map(|login| UserRef {
                    login: login.clone(),
                })
            }
            None => None,
        };
        let imported = doc.kind == SessionKind::Imported;
        let (can_continue, can_delete) = match viewer {
            Some((user, level)) => (
                imported && level.allows(Action::Work),
                imported
                    && (level.allows(Action::Administer)
                        || (doc.author_id.as_ref() == Some(&user.id)
                            && level.allows(Action::Work))),
            ),
            None => (false, false),
        };
        let ended = match task {
            Some(task) if doc.kind == SessionKind::Task => Some(
                doc.ended_at
                    .map_or(task.updated_at, |t| t.max(task.updated_at)),
            ),
            _ => doc.ended_at,
        };
        SessionDoc {
            id: doc.id.clone(),
            sandbox_id: doc.sandbox_id.to_string(),
            kind: doc.kind.as_str().to_owned(),
            title: task
                .filter(|_| doc.kind == SessionKind::Task)
                .map_or_else(|| doc.title.clone(), |t| t.title.clone()),
            harness: doc.harness.as_str().to_owned(),
            session_id: doc.session_id.clone(),
            author,
            task: task.map(session_task),
            continued_in: doc
                .continued_task_id
                .as_ref()
                .and_then(|id| tasks.get(id))
                .map(session_task),
            git_branch: doc.git_branch.clone(),
            started_at: doc.started_at.map(rfc3339),
            ended_at: ended.map(rfc3339),
            imported_at: imported.then(|| rfc3339(doc.created_at)),
            bytes: doc.bytes,
            redactions: doc.redactions,
            can_continue,
            can_delete,
            hits: Vec::new(),
        }
    }

    /// `GET /api/sandboxes/{sid}/sessions` (read): task and imported sessions, newest first,
    /// filtered by kind and author, or ranked by a full-text query.
    ///
    /// # Errors
    /// `NotFound` without access, `Invalid` filters.
    pub async fn list_sessions(
        &self,
        ctx: &AuthContext,
        sid: &str,
        filter: &SessionFilter,
    ) -> AppResult<SessionList> {
        let id = SandboxId::parse(sid).map_err(|_| AppError::NotFound)?;
        let (_, level) = self.require_for(ctx, &id, Action::View).await?;
        self.refresh_session_index(&id).await?;
        let store = &self.deps.store;
        let docs = store.session_docs(&id).await?;
        let tasks = self.sandbox_tasks(&id).await?;
        let mut logins = HashMap::new();
        let mut views = Vec::with_capacity(docs.len());
        let mut by_id = HashMap::new();
        for doc in &docs {
            let view = self
                .doc_view(doc, &tasks, &mut logins, Some((&ctx.user, level)))
                .await;
            by_id.insert(doc.id.clone(), views.len());
            views.push((activity(doc, &tasks), view));
        }
        let mut authors: Vec<String> = views
            .iter()
            .filter_map(|(_, view)| view.author.as_ref().map(|a| a.login.clone()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        authors.sort_by_key(|login| login.to_lowercase());
        let wanted = |view: &SessionDoc| {
            filter.kind.is_none_or(|kind| view.kind == kind.as_str())
                && filter.author.as_deref().is_none_or(|author| {
                    view.author
                        .as_ref()
                        .is_some_and(|a| a.login.eq_ignore_ascii_case(author))
                })
        };
        let limit = filter.limit.unwrap_or(MAX_LIST).clamp(1, MAX_LIST);
        let query = filter
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty());
        let sessions: Vec<SessionDoc> = match query {
            Some(query) => {
                let mut ranked = Vec::new();
                for (doc_id, hits) in self.search_docs(&id, query, None).await? {
                    if let Some(index) = by_id.get(&doc_id) {
                        let mut view = views[*index].1.clone();
                        if wanted(&view) {
                            view.hits = hits;
                            ranked.push(view);
                        }
                    }
                }
                ranked
            }
            None => {
                views.sort_by_key(|view| std::cmp::Reverse(view.0));
                views
                    .into_iter()
                    .map(|(_, view)| view)
                    .filter(|view| wanted(view))
                    .collect()
            }
        };
        let total = u32::try_from(sessions.len()).unwrap_or(u32::MAX);
        let mut sessions: Vec<SessionDoc> = sessions.into_iter().take(limit).collect();
        for view in &mut sessions {
            self.redact_view_secrets(view).await;
        }
        Ok(SessionList {
            sessions,
            authors,
            total,
            query: query.map(str::to_owned),
        })
    }

    async fn readable_doc(
        &self,
        ctx: &AuthContext,
        id: &str,
        action: Action,
    ) -> AppResult<(SessionDocRecord, AccessLevel)> {
        let doc = self
            .deps
            .store
            .session_doc(id)
            .await?
            .ok_or(AppError::NotFound)?;
        let (_, level) = self.require_for(ctx, &doc.sandbox_id, action).await?;
        Ok((doc, level))
    }

    /// `GET /api/sessions/{id}` (read).
    ///
    /// # Errors
    /// `NotFound` for unknown sessions or without access.
    pub async fn session_detail(&self, ctx: &AuthContext, id: &str) -> AppResult<SessionDoc> {
        let (doc, level) = self.readable_doc(ctx, id, Action::View).await?;
        let tasks = self.sandbox_tasks(&doc.sandbox_id).await?;
        let mut view = self
            .doc_view(&doc, &tasks, &mut HashMap::new(), Some((&ctx.user, level)))
            .await;
        self.redact_view_secrets(&mut view).await;
        Ok(view)
    }

    /// `GET /api/sessions/{id}/transcript?from=&limit=` (read): a bounded, redacted page.
    ///
    /// # Errors
    /// `NotFound` without access or when the transcript is gone.
    pub async fn session_transcript(
        &self,
        ctx: &AuthContext,
        id: &str,
        from: u64,
        limit: usize,
    ) -> AppResult<TranscriptPage> {
        let (doc, level) = self.readable_doc(ctx, id, Action::View).await?;
        let tasks = self.sandbox_tasks(&doc.sandbox_id).await?;
        let session = self
            .doc_view(&doc, &tasks, &mut HashMap::new(), Some((&ctx.user, level)))
            .await;
        let path = self.document_read_path(&doc).await?;
        let anchor = self.sandbox_dir(&doc.sandbox_id);
        let page = blocking(move || {
            let read = transcripts::open(&anchor, &path)
                .and_then(|file| transcripts::read_page(file, from, limit, MAX_PAGE_CHARS));
            match read {
                Ok(page) => Ok(Some(page)),
                Err(err) if transcripts::unreadable(&err) => Ok(None),
                Err(err) => Err(AppError::internal(err)),
            }
        })
        .await?
        .unwrap_or_default();
        let mut entries = page.entries;
        self.redact_page_secrets(&doc.sandbox_id, &mut entries)
            .await;
        let mut session = session;
        self.redact_view_secrets(&mut session).await;
        Ok(TranscriptPage {
            session,
            entries,
            next: page.next,
            skipped_lines: page.skipped,
        })
    }

    /// Where the last read of the transcript at `path` ended, to go on from (SPEC-483 slice 36).
    fn transcript_cursor(&self, path: &Path) -> Option<transcripts::ReadCursor> {
        self.transcript_cursors
            .lock()
            .ok()
            .and_then(|cursors| cursors.get(path).cloned())
    }

    /// Keeps where a read of `path` ended, unless a point farther on in the same file is kept.
    /// The map is bounded: past
    /// [`MAX_TRANSCRIPT_CURSORS`] it starts afresh (a read without a cursor reads from the start).
    fn keep_transcript_cursor(&self, path: PathBuf, cursor: transcripts::ReadCursor, len: u64) {
        if let Ok(mut cursors) = self.transcript_cursors.lock() {
            if cursors.len() >= MAX_TRANSCRIPT_CURSORS && !cursors.contains_key(&path) {
                cursors.clear();
            }
            if cursors
                .get(&path)
                .is_none_or(|kept| cursor.replaces(kept, len))
            {
                cursors.insert(path, cursor);
            }
        }
    }

    /// `GET /api/tasks/{tid}/transcript` (read; SPEC-179 WAT-001): the task's latest session as its
    /// watchers read it: the tail without `from`, else the lines from `from`, redacted as session
    /// pages are. With `seen` and `session` naming the current session at its current size the
    /// file is not read (one `stat`): watchers ask often while nothing changes.
    ///
    /// # Errors
    /// `NotFound` for unknown tasks or without access.
    pub async fn task_transcript(
        &self,
        ctx: &AuthContext,
        id: &str,
        read: TranscriptRead,
    ) -> AppResult<TaskTranscript> {
        let task = self.load_task(ctx, id, Action::View).await?;
        let Some(entry) = self.deps.store.provider_sessions(&task.id).await?.pop() else {
            return Ok(TaskTranscript::default());
        };
        let path = self.task_transcript_path(&task, &entry);
        let session_id = entry.session_id;
        let from = read.from;
        let unchanged = read
            .seen
            .filter(|_| from.is_some() && read.session.as_deref() == Some(session_id.as_str()));
        let limit = read.limit;
        let anchor = self.sandbox_dir(&task.sandbox_id);
        let cursor = from.and_then(|_| self.transcript_cursor(&path));
        let cursor_path = path.clone();
        let found = blocking(move || {
            let file = match transcripts::open(&anchor, &path) {
                Ok(file) => file,
                Err(err) if transcripts::unreadable(&err) => return Ok(None),
                Err(err) => return Err(AppError::internal(err)),
            };
            let bytes = file.metadata().map_err(AppError::internal)?.len();
            if unchanged == Some(bytes) {
                return Ok(Some((bytes, None)));
            }
            let page = match from {
                Some(from) => {
                    transcripts::read_page_at(file, cursor.as_ref(), from, limit, MAX_PAGE_CHARS)
                        .map(|(page, next)| (page, Some(next)))
                }
                None => {
                    transcripts::read_tail(file, limit, MAX_PAGE_CHARS).map(|page| (page, None))
                }
            };
            match page {
                Ok((page, next)) => Ok(Some((bytes, Some((page, next))))),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(err) => Err(AppError::internal(err)),
            }
        })
        .await?;
        let mut view = TaskTranscript {
            session_id: Some(session_id),
            ..TaskTranscript::default()
        };
        let Some((bytes, page)) = found else {
            return Ok(view);
        };
        view.bytes = bytes;
        let Some((page, next)) = page else {
            view.end = from.unwrap_or_default();
            return Ok(view);
        };
        if let Some(next) = next {
            self.keep_transcript_cursor(cursor_path, next, bytes);
        }
        let mut entries = page.entries;
        self.redact_page_secrets(&task.sandbox_id, &mut entries)
            .await;
        if from.is_none() {
            view.doc_id = self.task_doc_id(&task, view.session_id.as_deref()).await;
        }
        view.entries = entries;
        view.next = page.next;
        view.end = page.end;
        view.earlier = page.earlier;
        view.skipped_lines = page.skipped;
        Ok(view)
    }

    /// The document of a task's session, created when it has none yet; `None` when that fails.
    async fn task_doc_id(&self, task: &TaskRecord, session_id: Option<&str>) -> Option<String> {
        if let Err(err) = self.sync_task_docs(&task.sandbox_id).await {
            tracing::warn!(error = %err, "could not list a task's session documents");
            return None;
        }
        let docs = self.deps.store.session_docs(&task.sandbox_id).await.ok()?;
        docs.into_iter()
            .find(|doc| {
                doc.task_id.as_ref() == Some(&task.id)
                    && Some(doc.session_id.as_str()) == session_id
            })
            .map(|doc| doc.id)
    }

    /// The sandbox's agent secrets (exact values and encodings, the vault's matcher) in text
    /// served from its sessions to people (SES-004, VLT): pages, titles and search passages.
    /// Agent reads (`sessions_search`, `session_read`) pass through the same redaction of every
    /// MCP result in `mcp_call`.
    async fn redact_agent_secrets(&self, sandbox: &SandboxId, text: String) -> String {
        if text.is_empty() {
            return text;
        }
        self.redact_for_sandbox(sandbox, &text).await
    }

    /// [`App::redact_agent_secrets`] on a session's title and search passages.
    async fn redact_view_secrets(&self, view: &mut SessionDoc) {
        let Ok(sandbox) = SandboxId::parse(&view.sandbox_id) else {
            return;
        };
        let title = std::mem::take(&mut view.title);
        view.title = self.redact_agent_secrets(&sandbox, title).await;
        for hit in &mut view.hits {
            for part in &mut hit.snippet {
                let text = std::mem::take(&mut part.text);
                part.text = self.redact_agent_secrets(&sandbox, text).await;
            }
        }
    }

    async fn redact_page_secrets(&self, sandbox: &SandboxId, entries: &mut [TranscriptEntry]) {
        for entry in entries {
            for block in &mut entry.blocks {
                for text in block_texts(block) {
                    let original = std::mem::take(text);
                    *text = self.redact_agent_secrets(sandbox, original).await;
                }
            }
        }
    }

    /// `DELETE /api/sessions/{id}`: removes an imported session (its uploader with write access,
    /// or an admin). Task sessions go with their task. Audited.
    ///
    /// # Errors
    /// `Forbidden` for others, `Invalid` for task sessions.
    pub async fn delete_session(&self, ctx: &AuthContext, id: &str) -> AppResult<()> {
        let (doc, level) = self.readable_doc(ctx, id, Action::View).await?;
        if doc.kind != SessionKind::Imported {
            return Err(AppError::Invalid(
                "a task's session is deleted with its task".into(),
            ));
        }
        let own = doc.author_id.as_ref() == Some(&ctx.user.id) && level.allows(Action::Work);
        if !(own || level.allows(Action::Administer)) {
            return Err(AppError::Forbidden(
                "only the person who uploaded a session or an admin can delete it".into(),
            ));
        }
        if !self.deps.store.delete_session_doc(&doc.id).await? {
            return Err(AppError::NotFound);
        }
        let dir = self.sessions_dir(&doc.sandbox_id).join(&doc.id);
        blocking(move || {
            match fs::remove_dir_all(&dir) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(AppError::internal(err)),
            }
            Ok(())
        })
        .await?;
        self.deps
            .store
            .audit(
                self.now(),
                &self.login_of(&ctx.user.id).await,
                "session.deleted",
                Some(&doc.id),
                Some(&format!("{} {}", doc.harness.as_str(), doc.session_id)),
            )
            .await?;
        Ok(())
    }

    /// `POST /api/sessions/{id}/continue` (write): continues an imported session natively in a
    /// new task (IMP-004). The task resumes the stored transcript in a worktree on the session's
    /// imported base; a session already continued returns that task. Refused while the sandbox
    /// is being onboarded (U-08).
    ///
    /// # Errors
    /// `Conflict` while onboarding or when the session id is already another task's session.
    pub async fn continue_session(
        self: &Arc<Self>,
        ctx: &AuthContext,
        id: &str,
    ) -> AppResult<TaskSummary> {
        let (doc, _) = self.readable_doc(ctx, id, Action::Work).await?;
        if doc.kind != SessionKind::Imported {
            return Err(AppError::Invalid(
                "a task's session is continued from its task".into(),
            ));
        }
        let store = &self.deps.store;
        if let Some(task_id) = &doc.continued_task_id
            && let Some(task) = store.task(task_id).await?
        {
            return self.task_summary(&task).await;
        }
        self.ensure_tasks_may_start(&doc.sandbox_id, TaskOrigin::Import)
            .await?;
        self.ensure_agent_account(doc.harness.provider()).await?;
        if store
            .provider_session_exists(&doc.sandbox_id, doc.harness.as_str(), &doc.session_id)
            .await?
        {
            return Err(AppError::Conflict(
                "this session already belongs to a task; open that task instead".into(),
            ));
        }
        let source = PathBuf::from(&doc.transcript_path);
        let staging = self
            .config
            .data_dir
            .join("transcripts")
            .join(".staging")
            .join(self.deps.crypto.new_id());
        let main_dest = staging.join(format!("{}.jsonl", doc.session_id));
        let aux_src = source.with_extension("");
        let aux_dest = staging.join(&doc.session_id);
        let stage_dir = staging.clone();
        let anchor = self.sandbox_dir(&doc.sandbox_id);
        blocking(move || {
            // An imported session's files are in the sandbox directory, the agents' to write:
            // read through handles, as every transcript is (ADR-0315).
            let transcript = transcripts::open(&anchor, &source).map_err(|err| {
                if transcripts::unreadable(&err) {
                    AppError::Invalid("this session's transcript is not on the server".into())
                } else {
                    AppError::internal(err)
                }
            })?;
            let mut bytes = MAX_COPIED_BYTES;
            copy_bounded(transcript, &main_dest, &mut bytes)?;
            copy_dir_below(&anchor, &aux_src, &aux_dest, bytes)
        })
        .await
        .inspect_err(|_| {
            let _ = fs::remove_dir_all(&stage_dir);
        })?;
        let login = self.login_of(&ctx.user.id).await;
        let task = self
            .create_task_internal(NewTask {
                sandbox: doc.sandbox_id.clone(),
                created_by: ctx.user.id.clone(),
                prompt: format!(
                    "{}\n\n(Continued from the {} session {} imported by {}.)",
                    doc.title,
                    doc.harness.as_str(),
                    doc.session_id,
                    match &doc.author_id {
                        Some(author) => self.login_of(author).await,
                        None => login.clone(),
                    }
                ),
                harness: doc.harness,
                title: Some(doc.title.clone()),
                workflow_id: None,
                steps: Vec::new(),
                model: None,
                effort: None,
                origin: TaskOrigin::Import,
                automation_run: None,
                start: false,
                mode: crate::model::TaskMode::Prompt,
                supertask: false,
            })
            .await
            .inspect_err(|_| {
                let _ = fs::remove_dir_all(&staging);
            })?;
        let final_dir = self
            .config
            .data_dir
            .join("transcripts")
            .join(task.id.as_str());
        let (from, to) = (staging.clone(), final_dir.clone());
        blocking(move || move_tree(&from, &to)).await?;
        let now = self.now();
        store
            .upsert_provider_session(&ProviderSessionRecord {
                id: self.deps.crypto.new_id(),
                sandbox_id: doc.sandbox_id.clone(),
                task_id: task.id.clone(),
                harness: doc.harness,
                session_id: doc.session_id.clone(),
                transcript_ref: Some(
                    final_dir
                        .join(format!("{}.jsonl", doc.session_id))
                        .to_string_lossy()
                        .into_owned(),
                ),
                origin: "imported".into(),
                first_seen: doc.started_at.unwrap_or(now),
                last_seen: doc.ended_at.unwrap_or(now),
            })
            .await?;
        store.set_session_continued(&doc.id, &task.id).await?;
        store
            .update_task(
                &task.id,
                &TaskFieldUpdate {
                    archived_at: Some(None),
                    ..TaskFieldUpdate::default()
                },
                now,
            )
            .await?;
        store
            .audit(
                now,
                &login,
                "session.continued",
                Some(&doc.id),
                Some(&format!("task #{}", task.number)),
            )
            .await?;
        if let Err(err) = self
            .start_run(&task.id, RunStart::Resume { prompt: None }, None)
            .await
        {
            tracing::warn!(task = %task.id, error = %err, "continued session did not start");
        }
        let task = store.task(&task.id).await?.ok_or(AppError::NotFound)?;
        self.task_summary(&task).await
    }

    /// The imported base of a task continued from a session document (IMP-004).
    pub(crate) async fn continued_session_base(
        &self,
        sandbox: &SandboxId,
        task: &TaskId,
    ) -> AppResult<Option<String>> {
        Ok(self
            .deps
            .store
            .session_docs(sandbox)
            .await?
            .into_iter()
            .find(|doc| doc.continued_task_id.as_ref() == Some(task))
            .and_then(|doc| doc.base))
    }

    /// Stores one uploaded session of an applied import as a document (SES-001): new, replaced
    /// (same uploader, changed transcript), unchanged, or kept as another person's.
    ///
    /// # Errors
    /// `Capacity` at the sandbox bounds, I/O and store failures.
    pub(crate) async fn store_imported_session(
        &self,
        sandbox: &SandboxRecord,
        session: &SessionRef,
        job_dir: &Path,
        user: &UserRecord,
        base: Option<String>,
    ) -> AppResult<StoreOutcome> {
        let store = &self.deps.store;
        let harness = match session.harness {
            yulius_contracts::import::ImportHarness::Claude => Harness::ClaudeCode,
        };
        let main = session
            .files
            .first()
            .ok_or_else(|| AppError::Invalid("a session without a transcript".into()))?;
        let existing = store
            .imported_session_doc(&sandbox.id, harness, &session.session_id)
            .await?;
        if existing.is_none()
            && store
                .provider_session_exists(&sandbox.id, harness.as_str(), &session.session_id)
                .await?
        {
            // Already a task's session (imported as a task by an earlier version, or continued).
            return Ok(StoreOutcome::Unchanged);
        }
        if let Some(doc) = &existing {
            if doc.sha256.as_deref() == Some(main.sha256.as_str()) {
                return Ok(StoreOutcome::Unchanged);
            }
            if doc.author_id.as_ref() != Some(&user.id) {
                return Ok(StoreOutcome::Taken);
            }
        } else {
            let (count, bytes) = store.imported_session_usage(&sandbox.id).await?;
            if count >= MAX_IMPORTED_SESSIONS
                || bytes.saturating_add(main.size) > MAX_IMPORTED_BYTES
            {
                return Err(AppError::Capacity(format!(
                    "this sandbox already holds {count} imported sessions ({} MiB); delete old ones on the Sessions page",
                    bytes / (1024 * 1024)
                )));
            }
        }
        let doc_id = existing
            .as_ref()
            .map_or_else(|| self.deps.crypto.new_id(), |doc| doc.id.clone());
        let dir = self.sessions_dir(&sandbox.id).join(&doc_id);
        let staging = self
            .sessions_dir(&sandbox.id)
            .join(".staging")
            .join(self.deps.crypto.new_id());
        let copies: Vec<(PathBuf, PathBuf)> = session
            .files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                let dest = if index == 0 {
                    staging.join(format!("{}.jsonl", session.session_id))
                } else {
                    staging
                        .join(&session.session_id)
                        .join(aux_relative(&file.name, session))
                };
                (job_dir.join(&file.name), dest)
            })
            .collect();
        let (stage_dir, target) = (staging.clone(), dir.clone());
        blocking(move || {
            let staged = (|| {
                for (src, dest) in &copies {
                    copy_immutable(src, dest)?;
                }
                if target.exists() {
                    make_writable(&target);
                    fs::remove_dir_all(&target).map_err(AppError::internal)?;
                }
                move_tree(&stage_dir, &target)
            })();
            if staged.is_err() {
                make_writable(&stage_dir);
                let _ = fs::remove_dir_all(&stage_dir);
            }
            staged
        })
        .await?;
        let now = self.now();
        let started = parse_rfc3339(&session.started_at);
        let record = SessionDocRecord {
            id: doc_id,
            sandbox_id: sandbox.id.clone(),
            kind: SessionKind::Imported,
            task_id: None,
            harness,
            session_id: session.session_id.clone(),
            title: if session.title.trim().is_empty() {
                format!("Imported {} session", session.harness)
            } else {
                session.title.trim().to_owned()
            },
            author_id: Some(user.id.clone()),
            git_branch: session.git_branch.clone(),
            cwd_relative: session.cwd_relative.clone(),
            base,
            transcript_path: dir
                .join(format!("{}.jsonl", session.session_id))
                .to_string_lossy()
                .into_owned(),
            sha256: Some(main.sha256.clone()),
            bytes: main.size,
            redactions: session.redactions,
            started_at: started,
            ended_at: parse_rfc3339(&session.ended_at).or(started),
            continued_task_id: None,
            indexed_bytes: 0,
            indexed_lines: 0,
            index_full: false,
            created_at: existing.as_ref().map_or(now, |doc| doc.created_at),
            updated_at: now,
        };
        if existing.is_some() {
            store.replace_session_doc(&record).await?;
            Ok(StoreOutcome::Updated)
        } else {
            match store.insert_session_doc(&record).await {
                Ok(()) => Ok(StoreOutcome::New),
                Err(AppError::Conflict(_)) => Ok(StoreOutcome::Unchanged),
                Err(err) => Err(err),
            }
        }
    }

    /// Fingerprint states for the onboarding plan: `new`, `changed`, `unchanged` or `taken`.
    pub(crate) async fn session_plan_state(
        &self,
        sandbox: &SandboxId,
        user: &UserId,
        harness: Harness,
        session_id: &str,
        sha256: &str,
    ) -> AppResult<&'static str> {
        let store = &self.deps.store;
        Ok(
            match store
                .imported_session_doc(sandbox, harness, session_id)
                .await?
            {
                None if store
                    .provider_session_exists(sandbox, harness.as_str(), session_id)
                    .await? =>
                {
                    "unchanged"
                }
                None => "new",
                Some(doc) if doc.sha256.as_deref() == Some(sha256) => "unchanged",
                Some(doc) if doc.author_id.as_ref() != Some(user) => "taken",
                Some(_) => "changed",
            },
        )
    }

    /// MCP `sessions_search` (SES-005): full-text search over this sandbox's task and imported
    /// sessions, the asking task's own sessions excluded.
    ///
    /// # Errors
    /// `Invalid` without a query.
    pub async fn tool_sessions_search(
        &self,
        caller: &ProjectCaller,
        args: &Value,
    ) -> AppResult<Value> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .ok_or_else(|| AppError::Invalid("missing string argument `query`".into()))?;
        let kind = kind_arg(args.get("kind").and_then(Value::as_str))?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(8, |n| usize::try_from(n).unwrap_or(MAX_SEARCH_RESULTS))
            .clamp(1, MAX_SEARCH_RESULTS);
        let sandbox = &caller.sandbox;
        self.refresh_session_index(sandbox).await?;
        let own = caller.task.as_ref().map(|t| &t.id);
        let found = self.search_docs(sandbox, query, own).await?;
        let tasks = self.sandbox_tasks(sandbox).await?;
        let mut logins = HashMap::new();
        let mut results = Vec::new();
        for (doc_id, hits) in found {
            let Some(doc) = self.deps.store.session_doc(&doc_id).await? else {
                continue;
            };
            if doc.sandbox_id != *sandbox || kind.is_some_and(|k| k != doc.kind) {
                continue;
            }
            // A personal task's transcript stays with tasks holding the same secrets (SPEC-625).
            if let Some(task) = doc.task_id.as_ref().and_then(|id| tasks.get(id))
                && self.withholds_from(caller, task).await?
            {
                continue;
            }
            let view = self.doc_view(&doc, &tasks, &mut logins, None).await;
            results.push(json!({
                "id": view.id,
                "kind": view.kind,
                "title": view.title,
                "task_number": view.task.as_ref().map(|t| t.number),
                "author": view.author.as_ref().map(|a| a.login.clone()),
                "branch": view.git_branch,
                "started_at": view.started_at,
                "ended_at": view.ended_at,
                "matches": hits.iter().map(|hit| json!({
                    "line": hit.line,
                    "role": hit.role,
                    "text": snippet_text(&hit.snippet),
                })).collect::<Vec<_>>(),
            }));
            if results.len() >= limit {
                break;
            }
        }
        Ok(json!({
            "query": query,
            "results": results,
            "hint": if results.is_empty() {
                "Nothing matched. Try fewer or different words (names of files, functions, errors or features)."
            } else {
                "Read around a match with session_read {id, from: <line - 5>}."
            },
        }))
    }

    /// MCP `session_read` (SES-005): a bounded part of one session of this sandbox, by document
    /// id or by task number (that task's latest session).
    ///
    /// # Errors
    /// `NotFound` outside the agent's sandbox, `Invalid` without an id or task number.
    pub async fn tool_session_read(
        &self,
        caller: &ProjectCaller,
        args: &Value,
    ) -> AppResult<Value> {
        let sandbox = &caller.sandbox;
        let store = &self.deps.store;
        let doc = if let Some(id) = args.get("id").and_then(Value::as_str) {
            store
                .session_doc(id)
                .await?
                .filter(|doc| doc.sandbox_id == *sandbox)
                .ok_or(AppError::NotFound)?
        } else if let Some(number) = args.get("task_number").and_then(Value::as_u64) {
            let number = u32::try_from(number).map_err(|_| AppError::NotFound)?;
            let task = store
                .task_by_number(sandbox, number)
                .await?
                .ok_or(AppError::NotFound)?;
            // A personal task's transcript stays with tasks holding the same secrets (SPEC-625).
            self.require_transcript_reader(caller, &task).await?;
            self.sync_task_docs(sandbox).await?;
            store
                .session_docs(sandbox)
                .await?
                .into_iter()
                .filter(|doc| doc.task_id.as_ref() == Some(&task.id))
                .max_by_key(|doc| (doc.started_at, doc.created_at))
                .ok_or_else(|| AppError::Invalid(format!("task #{number} has no session yet")))?
        } else {
            return Err(AppError::Invalid(
                "give the session `id` from sessions_search or a `task_number`".into(),
            ));
        };
        if let Some(task_id) = &doc.task_id
            && let Some(task) = store.task(task_id).await?
        {
            self.require_transcript_reader(caller, &task).await?;
        }
        // The end of the session instead of a place in it (SPEC-487 QST-003).
        let tail = match args.get("tail") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(tail)) => *tail,
            Some(_) => return Err(AppError::Invalid("`tail` must be true or false".into())),
        };
        if tail && args.get("from").is_some_and(|from| !from.is_null()) {
            return Err(AppError::Invalid(
                "give `tail` or `from`, not both: tail reads the session's end".into(),
            ));
        }
        let from = args.get("from").and_then(Value::as_u64).unwrap_or(0);
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(60, |n| usize::try_from(n).unwrap_or(200))
            .clamp(1, 200);
        let max_chars = args
            .get("max_chars")
            .and_then(Value::as_u64)
            .map_or(READ_CHARS_DEFAULT, |n| {
                usize::try_from(n).unwrap_or(READ_CHARS_MAX)
            })
            .clamp(1_000, READ_CHARS_MAX);
        let path = self.document_read_path(&doc).await?;
        let anchor = self.sandbox_dir(&doc.sandbox_id);
        let page = blocking(move || {
            transcripts::open(&anchor, &path)
                .and_then(|file| {
                    if tail {
                        // Bounded below by the text shown, where a tool's result is cut to a
                        // few lines: what the transcript holds says little about it.
                        // More entries than `limit`: notes that show nothing do not count.
                        transcripts::read_tail(
                            file,
                            limit.saturating_mul(2).saturating_add(TAIL_EXTRA),
                            transcripts::MAX_PAGE_CHARS,
                        )
                    } else {
                        transcripts::read_page(file, from, limit, max_chars * 2)
                    }
                })
                .map_err(|err| {
                    if transcripts::unreadable(&err) {
                        AppError::Invalid("this session's transcript is not on the server".into())
                    } else {
                        AppError::internal(err)
                    }
                })
        })
        .await?;
        let tasks = self.sandbox_tasks(sandbox).await?;
        let view = self.doc_view(&doc, &tasks, &mut HashMap::new(), None).await;
        let mut answer = json!({
            "id": view.id,
            "kind": view.kind,
            "title": view.title,
            "task_number": view.task.as_ref().map(|t| t.number),
            "author": view.author.as_ref().map(|a| a.login.clone()),
        });
        let text = if tail {
            // The bound keeps the end: entries are left out at the front until the text they
            // show fits (the last one is shown whatever its size, cut at its own end).
            // Entries that show no text (a system note) do not count as that last one.
            let entries = page.entries.as_slice();
            let mut first = entries.len().saturating_sub(1);
            let (mut shown, mut shown_before, mut counted) = (0, 0, 0);
            for (index, entry) in entries.iter().enumerate().rev() {
                let size = transcripts::render_text(std::slice::from_ref(entry), usize::MAX)
                    .0
                    .len();
                shown += size;
                // `limit` counts the entries that show text.
                let full = counted >= limit;
                if (full && size > 0)
                    || (shown > max_chars && index + 1 < entries.len() && shown_before > 0)
                {
                    break;
                }
                counted += usize::from(size > 0);
                shown_before = shown;
                first = index;
            }
            let entries = &entries[first..];
            let (text, _) = transcripts::render_text(entries, max_chars);
            answer["from"] = json!(entries.first().map_or(page.end, |entry| entry.line));
            answer["earlier"] = json!(page.earlier || first > 0);
            // Where a later read goes on: after the last line read, for what came since.
            answer["next_from"] = json!(page.end);
            answer["tail"] = json!(true);
            text
        } else {
            let (text, cut_at) = transcripts::render_text(&page.entries, max_chars);
            answer["from"] = json!(from);
            answer["next_from"] = json!(cut_at.or(page.next));
            text
        };
        answer["text"] = json!(if text.is_empty() {
            "(nothing to show in this range)".to_owned()
        } else {
            text
        });
        Ok(answer)
    }
}

/// Every text field of a transcript block.
fn block_texts(block: &mut TranscriptBlock) -> Vec<&mut String> {
    match block {
        TranscriptBlock::Text { text, .. }
        | TranscriptBlock::Thinking { text, .. }
        | TranscriptBlock::Meta { text, .. }
        | TranscriptBlock::ToolResult { text, .. } => vec![text],
        TranscriptBlock::ToolCall {
            summary,
            input,
            diff,
            ..
        } => {
            let mut texts = vec![summary, input];
            if let Some(diff) = diff {
                for hunk in &mut diff.hunks {
                    texts.push(&mut hunk.old);
                    texts.push(&mut hunk.new);
                }
            }
            texts
        }
        TranscriptBlock::Image { .. } => Vec::new(),
    }
}

/// Whether `path` is a regular file itself (a link there is not: what it points at is not asked).
fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Folders an imported session's side files nest at most (sub-agent transcripts are two deep).
const MAX_AUX_DEPTH: usize = 8;
/// Entries of an imported session's side files copied at most.
const MAX_AUX_ENTRIES: usize = 10_000;

/// The most of an imported session (its transcript and side files together) that is copied into
/// the server's own folders, which no sandbox quota counts: a larger one (sparse files an agent
/// made) is refused.
const MAX_COPIED_BYTES: u64 = 1 << 30;

/// A read-only copy of `file` at `dest`, taken from `bytes`, what is left of
/// [`MAX_COPIED_BYTES`] for its session: a file larger than that is refused, and leaves no copy.
/// What counts is what was read: the size a file states first only spares the reading of one
/// that is too large already, as an agent's file may grow between the two.
fn copy_bounded(file: fs::File, dest: &Path, bytes: &mut u64) -> AppResult<()> {
    use std::io::Read as _;
    let too_large = || {
        AppError::Invalid(
            "the files of this session are larger than 1 GiB together; they are not copied".into(),
        )
    };
    if file.metadata().map_err(AppError::internal)?.len() > *bytes {
        return Err(too_large());
    }
    // One byte past what is left tells a file that grew past it from one that fits.
    let copied = crate::imports::copy_immutable_from(&mut file.take(*bytes + 1), dest)?;
    if copied > *bytes {
        let _ = fs::remove_file(dest);
        return Err(too_large());
    }
    *bytes -= copied;
    Ok(())
}

/// What is left to copy of an imported session's files: entries and bytes, all folders together.
struct CopyBudget {
    entries: usize,
    bytes: u64,
}

/// Copies the folder `src` (side files of an imported session: sub-agent transcripts) to
/// `dest` as read-only files; nothing when there is none. `src` is below `anchor`, a sandbox
/// directory the agents write, so it is walked through handles (ADR-0315): no link is followed
/// at any name, only regular files are copied and none is waited on, within
/// [`MAX_AUX_DEPTH`], [`MAX_AUX_ENTRIES`] and `bytes`, what the transcript left of
/// [`MAX_COPIED_BYTES`].
pub(crate) fn copy_dir_below(anchor: &Path, src: &Path, dest: &Path, bytes: u64) -> AppResult<()> {
    use nix::errno::Errno;
    let Ok(below) = src.strip_prefix(anchor) else {
        return Err(AppError::Internal(
            "an imported session's files are outside its sandbox".into(),
        ));
    };
    let plain = |part: std::path::Component<'_>| matches!(part, std::path::Component::Normal(_));
    if !below.components().all(plain) {
        return Err(AppError::Internal(
            "an imported session's files are not at a plain path".into(),
        ));
    }
    let parts: Vec<&std::ffi::OsStr> = below.iter().collect();
    let folder = match crate::files::open_dirs_below(anchor, &parts, false) {
        Ok(folder) => folder,
        // None, or something else in its place: the session has no side files to copy.
        Err(Errno::ENOENT | Errno::ELOOP | Errno::ENOTDIR) => return Ok(()),
        Err(err) => return Err(AppError::internal(std::io::Error::from(err))),
    };
    let mut budget = CopyBudget {
        entries: MAX_AUX_ENTRIES,
        bytes,
    };
    copy_folder(&folder, dest, 0, &mut budget)
}

fn copy_folder(
    folder: &std::os::fd::OwnedFd,
    dest: &Path,
    depth: usize,
    budget: &mut CopyBudget,
) -> AppResult<()> {
    use nix::fcntl::OFlag;
    use nix::sys::stat::{Mode, SFlag};
    fs::create_dir_all(dest).map_err(AppError::internal)?;
    // A folder that cannot be listed is left out, as a link is.
    let names = crate::files::names_in(folder, budget.entries).unwrap_or_default();
    for name in names {
        // The bounds are on all the side files together, whatever their folders.
        if budget.entries == 0 {
            break;
        }
        budget.entries -= 1;
        let target = dest.join(&name);
        match crate::files::kind_at(folder, &name).map(|(kind, _)| kind) {
            Ok(SFlag::S_IFDIR) if depth < MAX_AUX_DEPTH => {
                if let Ok(inner) = crate::files::open_dir_at(folder, &name, false) {
                    copy_folder(&inner, &target, depth + 1, budget)?;
                }
            }
            Ok(SFlag::S_IFREG) => {
                let flags =
                    OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
                let Ok(fd) = nix::fcntl::openat(folder, name.as_os_str(), flags, Mode::empty())
                else {
                    continue;
                };
                let file = fs::File::from(fd);
                if file.metadata().is_ok_and(|meta| meta.is_file()) {
                    copy_bounded(file, &target, &mut budget.bytes)?;
                }
            }
            // A link, a FIFO, a deeper folder: not copied.
            _ => {}
        }
    }
    Ok(())
}

/// Read-only copies (0444) must become writable again before their directory is replaced.
fn make_writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            make_writable(&path);
        } else {
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o644));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR-0315: an imported session's side files are in the sandbox directory. They are
    /// copied through handles: a link (to a file or a folder of the host) and a FIFO are left
    /// out, a missing or linked source copies nothing, and the copies are read-only.
    #[test]
    fn side_files_are_copied_without_following_a_link() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let dir = tempfile::tempdir()?;
        let sandbox = dir.path().join("sandbox");
        let src = sandbox.join("sessions/doc/s1");
        std::fs::create_dir_all(src.join("subagents"))?;
        std::fs::write(src.join("subagents/agent-1.jsonl"), "{}\n")?;
        std::fs::write(src.join("notes.txt"), "kept")?;
        let host = dir.path().join("host");
        std::fs::create_dir_all(&host)?;
        std::fs::write(host.join("secret.jsonl"), "a file of the host")?;
        symlink(host.join("secret.jsonl"), src.join("linked.jsonl"))?;
        symlink(&host, src.join("linked-folder"))?;
        assert!(
            std::process::Command::new("mkfifo")
                .arg(src.join("fifo"))
                .status()?
                .success()
        );
        let dest = dir.path().join("dest");
        copy_dir_below(&sandbox, &src, &dest, MAX_COPIED_BYTES)?;
        let mut copied: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(&dest)? {
            copied.push(entry?.file_name().to_string_lossy().into_owned());
        }
        copied.sort();
        assert_eq!(copied, ["notes.txt", "subagents"]);
        let inner = dest.join("subagents/agent-1.jsonl");
        assert_eq!(std::fs::read_to_string(&inner)?, "{}\n");
        assert_eq!(
            std::fs::metadata(&inner)?.permissions().mode() & 0o777,
            0o444
        );

        // No side files, or a link in their place: nothing is copied, nothing fails.
        for (name, linked) in [("none", false), ("swapped", true)] {
            let source = sandbox.join("sessions/doc").join(name);
            if linked {
                symlink(&host, &source)?;
            }
            let dest = dir.path().join(name);
            copy_dir_below(&sandbox, &source, &dest, MAX_COPIED_BYTES)?;
            assert!(!dest.exists(), "{name}");
        }
        assert!(
            copy_dir_below(&sandbox, &host, &dir.path().join("out"), MAX_COPIED_BYTES).is_err()
        );

        // The bound is on all side files together: with more names than it, only that many
        // are taken, across folders.
        let many = sandbox.join("sessions/doc/many");
        std::fs::create_dir_all(many.join("a"))?;
        for n in 0..6 {
            std::fs::write(many.join(format!("a/{n}.jsonl")), "{}")?;
            std::fs::write(many.join(format!("{n}.jsonl")), "{}")?;
        }
        let folder = crate::files::open_dirs_below(
            &sandbox,
            &["sessions", "doc", "many"].map(std::ffi::OsStr::new),
            false,
        )?;
        let out = dir.path().join("bounded");
        let mut budget = CopyBudget {
            entries: 5,
            bytes: MAX_COPIED_BYTES,
        };
        copy_folder(&folder, &out, 0, &mut budget)?;
        let mut files = 0;
        let mut pending = vec![out];
        while let Some(at) = pending.pop() {
            for entry in std::fs::read_dir(at)? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    pending.push(entry.path());
                } else {
                    files += 1;
                }
            }
        }
        assert!(files <= 5, "{files} files copied with a budget of 5");
        assert_eq!(budget.entries, 0);

        // So is the bound on their bytes (review of SPEC-483 slice 4): every file is 2 bytes,
        // and the copy that would pass what is left is refused, not cut.
        let mut budget = CopyBudget {
            entries: 100,
            bytes: 5,
        };
        let refused = copy_folder(&folder, &dir.path().join("small"), 0, &mut budget);
        assert!(
            matches!(&refused, Err(AppError::Invalid(why)) if why.contains("1 GiB together")),
            "{refused:?}"
        );
        assert_eq!(budget.bytes, 1, "two files of 2 bytes were copied");

        // What counts is what was read, not the size the file stated before (review of slice 5):
        // one that says 0 and holds 6 bytes (a pipe here; an agent's file growing between the
        // two) is refused past what is left, takes what it read from the budget otherwise, and
        // leaves no copy when refused.
        let grown = |text: &'static [u8]| -> std::io::Result<fs::File> {
            use std::io::Write as _;
            let (reads, mut writes) = std::io::pipe()?;
            writes.write_all(text)?;
            Ok(fs::File::from(std::os::fd::OwnedFd::from(reads)))
        };
        let dest = dir.path().join("grown.jsonl");
        let mut bytes = 5;
        let refused = copy_bounded(grown(b"123456")?, &dest, &mut bytes);
        assert!(matches!(refused, Err(AppError::Invalid(_))), "{refused:?}");
        assert!(!dest.exists(), "no copy is left");
        let mut bytes = 10;
        copy_bounded(grown(b"123456")?, &dest, &mut bytes)?;
        assert_eq!((bytes, std::fs::read(&dest)?.len()), (4, 6));
        Ok(())
    }

    #[test]
    fn queries_become_quoted_prefix_terms() {
        assert_eq!(
            fts_query("checkout stripe", false).as_deref(),
            Some("\"checkout\"* AND \"stripe\"*")
        );
        assert_eq!(
            fts_query("create_import \"OR\" x*", true).as_deref(),
            Some("\"create import\"* OR \"or\"* OR \"x\"*")
        );
        assert_eq!(fts_query("  ()* -- ", false), None);
        let many = (0..30)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(
            fts_query(&many, false).map(|q| q.matches(" AND ").count()),
            Some(MAX_QUERY_TERMS - 1)
        );
    }

    #[test]
    fn snippets_split_into_marked_parts() {
        let parts = snippet_parts("we \u{2}migrate\u{3} the \u{2}checkout\u{3}…");
        assert_eq!(
            parts,
            vec![
                SnippetPart {
                    text: "we ".into(),
                    hit: false
                },
                SnippetPart {
                    text: "migrate".into(),
                    hit: true
                },
                SnippetPart {
                    text: " the ".into(),
                    hit: false
                },
                SnippetPart {
                    text: "checkout".into(),
                    hit: true
                },
                SnippetPart {
                    text: "…".into(),
                    hit: false
                },
            ]
        );
        assert_eq!(snippet_text(&parts), "we «migrate» the «checkout»…");
    }
}
