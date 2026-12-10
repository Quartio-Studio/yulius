//! `yulius doctor`: checks the prerequisites of a Yulius host without changing anything.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

mod release_signature;
pub mod ssh_kex;
pub mod tls_groups;

/// Deadline for one external `--version` call.
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);

/// Outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Satisfied.
    Ok,
    /// Optional feature unavailable or degraded.
    Warn,
    /// Yulius cannot work correctly.
    Fail,
}

/// One check result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// What was checked.
    pub name: &'static str,
    /// Result.
    pub level: Level,
    /// Human-readable detail (never secrets).
    pub detail: String,
}

fn check(name: &'static str, level: Level, detail: impl Into<String>) -> Check {
    Check {
        name,
        level,
        detail: detail.into(),
    }
}

/// First line of `<program> <args>` output, bounded in time and size.
fn version_of(program: &Path, args: &[&str]) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + VERSION_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child
        .stdout
        .take()?
        .take(64 * 1024)
        .read_to_string(&mut out)
        .ok()?;
    out.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_owned)
}

/// The bubblewrap line: its version, and on a contained server whether it binds an open
/// descriptor (`--ro-bind-fd`, bubblewrap 0.10.0 or a distribution's backport), which every
/// contained session needs to guard its harness's memory (SPEC-652 MEM-004).
fn bubblewrap_check(version: Option<String>, help: Option<&str>, contained: bool) -> Check {
    match (version, contained) {
        (Some(v), true) if !help.is_some_and(|text| text.contains("--ro-bind-fd")) => check(
            "bubblewrap",
            Level::Fail,
            format!(
                "{v} cannot bind an open descriptor (`--ro-bind-fd`): contained sessions cannot \
                 start. Install bubblewrap 0.10.0 or later, or the distribution's update that \
                 adds it (Ubuntu 24.04: 0.9.0-1ubuntu0.1; Debian 12: 0.8.0-2+deb12u1)"
            ),
        ),
        (Some(v), _) => check("bubblewrap", Level::Ok, v),
        (None, true) => check(
            "bubblewrap",
            Level::Fail,
            "containment requested but `bwrap` is not available",
        ),
        (None, false) => check(
            "bubblewrap",
            Level::Warn,
            "not available; runs are not contained",
        ),
    }
}

fn data_dir_checks(data_dir: &Path) -> Vec<Check> {
    use std::os::unix::fs::PermissionsExt;
    let mut checks = Vec::new();
    match std::fs::metadata(data_dir) {
        Ok(meta) if meta.is_dir() => {
            let mode = meta.permissions().mode() & 0o777;
            checks.push(if mode & 0o077 == 0 {
                check(
                    "data directory",
                    Level::Ok,
                    format!("{} (mode {mode:o})", data_dir.display()),
                )
            } else {
                check(
                    "data directory",
                    Level::Warn,
                    format!(
                        "{} is mode {mode:o}; `yulius serve` restricts it to 0700",
                        data_dir.display()
                    ),
                )
            });
        }
        Ok(_) => checks.push(check(
            "data directory",
            Level::Fail,
            format!("{} is not a directory", data_dir.display()),
        )),
        Err(_) => checks.push(check(
            "data directory",
            Level::Warn,
            format!(
                "{} does not exist yet; `yulius serve` creates it",
                data_dir.display()
            ),
        )),
    }
    checks.push(match crate::serve::check_socket_paths(data_dir) {
        Ok(()) => check(
            "session socket paths",
            Level::Ok,
            "within the Unix socket path limit",
        ),
        Err(err) => check("session socket paths", Level::Fail, err),
    });
    checks
}

/// Whether `path` (resolved) is visible inside containment.
fn visible_when_contained(path: &Path, extra: &[PathBuf]) -> bool {
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    yulius_ptyhost::SYSTEM_READONLY_DIRS
        .iter()
        .map(Path::new)
        .chain(extra.iter().map(PathBuf::as_path))
        .any(|root| real.starts_with(root))
}

fn containment_visibility(contained: bool, extra: &[PathBuf]) -> Vec<Check> {
    if !contained {
        return Vec::new();
    }
    ["claude", "git"]
        .into_iter()
        .filter_map(|program| which(program).map(|path| (program, path)))
        .filter(|(_, path)| !visible_when_contained(path, extra))
        .map(|(program, path)| {
            check(
                "contained visibility",
                Level::Warn,
                format!(
                    "`{program}` resolves to {} which contained runs cannot see; install it under /usr/local or /opt or add its directories with --contained-readonly",
                    path.canonicalize().unwrap_or(path).display()
                ),
            )
        })
        .collect()
}

/// Runs every check. `contained` requires bubblewrap; `extra` are the configured
/// `--contained-readonly` paths.
#[must_use]
pub fn run_checks(data_dir: &Path, contained: bool, extra: &[PathBuf]) -> Vec<Check> {
    let mut checks = data_dir_checks(data_dir);
    checks.push(match version_of(Path::new("git"), &["--version"]) {
        Some(v) => check("git", Level::Ok, v),
        None => check("git", Level::Fail, "`git` not found on PATH"),
    });
    // Sandboxes copy the host system (ADR-22), so the GitHub CLI installed here is in every
    // sandbox, logged in as the person or task creator (F 2026-10-11).
    checks.push(github_cli_check(
        version_of(Path::new("gh"), &["--version"]).as_deref(),
    ));
    checks.push(match version_of(Path::new("claude"), &["--version"]) {
        Some(v) => check("Claude Code", Level::Ok, v),
        None => check(
            "Claude Code",
            Level::Warn,
            "`claude --version` failed or `claude` is not on PATH; Claude tasks cannot start",
        ),
    });
    let bwrap = version_of(Path::new(yulius_ptyhost::BWRAP_PROGRAM), &["--version"]);
    let help = output_of(Path::new(yulius_ptyhost::BWRAP_PROGRAM), &["--help"]);
    checks.push(bubblewrap_check(bwrap, help.as_deref(), contained));
    checks.push(match yulius_browser::discover_chromium() {
        Ok(path) => check("Chromium", Level::Ok, path.display().to_string()),
        Err(_) => check(
            "Chromium",
            Level::Warn,
            "not found; the sandbox browser is unavailable",
        ),
    });
    checks.extend(browser_display_checks());
    checks.push(browser_policy_check(|path| {
        std::fs::read_to_string(path).ok()
    }));
    #[cfg(target_os = "linux")]
    checks.push(git_confinement_check(confined_git_runs()));
    if let Some(left_missing) = git_leaves_a_missing_object_missing(Path::new("git")) {
        checks.push(git_missing_objects_check(left_missing));
    }
    checks.extend(containment_visibility(contained, extra));
    if cfg!(target_os = "linux") {
        if contained {
            checks.extend(isolation_checks(data_dir));
        } else {
            checks.push(not_contained_docker_check());
        }
    }
    checks
}

/// Without `--contained` the sandboxes' checks do not run; the "sandbox Docker" line says which
/// flag adds them (SPEC-203 HST-013), since a contained server (`YULIUS_CONTAINED=true` in
/// `yulius.service`) is the one that gives sandboxes Docker.
fn not_contained_docker_check() -> Check {
    check(
        yulius_sandbox::docker_status::NAME,
        Level::Ok,
        "not checked: add --contained (yulius.service sets YULIUS_CONTAINED=true) to check sandbox \
         isolation and Docker, as the service user: `sudo -u yulius yulius doctor --contained`",
    )
}

/// GitHub's own package repositories for `gh`; distributions ship versions that are too old.
const GH_INSTALL_URL: &str = "https://github.com/cli/cli/blob/trunk/docs/install_linux.md";

/// The first GitHub CLI that works since GitHub retired Projects (classic): older ones fail
/// `gh pr edit` and `gh issue view --comments` with a GraphQL error.
const GH_MIN_VERSION: (u64, u64, u64) = (2, 82, 1);

/// `X.Y.Z` from `gh version X.Y.Z…`; a suffix after the patch's digits (`-pre.0`) is ignored.
fn gh_version(line: &str) -> Option<(u64, u64, u64)> {
    let version = line
        .strip_prefix("gh version ")?
        .split_whitespace()
        .next()?;
    let mut parts = version.splitn(3, '.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?;
    let digits = patch
        .find(|c: char| !c.is_ascii_digit())
        .map_or(patch, |end| &patch[..end]);
    Some((major, minor, digits.parse().ok()?))
}

/// The GitHub CLI check from the first line of `gh --version`, if `gh` ran. Only a recognised
/// version below [`GH_MIN_VERSION`] warns; an unknown format is shown as it is.
fn github_cli_check(version: Option<&str>) -> Check {
    let (major, minor, patch) = GH_MIN_VERSION;
    let rebuild = "then rebuild the sandbox base (`yulius sandbox-base build`)";
    match version {
        Some(v) if gh_version(v).is_some_and(|found| found < GH_MIN_VERSION) => check(
            "GitHub CLI",
            Level::Warn,
            format!(
                "{v} is older than {major}.{minor}.{patch}: `gh pr edit` and `gh issue view \
                 --comments` fail here and in every sandbox; install a current `gh` from GitHub's \
                 package repository ({GH_INSTALL_URL}), {rebuild}"
            ),
        ),
        Some(v) => check("GitHub CLI", Level::Ok, v),
        None => check(
            "GitHub CLI",
            Level::Warn,
            format!(
                "`gh` is not installed, so sandboxes have no GitHub CLI; install it from GitHub's \
                 package repository ({GH_INSTALL_URL}), {rebuild}"
            ),
        ),
    }
}

/// Sandbox isolation (SPEC-002 ADR-22): the namespace holder's prerequisites, the base, the
/// identity module, the cgroup delegation and the sandboxes' Docker engine (SPEC-187). Missing pieces are warnings: contained runs then
/// keep the previous containment.
fn isolation_checks(data_dir: &Path) -> Vec<Check> {
    use crate::wiring::sandbox::{IsolationArgs, resolve};
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("yulius"));
    let mut checks = Vec::new();
    match resolve(&IsolationArgs::default(), data_dir, &exe, 8081) {
        Ok(config) => {
            checks.push(check(
                "sandbox isolation",
                Level::Ok,
                format!(
                    "namespace holder available (ids {}–{} mapped, egress through slirp4netns)",
                    config.uid.sub_start,
                    config.uid.sub_start + config.uid.count - 1
                ),
            ));
            let mapper = yulius_sandbox::userns::Mapper {
                bwrap: config.bwrap,
                newuidmap: config.newuidmap,
                newgidmap: config.newgidmap,
                uid: config.uid,
                gid: config.gid,
            };
            checks.push(namespaces_check(mapper.probe()));
        }
        Err(missing) => checks.push(check(
            "sandbox isolation",
            Level::Warn,
            format!(
                "previous containment (no apt, shared network, no limits): {}",
                missing.join("; ")
            ),
        )),
    }
    let bases = yulius_sandbox::base::Bases::new(data_dir);
    match bases.current() {
        Some(base) => {
            let fresh = base.fingerprint
                == yulius_sandbox::base::fingerprint(
                    Path::new("/"),
                    yulius_app::identity::SUDO_SHIM,
                );
            checks.push(check(
                "sandbox base",
                Level::Ok,
                format!(
                    "{}{}",
                    base.id,
                    if fresh {
                        ""
                    } else {
                        " (the host changed; the server rebuilds it)"
                    }
                ),
            ));
        }
        None => checks.push(check(
            "sandbox base",
            Level::Warn,
            "none yet: the server builds it in the background, or run `yulius sandbox-base build` as the service user",
        )),
    }
    let delegation = delegation_check();
    let delegated = delegation.level == Level::Ok;
    checks.push(delegation);
    checks.extend(restart_check(
        SERVICE,
        &crate::restart_safety::read(
            Path::new(yulius_sandbox::cgroup::CGROUP_ROOT),
            SERVICE,
            &|args: &[&str]| output_of(Path::new("systemctl"), args),
        ),
    ));
    let setting = if std::env::var("YULIUS_SANDBOX_DOCKER").as_deref() == Ok("off") {
        Err(yulius_sandbox::manager::DOCKER_OFF.to_owned())
    } else {
        Ok(())
    };
    checks.extend(docker_checks(
        &yulius_sandbox::docker_status::Facts::read(data_dir, &exe, setting, delegated, false),
        &yulius_sandbox::docker_status::own_engines(data_dir),
    ));
    checks
}

/// Whether a sandbox's namespace starts here (SPEC-456 BNS-009): the programs being installed
/// does not say so where AppArmor restricts user namespaces (Ubuntu since 24.04).
fn namespaces_check(proof: std::io::Result<()>) -> Check {
    const NAME: &str = "sandbox namespaces";
    match proof {
        Ok(()) => check(
            NAME,
            Level::Ok,
            "bwrap starts a user namespace with mapped ids and mounts in it",
        ),
        Err(error) => {
            let error = error.to_string();
            let said: Vec<&str> = error
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .collect();
            check(
                NAME,
                Level::Fail,
                format!(
                    "sandboxes cannot start: {}. Run `sudo yulius host setup`: its item \"bwrap \
                     namespaces\" writes the AppArmor rule bwrap needs, or names the cause",
                    said.join("; ")
                ),
            )
        }
    }
}

/// The "sandbox Docker" verdict (SPEC-203 HST-013, one function for the doctor, the host setup
/// and the server), and a line naming the sandboxes that run Docker installed in them instead of
/// their base's (HST-017).
fn docker_checks(
    facts: &yulius_sandbox::docker_status::Facts,
    own: &[yulius_sandbox::docker_status::OwnEngine],
) -> Vec<Check> {
    use yulius_sandbox::docker_status::{NAME, OWN_ENGINE_FIX, verdict};
    let verdict = verdict(facts);
    let mut checks = vec![check(
        NAME,
        if verdict.ok { Level::Ok } else { Level::Warn },
        verdict.detail,
    )];
    if !own.is_empty() {
        let list: Vec<String> = own
            .iter()
            .map(|o| format!("{} (/{})", o.sandbox, o.dockerd))
            .collect();
        checks.push(check(
            "sandbox own Docker",
            Level::Ok,
            format!(
                "these sandboxes run Docker installed in them instead of their base's: {}; \
                 {OWN_ENGINE_FIX}",
                list.join(", ")
            ),
        ));
    }
    checks
}

/// The server's unit on a host set up by `yulius host setup`.
const SERVICE: &str = "yulius.service";

/// SPEC-458 HST-002: whether a restart of the server keeps its sessions. No line on a machine
/// without the unit.
fn restart_check(service: &str, facts: &crate::restart_safety::Facts) -> Option<Check> {
    const NAME: &str = "restart with sessions";
    if !facts.loaded {
        return None;
    }
    if facts.adopt_wired {
        let sessions = yulius_sandbox::units::sessions_unit(service).unwrap_or_default();
        if !facts.sessions_active {
            // The units are written, but the one the sessions should live in does not run.
            let refused = if crate::restart_safety::blocker(service, facts).is_some() {
                "; sessions run in its own group now, so Restart and Update now are refused"
            } else {
                ""
            };
            return Some(check(
                NAME,
                Level::Warn,
                format!(
                    "{sessions} is not running, so {service} keeps its sessions in its own \
                     group, and it has to run for them to be moved out before a start{refused}: \
                     start it (`sudo systemctl start {sessions}`) or see why it does not \
                     (`systemctl status {sessions}`), then restart {service}"
                ),
            ));
        }
        let detail = if facts.sessions_in_unit {
            format!("the next restart of {service} moves its sessions to {sessions} and keeps them")
        } else {
            format!("sessions live in {sessions}: a restart of {service} keeps them")
        };
        return Some(check(NAME, Level::Ok, detail));
    }
    let systemd = facts
        .systemd
        .map_or_else(|| "unknown".to_owned(), |version| version.to_string());
    let effect = match crate::restart_safety::blocker(service, facts) {
        Some(_) => "sessions run there now, so Restart and Update now are refused",
        None if facts
            .systemd
            .is_some_and(|v| v < crate::restart_safety::FIRST_AFFECTED) =>
        {
            "this systemd still restarts it"
        }
        None => "a restart while sessions run would leave the server down",
    };
    Some(check(
        NAME,
        Level::Warn,
        format!(
            "sessions live in {service}'s own group, where systemd {first} and later cannot start \
             the unit again while one runs (this host: systemd {systemd}; {effect}): run `sudo \
             yulius host setup`",
            first = crate::restart_safety::FIRST_AFFECTED
        ),
    ))
}

fn delegation_check() -> Check {
    if let Ok(found) = crate::wiring::sandbox::delegation_detect() {
        return check("sandbox limits", Level::Ok, format!("delegated: {found}"));
    }
    let unit = output_of(
        Path::new("systemctl"),
        &[
            "show",
            "yulius.service",
            "--property=Delegate,DelegateSubgroup",
        ],
    )
    .unwrap_or_default();
    if unit.contains("Delegate=yes") && unit.contains("DelegateSubgroup=server") {
        check(
            "sandbox limits",
            Level::Ok,
            "yulius.service delegates its cgroup (Delegate=yes, DelegateSubgroup=server)",
        )
    } else {
        check(
            "sandbox limits",
            Level::Warn,
            "no per-sandbox CPU, memory and task limits: add Delegate=yes and \
             DelegateSubgroup=server to yulius.service",
        )
    }
}

/// Chrome's managed policy for the sandbox browsers (ADR-0318), as `yulius host setup` writes
/// it: without it a browser on a virtual display refuses viewers' clicks and keys.
fn browser_policy_check(read: impl Fn(&Path) -> Option<String>) -> Check {
    use yulius_browser::policy::{POLICY_DIRS, POLICY_FILE, managed_policy};
    let policy = managed_policy();
    let missing: Vec<&str> = POLICY_DIRS
        .iter()
        .copied()
        .filter(|dir| read(&Path::new(dir).join(POLICY_FILE)).as_deref() != Some(policy.as_str()))
        .collect();
    if missing.is_empty() {
        check(
            "browser policy",
            Level::Ok,
            format!("{POLICY_FILE} in the managed policy directories of Chrome and Chromium"),
        )
    } else {
        check(
            "browser policy",
            Level::Warn,
            format!(
                "{POLICY_FILE} is missing or old in {}: a sandbox browser whose Chrome reads it \
                 there refuses viewers' clicks and keys; run `sudo yulius host setup`",
                missing.join(", ")
            ),
        )
    }
}

/// Whether this program's `git-confined` starts Git on this host (ADR-0322): `Err` with what
/// it said when it does not (no Landlock in the kernel, no Git).
#[cfg(target_os = "linux")]
fn confined_git_runs() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let ran = std::process::Command::new(exe)
        .args(["git-confined", "--", "git", "--version"])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    if ran.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&ran.stderr).trim().to_owned())
    }
}

/// The server's own Git is confined by the kernel's Landlock (ADR-0322); where that cannot be
/// done, Yulius runs no Git in a sandbox's repository.
#[cfg(target_os = "linux")]
fn git_confinement_check(runs: Result<(), String>) -> Check {
    match runs {
        Ok(()) => check(
            "git confinement",
            Level::Ok,
            "the server's Git runs confined (Landlock): only its own programs, only its sandbox's folders",
        ),
        Err(why) => check(
            "git confinement",
            Level::Fail,
            format!(
                "the server's Git cannot be confined, so clones, worktrees, fetches and merges fail: {why}"
            ),
        ),
    }
}

/// Whether `git`, told not to (`GIT_NO_LAZY_FETCH=1`, as the server tells it, ADR-0323), leaves
/// a missing object missing: asked for one in a repository that names a "promisor" remote
/// with a command for the other side, it does not start that command. `None`: the probe
/// could not be set up (no Git, no temporary folder).
fn git_leaves_a_missing_object_missing(git: &Path) -> Option<bool> {
    let dir = nix::unistd::mkdtemp(&std::env::temp_dir().join("yulius-doctor-XXXXXX")).ok()?;
    let left_missing = missing_object_probe(git, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    left_missing
}

/// [`git_leaves_a_missing_object_missing`] in the empty folder `dir`.
fn missing_object_probe(git: &Path, dir: &Path) -> Option<bool> {
    let (repo, ran) = (dir.join("probe"), dir.join("ran"));
    let run = |args: &[&str]| {
        Command::new(git)
            .args(args)
            .current_dir(dir)
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()
    };
    let probe = repo.to_str()?;
    run(&["init", "--quiet", probe])?.success().then_some(())?;
    let command = format!("echo ran > '{}'; false", ran.display());
    for (key, value) in [
        ("extensions.partialClone", "probe"),
        ("remote.probe.promisor", "true"),
        ("remote.probe.url", probe),
        ("remote.probe.uploadpack", command.as_str()),
    ] {
        run(&["-C", probe, "config", key, value])?
            .success()
            .then_some(())?;
    }
    // No repository has this object.
    run(&[
        "-C",
        probe,
        "cat-file",
        "-e",
        "1234567890123456789012345678901234567890",
    ])?;
    Some(!ran.exists())
}

/// A sandbox's clone can name a remote to fetch missing objects from, with a command of its
/// own: a Git that fetches them all the same (one older than the releases of May 2024, 2.45.1
/// and the maintenance releases beside it) runs that command in a transfer between two
/// folders.
fn git_missing_objects_check(left_missing: bool) -> Check {
    if left_missing {
        check(
            "git missing objects",
            Level::Ok,
            "the server's Git fetches no missing object from a remote a clone names",
        )
    } else {
        check(
            "git missing objects",
            Level::Fail,
            "this Git does not know GIT_NO_LAZY_FETCH: a sandbox's clone can make the server's \
             Git run a command of its own; update Git (2.45.1 or a patched release of your system)",
        )
    }
}

/// The virtual display's prerequisites (SPEC-002 ADR-15): Xvfb, and ffmpeg with x11grab and
/// libx264. Without them the sandbox browser runs headless and shows JPEG frames.
fn browser_display_checks() -> Vec<Check> {
    let headless = "the sandbox browser runs headless (JPEG frames, no real input for captchas)";
    let xvfb = match which("Xvfb") {
        Some(path) => check("Xvfb", Level::Ok, path.display().to_string()),
        None => check("Xvfb", Level::Warn, format!("not found; {headless}")),
    };
    let ffmpeg = match which("ffmpeg") {
        None => check("ffmpeg", Level::Warn, format!("not found; {headless}")),
        Some(path) => {
            let encoders = output_of(&path, &["-hide_banner", "-encoders"]).unwrap_or_default();
            let devices = output_of(&path, &["-hide_banner", "-devices"]).unwrap_or_default();
            let missing: Vec<&str> = [
                ("libx264", encoders.contains("libx264")),
                ("x11grab", devices.contains("x11grab")),
            ]
            .into_iter()
            .filter(|(_, present)| !present)
            .map(|(name, _)| name)
            .collect();
            if missing.is_empty() {
                check(
                    "ffmpeg",
                    Level::Ok,
                    format!("{} (libx264, x11grab)", path.display()),
                )
            } else {
                check(
                    "ffmpeg",
                    Level::Warn,
                    format!(
                        "{} lacks {}; {headless}",
                        path.display(),
                        missing.join(", ")
                    ),
                )
            }
        }
    };
    vec![xvfb, ffmpeg]
}

/// The whole stdout of a short command (at most 1 MiB), when it succeeds in time.
pub(crate) fn output_of(program: &Path, args: &[&str]) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read on a thread so a large output never fills the pipe while we wait.
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        let _ = (&mut stdout).take(1 << 20).read_to_string(&mut out);
        out
    });
    let deadline = Instant::now() + VERSION_TIMEOUT;
    let success = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let out = reader.join().ok()?;
    success.then_some(out)
}

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// The reverse proxy's secret file (SPEC-001 ACC-013), when configured: usable or not, never
/// its content.
#[must_use]
pub fn proxy_secret_check(path: &Path) -> Check {
    match crate::wiring::proxy::read_proxy_secret(path) {
        Ok(_) => check(
            "proxy secret",
            Level::Ok,
            format!(
                "{} (owner-only); sign-in limits trust the proxy's client address",
                path.display()
            ),
        ),
        Err(err) => check(
            "proxy secret",
            Level::Fail,
            format!("{err}; sign-in limits would key on the TCP peer"),
        ),
    }
}

/// What isolated runs bind (SPEC-421): Yulius's up-to-date copy of Claude Code or the host's;
/// a failure when it does not know Yulius's default model, with the fix (SPEC-461 CCM-007).
#[must_use]
pub fn claude_code_check(
    root: &Path,
    host_dir: Option<&Path>,
    claude_updates: yulius_domain::agent_cli::Channel,
) -> Check {
    use crate::wiring::claude_service::{Health, doctor_line};
    let (health, detail) = doctor_line(root, host_dir, claude_updates);
    let level = match health {
        Health::Ok => Level::Ok,
        Health::Warn => Level::Warn,
        Health::Fail => Level::Fail,
    };
    check("Claude Code in sandboxes", level, detail)
}

/// Options of `yulius doctor`.
#[derive(Debug, Clone, clap::Args)]
pub struct DoctorArgs {
    /// Prove that sandboxes get Docker on this host, end to end, in a throwaway sandbox
    /// (SPEC-196): run it as root or the service user; it uses the current base.
    #[arg(long)]
    pub docker_smoke: bool,
    /// With --docker-smoke: one JSON line per check (what Settings → Instance reads).
    #[arg(long, requires = "docker_smoke")]
    pub json: bool,
    /// Data directory.
    #[arg(
        long = "data-dir",
        visible_alias = "data",
        env = "YULIUS_DATA",
        default_value = "/var/lib/yulius"
    )]
    pub data: PathBuf,
    /// Require bubblewrap containment.
    #[arg(long, env = "YULIUS_CONTAINED")]
    pub contained: bool,
    /// Extra paths visible inside containment (as for `serve`).
    #[arg(long, env = "YULIUS_CONTAINED_READONLY", value_delimiter = ':')]
    pub contained_readonly: Vec<PathBuf>,
    /// The reverse proxy's secret file (as for `serve`): checked, never shown.
    #[arg(long, env = "YULIUS_PROXY_SECRET_FILE")]
    pub proxy_secret_file: Option<PathBuf>,
    /// The instance's public URL (as for `serve`): for an `https` one, whether its reverse
    /// proxy takes hybrid post-quantum key exchange (X25519MLKEM768) and still X25519
    /// (SPEC-692); a warning, never a failure.
    #[arg(long, env = "YULIUS_PUBLIC_URL")]
    pub public_url: Option<String>,
    /// Claude Code releases isolated sandboxes follow (as for `serve`, SPEC-421), unless
    /// one was chosen in Settings, Instance.
    #[arg(long, env = "YULIUS_CLAUDE_UPDATES",
          default_value = crate::wiring::sandbox::DEFAULT_CHANNEL,
          value_parser = crate::wiring::sandbox::parse_channel)]
    pub claude_updates: yulius_domain::agent_cli::Channel,
    /// The update helper's state directory: the installed release's signature verdict
    /// (SPEC-700); no line when it is missing.
    #[arg(
        long,
        env = "YULIUS_UPDATE_STATE",
        default_value = "/var/lib/yulius-update"
    )]
    pub update_state: PathBuf,
}

/// `yulius doctor`: prints the checks; exits 1 when any check fails.
pub fn doctor(
    data_dir: &Path,
    contained: bool,
    extra: &[PathBuf],
    proxy_secret_file: Option<&Path>,
    public_url: Option<&str>,
    claude_updates: yulius_domain::agent_cli::Channel,
    update_state: &Path,
) -> ExitCode {
    let mut checks = run_checks(data_dir, contained, extra);
    if contained {
        checks.push(claude_code_check(
            &data_dir.join("claude-code"),
            crate::wiring::sandbox::agent_cli_dir().as_deref(),
            claude_updates,
        ));
    }
    checks.extend(proxy_secret_file.map(proxy_secret_check));
    checks.extend(public_url.and_then(tls_groups::public_tls_check));
    // Read-only, never a failure (SPEC-701 DOC-001): whether the host's sshd offers a hybrid kex.
    checks.push(ssh_kex::host_sshd_check());
    checks.extend(release_signature::release_signature_check(update_state));
    for c in &checks {
        let tag = match c.level {
            Level::Ok => "ok  ",
            Level::Warn => "warn",
            Level::Fail => "FAIL",
        };
        println!("{tag}  {:<22} {}", c.name, c.detail);
    }
    if checks.iter().any(|c| c.level == Level::Fail) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    /// Review round 1 of SPEC-652: a contained server's bubblewrap must bind open descriptors;
    /// an older one fails the check with what to install, an uncontained server does not mind.
    #[test]
    fn a_contained_server_needs_a_bubblewrap_that_binds_descriptors() {
        use super::{Level, bubblewrap_check};
        let new =
            "usage: bwrap [OPTIONS...]\n    --ro-bind-fd FD DEST  Bind open directory or path fd";
        let old = "usage: bwrap [OPTIONS...]\n    --ro-bind SRC DEST";
        let ok = bubblewrap_check(Some("bubblewrap 0.11.1".into()), Some(new), true);
        assert!(matches!(ok.level, Level::Ok), "{}", ok.detail);
        let fail = bubblewrap_check(Some("bubblewrap 0.9.0".into()), Some(old), true);
        assert!(matches!(fail.level, Level::Fail));
        assert!(fail.detail.contains("--ro-bind-fd") && fail.detail.contains("0.10.0"));
        let uncontained = bubblewrap_check(Some("bubblewrap 0.9.0".into()), Some(old), false);
        assert!(matches!(uncontained.level, Level::Ok));
    }

    use super::{
        GH_INSTALL_URL, Level, docker_checks, github_cli_check, namespaces_check,
        proxy_secret_check, restart_check, run_checks, version_of, visible_when_contained,
    };
    use crate::restart_safety::Facts;
    use std::path::{Path, PathBuf};

    fn restart_line(systemd: Option<u32>, sessions_in_unit: bool, adopt_wired: bool) -> String {
        restart_line_with(systemd, sessions_in_unit, adopt_wired, adopt_wired)
    }

    fn restart_line_with(
        systemd: Option<u32>,
        sessions_in_unit: bool,
        adopt_wired: bool,
        sessions_active: bool,
    ) -> String {
        let facts = Facts {
            systemd,
            loaded: true,
            sessions_in_unit,
            adopt_wired,
            sessions_active,
        };
        restart_check("yulius.service", &facts)
            .map(|check| format!("{:?} {}: {}", check.level, check.name, check.detail))
            .unwrap_or_default()
    }

    /// ADR-0322: a host whose kernel cannot confine the server's Git fails the doctor, with
    /// what the launcher said.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_host_that_cannot_confine_git_fails() {
        let fine = super::git_confinement_check(Ok(()));
        assert_eq!(
            (fine.name, fine.level),
            ("git confinement", super::Level::Ok)
        );
        let refused =
            super::git_confinement_check(Err("this kernel does not enforce Landlock".into()));
        assert_eq!(refused.level, super::Level::Fail);
        assert!(
            refused.detail.contains("does not enforce Landlock"),
            "{}",
            refused.detail
        );
    }

    /// ADR-0323: the doctor asks the host's Git whether it leaves a missing object missing
    /// when told to, and fails a host whose Git fetches it from the remote a clone names.
    #[test]
    fn a_git_that_fetches_missing_objects_fails() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            super::git_leaves_a_missing_object_missing(std::path::Path::new("git")),
            Some(true),
            "this machine's Git"
        );
        // A Git that does not know the switch: this machine's, with the switch taken away.
        let dir = tempfile::tempdir()?;
        let old = dir.path().join("old-git");
        std::fs::write(
            &old,
            "#!/bin/sh\nunset GIT_NO_LAZY_FETCH\nexec git \"$@\"\n",
        )?;
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755))?;
        }
        assert_eq!(
            super::git_leaves_a_missing_object_missing(&old),
            Some(false)
        );
        assert_eq!(
            super::git_leaves_a_missing_object_missing(&dir.path().join("none")),
            None
        );
        let fine = super::git_missing_objects_check(true);
        assert_eq!(
            (fine.name, fine.level),
            ("git missing objects", super::Level::Ok)
        );
        let old = super::git_missing_objects_check(false);
        assert_eq!(old.level, super::Level::Fail);
        assert!(old.detail.contains("GIT_NO_LAZY_FETCH"), "{}", old.detail);
        Ok(())
    }

    /// SPEC-483 E1 (ADR-0318): the doctor says whether the sandbox browsers' policy is where
    /// `yulius host setup` writes it, and what is off while it is not.
    #[test]
    fn the_browser_policy_line_warns_until_host_setup_wrote_it() {
        use yulius_browser::policy::{POLICY_DIRS, POLICY_FILE, managed_policy};
        let missing = super::browser_policy_check(|_| None);
        assert_eq!(missing.level, Level::Warn);
        assert!(
            missing.detail.contains(POLICY_DIRS[0])
                && missing.detail.contains("clicks and keys")
                && missing.detail.contains("sudo yulius host setup"),
            "{}",
            missing.detail
        );
        let old = super::browser_policy_check(|path| {
            (path == Path::new(POLICY_DIRS[0]).join(POLICY_FILE)).then(|| "{}\n".to_owned())
        });
        assert_eq!(old.level, Level::Warn);
        let written = super::browser_policy_check(|_| Some(managed_policy()));
        assert_eq!(written.level, Level::Ok, "{}", written.detail);
    }

    #[test]
    fn the_restart_line_warns_while_sessions_live_in_the_servers_unit() {
        let down = restart_line(Some(259), true, false);
        assert!(down.starts_with("Warn restart with sessions: "), "{down}");
        assert!(down.contains("this host: systemd 259"), "{down}");
        assert!(
            down.contains("Restart and Update now are refused"),
            "{down}"
        );
        assert!(down.contains("`sudo yulius host setup`"), "{down}");
        let idle = restart_line(Some(259), false, false);
        assert!(idle.contains("would leave the server down"), "{idle}");
        let old = restart_line(Some(255), true, false);
        assert!(old.starts_with("Warn "), "{old}");
        assert!(old.contains("this systemd still restarts it"), "{old}");
        assert!(restart_line(None, true, false).contains("systemd unknown"));
    }

    /// Review of SPEC-458 (low): the units being written is not the sessions unit running.
    #[test]
    fn the_restart_line_warns_when_the_sessions_unit_does_not_run() {
        for sessions_in_unit in [true, false] {
            let down = restart_line_with(Some(259), sessions_in_unit, true, false);
            assert!(down.starts_with("Warn restart with sessions: "), "{down}");
            assert!(
                down.contains("yulius-sandboxes.service is not running"),
                "{down}"
            );
            assert!(
                down.contains("systemctl status yulius-sandboxes.service"),
                "{down}"
            );
        }
        let refused = restart_line_with(Some(259), true, true, false);
        assert!(
            refused.contains("Restart and Update now are refused"),
            "{refused}"
        );
        let old = restart_line_with(Some(255), true, true, false);
        assert!(!old.contains("are refused"), "{old}");
    }

    #[test]
    fn the_restart_line_is_fine_with_the_sessions_unit_and_absent_without_the_unit() {
        let set_up = restart_line(Some(259), false, true);
        assert_eq!(
            set_up,
            "Ok restart with sessions: sessions live in yulius-sandboxes.service: a restart of \
             yulius.service keeps them"
        );
        let first = restart_line(Some(259), true, true);
        assert!(first.starts_with("Ok "), "{first}");
        assert!(
            first.contains("the next restart of yulius.service moves"),
            "{first}"
        );
        assert!(restart_check("yulius.service", &Facts::default()).is_none());
    }

    #[test]
    fn a_namespace_that_starts_is_ok_and_one_that_does_not_fails_with_the_fix() {
        let works = namespaces_check(Ok(()));
        assert_eq!(works.name, "sandbox namespaces");
        assert_eq!(works.level, Level::Ok, "{}", works.detail);
        assert_eq!(
            works.detail,
            "bwrap starts a user namespace with mapped ids and mounts in it"
        );
        // What Ubuntu 24.04 says without the AppArmor rule (SPEC-456): two lines from bwrap.
        let denied = namespaces_check(Err(std::io::Error::other(
            "bwrap did not start its namespace: bwrap: setting up uid map: Permission denied\n\
             bwrap: read from sync pipe failed",
        )));
        assert_eq!(denied.name, "sandbox namespaces");
        assert_eq!(denied.level, Level::Fail);
        assert_eq!(
            denied.detail,
            "sandboxes cannot start: bwrap did not start its namespace: bwrap: setting up uid \
             map: Permission denied; bwrap: read from sync pipe failed. Run `sudo yulius host \
             setup`: its item \"bwrap namespaces\" writes the AppArmor rule bwrap needs, or \
             names the cause"
        );
    }

    #[test]
    fn the_proxy_secret_check_never_shows_the_secret() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt as _;
        let secret = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("proxy.secret");
        std::fs::write(&path, secret)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let ok = proxy_secret_check(&path);
        assert_eq!(ok.level, Level::Ok, "{}", ok.detail);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
        let open = proxy_secret_check(&path);
        assert_eq!(open.level, Level::Fail);
        assert!(open.detail.contains("mode 644"), "{}", open.detail);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        std::fs::write(&path, &secret[..20])?;
        let short = proxy_secret_check(&path);
        assert_eq!(short.level, Level::Fail);
        for c in [ok, open, short] {
            assert!(!c.detail.contains(&secret[..20]), "{}", c.detail);
        }
        Ok(())
    }

    #[test]
    fn containment_visibility_follows_system_dirs_and_extra_paths() {
        assert!(visible_when_contained(Path::new("/usr/bin/env"), &[]));
        assert!(!visible_when_contained(
            Path::new("/home/u/.local/bin/claude"),
            &[]
        ));
        assert!(visible_when_contained(
            Path::new("/home/u/.local/bin/claude"),
            &[PathBuf::from("/home/u/.local")]
        ));
    }

    #[test]
    fn reports_a_too_long_data_dir_and_missing_programs() {
        let long = Path::new("/tmp").join("x".repeat(80));
        let checks = run_checks(&long, false, &[]);
        let sockets = checks.iter().find(|c| c.name == "session socket paths");
        assert_eq!(sockets.map(|c| c.level), Some(Level::Fail));
        assert_eq!(
            version_of(Path::new("/nonexistent/yulius-test-binary"), &["--version"]),
            None
        );
        assert!(checks.iter().any(|c| c.name == "git"));
        assert!(checks.iter().any(|c| c.name == "GitHub CLI"));
    }

    /// SPEC-203 HST-013 (#6 of the task): without `--contained` the "sandbox Docker" line is
    /// still there and names the flag that checks it.
    #[test]
    fn without_contained_the_sandbox_docker_line_names_the_flag() {
        let dir = Path::new("/tmp");
        let checks = run_checks(dir, false, &[]);
        let docker = checks
            .iter()
            .find(|c| c.name == "sandbox Docker")
            .map(|c| c.detail.clone())
            .unwrap_or_default();
        assert!(docker.contains("--contained"), "{docker}");
        assert!(docker.contains("YULIUS_CONTAINED=true"), "{docker}");
    }

    /// SPEC-187 DKR-011, SPEC-203 HST-013/HST-017: the verdict's words, and the sandboxes on
    /// their own Docker with the way back.
    #[test]
    fn the_docker_lines_are_the_verdict_and_the_own_engines() {
        use yulius_sandbox::docker_status::{BaseFacts, Facts, OwnEngine};
        let facts = Facts {
            setting: Ok(()),
            delegated: true,
            exe_writable: true,
            missing_modules: Vec::new(),
            host_dockerd: true,
            base: Some(BaseFacts {
                id: "base-9".into(),
                dockerd: true,
            }),
            building: false,
        };
        let lines = docker_checks(&facts, &[]);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].level, Level::Warn);
        assert!(
            lines[0].detail.contains("owned by root"),
            "{}",
            lines[0].detail
        );
        let own = [OwnEngine {
            sandbox: "product".into(),
            dockerd: "usr/sbin/dockerd",
        }];
        let lines = docker_checks(
            &Facts {
                exe_writable: false,
                ..facts
            },
            &own,
        );
        assert_eq!(lines[0].level, Level::Ok);
        assert_eq!(lines[1].name, "sandbox own Docker");
        for needle in [
            "product (/usr/sbin/dockerd)",
            "apt-get install -y docker-ce",
            "never",
        ] {
            assert!(
                lines[1].detail.contains(needle),
                "{needle}: {}",
                lines[1].detail
            );
        }
    }

    #[test]
    fn a_github_cli_older_than_2_82_1_warns_and_points_to_the_package_repository() {
        for line in [
            "gh version 2.45.0 (2025-07-18 Ubuntu 2.45.0-1ubuntu0.3)",
            "gh version 2.82.0 (2025-10-15)",
            "gh version 1.99.9",
        ] {
            let c = github_cli_check(Some(line));
            assert_eq!(c.level, Level::Warn, "{line}: {}", c.detail);
            for needle in [
                line,
                "2.82.1",
                "gh pr edit",
                "gh issue view --comments",
                "fail here and in every sandbox",
                GH_INSTALL_URL,
                "sandbox-base build",
            ] {
                assert!(c.detail.contains(needle), "{needle} missing: {}", c.detail);
            }
        }
    }

    #[test]
    fn a_current_or_unrecognised_github_cli_is_ok() {
        for line in [
            "gh version 2.82.1 (2025-10-22)",
            "gh version 2.82.1-pre.0",
            "gh version 2.83.0",
            "gh version 2.100.0",
            "gh version 3.0.0 (2027-01-01)",
            "gh version DEV",
            "gh version 2",
            "gh version 2.x.1",
            "something else",
        ] {
            let c = github_cli_check(Some(line));
            assert_eq!(c.level, Level::Ok, "{line}: {}", c.detail);
            assert_eq!(c.detail, line);
        }
    }

    #[test]
    fn a_missing_github_cli_points_to_the_package_repository() {
        let c = github_cli_check(None);
        assert_eq!(c.level, Level::Warn);
        assert!(c.detail.contains(GH_INSTALL_URL), "{}", c.detail);
        assert!(c.detail.contains("sandbox-base build"), "{}", c.detail);
        assert!(!c.detail.contains("apt-get install gh"), "{}", c.detail);
    }
}
