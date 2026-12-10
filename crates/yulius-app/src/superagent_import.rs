//! Sandbox Superagent conversations brought over as Superagent chats (SPEC-708 CHT-007).
//!
//! The source is the person's home (`users/<id>/home`), which their own shells and task runs
//! write: below it every folder is opened from its parent without following a link, and the
//! transcript is read through that handle, without following a link and bounded
//! ([`crate::files::read_bounded_at`], ADR-0174), so nothing planted on the way can steer the read
//! out of their home. Nothing is made in the chat's folder before a transcript was read, and a
//! copy that is not stored with its chat is removed again.

use std::ffi::OsStr;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::Arc;

use nix::errno::Errno;
use nix::fcntl::OFlag;
use nix::sys::stat::{Mode, SFlag};
use yulius_domain::permission::{AccessLevel, Action};
use yulius_domain::time::Timestamp;

use crate::context::App;
use crate::error::{AppError, AppResult};
use crate::model::{SandboxRecord, UserRecord};
use crate::superagent_chats::{
    ChatRecord, MAX_BROUGHT_OVER_BYTES, MAX_OPEN_CHATS, MAX_TITLE_CHARS, new_chat_folder,
};

/// The most entries of a conversations folder looked at for the newest one: past them a newer
/// transcript may be missed (Claude Code keeps one per conversation; this is a bound against a
/// folder filled on purpose, not a count a person reaches).
const MAX_LISTED: usize = 10_000;

/// A sandbox Superagent's newest conversation, read to be brought over.
pub(crate) struct Conversation {
    /// Its session id (the transcript's name without `.jsonl`).
    pub(crate) session: String,
    /// Its bytes.
    pub(crate) bytes: zeroize::Zeroizing<Vec<u8>>,
    /// When it was written last.
    pub(crate) modified: Timestamp,
}

/// `parts` below `anchor`, each folder opened from its parent without following a link; `None`
/// when one is missing or is not a folder (a link, a file).
fn folder_below(anchor: &Path, parts: &[&OsStr]) -> AppResult<Option<OwnedFd>> {
    match crate::files::open_dirs_below(anchor, parts, false) {
        Ok(dir) => Ok(Some(dir)),
        Err(Errno::ENOENT | Errno::ELOOP | Errno::ENOTDIR) => Ok(None),
        Err(err) => Err(AppError::internal(err)),
    }
}

/// The newest conversation in `<home>/.claude/projects/<slug>`, the regular file
/// `<session>.jsonl` written last (then the greatest name), among the first [`MAX_LISTED`]
/// entries. `None` when there is none, or when that newest one is larger than
/// [`MAX_BROUGHT_OVER_BYTES`] or no longer a regular file when read: an older one is never
/// brought over in its place, since the chat would resume another conversation than the one
/// its person had last. Blocks.
pub(crate) fn newest_conversation(home: &Path, slug: &str) -> AppResult<Option<Conversation>> {
    let parts = [
        OsStr::new(".claude"),
        OsStr::new("projects"),
        OsStr::new(slug),
    ];
    match folder_below(home, &parts)? {
        Some(dir) => newest_in(&dir),
        None => Ok(None),
    }
}

/// The newest conversation in the conversations folder `dir` (see [`newest_conversation`]),
/// listed and read through its handle. Blocks.
fn newest_in(dir: &OwnedFd) -> AppResult<Option<Conversation>> {
    let mut newest: Option<(i64, String)> = None;
    for name in crate::files::names_in(dir, MAX_LISTED).map_err(AppError::internal)? {
        let Some(session) = name.to_str().and_then(|n| n.strip_suffix(".jsonl")) else {
            continue;
        };
        if session.starts_with("agent-") || !yulius_domain::harness::valid_session_id(session) {
            continue;
        }
        let Ok((kind, stat)) = crate::files::kind_at(dir, &name) else {
            continue;
        };
        if kind != SFlag::S_IFREG {
            continue;
        }
        let modified = stat
            .st_mtime
            .saturating_mul(1_000)
            .saturating_add(stat.st_mtime_nsec / 1_000_000);
        let newer = newest.as_ref().is_none_or(|(at, best)| {
            modified > *at || (modified == *at && session > best.as_str())
        });
        if newer {
            newest = Some((modified, session.to_owned()));
        }
    }
    let Some((modified, session)) = newest else {
        return Ok(None);
    };
    let max = usize::try_from(MAX_BROUGHT_OVER_BYTES).unwrap_or(usize::MAX);
    let file = format!("{session}.jsonl");
    match crate::files::read_bounded_at(dir, OsStr::new(&file), max) {
        Ok(crate::files::Bounded::Bytes(bytes)) => Ok(Some(Conversation {
            session,
            bytes,
            modified: Timestamp(modified),
        })),
        Ok(crate::files::Bounded::NotPlain | crate::files::Bounded::TooLarge) => Ok(None),
        // Gone, or replaced by a link, since it was listed.
        Err(err)
            if err.kind() == std::io::ErrorKind::NotFound
                || err.raw_os_error() == Some(Errno::ELOOP as i32) =>
        {
            Ok(None)
        }
        Err(err) => Err(AppError::internal(err)),
    }
}

/// Writes `conversation` as `<own>/.claude/projects/<slug>/<session>.jsonl`, a new file, every
/// folder below `own` opened (made when missing) without following a link. Blocks.
pub(crate) fn write_conversation(
    own: &Path,
    slug: &str,
    conversation: &Conversation,
) -> AppResult<()> {
    use std::io::Write as _;
    let parts = [
        OsStr::new(".claude"),
        OsStr::new("projects"),
        OsStr::new(slug),
    ];
    let dir = crate::files::open_dirs_below(own, &parts, true).map_err(AppError::internal)?;
    let name = format!("{}.jsonl", conversation.session);
    let flags =
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let fd = nix::fcntl::openat(
        &dir,
        OsStr::new(&name),
        flags,
        Mode::from_bits_truncate(0o600),
    )
    .map_err(AppError::internal)?;
    let mut file = std::fs::File::from(fd);
    file.write_all(&conversation.bytes)
        .map_err(AppError::internal)?;
    Ok(())
}

/// Removes what [`write_conversation`] and the chat's folder left for a chat not stored: the
/// copy, its conversations folder and the chat's folder `folder` (`chats/<id>`), the folders
/// only when empty, each through its parent's handle (ADR-0174). Blocks.
pub(crate) fn remove_unstored(own: &Path, slug: &str, session: &str, folder: &str) {
    use nix::unistd::{UnlinkatFlags, unlinkat};
    let projects = [OsStr::new(".claude"), OsStr::new("projects")];
    if let Ok(Some(dir)) = folder_below(own, &[projects[0], projects[1], OsStr::new(slug)]) {
        let _ = crate::files::remove_at(&dir, OsStr::new(&format!("{session}.jsonl")));
    }
    if let Ok(Some(dir)) = folder_below(own, &projects) {
        let _ = unlinkat(&dir, OsStr::new(slug), UnlinkatFlags::RemoveDir);
    }
    let parts: Vec<&OsStr> = folder.split('/').map(OsStr::new).collect();
    if let Some((name, parents)) = parts.split_last()
        && let Ok(Some(dir)) = folder_below(own, parents)
    {
        let _ = unlinkat(&dir, *name, UnlinkatFlags::RemoveDir);
    }
}

/// The title of the chat a sandbox's Superagent conversation becomes.
fn sandbox_chat_title(slug: &str) -> String {
    let suffix = " Superagent";
    let room = MAX_TITLE_CHARS - suffix.chars().count();
    format!("{}{suffix}", slug.chars().take(room).collect::<String>())
}

impl App {
    /// Brings `user`'s sandbox Superagent conversations over as chats (CHT-007): for each live
    /// sandbox of `visible` they can work in, not brought over before, whose Superagent has a
    /// conversation of theirs, its newest transcript is copied into a new chat "<sandbox>
    /// Superagent", which resumes it; it is listed by when that conversation was written last.
    /// The sandbox's own Superagent is left as it is. Runs detached from the request, so a
    /// dropped listing leaves no copy without its chat.
    ///
    /// # Errors
    /// Store failures; a conversation that cannot be read or copied is skipped and tried again
    /// on a later listing.
    pub(crate) async fn bring_over_sandbox_chats(
        self: &Arc<Self>,
        user: &UserRecord,
        visible: &[(SandboxRecord, AccessLevel)],
    ) -> AppResult<()> {
        let home = self.users_dir().join(user.id.as_str()).join("home");
        let mut pending = Vec::new();
        for (sandbox, level) in visible {
            if sandbox.removed_at.is_some() || !level.allows(Action::Work) {
                continue;
            }
            let source = format!("sandbox:{}", sandbox.id);
            if !self
                .deps
                .store
                .superagent_chat_imported(&user.id, &source)
                .await?
            {
                pending.push((sandbox.clone(), source));
            }
        }
        // At the bound nothing more is read or copied (it could not be stored).
        if pending.is_empty()
            || !home.is_dir()
            || self
                .deps
                .store
                .superagent_chats(&user.id, false)
                .await?
                .len()
                >= MAX_OPEN_CHATS
        {
            return Ok(());
        }
        let app = Arc::clone(self);
        let user = user.clone();
        Self::run_detached(async move {
            for (sandbox, source) in pending {
                if let Err(err) = app.bring_over(&user, &home, &sandbox, &source).await {
                    tracing::warn!(error = %err, user = %user.id, sandbox = %sandbox.id, "a sandbox Superagent conversation could not be brought over");
                }
            }
            Ok(())
        })
        .await
    }

    /// Brings `user`'s Superagent conversation in `sandbox` over (see
    /// [`Self::bring_over_sandbox_chats`]).
    async fn bring_over(
        &self,
        user: &UserRecord,
        home: &Path,
        sandbox: &SandboxRecord,
        source: &str,
    ) -> AppResult<()> {
        let from = self.shell_folder(&sandbox.id, None).await;
        let slug = self.deps.harness.claude_project_slug(&from);
        let read = {
            let home = home.to_path_buf();
            tokio::task::spawn_blocking(move || newest_conversation(&home, &slug))
                .await
                .map_err(AppError::internal)??
        };
        let Some(conversation) = read else {
            return Ok(());
        };
        let now = self.now();
        let id = self.new_shell_id();
        let chat = ChatRecord {
            folder: new_chat_folder(&id),
            id,
            user: user.id.clone(),
            title: sandbox_chat_title(&sandbox.slug),
            pinned: false,
            origin_sandbox: Some(sandbox.id.clone()),
            created_at: now,
            // Listed by when it was used, not above the chats its person used since.
            opened_at: Timestamp(conversation.modified.0.min(now.0).max(0)),
            archived_at: None,
        };
        let made = self.chat_folder(&user.id, &chat)?;
        let resolved = std::fs::canonicalize(self.global_superagent_dir(&user.id))
            .and_then(|own| Ok((own, std::fs::canonicalize(&made)?)));
        let (own, work) = match resolved {
            Ok(both) => both,
            Err(err) => {
                // An empty folder named by a random id, made just now.
                let _ = std::fs::remove_dir(&made);
                return Err(AppError::internal(err));
            }
        };
        let slug = self.deps.harness.claude_project_slug(&work);
        let session = conversation.session.clone();
        let written = {
            let (own, slug) = (own.clone(), slug.clone());
            tokio::task::spawn_blocking(move || write_conversation(&own, &slug, &conversation))
                .await
                .map_err(AppError::internal)
                .and_then(|written| written)
        };
        let stored = match written {
            Ok(()) => {
                self.deps
                    .store
                    .insert_superagent_chat(&chat, MAX_OPEN_CHATS, Some(source))
                    .await
            }
            Err(err) => Err(err),
        };
        // Not stored (another listing brought it over first, the bound, a failure): nothing of
        // it stays.
        if !matches!(stored, Ok(true)) {
            let folder = chat.folder.clone();
            tokio::task::spawn_blocking(move || remove_unstored(&own, &slug, &session, &folder))
                .await
                .map_err(AppError::internal)?;
        }
        stored.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SLUG: &str = "-srv-repo";

    /// A home below `root` with `.claude/projects/<SLUG>/<session>.jsonl` holding `text`.
    fn home_with(root: &Path, session: &str, text: &str) -> std::io::Result<PathBuf> {
        let home = root.join("home");
        let dir = home.join(".claude/projects").join(SLUG);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(format!("{session}.jsonl")), text)?;
        Ok(home)
    }

    fn found(home: &Path) -> AppResult<Option<(String, Vec<u8>)>> {
        Ok(newest_conversation(home, SLUG)?.map(|c| (c.session, c.bytes.to_vec())))
    }

    #[test]
    fn the_newest_regular_transcript_is_read() -> TestResult {
        let root = tempfile::tempdir()?;
        let home = home_with(root.path(), "old", "o\n")?;
        let dir = home.join(".claude/projects").join(SLUG);
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000);
        std::fs::File::options()
            .write(true)
            .open(dir.join("old.jsonl"))?
            .set_modified(old)?;
        std::fs::write(dir.join("new.jsonl"), "n\n")?;
        std::fs::write(dir.join("notes.txt"), "t\n")?;
        assert_eq!(found(&home)?, Some(("new".to_owned(), b"n\n".to_vec())));
        std::fs::remove_file(dir.join("new.jsonl"))?;
        let conversation = newest_conversation(&home, SLUG)?.ok_or("found")?;
        assert_eq!(
            (conversation.session.as_str(), conversation.modified),
            ("old", Timestamp(1_000_000))
        );
        Ok(())
    }

    /// A link at any folder on the way, or at the transcript, leads nowhere (ADR-0174).
    #[test]
    fn a_link_on_the_way_is_not_followed() -> TestResult {
        let root = tempfile::tempdir()?;
        // Someone else's conversations, which a link would reach.
        let other = home_with(&root.path().join("other"), "theirs", "PRIVATE\n")?;
        let home = root.path().join("home");
        std::fs::create_dir_all(&home)?;
        symlink(other.join(".claude"), home.join(".claude"))?;
        assert_eq!(found(&home)?, None, ".claude a link");
        std::fs::remove_file(home.join(".claude"))?;
        std::fs::create_dir_all(home.join(".claude"))?;
        symlink(
            other.join(".claude/projects"),
            home.join(".claude/projects"),
        )?;
        assert_eq!(found(&home)?, None, "projects a link");
        std::fs::remove_file(home.join(".claude/projects"))?;
        std::fs::create_dir_all(home.join(".claude/projects"))?;
        let slug = home.join(".claude/projects").join(SLUG);
        let theirs = other.join(".claude/projects").join(SLUG);
        symlink(&theirs, &slug)?;
        assert_eq!(found(&home)?, None, "the conversations folder a link");
        std::fs::remove_file(&slug)?;
        std::fs::create_dir_all(&slug)?;
        symlink(theirs.join("theirs.jsonl"), slug.join("theirs.jsonl"))?;
        assert_eq!(found(&home)?, None, "the transcript a link");
        Ok(())
    }

    /// The folder swapped for a link after it was opened: what is read is the folder opened,
    /// never the link's target.
    #[test]
    fn a_folder_swapped_after_the_walk_is_read_through_its_handle() -> TestResult {
        let root = tempfile::tempdir()?;
        let other = home_with(&root.path().join("other"), "theirs", "PRIVATE\n")?;
        let home = home_with(root.path(), "mine", "MINE\n")?;
        let parts = [
            OsStr::new(".claude"),
            OsStr::new("projects"),
            OsStr::new(SLUG),
        ];
        let dir = folder_below(&home, &parts)?.ok_or("opened")?;
        let slug = home.join(".claude/projects").join(SLUG);
        std::fs::rename(&slug, root.path().join("moved"))?;
        symlink(other.join(".claude/projects").join(SLUG), &slug)?;
        let read = newest_in(&dir)?.ok_or("read")?;
        assert_eq!(
            (read.session.as_str(), read.bytes.as_slice()),
            ("mine", &b"MINE\n"[..])
        );
        Ok(())
    }

    #[test]
    fn a_transcript_over_the_bound_or_not_regular_is_not_read() -> TestResult {
        let root = tempfile::tempdir()?;
        let home = home_with(root.path(), "big", "")?;
        let file = home.join(".claude/projects").join(SLUG).join("big.jsonl");
        let open = || std::fs::File::options().write(true).open(&file);
        open()?.set_len(MAX_BROUGHT_OVER_BYTES + 1)?;
        assert_eq!(found(&home)?, None, "over the bound");
        open()?.set_len(MAX_BROUGHT_OVER_BYTES)?;
        assert_eq!(
            found(&home)?.map(|(s, b)| (s, b.len())),
            Some(("big".to_owned(), 16 << 20))
        );
        std::fs::remove_file(&file)?;
        std::fs::create_dir(home.join(".claude/projects").join(SLUG).join("dir.jsonl"))?;
        assert_eq!(found(&home)?, None, "a folder named like one");
        Ok(())
    }

    /// A copy not stored with its chat leaves nothing: neither it nor the folders made for it.
    #[test]
    fn a_copy_not_stored_is_removed_with_its_folders() -> TestResult {
        let root = tempfile::tempdir()?;
        let own = root.path().join("own");
        let work = own.join("chats/c1");
        std::fs::create_dir_all(&work)?;
        let conversation = Conversation {
            session: "s1".to_owned(),
            bytes: zeroize::Zeroizing::new(b"x\n".to_vec()),
            modified: Timestamp(0),
        };
        write_conversation(&own, SLUG, &conversation)?;
        let copy = own.join(".claude/projects").join(SLUG).join("s1.jsonl");
        assert_eq!(std::fs::read(&copy)?, b"x\n");
        assert!(
            write_conversation(&own, SLUG, &conversation).is_err(),
            "never over a file already there"
        );
        remove_unstored(&own, SLUG, "s1", "chats/c1");
        assert!(!own.join(".claude/projects").join(SLUG).exists());
        assert!(!work.exists());
        assert!(own.join("chats").is_dir());
        Ok(())
    }
}
