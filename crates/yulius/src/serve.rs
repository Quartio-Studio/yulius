//! `yulius serve` and `yulius backup`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::serve::ListenerExt as _;
use clap::Args;
use tokio::net::{TcpListener, TcpStream};
use yulius_app::context::{App, AppConfig, Deps};
use yulius_app::limits::UnitLimits;
use yulius_domain::limits::Limit;
use yulius_store::SqliteStore;
use yulius_store::crypto::{MasterKeyCrypto, write_private};

use crate::wiring::browser::ChromiumBrowsers;
use crate::wiring::clock::SystemClock;
use crate::wiring::git::GitAdapter;
use crate::wiring::github_client::GitHubAdapter;
use crate::wiring::harness::HarnessAdapter;
use crate::wiring::session::PtySessionHost;
use crate::wiring::system::SysinfoProbe;

/// Server options (flags or environment variables).
#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Data directory (database, keys, sandboxes).
    #[arg(
        long,
        visible_alias = "data",
        env = "YULIUS_DATA",
        default_value = "/var/lib/yulius"
    )]
    pub data_dir: PathBuf,
    /// Public base URL users open (behind the TLS reverse proxy).
    #[arg(
        long,
        env = "YULIUS_PUBLIC_URL",
        default_value = "http://127.0.0.1:8080"
    )]
    pub public_url: String,
    /// Public listener address.
    #[arg(long, env = "YULIUS_BIND", default_value = "127.0.0.1:8080")]
    pub bind: SocketAddr,
    /// Internal listener address (must be loopback).
    #[arg(long, env = "YULIUS_INTERNAL_BIND", default_value = "127.0.0.1:8081")]
    pub internal_bind: SocketAddr,
    /// Maximum concurrently live agent sessions (default: sized from the host's CPUs and
    /// memory, SPEC-459; Settings → Instance shows and changes it).
    #[arg(long, env = "YULIUS_MAX_SESSIONS")]
    pub max_live_sessions: Option<u32>,
    /// Minutes a task whose turn ended and that waits for a person keeps its idle session before
    /// it is parked: the session ends, and the task resumes in it when someone writes to it
    /// (SPEC-512 PRK-002). 0: never.
    #[arg(long, env = "YULIUS_PARK_AFTER_MINUTES", default_value_t = 30,
          value_parser = clap::value_parser!(u32).range(0..=10_080))]
    pub park_after_minutes: u32,
    /// Percent of a window binding a Claude Code task's model past which a Claude subscription
    /// gets no new task while another has room, and its idle tasks move (SPEC-629 RBL-001).
    #[arg(long, env = "YULIUS_REBALANCE_PERCENT_CLAUDE_CODE", default_value_t = 95,
          value_parser = rebalance_percent())]
    pub rebalance_percent_claude_code: u8,
    /// The same for Codex tasks and OpenAI subscriptions.
    #[arg(long, env = "YULIUS_REBALANCE_PERCENT_CODEX", default_value_t = 95,
          value_parser = rebalance_percent())]
    pub rebalance_percent_codex: u8,
    /// The same for Antigravity tasks and Google subscriptions.
    #[arg(long, env = "YULIUS_REBALANCE_PERCENT_ANTIGRAVITY", default_value_t = 95,
          value_parser = rebalance_percent())]
    pub rebalance_percent_antigravity: u8,
    /// CPUs an agent session, terminal or Cockpit plans for (`YULIUS_CPUS` in its environment;
    /// SPEC-082). Default: a third of a sandbox's CPUs, at least 2.
    #[arg(long, env = "YULIUS_AGENT_CPUS",
          value_parser = clap::value_parser!(u32).range(1..=1024))]
    pub agent_cpus: Option<u32>,
    /// Run sandboxes inside bubblewrap containment (Linux).
    #[arg(long, env = "YULIUS_CONTAINED", default_value_t = false)]
    pub contained: bool,
    /// Chromium executable for sandbox browsers (default: found on PATH or in the usual
    /// install locations).
    #[arg(long, env = "YULIUS_CHROMIUM")]
    pub chromium: Option<PathBuf>,
    /// Pass `--no-sandbox` to Chromium (only where Chromium's own sandbox cannot run).
    #[arg(long, env = "YULIUS_CHROMIUM_NO_SANDBOX", default_value_t = false)]
    pub chromium_no_sandbox: bool,
    /// How sandbox browsers render (SPEC-002 ADR-15): `xvfb` (a headful Chrome on a virtual
    /// display, streamed as H.264 video with real input), `headless` (JPEG frames, CDP input) or
    /// `auto` (`xvfb` on Linux when Xvfb and ffmpeg are installed, else `headless`).
    #[arg(long, env = "YULIUS_BROWSER_DISPLAY", value_enum, default_value_t = BrowserDisplay::Auto)]
    pub browser_display: BrowserDisplay,
    /// The Xvfb executable (a path or a name on `PATH`).
    #[arg(long, env = "YULIUS_XVFB", default_value = "Xvfb")]
    pub xvfb: PathBuf,
    /// The ffmpeg executable (with libx264 and x11grab).
    #[arg(long, env = "YULIUS_FFMPEG", default_value = "ffmpeg")]
    pub ffmpeg: PathBuf,
    /// Frames per second of the browser video (5–60).
    #[arg(long, env = "YULIUS_BROWSER_FPS", default_value_t = 60,
          value_parser = clap::value_parser!(u32).range(5..=60))]
    pub browser_fps: u32,
    /// Largest browser viewport in CSS pixels, `WIDTHxHEIGHT`; larger panels show the page scaled
    /// down.
    #[arg(long, env = "YULIUS_BROWSER_MAX_SIZE", default_value = "1920x1200", value_parser = parse_size)]
    pub browser_max_size: (u32, u32),
    /// Device pixels per CSS pixel of the browser (1–3): 2 makes text crisp on HiDPI screens and
    /// costs about three times the encoding CPU and bandwidth.
    #[arg(long, env = "YULIUS_BROWSER_SCALE", default_value_t = 1.0, value_parser = parse_scale)]
    pub browser_scale: f64,
    /// First X display number for browsers (numbers in use are skipped).
    #[arg(long, env = "YULIUS_BROWSER_DISPLAY_BASE", default_value_t = 100)]
    pub browser_display_base: u32,
    /// Extra host paths visible read-only inside containment, colon-separated (for example agent
    /// CLI install directories outside /usr and /opt).
    #[arg(long, env = "YULIUS_CONTAINED_READONLY", value_delimiter = ':')]
    pub contained_readonly: Vec<PathBuf>,
    /// Additional frontend origins allowed for WebSockets and CORS (comma-separated), e.g. a
    /// desktop app's origin.
    #[arg(
        long = "allowed-origin",
        env = "YULIUS_ALLOWED_ORIGINS",
        value_delimiter = ','
    )]
    pub allowed_origins: Vec<String>,
    /// Login shell for sandbox shells (default: $SHELL, /bin/bash, /bin/sh).
    #[arg(long, env = "YULIUS_SHELL")]
    pub shell: Option<PathBuf>,
    /// Parent domain of the live preview origins `<port>-<key>.<domain>` (SPEC-002 ADR-14):
    /// default the public URL's host; `off` disables live previews. Needs wildcard DNS and TLS
    /// (docs/operations.md).
    #[arg(long, env = "YULIUS_PREVIEW_DOMAIN")]
    pub preview_domain: Option<String>,
    /// Largest file one upload may carry, in MiB (files dropped onto the editor or a terminal,
    /// SPEC-001 EDT-006, UI-048; 1 GiB by default for screen recordings, SPEC-325). The reverse
    /// proxy's body limit must allow it.
    #[arg(long, env = "YULIUS_UPLOAD_MAX_MB", default_value_t = 1024,
          value_parser = clap::value_parser!(u64).range(1..=1024))]
    pub upload_max_mb: u64,
    /// File holding the TypeSafe Jev API key (owner-only, mode 0600) for task intake: split
    /// checks of new tasks and scope checks of prompts typed into running tasks (SPEC-002
    /// ADR-16). Unset or unreadable: intake checks nothing and blocks nothing.
    #[arg(long, env = "YULIUS_JEV_API_KEY_FILE")]
    pub jev_api_key_file: Option<PathBuf>,
    /// File holding the instance's Vidoc API key (owner-only, mode 0600; SPEC-195), used while
    /// no key is saved in Settings: agents and granted CI jobs scan code with Vidoc's vidoc-1
    /// through the egress proxy. Unset or unusable: Vidoc is off, and the scan says "not run".
    #[arg(long, env = "YULIUS_VIDOC_API_KEY_FILE")]
    pub vidoc_api_key_file: Option<PathBuf>,
    /// Telegram's Bot API for the personal notification channel (SPEC-498): HTTPS, or HTTP on a
    /// loopback host for a fake in tests. The bot's token is set in Settings, never here.
    #[arg(long, env = "YULIUS_TELEGRAM_API_URL",
          default_value = crate::wiring::telegram::TELEGRAM_API,
          value_parser = crate::wiring::telegram::api_base)]
    pub telegram_api_url: String,
    /// Probability of "several workstreams" Jev must give before a split is proposed (0.5–1).
    #[arg(long, env = "YULIUS_JEV_SPLIT_THRESHOLD", default_value_t = yulius_domain::intake::DEFAULT_SPLIT_THRESHOLD, value_parser = parse_threshold)]
    pub jev_split_threshold: f64,
    /// Probability Jev must give before a prompt typed into a running task is held (0.5–1).
    #[arg(long, env = "YULIUS_JEV_SCOPE_THRESHOLD", default_value_t = yulius_domain::intake::DEFAULT_SCOPE_THRESHOLD, value_parser = parse_threshold)]
    pub jev_scope_threshold: f64,
    /// File holding the secret shared with the TLS reverse proxy (owner-only, mode 0600; 32–4096
    /// printable characters): a request carrying it in `X-Yulius-Proxy-Secret` is limited per
    /// client by the address in `X-Yulius-Client-Ip` (SPEC-001 ACC-013, docs/operations.md §4).
    /// Unset or unusable: per-client limits key on the TCP peer.
    #[arg(long, env = "YULIUS_PROXY_SECRET_FILE")]
    pub proxy_secret_file: Option<PathBuf>,
    /// Owner-only file holding the webhook signing secret for an existing GitHub App.
    #[arg(long, env = "YULIUS_GITHUB_WEBHOOK_SECRET_FILE")]
    pub github_webhook_secret_file: Option<PathBuf>,
    /// File holding a token that may read Quartio-Studio/yulius (owner-only, mode 0600), for
    /// update checks and the helper's fetch when the GitHub App cannot read that repository
    /// (SPEC-002 ADR-18).
    #[arg(long, env = "YULIUS_UPDATE_TOKEN_FILE")]
    pub update_token_file: Option<PathBuf>,
    /// The update helper's state directory (`yulius update-helper`): updates can be installed
    /// when it exists.
    #[arg(
        long,
        env = "YULIUS_UPDATE_STATE",
        default_value = "/var/lib/yulius-update"
    )]
    pub update_state_dir: PathBuf,
    /// The move helper's state directory (`yulius migrate-helper`, SPEC-470): where a move asked
    /// from Settings → Instance reports, and where a move to this host left its checklist.
    #[arg(
        long,
        env = "YULIUS_MIGRATE_STATE",
        default_value = "/var/lib/yulius-migrate"
    )]
    pub migrate_state_dir: PathBuf,
    /// Minutes between automatic checks of `main` (0: only "Check now").
    #[arg(long, env = "YULIUS_UPDATE_CHECK_MINUTES", default_value_t = 60)]
    pub update_check_minutes: u64,
    /// Yulius-run CI (SPEC-002 ADR-21): `off` stops running projects' CI jobs (merges that
    /// require checks then wait for GitHub's checks again).
    #[arg(long, env = "YULIUS_CI", default_value = "on", value_parser = ["on", "off"])]
    pub ci: String,
    /// CI jobs running at once on this machine, across all sandboxes (default: sized from the
    /// host's CPUs).
    #[arg(long, env = "YULIUS_CI_MAX_JOBS",
          value_parser = clap::value_parser!(u32).range(1..=64))]
    pub ci_max_jobs: Option<u32>,
    /// CI runs of one sandbox executing at once, each in its own job checkouts (default: sized
    /// from the host's CPUs).
    #[arg(long, env = "YULIUS_CI_LANES",
          value_parser = clap::value_parser!(u32).range(1..=8))]
    pub ci_lanes: Option<u32>,
    /// Wall-clock limit of one CI job, in minutes.
    #[arg(long, env = "YULIUS_CI_JOB_TIMEOUT_MIN", default_value_t = 30,
          value_parser = clap::value_parser!(u64).range(1..=360))]
    pub ci_job_timeout_min: u64,
    /// How often each sandbox is checked for new pull request heads and pushes, in seconds.
    #[arg(long, env = "YULIUS_CI_POLL_SECS", default_value_t = 60,
          value_parser = clap::value_parser!(u64).range(10..=3600))]
    pub ci_poll_secs: u64,
    /// Disk a CD or environment run's files and cache may use, in GB; a run past it is stopped.
    #[arg(long, env = "YULIUS_CD_RUN_DISK_GB",
          value_parser = clap::value_parser!(u64).range(1..=10_000))]
    pub cd_run_disk_gb: Option<u64>,
    /// Sandbox isolation (SPEC-002 ADR-22).
    #[command(flatten)]
    pub isolation: crate::wiring::sandbox::IsolationArgs,
}

/// A harness's rebalance threshold: 50 to 98 percent (SPEC-629 RBL-001).
fn rebalance_percent() -> clap::builder::RangedI64ValueParser<u8> {
    use yulius_domain::rebalance::{MAX_PERCENT, MIN_PERCENT};
    clap::value_parser!(u8).range(i64::from(MIN_PERCENT)..=i64::from(MAX_PERCENT))
}

/// Parses a probability threshold (0.5–1).
pub fn parse_threshold(text: &str) -> Result<f64, String> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|t| (0.5..=1.0).contains(t))
        .ok_or_else(|| format!("invalid threshold {text:?}: expected a number from 0.5 to 1"))
}

/// The Vidoc services (SPEC-195): the key a superadmin saved or the one in
/// `YULIUS_VIDOC_API_KEY_FILE` (picked by `App::load_vidoc_key`), tested against Vidoc's API.
fn vidoc_services(args: &ServeArgs) -> yulius_app::vidoc_key::VidocServices {
    let config_key = crate::wiring::vidoc::config_key(args.vidoc_api_key_file.as_deref());
    if let (Err(err), Some(path)) = (&config_key, &args.vidoc_api_key_file) {
        tracing::warn!(key_file = %path.display(), "the Vidoc key file is not usable: {err}");
    }
    yulius_app::vidoc_key::VidocServices::new(
        Arc::new(crate::wiring::vidoc::VidocHttp::default()),
        config_key,
    )
}

/// The task-intake services (SPEC-002 ADR-16): Jev with the key a superadmin saved or the one in
/// `YULIUS_JEV_API_KEY_FILE` (picked by `App::load_jev_key`, changeable without a restart,
/// SPEC-001 ADM-002), and split proposals and English task names (SPEC-709) by headless Claude
/// Code runs in `<data>/runtime/intake`.
fn intake_services(args: &ServeArgs) -> yulius_app::intake::IntakeServices {
    use yulius_app::ports::intake::SplitProposer;
    let config_key = crate::wiring::jev::config_key(args.jev_api_key_file.as_deref());
    if let (Err(err), Some(path)) = (&config_key, &args.jev_api_key_file) {
        tracing::warn!(key_file = %path.display(), "the Jev key file is not usable: {err}");
    }
    let proposer: Arc<dyn SplitProposer> =
        Arc::new(crate::wiring::split::ClaudeSplitProposer::new(
            yulius_harness::launch::CLAUDE_PROGRAM,
            args.data_dir.join("runtime").join("intake"),
        ));
    let namer = Arc::new(crate::wiring::naming::ClaudeTaskNamer::new(
        yulius_harness::launch::CLAUDE_PROGRAM,
        args.data_dir.join("runtime").join("intake"),
        crate::wiring::naming::NAMING_TIMEOUT,
    ));
    yulius_app::intake::IntakeServices::new(None, Some(proposer))
        .with_namer(namer)
        .with_thresholds(args.jev_split_threshold, args.jev_scope_threshold)
        .with_key_management(Arc::new(crate::wiring::jev::JevKeys::default()), config_key)
}

/// The commit this binary was built from (`build.rs`); `None` when built outside Git.
#[must_use]
pub fn build_commit() -> Option<String> {
    let commit = env!("YULIUS_BUILD_COMMIT");
    yulius_domain::update::is_commit(commit).then(|| commit.to_owned())
}

/// Instance updates (SPEC-002 ADR-18): `main` of Quartio-Studio/yulius on GitHub, the helper's
/// files, and the read token when one is configured.
fn update_services(
    args: &ServeArgs,
    meter: yulius_github::RequestMeter,
) -> Result<yulius_app::updates::UpdateServices, String> {
    let mut services = yulius_app::updates::UpdateServices::new(build_commit());
    services.source = Some(Arc::new(crate::wiring::release::GitHubReleases::new(
        meter,
    )?));
    services.helper = Some(Arc::new(
        crate::wiring::update_files::FileUpdateHelper::new(
            &args.data_dir,
            args.update_state_dir.clone(),
        ),
    ));
    services.read_token = match &args.update_token_file {
        None => None,
        Some(path) => match crate::wiring::jev::read_secret_file(path) {
            Ok(token) => Some(token),
            Err(err) => {
                tracing::warn!("the update token file is not usable: {err}");
                None
            }
        },
    };
    services.check_every = (args.update_check_minutes > 0)
        .then(|| std::time::Duration::from_secs(args.update_check_minutes.saturating_mul(60)));
    match services.build.as_deref() {
        Some(commit) => tracing::info!(commit, "build"),
        None => tracing::info!("build commit unknown (built outside Git)"),
    }
    Ok(services)
}

/// Rendering of the sandbox browsers (SPEC-002 ADR-15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum BrowserDisplay {
    /// A virtual display when the prerequisites are installed (Linux), else headless.
    Auto,
    /// A headful Chrome on a virtual display (Xvfb), streamed as video.
    Xvfb,
    /// A headless Chrome shown as JPEG frames.
    Headless,
}

/// Parses `WIDTHxHEIGHT` (each 320–4096).
pub fn parse_size(text: &str) -> Result<(u32, u32), String> {
    let (width, height) = text
        .split_once(['x', 'X'])
        .ok_or_else(|| format!("invalid size {text:?}: expected WIDTHxHEIGHT"))?;
    let parse = |value: &str| {
        value
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| (320..=4096).contains(n))
            .ok_or_else(|| format!("invalid size {text:?}: each edge must be 320..=4096"))
    };
    Ok((parse(width)?, parse(height)?))
}

/// Parses a device scale factor (1–3).
pub fn parse_scale(text: &str) -> Result<f64, String> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|scale| (1.0..=3.0).contains(scale))
        .ok_or_else(|| format!("invalid scale {text:?}: expected a number from 1 to 3"))
}

/// The display mode for the browser options: `auto` picks a virtual display on Linux when Xvfb
/// and ffmpeg resolve, else headless (development hosts, CI).
pub fn browser_display_mode(args: &ServeArgs) -> yulius_browser::DisplayMode {
    let installed = || {
        yulius_browser::resolve_executable(&args.xvfb).is_ok()
            && yulius_browser::resolve_executable(&args.ffmpeg).is_ok()
    };
    let virtual_display = match args.browser_display {
        BrowserDisplay::Headless => false,
        BrowserDisplay::Xvfb => true,
        BrowserDisplay::Auto => cfg!(target_os = "linux") && installed(),
    };
    if !virtual_display {
        if args.browser_display == BrowserDisplay::Auto && cfg!(target_os = "linux") {
            tracing::info!("sandbox browsers run headless: Xvfb or ffmpeg is not installed");
        }
        return yulius_browser::DisplayMode::Headless;
    }
    let mut config = yulius_browser::DisplayConfig::new(args.data_dir.join("displays"));
    // Displays a killed predecessor left running hold memory and display numbers.
    let orphans = yulius_browser::stop_orphaned_displays(&config.runtime_root);
    if orphans > 0 {
        tracing::info!(orphans, "stopped virtual displays left by a previous run");
    }
    config.xvfb.clone_from(&args.xvfb);
    config.ffmpeg.clone_from(&args.ffmpeg);
    config.fps = args.browser_fps;
    config.max_size = args.browser_max_size;
    config.scale = args.browser_scale;
    config.first_display = args.browser_display_base;
    yulius_browser::DisplayMode::Virtual(config)
}

/// The Git adapter: on Linux every command confined to Git's own programs and the folders it
/// works in, by the `git-confined` command of this program (`exe`; ADR-0322).
fn git_adapter(exe: &Path, data_dir: &Path) -> GitAdapter {
    let adapter = GitAdapter::new("git");
    #[cfg(target_os = "linux")]
    let adapter = adapter.confined(
        exe.to_path_buf(),
        std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf()),
        0,
    );
    #[cfg(not(target_os = "linux"))]
    let _ = (exe, data_dir);
    adapter
}

/// The browser adapter for the data directory (profiles live in each sandbox directory), and
/// the browsers' way out, to be bound to the egress proxy once that runs (ADR-0321).
fn browser_port(
    args: &ServeArgs,
) -> (
    Arc<dyn yulius_app::ports::browser::BrowserPort>,
    Arc<crate::wiring::egress::BrowserProxies>,
) {
    let exe = args.chromium.clone().unwrap_or_else(|| {
        // An undiscoverable Chromium surfaces as a typed "not found" error on first use.
        yulius_browser::discover_chromium().unwrap_or_else(|_| PathBuf::from("chromium"))
    });
    let (mut config, network) = browser_config(
        exe,
        args.data_dir.join("sandboxes"),
        &args.public_url,
        args.bind,
        args.internal_bind,
    );
    config.no_sandbox = args.chromium_no_sandbox;
    config.display = browser_display_mode(args);
    (Arc::new(ChromiumBrowsers::new(config)), network)
}

/// What every sandbox browser of a server on these listeners gets: the welcome page for new
/// tabs, the guard against Yulius itself, and its way out.
fn browser_config(
    exe: PathBuf,
    profiles: PathBuf,
    public_url: &str,
    bind: SocketAddr,
    internal_bind: SocketAddr,
) -> (
    yulius_browser::BrowserConfig,
    Arc<crate::wiring::egress::BrowserProxies>,
) {
    let mut config = yulius_browser::BrowserConfig::new(exe, profiles);
    // New and blank tabs show the welcome page from the internal listener (BRW-006).
    let welcome = format!("http://{internal_bind}/browser/welcome");
    config.new_tab_url = Some(format!("{welcome}?sandbox={{sandbox}}"));
    // Never Yulius itself (BRW-008): its public origin, preview origins and listeners; the
    // welcome page stays reachable.
    config.deny = yulius_browser::UrlDenyList::yulius(
        public_url,
        &[bind, internal_bind],
        vec![format!("{welcome}?"), format!("{welcome}/ports?")],
    );
    // Every browser behind a proxy of its own: it reaches what its sandbox's processes reach,
    // and of Yulius's internal listener the same two pages.
    let network = Arc::new(crate::wiring::egress::BrowserProxies::new(
        internal_bind,
        vec![
            "/browser/welcome?".to_owned(),
            "/browser/welcome/ports?".to_owned(),
        ],
        vec![bind],
    ));
    config.network = Some(network.clone());
    (config, network)
}

/// Live preview origins: under the public host by default, under `domain` when given, none for
/// `off` (SPEC-002 ADR-14).
pub fn preview_config(
    public_url: &str,
    domain: Option<&str>,
) -> Result<Option<yulius_app::preview::PreviewConfig>, String> {
    use yulius_app::preview::PreviewConfig;
    let derived = PreviewConfig::from_public_url(public_url);
    match domain.map(str::trim) {
        None | Some("") => Ok(derived),
        Some(off) if off.eq_ignore_ascii_case("off") => Ok(None),
        Some(domain) => {
            let scheme = if public_url.starts_with("https://") {
                "https"
            } else {
                "http"
            };
            // The previews are served by the same listener behind the same proxy: same port.
            let port = public_url
                .split_once("://")
                .and_then(|(_, rest)| rest.split('/').next())
                .and_then(|authority| authority.rsplit_once(':'))
                .filter(|(host, _)| !host.ends_with('[') && !host.contains('['))
                .and_then(|(_, port)| port.parse::<u16>().ok());
            PreviewConfig::new(scheme, domain, port)
                .map(Some)
                .ok_or_else(|| format!("invalid preview domain {domain:?}: expected a DNS name"))
        }
    }
}

/// Prepares the data directory with owner-only permissions.
fn prepare_data_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("cannot create data directory {}: {e}", dir.display()))?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("cannot restrict data directory: {e}"))
}

/// Longest Unix socket path every supported OS accepts (macOS `sun_path` is 104 bytes).
const MAX_SOCKET_PATH: usize = 103;

/// Rejects data directories whose run sockets (`<data>/runs/<uuid>/pty.sock`, `<data>/logins/<uuid>/pty.sock`) would exceed the
/// Unix socket path limit, so the failure happens at startup and not at the first task launch.
pub fn check_socket_paths(data_dir: &std::path::Path) -> Result<(), String> {
    let resolved = data_dir
        .canonicalize()
        .unwrap_or_else(|_| data_dir.to_path_buf());
    let longest = resolved.as_os_str().len() + "/logins/".len() + 36 + "/pty.sock".len();
    if longest > MAX_SOCKET_PATH {
        return Err(format!(
            "the data directory path {} is too long for session sockets ({longest} > {MAX_SOCKET_PATH} bytes); use a shorter --data path",
            resolved.display()
        ));
    }
    Ok(())
}

/// What the unit pins (SPEC-459): the limits its arguments or `YULIUS_*` variables name. The
/// others are sized from the host.
fn unit_limits(args: &ServeArgs) -> UnitLimits {
    [
        (Limit::Sessions, args.max_live_sessions.map(u64::from)),
        (Limit::CiJobs, args.ci_max_jobs.map(u64::from)),
        (Limit::CiLanes, args.ci_lanes.map(u64::from)),
        (Limit::SandboxMemory, args.isolation.memory_gb),
        (Limit::SandboxDisk, args.isolation.disk_gb),
        (Limit::CdRunDisk, args.cd_run_disk_gb),
    ]
    .into_iter()
    .filter_map(|(limit, value)| Some((limit, value?)))
    .collect()
}

/// Builds the application over the data directory.
///
/// With it, the sandbox browsers' way out, which [`serve`] binds to the egress proxy.
pub fn build_app(
    args: &ServeArgs,
) -> Result<(Arc<App>, Arc<crate::wiring::egress::BrowserProxies>), String> {
    prepare_data_dir(&args.data_dir)?;
    check_socket_paths(&args.data_dir)?;
    let store = SqliteStore::open(&args.data_dir.join("yulius.db")).map_err(|e| e.to_string())?;
    let crypto = MasterKeyCrypto::load_or_create(&args.data_dir.join("master.key"))
        .map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| format!("cannot resolve executable: {e}"))?;
    let internal_url = format!("http://{}", args.internal_bind);
    let mut config = AppConfig::new(args.data_dir.clone(), &args.public_url, &internal_url, exe);
    // The numbers until `App::load_limits` sizes the limits from the host (SPEC-459).
    let fixed = |limit: Limit| u32::try_from(limit.fixed()).unwrap_or(u32::MAX);
    config.max_live_sessions = args.max_live_sessions.unwrap_or(fixed(Limit::Sessions));
    config.park_after_ms = u64::from(args.park_after_minutes) * 60_000;
    config.rebalance = yulius_domain::rebalance::Thresholds {
        claude_code: f64::from(args.rebalance_percent_claude_code),
        codex: f64::from(args.rebalance_percent_codex),
        antigravity: f64::from(args.rebalance_percent_antigravity),
    };
    config.agent_cpus = args.agent_cpus;
    config.contained = args.contained;
    config.bootstrap_upgrades = true;
    config.upload_max_bytes = args.upload_max_mb * 1024 * 1024;
    config.ci = yulius_app::ci::CiSettings {
        enabled: args.ci == "on",
        max_jobs: args.ci_max_jobs.unwrap_or(fixed(Limit::CiJobs)),
        lanes: args.ci_lanes.unwrap_or(fixed(Limit::CiLanes)),
        job_timeout: std::time::Duration::from_secs(args.ci_job_timeout_min * 60),
        poll: std::time::Duration::from_secs(args.ci_poll_secs),
        rerun_network_wait: std::time::Duration::from_secs(10 * 60),
        run_disk_max: args
            .cd_run_disk_gb
            .unwrap_or(Limit::CdRunDisk.fixed())
            .saturating_mul(1_000_000_000),
    };
    config.own_ports = vec![args.bind.port(), args.internal_bind.port()];
    config.proxy_secret = crate::wiring::proxy::load(args.proxy_secret_file.as_deref());
    config.github_webhook_secret = args
        .github_webhook_secret_file
        .as_deref()
        .map(|path| {
            let text = crate::wiring::jev::read_owner_only_file(path)?;
            let key = text.trim();
            if !(32..=4096).contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(
                    "the GitHub webhook secret must be 32–4096 printable characters without spaces"
                        .to_owned(),
                );
            }
            Ok(yulius_app::model::Secret::new(key.to_owned()))
        })
        .transpose()?;
    config.preview = preview_config(&args.public_url, args.preview_domain.as_deref())?;
    config
        .contained_readonly
        .clone_from(&args.contained_readonly);
    let (browser, browser_network) = browser_port(args);
    let github_meter = yulius_github::RequestMeter::default();
    let deps = Deps {
        store: Arc::new(store),
        clock: Arc::new(SystemClock),
        crypto: Arc::new(crypto),
        github: Arc::new(GitHubAdapter::metered(
            yulius_github::GitHubConfig::github_com().map_err(|e| e.to_string())?,
            github_meter.clone(),
        )?),
        session_host: Arc::new(PtySessionHost::new(config.yulius_exe.clone())),
        harness: Arc::new(antigravity_cli(
            codex_cli(
                HarnessAdapter::new(config.yulius_exe.clone(), config.internal_url.clone()),
                &args.data_dir,
            ),
            &args.data_dir,
        )),
        git: Arc::new(git_adapter(&config.yulius_exe, &args.data_dir)),
        system: Arc::new(SysinfoProbe::new()),
        browser,
        usage: Arc::new(crate::wiring::usage::ProviderUsage::new()?),
    };
    let app = App::new(config, deps);
    app.set_intake(intake_services(args));
    app.set_vidoc(vidoc_services(args));
    // The personal Telegram channel (SPEC-498): its bot is set by an instance administrator.
    app.set_channel(yulius_app::telegram::ChannelServices::new(
        Arc::new(crate::wiring::telegram::TelegramBots::new(
            args.telegram_api_url.clone(),
            crate::wiring::telegram::POLL_SECONDS,
        )),
        yulius_app::telegram::ChannelTuning::default(),
    ));
    app.set_updates(update_services(args, github_meter)?);
    // The move helper is named after the unit this server runs in (SPEC-470 MVB-007).
    app.set_move_helper(Arc::new(crate::wiring::migrate_files::FileMoveHelper::new(
        &args.data_dir,
        args.migrate_state_dir.clone(),
        crate::restart_safety::this_service(),
    )));
    if let Some(shell) = &args.shell {
        app.set_shell_program(shell.clone());
    }
    Ok((app, browser_network))
}

/// `adapter` with the pinned Codex CLI provided from `<data>/codex-cli` (SPEC-503 CLI-001).
fn codex_cli(adapter: HarnessAdapter, data_dir: &std::path::Path) -> HarnessAdapter {
    match crate::wiring::pinned_cli::CodexCli::codex(data_dir.join("codex-cli")) {
        Ok(cli) => adapter.with_codex_cli(Arc::new(cli)),
        Err(error) => {
            tracing::warn!(%error, "the Codex CLI cannot be provided; Codex runs use the host's codex");
            adapter
        }
    }
}

/// `adapter` with the pinned Antigravity CLI provided from `<data>/antigravity-cli` (SPEC-505
/// AGY-007).
fn antigravity_cli(adapter: HarnessAdapter, data_dir: &std::path::Path) -> HarnessAdapter {
    match crate::wiring::pinned_cli::PinnedCli::antigravity(data_dir.join("antigravity-cli")) {
        Ok(cli) => adapter.with_antigravity_cli(Arc::new(cli)),
        Err(error) => {
            tracing::warn!(%error, "the Antigravity CLI cannot be provided; runs use the host's agy");
            adapter
        }
    }
}

/// Runs the server until SIGINT/SIGTERM.
pub async fn serve(args: ServeArgs) -> Result<(), String> {
    yulius_tls::install_client_provider();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    if !yulius_tls::hybrid_offered_by_default() {
        tracing::warn!(
            "YULIUS_TLS_HYBRID=off: outbound TLS offers only classical key exchange (X25519, P-384, P-256)"
        );
    }
    if !args.internal_bind.ip().is_loopback() {
        return Err("the internal listener must bind a loopback address".into());
    }
    let (app, browser_network) = build_app(&args)?;
    // The Codex and Antigravity CLIs are installed in the background when subscriptions of
    // their providers exist (SPEC-503, SPEC-505).
    app.warm_agent_clis();
    // An update in progress keeps every task paused from the first hook call (ADR-18).
    app.restore_update_hold().await;
    // The runs people paused stay paused across the restart (SPEC-191 PER-003).
    app.restore_person_pauses().await;
    app.load_jev_key().await;
    app.load_vidoc_key().await;
    // The limits in force (SPEC-459): host-sized, the unit's or the saved setting's; sandboxes
    // are built with the memory and disk quota they resolve to.
    let limits = app.load_limits(unit_limits(&args)).await;
    let sized = crate::wiring::sandbox::IsolationArgs {
        memory_gb: limits.memory_gb,
        disk_gb: Some(limits.disk_gb),
        ..args.isolation.clone()
    };
    let isolation =
        crate::wiring::sandbox::install(&app, &sized, args.internal_bind.port()).await?;
    app.cleanup_stale_logins().await;
    match app.reconcile_environment_runs().await {
        Ok(0) => {}
        Ok(n) => tracing::warn!(
            runs = n,
            "environment runs interrupted by a restart were closed"
        ),
        Err(err) => tracing::error!(error = %err, "environment run reconciliation failed"),
    }
    // A brokered run a stopped server left: its files, its key's among them, go (SPEC-626).
    match app.reconcile_command_runs().await {
        Ok(0) => {}
        Ok(n) => tracing::warn!(
            runs = n,
            "brokered command runs interrupted by a restart were lost"
        ),
        Err(err) => tracing::error!(error = %err, "brokered command run reconciliation failed"),
    }
    match app.reconcile_cd_runs().await {
        Ok(0) => {}
        Ok(n) => tracing::warn!(
            runs = n,
            "CD runs interrupted by a restart were recorded as errors"
        ),
        Err(err) => tracing::error!(error = %err, "CD run reconciliation failed"),
    }
    // Secrets that applied to every sandbox before SPEC-216 become one per sandbox, once; before
    // serving, so no team-wide secret is added meanwhile.
    match app.assign_vault_scopes().await {
        Ok(0) => {}
        Ok(n) => tracing::info!(secrets = n, "secrets were assigned to their sandboxes"),
        Err(err) => tracing::error!(error = %err, "secret assignment to sandboxes failed"),
    }
    // Onboarding left stuck without its task (or with it archived) before SPEC-106 heals.
    match app.heal_onboarding().await {
        Ok(0) => {}
        Ok(n) => tracing::warn!(sandboxes = n, "stuck onboardings were repaired"),
        Err(err) => tracing::error!(error = %err, "onboarding repair failed"),
    }
    if let Some(token) = app.prepare_setup().await.map_err(|e| e.to_string())? {
        let path = args.data_dir.join("setup.token");
        let _ = std::fs::remove_file(&path);
        write_private(&path, token.expose().as_bytes())
            .map_err(|e| format!("cannot write setup token: {e}"))?;
        println!(
            "Setup required. Open {} and enter the one-time setup token stored in {}",
            args.public_url,
            path.display()
        );
    }
    let public = TcpListener::bind(args.bind)
        .await
        .map_err(|e| format!("cannot bind {}: {e}", args.bind))?;
    let internal = TcpListener::bind(args.internal_bind)
        .await
        .map_err(|e| format!("cannot bind {}: {e}", args.internal_bind))?;
    tracing::info!(public = %args.bind, internal = %args.internal_bind, "yulius listening");
    // The catalog, and every sandbox's installed copies of it, before anything starts a run or
    // resumes the tasks an update froze (SPEC-507 SKR-001).
    app.skills_at_start().await;
    app.start_background();
    // Yulius's own keyed notices: subscription problems (SPEC-624 NTC-010).
    app.start_notice_producers();
    app.start_update_loop();
    // Long polling of the saved bot, if any, and the notifier (SPEC-498 TGC-003).
    app.start_channel().await;
    let scheduler = app.start_automation_scheduler();
    // Agent runs' egress proxy shares the internal listener (SPEC-002 ADR-20). Wired before the
    // shells are adopted: a Superagent they start again gets the proxy (SPEC-186 SAV-001).
    let egress =
        crate::wiring::egress::egress_proxy(&app, yulius_egress::EgressConfig::default()).await?;
    #[cfg(target_os = "linux")]
    let handoff_directory = args.data_dir.join("tunnel-handoff");
    #[cfg(target_os = "linux")]
    let outbound_relays = isolation.as_ref().map(|m| {
        egress.bind_holder_relays(Arc::clone(&m.outbound_relays));
        m.outbound_relays.as_ref()
    });
    #[cfg(target_os = "linux")]
    crate::wiring::tunnel_handoff::restore(&egress, &handoff_directory, outbound_relays).await;
    browser_network.bind(&app, &egress);
    // Shells left running by the previous server process are adopted before serving.
    let workspace_reaper = app.start_workspace_services().await;
    // Sessions that ran across an update hold the fingerprint file an older server wrote.
    app.refresh_fingerprint_files().await;
    let public_router = yulius_server::public_router(app.clone())
        .into_make_service_with_connect_info::<SocketAddr>();
    let internal_router = crate::wiring::egress::with_egress(
        yulius_server::internal_router(app.clone()),
        Arc::clone(&egress),
        &app.config.internal_url,
    )
    .into_make_service_with_connect_info::<SocketAddr>();
    #[cfg(target_os = "linux")]
    let stopping_relays = isolation
        .as_ref()
        .map(|manager| Arc::clone(&manager.outbound_relays));
    let shutdown = futures::FutureExt::shared(async move {
        shutdown_signal().await;
        #[cfg(target_os = "linux")]
        if let Some(relays) = stopping_relays {
            relays.stop_admissions();
        }
    });
    let public_task = axum::serve(public.tap_io(no_delay), public_router)
        .with_graceful_shutdown(shutdown.clone());
    #[cfg(target_os = "linux")]
    let internal = InternalListener(internal).tap_io(|io| no_delay(&mut io.0));
    #[cfg(not(target_os = "linux"))]
    let internal = internal.tap_io(no_delay);
    let internal_task =
        axum::serve(internal, internal_router).with_graceful_shutdown(shutdown.clone());
    let http = async {
        let (public, internal) = tokio::join!(public_task, internal_task);
        public.and(internal)
    };
    #[cfg(target_os = "linux")]
    let result = drain_with_handoff(
        http,
        shutdown,
        crate::wiring::tunnel_handoff::deposit(&egress, &handoff_directory, outbound_relays),
    )
    .await;
    #[cfg(not(target_os = "linux"))]
    let result = http.await;
    // Browsers do not outlive the server; shells and agent sessions keep running detached.
    drop(workspace_reaper);
    app.stop_workspace_services().await;
    // Whatever starts next in this unit (this binary again, or an older one after a rollback)
    // finds plain sandbox groups with the default CPU weight (SPEC-053, SPEC-362 CSW-004).
    if let Some(manager) = &isolation {
        manager.unsplit_cpu();
    }
    result.map_err(|e| e.to_string())?;
    scheduler.abort();
    tracing::info!("yulius stopped; detached sessions keep running");
    Ok(())
}

// Handoff starts on the service's shutdown signal even when an HTTP response body is still
// streaming. Allow HTTP five seconds to finish and the bounded capture/helper exchange fifteen.
#[cfg(target_os = "linux")]
async fn drain_with_handoff(
    http: impl Future<Output = std::io::Result<()>>,
    shutdown: impl Future<Output = ()>,
    handoff: impl Future<Output = std::io::Result<()>>,
) -> std::io::Result<()> {
    use std::time::Duration;
    tokio::pin!(http);
    let finished = tokio::select! {
        () = shutdown => None,
        result = &mut http => Some(result),
    };
    let drain = async {
        if let Some(result) = finished {
            return result;
        }
        match tokio::time::timeout(Duration::from_secs(5), http).await {
            Ok(result) => result,
            Err(_) => {
                tracing::warn!("HTTP shutdown grace expired");
                Ok(())
            }
        }
    };
    let capture = async { tokio::time::timeout(Duration::from_secs(15), handoff).await? };
    let (result, captured) = tokio::join!(drain, capture);
    if let Err(error) = captured {
        tracing::warn!(kind = ?error.kind(), "cannot hand opaque tunnels to the next server");
    }
    result
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    tokio::select! { () = ctrl_c => {}, () = term => {} }
}

/// `yulius backup`.
pub async fn backup(data_dir: PathBuf, dest: PathBuf) -> Result<(), String> {
    if dest.exists() {
        return Err(format!("{} already exists", dest.display()));
    }
    let store = SqliteStore::open(&data_dir.join("yulius.db")).map_err(|e| e.to_string())?;
    store.backup_to(&dest).await.map_err(|e| e.to_string())?;
    println!("database copied to {}", dest.display());
    Ok(())
}

#[cfg(target_os = "linux")]
struct InternalListener(tokio::net::TcpListener);

#[cfg(target_os = "linux")]
impl axum::serve::Listener for InternalListener {
    type Io = yulius_egress::HttpInput;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (tcp, address) = axum::serve::Listener::accept(&mut self.0).await;
        (yulius_egress::HttpInput(tcp), address)
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

/// Sends small writes at once (#29). A keystroke's echo is one small WebSocket frame; with
/// Nagle's algorithm on, it waited for the proxy's delayed ACK whenever earlier output was still
/// unacknowledged — tens of milliseconds per character while an agent streams output.
fn no_delay(tcp: &mut TcpStream) {
    if let Err(err) = tcp.set_nodelay(true) {
        tracing::debug!(error = %err, "TCP_NODELAY could not be set on a connection");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, Parser};

    #[derive(Parser)]
    struct Serve {
        #[command(flatten)]
        args: ServeArgs,
    }

    /// SPEC-483 G1 (ADR-0322): the server's Git adapter is confined by this program's own
    /// `git-confined`, to the sandboxes of its data folder, with no shell of its own.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_servers_git_is_confined_to_its_data_folders_sandboxes() {
        let adapter = git_adapter(
            Path::new("/usr/local/bin/yulius"),
            Path::new("/var/lib/yulius"),
        );
        let confinement = adapter.confinement();
        assert_eq!(
            confinement,
            Some(&yulius_git::Confinement {
                launcher: "/usr/local/bin/yulius".into(),
                data: "/var/lib/yulius".into(),
                data_depth: 0,
                shared: Vec::new(),
                shell: false,
            })
        );
        // A data folder given by a relative path is one of the folder the server runs in.
        let relative = git_adapter(Path::new("yulius"), Path::new("data"));
        assert!(relative.confinement().is_some_and(|c| c.data.is_absolute()));
    }

    /// SPEC-483 E2 (ADR-0321): the server's browsers always get a way out of their own (none
    /// starts without it), which gives them, of the internal listener, the pages their new
    /// tabs open and the guard lets through.
    #[test]
    fn every_sandbox_browser_is_configured_behind_its_proxy() {
        let internal: SocketAddr = ([127, 0, 0, 1], 8081).into();
        let (config, network) = browser_config(
            "chromium".into(),
            "/data/sandboxes".into(),
            "https://yulius.example",
            ([127, 0, 0, 1], 8080).into(),
            internal,
        );
        assert!(config.network.is_some(), "no browser connects by itself");
        let wired = format!("{network:?}");
        let welcome = config.new_tab_url.as_deref().unwrap_or_default();
        assert_eq!(
            welcome,
            "http://127.0.0.1:8081/browser/welcome?sandbox={sandbox}"
        );
        for path in ["/browser/welcome?", "/browser/welcome/ports?"] {
            assert!(wired.contains(path), "{wired}");
            assert!(
                !config
                    .deny
                    .denies(&format!("http://127.0.0.1:8081{path}sandbox=s1")),
                "the guard lets {path} through"
            );
        }
        assert!(wired.contains("127.0.0.1:8081"), "{wired}");
        assert!(
            wired.contains("listeners: [127.0.0.1:8080]"),
            "the public listener is none of a browser's: {wired}"
        );
        assert!(wired.contains("bound: false"), "{wired}");
        assert!(config.deny.denies("http://127.0.0.1:8081/internal/version"));
    }

    /// SPEC-325 UPL-001: a 1 GB screen recording uploads on a default instance. Read from the
    /// argument's definition, not by parsing: parsing reads the environment (`YULIUS_CI` and
    /// the rest), which a CI job sets.
    #[test]
    fn the_default_upload_limit_is_one_gibibyte() -> Result<(), Box<dyn std::error::Error>> {
        let command = Serve::command();
        let arg = command
            .get_arguments()
            .find(|arg| arg.get_id() == "upload_max_mb")
            .ok_or("no upload_max_mb argument")?;
        assert_eq!(arg.get_default_values(), ["1024"]);
        assert_eq!(
            yulius_app::uploads::DEFAULT_UPLOAD_MAX_BYTES,
            1024 * 1024 * 1024
        );
        // Only this argument, given a value: no other argument and no environment is read.
        let only = |value: &str| {
            clap::Command::new("serve")
                .arg(arg.clone())
                .try_get_matches_from(["serve", "--upload-max-mb", value])
        };
        assert!(only("1024").is_ok());
        assert!(only("1025").is_err());
        Ok(())
    }

    /// The arguments as `yulius serve <given>` reads them, without the environment (a CI job
    /// sets `YULIUS_CI` and more).
    fn parsed(given: &[&str]) -> Result<ServeArgs, Box<dyn std::error::Error>> {
        use clap::FromArgMatches as _;
        let command = Serve::command().mut_args(|arg| arg.env(clap::builder::Resettable::Reset));
        let matches = command.try_get_matches_from([&["serve"], given].concat())?;
        Ok(Serve::from_arg_matches(&matches)?.args)
    }

    /// SPEC-629 RBL-001: each harness's rebalance threshold reads its own variable, is 95 by
    /// default, and one outside 50–98 is refused, naming the argument.
    #[test]
    fn each_harness_has_a_rebalance_threshold_of_50_to_98() -> Result<(), Box<dyn std::error::Error>>
    {
        let command = Serve::command();
        for (id, env) in [
            (
                "rebalance_percent_claude_code",
                "YULIUS_REBALANCE_PERCENT_CLAUDE_CODE",
            ),
            ("rebalance_percent_codex", "YULIUS_REBALANCE_PERCENT_CODEX"),
            (
                "rebalance_percent_antigravity",
                "YULIUS_REBALANCE_PERCENT_ANTIGRAVITY",
            ),
        ] {
            let arg = command
                .get_arguments()
                .find(|arg| arg.get_id() == id)
                .ok_or_else(|| format!("no {id} argument"))?;
            assert_eq!(arg.get_env().and_then(|e| e.to_str()), Some(env));
            assert_eq!(arg.get_default_values(), ["95"]);
        }
        let args = parsed(&["--rebalance-percent-codex", "90"])?;
        assert_eq!(
            (
                args.rebalance_percent_codex,
                args.rebalance_percent_claude_code
            ),
            (90, 95)
        );
        for refused in ["49", "99"] {
            let Err(err) = parsed(&["--rebalance-percent-codex", refused]) else {
                return Err(format!("{refused} was accepted").into());
            };
            assert!(
                err.to_string().contains("--rebalance-percent-codex"),
                "{err}"
            );
        }
        assert!(parsed(&["--rebalance-percent-antigravity", "50"]).is_ok());
        assert!(parsed(&["--rebalance-percent-antigravity", "98"]).is_ok());
        Ok(())
    }

    /// SPEC-459 HSL-001: a limit the unit does not name is left to the host's size, so none of
    /// the six has a default of its own, and each reads the variable the Settings page names.
    #[test]
    fn a_limit_the_unit_does_not_name_is_left_to_the_host() -> Result<(), Box<dyn std::error::Error>>
    {
        let command = Serve::command();
        for limit in Limit::ALL {
            let arg = command
                .get_arguments()
                .find(|arg| arg.get_env().is_some_and(|env| env == limit.env()))
                .ok_or_else(|| format!("no argument reads {}", limit.env()))?;
            assert!(
                arg.get_default_values().is_empty(),
                "{} has a fixed default",
                limit.env()
            );
        }
        assert!(unit_limits(&parsed(&[])?).is_empty());
        Ok(())
    }

    #[test]
    fn the_units_numbers_are_its_pins() -> Result<(), Box<dyn std::error::Error>> {
        let args = parsed(&[
            "--max-live-sessions",
            "8",
            "--sandbox-memory-gb",
            "38",
            "--sandbox-disk-gb",
            "300",
        ])?;
        assert_eq!(
            unit_limits(&args),
            UnitLimits::from([
                (Limit::Sessions, 8),
                (Limit::SandboxMemory, 38),
                (Limit::SandboxDisk, 300),
            ])
        );
        let args = parsed(&[
            "--ci-max-jobs",
            "12",
            "--ci-lanes",
            "4",
            "--cd-run-disk-gb",
            "50",
        ])?;
        assert_eq!(
            unit_limits(&args),
            UnitLimits::from([
                (Limit::CiJobs, 12),
                (Limit::CiLanes, 4),
                (Limit::CdRunDisk, 50),
            ])
        );
        assert!(parsed(&["--ci-max-jobs", "65"]).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn internal_listener_reports_bound_and_connected_addresses() -> std::io::Result<()> {
        use axum::serve::Listener as _;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let bound = listener.local_addr()?;
        let mut internal = InternalListener(listener);
        assert_eq!(internal.local_addr()?, bound);
        let client = TcpStream::connect(bound).await?;
        let (accepted, peer) = internal.accept().await;
        assert_eq!(peer, client.local_addr()?);
        assert_eq!(accepted.0.local_addr()?, bound);
        Ok(())
    }

    #[tokio::test]
    async fn accepted_connections_send_small_writes_at_once()
    -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let client = TcpStream::connect(address).await?;
        let (mut accepted, _) = listener.accept().await?;
        assert!(!accepted.nodelay()?, "Nagle is on by default");
        no_delay(&mut accepted);
        assert!(accepted.nodelay()?);
        drop(client);
        Ok(())
    }
}
