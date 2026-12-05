//! Reading a release from a Git repository: its tree, its content digest and its signature tag.
//!
//! The caller makes each `git` command (`git -C <repository>` with its own environment: the
//! update helper's has no user or system configuration); every command here also ignores
//! replacement refs, is bounded in time and output, and is killed past its deadline.

use std::io::{BufReader, Read as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::check::{self, Expected, Verdict};
use crate::digest::{ContentDigest, ContentHash};
use crate::keys::PublicKey;
use crate::manifest::MAX_MESSAGE_BYTES;

/// Makes a `git` command for the repository (`git -C <dir>` and its environment).
pub type MakeGit<'a> = &'a dyn Fn() -> Command;

/// Most entries in a tree.
const MAX_ENTRIES: usize = 500_000;
/// Most bytes of `git ls-tree` output.
const MAX_LIST_BYTES: u64 = 128 * 1024 * 1024;
/// Most bytes of content hashed.
const MAX_CONTENT_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Most bytes of a small command's output.
const MAX_SMALL_OUTPUT: u64 = 1024 * 1024;

fn git(make: MakeGit<'_>, args: &[&str]) -> Command {
    let mut command = make();
    command
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

/// Starts `command` in its own process group: past the deadline every process of it is killed,
/// so none keeps the output pipe open.
fn spawn(mut command: Command) -> Result<Child, String> {
    command
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot run git: {e}"))
}

/// Kills `child` and every process of its group, then reaps it.
fn kill_group(child: &mut Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Waits for `child`, killing it once `deadline` passes; returns how it ended.
fn watchdog(
    mut child: Child,
    deadline: Instant,
) -> std::thread::JoinHandle<Result<std::process::ExitStatus, String>> {
    std::thread::spawn(move || {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) => {}
                Err(err) => {
                    kill_group(&mut child);
                    return Err(format!("git failed: {err}"));
                }
            }
            if Instant::now() >= deadline {
                kill_group(&mut child);
                return Err("git did not finish in time".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    })
}

/// Runs a command to its end: (exit code, at most `limit` bytes of output).
fn run(command: Command, limit: u64, timeout: Duration) -> Result<(Option<i32>, Vec<u8>), String> {
    let mut child = spawn(command)?;
    let stdout = child.stdout.take();
    let waiter = watchdog(child, Instant::now() + timeout);
    let mut out = Vec::new();
    if let Some(stdout) = stdout {
        // Past the limit the pipe closes, and git ends on its next write.
        let read = stdout.take(limit + 1).read_to_end(&mut out);
        if let Err(err) = read {
            let _ = waiter.join();
            return Err(format!("cannot read git's output: {err}"));
        }
    }
    let status = waiter
        .join()
        .map_err(|_| "git's watchdog failed".to_owned())??;
    if u64::try_from(out.len()).unwrap_or(u64::MAX) > limit {
        return Err("git's output is too large".into());
    }
    Ok((status.code(), out))
}

fn run_ok(make: MakeGit<'_>, args: &[&str], timeout: Duration) -> Result<String, String> {
    let (code, out) = run(git(make, args), MAX_SMALL_OUTPUT, timeout)?;
    if code != Some(0) {
        return Err(format!(
            "git {} failed",
            args.first().copied().unwrap_or("")
        ));
    }
    String::from_utf8(out)
        .map(|s| s.trim().to_owned())
        .map_err(|_| "git's output is not text".into())
}

/// The tree of `commit`.
///
/// # Errors
/// When `commit` is no commit of the repository.
pub fn tree_of(make: MakeGit<'_>, commit: &str, timeout: Duration) -> Result<String, String> {
    if !crate::is_commit(commit) {
        return Err("not a full commit id".into());
    }
    let tree = run_ok(
        make,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{commit}^{{tree}}"),
        ],
        timeout,
    )?;
    if crate::is_commit(&tree) {
        Ok(tree)
    } else {
        Err("git gave no tree".into())
    }
}

/// One entry of `git ls-tree -r -z`.
struct Entry<'a> {
    mode: &'a [u8],
    kind: &'a [u8],
    oid: &'a [u8],
    path: &'a [u8],
}

fn parse_entry(record: &[u8]) -> Option<Entry<'_>> {
    let tab = record.iter().position(|&b| b == b'\t')?;
    let (head, path) = (&record[..tab], &record[tab + 1..]);
    let mut fields = head.split(|&b| b == b' ');
    let (mode, kind, oid) = (fields.next()?, fields.next()?, fields.next()?);
    if fields.next().is_some() || path.is_empty() || oid.len() != 40 {
        return None;
    }
    Some(Entry {
        mode,
        kind,
        oid,
        path,
    })
}

/// The content digest ([`crate::digest`]) of `commit`'s tree, from the repository's objects.
///
/// # Errors
/// When Git fails, the tree is past the bounds, or the time runs out.
pub fn content_digest(
    make: MakeGit<'_>,
    commit: &str,
    timeout: Duration,
) -> Result<String, String> {
    if !crate::is_commit(commit) {
        return Err("not a full commit id".into());
    }
    let deadline = Instant::now() + timeout;
    let (code, listing) = run(
        git(make, &["ls-tree", "-r", "-z", "--full-tree", commit]),
        MAX_LIST_BYTES,
        timeout,
    )?;
    if code != Some(0) {
        return Err("git ls-tree failed".into());
    }
    let mut entries = Vec::new();
    for record in listing.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        if entries.len() >= MAX_ENTRIES {
            return Err("the tree has too many entries".into());
        }
        entries.push(parse_entry(record).ok_or("git ls-tree gave an entry it cannot read")?);
    }
    let blobs: Vec<Vec<u8>> = entries
        .iter()
        .filter(|e| e.kind == b"blob")
        .map(|e| e.oid.to_vec())
        .collect();
    let mut digest = ContentDigest::new();
    let mut hashes = blob_hashes(make, &blobs, deadline)?.into_iter();
    for entry in &entries {
        let hash = match entry.kind {
            b"blob" => hashes.next().ok_or("git cat-file gave too few objects")?,
            b"commit" => crate::digest::content_sha256(entry.oid),
            _ => return Err("the tree has an entry of an unknown type".into()),
        };
        digest.add(entry.mode, entry.kind, entry.path, &hash);
    }
    Ok(digest.finish())
}

/// The SHA-256 of each blob, in order, through one `git cat-file --batch`.
fn blob_hashes(
    make: MakeGit<'_>,
    oids: &[Vec<u8>],
    deadline: Instant,
) -> Result<Vec<[u8; 32]>, String> {
    let mut command = git(make, &["cat-file", "--batch"]);
    command.stdin(Stdio::piped());
    let mut child = spawn(command)?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().ok_or("git cat-file has no output")?;
    let waiter = watchdog(child, deadline);
    let input: Vec<u8> = oids
        .iter()
        .flat_map(|oid| oid.iter().copied().chain(*b"\n"))
        .collect();
    let writer = std::thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            // A failed write shows as missing output below.
            let _ = stdin.write_all(&input);
        }
    });
    // On an error the output closes here, and git ends on its next write.
    let result = read_batch(BufReader::new(stdout), oids);
    let _ = writer.join();
    let status = waiter
        .join()
        .map_err(|_| "git's watchdog failed".to_owned())?;
    let hashes = result?;
    match status {
        Ok(status) if status.success() => Ok(hashes),
        Ok(_) => Err("git cat-file failed".into()),
        Err(err) => Err(err),
    }
}

fn read_batch(mut out: impl std::io::BufRead, oids: &[Vec<u8>]) -> Result<Vec<[u8; 32]>, String> {
    let mut hashes = Vec::with_capacity(oids.len());
    let mut total: u64 = 0;
    let mut header = Vec::new();
    let mut buffer = vec![0u8; 64 * 1024];
    for oid in oids {
        header.clear();
        out.read_until(b'\n', &mut header)
            .map_err(|e| format!("cannot read git cat-file: {e}"))?;
        let line = header
            .strip_suffix(b"\n")
            .ok_or("git cat-file ended early")?;
        let mut fields = line.split(|&b| b == b' ');
        let (got, kind, size) = (fields.next(), fields.next(), fields.next());
        if got != Some(oid.as_slice()) || kind != Some(b"blob".as_slice()) {
            return Err("git cat-file gave another object than asked".into());
        }
        let size: u64 = size
            .and_then(|s| std::str::from_utf8(s).ok())
            .and_then(|s| s.parse().ok())
            .ok_or("git cat-file gave no size")?;
        total = total.saturating_add(size);
        if total > MAX_CONTENT_BYTES {
            return Err("the tree's content is too large".into());
        }
        let mut hash = ContentHash::new();
        let mut left = size;
        while left > 0 {
            let want = usize::try_from(left.min(buffer.len() as u64)).unwrap_or(buffer.len());
            let read = out
                .read(&mut buffer[..want])
                .map_err(|e| format!("cannot read git cat-file: {e}"))?;
            if read == 0 {
                return Err("git cat-file ended early".into());
            }
            hash.update(&buffer[..read]);
            left -= read as u64;
        }
        let mut newline = [0u8; 1];
        out.read_exact(&mut newline)
            .map_err(|_| "git cat-file ended early".to_owned())?;
        if newline != *b"\n" {
            return Err("git cat-file's output is malformed".into());
        }
        hashes.push(hash.finish());
    }
    Ok(hashes)
}

/// What the signature ref holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagRead {
    /// No such ref.
    Missing,
    /// An annotated tag of the commit: its message.
    Message(String),
    /// Something else (a lightweight tag, a tag of another object, unreadable): why.
    Malformed(String),
}

/// Reads the annotated tag at `refname`, which must point at `commit`.
///
/// # Errors
/// When `refname` is not a full ref name (`refs/…`), or Git cannot be asked.
pub fn signature_tag(
    make: MakeGit<'_>,
    refname: &str,
    commit: &str,
    timeout: Duration,
) -> Result<TagRead, String> {
    if !refname.starts_with("refs/") {
        return Err(format!("{refname} is not a full ref name (refs/…)"));
    }
    let (code, _) = run(
        git(make, &["rev-parse", "--verify", "--quiet", refname]),
        MAX_SMALL_OUTPUT,
        timeout,
    )?;
    match code {
        Some(0) => {}
        Some(1) => return Ok(TagRead::Missing),
        _ => return Err("git rev-parse failed".into()),
    }
    let kind = run_ok(make, &["cat-file", "-t", refname], timeout)?;
    if kind != "tag" {
        return Ok(TagRead::Malformed("it is not an annotated tag".into()));
    }
    let (code, raw) = run(
        git(make, &["cat-file", "tag", refname]),
        u64::try_from(MAX_MESSAGE_BYTES).unwrap_or(u64::MAX) + 4096,
        timeout,
    )
    .or_else(|err| {
        if err.contains("too large") {
            Ok((None, Vec::new()))
        } else {
            Err(err)
        }
    })?;
    if code != Some(0) {
        return Ok(TagRead::Malformed(
            "it cannot be read or is too large".into(),
        ));
    }
    let Ok(text) = String::from_utf8(raw) else {
        return Ok(TagRead::Malformed("it is not text".into()));
    };
    let Some((head, message)) = text.split_once("\n\n") else {
        return Ok(TagRead::Malformed("it has no message".into()));
    };
    // A tag object's header starts with its object and that object's type, in this order (Git
    // writes and checks it so); later lines name nothing.
    let mut lines = head.lines();
    let object = lines.next().and_then(|l| l.strip_prefix("object "));
    let kind = lines.next().and_then(|l| l.strip_prefix("type "));
    if kind != Some("commit") || object != Some(commit) {
        return Ok(TagRead::Malformed("it is a tag of another object".into()));
    }
    Ok(TagRead::Message(message.to_owned()))
}

/// Checks `commit` of the repository against its signature tag at `refname` with `trusted`.
#[must_use]
pub fn check_release(
    make: MakeGit<'_>,
    commit: &str,
    refname: &str,
    trusted: &[PublicKey],
    timeout: Duration,
) -> Verdict {
    let deadline = Instant::now() + timeout;
    let left = || deadline.saturating_duration_since(Instant::now());
    let tag = match signature_tag(make, refname, commit, left()) {
        Ok(tag) => tag,
        Err(err) => return check::unchecked(format!("The signature could not be read: {err}.")),
    };
    let tree = match tree_of(make, commit, left()) {
        Ok(tree) => tree,
        Err(err) => {
            return check::unchecked(format!("The commit's tree could not be read: {err}."));
        }
    };
    let content = match content_digest(make, commit, left()) {
        Ok(content) => content,
        Err(err) => {
            return check::unchecked(format!("The commit's content could not be read: {err}."));
        }
    };
    let expected = Expected {
        commit,
        tree: &tree,
        content_sha256: &content,
    };
    match tag {
        TagRead::Missing => check::check(None, &expected, trusted),
        TagRead::Message(message) => check::check(Some(&message), &expected, trusted),
        TagRead::Malformed(why) => check::malformed(&why),
    }
}

/// Signs `commit` of the repository with `key`: the tag message of its release.
///
/// # Errors
/// When the commit cannot be read or a half fails to sign.
pub fn sign_release(
    make: MakeGit<'_>,
    commit: &str,
    key: &crate::keys::SigningKey,
    timeout: Duration,
) -> Result<crate::manifest::SignedRelease, String> {
    let deadline = Instant::now() + timeout;
    let left = || deadline.saturating_duration_since(Instant::now());
    let manifest = crate::manifest::Manifest {
        repository: crate::RELEASE_REPOSITORY.to_owned(),
        commit: commit.to_owned(),
        tree: tree_of(make, commit, left())?,
        content_sha256: content_digest(make, commit, left())?,
        key: key.public().id().to_owned(),
    };
    let signature = key
        .sign(&manifest.signed_bytes())
        .map_err(|e| e.to_string())?;
    Ok(crate::manifest::SignedRelease::new(manifest, signature))
}

#[cfg(test)]
mod tests;
