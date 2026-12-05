//! One running sandbox browser: tab registry, per-tab sessions, video or screencast, input and
//! the agent tool functions (SPEC-001 BRW-001..008, SPEC-002 ADR-15).
//!
//! Users (viewer WebSocket) and agents (MCP tools) act on the same tabs. With a virtual display
//! the browser is headful: users get its video and their input is real (XTest) on the display,
//! which shows one tab at a time (the active tab); agents use CDP. Without one (headless) users
//! get JPEG frames and CDP input. All operations are bounded by the CDP call timeout; input
//! events are serialized per browser so their order is preserved.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{debug, warn};
use yulius_contracts::browser::{
    ACTION_REASON_MAX_BYTES, ActionRequest, CLIPBOARD_MAX_BYTES, ClickParams, ClickResult,
    ClickTarget, KeyEventKind, MODIFIER_ALT, MODIFIER_CTRL, MODIFIER_META, MODIFIER_SHIFT,
    MouseButton, MouseEventKind, NavigateParams, NavigationResult, OpenParams,
    SCREENSHOT_MAX_BASE64_BYTES, SNAPSHOT_MAX_BYTES, ScreenshotParams, ScreenshotResult,
    SnapshotParams, SnapshotResult, TabId, TabInfo, TabsResult, TypeParams, TypeResult,
    ViewerClientMsg,
};
use yulius_domain::ids::{SandboxId, TaskId};
use zeroize::Zeroizing;

use crate::cdp::{CdpClient, CdpConfig, CdpEvent, FrameSink, ScreencastFrame, wait_closed};
use crate::display::{PasteOutcome, VirtualDisplay};
use crate::error::{BrowserError, CdpError};
use crate::keys::{self, DisplayKey, SHIFT_KEYCODES};
use crate::process::{StopTimeouts, Supervised};
use crate::snapshot;
use crate::url_policy::{UrlDenyList, UrlRefused, normalize_url};
use crate::video::{VideoSubscription, VideoUnavailable};
use crate::wheel::{WheelDispatcher, WheelEvent};

mod input;
mod policy_probe;
mod secret_guard;

use input::*;
pub use input::{KeyInput, MouseInput, PasteDelivery};
use policy_probe::*;
use secret_guard::*;
pub use secret_guard::{PageRule, SecretCheck, SecretMemory};

/// Smallest accepted viewport edge in CSS pixels.
pub const VIEWPORT_MIN: u32 = 64;
/// Largest accepted viewport edge in CSS pixels.
pub const VIEWPORT_MAX: u32 = 4096;
/// Unsubscribe notifications queued for the event task.
const CONTROL_QUEUE: usize = 64;
/// Browser events buffered per subscriber.
const EVENT_QUEUE: usize = 64;
/// Reads the user's selection in the shown tab (the focused text field's, or the page's).
const SELECTION_EXPRESSION: &str = "(() => {
  let doc = document;
  let active = doc.activeElement;
  try { while (active && active.tagName === 'IFRAME' && active.contentDocument) { doc = active.contentDocument; active = doc.activeElement; } } catch (_) {}
  const field = active && (active.tagName === 'TEXTAREA' || (active.tagName === 'INPUT' && /^(text|search|url|tel|email|number)$/i.test(active.type)));
  if (field && typeof active.selectionStart === 'number') return active.value.slice(active.selectionStart, active.selectionEnd);
  const selection = doc.getSelection ? doc.getSelection() : null;
  return selection ? String(selection) : '';
})()";

const CENTER_FUNCTION: &str = "function (selector) {
  const element = this.querySelector(selector);
  if (!element) return { found: false };
  element.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  const r = element.getBoundingClientRect();
  return { found: true, x: r.left + r.width / 2, y: r.top + r.height / 2, width: r.width, height: r.height };
}";

const FOCUS_FUNCTION: &str = "function (selector) {
  const element = this.querySelector(selector);
  if (!element) return { found: false };
  element.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  element.focus();
  return { found: true };
}";

const TEXT_FALLBACK_EXPRESSION: &str =
    "(document.body ? document.body.innerText : '').slice(0, 70000)";

/// Screencast parameters (`Page.startScreencast`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreencastConfig {
    /// JPEG quality 0–100.
    pub quality: u8,
    /// Deliver every n-th frame.
    pub every_nth_frame: u32,
    /// Frames buffered per subscriber before the oldest are dropped.
    pub frame_buffer: usize,
}

impl Default for ScreencastConfig {
    fn default() -> Self {
        Self {
            quality: 60,
            every_nth_frame: 1,
            frame_buffer: 4,
        }
    }
}

/// Settings of one browser instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstanceConfig {
    /// Initial viewport (width, height) in CSS pixels.
    pub viewport: (u32, u32),
    /// CDP connection limits.
    pub cdp: CdpConfig,
    /// Screencast parameters.
    pub screencast: ScreencastConfig,
    /// Maximum open tabs; `open` beyond it fails with [`BrowserError::TooManyTabs`].
    pub max_tabs: usize,
    /// How long tools wait for `Page.loadEventFired` before returning `loaded: false`.
    pub load_timeout: Duration,
}

impl Default for InstanceConfig {
    fn default() -> Self {
        Self {
            viewport: (1280, 800),
            cdp: CdpConfig::default(),
            screencast: ScreencastConfig::default(),
            max_tabs: 32,
            load_timeout: Duration::from_secs(15),
        }
    }
}

/// One encoding attempt of [`BrowserInstance::tool_screenshot_within`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenshotStep {
    /// JPEG quality; `None` means PNG.
    pub quality: Option<u8>,
    /// Scale of the viewport (1.0 = full size).
    pub scale: f64,
}

/// Attempts of [`BrowserInstance::tool_screenshot_within`], largest first.
pub const BOUNDED_SCREENSHOT_STEPS: [ScreenshotStep; 7] = [
    ScreenshotStep {
        quality: None,
        scale: 1.0,
    },
    ScreenshotStep {
        quality: Some(80),
        scale: 1.0,
    },
    ScreenshotStep {
        quality: Some(60),
        scale: 1.0,
    },
    ScreenshotStep {
        quality: Some(50),
        scale: 0.75,
    },
    ScreenshotStep {
        quality: Some(45),
        scale: 0.5,
    },
    ScreenshotStep {
        quality: Some(40),
        scale: 0.35,
    },
    ScreenshotStep {
        quality: Some(30),
        scale: 0.25,
    },
];

/// A screenshot that fits a byte budget, with the encoding that made it fit.
#[derive(Debug, Clone, PartialEq)]
pub struct BoundedScreenshot {
    /// The image (`image/png` or `image/jpeg`).
    pub result: ScreenshotResult,
    /// JPEG quality used; `None` for PNG.
    pub quality: Option<u8>,
    /// Scale of the image relative to the viewport (1.0 = CSS pixels).
    pub scale: f64,
    /// Viewport (width, height) in CSS pixels when captured.
    pub viewport: (u32, u32),
}

/// Notifications for the server (viewer messages and the UI event stream).
#[derive(Debug, Clone, PartialEq)]
pub enum BrowserEvent {
    /// An agent asked the user to act in a tab (`browser.action_requested`).
    ActionRequested {
        /// Tab needing the user.
        tab_id: TabId,
        /// Reason shown to the user.
        reason: String,
        /// Requesting task.
        task_id: Option<String>,
    },
    /// A pending user-action request was cleared (explicitly or because the tab closed).
    ActionCleared {
        /// The tab.
        tab_id: TabId,
    },
    /// The DevTools connection closed (browser exited or crashed); the next
    /// [`crate::BrowserManager::ensure`] restarts it.
    Disconnected,
    /// An agent acted in a tab (shown to viewers as the agent's cursor, BRW-007).
    AgentActivity {
        /// The tab.
        tab_id: TabId,
        /// Position in CSS pixels, when the action has one.
        x: Option<f64>,
        /// Position in CSS pixels, when the action has one.
        y: Option<f64>,
        /// `click`, `type`, `open` or `navigate`.
        action: String,
        /// Who acted (e.g. `#12 Claude Code`).
        label: String,
    },
    /// The viewport of all tabs changed (viewers scale the page to it).
    Viewport {
        /// Width in CSS pixels.
        width: u32,
        /// Height in CSS pixels.
        height: u32,
    },
}

/// Screencast frames of one tab. Dropping it unsubscribes; the screencast stops when the last
/// subscriber of a tab is gone.
#[derive(Debug)]
pub struct FrameSubscription {
    tab: TabId,
    first: Option<ScreencastFrame>,
    receiver: Option<broadcast::Receiver<ScreencastFrame>>,
    dropped: u64,
    control: mpsc::Sender<TabId>,
}

impl FrameSubscription {
    /// The subscribed tab.
    #[must_use]
    pub fn tab_id(&self) -> &TabId {
        &self.tab
    }

    /// The next frame (the tab's latest frame first); `None` once the tab or browser closed.
    /// Frames a slow consumer missed are skipped and counted in [`Self::frames_dropped`].
    pub async fn recv(&mut self) -> Option<ScreencastFrame> {
        if let Some(frame) = self.first.take() {
            return Some(frame);
        }
        let receiver = self.receiver.as_mut()?;
        loop {
            match receiver.recv().await {
                Ok(frame) => return Some(frame),
                Err(broadcast::error::RecvError::Lagged(skipped)) => self.dropped += skipped,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    /// A buffered frame without waiting, if any.
    pub fn try_recv(&mut self) -> Option<ScreencastFrame> {
        if let Some(frame) = self.first.take() {
            return Some(frame);
        }
        let receiver = self.receiver.as_mut()?;
        loop {
            match receiver.try_recv() {
                Ok(frame) => return Some(frame),
                Err(broadcast::error::TryRecvError::Lagged(skipped)) => self.dropped += skipped,
                Err(_) => return None,
            }
        }
    }

    /// Frames skipped because this subscriber lagged.
    #[must_use]
    pub fn frames_dropped(&self) -> u64 {
        self.dropped
    }
}

impl Drop for FrameSubscription {
    fn drop(&mut self) {
        drop(self.receiver.take());
        // Best effort: a full queue only delays stopping until the next notification.
        let _ = self.control.try_send(self.tab.clone());
    }
}

struct TabEntry {
    id: TabId,
    title: String,
    url: String,
}

struct Screencast {
    session: String,
    sink: Arc<FrameSink>,
}

struct State {
    tabs: Vec<TabEntry>,
    active: Option<TabId>,
    sessions: HashMap<TabId, String>,
    actions: HashMap<TabId, ActionRequest>,
    screencasts: HashMap<TabId, Screencast>,
    viewport: (u32, u32),
    pointer: Pointer,
    /// Where frames are going (SPEC-483 E9).
    leaving: Leaving,
    /// The policy probe's own tabs (ADR-0318), by the ids Chrome gave them: never listed.
    probe_tabs: HashSet<TabId>,
    /// A policy probe asked Chrome for its tab and has no id for it yet: what is announced
    /// meanwhile of a page no page opened (the probe's own tab is one, however Chrome first
    /// names it) waits here until the id says whether it is the probe's.
    probing: bool,
    probe_held: Vec<CdpEvent>,
}

impl State {
    fn has(&self, tab: &TabId) -> bool {
        self.tabs.iter().any(|entry| &entry.id == tab)
    }

    fn upsert(&mut self, id: TabId, title: String, url: String) {
        if let Some(entry) = self.tabs.iter_mut().find(|entry| entry.id == id) {
            entry.title = title;
            entry.url = url;
        } else {
            if self.active.is_none() {
                self.active = Some(id.clone());
            }
            self.tabs.push(TabEntry { id, title, url });
        }
    }

    /// Removes a tab and everything attached to it; returns its session and whether a
    /// user-action request was pending.
    fn remove(&mut self, tab: &TabId) -> (Option<String>, bool) {
        self.tabs.retain(|entry| &entry.id != tab);
        let had_action = self.actions.remove(tab).is_some();
        self.screencasts.remove(tab);
        let session = self.sessions.remove(tab);
        if self.active.as_ref() == Some(tab) {
            self.active = self.tabs.last().map(|entry| entry.id.clone());
        }
        (session, had_action)
    }

    fn info(&self, entry: &TabEntry) -> TabInfo {
        TabInfo {
            id: entry.id.clone(),
            title: entry.title.clone(),
            url: entry.url.clone(),
            active: self.active.as_ref() == Some(&entry.id),
            action_requested: self.actions.get(&entry.id).cloned(),
        }
    }

    fn infos(&self) -> Vec<TabInfo> {
        self.tabs.iter().map(|entry| self.info(entry)).collect()
    }
}

/// A running (or attached) Chromium shared by a sandbox's users and agents.
pub struct BrowserInstance {
    sandbox: SandboxId,
    cdp: CdpClient,
    /// Viewers' wheel input, coalesced so it never queues up behind Chrome (F 2026-10-10).
    wheel: WheelDispatcher,
    config: InstanceConfig,
    state: Mutex<State>,
    /// Secrets typed into this sandbox's browsers (SPEC-450).
    secrets: SecretMemory,
    tabs_tx: watch::Sender<Vec<TabInfo>>,
    events_tx: broadcast::Sender<BrowserEvent>,
    control_tx: mpsc::Sender<TabId>,
    session_lock: tokio::sync::Mutex<()>,
    screencast_lock: tokio::sync::Mutex<()>,
    open_lock: tokio::sync::Mutex<()>,
    input_lock: tokio::sync::Mutex<()>,
    last_used: Mutex<Instant>,
    process: OnceLock<Arc<Supervised>>,
    /// What keeps the browser's way out open (its proxy, ADR-0321); let go when it ended.
    network: Mutex<Option<Box<dyn std::any::Any + Send + Sync>>>,
    event_task: Mutex<Option<JoinHandle<()>>>,
    /// The virtual display the browser runs on (headful), when it has one.
    display: Option<Arc<VirtualDisplay>>,
    keyboard: Mutex<Keyboard>,
    /// Address of new and blank tabs (the Yulius welcome page, BRW-006).
    new_tab_url: Mutex<Option<String>>,
    /// Addresses this browser never loads: Yulius itself (BRW-008).
    deny: Mutex<UrlDenyList>,
    /// Whether the host's managed policy is in force in this browser, as it last answered
    /// (ADR-0318).
    policy: Mutex<PolicyCheck>,
    /// One probe at a time.
    policy_lock: tokio::sync::Mutex<()>,
    /// An agent's click or key reached this browser on its display while the host's policy was
    /// not known to be in force: a native file chooser it opened may still be there, and the
    /// policy closes no window. Viewers' input stays off until the browser restarts (a new
    /// instance; SPEC-493 DEF-002).
    chooser_may_be_open: std::sync::atomic::AtomicBool,
}

impl std::fmt::Debug for BrowserInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserInstance")
            .field("sandbox", &self.sandbox)
            .field("cdp", &self.cdp)
            .field("pid", &self.pid())
            .finish_non_exhaustive()
    }
}

impl Drop for BrowserInstance {
    fn drop(&mut self) {
        if let Some(task) = lock(&self.event_task).take() {
            task.abort();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn malformed(method: &str, detail: &str) -> BrowserError {
    BrowserError::Cdp(CdpError::Malformed {
        method: method.to_owned(),
        detail: detail.to_owned(),
    })
}

fn page_entry(info: &Value) -> Option<(TabId, String, String)> {
    if info.get("type").and_then(Value::as_str) != Some("page") {
        return None;
    }
    let id = TabId::parse(info.get("targetId").and_then(Value::as_str)?).ok()?;
    let text = |name: &str| {
        info.get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    Some((id, text("title"), text("url")))
}

/// Whether an address is a page of Chrome itself: a target created at one is no tab for
/// viewers and tools (Chrome 157 reports its address bar's popup,
/// `chrome://omnibox-popup.top-chrome/`, as a page). Nobody navigates to such an address
/// through Yulius either ([`normalize_url`]).
fn chromes_own(url: &str) -> bool {
    url.starts_with("chrome://") || url.starts_with("chrome-untrusted://")
}

fn metrics(width: u32, height: u32) -> Value {
    json!({"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false})
}

fn exception_text(details: &Value) -> String {
    let text = details
        .get("exception")
        .and_then(|e| e.get("description"))
        .and_then(Value::as_str)
        .or_else(|| details.get("text").and_then(Value::as_str))
        .unwrap_or("exception");
    text.chars().take(300).collect()
}

async fn wait_for_load(
    events: &mut broadcast::Receiver<CdpEvent>,
    session: &str,
    timeout: Duration,
) -> bool {
    let waiting = async {
        loop {
            match events.recv().await {
                Ok(event)
                    if event.method == "Page.loadEventFired"
                        && event.session_id.as_deref() == Some(session) =>
                {
                    return true;
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return false,
            }
        }
    };
    tokio::time::timeout(timeout, waiting)
        .await
        .unwrap_or(false)
}

impl BrowserInstance {
    /// Attaches to a DevTools WebSocket without owning a process (tests, externally managed
    /// browsers). [`crate::BrowserManager::ensure`] attaches over the browser's pipe instead.
    ///
    /// # Errors
    /// CDP connection or target discovery failures.
    pub async fn attach(
        sandbox: SandboxId,
        ws_url: &str,
        config: InstanceConfig,
    ) -> Result<Arc<Self>, BrowserError> {
        let cdp = CdpClient::connect(ws_url, config.cdp).await?;
        Self::attach_on(sandbox, cdp, config, None, SecretMemory::default()).await
    }

    /// Attaches over a connected client to a browser running on `display` (the instance owns
    /// the display and stops it after the browser; the launcher owns cleanup on failure), with what
    /// the sandbox's earlier browsers remember about typed secrets.
    pub(crate) async fn attach_on(
        sandbox: SandboxId,
        cdp: CdpClient,
        config: InstanceConfig,
        display: Option<Arc<VirtualDisplay>>,
        secrets: SecretMemory,
    ) -> Result<Arc<Self>, BrowserError> {
        secrets.restart();
        let viewport = match &display {
            Some(display) => display.config().css_size(display.size()),
            None => config.viewport,
        };
        let events = cdp.subscribe_events();
        cdp.call("Target.setDiscoverTargets", json!({"discover": true}))
            .await?;
        let (control_tx, control_rx) = mpsc::channel(CONTROL_QUEUE);
        let (events_tx, _) = broadcast::channel(EVENT_QUEUE);
        let closed = cdp.close_signal();
        let wheel = WheelDispatcher::new(cdp.clone());
        let instance = Arc::new(Self {
            sandbox,
            cdp,
            wheel,
            config,
            state: Mutex::new(State {
                tabs: Vec::new(),
                active: None,
                sessions: HashMap::new(),
                actions: HashMap::new(),
                screencasts: HashMap::new(),
                viewport,
                pointer: Pointer::default(),
                leaving: Leaving::default(),
                probe_tabs: HashSet::new(),
                probing: false,
                probe_held: Vec::new(),
            }),
            tabs_tx: watch::channel(Vec::new()).0,
            events_tx,
            control_tx,
            session_lock: tokio::sync::Mutex::new(()),
            screencast_lock: tokio::sync::Mutex::new(()),
            open_lock: tokio::sync::Mutex::new(()),
            input_lock: tokio::sync::Mutex::new(()),
            last_used: Mutex::new(Instant::now()),
            process: OnceLock::new(),
            network: Mutex::new(None),
            event_task: Mutex::new(None),
            display,
            keyboard: Mutex::new(Keyboard::default()),
            secrets,
            new_tab_url: Mutex::new(None),
            deny: Mutex::new(UrlDenyList::default()),
            policy: Mutex::new(PolicyCheck::default()),
            policy_lock: tokio::sync::Mutex::new(()),
            chooser_may_be_open: std::sync::atomic::AtomicBool::new(false),
        });
        instance.resync().await?;
        let task = tokio::spawn(event_loop(
            Arc::downgrade(&instance),
            events,
            control_rx,
            closed,
        ));
        *lock(&instance.event_task) = Some(task);
        Ok(instance)
    }

    pub(crate) fn set_process(&self, process: Arc<Supervised>) {
        if let Err(process) = self.process.set(process) {
            warn!(
                pid = process.pid(),
                "browser instance already owns a process"
            );
        }
    }

    /// Keeps `hold` (what serves the browser's proxy) until the browser is terminated.
    pub(crate) fn hold_network(&self, hold: Box<dyn std::any::Any + Send + Sync>) {
        *lock(&self.network) = Some(hold);
    }

    /// The owning sandbox.
    #[must_use]
    pub fn sandbox(&self) -> &SandboxId {
        &self.sandbox
    }

    /// The underlying CDP client, for in-process callers needing methods this adapter does not
    /// wrap. Nothing outside Yulius can reach the browser's DevTools (ADR-0191).
    #[must_use]
    pub fn cdp(&self) -> &CdpClient {
        &self.cdp
    }

    /// Chromium's process id when this instance owns the process.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.process.get().map(|process| process.pid())
    }

    /// Whether the DevTools connection is open and the owned process (and display, if any)
    /// runs.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        !self.cdp.is_closed()
            && self.process.get().is_none_or(|p| !p.has_exited())
            && self.display.as_deref().is_none_or(VirtualDisplay::is_alive)
    }

    /// The virtual display, when the browser runs on one.
    #[must_use]
    pub fn display(&self) -> Option<&VirtualDisplay> {
        self.display.as_deref()
    }

    /// Resolves when the connection closes or the owned process exits (crash detection).
    pub async fn wait_disconnected(&self) {
        let process_exit = async {
            match self.process.get() {
                Some(process) => process.exited().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = self.cdp.closed() => {}
            () = process_exit => {}
        }
    }

    /// Records activity (resets the idle timer).
    pub fn touch(&self) {
        *lock(&self.last_used) = Instant::now();
    }

    /// Last recorded activity.
    #[must_use]
    pub fn last_used(&self) -> Instant {
        *lock(&self.last_used)
    }

    /// Live viewers' streams: screencast subscribers across tabs plus video subscribers
    /// (viewers watching keep the browser busy).
    #[must_use]
    pub fn frame_subscribers(&self) -> usize {
        let video = self
            .display
            .as_ref()
            .map_or(0, |display| display.video().subscribers());
        lock(&self.state)
            .screencasts
            .values()
            .map(|cast| cast.sink.receiver_count())
            .sum::<usize>()
            + video
    }

    /// Current tabs in creation order.
    #[must_use]
    pub fn tabs(&self) -> Vec<TabInfo> {
        self.touch();
        lock(&self.state).infos()
    }

    /// The tab list, updated after every change (viewers send it as `{"type":"tabs"}`).
    #[must_use]
    pub fn subscribe_tabs(&self) -> watch::Receiver<Vec<TabInfo>> {
        self.tabs_tx.subscribe()
    }

    /// User-action and connection events.
    #[must_use]
    pub fn subscribe_events(&self) -> broadcast::Receiver<BrowserEvent> {
        self.events_tx.subscribe()
    }

    fn publish(&self) {
        let infos = lock(&self.state).infos();
        self.tabs_tx.send_replace(infos);
    }

    fn tab_info(&self, tab: &TabId) -> Result<TabInfo, BrowserError> {
        let state = lock(&self.state);
        state
            .tabs
            .iter()
            .find(|entry| &entry.id == tab)
            .map(|entry| state.info(entry))
            .ok_or_else(|| BrowserError::TabNotFound(tab.clone()))
    }

    fn require_tab(&self, tab: &TabId) -> Result<(), BrowserError> {
        if lock(&self.state).has(tab) {
            Ok(())
        } else {
            Err(BrowserError::TabNotFound(tab.clone()))
        }
    }

    async fn resync(&self) -> Result<(), BrowserError> {
        let result = self.cdp.call("Target.getTargets", json!({})).await?;
        let pages: Vec<_> = result
            .get("targetInfos")
            .and_then(Value::as_array)
            .map(|infos| infos.iter().filter_map(page_entry).collect())
            .unwrap_or_default();
        let mut gone_sessions = Vec::new();
        {
            let mut state = lock(&self.state);
            // The probe's own tabs and pages of Chrome's that are no tabs yet stay unlisted.
            let pages: Vec<_> = pages
                .into_iter()
                .filter(|(id, _, url)| {
                    !state.probe_tabs.contains(id) && (state.has(id) || !chromes_own(url))
                })
                .collect();
            let gone: Vec<TabId> = state
                .tabs
                .iter()
                .filter(|entry| !pages.iter().any(|(id, _, _)| id == &entry.id))
                .map(|entry| entry.id.clone())
                .collect();
            for tab in &gone {
                gone_sessions.extend(state.remove(tab).0);
            }
            for (id, title, url) in pages {
                state.upsert(id, title, url);
            }
        }
        for session in gone_sessions {
            self.cdp.remove_frame_sink(&session);
        }
        self.publish();
        Ok(())
    }

    fn on_event(&self, event: &CdpEvent) {
        match event.method.as_str() {
            "Target.targetCreated" | "Target.targetInfoChanged" => {
                let info = event.params.get("targetInfo");
                if let Some((id, _, url)) = info.and_then(page_entry) {
                    let opened_by_a_page = info
                        .and_then(|info| info.get("openerId"))
                        .and_then(Value::as_str)
                        .is_some_and(|opener| !opener.is_empty());
                    let mut state = lock(&self.state);
                    // The policy probe's own tab, known by the id Chrome gave it (never by its
                    // address, which a page can copy), is nobody's tab.
                    if state.probe_tabs.contains(&id) {
                        return;
                    }
                    let known = state.has(&id);
                    // The probe's tab may be announced before Chrome answers with its id, under
                    // whatever address: a new page no page opened waits for the id.
                    if !known && state.probing && !opened_by_a_page {
                        state.probe_held.push(event.clone());
                        return;
                    }
                    // A page of Chrome's own never becomes a tab; a tab that went to one stays
                    // a tab (Chrome still shows it).
                    if !known && chromes_own(&url) {
                        return;
                    }
                }
                if let Some((id, title, url)) = info.and_then(page_entry) {
                    // A page a page opened (a link to a new tab, a popup) comes to the front on
                    // the display: it is the shown tab now.
                    let opened = event.method == "Target.targetCreated"
                        && self.display.is_some()
                        && info
                            .and_then(|info| info.get("openerId"))
                            .and_then(Value::as_str)
                            .is_some_and(|opener| !opener.is_empty());
                    let mut state = lock(&self.state);
                    state.upsert(id.clone(), title, url);
                    if opened {
                        state.active = Some(id);
                    }
                    drop(state);
                    self.publish();
                }
            }
            "Target.targetDestroyed" => {
                let tab = event
                    .params
                    .get("targetId")
                    .and_then(Value::as_str)
                    .and_then(|id| TabId::parse(id).ok());
                if let Some(tab) = tab {
                    {
                        let mut state = lock(&self.state);
                        state.probe_tabs.remove(&tab);
                        // A page made and closed while a probe waits is no tab afterwards.
                        state.probe_held.retain(|held| {
                            held.params
                                .get("targetInfo")
                                .and_then(page_entry)
                                .is_none_or(|(id, _, _)| id != tab)
                        });
                    }
                    self.forget_tab(&tab);
                }
            }
            "Fetch.requestPaused" if event.session_id.is_none() => self.on_request_paused(event),
            // A frame set out for another document (a clicked link, a form, a script): until
            // Chrome says it arrived or gave up, a secret's typing may land in either.
            "Page.frameStartedNavigating" | "Page.frameRequestedNavigation" => {
                let same_document = event
                    .params
                    .get("navigationType")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind.ends_with("ameDocument"));
                let elsewhere = event
                    .params
                    .get("disposition")
                    .and_then(Value::as_str)
                    .is_some_and(|tab| tab != "currentTab");
                if let (Some(session), Some(frame), Some(url), false) = (
                    event.session_id.as_deref(),
                    event.params.get("frameId").and_then(Value::as_str),
                    event.params.get("url").and_then(Value::as_str),
                    same_document || elsewhere,
                ) {
                    lock(&self.state)
                        .leaving
                        .announce(session, frame, url, Instant::now());
                }
            }
            "Page.frameNavigated" | "Page.frameStoppedLoading" | "Page.frameDetached" => {
                let frame = event
                    .params
                    .pointer("/frame/id")
                    .or_else(|| event.params.get("frameId"))
                    .and_then(Value::as_str);
                if let (Some(session), Some(frame)) = (event.session_id.as_deref(), frame) {
                    lock(&self.state).leaving.settled(session, frame);
                }
            }
            "Target.detachedFromTarget" => {
                if let Some(session) = event.params.get("sessionId").and_then(Value::as_str) {
                    {
                        let mut state = lock(&self.state);
                        state.sessions.retain(|_, s| s != session);
                        state.screencasts.retain(|_, cast| cast.session != session);
                        state.leaving.session_ended(session);
                    }
                    self.cdp.remove_frame_sink(session);
                }
            }
            _ => {}
        }
    }

    /// Re-reads a tab's title and URL. Chromium does not report every title change through
    /// `Target.targetInfoChanged`, so this runs after loads and same-document navigations.
    async fn refresh_tab(&self, tab: &TabId) {
        match self
            .cdp
            .call("Target.getTargetInfo", json!({"targetId": tab.as_str()}))
            .await
        {
            Ok(result) => {
                if let Some((id, title, url)) = result.get("targetInfo").and_then(page_entry) {
                    let mut state = lock(&self.state);
                    if state.has(&id) {
                        state.upsert(id, title, url);
                        drop(state);
                        self.publish();
                    }
                }
            }
            Err(error) => debug!(%error, "refreshing tab info failed"),
        }
    }

    async fn refresh_session_tab(&self, session: &str) {
        let tab = lock(&self.state)
            .sessions
            .iter()
            .find(|(_, s)| s.as_str() == session)
            .map(|(tab, _)| tab.clone());
        if let Some(tab) = tab {
            self.refresh_tab(&tab).await;
        }
    }

    fn forget_tab(&self, tab: &TabId) {
        let (session, had_action, existed, front) = {
            let mut state = lock(&self.state);
            let existed = state.has(tab);
            let was_active = state.active.as_ref() == Some(tab);
            let (session, had_action) = state.remove(tab);
            let front = was_active.then(|| state.active.clone()).flatten();
            (session, had_action, existed, front)
        };
        // The display shows the active tab: bring the new one to the front so what Chrome shows
        // and what the panel says agree.
        if let (Some(front), true) = (front, self.display.is_some()) {
            let cdp = self.cdp.clone();
            tokio::spawn(async move {
                if let Err(error) = cdp
                    .call("Target.activateTarget", json!({"targetId": front.as_str()}))
                    .await
                {
                    debug!(%error, "showing the next tab failed");
                }
            });
        }
        if let Some(session) = session {
            self.cdp.remove_frame_sink(&session);
        }
        if had_action {
            let _ = self.events_tx.send(BrowserEvent::ActionCleared {
                tab_id: tab.clone(),
            });
        }
        if existed {
            self.publish();
        }
    }

    fn on_disconnected(&self) {
        {
            let mut state = lock(&self.state);
            state.screencasts.clear();
            state.sessions.clear();
        }
        let _ = self.events_tx.send(BrowserEvent::Disconnected);
    }

    async fn session(&self, tab: &TabId) -> Result<String, BrowserError> {
        if let Some(session) = self.cached_session(tab)? {
            return Ok(session);
        }
        let _guard = self.session_lock.lock().await;
        if let Some(session) = self.cached_session(tab)? {
            return Ok(session);
        }
        let attached = self
            .cdp
            .call(
                "Target.attachToTarget",
                json!({"targetId": tab.as_str(), "flatten": true}),
            )
            .await?;
        let session = attached
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| malformed("Target.attachToTarget", "missing sessionId"))?
            .to_owned();
        self.cdp
            .call_session(&session, "Page.enable", json!({}))
            .await?;
        let (width, height) = lock(&self.state).viewport;
        // On a display the window has the viewport's size: no emulation (a page could tell).
        if self.display.is_none() {
            self.cdp
                .call_session(
                    &session,
                    "Emulation.setDeviceMetricsOverride",
                    metrics(width, height),
                )
                .await?;
        }
        let latest = {
            let mut state = lock(&self.state);
            if !state.has(tab) {
                return Err(BrowserError::TabNotFound(tab.clone()));
            }
            state.sessions.insert(tab.clone(), session.clone());
            state.viewport
        };
        // A viewport set while this tab was attaching did not reach it (it was not in the
        // sessions yet): apply the newest one.
        if latest != (width, height) && self.display.is_none() {
            self.cdp
                .call_session(
                    &session,
                    "Emulation.setDeviceMetricsOverride",
                    metrics(latest.0, latest.1),
                )
                .await?;
        }
        Ok(session)
    }

    fn cached_session(&self, tab: &TabId) -> Result<Option<String>, BrowserError> {
        let state = lock(&self.state);
        if state.has(tab) {
            Ok(state.sessions.get(tab).cloned())
        } else {
            Err(BrowserError::TabNotFound(tab.clone()))
        }
    }

    async fn create_tab(&self, url: &str) -> Result<TabId, BrowserError> {
        let _guard = self.open_lock.lock().await;
        let open = lock(&self.state).tabs.len();
        if open >= self.config.max_tabs {
            return Err(BrowserError::TooManyTabs(self.config.max_tabs));
        }
        let created = self
            .cdp
            .call("Target.createTarget", json!({"url": url}))
            .await?;
        let tab = created
            .get("targetId")
            .and_then(Value::as_str)
            .and_then(|id| TabId::parse(id).ok())
            .ok_or_else(|| malformed("Target.createTarget", "missing or invalid targetId"))?;
        {
            let mut state = lock(&self.state);
            if !state.has(&tab) {
                state.upsert(tab.clone(), String::new(), url.to_owned());
            }
            state.active = Some(tab.clone());
        }
        self.publish();
        Ok(tab)
    }

    /// Opens a new tab at an address; it becomes the active tab. Returns without waiting for
    /// the page to load.
    ///
    /// # Errors
    /// [`BrowserError::UrlRefused`], [`BrowserError::TooManyTabs`] or CDP failures.
    pub async fn open(&self, url: &str) -> Result<TabId, BrowserError> {
        self.touch();
        // An empty address opens the welcome page (BRW-006), when one is configured.
        let welcome = lock(&self.new_tab_url).clone();
        let url = match welcome {
            Some(welcome) if url.trim().is_empty() => welcome,
            _ => normalize_url(url)?,
        };
        self.check_allowed(&url)?;
        self.create_tab(&url).await
    }

    async fn navigate_session(
        &self,
        tab: &TabId,
        session: &str,
        url: &str,
    ) -> Result<(), BrowserError> {
        // Never under a secret being typed, or between a screenshot's look and its capture:
        // those hold this lock from their look at the page to their end (SPEC-483 E3).
        let _input = self.input_lock.lock().await;
        let result = self
            .cdp
            .call_session(session, "Page.navigate", json!({"url": url}))
            .await?;
        if let Some(error) = result
            .get("errorText")
            .and_then(Value::as_str)
            .filter(|error| !error.is_empty())
        {
            return Err(BrowserError::NavigationFailed(error.to_owned()));
        }
        let mut state = lock(&self.state);
        if let Some(entry) = state.tabs.iter_mut().find(|entry| &entry.id == tab) {
            url.clone_into(&mut entry.url);
        }
        drop(state);
        self.publish();
        Ok(())
    }

    /// Navigates a tab without waiting for the load event.
    ///
    /// # Errors
    /// [`BrowserError::UrlRefused`], [`BrowserError::TabNotFound`],
    /// [`BrowserError::NavigationFailed`] or CDP failures.
    pub async fn navigate(&self, tab: &TabId, url: &str) -> Result<(), BrowserError> {
        self.touch();
        let url = normalize_url(url)?;
        self.check_allowed(&url)?;
        let session = self.session(tab).await?;
        self.navigate_session(tab, &session, &url).await
    }

    /// Makes a tab the active tab and brings it to the front.
    ///
    /// # Errors
    /// [`BrowserError::TabNotFound`] or CDP failures.
    pub async fn activate(&self, tab: &TabId) -> Result<(), BrowserError> {
        self.touch();
        self.require_tab(tab)?;
        self.cdp
            .call("Target.activateTarget", json!({"targetId": tab.as_str()}))
            .await?;
        lock(&self.state).active = Some(tab.clone());
        self.publish();
        Ok(())
    }

    /// Closes a tab (its pending user-action request and screencast end with it).
    ///
    /// # Errors
    /// [`BrowserError::TabNotFound`] or CDP failures.
    pub async fn close(&self, tab: &TabId) -> Result<(), BrowserError> {
        self.touch();
        self.require_tab(tab)?;
        self.cdp
            .call("Target.closeTarget", json!({"targetId": tab.as_str()}))
            .await?;
        self.forget_tab(tab);
        Ok(())
    }

    /// Moves `delta` entries through a tab's history (back is -1); beyond its ends nothing
    /// happens. An entry that is Yulius itself is refused like any navigation (BRW-008).
    ///
    /// # Errors
    /// [`BrowserError::UrlRefused`], [`BrowserError::TabNotFound`] or CDP failures.
    pub async fn history(&self, tab: &TabId, delta: i32) -> Result<(), BrowserError> {
        self.touch();
        let session = self.session(tab).await?;
        let history = self
            .cdp
            .call_session(&session, "Page.getNavigationHistory", json!({}))
            .await?;
        let current = history
            .get("currentIndex")
            .and_then(Value::as_i64)
            .ok_or_else(|| malformed("Page.getNavigationHistory", "missing currentIndex"))?;
        let entries = history
            .get("entries")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let target = current + i64::from(delta.clamp(-100, 100));
        let Some(entry) = usize::try_from(target)
            .ok()
            .and_then(|index| entries.get(index))
        else {
            return Ok(());
        };
        if let Some(url) = entry.get("url").and_then(Value::as_str) {
            self.check_allowed(url)?;
        }
        let id = entry
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| malformed("Page.getNavigationHistory", "entry without id"))?;
        // As every navigation of Yulius's: never under a secret being typed.
        let _input = self.input_lock.lock().await;
        self.cdp
            .call_session(
                &session,
                "Page.navigateToHistoryEntry",
                json!({"entryId": id}),
            )
            .await?;
        Ok(())
    }

    /// Reloads a tab.
    ///
    /// # Errors
    /// [`BrowserError::TabNotFound`] or CDP failures.
    pub async fn reload(&self, tab: &TabId) -> Result<(), BrowserError> {
        self.touch();
        let session = self.session(tab).await?;
        // As every navigation of Yulius's: never under a secret being typed.
        let _input = self.input_lock.lock().await;
        self.cdp
            .call_session(&session, "Page.reload", json!({}))
            .await?;
        Ok(())
    }

    fn screencast_params(&self, width: u32, height: u32) -> Value {
        let cast = self.config.screencast;
        json!({
            "format": "jpeg",
            "quality": cast.quality.min(100),
            "maxWidth": width,
            "maxHeight": height,
            "everyNthFrame": cast.every_nth_frame.max(1),
        })
    }

    /// Subscribes to a tab's screencast, starting it if needed. The subscription yields the
    /// tab's latest frame first, then new frames; a slow subscriber loses the oldest frames.
    ///
    /// # Errors
    /// [`BrowserError::TabNotFound`] or CDP failures.
    pub async fn subscribe_frames(&self, tab: &TabId) -> Result<FrameSubscription, BrowserError> {
        self.touch();
        let session = self.session(tab).await?;
        let _guard = self.screencast_lock.lock().await;
        let existing = lock(&self.state)
            .screencasts
            .get(tab)
            .map(|cast| Arc::clone(&cast.sink));
        let (receiver, first) = match existing {
            Some(sink) => {
                let receiver = sink.subscribe();
                (receiver, sink.latest())
            }
            None => {
                let sink = Arc::new(FrameSink::new(self.config.screencast.frame_buffer));
                // Subscribe before starting so the first frames are not missed.
                let receiver = sink.subscribe();
                self.cdp.register_frame_sink(&session, Arc::clone(&sink));
                let (width, height) = lock(&self.state).viewport;
                let started = self
                    .cdp
                    .call_session(
                        &session,
                        "Page.startScreencast",
                        self.screencast_params(width, height),
                    )
                    .await;
                if let Err(error) = started {
                    self.cdp.remove_frame_sink(&session);
                    return Err(error.into());
                }
                let mut state = lock(&self.state);
                if !state.has(tab) {
                    drop(state);
                    self.cdp.remove_frame_sink(&session);
                    return Err(BrowserError::TabNotFound(tab.clone()));
                }
                state.screencasts.insert(
                    tab.clone(),
                    Screencast {
                        session: session.clone(),
                        sink,
                    },
                );
                (receiver, None)
            }
        };
        Ok(FrameSubscription {
            tab: tab.clone(),
            first,
            receiver: Some(receiver),
            dropped: 0,
            control: self.control_tx.clone(),
        })
    }

    /// Sets the address of new and blank tabs (the welcome page).
    pub fn set_new_tab_url(&self, url: Option<String>) {
        *lock(&self.new_tab_url) = url;
    }

    /// Refuses `list`'s addresses from now on (BRW-008): tool and viewer navigation fail with
    /// [`UrlRefused::Yulius`], and Chromium intercepts every matching request a page makes
    /// (links, redirects, frames, scripts) through a browser-wide `Fetch` interception, which
    /// this instance fails as blocked by the client unless an allowed prefix matches.
    ///
    /// # Errors
    /// CDP failures while enabling the interception.
    pub async fn deny_urls(&self, list: UrlDenyList) -> Result<(), BrowserError> {
        let patterns: Vec<Value> = list
            .patterns()
            .iter()
            .map(|pattern| json!({"urlPattern": pattern, "requestStage": "Request"}))
            .collect();
        *lock(&self.deny) = list;
        if !patterns.is_empty() {
            self.cdp
                .call("Fetch.enable", json!({"patterns": patterns}))
                .await?;
        }
        Ok(())
    }

    /// Refuses an address of the deny list.
    fn check_allowed(&self, url: &str) -> Result<(), BrowserError> {
        if lock(&self.deny).denies(url) {
            Err(BrowserError::UrlRefused(UrlRefused::Yulius))
        } else {
            Ok(())
        }
    }

    /// A request a page made matched the deny list's patterns: continue it only when an allowed
    /// prefix matches (the welcome page), otherwise fail it as blocked.
    fn on_request_paused(&self, event: &CdpEvent) {
        let Some(request_id) = event
            .params
            .get("requestId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return;
        };
        let url = event
            .params
            .pointer("/request/url")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let denied = lock(&self.deny).denies(url);
        if denied {
            debug!(url, "the sandbox browser refused to load Yulius");
        }
        let cdp = self.cdp.clone();
        tokio::spawn(async move {
            let outcome = if denied {
                cdp.call(
                    "Fetch.failRequest",
                    json!({"requestId": request_id, "errorReason": "BlockedByClient"}),
                )
                .await
            } else {
                cdp.call("Fetch.continueRequest", json!({"requestId": request_id}))
                    .await
            };
            if let Err(error) = outcome {
                debug!(%error, "answering an intercepted request failed");
            }
        });
    }

    /// Collect permitted pages before stopping Chrome. A page can open popups beyond the
    /// tool's tab limit. Refuse the restart if they would not all fit in the replacement.
    pub(crate) fn tabs_to_reopen(&self) -> Result<Vec<TabInfo>, BrowserError> {
        let deny = lock(&self.deny);
        let state = lock(&self.state);
        let mut tabs = Vec::new();
        for entry in &state.tabs {
            let Ok(url) = normalize_url(&entry.url) else {
                continue;
            };
            if deny.denies(&url) {
                continue;
            }
            if tabs.len() == self.config.max_tabs {
                return Err(BrowserError::TooManyTabs(self.config.max_tabs));
            }
            tabs.push(state.info(entry));
        }
        Ok(tabs)
    }

    /// Restore visible web addresses only after the new browser's request guard is installed.
    pub(crate) async fn reopen_tabs(&self, previous: &[TabInfo]) -> Result<(), BrowserError> {
        let mut blank = self.tabs().into_iter().find(|tab| tab.url == "about:blank");
        let mut active = None;
        for tab in previous {
            let id = if let Some(blank) = blank.take() {
                // An offline page can reopen on Chrome's error page.
                match self.navigate(&blank.id, &tab.url).await {
                    Ok(()) | Err(BrowserError::NavigationFailed(_)) => blank.id,
                    Err(error) => return Err(error),
                }
            } else {
                self.open(&tab.url).await?
            };
            if tab.active {
                active = Some(id);
            }
        }
        if let Some(tab) = active {
            self.activate(&tab).await?;
        }
        Ok(())
    }

    /// Shows the welcome page in tabs that are still `about:blank` (a fresh browser).
    pub async fn show_welcome_in_blank_tabs(&self) {
        let Some(welcome) = lock(&self.new_tab_url).clone() else {
            return;
        };
        let blank: Vec<TabId> = lock(&self.state)
            .tabs
            .iter()
            .filter(|entry| entry.url.is_empty() || entry.url == "about:blank")
            .map(|entry| entry.id.clone())
            .collect();
        for tab in blank {
            match self.session(&tab).await {
                Ok(session) => {
                    if let Err(error) = self.navigate_session(&tab, &session, &welcome).await {
                        debug!(%error, "showing the welcome page failed");
                    }
                }
                Err(error) => debug!(%error, "showing the welcome page failed"),
            }
        }
    }

    /// Tells viewers that an agent acted in a tab (its cursor and action, BRW-007).
    pub fn agent_activity(
        &self,
        tab: &TabId,
        position: Option<(f64, f64)>,
        action: &str,
        label: &str,
    ) {
        let _ = self.events_tx.send(BrowserEvent::AgentActivity {
            tab_id: tab.clone(),
            x: position.map(|(x, _)| x),
            y: position.map(|(_, y)| y),
            action: action.to_owned(),
            label: label.to_owned(),
        });
    }

    async fn stop_unwatched_screencasts(&self) {
        let _guard = self.screencast_lock.lock().await;
        let idle: Vec<String> = {
            let mut state = lock(&self.state);
            let tabs: Vec<TabId> = state
                .screencasts
                .iter()
                .filter(|(_, cast)| cast.sink.receiver_count() == 0)
                .map(|(tab, _)| tab.clone())
                .collect();
            tabs.iter()
                .filter_map(|tab| state.screencasts.remove(tab))
                .map(|cast| cast.session)
                .collect()
        };
        for session in idle {
            self.cdp.remove_frame_sink(&session);
            if let Err(error) = self
                .cdp
                .call_session(&session, "Page.stopScreencast", json!({}))
                .await
            {
                debug!(%error, "stopping screencast failed");
            }
        }
    }

    /// The viewport of all tabs in CSS pixels.
    #[must_use]
    pub fn viewport(&self) -> (u32, u32) {
        lock(&self.state).viewport
    }

    /// Sets the viewport of all tabs and screencasts (the viewer panel size).
    ///
    /// # Errors
    /// [`BrowserError::InvalidInput`] outside [`VIEWPORT_MIN`]..=[`VIEWPORT_MAX`]; CDP transport
    /// failures (per-tab protocol errors are logged and skipped).
    pub async fn set_viewport(&self, width: u32, height: u32) -> Result<(), BrowserError> {
        self.touch();
        let range = VIEWPORT_MIN..=VIEWPORT_MAX;
        if !range.contains(&width) || !range.contains(&height) {
            return Err(BrowserError::InvalidInput(format!(
                "viewport must be within {VIEWPORT_MIN}..={VIEWPORT_MAX} pixels per edge"
            )));
        }
        // On a display the screen and the windows take the size (clamped to its maximum).
        let (width, height) = match &self.display {
            Some(display) => display.resize((width, height))?,
            None => (width, height),
        };
        let (sessions, casts) = {
            let mut state = lock(&self.state);
            state.viewport = (width, height);
            let sessions: Vec<String> = if self.display.is_some() {
                Vec::new()
            } else {
                state.sessions.values().cloned().collect()
            };
            let casts: Vec<String> = state
                .screencasts
                .values()
                .map(|cast| cast.session.clone())
                .collect();
            (sessions, casts)
        };
        let _ = self
            .events_tx
            .send(BrowserEvent::Viewport { width, height });
        let calls = sessions
            .iter()
            .map(|s| {
                (
                    s,
                    "Emulation.setDeviceMetricsOverride",
                    metrics(width, height),
                )
            })
            .chain(casts.iter().map(|s| {
                (
                    s,
                    "Page.startScreencast",
                    self.screencast_params(width, height),
                )
            }));
        for (session, method, params) in calls {
            match self.cdp.call_session(session, method, params).await {
                Ok(_) => {}
                Err(CdpError::Protocol { message, .. }) => {
                    debug!(%message, method, "viewport update skipped for a stale session");
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    /// Subscribes to the display's video.
    ///
    /// # Errors
    /// [`VideoUnavailable`] without a display or when its encoder failed.
    pub fn subscribe_video(&self) -> Result<VideoSubscription, VideoUnavailable> {
        match &self.display {
            Some(display) => display.subscribe_video(),
            None => Err(VideoUnavailable(
                "the sandbox browser runs headless (no virtual display)".into(),
            )),
        }
    }

    async fn navigate_and_wait(
        &self,
        tab: &TabId,
        url: &str,
    ) -> Result<NavigationResult, BrowserError> {
        let session = self.session(tab).await?;
        let mut events = self.cdp.subscribe_events();
        self.navigate_session(tab, &session, url).await?;
        let loaded = wait_for_load(&mut events, &session, self.config.load_timeout).await;
        self.refresh_tab(tab).await;
        Ok(NavigationResult {
            tab: self.tab_info(tab)?,
            loaded,
        })
    }

    /// `browser_tabs`.
    #[must_use]
    pub fn tool_tabs(&self) -> TabsResult {
        TabsResult { tabs: self.tabs() }
    }

    /// `browser_open`: opens a tab, navigates it and waits (bounded) for the load event.
    ///
    /// # Errors
    /// As [`Self::open`] plus [`BrowserError::NavigationFailed`].
    pub async fn tool_open(&self, params: &OpenParams) -> Result<NavigationResult, BrowserError> {
        self.touch();
        let url = normalize_url(&params.url)?;
        self.check_allowed(&url)?;
        let tab = self.create_tab("about:blank").await?;
        self.navigate_and_wait(&tab, &url).await
    }

    /// `browser_navigate`: navigates and waits (bounded) for the load event.
    ///
    /// # Errors
    /// As [`Self::navigate`].
    pub async fn tool_navigate(
        &self,
        params: &NavigateParams,
    ) -> Result<NavigationResult, BrowserError> {
        self.touch();
        let url = normalize_url(&params.url)?;
        self.check_allowed(&url)?;
        self.navigate_and_wait(&params.tab_id, &url).await
    }

    async fn call_on_document(
        &self,
        session: &str,
        function: &str,
        argument: &str,
    ) -> Result<Value, BrowserError> {
        let document = self
            .cdp
            .call_session(
                session,
                "Runtime.evaluate",
                json!({"expression": "document", "returnByValue": false}),
            )
            .await?;
        let object_id = document
            .get("result")
            .and_then(|r| r.get("objectId"))
            .and_then(Value::as_str)
            .ok_or_else(|| malformed("Runtime.evaluate", "missing document objectId"))?
            .to_owned();
        // The selector travels as a call argument, never spliced into code.
        let outcome = self
            .cdp
            .call_session(
                session,
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": function,
                    "arguments": [{"value": argument}],
                    "returnByValue": true,
                }),
            )
            .await;
        if let Err(error) = self
            .cdp
            .call_session(
                session,
                "Runtime.releaseObject",
                json!({"objectId": object_id}),
            )
            .await
        {
            debug!(%error, "releasing document handle failed");
        }
        let outcome = outcome?;
        if let Some(details) = outcome.get("exceptionDetails") {
            return Err(BrowserError::InvalidSelector(exception_text(details)));
        }
        Ok(outcome
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    async fn element_center(
        &self,
        session: &str,
        selector: &str,
    ) -> Result<(f64, f64), BrowserError> {
        let value = self
            .call_on_document(session, CENTER_FUNCTION, selector)
            .await?;
        if value.get("found").and_then(Value::as_bool) != Some(true) {
            return Err(BrowserError::ElementNotFound);
        }
        let number = |name: &str| value.get(name).and_then(Value::as_f64).unwrap_or(0.0);
        if number("width") <= 0.0 || number("height") <= 0.0 {
            return Err(BrowserError::ElementNotVisible);
        }
        Ok((number("x"), number("y")))
    }

    /// `browser_click`: left-clicks an element's centre (scrolled into view) or a point.
    ///
    /// # Errors
    /// Parameter errors, [`BrowserError::ElementNotFound`], [`BrowserError::ElementNotVisible`],
    /// [`BrowserError::InvalidSelector`], tab or CDP failures.
    pub async fn tool_click(&self, params: &ClickParams) -> Result<ClickResult, BrowserError> {
        self.touch();
        let target = params.target()?;
        let session = self.session(&params.tab_id).await?;
        // Before the target is found: a look at the policy may take seconds, in which the page
        // can move.
        self.agent_input().await;
        let (x, y) = match &target {
            ClickTarget::Point { x, y } => {
                check_coordinate("x", *x)?;
                check_coordinate("y", *y)?;
                (*x, *y)
            }
            ClickTarget::Selector(selector) => self.element_center(&session, selector).await?,
        };
        let _input = self.input_lock.lock().await;
        for (kind, button, buttons, count) in [
            ("mouseMoved", "none", 0, 0),
            ("mousePressed", "left", 1, 1),
            ("mouseReleased", "left", 0, 1),
        ] {
            self.cdp
                .call_session(
                    &session,
                    "Input.dispatchMouseEvent",
                    json!({"type": kind, "x": x, "y": y, "button": button, "buttons": buttons,
                           "clickCount": count, "modifiers": 0}),
                )
                .await?;
        }
        Ok(ClickResult { x, y })
    }

    /// `browser_type`: focuses `selector` (if given) and types the text as key presses; each
    /// `\n` presses Enter.
    ///
    /// # Errors
    /// Parameter errors, [`BrowserError::ElementNotFound`], tab or CDP failures.
    pub async fn tool_type(&self, params: &TypeParams) -> Result<TypeResult, BrowserError> {
        self.type_text(params, None).await
    }

    async fn text_fallback(&self, session: &str) -> Result<(String, bool), BrowserError> {
        let result = self
            .cdp
            .call_session(
                session,
                "Runtime.evaluate",
                json!({"expression": TEXT_FALLBACK_EXPRESSION, "returnByValue": true}),
            )
            .await?;
        let mut text = result
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let truncated = snapshot::truncate_utf8(&mut text, SNAPSHOT_MAX_BYTES);
        Ok((text, truncated))
    }

    /// `browser_snapshot`: accessibility outline (falls back to the page's visible text when
    /// the accessibility tree is unavailable), at most [`SNAPSHOT_MAX_BYTES`].
    ///
    /// # Errors
    /// Tab or CDP transport failures.
    pub async fn tool_snapshot(
        &self,
        params: &SnapshotParams,
    ) -> Result<SnapshotResult, BrowserError> {
        self.touch();
        let session = self.session(&params.tab_id).await?;
        let tree = self
            .cdp
            .call_session(&session, "Accessibility.getFullAXTree", json!({}))
            .await;
        let (outline, truncated) = match tree {
            Ok(result) => {
                let nodes = result
                    .get("nodes")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                let (outline, truncated) = snapshot::outline(nodes, SNAPSHOT_MAX_BYTES);
                if outline.is_empty() {
                    self.text_fallback(&session).await?
                } else {
                    (outline, truncated)
                }
            }
            Err(CdpError::Protocol { message, .. }) => {
                debug!(%message, "accessibility tree unavailable; using page text");
                self.text_fallback(&session).await?
            }
            Err(error) => return Err(error.into()),
        };
        Ok(SnapshotResult {
            tab: self.tab_info(&params.tab_id)?,
            outline,
            truncated,
        })
    }

    /// `browser_screenshot`: PNG of the viewport as base64, at most
    /// [`SCREENSHOT_MAX_BASE64_BYTES`].
    ///
    /// # Errors
    /// [`BrowserError::SecretOnPage`] while the page may show a secret typed with
    /// [`Self::tool_type_secret`]; [`BrowserError::ResultTooLarge`], tab or CDP failures.
    pub async fn tool_screenshot(
        &self,
        params: &ScreenshotParams,
    ) -> Result<ScreenshotResult, BrowserError> {
        self.touch();
        let session = self.session(&params.tab_id).await?;
        let _input = self.input_lock.lock().await;
        let checked = self.check_page(&params.tab_id, &session, None).await?;
        let shot = self
            .cdp
            .call_session(&session, "Page.captureScreenshot", json!({"format": "png"}))
            .await?;
        let data = shot
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| malformed("Page.captureScreenshot", "missing data"))?;
        if data.len() > SCREENSHOT_MAX_BASE64_BYTES {
            return Err(BrowserError::ResultTooLarge {
                limit: SCREENSHOT_MAX_BASE64_BYTES,
            });
        }
        let data = data.to_owned();
        self.check_again(&params.tab_id, &session, None, checked)
            .await?;
        Ok(ScreenshotResult {
            mime_type: "image/png".to_owned(),
            data_base64: data,
        })
    }

    /// `browser_screenshot` within a byte budget (e.g. an MCP result cap): a PNG of the
    /// viewport when it fits, otherwise JPEGs of decreasing quality and scale
    /// ([`BOUNDED_SCREENSHOT_STEPS`]) until one fits. The result says which step was used so
    /// callers can map coordinates of a downscaled image back to the viewport.
    ///
    /// # Errors
    /// [`BrowserError::SecretOnPage`] while the page may show a secret typed with
    /// [`Self::tool_type_secret`]; [`BrowserError::ResultTooLarge`] when even the smallest step
    /// exceeds the budget; tab or CDP failures.
    pub async fn tool_screenshot_within(
        &self,
        params: &ScreenshotParams,
        max_base64_bytes: usize,
    ) -> Result<BoundedScreenshot, BrowserError> {
        self.tool_screenshot_guarded(params, max_base64_bytes, None)
            .await
    }

    /// [`Self::tool_screenshot_within`], refused also while the page shows a text `vault` says
    /// holds a secret Yulius hides (every agent secret of the sandbox, typed or not, SPEC-450).
    ///
    /// # Errors
    /// As [`Self::tool_screenshot_within`].
    pub async fn tool_screenshot_guarded(
        &self,
        params: &ScreenshotParams,
        max_base64_bytes: usize,
        vault: Option<SecretCheck<'_>>,
    ) -> Result<BoundedScreenshot, BrowserError> {
        self.touch();
        let session = self.session(&params.tab_id).await?;
        // Held to the last capture: no agent input reveals a secret after the look at the page.
        let _input = self.input_lock.lock().await;
        let checked = self.check_page(&params.tab_id, &session, vault).await?;
        let viewport = lock(&self.state).viewport;
        let limit = max_base64_bytes.min(SCREENSHOT_MAX_BASE64_BYTES);
        for step in BOUNDED_SCREENSHOT_STEPS {
            let mut request = match step.quality {
                None => json!({"format": "png"}),
                Some(quality) => json!({"format": "jpeg", "quality": quality}),
            };
            if step.scale < 1.0 {
                request["clip"] = json!({"x": 0, "y": 0, "width": viewport.0,
                    "height": viewport.1, "scale": step.scale});
            }
            let shot = self
                .cdp
                .call_session(&session, "Page.captureScreenshot", request)
                .await?;
            let data = shot
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(|| malformed("Page.captureScreenshot", "missing data"))?;
            if data.len() <= limit {
                let mime_type = if step.quality.is_some() {
                    "image/jpeg"
                } else {
                    "image/png"
                };
                let data = data.to_owned();
                self.check_again(&params.tab_id, &session, vault, checked)
                    .await?;
                return Ok(BoundedScreenshot {
                    result: ScreenshotResult {
                        mime_type: mime_type.to_owned(),
                        data_base64: data,
                    },
                    quality: step.quality,
                    scale: step.scale,
                    viewport,
                });
            }
        }
        Err(BrowserError::ResultTooLarge { limit })
    }

    /// `browser_request_user_action`: records a pending request on the tab (shown in tab
    /// lists) and emits [`BrowserEvent::ActionRequested`]. A newer request replaces an older
    /// one on the same tab.
    ///
    /// # Errors
    /// [`BrowserError::InvalidInput`] for an empty or oversized reason;
    /// [`BrowserError::TabNotFound`].
    pub fn request_user_action(
        &self,
        tab: &TabId,
        reason: &str,
        task_id: Option<&TaskId>,
    ) -> Result<ActionRequest, BrowserError> {
        self.touch();
        let reason = reason.trim();
        if reason.is_empty() || reason.len() > ACTION_REASON_MAX_BYTES {
            return Err(BrowserError::InvalidInput(format!(
                "reason must be 1..={ACTION_REASON_MAX_BYTES} bytes"
            )));
        }
        let request = ActionRequest {
            reason: reason.to_owned(),
            task_id: task_id.map(|task| task.as_str().to_owned()),
        };
        {
            let mut state = lock(&self.state);
            if !state.has(tab) {
                return Err(BrowserError::TabNotFound(tab.clone()));
            }
            state.actions.insert(tab.clone(), request.clone());
        }
        self.publish();
        let _ = self.events_tx.send(BrowserEvent::ActionRequested {
            tab_id: tab.clone(),
            reason: request.reason.clone(),
            task_id: request.task_id.clone(),
        });
        Ok(request)
    }

    /// Clears a tab's pending user-action request; returns whether one existed.
    pub fn clear_action(&self, tab: &TabId) -> bool {
        let removed = lock(&self.state).actions.remove(tab).is_some();
        if removed {
            self.publish();
            let _ = self.events_tx.send(BrowserEvent::ActionCleared {
                tab_id: tab.clone(),
            });
        }
        removed
    }

    /// Stops the owned process: `Browser.close` (flushes the profile), then the escalation in
    /// `timeouts`; the process is reaped before this returns `Ok`.
    pub(crate) async fn terminate(&self, timeouts: StopTimeouts) -> Result<(), BrowserError> {
        let browser = match self.process.get() {
            Some(process) => {
                if !process.has_exited() && !self.cdp.is_closed() && !timeouts.graceful.is_zero() {
                    let closing = self.cdp.call("Browser.close", json!({}));
                    // The browser may drop the socket before answering; either outcome is fine.
                    let _ = tokio::time::timeout(timeouts.graceful, closing).await;
                }
                process
                    .terminate(timeouts)
                    .await
                    .map(|_| ())
                    .map_err(|_| BrowserError::NotReaped { pid: process.pid() })
            }
            None => Ok(()),
        };
        // Its way out closes with it: nothing else is to use that proxy.
        drop(lock(&self.network).take());
        // The display goes after the browser that draws on it (encoder and X server reaped).
        let display = match &self.display {
            Some(display) => display.stop(timeouts).await,
            None => Ok(()),
        };
        browser.and(display)
    }
}

async fn event_loop(
    instance: Weak<BrowserInstance>,
    mut events: broadcast::Receiver<CdpEvent>,
    mut control: mpsc::Receiver<TabId>,
    mut closed: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(instance) = instance.upgrade() else { return };
                match event {
                    Ok(event) => {
                        instance.on_event(&event);
                        let refresh = matches!(
                            event.method.as_str(),
                            "Page.loadEventFired" | "Page.domContentEventFired" | "Page.navigatedWithinDocument"
                        );
                        if let (true, Some(session)) = (refresh, event.session_id.as_deref()) {
                            instance.refresh_session_tab(session).await;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!(skipped, "browser events lagged; resynchronizing targets");
                        // An announced navigation may be among them (SPEC-483 E9).
                        lock(&instance.state).leaving.lose(Instant::now());
                        if let Err(error) = instance.resync().await {
                            warn!(%error, "target resynchronization failed");
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        instance.on_disconnected();
                        return;
                    }
                }
            }
            tab = control.recv() => {
                let (Some(_), Some(instance)) = (tab, instance.upgrade()) else { return };
                instance.stop_unwatched_screencasts().await;
            }
            () = wait_closed(&mut closed) => {
                if let Some(instance) = instance.upgrade() {
                    instance.on_disconnected();
                }
                return;
            }
        }
    }
}
