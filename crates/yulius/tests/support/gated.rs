//! The real detached ptyhost behind a gate the test controls: the next attach after
//! [`GatedHost::arm`] waits, its process already spawned, until [`GatedHost::release`], so a test
//! can drop a request mid-start or hold one start while others run; after
//! [`GatedHost::arm_spawn`] the next spawn waits until [`GatedHost::release_spawn`], before its
//! process starts, so a switch's task stays `Switching`. With
//! [`GatedHost::refuse_ends`] its runs cannot be ended: a shutdown request is dropped and
//! `terminate` fails, as for a process that survives SIGKILL. With
//! [`GatedHost::report_strays`] its probe reports those strays and its reaps are recorded.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::watch;
use yulius::wiring::session::PtySessionHost;
use yulius_app::error::{AppError, AppResult};
use yulius_app::ports::session::{
    AttachedRun, BackgroundProbe, LaunchPlan, RunEvent, RunInspection, RunReader, RunSignal,
    RunWriter, SessionHost, SpawnedRun, StrayProcess,
};

/// Runs once during the next probe (a prompt written meanwhile).
pub type DuringProbe = Box<dyn FnOnce() + Send>;

/// A held attach goes ahead by itself after this long, so a failing test cannot hang.
const HOLD_LIMIT: Duration = Duration::from_secs(60);

/// One hold: armed, the next caller waits at it until released.
struct Gate {
    armed: AtomicBool,
    reached: watch::Sender<bool>,
    released: watch::Sender<bool>,
}

impl Gate {
    fn new() -> Self {
        Self {
            armed: AtomicBool::new(false),
            reached: watch::channel(false).0,
            released: watch::channel(false).0,
        }
    }

    fn arm(&self) {
        self.reached.send_replace(false);
        self.released.send_replace(false);
        self.armed.store(true, Ordering::SeqCst);
    }

    /// Holds the caller here when armed, until released (or [`HOLD_LIMIT`]).
    async fn pass(&self) {
        if self.armed.swap(false, Ordering::SeqCst) {
            let mut released = self.released.subscribe();
            self.reached.send_replace(true);
            let _ = tokio::time::timeout(HOLD_LIMIT, released.wait_for(|go| *go)).await;
        }
    }

    async fn reached(&self) {
        let mut reached = self.reached.subscribe();
        let _ = reached.wait_for(|held| *held).await;
    }

    fn release(&self) {
        self.released.send_replace(true);
    }
}

/// [`PtySessionHost`] whose next attach, or next spawn, can be held.
pub struct GatedHost {
    inner: PtySessionHost,
    attach: Gate,
    spawn: Gate,
    /// Runs cannot be ended: shutdown requests are dropped and `terminate` fails.
    refusing: Arc<AtomicBool>,
    /// Shutdown requests dropped while refusing, so far.
    refused: Arc<watch::Sender<u32>>,
    /// Runs do not hear a request to end; `terminate` still ends them.
    deaf: Arc<AtomicBool>,
    /// Runs take no input: what is typed into them fails.
    mute: Arc<AtomicBool>,
    /// Runs take their input only once this is false again: typing into them stalls.
    stalled: Arc<watch::Sender<bool>>,
    /// Inputs that found their run stalled, so far.
    stalled_inputs: Arc<AtomicU32>,
    /// Attaches that connected, so far.
    attaches: AtomicU32,
    /// Connections lost on purpose, so far: every reader attached before reads its end.
    lost: Arc<watch::Sender<u32>>,
    /// The look at a run's background shells gives no answer.
    probe_silent: AtomicBool,
    /// The look at a run's background work (shells and `yulius wait`) gives no answer.
    work_probe_silent: AtomicBool,
    /// The strays every probe reports, once set.
    strays: Mutex<Option<Vec<StrayProcess>>>,
    /// The strays it was asked to reap, each with the number of probes before it.
    reaped: Mutex<Vec<(u32, StrayProcess)>>,
    /// Probes so far.
    probes: AtomicU32,
    during_probe: Mutex<Option<DuringProbe>>,
}

impl GatedHost {
    /// The real host running `exe`, not armed.
    #[must_use]
    pub fn new(exe: PathBuf) -> Self {
        Self {
            inner: PtySessionHost::new(exe),
            attach: Gate::new(),
            spawn: Gate::new(),
            refusing: Arc::new(AtomicBool::new(false)),
            refused: Arc::new(watch::channel(0).0),
            deaf: Arc::new(AtomicBool::new(false)),
            mute: Arc::new(AtomicBool::new(false)),
            stalled: Arc::new(watch::channel(false).0),
            stalled_inputs: Arc::new(AtomicU32::new(0)),
            attaches: AtomicU32::new(0),
            lost: Arc::new(watch::channel(0).0),
            probe_silent: AtomicBool::new(false),
            work_probe_silent: AtomicBool::new(false),
            strays: Mutex::new(None),
            reaped: Mutex::new(Vec::new()),
            probes: AtomicU32::new(0),
            during_probe: Mutex::new(None),
        }
    }

    /// From now on every probe reports `strays`.
    pub fn report_strays(&self, strays: Vec<StrayProcess>) {
        *self.strays.lock().unwrap_or_else(PoisonError::into_inner) = Some(strays);
    }

    /// Runs `during` once, inside the next probe.
    pub fn during_probe(&self, during: DuringProbe) {
        *self
            .during_probe
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(during);
    }

    /// The strays it was asked to reap so far.
    #[must_use]
    pub fn reaped(&self) -> Vec<StrayProcess> {
        self.reaped_after()
            .into_iter()
            .map(|(_, stray)| stray)
            .collect()
    }

    /// [`Self::reaped`], each with how many probes had run before it was asked.
    #[must_use]
    pub fn reaped_after(&self) -> Vec<(u32, StrayProcess)> {
        self.reaped
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Probes reporting strays so far.
    #[must_use]
    pub fn probes(&self) -> u32 {
        self.probes.load(Ordering::SeqCst)
    }

    /// While `refuse` holds, no run can be ended: shutdown requests are dropped and `terminate`
    /// fails (a process that survives SIGKILL); its own exit is still reported.
    pub fn refuse_ends(&self, refuse: bool) {
        self.refusing.store(refuse, Ordering::SeqCst);
    }

    /// While `deaf` holds, a run does not hear a request to end (it is dropped); `terminate`
    /// ends it, as it ends a session that hangs.
    pub fn deafen(&self, deaf: bool) {
        self.deaf.store(deaf, Ordering::SeqCst);
    }

    /// While `refuse` holds, a run takes no input: typing into it fails (a terminal whose host
    /// does not take it).
    pub fn refuse_input(&self, refuse: bool) {
        self.mute.store(refuse, Ordering::SeqCst);
    }

    /// While `stall` holds, typing into a run does not return (a host that stopped reading);
    /// what was being typed goes in once it is released.
    pub fn stall_input(&self, stall: bool) {
        self.stalled.send_replace(stall);
    }

    /// Every run's connection is lost now: its reader reads the end, as when a host drops
    /// its client, and its shell or run connects anew.
    pub fn lose_connection(&self) {
        self.lost.send_modify(|lost| *lost += 1);
    }

    /// How many times a run was connected to so far (its start, and each time anew).
    #[must_use]
    pub fn attaches(&self) -> u32 {
        self.attaches.load(Ordering::SeqCst)
    }

    /// How many inputs found their run stalled so far (each waits, or was given up).
    #[must_use]
    pub fn stalled_inputs(&self) -> u32 {
        self.stalled_inputs.load(Ordering::SeqCst)
    }

    /// While `silent` holds, the look at a run's background shells gives no answer (a probe
    /// that timed out, a process table that cannot be read).
    pub fn silence_probe(&self, silent: bool) {
        self.probe_silent.store(silent, Ordering::SeqCst);
    }

    /// While `silent` holds, the look at a run's background work (`background_probe`: shells
    /// and `yulius wait`) gives no answer.
    pub fn silence_work_probe(&self, silent: bool) {
        self.work_probe_silent.store(silent, Ordering::SeqCst);
    }

    /// Returns once a run was asked to shut down while ends were refused (the request dropped).
    pub async fn shutdown_refused(&self) {
        let mut refused = self.refused.subscribe();
        let _ = refused.wait_for(|count| *count > 0).await;
    }

    /// Holds the next attach until [`Self::release`].
    pub fn arm(&self) {
        self.attach.arm();
    }

    /// Returns once the armed attach is held (its process runs, the start is not finished).
    pub async fn reached(&self) {
        self.attach.reached().await;
    }

    /// Lets the held attach go ahead.
    pub fn release(&self) {
        self.attach.release();
    }

    /// Holds the next spawn until [`Self::release_spawn`]: its run is recorded, its process is
    /// not started yet.
    pub fn arm_spawn(&self) {
        self.spawn.arm();
    }

    /// Returns once the armed spawn is held.
    pub async fn spawn_reached(&self) {
        self.spawn.reached().await;
    }

    /// Lets the held spawn go ahead.
    pub fn release_spawn(&self) {
        self.spawn.release();
    }
}

#[async_trait]
impl SessionHost for GatedHost {
    async fn spawn(
        &self,
        run_dir: &Path,
        attempt_id: &str,
        task_id: &str,
        plan: &LaunchPlan,
        token: &[u8; 32],
        size: (u16, u16),
    ) -> AppResult<SpawnedRun> {
        self.spawn.pass().await;
        self.inner
            .spawn(run_dir, attempt_id, task_id, plan, token, size)
            .await
    }

    async fn attach(&self, run_dir: &Path, token: &[u8; 32]) -> AppResult<AttachedRun> {
        self.attach.pass().await;
        let mut attached = self.inner.attach(run_dir, token).await?;
        self.attaches.fetch_add(1, Ordering::SeqCst);
        attached.reader = Box::new(LosableReader {
            inner: attached.reader,
            seen: *self.lost.borrow(),
            lost: self.lost.subscribe(),
        });
        attached.writer = Box::new(RefusingWriter {
            inner: attached.writer,
            refusing: Arc::clone(&self.refusing),
            refused: Arc::clone(&self.refused),
            deaf: Arc::clone(&self.deaf),
            mute: Arc::clone(&self.mute),
            stalled: Arc::clone(&self.stalled),
            stalled_inputs: Arc::clone(&self.stalled_inputs),
        });
        Ok(attached)
    }

    fn inspect(&self, run_dir: &Path) -> RunInspection {
        self.inner.inspect(run_dir)
    }

    fn terminate(&self, run_dir: &Path) -> AppResult<()> {
        if self.refusing.load(Ordering::SeqCst) {
            return Err(AppError::Upstream(
                "cannot terminate the session: a process survived SIGKILL (test)".into(),
            ));
        }
        self.inner.terminate(run_dir)
    }

    fn background_shells(&self, child_pid: u32) -> Option<u32> {
        if self.probe_silent.load(Ordering::SeqCst) {
            return None;
        }
        self.inner.background_shells(child_pid)
    }

    fn background_probe(&self, child_pid: u32) -> Option<BackgroundProbe> {
        if self.work_probe_silent.load(Ordering::SeqCst) {
            return None;
        }
        let strays = self
            .strays
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(strays) = strays else {
            return self.inner.background_probe(child_pid);
        };
        let during = self
            .during_probe
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(during) = during {
            during();
        }
        self.probes.fetch_add(1, Ordering::SeqCst);
        Some(BackgroundProbe {
            strays,
            ..BackgroundProbe::default()
        })
    }

    fn reap_strays(&self, strays: &[StrayProcess]) -> usize {
        let probes = self.probes();
        self.reaped
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(strays.iter().map(|stray| (probes, stray.clone())));
        strays.iter().map(|stray| stray.processes.len()).sum()
    }
}

/// A run's reader that reads the end once its host loses the connection on purpose.
struct LosableReader {
    inner: Box<dyn RunReader>,
    /// Losses before this reader was attached.
    seen: u32,
    lost: watch::Receiver<u32>,
}

#[async_trait]
impl RunReader for LosableReader {
    async fn next(&mut self) -> AppResult<Option<RunEvent>> {
        let seen = self.seen;
        tokio::select! {
            event = self.inner.next() => event,
            _ = self.lost.wait_for(|lost| *lost > seen) => Ok(None),
        }
    }
}

/// A run's writer whose shutdown requests are dropped while its host refuses ends.
struct RefusingWriter {
    inner: Box<dyn RunWriter>,
    refusing: Arc<AtomicBool>,
    refused: Arc<watch::Sender<u32>>,
    deaf: Arc<AtomicBool>,
    mute: Arc<AtomicBool>,
    stalled: Arc<watch::Sender<bool>>,
    stalled_inputs: Arc<AtomicU32>,
}

#[async_trait]
impl RunWriter for RefusingWriter {
    async fn input(&mut self, bytes: &[u8]) -> AppResult<()> {
        let mut stalled = self.stalled.subscribe();
        if *stalled.borrow() {
            self.stalled_inputs.fetch_add(1, Ordering::SeqCst);
        }
        // The sender lives as long as its host: an error here is the test's end.
        let _ = stalled.wait_for(|stalled| !*stalled).await;
        if self.mute.load(Ordering::SeqCst) {
            return Err(yulius_app::error::AppError::Upstream(
                "the terminal takes no input".into(),
            ));
        }
        self.inner.input(bytes).await
    }

    async fn resize(&mut self, cols: u16, rows: u16) -> AppResult<()> {
        self.inner.resize(cols, rows).await
    }

    async fn signal(&mut self, signal: RunSignal) -> AppResult<()> {
        if self.refusing.load(Ordering::SeqCst) || self.deaf.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.inner.signal(signal).await
    }

    async fn shutdown(&mut self, grace_ms: u32) -> AppResult<()> {
        if self.deaf.load(Ordering::SeqCst) {
            return Ok(());
        }
        if self.refusing.load(Ordering::SeqCst) {
            self.refused.send_modify(|count| *count += 1);
            return Ok(());
        }
        self.inner.shutdown(grace_ms).await
    }
}
