//! The sandbox's Docker front (ADR-0158, SPEC-196 DKL-002).
//!
//! `yulius sandbox-host docker --spec <state>/docker.json` ([`run`]) joins the sandbox's `system`
//! group and its holder's user, network and mount namespaces, binds `<state>/docker/docker.sock`
//! and prints `ready` (or why not) on stdout. It is started by the server for every live holder,
//! whatever the holder's age, and lives detached from the server like the holder. It serves the
//! socket in one of the modes of [`DockerServe`]:
//!
//! - **engine**: the sandbox's engine on demand ([`crate::engine_supervisor`]; the engine is its
//!   child, in the holder's namespaces as with SPEC-187);
//! - **relay**: bytes to the socket a SPEC-187 holder serves itself;
//! - **refuse**: a Docker-API error naming why there is no engine and the operator's fix.
//!
//! It stops (its engine first) on `SIGTERM`, when its holder is gone, and when its socket was
//! replaced (a newer front serves the directory). Runs see the directory, not the socket file,
//! so a socket recreated by the next front reaches them.

use std::io;
use std::net::Ipv4Addr;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinHandle;
use yulius_contracts::sandbox::{
    DOCKER_FRONT_RECORD_FILE, DOCKER_FRONT_SPEC_FILE, DockerFrontRecord, DockerFrontSpec,
    DockerServe, ENGINE_SOCKET,
};

use crate::engine_supervisor::{Prepare, Supervisor};
use crate::front_gate::Gate;
use crate::holder::StatePaths;

/// The front's readiness line.
pub const READY: &str = "ready";
/// How often the front looks whether its holder and its socket are still there.
pub const WATCH_EVERY: Duration = Duration::from_secs(5);
/// Grace for the engine when the front stops.
pub const ENGINE_STOP_GRACE: Duration = Duration::from_secs(2);
/// Grace after `SIGTERM` before the server kills a front.
pub const STOP_GRACE: Duration = Duration::from_secs(5);
/// The engine's default bridge gateway (`host-gateway` of containers): where a pre-engine
/// holder's forwards are served for containers.
pub const BRIDGE_GATEWAY: Ipv4Addr = Ipv4Addr::new(172, 17, 0, 1);

impl StatePaths {
    /// `docker/`, the sandbox's Docker directory, bound into runs (ADR-0158).
    #[must_use]
    pub fn docker_dir(&self) -> PathBuf {
        self.dir.join(yulius_contracts::sandbox::DOCKER_DIR)
    }
    /// `docker/docker.sock`, the socket the front serves.
    #[must_use]
    pub fn docker_socket(&self) -> PathBuf {
        self.docker_dir().join(ENGINE_SOCKET)
    }
    /// `docker.json`.
    #[must_use]
    pub fn docker_spec(&self) -> PathBuf {
        self.dir.join(DOCKER_FRONT_SPEC_FILE)
    }
    /// `docker-front.json`.
    #[must_use]
    pub fn docker_record(&self) -> PathBuf {
        self.dir.join(DOCKER_FRONT_RECORD_FILE)
    }
    /// `docker-front-state.json` (SPEC-494 DFJ-005).
    #[must_use]
    pub fn docker_state(&self) -> PathBuf {
        self.dir
            .join(yulius_contracts::sandbox::DOCKER_FRONT_STATE_FILE)
    }
    /// `docker-front.log`.
    #[must_use]
    pub fn docker_log(&self) -> PathBuf {
        self.dir
            .join(yulius_contracts::sandbox::DOCKER_FRONT_LOG_FILE)
    }
}

/// A serving front.
pub struct Front {
    socket: PathBuf,
    inode: u64,
    supervisor: Option<Arc<Supervisor>>,
    tasks: Vec<JoinHandle<()>>,
    bridge_forwards: Vec<u16>,
    outbound: PathBuf,
}

impl Front {
    /// Binds `paths`' Docker socket (replacing a stale one) and serves it as `serve` says.
    /// `prepare` runs before each engine start (the holder's sysfs and forwarding).
    ///
    /// # Errors
    /// The socket cannot be bound.
    pub fn start(
        paths: &StatePaths,
        serve: &DockerServe,
        bridge_forwards: &[u16],
        prepare: Prepare,
    ) -> io::Result<Self> {
        Self::start_through(paths, serve, bridge_forwards, prepare, Gate::new())
    }

    /// [`Front::start`] admitting through `gate` (tests use small ones).
    ///
    /// # Errors
    /// The socket cannot be bound.
    pub fn start_through(
        paths: &StatePaths,
        serve: &DockerServe,
        bridge_forwards: &[u16],
        prepare: Prepare,
        gate: Arc<Gate>,
    ) -> io::Result<Self> {
        std::fs::create_dir_all(paths.docker_dir())?;
        let socket = paths.docker_socket();
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::from_std(bind_group_only(&socket)?)?;
        let inode = std::fs::symlink_metadata(&socket)?.ino();
        let mut tasks = Vec::new();
        let mut supervisor = None;
        match serve {
            DockerServe::Engine { engine } => {
                for dir in [paths.engine_control(), paths.engine_sysfs()] {
                    std::fs::create_dir_all(dir)?;
                }
                let engine = Supervisor::new(
                    engine.command.clone(),
                    paths.engine_control().join(ENGINE_SOCKET),
                    paths.engine_log(),
                    PathBuf::from(&engine.cgroup),
                    Duration::from_secs(engine.idle_secs),
                    prepare,
                );
                tasks.push(tokio::spawn(
                    Arc::clone(&engine).serve(listener, Arc::clone(&gate)),
                ));
                tasks.push(tokio::spawn(Arc::clone(&engine).watch_idle()));
                supervisor = Some(engine);
            }
            DockerServe::Relay { socket } => {
                tasks.push(tokio::spawn(relay(
                    listener,
                    PathBuf::from(socket),
                    Arc::clone(&gate),
                )));
            }
            DockerServe::Refuse { reason } => {
                tasks.push(tokio::spawn(refuse_all(
                    listener,
                    reason.clone(),
                    Arc::clone(&gate),
                )));
            }
        }
        let engine = supervisor.clone();
        tasks.push(tokio::spawn(Arc::clone(&gate).keep_state(
            paths.docker_state(),
            move || {
                let now = engine
                    .as_ref()
                    .map_or((false, false), |engine| engine.engine_now());
                async move { now }
            },
        )));
        Ok(Self {
            socket,
            inode,
            supervisor,
            tasks,
            bridge_forwards: bridge_forwards.to_vec(),
            outbound: paths.outbound(),
        })
    }

    /// Whether another process replaced (or removed) the socket this front bound.
    #[must_use]
    pub fn replaced(&self) -> bool {
        std::fs::symlink_metadata(&self.socket).map_or(true, |m| m.ino() != self.inode)
    }

    /// Serves the holder's loopback-only forwards on the engine's bridge gateway once the engine
    /// has made it (each port once).
    async fn serve_bridge_forwards(&mut self) {
        let Some(engine) = &self.supervisor else {
            return;
        };
        if self.bridge_forwards.is_empty() || !engine.running().await {
            return;
        }
        let mut left = Vec::new();
        for port in std::mem::take(&mut self.bridge_forwards) {
            match crate::relay::serve_forward_at(BRIDGE_GATEWAY, port, self.outbound.clone(), false)
                .await
            {
                Ok(task) => self.tasks.push(task),
                Err(_) => left.push(port),
            }
        }
        self.bridge_forwards = left;
    }

    /// Stops serving; an engine gets `grace` to stop.
    pub async fn stop(self, grace: Duration) {
        for task in &self.tasks {
            task.abort();
        }
        if let Some(engine) = &self.supervisor {
            engine.stop(grace).await;
        }
        if !self.replaced() {
            let _ = std::fs::remove_file(&self.socket);
        }
    }
}

/// Binds `socket` created 0660 by the umask, never chmod'ed by name: the engine (and a container
/// binding the directory) can write the directory, and could put a link there between bind and
/// chmod. The umask is set on a thread of its own that first stops sharing it with the process
/// (`unshare(CLONE_FS)`), so fronts started at once and other threads never see it (ADR-0217).
///
/// # Errors
/// The thread cannot be started or made private, or the socket cannot be bound.
fn bind_group_only(socket: &Path) -> io::Result<std::os::unix::net::UnixListener> {
    use nix::sys::stat::{Mode, umask};
    let listener = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, || {
                own_umask()?;
                let previous = umask(Mode::from_bits_truncate(0o117));
                let bound = std::os::unix::net::UnixListener::bind(socket);
                umask(previous);
                bound
            })?
            .join()
            .map_err(|_| io::Error::other("the socket's bind thread panicked"))
    })??;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Gives the calling thread its own umask (with its cwd and root).
#[cfg(target_os = "linux")]
fn own_umask() -> io::Result<()> {
    use nix::sched::{CloneFlags, unshare};
    unshare(CloneFlags::CLONE_FS).map_err(io::Error::from)
}

/// Elsewhere the umask stays the process's: the front runs on Linux only (it joins a holder's
/// namespaces), so only tests on a development Mac get here.
#[cfg(not(target_os = "linux"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "same signature as the Linux version"
)]
fn own_umask() -> io::Result<()> {
    Ok(())
}

async fn relay(listener: UnixListener, target: PathBuf, gate: Arc<Gate>) {
    let through = Arc::clone(&gate);
    gate.serve(listener, move |admitted| {
        let (gate, target) = (Arc::clone(&through), target.clone());
        async move {
            match UnixStream::connect(&target).await {
                Ok(engine) => {
                    gate.splice(admitted, engine).await;
                }
                Err(error) => {
                    let reason =
                        format!("the sandbox holder's Docker socket does not answer: {error}");
                    Gate::refuse(admitted, &reason).await;
                }
            }
        }
    })
    .await;
}

async fn refuse_all(listener: UnixListener, reason: String, gate: Arc<Gate>) {
    gate.serve(listener, move |admitted| {
        let reason = reason.clone();
        async move { Gate::refuse(admitted, &reason).await }
    })
    .await;
}

/// Serves `front` until `SIGTERM`/`SIGINT`, until `holder_alive` says no, or until its socket is
/// replaced, then stops it.
pub async fn serve_until_done(mut front: Front, holder_alive: impl Fn() -> bool) {
    let mut watch = tokio::time::interval(WATCH_EVERY);
    let terminated = crate::holder::wait_for_termination();
    tokio::pin!(terminated);
    loop {
        tokio::select! {
            () = &mut terminated => break,
            _ = watch.tick() => {
                if front.replaced() || !holder_alive() {
                    break;
                }
                front.serve_bridge_forwards().await;
            }
        }
    }
    front.stop(ENGINE_STOP_GRACE).await;
}

/// Body of `yulius sandbox-host docker`: see the module docs.
///
/// # Errors
/// Setup failed; the message also goes to stdout instead of `ready`.
pub fn run(spec_path: &Path) -> Result<(), String> {
    let result = setup(spec_path);
    let (spec, runtime, proc) = match result {
        Ok(parts) => parts,
        Err(message) => {
            println!("{message}");
            return Err(message);
        }
    };
    let paths = StatePaths::new(PathBuf::from(&spec.state_dir));
    runtime.block_on(async move {
        let (state, sysfs) = (paths.dir.clone(), paths.engine_sysfs());
        let prepare: Prepare = Box::new(move || prepare_engine(&state, &sysfs));
        // CI jobs' connections are told by their caller's cgroup (SPEC-504 CLB-002).
        let gate = Gate::telling_jobs(Arc::new(move |pid| {
            proc.as_ref()
                .and_then(|proc| crate::docker_label::caller_job(proc, pid))
        }));
        let front =
            match Front::start_through(&paths, &spec.serve, &spec.bridge_forwards, prepare, gate) {
                Ok(front) => front,
                Err(error) => {
                    let message = format!("docker.sock: {error}");
                    println!("{message}");
                    return Err(message);
                }
            };
        println!("{READY}");
        let (pid, net_ns) = (spec.holder_pid, spec.net_ns);
        serve_until_done(front, move || {
            crate::holder::ns_inode(pid, "net") == Some(net_ns)
        })
        .await;
        Ok(())
    })
}

/// What the front runs with: its spec, its runtime, and the host's `/proc` when it could be
/// opened (before the sandbox's mount namespace is joined: there `/proc` may show another PID
/// namespace than the callers' pids are in).
type Setup = (
    DockerFrontSpec,
    tokio::runtime::Runtime,
    Option<std::os::fd::OwnedFd>,
);

fn setup(spec_path: &Path) -> Result<Setup, String> {
    let spec: DockerFrontSpec = crate::holder::read_json(spec_path)
        .map_err(|e| format!("docker front spec {}: {e}", spec_path.display()))?;
    spec.validate().map_err(|e| e.to_string())?;
    if let Some(cgroup) = &spec.cgroup {
        crate::cgroup::join(Path::new(cgroup)).map_err(|e| format!("join {cgroup}: {e}"))?;
    }
    // Without it nothing is labelled: CI jobs' leftovers stay, and the front still serves.
    let proc = match std::fs::File::open("/proc") {
        Ok(dir) => Some(std::os::fd::OwnedFd::from(dir)),
        Err(error) => {
            eprintln!("cannot open /proc: CI jobs' containers are not labelled: {error}");
            None
        }
    };
    // Still single-threaded: `setns` into a user namespace needs it.
    crate::enter::join_holder(spec.holder_pid, spec.user_ns, spec.net_ns, spec.mnt_ns)
        .map_err(|e| format!("join the sandbox's namespaces: {e}"))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| format!("runtime: {e}"))?;
    Ok((spec, runtime, proc))
}

/// Before each engine start: a fresh sysfs of the sandbox's network at `sysfs`, read-only on a
/// read-write superblock ([`engine_sysfs`]; the engine's `/sys`: `runc` may mount a sysfs only
/// where one is fully visible, and the host's carries the host's cgroup tree), and IPv4
/// forwarding in the sandbox's network, which containers' traffic crosses.
#[cfg(target_os = "linux")]
fn prepare_engine(state: &Path, sysfs: &Path) -> Result<(), String> {
    use nix::mount::{MntFlags, mount, umount2};
    let device = |path: &Path| std::fs::metadata(path).map(|m| m.dev()).ok();
    let mounted = device(sysfs).is_some() && device(sysfs) != device(state);
    let mut call = |call| match call {
        SysfsCall::Detach => umount2(sysfs, MntFlags::MNT_DETACH),
        SysfsCall::Mount(flags) => mount(Some("sysfs"), sysfs, Some("sysfs"), flags, None::<&str>),
        SysfsCall::Remount(flags) => mount(None::<&str>, sysfs, None::<&str>, flags, None::<&str>),
    };
    if let Some(warning) = engine_sysfs(mounted, &mut call)? {
        eprintln!("yulius: {warning}");
    }
    std::fs::write("/proc/sys/net/ipv4/ip_forward", "1")
        .map_err(|e| format!("cannot turn on forwarding in the sandbox's network: {e}"))
}

/// One call at the engine's sysfs (the holder's `<state>/sys`).
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SysfsCall {
    /// `umount2(MNT_DETACH)` of the mount there.
    Detach,
    /// A new sysfs of the sandbox's network there, with these flags.
    Mount(nix::mount::MsFlags),
    /// A remount of the mount there with these flags.
    Remount(nix::mount::MsFlags),
}

#[cfg(target_os = "linux")]
type SysfsCalls<'a> = dyn FnMut(SysfsCall) -> nix::Result<()> + 'a;

/// Makes the engine's sysfs (#1765, ADR-0484): a new sysfs of the sandbox's network with a
/// read-write superblock, behind a read-only mount point. An earlier start's sysfs is unmounted
/// first (`mounted`).
///
/// For a container's new sysfs, the kernel wants a visible sysfs that is no less permissive, and
/// it counts a read-only superblock as locked read-only. Only a read-write superblock lets `runc`
/// mount a privileged container's read-write `/sys`. Mount points stay read-only: this one, the
/// engine's `--ro-bind` and an ordinary container's `/sys`. A sysfs superblock belongs to the
/// initial user namespace, so an earlier read-only one cannot be remounted read-write; it is
/// replaced.
///
/// When the kernel refuses read-write (a holder that sees only a locked read-only sysfs), the
/// engine keeps a read-only sysfs, and the returned warning says what is lost.
///
/// # Errors
/// No sysfs could be mounted, or the mount point could not be made read-only.
#[cfg(target_os = "linux")]
fn engine_sysfs(mounted: bool, call: &mut SysfsCalls<'_>) -> Result<Option<String>, String> {
    use nix::mount::MsFlags as M;
    let hardened = M::MS_NOSUID | M::MS_NODEV | M::MS_NOEXEC;
    let read_only = SysfsCall::Remount(M::MS_REMOUNT | M::MS_BIND | M::MS_RDONLY | hardened);
    let warning = if mounted && let Err(error) = call(SysfsCall::Detach) {
        Some(format!(
            "the engine keeps an earlier sysfs, so privileged containers may not mount sysfs: \
             it cannot be unmounted ({error})"
        ))
    } else if let Err(error) = call(SysfsCall::Mount(hardened)) {
        call(SysfsCall::Mount(M::MS_RDONLY | hardened))
            .map_err(|e| format!("cannot mount the engine's sysfs: {e}"))?;
        Some(format!(
            "the engine's sysfs is read-only, so privileged containers cannot mount sysfs: \
             the kernel refused it read-write ({error})"
        ))
    } else {
        None
    };
    call(read_only).map_err(|e| format!("cannot make the engine's sysfs read-only: {e}"))?;
    Ok(warning)
}

#[cfg(not(target_os = "linux"))]
fn prepare_engine(_state: &Path, _sysfs: &Path) -> Result<(), String> {
    Err("sandbox namespaces are Linux-only".into())
}

/// Whether `pid` is still the front of the holder whose network namespace is `net_ns`.
#[must_use]
pub fn is_front(pid: u32, net_ns: u64) -> bool {
    crate::holder::exists(pid)
        && crate::holder::command_line(pid).contains("sandbox-host docker")
        && crate::holder::ns_inode(pid, "net") == Some(net_ns)
}

/// Stops the front recorded in `paths` (`SIGTERM`, then `SIGKILL` after [`STOP_GRACE`]) while
/// it is still the front of the holder with `net_ns`, and removes its record.
pub fn stop(paths: &StatePaths, net_ns: u64) {
    if let Ok(record) = crate::holder::read_json::<DockerFrontRecord>(&paths.docker_record())
        && is_front(record.pid, net_ns)
    {
        crate::holder::signal(record.pid, nix::sys::signal::Signal::SIGTERM);
        let deadline = std::time::Instant::now() + STOP_GRACE;
        while crate::holder::exists(record.pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if is_front(record.pid, net_ns) {
            crate::holder::signal(record.pid, nix::sys::signal::Signal::SIGKILL);
        }
    }
    let _ = std::fs::remove_file(paths.docker_record());
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn ok() -> Prepare {
        Box::new(|| Ok(()))
    }

    async fn ask(socket: &Path, text: &str) -> io::Result<String> {
        let mut stream = UnixStream::connect(socket).await?;
        stream.write_all(text.as_bytes()).await?;
        let mut out = String::new();
        tokio::time::timeout(Duration::from_secs(20), stream.read_to_string(&mut out))
            .await
            .map_err(|_| io::Error::other("no answer"))??;
        Ok(out)
    }

    /// The socket is 0660, and a link planted in the directory (which the engine can write) is
    /// replaced, never followed.
    #[tokio::test]
    async fn the_socket_replaces_a_planted_link_and_is_group_only() -> io::Result<()> {
        use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
        let dir = tempfile::tempdir()?;
        let paths = StatePaths::new(dir.path().to_path_buf());
        std::fs::create_dir_all(paths.docker_dir())?;
        let target = dir.path().join("secret");
        std::fs::write(&target, "secret")?;
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))?;
        std::os::unix::fs::symlink(&target, paths.docker_socket())?;
        let front = Front::start(
            &paths,
            &DockerServe::Refuse { reason: "r".into() },
            &[],
            ok(),
        )?;
        let meta = std::fs::symlink_metadata(paths.docker_socket())?;
        assert!(meta.file_type().is_socket());
        assert_eq!(meta.permissions().mode() & 0o777, 0o660);
        assert_eq!(
            std::fs::metadata(&target)?.permissions().mode() & 0o777,
            0o600
        );
        front.stop(Duration::from_secs(1)).await;
        Ok(())
    }

    /// The process umask, read without changing it.
    #[cfg(target_os = "linux")]
    fn process_umask() -> io::Result<String> {
        let status = std::fs::read_to_string("/proc/self/status")?;
        status
            .lines()
            .find_map(|line| line.strip_prefix("Umask:"))
            .map(|mask| mask.trim().to_owned())
            .ok_or_else(|| io::Error::other("no Umask in /proc/self/status"))
    }

    /// SPEC-304 (#825): fronts started at once in one process (as unit tests are) each bind a
    /// 0660 socket, and the process umask is never left changed. Linux only: elsewhere the umask
    /// is the process's (see `own_umask`).
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fronts_started_at_once_bind_group_only_sockets_and_keep_the_umask() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt as _;
        const FRONTS: usize = 8;
        let before = process_umask()?;
        for _ in 0..25 {
            let dirs = (0..FRONTS)
                .map(|_| tempfile::tempdir())
                .collect::<io::Result<Vec<_>>>()?;
            let barrier = Arc::new(std::sync::Barrier::new(FRONTS));
            let starts = dirs.iter().map(|dir| {
                let paths = StatePaths::new(dir.path().to_path_buf());
                let barrier = Arc::clone(&barrier);
                tokio::task::spawn_blocking(move || {
                    barrier.wait();
                    let serve = DockerServe::Refuse { reason: "r".into() };
                    Front::start(&paths, &serve, &[], ok())
                })
            });
            let mut fronts = Vec::new();
            for start in starts.collect::<Vec<_>>() {
                fronts.push(start.await.map_err(io::Error::other)??);
            }
            for dir in &dirs {
                let socket = StatePaths::new(dir.path().to_path_buf()).docker_socket();
                let mode = std::fs::symlink_metadata(&socket)?.permissions().mode() & 0o777;
                assert_eq!(mode, 0o660, "{}", socket.display());
            }
            for front in fronts {
                front.stop(Duration::from_secs(1)).await;
            }
        }
        assert_eq!(process_umask()?, before);
        Ok(())
    }

    /// SPEC-196 DKL-002/005: without a possible engine, `docker` gets a Docker-API error with
    /// the reason and the operator's fix, never a missing socket.
    #[tokio::test]
    async fn a_refusing_front_names_the_reason_in_a_docker_error() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = StatePaths::new(dir.path().to_path_buf());
        let reason = "the server has no cgroup delegation; an operator sets Delegate=yes";
        let front = Front::start(
            &paths,
            &DockerServe::Refuse {
                reason: reason.into(),
            },
            &[],
            ok(),
        )?;
        let answer = ask(
            &paths.docker_socket(),
            "GET /_ping HTTP/1.1\r\nHost: docker\r\n\r\n",
        )
        .await?;
        assert!(answer.starts_with("HTTP/1.1 503 "), "{answer}");
        let body = answer.split("\r\n\r\n").nth(1).unwrap_or_default();
        let json: serde_json::Value = serde_json::from_str(body).map_err(io::Error::other)?;
        let message = json["message"].as_str().unwrap_or_default();
        assert!(message.contains(reason), "{message}");
        assert!(message.contains("yulius doctor"), "{message}");
        front.stop(Duration::from_secs(1)).await;
        assert!(!paths.docker_socket().exists());
        Ok(())
    }

    /// SPEC-196 DKL-002: in engine mode the first connection starts the engine (prepared first)
    /// and reaches it; stopping the front stops the engine.
    #[tokio::test]
    async fn an_engine_front_starts_its_engine_on_first_use() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = StatePaths::new(dir.path().to_path_buf());
        let control = paths.engine_control().join(ENGINE_SOCKET);
        let fake = format!(
            "import os, socket, sys\ns = socket.socket(socket.AF_UNIX)\ns.bind({:?})\ns.listen(8)\n\
             while True:\n    c, _ = s.accept()\n    c.sendall(b'engine:' + c.recv(1024))\n    c.close()\n",
            control.display().to_string()
        );
        std::fs::create_dir_all(dir.path().join("cg"))?;
        let engine = yulius_contracts::sandbox::EngineSpec {
            command: vec![
                "/usr/bin/env".into(),
                "python3".into(),
                "-I".into(),
                "-c".into(),
                fake,
            ],
            cgroup: dir.path().join("cg").to_string_lossy().into_owned(),
            idle_secs: 300,
        };
        let prepared = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&prepared);
        let front = Front::start(
            &paths,
            &DockerServe::Engine { engine },
            &[],
            Box::new(move || {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }),
        )?;
        assert_eq!(ask(&paths.docker_socket(), "ping").await?, "engine:ping");
        assert_eq!(prepared.load(std::sync::atomic::Ordering::SeqCst), 1);
        front.stop(Duration::from_millis(300)).await;
        assert!(!paths.docker_socket().exists());
        Ok(())
    }

    /// SPEC-196 DKL-002: a front of a SPEC-187 holder passes bytes to the holder's own socket.
    #[tokio::test]
    async fn a_relaying_front_reaches_the_holders_engine_byte_for_byte() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = StatePaths::new(dir.path().to_path_buf());
        let old = UnixListener::bind(paths.engine_socket())?;
        let engine = tokio::spawn(async move {
            while let Ok((mut stream, _)) = old.accept().await {
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let _ = stream.write_all(b"old-engine:").await;
                let _ = stream.write_all(&buf[..n]).await;
            }
        });
        let front = Front::start(
            &paths,
            &DockerServe::Relay {
                socket: paths.engine_socket().to_string_lossy().into_owned(),
            },
            &[],
            ok(),
        )?;
        assert_eq!(
            ask(&paths.docker_socket(), "ping").await?,
            "old-engine:ping"
        );
        drop(engine);
        front.stop(Duration::from_secs(1)).await;
        Ok(())
    }

    /// SPEC-504 CLB-002/003: the engine receives a CI job's create with the job's label, and
    /// the same bytes from a caller that is no CI job's unchanged.
    #[tokio::test]
    async fn a_ci_jobs_create_reaches_the_engine_labelled_and_no_one_elses() -> io::Result<()> {
        let create = "POST /v1.47/containers/create HTTP/1.1\r\nHost: x\r\nContent-Length: 13\r\n\r\n{\"Image\":\"a\"}";
        for (job, labelled) in [(Some("j1"), true), (None, false)] {
            let dir = tempfile::tempdir()?;
            let paths = StatePaths::new(dir.path().to_path_buf());
            let engine = UnixListener::bind(paths.engine_socket())?;
            let received = tokio::spawn(async move {
                let (mut stream, _) = engine.accept().await?;
                let mut got = String::new();
                stream.read_to_string(&mut got).await?;
                stream.write_all(b"done").await?;
                io::Result::Ok(got)
            });
            let me = std::process::id();
            let gate = Gate::telling_jobs(Arc::new(move |pid| {
                (pid == me).then(|| job.map(str::to_owned)).flatten()
            }));
            let front = Front::start_through(
                &paths,
                &DockerServe::Relay {
                    socket: paths.engine_socket().to_string_lossy().into_owned(),
                },
                &[],
                ok(),
                gate,
            )?;
            let mut client = UnixStream::connect(paths.docker_socket()).await?;
            client.write_all(create.as_bytes()).await?;
            client.shutdown().await?;
            let mut answer = String::new();
            client.read_to_string(&mut answer).await?;
            assert_eq!(answer, "done");
            let got = received.await.map_err(io::Error::other)??;
            if labelled {
                assert!(got.contains(r#""yulius.ci.job":"j1""#), "{got}");
            } else {
                assert_eq!(got, create);
            }
            front.stop(Duration::from_secs(1)).await;
        }
        Ok(())
    }

    /// SPEC-196 DKL-001/002: a newer front binding the directory replaces the socket; the older
    /// one notices and stops, and clients reach the newer one at the same path.
    #[tokio::test]
    async fn a_front_whose_socket_was_replaced_stops() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = StatePaths::new(dir.path().to_path_buf());
        let refuse = |reason: &str| DockerServe::Refuse {
            reason: reason.into(),
        };
        let first = Front::start(&paths, &refuse("first"), &[], ok())?;
        assert!(!first.replaced());
        let second = Front::start(&paths, &refuse("second"), &[], ok())?;
        assert!(first.replaced());
        let done = tokio::spawn(serve_until_done(first, || true));
        tokio::time::timeout(WATCH_EVERY * 3, done)
            .await
            .map_err(|_| io::Error::other("the replaced front did not stop"))?
            .map_err(io::Error::other)?;
        let answer = ask(&paths.docker_socket(), "GET / HTTP/1.1\r\n\r\n").await?;
        assert!(answer.contains("second"), "{answer}");
        assert!(
            !second.replaced(),
            "the old front left the new socket alone"
        );
        second.stop(Duration::from_secs(1)).await;
        Ok(())
    }

    /// SPEC-196 DKL-002: a front stops when its holder is gone (it would keep the sandbox's
    /// namespaces alive otherwise).
    #[tokio::test]
    async fn a_front_stops_with_its_holder() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = StatePaths::new(dir.path().to_path_buf());
        let front = Front::start(
            &paths,
            &DockerServe::Refuse { reason: "r".into() },
            &[],
            ok(),
        )?;
        tokio::time::timeout(WATCH_EVERY * 3, serve_until_done(front, || false))
            .await
            .map_err(|_| io::Error::other("the front outlived its holder"))?;
        assert!(!paths.docker_socket().exists());
        Ok(())
    }
}

/// SPEC-504 proof against a real Docker engine, opt-in: `YULIUS_REAL_DOCKER_SOCKET` names its
/// socket, and the `docker` CLI with Compose and the `busybox` image must be there. Run with
/// `cargo nextest run -p yulius-sandbox --run-ignored all -E 'test(/real_engine/)'`.
#[cfg(test)]
mod real_engine {
    use super::*;
    use crate::engine::{Jobs, Leftovers, remove_ci_leftovers};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn docker(socket: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        let out = std::process::Command::new("docker")
            .args(args)
            .env("DOCKER_HOST", format!("unix://{}", socket.display()))
            .output()?;
        if !out.status.success() {
            return Err(
                format!("docker {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into(),
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// A relaying front before the real engine whose every caller is CI job `job` (or none).
    fn front(dir: &Path, engine: &Path, job: Option<String>) -> io::Result<(StatePaths, Front)> {
        let paths = StatePaths::new(dir.to_path_buf());
        let gate = Gate::telling_jobs(Arc::new(move |_| job.clone()));
        let front = Front::start_through(
            &paths,
            &DockerServe::Relay {
                socket: engine.to_string_lossy().into_owned(),
            },
            &[],
            Box::new(|| Ok(())),
            gate,
        )?;
        Ok((paths, front))
    }

    /// The real `docker` CLI and `docker compose` through a CI job's front: their containers and
    /// networks carry the job's label; an agent's through another front do not, nor does the
    /// agent's container from an image committed from the job's (it inherits the label, which
    /// the removal tells apart). The job's end removes exactly the job's containers and networks;
    /// the volume and the images stay; the sweep removes an ended job's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "needs a real Docker engine: YULIUS_REAL_DOCKER_SOCKET"]
    async fn real_engine_a_jobs_creates_are_labelled_and_removed_at_its_end() -> TestResult {
        let engine = PathBuf::from(std::env::var("YULIUS_REAL_DOCKER_SOCKET")?);
        let id = format!("p{}", std::process::id());
        let job = format!("proof-{id}");
        let (ci_dir, agent_dir) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let (ci, ci_front) = front(ci_dir.path(), &engine, Some(job.clone()))?;
        let (agent, agent_front) = front(agent_dir.path(), &engine, None)?;
        let (ci_sock, agent_sock) = (ci.docker_socket(), agent.docker_socket());
        let compose_dir = tempfile::tempdir()?;
        let result = tokio::task::spawn_blocking({
            let (job, id) = (job.clone(), id.clone());
            let (ci_sock, agent_sock) = (ci_sock.clone(), agent_sock.clone());
            move || -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
                let run =
                    |socket: &Path, args: &[&str]| docker(socket, args).map_err(|e| e.to_string());
                run(&ci_sock, &["volume", "create", &format!("{id}-vol")])?;
                run(
                    &ci_sock,
                    &[
                        "run",
                        "-d",
                        "--name",
                        &format!("{id}-ci"),
                        "-v",
                        &format!("{id}-vol:/data"),
                        "--label",
                        "app=quartio",
                        "busybox",
                        "sleep",
                        "600",
                    ],
                )?;
                run(&ci_sock, &["network", "create", &format!("{id}-net")])?;
                std::fs::write(
                    compose_dir.path().join("compose.yaml"),
                    "services:\n  browser:\n    image: busybox\n    command: sleep 600\n",
                )?;
                let file = compose_dir.path().join("compose.yaml");
                run(
                    &ci_sock,
                    &[
                        "compose",
                        "-p",
                        &id,
                        "-f",
                        &file.to_string_lossy(),
                        "up",
                        "-d",
                    ],
                )?;
                run(
                    &ci_sock,
                    &["commit", &format!("{id}-ci"), &format!("{id}-img")],
                )?;
                run(
                    &agent_sock,
                    &[
                        "run",
                        "-d",
                        "--name",
                        &format!("{id}-agent"),
                        "busybox",
                        "sleep",
                        "600",
                    ],
                )?;
                run(
                    &agent_sock,
                    &[
                        "run",
                        "-d",
                        "--name",
                        &format!("{id}-inherits"),
                        &format!("{id}-img"),
                        "sleep",
                        "600",
                    ],
                )?;
                let network_label = |name: &str| {
                    run(
                        &agent_sock,
                        &[
                            "network",
                            "inspect",
                            "-f",
                            "{{ index .Labels \"yulius.ci.job\" }}",
                            name,
                        ],
                    )
                    .map(|text| text.replace("<no value>", ""))
                };
                let label_of = |name: &str| {
                    run(
                        &agent_sock,
                        &[
                            "inspect",
                            "-f",
                            "{{ index .Config.Labels \"yulius.ci.job\" }}",
                            name,
                        ],
                    )
                    .map(|text| text.replace("<no value>", ""))
                };
                assert_eq!(label_of(&format!("{id}-ci"))?, job);
                assert_eq!(
                    run(
                        &agent_sock,
                        &[
                            "inspect",
                            "-f",
                            "{{ index .Config.Labels \"app\" }}",
                            &format!("{id}-ci")
                        ]
                    )?,
                    "quartio"
                );
                assert_eq!(
                    label_of(&format!("{id}-browser-1"))?,
                    job,
                    "compose's container"
                );
                assert_eq!(network_label(&format!("{id}-net"))?, job);
                assert_eq!(
                    network_label(&format!("{id}_default"))?,
                    job,
                    "compose's network"
                );
                assert_eq!(label_of(&format!("{id}-agent"))?, "", "the agent's");
                assert_eq!(
                    label_of(&format!("{id}-inherits"))?,
                    job,
                    "inherited from the image"
                );
                Ok(())
            }
        })
        .await?;
        let removed = remove_ci_leftovers(&engine, &Jobs::One(&job)).await;
        let check = tokio::task::spawn_blocking({
            let (id, agent_sock) = (id.clone(), agent_sock.clone());
            move || -> Result<(Vec<String>, Vec<String>, String, String), String> {
                let run = |args: &[&str]| docker(&agent_sock, args).map_err(|e| e.to_string());
                let names = run(&[
                    "ps",
                    "-a",
                    "--filter",
                    &format!("name={id}"),
                    "--format",
                    "{{.Names}}",
                ])?;
                let networks = run(&[
                    "network",
                    "ls",
                    "--filter",
                    &format!("name={id}"),
                    "--format",
                    "{{.Name}}",
                ])?;
                let volume = run(&["volume", "ls", "-q", "--filter", &format!("name={id}-vol")])?;
                let image = run(&["images", "-q", &format!("{id}-img")])?;
                let sorted = |text: String| {
                    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
                    lines.sort();
                    lines
                };
                Ok((sorted(names), sorted(networks), volume, image))
            }
        })
        .await?;
        // The sweep: a later container of the job, once the job ended.
        let swept = match docker(
            &ci_sock,
            &[
                "run",
                "-d",
                "--name",
                &format!("{id}-late"),
                "busybox",
                "sleep",
                "600",
            ],
        ) {
            Ok(_) => {
                let ended = |j: &str| j == job;
                Some(remove_ci_leftovers(&engine, &Jobs::Ended(&ended)).await)
            }
            Err(error) => return Err(error),
        };
        // Leave nothing of the proof behind, whatever it found.
        for args in [
            vec![
                "rm",
                "-f",
                &format!("{id}-ci"),
                &format!("{id}-browser-1"),
                &format!("{id}-agent"),
                &format!("{id}-inherits"),
                &format!("{id}-late"),
            ],
            vec![
                "network",
                "rm",
                &format!("{id}-net"),
                &format!("{id}_default"),
            ],
            vec!["rmi", &format!("{id}-img")],
            vec!["volume", "rm", &format!("{id}-vol")],
        ] {
            let _ = docker(&agent_sock, &args);
        }
        ci_front.stop(Duration::from_secs(1)).await;
        agent_front.stop(Duration::from_secs(1)).await;
        result.map_err(|e| e.to_string())?;
        assert!(removed.error.is_none(), "{:?}", removed.error);
        assert_eq!(
            removed.removed,
            Leftovers {
                containers: 2,
                networks: 2
            }
        );
        let (names, networks, volume, image) = check?;
        assert_eq!(
            names,
            [format!("{id}-agent"), format!("{id}-inherits")],
            "only the agent's stay"
        );
        assert!(networks.is_empty(), "{networks:?}");
        assert!(!volume.is_empty(), "the volume stays");
        assert!(!image.is_empty(), "the image stays");
        assert_eq!(
            swept.ok_or("no sweep")?.removed,
            Leftovers {
                containers: 1,
                networks: 0
            }
        );
        Ok(())
    }
}

/// The engine's sysfs (#1765, ADR-0484): a read-write superblock behind read-only mount points.
#[cfg(all(test, target_os = "linux"))]
mod sysfs_tests {
    use super::{SysfsCall, engine_sysfs};
    use nix::errno::Errno;
    use nix::mount::MsFlags as M;

    const HARDENED: M = M::MS_NOSUID.union(M::MS_NODEV).union(M::MS_NOEXEC);
    const READ_WRITE: SysfsCall = SysfsCall::Mount(HARDENED);
    const READ_ONLY: SysfsCall = SysfsCall::Mount(M::MS_RDONLY.union(HARDENED));
    const MOUNT_POINT_READ_ONLY: SysfsCall = SysfsCall::Remount(
        M::MS_REMOUNT
            .union(M::MS_BIND)
            .union(M::MS_RDONLY)
            .union(HARDENED),
    );

    /// Runs [`engine_sysfs`] on recorded calls, those numbered in `refuse` failing with `EPERM`;
    /// returns the calls and the result.
    fn record(mounted: bool, refuse: &[usize]) -> (Vec<SysfsCall>, Result<Option<String>, String>) {
        let mut calls = Vec::new();
        let result = engine_sysfs(mounted, &mut |call| {
            calls.push(call);
            if refuse.contains(&(calls.len() - 1)) {
                Err(Errno::EPERM)
            } else {
                Ok(())
            }
        });
        (calls, result)
    }

    /// runc mounts a privileged container's read-write sysfs only where the visible one's
    /// superblock is not read-only: the sysfs is mounted read-write, then the holder's mount
    /// point made read-only (the engine sees it through `--ro-bind` as well).
    #[test]
    fn a_fresh_sysfs_has_a_read_write_superblock_behind_a_read_only_mount_point() {
        let (calls, result) = record(false, &[]);
        assert_eq!(result, Ok(None));
        assert_eq!(calls, [READ_WRITE, MOUNT_POINT_READ_ONLY]);
    }

    /// A sysfs superblock belongs to the initial user namespace, so the holder cannot remount an
    /// earlier read-only one read-write: each engine start replaces the mount, and a holder an
    /// earlier version prepared serves privileged containers after its next engine start.
    #[test]
    fn each_engine_start_replaces_the_earlier_sysfs() {
        let (calls, result) = record(true, &[]);
        assert_eq!(result, Ok(None));
        assert_eq!(
            calls,
            [SysfsCall::Detach, READ_WRITE, MOUNT_POINT_READ_ONLY]
        );
    }

    /// Where the kernel refuses a read-write sysfs (the holder sees only a locked read-only one),
    /// the engine keeps a read-only sysfs and starts; the warning names what is lost.
    #[test]
    fn a_refused_read_write_sysfs_falls_back_to_a_read_only_one() -> Result<(), String> {
        let (calls, result) = record(false, &[0]);
        assert_eq!(calls, [READ_WRITE, READ_ONLY, MOUNT_POINT_READ_ONLY]);
        let warning = result?.ok_or("a warning")?;
        assert!(
            warning.contains("privileged containers cannot mount sysfs")
                && warning.contains("EPERM"),
            "{warning}"
        );

        // An earlier sysfs that cannot be unmounted stays, read-only.
        let (calls, result) = record(true, &[0]);
        assert_eq!(calls, [SysfsCall::Detach, MOUNT_POINT_READ_ONLY]);
        let warning = result?.ok_or("a warning")?;
        assert!(
            warning.contains("privileged containers") && warning.contains("EPERM"),
            "{warning}"
        );
        Ok(())
    }

    /// Without any sysfs, or without a read-only mount point, the engine does not start.
    #[test]
    fn no_sysfs_or_no_read_only_mount_point_stops_the_start() {
        let (_, result) = record(false, &[0, 1]);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.contains("cannot mount the engine's sysfs")),
            "no sysfs at all: {result:?}"
        );

        let (_, result) = record(false, &[1]);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.contains("cannot make the engine's sysfs read-only")),
            "a read-write mount point: {result:?}"
        );
    }
}
