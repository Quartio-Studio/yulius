//! Claude Code global config (`<CLAUDE_CONFIG_DIR>/.claude.json`) prepared before each launch.
//!
//! Without these keys an isolated config dir starts with interactive first-run screens: the
//! theme picker, and for every new working directory a folder-trust prompt whose default answer
//! is "No, exit" (verified live with Claude Code 2.1.292). An unattended launch or a typed wake
//! notice would then exit the agent. The file is merged, never replaced, because Claude Code
//! keeps its own state there. The same preparation keeps Claude Code's diff side panel from opening
//! by itself (SPEC-024). A linked git worktree is trusted under its main repository too: Claude
//! Code 2.1.292 looks a worktree's trust up there when `.claude/settings.json` pre-approves tools
//! (SPEC-106, verified live). It also defaults the user settings (`settings.json`) to the Concise
//! output style (SPEC-210), and switches off Claude Code's question whether to install a language
//! server's plugin (SPEC-485).
//!
//! The config dir belongs to the agent, which can replace anything in it, or the dir itself, with
//! a link at any moment. The host opens it once from the folder above the agent's home and reads
//! and writes only through that handle, never through a link (ADR-0174, SPEC-253).

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Component, Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, openat, renameat};
use nix::sys::stat::{Mode, fstatat, mkdirat};
use nix::unistd::{UnlinkatFlags, unlinkat};
use serde_json::{Map, Value};

/// File name inside the config dir.
pub const CLAUDE_GLOBAL_CONFIG: &str = ".claude.json";
/// Claude Code's user settings file inside the config dir, the lowest settings layer.
pub const CLAUDE_USER_SETTINGS: &str = "settings.json";
/// The settings key of the output style, and the built-in style Yulius sessions start in.
const OUTPUT_STYLE: (&str, &str) = ("outputStyle", "Concise");
/// Claude Code's preference for its diff side panel; `false` keeps the panel from opening itself.
const DIFF_SIDEBAR_OPEN: &str = "diffSidebarOpen";
/// Claude Code's switch for its "LSP plugin recommendation" dialog; `true` keeps it from asking.
const LSP_RECOMMENDATION_DISABLED: &str = "lspRecommendationDisabled";
/// Store ids of the built-in diff plugin: the current one, then the legacy one Claude Code carries
/// into it when the current store is missing.
const DIFF_PLUGIN_STORE_IDS: [&str; 2] = ["cc-plugin-diff@builtin", "diff@builtin"];
/// The diff plugin's store key for its pane; `true` opens the pane by itself.
const DIFF_PANE_OPEN: &str = "open";
/// Largest existing config read; a larger file is treated as corrupt and left untouched.
const MAX_CONFIG_BYTES: u64 = 8 * 1024 * 1024;
/// How a folder in the config dir is opened: never through a link.
const DIR_FLAGS: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);

/// Merges onboarding completion, trust for `worktree` (and, for a linked git worktree, its main
/// repository) and a closed diff side panel into the Claude global config of `config_dir`, and
/// defaults its user settings to the Concise output style. `bypass_permissions` also records
/// acceptance of the `--dangerously-skip-permissions` warning (contained runs only). Idempotent.
///
/// `config_dir` is `<anchor>/<home>/<config>`: the agent's home and its config dir below the
/// folder above that home (a task's sandbox directory, a person's user folder), which the agent
/// cannot replace. Home and config dir are opened from it without following links and made 0700
/// when missing (SPEC-253 CFG-001). `worktree` lies below `sandbox_dir`, the sandbox directory the
/// agent cannot replace either; it is reached from there without following links (#801).
///
/// # Errors
/// I/O failures; a home or config dir that is a link or not a folder; an existing config that is
/// not a regular file (a link, a FIFO), not a JSON object, or larger than 8 MiB.
pub fn ensure_claude_config(
    config_dir: &Path,
    sandbox_dir: &Path,
    worktree: &Path,
    bypass_permissions: bool,
) -> io::Result<()> {
    let config = open_config_dir(config_dir)?;
    opened();
    let mut root = read_global_config(&config)?;
    // Claude Code keys trust by the real path of its working directory, and the data directory may
    // sit behind a host link (macOS `/var`). Below the sandbox directory every folder is the
    // agent's to replace with a link, so only the sandbox directory is resolved (SPEC-398 VSH-003,
    // #801); the worktree's git files are read lexically (SPEC-253 CFG-005).
    let (worktree, folder) = worktree_key(sandbox_dir, worktree);
    let keys: Vec<String> = std::iter::once(worktree.clone())
        .chain(folder.and_then(|folder| main_repository(&folder, &worktree)))
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let before = root.clone();
    root.insert("hasCompletedOnboarding".into(), Value::Bool(true));
    root.entry("theme")
        .or_insert_with(|| Value::String("dark".into()));
    // Claude Code opens its diff side panel by itself in a wide terminal (from 144 columns, or
    // 110 once it was opened by hand), squeezing the transcript in the task view (SPEC-024).
    // `false` stops the auto-open on every launch; the panel still opens by hand in a session.
    root.insert(DIFF_SIDEBAR_OPEN.into(), Value::Bool(false));
    // When a session writes a file of a language whose server's program is on `PATH`, Claude Code
    // asks in the terminal whether to install that server's plugin, yes by default: one Enter
    // installs it and switches it on for every session of this home (measured on 2.1.323,
    // SPEC-485 LSP-001, ADR-0327). A run's language servers are Yulius's to decide, so nobody is
    // asked.
    root.insert(LSP_RECOMMENDATION_DISABLED.into(), Value::Bool(true));
    if bypass_permissions {
        root.insert("bypassPermissionsModeAccepted".into(), Value::Bool(true));
    }
    let projects = root
        .entry("projects")
        .or_insert_with(|| Value::Object(Map::new()));
    if !projects.is_object() {
        *projects = Value::Object(Map::new());
    }
    if let Value::Object(projects) = projects {
        for key in keys {
            let project = projects
                .entry(key)
                .or_insert_with(|| Value::Object(Map::new()));
            if !project.is_object() {
                *project = Value::Object(Map::new());
            }
            if let Value::Object(project) = project {
                project.insert("hasTrustDialogAccepted".into(), Value::Bool(true));
                project.insert("hasCompletedProjectOnboarding".into(), Value::Bool(true));
            }
        }
    }
    if root != before {
        let contents = serde_json::to_vec_pretty(&Value::Object(root)).map_err(io::Error::other)?;
        replace(&config, CLAUDE_GLOBAL_CONFIG, &contents)?;
    }
    close_diff_pane(&config);
    default_output_style(&config);
    Ok(())
}

/// The global config of the opened config dir as a JSON object (empty when missing or blank).
fn read_global_config(config: &OwnedFd) -> io::Result<Map<String, Value>> {
    let Some(file) = open_regular(config, OsStr::new(CLAUDE_GLOBAL_CONFIG))? else {
        return Ok(Map::new());
    };
    let mut text = String::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(io::Error::other("Claude config is larger than 8 MiB"));
    }
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(io::Error::other("Claude config is not a JSON object")),
    }
}

/// How many trailing characters of an `ANTHROPIC_API_KEY` Claude Code keys its answer by
/// (`e.trim().slice(-20)` in Claude Code 2.1.337).
const API_KEY_ANSWER_CHARS: usize = 20;

/// Records in the global config of `config_dir` (opened as [`ensure_claude_config`] opens it) that
/// the `ANTHROPIC_API_KEY` `key` is approved, as Claude Code does when a person answers Yes to
/// "Detected a custom API key in your environment. Do you want to use this API key?", whose
/// default is No: unanswered, an unattended run would stop there or refuse the key (measured on
/// Claude Code 2.1.337 in a PTY, SPEC-704 ASR-003). The answer is keyed by the key's last 20
/// characters after trimming; it is taken off the rejected list, every other answer is kept.
/// `key` is a vault placeholder, never a secret value.
///
/// # Errors
/// As [`ensure_claude_config`].
pub fn approve_custom_api_key(config_dir: &Path, key: &str) -> io::Result<()> {
    let key = key.trim();
    let answer: String = {
        let chars: Vec<char> = key.chars().collect();
        chars[chars.len().saturating_sub(API_KEY_ANSWER_CHARS)..]
            .iter()
            .collect()
    };
    let config = open_config_dir(config_dir)?;
    let mut root = read_global_config(&config)?;
    let before = root.clone();
    let responses = root
        .entry("customApiKeyResponses")
        .or_insert_with(|| Value::Object(Map::new()));
    if !responses.is_object() {
        *responses = Value::Object(Map::new());
    }
    if let Value::Object(responses) = responses {
        for list in ["approved", "rejected"] {
            let entry = responses
                .entry(list)
                .or_insert_with(|| Value::Array(Vec::new()));
            if !entry.is_array() {
                *entry = Value::Array(Vec::new());
            }
        }
        if let Some(Value::Array(rejected)) = responses.get_mut("rejected") {
            rejected.retain(|given| given.as_str() != Some(answer.as_str()));
        }
        if let Some(Value::Array(approved)) = responses.get_mut("approved")
            && !approved
                .iter()
                .any(|given| given.as_str() == Some(answer.as_str()))
        {
            approved.push(Value::String(answer));
        }
    }
    if root != before {
        let contents = serde_json::to_vec_pretty(&Value::Object(root)).map_err(io::Error::other)?;
        replace(&config, CLAUDE_GLOBAL_CONFIG, &contents)?;
    }
    Ok(())
}

/// Opens `config_dir` (`<anchor>/<home>/<config>`, see [`ensure_claude_config`]): the anchor by
/// path, then home and config dir one at a time with `O_DIRECTORY | O_NOFOLLOW`, each made 0700
/// when missing. A link or a file on the way fails, naming it (SPEC-253 CFG-002).
fn open_config_dir(config_dir: &Path) -> io::Result<OwnedFd> {
    open_config_dir_with(config_dir, true)
}

/// The config dir `config_dir` opened as [`ensure_claude_config`] opens it, without making
/// anything: `None` when the home or the config dir is missing, a link or not a folder
/// (SPEC-485 LSP-002).
pub(crate) fn open_existing_config_dir(config_dir: &Path) -> Option<OwnedFd> {
    open_config_dir_with(config_dir, false).ok()
}

/// [`open_config_dir`], home and config dir made when missing only with `create`.
fn open_config_dir_with(config_dir: &Path, create: bool) -> io::Result<OwnedFd> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the Claude config dir is not a folder in a home",
        )
    };
    let config = config_dir.file_name().ok_or_else(invalid)?;
    let home = config_dir.parent().ok_or_else(invalid)?;
    let anchor = home
        .parent()
        .filter(|anchor| !anchor.as_os_str().is_empty())
        .ok_or_else(invalid)?;
    let home = home.file_name().ok_or_else(invalid)?;
    let mut dir = nix::fcntl::open(
        anchor,
        DIR_FLAGS.difference(OFlag::O_NOFOLLOW),
        Mode::empty(),
    )?;
    for name in [home, config] {
        dir = open_dir_at(&dir, name, create).map_err(|err| match err {
            Errno::ELOOP | Errno::ENOTDIR => io::Error::other(format!(
                "{} on the way to the Claude config dir is a link or not a folder: Yulius follows \
                 no links",
                name.to_string_lossy()
            )),
            other => other.into(),
        })?;
    }
    Ok(dir)
}

/// Opens the folder `name` in `dir` without following a link, making it 0700 first when it is
/// missing and `create`.
pub(crate) fn open_dir_at(dir: &OwnedFd, name: &OsStr, create: bool) -> Result<OwnedFd, Errno> {
    match openat(dir, name, DIR_FLAGS, Mode::empty()) {
        Err(Errno::ENOENT) if create => {
            match mkdirat(dir, name, Mode::S_IRWXU) {
                Ok(()) | Err(Errno::EEXIST) => {}
                Err(err) => return Err(err),
            }
            openat(dir, name, DIR_FLAGS, Mode::empty())
        }
        other => other,
    }
}

/// A test hook run once the config dir is open, before anything in it is read (ADR-0174).
#[cfg(test)]
type OpenedHook = Box<dyn FnOnce()>;

#[cfg(test)]
thread_local! {
    static OPENED: std::cell::RefCell<Option<OpenedHook>> = const { std::cell::RefCell::new(None) };
}

/// Test-only pause point: the config dir is open; nothing in it is read or written yet.
fn opened() {
    #[cfg(test)]
    if let Some(hook) = OPENED.with(|hook| hook.borrow_mut().take()) {
        hook();
    }
}

/// Replaces `name` in the folder `dir` whole, mode 0600: a new file created through the handle
/// under a random name (`O_EXCL | O_NOFOLLOW`, so nothing planted there is opened), synced and
/// renamed over `name` within the same handle, then the folder synced. A link at `name` is
/// replaced, never followed. The new file is removed when anything fails.
fn replace(dir: &OwnedFd, name: &str, contents: &[u8]) -> io::Result<()> {
    replace_with_mode(dir, name, contents, None)
}

/// [`replace`], the new file given the permission bits `mode` with `fchmod` before the rename
/// when one is given (the transcript step-back keeps the old file's, SPEC-266 STB-003).
pub(crate) fn replace_with_mode(
    dir: &OwnedFd,
    name: &str,
    contents: &[u8],
    mode: Option<Mode>,
) -> io::Result<()> {
    let temporary = format!("{name}.tmp-{}", uuid::Uuid::new_v4().simple());
    let fd = openat(
        dir,
        temporary.as_str(),
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::S_IRUSR | Mode::S_IWUSR,
    )?;
    let mut file = std::fs::File::from(fd);
    let result = mode
        .map_or(Ok(()), |mode| Ok(nix::sys::stat::fchmod(&file, mode)?))
        .and_then(|()| file.write_all(contents))
        .and_then(|()| file.sync_all())
        .and_then(|()| Ok(renameat(dir, temporary.as_str(), dir, name)?))
        .and_then(|()| Ok(nix::unistd::fsync(dir)?));
    if result.is_err() {
        let _ = unlinkat(dir, temporary.as_str(), UnlinkatFlags::NoRemoveDir);
    }
    result
}

/// Adds `"outputStyle": "Concise"` to the user settings when they name no style (SPEC-210,
/// ADR-0166). The user layer is the lowest one, so `/output-style` (local settings) and a style a
/// repository commits still win; forced through `--settings`, `/output-style` would report a switch
/// that never happens (measured on 2.1.292). A chosen style, `default` included, is kept, and a
/// file that is not a JSON object is left to Claude Code: the style never blocks a launch.
fn default_output_style(config: &OwnedFd) {
    let Some(text) = read_regular(config, CLAUDE_USER_SETTINGS) else {
        return;
    };
    let mut map = if text.trim().is_empty() {
        Map::new()
    } else {
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => map,
            _ => return,
        }
    };
    let (key, style) = OUTPUT_STYLE;
    if map.contains_key(key) {
        return;
    }
    map.insert(key.into(), Value::String(style.into()));
    if let Ok(mut contents) = serde_json::to_vec_pretty(&Value::Object(map)) {
        contents.push(b'\n');
        // Best effort, like the read: a failed write leaves the session in its current style.
        let _ = replace(config, CLAUDE_USER_SETTINGS, &contents);
    }
}

/// The main repository of the linked git worktree `worktree` (open as `folder`), read as Git lays
/// it out (no `git` process): `<worktree>/.git` is a file `gitdir: <admin dir>`, and the admin dir
/// is `<common>/worktrees/<name>`, `<common>` being the common git directory. That directory's parent
/// when it is a `.git`, else the directory itself (a bare repository). `None` for a main checkout,
/// a plain directory or a `.git` file that does not read like that.
///
/// The `gitdir:` path is the agent's, so it is resolved lexically and nothing below it is opened
/// (not even `commondir`): following it would tell the agent which host paths exist and where host
/// links lead (#634, SPEC-253 CFG-005). Git writes the real path of the admin dir, or one relative
/// to the worktree, and `commondir` is always `../..` there, so the result is the same for every
/// layout Git makes. A trust entry this yields for a path that is not a repository only lands in
/// the agent's own config, which it can edit anyway (SPEC-106).
fn main_repository(folder: &OwnedFd, worktree: &Path) -> Option<PathBuf> {
    // A regular file only (`read_small`): a link would make the host read a file outside the
    // worktree, a FIFO block the launch.
    let dot_git = read_small(folder, ".git").ok().flatten()?;
    let admin = dot_git.lines().next()?.strip_prefix("gitdir:")?.trim();
    let admin = lexical(&worktree.join(admin))?;
    let worktrees = admin.parent()?;
    if admin.file_name().is_none() || worktrees.file_name()? != "worktrees" {
        return None;
    }
    let common = worktrees.parent()?;
    if common.file_name().is_some_and(|name| name == ".git") {
        common.parent().map(Path::to_path_buf)
    } else {
        Some(common.to_path_buf())
    }
}

/// The trust key of `worktree` and the folder it names, reached from `sandbox_dir` (which the agent
/// cannot replace) one name at a time with `O_NOFOLLOW`: `sandbox_dir`'s real path joined with the
/// rest of `worktree` below it as named. A link the agent put on the way is never resolved: the key
/// names it, and no folder is opened, so its git files are not read (SPEC-398 VSH-003, #801). A
/// worktree outside `sandbox_dir`, or one naming `..`, is keyed as given and not opened.
fn worktree_key(sandbox_dir: &Path, worktree: &Path) -> (PathBuf, Option<OwnedFd>) {
    let as_given = || (worktree.to_path_buf(), None);
    let Ok(real) = sandbox_dir.canonicalize() else {
        return as_given();
    };
    let Ok(rest) = worktree
        .strip_prefix(sandbox_dir)
        .or_else(|_| worktree.strip_prefix(&real))
    else {
        return as_given();
    };
    let mut names = Vec::new();
    for component in rest.components() {
        match component {
            Component::Normal(name) => names.push(name),
            Component::CurDir => {}
            _ => return as_given(),
        }
    }
    let key = names.iter().fold(real.clone(), |key, name| key.join(name));
    let folder = nix::fcntl::open(
        &real,
        DIR_FLAGS.difference(OFlag::O_NOFOLLOW),
        Mode::empty(),
    )
    .ok()
    .and_then(|dir| {
        names
            .iter()
            .try_fold(dir, |dir, name| open_dir_at(&dir, name, false).ok())
    });
    (key, folder)
}

/// The absolute `path` with `.` and `..` removed, without touching the filesystem; `None` for a
/// relative path or one that climbs above `/`.
fn lexical(path: &Path) -> Option<PathBuf> {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir => resolved.push(component),
            Component::Normal(name) => resolved.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
            }
            Component::Prefix(_) => return None,
        }
    }
    resolved.is_absolute().then_some(resolved)
}

/// Stores `"open": false` in every existing store of Claude Code's built-in diff plugin
/// (SPEC-024). Since 2.1.292 that plugin draws the panel and keeps its own `"open"`, which `/diff`
/// sets to `true`; `diffSidebarOpen` only seeds a store that does not exist yet. A missing store
/// is left missing, and an unreadable one, or a `plugins` or `store` that is not a folder (a link),
/// is left to Claude Code: the panel is cosmetic and never blocks a launch (SPEC-253 CFG-004).
fn close_diff_pane(config: &OwnedFd) {
    let Ok(store) = open_dir_at(config, OsStr::new("plugins"), false)
        .and_then(|plugins| open_dir_at(&plugins, OsStr::new("store"), false))
    else {
        return;
    };
    for id in DIFF_PLUGIN_STORE_IDS {
        let name = plugin_store_file(id);
        let Some(Value::Object(mut map)) = read_small(&store, name.as_str())
            .ok()
            .flatten()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        else {
            continue;
        };
        if map.get(DIFF_PANE_OPEN) == Some(&Value::Bool(false)) {
            continue;
        }
        map.insert(DIFF_PANE_OPEN.into(), Value::Bool(false));
        if let Ok(mut contents) = serde_json::to_vec_pretty(&Value::Object(map)) {
            contents.push(b'\n');
            // Best effort, like the read: a failed write leaves the pane as Claude Code had it.
            let _ = replace(&store, &name, &contents);
        }
    }
}

/// File name Claude Code gives a plugin store: the id itself when it is a plain lowercase name,
/// else the id with other characters replaced by `_` and the first 12 hex digits of its SHA-256.
fn plugin_store_file(id: &str) -> String {
    use sha2::{Digest, Sha256};
    let plain = !id.is_empty()
        && id.len() <= 64
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
    if plain {
        return format!("{id}.json");
    }
    let name: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let digest = Sha256::digest(id.as_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("{name}-{hex}.json")
}

/// The text of the regular file `name` in `dir`, empty when there is none; `None` for anything
/// else (a link, a FIFO, a directory, a file that is not UTF-8 or larger than
/// [`MAX_CONFIG_BYTES`]).
fn read_regular(dir: &OwnedFd, name: &str) -> Option<String> {
    match read_small(dir, name) {
        Ok(Some(text)) => Some(text),
        // Absent at the open, yet there now (a link planted just after it), or oversized: left
        // alone. A dangling link at the open already fails with ELOOP under `O_NOFOLLOW`.
        Ok(None) => matches!(
            fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW),
            Err(Errno::ENOENT)
        )
        .then(String::new),
        Err(_) => None,
    }
}

/// The regular file `name` in `dir` when it fits in [`MAX_CONFIG_BYTES`]; `None` when it is
/// missing or larger. Anything but a regular file is an error ([`open_regular`]).
fn read_small<P: ?Sized + nix::NixPath + AsRef<OsStr>>(
    dir: impl AsFd,
    name: &P,
) -> io::Result<Option<String>> {
    let Some(file) = open_regular(dir, name)? else {
        return Ok(None);
    };
    let mut text = String::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text)?;
    Ok((text.len() as u64 <= MAX_CONFIG_BYTES).then_some(text))
}

/// Opens the regular file `name` in `dir` for reading; `None` when it is missing. The agent owns
/// its config dir and worktree, which the host reads before a launch (#634): the file is opened
/// without following a link (ELOOP) and without blocking, so a link cannot make the host copy
/// another file into the sandbox or trust another directory, and a FIFO cannot hold the launch.
pub(crate) fn open_regular<P: ?Sized + nix::NixPath + AsRef<OsStr>>(
    dir: impl AsFd,
    name: &P,
) -> io::Result<Option<std::fs::File>> {
    let shown = || Path::new(name.as_ref()).display().to_string();
    let fd = match openat(
        dir,
        name,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::ENOENT) => return Ok(None),
        Err(Errno::ELOOP) => return Err(io::Error::other(format!("{} is a link", shown()))),
        Err(err) => return Err(err.into()),
    };
    let file = std::fs::File::from(fd);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(format!(
            "{} is not a regular file",
            shown()
        )));
    }
    Ok(Some(file))
}

#[cfg(test)]
mod tests {
    use super::{
        CLAUDE_GLOBAL_CONFIG, CLAUDE_USER_SETTINGS, approve_custom_api_key, ensure_claude_config,
    };
    use serde_json::{Value, json};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// SPEC-704 ASR-003: Claude Code 2.1.337 asks once whether to use an `ANTHROPIC_API_KEY`
    /// ("No (recommended)") and keys the answer by the key's last 20 characters. The placeholder
    /// of an Asari run is approved, taken off the rejected list, and every other answer kept.
    #[test]
    fn a_custom_api_key_is_approved_by_its_last_20_characters() -> TestResult {
        let dir = tempfile::tempdir()?;
        let config = dir.path().join("home").join(".claude");
        std::fs::create_dir_all(&config)?;
        std::fs::write(
            config.join(CLAUDE_GLOBAL_CONFIG),
            r#"{"userID":"abc","customApiKeyResponses":{"approved":["aaaaaaaaaaaaaaaaaaaa"],"rejected":["secret-ASARI_API_KEY","bbbbbbbbbbbbbbbbbbbb"]}}"#,
        )?;
        for _ in 0..2 {
            approve_custom_api_key(&config, " yulius-secret-ASARI_API_KEY\n")?;
        }
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(config.join(CLAUDE_GLOBAL_CONFIG))?)?;
        assert_eq!(value["userID"], "abc");
        assert_eq!(
            value["customApiKeyResponses"],
            json!({
                "approved": ["aaaaaaaaaaaaaaaaaaaa", "secret-ASARI_API_KEY"],
                "rejected": ["bbbbbbbbbbbbbbbbbbbb"],
            })
        );
        // A fresh config gets the answer too, and a short key is kept whole.
        let fresh = dir.path().join("other").join(".claude");
        std::fs::create_dir_all(&fresh)?;
        approve_custom_api_key(&fresh, "short-key")?;
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(fresh.join(CLAUDE_GLOBAL_CONFIG))?)?;
        assert_eq!(
            value["customApiKeyResponses"],
            json!({"approved": ["short-key"], "rejected": []})
        );
        // Answers of a shape Claude Code does not write are replaced, so the key is still approved.
        for broken in [
            r#"{"customApiKeyResponses":"x"}"#,
            r#"{"customApiKeyResponses":{"approved":"x","rejected":7}}"#,
        ] {
            std::fs::write(fresh.join(CLAUDE_GLOBAL_CONFIG), broken)?;
            approve_custom_api_key(&fresh, "yulius-secret-ASARI_API_KEY")?;
            let value: Value =
                serde_json::from_str(&std::fs::read_to_string(fresh.join(CLAUDE_GLOBAL_CONFIG))?)?;
            assert_eq!(
                value["customApiKeyResponses"],
                json!({"approved": ["secret-ASARI_API_KEY"], "rejected": []}),
                "{broken}"
            );
        }
        Ok(())
    }

    #[test]
    fn merges_trust_and_onboarding_and_keeps_existing_state() -> TestResult {
        let dir = tempfile::tempdir()?;
        let config = dir.path().join(".claude");
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree)?;
        std::fs::create_dir_all(&config)?;
        std::fs::write(
            config.join(CLAUDE_GLOBAL_CONFIG),
            r#"{"userID":"abc","theme":"light","projects":{"/other":{"hasTrustDialogAccepted":true}}}"#,
        )?;
        ensure_claude_config(&config, dir.path(), &worktree, false)?;
        let text = std::fs::read_to_string(config.join(CLAUDE_GLOBAL_CONFIG))?;
        let value: Value = serde_json::from_str(&text)?;
        let key = worktree.canonicalize()?.to_string_lossy().into_owned();
        assert_eq!(value["userID"], "abc");
        assert_eq!(value["theme"], "light", "user choices are kept");
        assert_eq!(value["hasCompletedOnboarding"], true);
        assert_eq!(value["projects"]["/other"]["hasTrustDialogAccepted"], true);
        assert_eq!(
            value["projects"][key.as_str()]["hasTrustDialogAccepted"],
            true
        );
        assert!(value.get("bypassPermissionsModeAccepted").is_none());
        ensure_claude_config(&config, dir.path(), &worktree, true)?;
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(config.join(CLAUDE_GLOBAL_CONFIG))?)?;
        assert_eq!(value["bypassPermissionsModeAccepted"], true);
        Ok(())
    }

    fn trusted(
        config: &std::path::Path,
        path: &std::path::Path,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(config.join(CLAUDE_GLOBAL_CONFIG))?)?;
        let key = path.canonicalize()?.to_string_lossy().into_owned();
        Ok(value["projects"][key.as_str()]["hasTrustDialogAccepted"] == json!(true))
    }

    /// A linked worktree laid out as `git worktree add` does: `<worktree>/.git` names its admin
    /// directory inside the main repository's `.git`, whose `commondir` leads back to it.
    fn linked_worktree(
        root: &std::path::Path,
        common: &std::path::Path,
        gitdir_line: impl Fn(&std::path::Path) -> String,
    ) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
        let admin = common.join("worktrees").join("w1");
        std::fs::create_dir_all(&admin)?;
        std::fs::write(admin.join("commondir"), "../..\n")?;
        let worktree = root.join("worktrees").join("w1");
        std::fs::create_dir_all(&worktree)?;
        std::fs::write(worktree.join(".git"), gitdir_line(&admin))?;
        Ok(worktree)
    }

    /// SPEC-106 OTR-001 (#425): Claude Code 2.1.292 looks up the trust of a linked worktree under
    /// its main repository when `.claude/settings.json` pre-approves tools, so both are trusted.
    #[test]
    fn a_linked_worktree_trusts_its_main_repository_too() -> TestResult {
        let dir = tempfile::tempdir()?;
        let config = dir.path().join(".claude");
        let repo = dir.path().join("repo");
        let common = repo.join(".git");
        let worktree = linked_worktree(dir.path(), &common, |admin| {
            format!("gitdir: {}\n", admin.display())
        })?;
        ensure_claude_config(&config, dir.path(), &worktree, false)?;
        assert!(trusted(&config, &worktree)?, "the worktree");
        assert!(trusted(&config, &repo)?, "its main repository");
        // A relative `gitdir:` (`git worktree add --relative-paths`) leads to the same repository.
        let config = dir.path().join(".claude-relative");
        std::fs::write(
            worktree.join(".git"),
            "gitdir: ../../repo/.git/worktrees/w1\n",
        )?;
        ensure_claude_config(&config, dir.path(), &worktree, false)?;
        assert!(trusted(&config, &repo)?, "its main repository");
        Ok(())
    }

    /// The same with the layout the real `git worktree add` writes (Yulius's task worktrees).
    #[test]
    fn a_worktree_made_by_git_trusts_its_main_repository() -> TestResult {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().join("repo");
        let worktree = dir.path().join("worktrees").join("task");
        let git = |args: &[&str]| -> TestResult {
            // Inherited Git variables (a hook's `GIT_DIR`) would point elsewhere.
            let status = std::process::Command::new("git")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env_remove("GIT_COMMON_DIR")
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "init.defaultBranch=main",
                ])
                .args(args)
                .status()?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("git {args:?}: {status}").into())
            }
        };
        let repo_text = repo.to_string_lossy().into_owned();
        git(&["init", "-q", &repo_text])?;
        git(&[
            "-C",
            &repo_text,
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ])?;
        git(&[
            "-C",
            &repo_text,
            "worktree",
            "add",
            "-q",
            "-b",
            "task",
            &worktree.to_string_lossy(),
        ])?;
        let config = dir.path().join(".claude");
        ensure_claude_config(&config, dir.path(), &worktree, false)?;
        assert!(trusted(&config, &worktree)?);
        assert!(trusted(&config, &repo)?);
        Ok(())
    }

    #[test]
    fn a_worktree_of_a_bare_repository_trusts_the_repository_itself() -> TestResult {
        let dir = tempfile::tempdir()?;
        let config = dir.path().join(".claude");
        let bare = dir.path().join("origin.git");
        let worktree = linked_worktree(dir.path(), &bare, |admin| {
            format!("gitdir: {}\n", admin.display())
        })?;
        ensure_claude_config(&config, dir.path(), &worktree, false)?;
        assert!(trusted(&config, &worktree)?);
        assert!(trusted(&config, &bare)?);
        Ok(())
    }

    #[test]
    fn an_unreadable_git_file_trusts_the_worktree_alone() -> TestResult {
        let dir = tempfile::tempdir()?;
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree)?;
        for (n, contents) in ["not a gitdir line\n", "gitdir: /nowhere/at/all\n", ""]
            .into_iter()
            .enumerate()
        {
            let config = dir.path().join(format!(".claude-{n}"));
            std::fs::write(worktree.join(".git"), contents)?;
            ensure_claude_config(&config, dir.path(), &worktree, false)?;
            let value: Value =
                serde_json::from_str(&std::fs::read_to_string(config.join(CLAUDE_GLOBAL_CONFIG))?)?;
            let projects = value["projects"].as_object().ok_or("projects")?;
            assert_eq!(projects.len(), 1, "{contents:?}: {projects:?}");
            assert!(trusted(&config, &worktree)?);
        }
        Ok(())
    }

    #[test]
    fn every_launch_starts_with_the_diff_side_panel_closed() -> TestResult {
        let dir = tempfile::tempdir()?;
        let config = dir.path().join(".claude");
        let read = |config: &std::path::Path| -> Result<Value, Box<dyn std::error::Error>> {
            Ok(serde_json::from_str(&std::fs::read_to_string(
                config.join(CLAUDE_GLOBAL_CONFIG),
            )?)?)
        };
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert_eq!(read(&config)?["diffSidebarOpen"], json!(false));
        // Opening the panel by hand in a session writes `true`; the next launch closes it again.
        std::fs::write(
            config.join(CLAUDE_GLOBAL_CONFIG),
            r#"{"userID":"abc","diffSidebarOpen":true}"#,
        )?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        let value = read(&config)?;
        assert_eq!(value["diffSidebarOpen"], json!(false));
        assert_eq!(value["userID"], "abc");
        Ok(())
    }

    /// SPEC-485 LSP-001: Claude Code asks in the terminal whether to install a language server's
    /// plugin when a session writes a file of a language whose server is on `PATH`; one Enter
    /// installs it for every session of the home. Every launch switches the question off.
    #[test]
    fn no_launch_is_asked_to_install_a_language_server_plugin() -> TestResult {
        let dir = tempfile::tempdir()?;
        let config = dir.path().join(".claude");
        let read = |config: &std::path::Path| -> Result<Value, Box<dyn std::error::Error>> {
            Ok(serde_json::from_str(&std::fs::read_to_string(
                config.join(CLAUDE_GLOBAL_CONFIG),
            )?)?)
        };
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert_eq!(read(&config)?["lspRecommendationDisabled"], json!(true));
        // A session that switched the question on again, with Claude Code's other state of it.
        std::fs::write(
            config.join(CLAUDE_GLOBAL_CONFIG),
            r#"{"lspRecommendationDisabled":false,"lspRecommendationIgnoredCount":1,"lspRecommendationNeverPlugins":["a@b"]}"#,
        )?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        let value = read(&config)?;
        assert_eq!(value["lspRecommendationDisabled"], json!(true));
        assert_eq!(value["lspRecommendationIgnoredCount"], json!(1));
        assert_eq!(value["lspRecommendationNeverPlugins"], json!(["a@b"]));
        Ok(())
    }

    #[test]
    fn a_diff_pane_opened_by_hand_is_closed_at_the_next_launch() -> TestResult {
        let dir = tempfile::tempdir()?;
        let config = dir.path().join(".claude");
        let store = config.join("plugins").join("store");
        // Missing stores stay missing: Claude Code seeds them from `diffSidebarOpen`.
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert!(!store.exists());
        // `/diff` in a session stores `"open": true` for the diff plugin (and its legacy id).
        std::fs::create_dir_all(&store)?;
        let current = store.join("cc-plugin-diff_builtin-3903e77c01b1.json");
        let legacy = store.join("diff_builtin-c6405f503984.json");
        std::fs::write(&current, r#"{"open":true,"baseMode":"branch"}"#)?;
        std::fs::write(&legacy, r#"{"open":true}"#)?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&current)?)?;
        assert_eq!(value["open"], json!(false));
        assert_eq!(value["baseMode"], "branch", "other plugin state is kept");
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&legacy)?)?;
        assert_eq!(value["open"], json!(false));
        // A store Yulius cannot read is Claude Code's to report; the launch goes on.
        std::fs::write(&current, "not json")?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert_eq!(std::fs::read_to_string(&current)?, "not json");
        Ok(())
    }

    /// SPEC-210 CON-001..003: every launch defaults the sandbox's user settings to the Concise
    /// output style; a style already chosen, the file's other keys and a file Yulius cannot read
    /// as a JSON object are kept.
    #[test]
    fn sessions_default_to_the_concise_output_style() -> TestResult {
        let dir = tempfile::tempdir()?;
        let config = dir.path().join(".claude");
        let settings = config.join(CLAUDE_USER_SETTINGS);
        let read = |path: &std::path::Path| -> Result<Value, Box<dyn std::error::Error>> {
            Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
        };
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert_eq!(read(&settings)?, json!({ "outputStyle": "Concise" }));
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&settings)?.permissions().mode() & 0o777,
                0o600
            );
        }
        // An existing file gains the key and keeps the rest.
        std::fs::write(
            &settings,
            r#"{"verbose":true,"enabledPlugins":{"a@b":false}}"#,
        )?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert_eq!(
            read(&settings)?,
            json!({ "verbose": true, "enabledPlugins": { "a@b": false }, "outputStyle": "Concise" })
        );
        // A style a person chose, `default` included, is theirs: the file is not rewritten.
        for chosen in [
            r#"{"outputStyle":"Explanatory"}"#,
            r#"{"outputStyle":"default","verbose":true}"#,
        ] {
            std::fs::write(&settings, chosen)?;
            ensure_claude_config(&config, dir.path(), dir.path(), false)?;
            assert_eq!(std::fs::read_to_string(&settings)?, chosen);
        }
        // A file that is not a JSON object is Claude Code's to report; the launch goes on.
        for corrupt in ["not json", "[1,2]", "{\"outputStyle\":"] {
            std::fs::write(&settings, corrupt)?;
            ensure_claude_config(&config, dir.path(), dir.path(), false)?;
            assert_eq!(std::fs::read_to_string(&settings)?, corrupt);
        }
        let huge = format!("{{\"x\":\"{}\"}}", "a".repeat(8 * 1024 * 1024));
        std::fs::write(&settings, &huge)?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert!(
            std::fs::read_to_string(&settings)? == huge,
            "an oversized file is untouched"
        );
        // An empty file reads as no settings, as `.claude.json` does.
        std::fs::write(&settings, "\n")?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert_eq!(read(&settings)?, json!({ "outputStyle": "Concise" }));
        Ok(())
    }

    /// SPEC-210 CON-003: only a regular file (or none) is read or replaced. The agent owns its
    /// config dir: a link would make the host copy another file into it, and a FIFO would block
    /// the launch.
    #[test]
    fn the_output_style_default_touches_only_a_regular_settings_file() -> TestResult {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let config = dir.path().join(".claude");
        std::fs::create_dir_all(&config)?;
        let settings = config.join(CLAUDE_USER_SETTINGS);
        let outside = dir.path().join("outside.json");
        std::fs::write(&outside, r#"{"private":"host"}"#)?;
        symlink(&outside, &settings)?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert!(settings.symlink_metadata()?.file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&outside)?, r#"{"private":"host"}"#);
        // A dangling link stays a link: it is neither replaced nor created through.
        std::fs::remove_file(&settings)?;
        symlink(dir.path().join("missing.json"), &settings)?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert!(settings.symlink_metadata()?.file_type().is_symlink());
        assert!(!dir.path().join("missing.json").exists());
        std::fs::remove_file(&settings)?;
        // A FIFO returns at once instead of waiting for a writer.
        nix::unistd::mkfifo(&settings, nix::sys::stat::Mode::S_IRWXU)?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert!(!settings.metadata()?.is_file());
        std::fs::remove_file(&settings)?;
        // A directory and a file that is not UTF-8 are left as they are.
        std::fs::create_dir(&settings)?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert!(settings.is_dir());
        std::fs::remove_dir(&settings)?;
        std::fs::write(&settings, b"{\"a\":\"\xff\"}")?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert_eq!(std::fs::read(&settings)?, b"{\"a\":\"\xff\"}");
        Ok(())
    }

    /// #634: every host-side read of the agent-owned config dir and worktree opens a regular file
    /// only, never through a link and never blocking on a FIFO. A link would make the host copy
    /// another file into the sandbox (or trust another directory); a FIFO would hold the launch.
    #[test]
    fn host_reads_never_follow_a_link_or_wait_on_a_fifo() -> TestResult {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let outside = dir.path().join("host.json");
        std::fs::write(&outside, r#"{"userID":"host","open":true}"#)?;
        // `.claude.json` as a link or a FIFO is refused, its target untouched.
        let config = dir.path().join(".claude");
        std::fs::create_dir_all(&config)?;
        let global = config.join(CLAUDE_GLOBAL_CONFIG);
        symlink(&outside, &global)?;
        let refused = ensure_claude_config(&config, dir.path(), dir.path(), false)
            .err()
            .ok_or("a linked .claude.json is refused")?;
        assert!(
            refused.to_string().ends_with(".claude.json is a link"),
            "{refused}"
        );
        assert!(global.symlink_metadata()?.file_type().is_symlink());
        std::fs::remove_file(&global)?;
        nix::unistd::mkfifo(&global, nix::sys::stat::Mode::S_IRWXU)?;
        assert!(ensure_claude_config(&config, dir.path(), dir.path(), false).is_err());
        std::fs::remove_file(&global)?;
        // A diff-plugin store that is a link is left alone, and so is its target.
        let store = config.join("plugins").join("store");
        std::fs::create_dir_all(&store)?;
        let current = store.join("cc-plugin-diff_builtin-3903e77c01b1.json");
        symlink(&outside, &current)?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert!(current.symlink_metadata()?.file_type().is_symlink());
        assert_eq!(
            std::fs::read_to_string(&outside)?,
            r#"{"userID":"host","open":true}"#
        );
        // A worktree `.git` that links to a gitdir file elsewhere trusts the worktree alone.
        let main = dir.path().join("main");
        let admin = main.join(".git").join("worktrees").join("wt");
        std::fs::create_dir_all(&admin)?;
        std::fs::write(admin.join("commondir"), "../..\n")?;
        let gitfile = dir.path().join("gitfile");
        std::fs::write(&gitfile, format!("gitdir: {}\n", admin.display()))?;
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree)?;
        symlink(&gitfile, worktree.join(".git"))?;
        let config = dir.path().join(".claude-wt");
        ensure_claude_config(&config, dir.path(), &worktree, false)?;
        assert!(trusted(&config, &worktree)?);
        assert!(!trusted(&config, &main)?);
        // `commondir` is never opened (SPEC-253 CFG-005): a FIFO there holds nothing, and the main
        // repository comes from the `gitdir:` path.
        std::fs::remove_file(worktree.join(".git"))?;
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", admin.display()),
        )?;
        std::fs::remove_file(admin.join("commondir"))?;
        nix::unistd::mkfifo(&admin.join("commondir"), nix::sys::stat::Mode::S_IRWXU)?;
        let config = dir.path().join(".claude-common");
        ensure_claude_config(&config, dir.path(), &worktree, false)?;
        assert!(trusted(&config, &worktree)?);
        assert!(trusted(&config, &main)?);
        // A `.git` FIFO returns at once and trusts the worktree alone.
        std::fs::remove_file(worktree.join(".git"))?;
        nix::unistd::mkfifo(&worktree.join(".git"), nix::sys::stat::Mode::S_IRWXU)?;
        let config = dir.path().join(".claude-fifo");
        ensure_claude_config(&config, dir.path(), &worktree, false)?;
        assert!(trusted(&config, &worktree)?);
        assert!(!trusted(&config, &main)?);
        Ok(())
    }

    /// SPEC-253 CFG-001, CFG-002 (#634): the agent can replace its home or its config dir with a
    /// link to a folder the service user writes; the launch is refused and nothing lands there.
    #[test]
    fn a_linked_config_dir_is_refused_and_its_target_untouched() -> TestResult {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside)?;
        let home = dir.path().join("home");
        std::fs::create_dir(&home)?;
        symlink(&outside, home.join(".claude"))?;
        let refused = ensure_claude_config(&home.join(".claude"), dir.path(), dir.path(), false)
            .err()
            .ok_or("a linked config dir is refused")?;
        assert!(
            refused
                .to_string()
                .starts_with(".claude on the way to the Claude config dir is a link"),
            "{refused}"
        );
        assert_eq!(std::fs::read_dir(&outside)?.count(), 0, "nothing written");
        // The home itself linked: refused too, and no `.claude` made in the target.
        let linked_home = dir.path().join("linked-home");
        symlink(&outside, &linked_home)?;
        let refused =
            ensure_claude_config(&linked_home.join(".claude"), dir.path(), dir.path(), false)
                .err()
                .ok_or("a linked home is refused")?;
        assert!(
            refused.to_string().starts_with("linked-home on the way"),
            "{refused}"
        );
        assert_eq!(std::fs::read_dir(&outside)?.count(), 0, "nothing written");
        Ok(())
    }

    /// SPEC-253 CFG-003, ADR-0174: the config dir swapped for a link once it is open does not
    /// steer the reads and writes; they stay in the folder that was opened.
    #[test]
    fn writes_go_to_the_folder_that_was_opened() -> TestResult {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside)?;
        let config = dir.path().join("home").join(".claude");
        std::fs::create_dir_all(&config)?;
        let moved = dir.path().join("home").join("moved");
        let (from, to, target) = (config.clone(), moved.clone(), outside.clone());
        super::OPENED.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                std::fs::rename(&from, &to).ok();
                symlink(&target, &from).ok();
            }));
        });
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert!(config.symlink_metadata()?.file_type().is_symlink());
        assert_eq!(std::fs::read_dir(&outside)?.count(), 0, "nothing written");
        assert!(moved.join(CLAUDE_GLOBAL_CONFIG).is_file());
        assert!(moved.join(CLAUDE_USER_SETTINGS).is_file());
        Ok(())
    }

    /// SPEC-253 CFG-004: `plugins` or `store` linked elsewhere leaves the diff pane as it is; the
    /// store the link leads to is not rewritten.
    #[test]
    fn a_linked_plugin_folder_is_left_alone() -> TestResult {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let outside = dir.path().join("outside");
        let outside_store = outside.join("store");
        std::fs::create_dir_all(&outside_store)?;
        let store_file = outside_store.join("cc-plugin-diff_builtin-3903e77c01b1.json");
        std::fs::write(&store_file, r#"{"open":true}"#)?;
        let config = dir.path().join("home").join(".claude");
        std::fs::create_dir_all(&config)?;
        symlink(&outside, config.join("plugins"))?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert_eq!(std::fs::read_to_string(&store_file)?, r#"{"open":true}"#);
        std::fs::remove_file(config.join("plugins"))?;
        std::fs::create_dir(config.join("plugins"))?;
        symlink(&outside_store, config.join("plugins").join("store"))?;
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        assert_eq!(std::fs::read_to_string(&store_file)?, r#"{"open":true}"#);
        Ok(())
    }

    /// SPEC-398 VSH-003 (#801): the agent can swap its worktree, or the `worktrees` folder above
    /// it, for a link to a host folder at any moment. The trust key names the link, never where it
    /// leads, and no git file is read through it, so the agent's config never says what a host
    /// path holds. A host link above the sandbox directory (macOS `/var`) is still resolved.
    #[test]
    fn a_link_below_the_sandbox_directory_is_never_resolved() -> TestResult {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let host = tempfile::tempdir()?;
        let host = host.path().canonicalize()?;
        // A host folder laid out as a linked worktree of a host repository.
        let host_repo = host.join("repo");
        let target = linked_worktree(&host, &host_repo.join(".git"), |admin| {
            format!("gitdir: {}\n", admin.display())
        })?;
        let sandbox = dir.path().join("sandbox");
        std::fs::create_dir_all(sandbox.join("home"))?;
        let real = sandbox.canonicalize()?;
        let worktree = sandbox.join("worktrees").join("w1");
        let keys = |config: &std::path::Path| -> Result<Vec<String>, Box<dyn std::error::Error>> {
            let value: Value =
                serde_json::from_str(&std::fs::read_to_string(config.join(CLAUDE_GLOBAL_CONFIG))?)?;
            let mut keys: Vec<String> = value["projects"]
                .as_object()
                .ok_or("projects")?
                .keys()
                .cloned()
                .collect();
            keys.sort();
            Ok(keys)
        };
        let key = |path: &std::path::Path| path.to_string_lossy().into_owned();

        // The worktree itself is a link.
        std::fs::create_dir_all(sandbox.join("worktrees"))?;
        symlink(&target, &worktree)?;
        let config = sandbox.join("home").join(".claude-worktree");
        ensure_claude_config(&config, &sandbox, &worktree, false)?;
        assert_eq!(keys(&config)?, [key(&real.join("worktrees/w1"))]);
        // The folder above it is.
        std::fs::remove_file(&worktree)?;
        std::fs::remove_dir(sandbox.join("worktrees"))?;
        symlink(host.join("worktrees"), sandbox.join("worktrees"))?;
        let config = sandbox.join("home").join(".claude-worktrees");
        ensure_claude_config(&config, &sandbox, &worktree, false)?;
        assert_eq!(keys(&config)?, [key(&real.join("worktrees/w1"))]);
        // A worktree outside the sandbox directory is keyed as given and not read.
        let outside = dir.path().join("outside");
        symlink(&target, &outside)?;
        let config = sandbox.join("home").join(".claude-outside");
        ensure_claude_config(&config, &sandbox, &outside, false)?;
        assert_eq!(keys(&config)?, [key(&outside)]);

        // Without links below it, the sandbox directory reached through a host link gives the
        // real paths, the main repository's included.
        std::fs::remove_file(sandbox.join("worktrees"))?;
        let repo = real.join("repo");
        let worktree = linked_worktree(&real, &repo.join(".git"), |admin| {
            format!("gitdir: {}\n", admin.display())
        })?;
        let alias = dir.path().join("alias");
        symlink(&sandbox, &alias)?;
        let config = alias.join("home").join(".claude-real");
        ensure_claude_config(&config, &alias, &alias.join("worktrees/w1"), false)?;
        let mut expected = vec![key(&worktree), key(&repo)];
        expected.sort();
        assert_eq!(keys(&sandbox.join("home").join(".claude-real"))?, expected);
        Ok(())
    }

    /// SPEC-253 CFG-005 (#634): the main repository comes from the `gitdir:` path alone, as Git
    /// lays a linked worktree out (`<common>/worktrees/<name>`). The host opens nothing below that
    /// path, so the trust keys never tell the agent what exists there or where a link leads.
    #[test]
    fn the_main_repository_comes_from_the_gitdir_path_alone() -> TestResult {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let admin = root.join("repo").join(".git").join("worktrees").join("w1");
        std::fs::create_dir_all(&admin)?;
        std::fs::write(admin.join("commondir"), "../..\n")?;
        symlink(root.join("repo").join(".git"), root.join("link"))?;
        let worktree = root.join("wt");
        std::fs::create_dir(&worktree)?;
        let key = |path: &std::path::Path| path.to_string_lossy().into_owned();
        let cases = [
            // Missing: the same answer as if it existed.
            (
                root.join("missing/.git/worktrees/w1"),
                Some(root.join("missing")),
            ),
            // Through a link: kept as written, never resolved to `repo`.
            (root.join("link/worktrees/w1"), Some(root.join("link"))),
            // Not a worktree's admin dir (a submodule's).
            (root.join("repo/.git/modules/m"), None),
            (root.join("repo/.git/worktrees"), None),
        ];
        for (n, (gitdir, main)) in cases.into_iter().enumerate() {
            std::fs::write(
                worktree.join(".git"),
                format!("gitdir: {}\n", gitdir.display()),
            )?;
            let config = root.join(format!(".claude-{n}"));
            ensure_claude_config(&config, dir.path(), &worktree, false)?;
            let value: Value =
                serde_json::from_str(&std::fs::read_to_string(config.join(CLAUDE_GLOBAL_CONFIG))?)?;
            let mut keys: Vec<String> = value["projects"]
                .as_object()
                .ok_or("projects")?
                .keys()
                .cloned()
                .collect();
            keys.sort();
            let mut expected: Vec<String> = std::iter::once(key(&worktree))
                .chain(main.as_deref().map(key))
                .collect();
            expected.sort();
            assert_eq!(keys, expected, "{}", gitdir.display());
        }
        Ok(())
    }

    #[test]
    fn creates_a_missing_config_and_refuses_corrupt_ones() -> TestResult {
        let dir = tempfile::tempdir()?;
        let config = dir.path().join("cfg");
        ensure_claude_config(&config, dir.path(), dir.path(), false)?;
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(config.join(CLAUDE_GLOBAL_CONFIG))?)?;
        assert_eq!(value["hasCompletedOnboarding"], json!(true));
        assert_eq!(value["theme"], "dark");
        std::fs::write(config.join(CLAUDE_GLOBAL_CONFIG), "[1,2]")?;
        assert!(ensure_claude_config(&config, dir.path(), dir.path(), false).is_err());
        Ok(())
    }
}
