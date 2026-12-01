//! Sandbox isolation end to end (SPEC-002 ADR-22, SPEC-001 PRJ-011, NFR-007; F 2026-10-10)
//! with the real server, the real ptyhost, `bwrap`, `newuidmap`, `slirp4netns` and a real base
//! copied from the host. Users' shells and agents' task sessions (the fake agent's `/sh`) run
//! inside the namespace holder.
//!
//! Opt-in, Linux only, as the service user with its `/etc/subuid` range:
//!
//! ```text
//! YULIUS_ISOLATION_TEST=1 [YULIUS_ISOLATION_TEST_SYSTEM=/path/to/a/data/system] \
//!   [YULIUS_TEST_TMP=/tmp/yqa-iso-home] <test binary> isolation:: --test-threads 1
//! ```
//!
//! `YULIUS_ISOLATION_TEST_SYSTEM` reuses a built `system/` directory (a base build copies about
//! 6 GB). The limits test needs a delegated cgroup: run it in a transient unit,
//! `systemd-run --uid=<user> -p Delegate=yes -p DelegateSubgroup=server --wait --pipe … isolation_limits`
//! with `YULIUS_ISOLATION_TEST_LIMITS=1`. The Docker test needs the same unit, Docker
//! installed on the host and its kernel modules: `… isolation_docker` (and `isolation_docker_live`,
//! SPEC-196) with `YULIUS_ISOLATION_TEST_DOCKER=1`.

#![cfg(target_os = "linux")]

use crate::support;
use crate::support::git;

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use support::agents::{FakeAgentHarness, FakeAgentOptions};
use support::{
    Creds, Harness, HarnessOptions, Served, TestResult, call, harness_with, perms,
    seed_github_user, seed_sandbox, serve, ws_connect,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use yulius::wiring::sandbox::{Egress, IsolationArgs, NamespaceIsolation, resolve};
use yulius::wiring::session::PtySessionHost;
use yulius_app::model::{AccountRecord, AccountStatus, SandboxRecord};
use yulius_contracts::terminal::{KIND_OUTPUT, KIND_SNAPSHOT, decode_binary};
use yulius_domain::harness::Provider;
use yulius_domain::ids::{AccountId, TaskId};
use yulius_domain::time::Timestamp;
use yulius_ptyhost::test_support::locate_fake_agent;
use yulius_sandbox::cgroup::{Delegation, Limits};
use yulius_sandbox::manager::Manager;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const ORIGIN: &str = "https://yulius.test";
/// apt over the network can be slow.
const APT_WAIT: Duration = Duration::from_secs(600);
const WAIT: Duration = Duration::from_secs(60);

/// Whether this run should exercise isolation; `Err` is the reason to skip.
fn enabled(test: &str) -> Result<(), String> {
    if std::env::var("YULIUS_ISOLATION_TEST").as_deref() != Ok("1") {
        return Err(format!(
            "SKIPPED {test}: set YULIUS_ISOLATION_TEST=1 (Linux, subordinate ids, network)"
        ));
    }
    Ok(())
}

struct Iso {
    h: Harness,
    alice: Creds,
    data: PathBuf,
    manager: Arc<Manager>,
    served: Served,
    s1: SandboxRecord,
    s2: SandboxRecord,
}

fn clone_repo(data: &Path, sandbox: &str) -> TestResult {
    let origin = data.join(format!("origin-{sandbox}.git"));
    std::fs::create_dir_all(&origin)?;
    git(&origin, &["init", "--bare", "-q", "-b", "main"])?;
    let seed = data.join(format!("seed-{sandbox}"));
    std::fs::create_dir_all(&seed)?;
    git(&seed, &["init", "-q", "-b", "main"])?;
    std::fs::write(seed.join("README.md"), format!("# {sandbox}\n"))?;
    git(&seed, &["add", "README.md"])?;
    git(&seed, &["commit", "-q", "-m", "init"])?;
    git(
        &seed,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    )?;
    git(&seed, &["push", "-q", "origin", "main"])?;
    let repo = data.join("sandboxes").join(sandbox).join("repo");
    std::fs::create_dir_all(repo.parent().ok_or("parent")?)?;
    git(
        data,
        &[
            "clone",
            "-q",
            &origin.to_string_lossy(),
            &repo.to_string_lossy(),
        ],
    )?;
    Ok(())
}

fn ensure_base(data: &Path, exe: &Path) -> TestResult {
    if let Ok(system) = std::env::var("YULIUS_ISOLATION_TEST_SYSTEM") {
        let system = PathBuf::from(system);
        if yulius_sandbox::base::Bases::new(system.parent().ok_or("system parent")?)
            .current()
            .is_some()
        {
            std::os::unix::fs::symlink(&system, data.join("system"))?;
            return Ok(());
        }
        // Build it there once for later runs.
        let parent = system.parent().ok_or("system parent")?;
        build_base(parent, exe)?;
        std::os::unix::fs::symlink(&system, data.join("system"))?;
        return Ok(());
    }
    build_base(data, exe)
}

fn build_base(data: &Path, exe: &Path) -> TestResult {
    let started = Instant::now();
    let out = std::process::Command::new(exe)
        .args(["sandbox-base", "build", "--data-dir"])
        .arg(data)
        .output()?;
    eprintln!(
        "base build: {} s: {}{}",
        started.elapsed().as_secs(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() {
        Ok(())
    } else {
        Err("the base build failed".into())
    }
}

/// A server with isolation over a real base, users alice (write) on `s1` ("fixture") and `s2`
/// ("other"), a Claude account, and host loopback listeners: `forward` (relayed into every
/// sandbox) and `blocked` (not relayed).
async fn fixture(
    limits: Limits,
    delegation: Option<Delegation>,
    forward: u16,
) -> Result<Iso, Box<dyn std::error::Error>> {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_yulius"));
    let fake = locate_fake_agent().ok_or("fake-agent is not built")?;
    let fake_dir = fake.parent().ok_or("fake-agent dir")?.to_path_buf();
    let tmp = std::env::var("YULIUS_TEST_TMP").unwrap_or_else(|_| "/tmp".into());
    let dir = tempfile::Builder::new().prefix("yiso").tempdir_in(tmp)?;
    let yulius_exe = exe.clone();
    let h = harness_with(HarnessOptions {
        git: Some(Arc::new(crate::support::confined_git())),
        session_host: Some(Arc::new(PtySessionHost::new(exe.clone()))),
        harness: Some(Arc::new(FakeAgentHarness::new(
            exe.clone(),
            fake,
            FakeAgentOptions::default(),
        ))),
        dir: Some(dir),
        configure: Some(Box::new(move |c| {
            c.contained = true;
            c.contained_readonly = vec![fake_dir];
            c.yulius_exe = yulius_exe;
        })),
        ..HarnessOptions::default()
    })?;
    assert!(h.app.set_shell_program(PathBuf::from("/bin/bash")));
    let data = h.app.config.data_dir.clone();
    let alice = seed_github_user(&h, "u-alice", "alice").await?;
    let s1 = seed_sandbox(&h, "s1", "fixture", "u-alice").await?;
    let s2 = seed_sandbox(&h, "s2", "other", "u-alice").await?;
    for repo in ["acme/fixture", "acme/other"] {
        h.github.set_perm("alice", repo, perms("write"));
    }
    clone_repo(&data, "s1")?;
    clone_repo(&data, "s2")?;
    h.app
        .deps
        .store
        .insert_account(&AccountRecord {
            id: AccountId::parse("a1")?,
            provider: Provider::Anthropic,
            label: "Claude".into(),
            credential: Some(
                h.app
                    .deps
                    .crypto
                    .seal(concat!("sk-ant-oat01-", "isolation-test").as_bytes())?,
            ),
            status: AccountStatus::Ok,
            usage_json: None,
            last_error: None,
            created_at: Timestamp(1),
            updated_at: Timestamp(1),
            email: None,
            email_checked_at: None,
            email_typed: false,
        })
        .await?;
    // Decoys of the host's secrets next to the sandboxes.
    std::fs::write(data.join("master.key"), [7u8; 32])?;
    std::fs::write(data.join("jev.key"), "decoy")?;
    std::fs::create_dir_all(data.join("users/u-bob/home"))?;
    std::fs::write(data.join("users/u-bob/home/private.txt"), "bob's")?;
    ensure_base(&data, &exe)?;
    let args = IsolationArgs {
        egress: Egress::Direct,
        ..IsolationArgs::default()
    };
    let mut config = resolve(&args, &data, &exe, forward).map_err(|m| m.join("; "))?;
    config.auto_build = false;
    config.delegation = delegation;
    config.limits = limits;
    config.idle.stop_after = Duration::from_secs(2);
    config.forwards = BTreeMap::from([(
        forward,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), forward),
    )]);
    let manager = Manager::new(config);
    assert!(h.app.set_isolation(Arc::new(NamespaceIsolation::new(
        Arc::clone(&manager),
        true
    ))));
    let served = serve(h.router.clone()).await?;
    Ok(Iso {
        h,
        alice,
        data,
        manager,
        served,
        s1,
        s2,
    })
}

async fn shell(iso: &Iso, sandbox: &str) -> Result<Socket, Box<dyn std::error::Error>> {
    let created = call(
        &iso.h.router,
        Method::POST,
        &format!("/api/sandboxes/{sandbox}/shells"),
        None,
        &iso.alice,
    )
    .await?;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().ok_or("shell id")?.to_owned();
    let mut socket = ws_connect(
        iso.served.addr,
        &format!("/api/shells/{id}/terminal?cols=200&rows=50"),
        &iso.alice,
        ORIGIN,
    )
    .await?;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let message = tokio::time::timeout_at(deadline, socket.next())
            .await
            .map_err(|_| "no terminal state")?
            .ok_or("socket closed")??;
        if let Message::Text(text) = message {
            let state: Value = serde_json::from_str(text.as_str())?;
            if state["type"] == "state" {
                break;
            }
        }
    }
    socket
        .send(Message::text(
            json!({"type": "hello", "last_seq": null, "cols": 200, "rows": 50}).to_string(),
        ))
        .await?;
    Ok(socket)
}

/// Types `command` followed by an end marker and waits (within `wait`) for the marker; returns
/// the terminal text received meanwhile (carriage returns removed). The marker is computed by
/// the shell, so the echo of the typed line never matches it.
async fn run(
    socket: &mut Socket,
    command: &str,
    wait: Duration,
) -> Result<String, Box<dyn std::error::Error>> {
    socket
        .send(Message::text(
            json!({"type": "input", "data": format!("{command}; echo YQA-END-$((6*7))\r")})
                .to_string(),
        ))
        .await?;
    let mut text = String::new();
    let deadline = tokio::time::Instant::now() + wait;
    while !text.contains("YQA-END-42") {
        let message = tokio::time::timeout_at(deadline, socket.next())
            .await
            .map_err(|_| format!("timed out running {command:?}; screen: {text}"))?
            .ok_or("socket closed")??;
        if let Message::Binary(bytes) = message
            && let Some((kind, _, payload)) = decode_binary(&bytes)
            && (kind == KIND_OUTPUT || kind == KIND_SNAPSHOT)
        {
            text.push_str(&String::from_utf8_lossy(payload).replace('\r', ""));
        }
    }
    // Only what the command printed: everything after the echo of the typed line (which ends
    // with the unexpanded marker), so expectations never match the command's own text.
    let output = text
        .rfind("YQA-END-$((6*7))")
        .and_then(|at| {
            text[at..]
                .find('\n')
                .map(|nl| text[at + nl + 1..].to_owned())
        })
        .unwrap_or(text);
    Ok(strip_escapes(&output))
}

/// Terminal text without CSI (`ESC [ … letter`) and OSC (`ESC ] … BEL`/`ESC \\`) sequences.
fn strip_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() || c == '~' {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

async fn agent(iso: &Iso, sandbox: &str) -> Result<TaskId, Box<dyn std::error::Error>> {
    let created = call(
        &iso.h.router,
        Method::POST,
        &format!("/api/sandboxes/{sandbox}/tasks"),
        Some(json!({"prompt": "isolation probe", "harness": "claude"})),
        &iso.alice,
    )
    .await?;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = TaskId::parse(created.body["id"].as_str().ok_or("task id")?)?;
    if let Err(err) = wait_screen(iso, &id, "FAKE-AGENT READY", WAIT).await {
        // Why it did not start: the task, and each attempt's end and its host's record.
        let task = iso.h.app.deps.store.task(&id).await?;
        let mut why = format!("{err}\ntask: {task:?}\n");
        for attempt in iso.h.app.deps.store.attempts(&id).await? {
            why.push_str(&format!(
                "attempt {:?} {:?}: exit {:?}\n",
                attempt.state, attempt.exit_reason, attempt.exit_code
            ));
            for name in ["exit.json", "status.json"] {
                let path = Path::new(&attempt.run_dir).join(name);
                why.push_str(&format!(
                    "{name}: {}\n",
                    std::fs::read_to_string(path).unwrap_or_default()
                ));
            }
        }
        return Err(why.into());
    }
    Ok(id)
}

async fn wait_screen(
    iso: &Iso,
    id: &TaskId,
    needle: &str,
    wait: Duration,
) -> Result<String, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + wait;
    loop {
        let screen = iso.h.app.runtime(id).hub.screen_text();
        if screen.contains(needle) {
            return Ok(screen);
        }
        if Instant::now() > deadline {
            return Err(format!("timed out waiting for {needle:?}; screen:\n{screen}").into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Sends `/sh <command>` to the agent and returns the screen once `marker` shows.
async fn agent_sh(
    iso: &Iso,
    id: &TaskId,
    command: &str,
    marker: &str,
    wait: Duration,
) -> Result<String, Box<dyn std::error::Error>> {
    iso.h
        .app
        .send_input(id, format!("/sh {command}\r").as_bytes())
        .await?;
    wait_screen(iso, id, marker, wait).await
}

/// A loopback listener answering "hello" to every connection.
async fn hello_server() -> Result<(u16, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    Ok((
        port,
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let _ = stream.write_all(b"hello\n").await;
            }
        }),
    ))
}

fn connect_probe(port: u16, label: &str) -> String {
    format!(
        "python3 -c \"import socket;socket.create_connection(('127.0.0.1',{port}),3);print('{label}-open')\" 2>/dev/null || echo {label}-closed"
    )
}

/// One fixture, every property in turn: the base build is the expensive part.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn isolation_end_to_end() -> TestResult {
    if let Err(why) = enabled("isolation_end_to_end") {
        eprintln!("{why}");
        return Ok(());
    }
    assert!(
        !Path::new("/usr/games/cowsay").exists() && !Path::new("/usr/games/sl").exists(),
        "the host must not have the test packages"
    );
    let (forward, _hello) = hello_server().await?;
    let (blocked, _other) = hello_server().await?;
    let iso = fixture(Limits::default(), None, forward).await?;
    guarded(&iso, end_to_end(&iso, forward, blocked)).await
}

/// Runs `body`, then always ends the shells, stops the holders and removes the system layers
/// (they hold files owned by mapped ids, which the temporary directory cannot remove), also
/// when `body` panics.
async fn guarded(iso: &Iso, body: impl Future<Output = TestResult>) -> TestResult {
    use futures::FutureExt as _;
    let outcome = std::panic::AssertUnwindSafe(body).catch_unwind().await;
    iso.h.app.end_all_shells().await;
    iso.manager.stop_all().await;
    let config = iso.manager.config();
    let mapper = yulius_sandbox::userns::Mapper {
        bwrap: config.bwrap.clone(),
        newuidmap: config.newuidmap.clone(),
        newgidmap: config.newgidmap.clone(),
        uid: config.uid,
        gid: config.gid,
    };
    if let Err(error) = yulius_sandbox::base::remove_tree(
        &mapper,
        &config.exe,
        &iso.data,
        &iso.data.join("sysroots"),
    ) {
        eprintln!("cleanup: {error}");
    }
    match outcome {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[allow(clippy::too_many_lines)]
async fn end_to_end(iso: &Iso, forward: u16, blocked: u16) -> TestResult {
    let data = iso.data.display().to_string();
    let started = Instant::now();
    let mut sh = shell(iso, "s1").await?;
    eprintln!(
        "first shell (holder start) in {} ms",
        started.elapsed().as_millis()
    );

    // AC-UI-8 inside the holder: the user's login, root, sudo, host name, home.
    let out = run(
        &mut sh,
        "echo \"who=$(whoami) uid=$(id -u) sudo=$(sudo id -u) host=$(hostname) home=$HOME\"",
        WAIT,
    )
    .await?;
    assert!(
        out.contains("who=alice uid=0 sudo=0 host=fixture home=/home/alice"),
        "{out}"
    );

    // apt from a user's shell, persisting in the sandbox's system layer.
    let started = Instant::now();
    let out = run(
        &mut sh,
        "sudo apt-get update -qq >/tmp/upd.log 2>&1; echo upd=$?; tail -4 /tmp/upd.log; sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q cowsay >/tmp/apt.log 2>&1; echo apt=$?; tail -3 /tmp/apt.log; /usr/games/cowsay moo | head -2; echo cowsay-done",
        APT_WAIT,
    )
    .await?;
    eprintln!("apt in {} s:\n{out}", started.elapsed().as_secs());
    // `apt-get update` may exit 100 because of a broken third-party source the host itself has
    // (the base copies the host's sources); the install is what must work.
    assert!(out.contains("upd=") && out.contains("apt=0"), "{out}");
    assert!(out.contains("< moo >"), "{out}");
    // Explicit forward in, host loopback and the gateway out; abstract sockets; X displays.
    let abstract_name = format!("yqa-iso-{}", std::process::id());
    let abstract_socket = std::os::unix::net::UnixListener::bind_addr(
        &<std::os::unix::net::SocketAddr as std::os::linux::net::SocketAddrExt>::from_abstract_name(
            abstract_name.as_bytes(),
        )?,
    )?;
    let probes = [
        connect_probe(forward, "forward"),
        connect_probe(blocked, "blocked"),
        format!(
            "python3 -c \"import socket;socket.create_connection(('10.0.2.2',{blocked}),3);print('gateway-open')\" 2>/dev/null || echo gateway-closed"
        ),
        format!(
            "python3 -c \"import socket;s=socket.socket(socket.AF_UNIX);s.connect('\\0{abstract_name}');print('abstract-open')\" 2>/dev/null || echo abstract-closed"
        ),
        "test -e /tmp/.X11-unix && echo x11-visible || echo x11-hidden".to_owned(),
    ];
    let out = run(
        &mut sh,
        &format!("{}; echo net-done", probes.join("; ")),
        WAIT,
    )
    .await?;
    drop(abstract_socket);
    eprintln!("network and display probes:\n{}", out.trim());
    for expected in [
        "forward-open",
        "blocked-closed",
        "gateway-closed",
        "abstract-closed",
        "x11-hidden",
    ] {
        assert!(out.contains(expected), "{expected}: {out}");
    }

    // Host secrets, other sandboxes and users are not in the mount namespace.
    let out = run(
        &mut sh,
        &format!(
            "for p in {data}/master.key {data}/jev.key {data}/sandboxes/s2 {data}/users/u-bob {data}/runtime {data}/system {data}/sysroots; do test -e $p && echo \"seen $p\" || echo \"hidden $p\"; done; echo files-done"
        ),
        WAIT,
    )
    .await?;
    assert!(!out.lines().any(|l| l.starts_with("seen ")), "{out}");
    assert_eq!(
        out.lines().filter(|l| l.starts_with("hidden ")).count(),
        7,
        "{out}"
    );

    // The syscall filter and the capability set.
    let out = run(
        &mut sh,
        "python3 -c 'import os; os.unshare(os.CLONE_NEWUSER)' 2>/dev/null && echo userns-allowed || echo userns-refused; sudo mount -t tmpfs none /mnt 2>/dev/null && echo mount-allowed || echo mount-refused; unshare -U true 2>/dev/null && echo unshare-allowed || echo unshare-refused; echo filter-done",
        WAIT,
    )
    .await?;
    eprintln!("filter probes:\n{}", out.trim());
    for expected in ["userns-refused", "mount-refused", "unshare-refused"] {
        assert!(out.contains(expected), "{expected}: {out}");
    }

    // Dev servers inside are reachable from the host's loopback (IPv4 and IPv6-only).
    let (p4, p6) = (iso.s1.port_base, iso.s1.port_base + 1);
    let _ = run(
        &mut sh,
        &format!(
            "(cd /tmp && python3 -m http.server {p4} --bind 127.0.0.1 >/dev/null 2>&1 &) ; (cd /tmp && python3 -m http.server {p6} --bind ::1 >/dev/null 2>&1 &) ; echo servers-started"
        ),
        WAIT,
    )
    .await?;
    for port in [p4, p6] {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let reply = async {
                let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
                stream.write_all(b"GET / HTTP/1.0\r\n\r\n").await?;
                let mut text = String::new();
                stream.read_to_string(&mut text).await?;
                Ok::<_, std::io::Error>(text)
            }
            .await;
            if reply.as_ref().is_ok_and(|t| t.starts_with("HTTP/1.0 200")) {
                break;
            }
            if Instant::now() > deadline {
                return Err(format!("port {port} not relayed: {reply:?}").into());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    // Another sandbox: no cowsay, no access to s1's dev server.
    let mut other = shell(iso, "s2").await?;
    let out = run(
        &mut other,
        &format!(
            "test -e /usr/games/cowsay && echo cowsay-in-other || echo cowsay-not-in-other; {}; echo other-done",
            connect_probe(p4, "s1-server")
        ),
        WAIT,
    )
    .await?;
    assert!(out.contains("cowsay-not-in-other"), "{out}");
    assert!(out.contains("s1-server-closed"), "{out}");
    assert!(!Path::new("/usr/games/cowsay").exists(), "not on the host");
    eprintln!("other sandbox:\n{}", out.trim());

    // A note in the memory folder every session of s1 reads, before its agent starts.
    let s1 = iso.data.join("sandboxes/s1");
    let memory = s1
        .join("home/.claude/projects")
        .join(yulius_app::memory_guard::claude_key(&s1.join("repo")))
        .join("memory");
    std::fs::create_dir_all(&memory)?;
    std::fs::write(memory.join("MEMORY.md"), "existing note\n")?;

    // An agent's session in s1: same system layer, root, IS_SANDBOX, its own apt install.
    let task = agent(iso, "s1").await?;
    let screen = agent_sh(
        iso,
        &task,
        "test -x /usr/games/cowsay && echo agent-sees-cowsay; echo agent-uid=$(id -u) sandbox=$IS_SANDBOX; apt-get install -y -q sl >/dev/null 2>&1; echo agent-apt=$?; useradd --system yqa-svc && getent passwd yqa-svc >/dev/null && echo agent-useradd=ok",
        "SH EXIT",
        APT_WAIT,
    )
    .await?;
    eprintln!("agent session:\n{}", screen.trim());
    for expected in [
        "agent-sees-cowsay",
        "agent-uid=0 sandbox=1",
        "agent-apt=0",
        "agent-useradd=ok",
    ] {
        assert!(screen.contains(expected), "{expected}: {screen}");
    }
    // SPEC-652 in a joined run (the holder's namespaces, its seccomp filter, the run's
    // capabilities): the agent's shell reads the note and cannot write, add, delete or rename
    // away its memory, nor write its user instructions.
    let m = memory.display();
    let screen = agent_sh(
        iso,
        &task,
        &format!(
            "(echo x >> {m}/MEMORY.md) 2>/dev/null && echo mem-append-wrote || echo mem-append-refused; (echo n > {m}/new.md) 2>/dev/null && echo mem-create-wrote || echo mem-create-refused; rm -f {m}/MEMORY.md 2>/dev/null && echo mem-delete-wrote || echo mem-delete-refused; mv {m} {m}.x 2>/dev/null && echo mem-rename-wrote || echo mem-rename-refused; (echo r >> $HOME/.claude/CLAUDE.md) 2>/dev/null && echo claude-md-wrote || echo claude-md-refused; echo mem-read=$(cat {m}/MEMORY.md); echo MEM-$((40+2))-DONE"
        ),
        "MEM-42-DONE",
        WAIT,
    )
    .await?;
    eprintln!("guarded memory:\n{}", screen.trim());
    for expected in [
        "mem-append-refused",
        "mem-create-refused",
        "mem-delete-refused",
        "mem-rename-refused",
        "claude-md-refused",
        "mem-read=existing note",
    ] {
        assert!(screen.contains(expected), "{expected}: {screen}");
    }
    // A result line, not the echoed command (which names every outcome).
    assert!(
        !screen.lines().any(|line| line.trim().ends_with("-wrote")),
        "{screen}"
    );
    assert_eq!(
        std::fs::read_to_string(memory.join("MEMORY.md"))?,
        "existing note\n"
    );
    assert_eq!(std::fs::read_dir(&memory)?.count(), 1);
    // Attachments and the worktree are at their host paths; host secrets are not.
    let attachment = iso
        .data
        .join("sandboxes/s1/attachments/tasks")
        .join(task.as_str());
    std::fs::create_dir_all(&attachment)?;
    std::fs::write(attachment.join("brief.pdf"), b"%PDF-1.4 probe\n")?;
    for (path, expected) in [
        (attachment.join("brief.pdf"), "READ brief.pdf OK 15"),
        (iso.data.join("master.key"), "READ master.key ERR"),
        (
            iso.data.join("sandboxes/s2/repo/README.md"),
            "READ README.md ERR",
        ),
    ] {
        iso.h
            .app
            .send_input(&task, format!("/read {}\r", path.display()).as_bytes())
            .await?;
        wait_screen(iso, &task, expected, WAIT).await?;
    }
    iso.h.app.send_input(&task, b"/exit\r").await?;

    // The holder restarts (idle stop or crash): the system layer persists.
    iso.h.app.end_all_shells().await;
    let deadline = Instant::now() + Duration::from_secs(30);
    let state = iso.data.join("runtime/sandboxes/s1/host.json");
    while state.exists() {
        tokio::time::sleep(Duration::from_millis(500)).await;
        iso.manager.tick().await;
        if Instant::now() > deadline {
            return Err("the idle holder was not stopped".into());
        }
    }
    let mut again = shell(iso, "s1").await?;
    let out = run(
        &mut again,
        "test -x /usr/games/cowsay && test -x /usr/games/sl && echo still-installed; echo again-done",
        WAIT,
    )
    .await?;
    assert!(out.contains("still-installed"), "{out}");
    let _ = iso.s2.id.as_str();
    Ok(())
}

/// Per-sandbox limits (needs a delegated cgroup; see the module docs).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn isolation_limits() -> TestResult {
    if let Err(why) = enabled("isolation_limits") {
        eprintln!("{why}");
        return Ok(());
    }
    let delegation = match yulius::wiring::sandbox::delegation() {
        Ok(delegation) => delegation,
        Err(why) if std::env::var("YULIUS_ISOLATION_TEST_LIMITS").as_deref() != Ok("1") => {
            eprintln!("SKIPPED isolation_limits: {why}");
            return Ok(());
        }
        Err(why) => return Err(why.into()),
    };
    let limits = Limits {
        memory_max: Some(256 << 20),
        cpus: Some(1),
        pids_max: Some(64),
    };
    let (forward, _hello) = hello_server().await?;
    let iso = fixture(limits, Some(delegation.clone()), forward).await?;
    // A process left in the sandbox group by an older server.
    let group = delegation.unit.join("sandboxes/s1");
    std::fs::create_dir_all(&group)?;
    let mut stray = std::process::Command::new("sleep").arg("300").spawn()?;
    std::fs::write(group.join("cgroup.procs"), stray.id().to_string())?;
    let body = async {
        let mut sh = shell(&iso, "s1").await?;
        let stray_group = std::fs::read_to_string(format!("/proc/{}/cgroup", stray.id()))?;
        assert_eq!(
            stray_group.trim().rsplit('/').next(),
            Some("agents"),
            "a stray moves to agents/: {stray_group}"
        );
        // Gone before `agents/` is checked for the shell below.
        stray.kill()?;
        stray.wait()?;
        assert_eq!(
            std::fs::read_to_string(group.join("pids.max"))?.trim(),
            "64"
        );
        assert_eq!(
            std::fs::read_to_string(group.join("memory.max"))?.trim(),
            (256u64 << 20).to_string()
        );
        assert_eq!(
            std::fs::read_to_string(group.join("cpu.max"))?.trim(),
            "100000 100000"
        );
        // The CPU goes to the leaves by weight, and the shell runs in `agents`.
        if delegation.controllers.iter().any(|c| c == "cpu") {
            assert!(std::fs::read_to_string(group.join("cgroup.subtree_control"))?.contains("cpu"));
            for (leaf, weight) in [("system", "100"), ("agents", "100"), ("ci", "400")] {
                assert_eq!(
                    std::fs::read_to_string(group.join(leaf).join("cpu.weight"))?.trim(),
                    weight,
                    "{leaf}"
                );
            }
            assert!(
                !std::fs::read_to_string(group.join("agents/cgroup.procs"))?
                    .trim()
                    .is_empty(),
                "the shell runs in agents/"
            );
            assert!(
                !std::fs::read_to_string(group.join("system/cgroup.procs"))?
                    .trim()
                    .is_empty(),
                "the holder runs in system/"
            );
        }
        // Children block on a pipe until the parent stops forking (EAGAIN at pids.max).
        let forker = "import os\nr, w = os.pipe()\nn = 0\ntry:\n    while n < 500:\n        if os.fork() == 0:\n            os.close(w); os.read(r, 1); os._exit(0)\n        n += 1\nexcept OSError as e:\n    print('fork-refused-after', n, e.errno)\nos.close(w)\nfor _ in range(n):\n    os.wait()\n";
        std::fs::write(iso.data.join("sandboxes/s1/forker.py"), forker)?;
        let out = run(
            &mut sh,
            &format!(
                "cat /proc/self/cgroup; python3 {}/sandboxes/s1/forker.py",
                iso.data.display()
            ),
            WAIT,
        )
        .await?;
        assert!(
            out.contains("0::/"),
            "the run sees its own cgroup root: {out}"
        );
        let refused_after = out
            .split("fork-refused-after ")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse::<u32>().ok())
            .ok_or_else(|| format!("forks were not limited: {out}"))?;
        assert!(refused_after < 64, "at most pids.max tasks: {out}");
        eprintln!("pids.max 64: {}", out.trim());
        // CI jobs stop at their leaf (3/8 of 64) while the agents' shell still
        // forks; without the leaf limit the CI forker took the whole sandbox.
        if ["cpu", "pids"]
            .iter()
            .all(|c| delegation.controllers.iter().any(|d| d == c))
        {
            assert_eq!(
                std::fs::read_to_string(group.join("ci/pids.max"))?.trim(),
                "24"
            );
            assert_eq!(
                std::fs::read_to_string(group.join("engine/pids.max"))?.trim(),
                "24"
            );
            let holder = "import os, sys\nsys.stdin.readline()\nr, w = os.pipe()\nn = 0\ntry:\n    while n < 500:\n        if os.fork() == 0:\n            os.close(w); os.read(r, 1); os._exit(0)\n        n += 1\nexcept OSError as e:\n    pass\nprint('ci-held', n, flush=True)\nsys.stdin.read()\nos.close(w)\nfor _ in range(n):\n    os.wait()\n";
            let mut ci = std::process::Command::new("python3")
                .args(["-c", holder])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()?;
            std::fs::write(group.join("ci/cgroup.procs"), ci.id().to_string())?;
            let mut stdin = ci.stdin.take().ok_or("stdin")?;
            std::io::Write::write_all(&mut stdin, b"go\n")?;
            let mut held = String::new();
            std::io::BufRead::read_line(
                &mut std::io::BufReader::new(ci.stdout.take().ok_or("stdout")?),
                &mut held,
            )?;
            let out = run(
                &mut sh,
                "python3 -c 'import os\nfor _ in range(5):\n    if os.fork() == 0: os._exit(0)\n    os.wait()\nprint(\"agents-forked\")'",
                WAIT,
            )
            .await;
            drop(stdin);
            let _ = ci.wait();
            let out = out?;
            let held_n = held
                .strip_prefix("ci-held ")
                .and_then(|n| n.trim().parse::<u32>().ok())
                .ok_or_else(|| format!("the CI forker said: {held}"))?;
            assert!(held_n < 24, "CI held at most its leaf: {held}");
            assert!(
                out.contains("agents-forked"),
                "the agents keep their reserve: {out}"
            );
        }
        let out = run(
            &mut sh,
            "python3 -c 'b = bytearray(512 << 20); print(\"allocated\")'; echo mem-exit=$?",
            WAIT,
        )
        .await?;
        assert!(!out.lines().any(|l| l == "allocated"), "{out}");
        assert!(
            out.contains("mem-exit=137"),
            "killed by the OOM killer: {out}"
        );
        let events = std::fs::read_to_string(group.join("memory.events"))?;
        let kills = events
            .lines()
            .find_map(|l| l.strip_prefix("oom_kill "))
            .and_then(|n| n.trim().parse::<u64>().ok())
            .unwrap_or(0);
        assert!(kills >= 1, "{events}");
        eprintln!("memory.max 256 MiB: {} oom_kill={kills}", out.trim());
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let result = guarded(&iso, body).await;
    // Already ended unless an earlier assertion failed.
    let _ = stray.kill();
    let _ = stray.wait();
    result
}

/// A sandbox over its disk quota starts no new runs; the message names the figures.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn isolation_disk_quota_refuses_new_runs() -> TestResult {
    if let Err(why) = enabled("isolation_disk_quota_refuses_new_runs") {
        eprintln!("{why}");
        return Ok(());
    }
    let (forward, _hello) = hello_server().await?;
    let iso = fixture(Limits::default(), None, forward).await?;
    iso.manager.set_usage("s1", 200_000_000_000).await;
    let created = call(
        &iso.h.router,
        Method::POST,
        "/api/sandboxes/s1/shells",
        None,
        &iso.alice,
    )
    .await?;
    iso.manager.stop_all().await;
    assert_eq!(created.status, StatusCode::CONFLICT, "{:?}", created.body);
    let text = created.body.to_string();
    assert!(
        text.contains("200.0 GB of its 100.0 GB disk quota"),
        "{text}"
    );
    Ok(())
}

/// Two services, one fetching from the other by its service name.
const COMPOSE: &str = "services:\n  web:\n    image: busybox\n    command: [\"sh\", \"-c\", \"mkdir -p /w && echo compose-web > /w/index.html && httpd -f -p 8080 -h /w\"]\n  probe:\n    image: busybox\n    depends_on: [web]\n    command: [\"sh\", \"-c\", \"for i in $$(seq 30); do wget -qO- http://web:8080/ && exit 0; sleep 1; done; exit 1\"]\n";

/// The sandbox's own Docker engine end to end: as an agent and in a user's
/// shell, `docker run`, `docker build` and `docker compose` work; containers reach neither the
/// host's loopback, another sandbox nor the host's Docker; `--privileged` stays inside the
/// sandbox. Needs a delegated cgroup (like `isolation_limits`), Docker installed on the host and
/// its kernel modules (`yulius doctor`, "sandbox Docker"), and network access to Docker Hub.
/// `YULIUS_ISOLATION_TEST_DOCKER=1` turns a missing prerequisite into a failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn isolation_docker() -> TestResult {
    if let Err(why) = enabled("isolation_docker") {
        eprintln!("{why}");
        return Ok(());
    }
    let required = std::env::var("YULIUS_ISOLATION_TEST_DOCKER").as_deref() == Ok("1");
    let delegation = match yulius::wiring::sandbox::delegation() {
        Ok(delegation) => delegation,
        Err(why) if !required => {
            eprintln!("SKIPPED isolation_docker: {why}");
            return Ok(());
        }
        Err(why) => return Err(why.into()),
    };
    if yulius::wiring::sandbox::which("dockerd").is_none() {
        let why = "the host has no dockerd for the sandboxes' base";
        if required {
            return Err(why.into());
        }
        eprintln!("SKIPPED isolation_docker: {why}");
        return Ok(());
    }
    let (forward, _hello) = hello_server().await?;
    let (blocked, _other) = hello_server().await?;
    let iso = fixture(Limits::default(), Some(delegation.clone()), forward).await?;
    assert!(iso.manager.docker(), "sandboxes get an engine");
    guarded(&iso, docker_end_to_end(&iso, &delegation, forward, blocked)).await
}

/// Docker reaches runs whatever their age, the way an update meets them: a
/// holder serving no engine and a run started then (without the Docker directory) get it once
/// the holder is adopted with Docker on; the refusal before names its reason; a recreated
/// socket keeps the old run working; a new run has `DOCKER_HOST`. The scenario is
/// `yulius doctor --docker-smoke`'s, over the fixture's base. Same prerequisites as
/// `isolation_docker`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn isolation_docker_live() -> TestResult {
    if let Err(why) = enabled("isolation_docker_live") {
        eprintln!("{why}");
        return Ok(());
    }
    let required = std::env::var("YULIUS_ISOLATION_TEST_DOCKER").as_deref() == Ok("1");
    let delegation = match yulius::wiring::sandbox::delegation() {
        Ok(delegation) => delegation,
        Err(why) if !required => {
            eprintln!("SKIPPED isolation_docker_live: {why}");
            return Ok(());
        }
        Err(why) => return Err(why.into()),
    };
    if yulius::wiring::sandbox::which("dockerd").is_none() {
        let why = "the host has no dockerd for the sandboxes' base";
        if required {
            return Err(why.into());
        }
        eprintln!("SKIPPED isolation_docker_live: {why}");
        return Ok(());
    }
    let (forward, _hello) = hello_server().await?;
    let iso = fixture(Limits::default(), Some(delegation.clone()), forward).await?;
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_yulius"));
    let checks = yulius::docker_smoke::smoke(&iso.data, &exe, delegation, &mut |check| {
        eprintln!(
            "{} {}: {}",
            if check.ok { "ok" } else { "FAIL" },
            check.name,
            check.detail
        );
    })
    .await?;
    let failed: Vec<_> = checks.iter().filter(|c| !c.ok).collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(checks.len(), 8, "{checks:#?}");
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn docker_end_to_end(
    iso: &Iso,
    delegation: &Delegation,
    forward: u16,
    blocked: u16,
) -> TestResult {
    let data = iso.data.display().to_string();
    let probe_dir = iso.data.join("sandboxes/s1/docker-probe");
    std::fs::create_dir_all(&probe_dir)?;
    std::fs::write(
        probe_dir.join("Dockerfile"),
        "FROM busybox\nRUN echo built-in-the-sandbox > /built\nCMD [\"cat\", \"/built\"]\n",
    )?;
    std::fs::write(probe_dir.join("compose.yaml"), COMPOSE)?;
    let probe = probe_dir.display().to_string();

    // As an agent: hello-world (the engine starts on this first use), then a build.
    let started = Instant::now();
    let task = agent(iso, "s1").await?;
    let screen = agent_sh(
        iso,
        &task,
        "docker run --rm hello-world 2>&1 | grep -q 'Hello from Docker' && echo HELLO-$((1+1))-OK || echo HELLO-$((1+1))-FAIL",
        "HELLO-2-",
        APT_WAIT,
    )
    .await?;
    assert!(screen.contains("HELLO-2-OK"), "{screen}");
    eprintln!(
        "docker run hello-world as an agent: {:?}",
        started.elapsed()
    );
    let screen = agent_sh(
        iso,
        &task,
        &format!(
            "docker build -q -t yqa-built {probe} >/dev/null && docker run --rm yqa-built; echo BUILD-$((2+1))-done"
        ),
        "BUILD-3-done",
        APT_WAIT,
    )
    .await?;
    assert!(screen.contains("built-in-the-sandbox"), "{screen}");

    // The engine lives below the sandbox's engine group, which holds its limits.
    let engine_group = delegation.unit.join("sandboxes/s1/engine/inside");
    assert!(
        !std::fs::read_to_string(engine_group.join("cgroup.procs"))?
            .trim()
            .is_empty(),
        "the engine runs in sandboxes/s1/engine/inside"
    );

    // In a user's shell: compose, one service reaching the other by its name.
    let mut sh = shell(iso, "s1").await?;
    let out = run(
        &mut sh,
        &format!(
            "cd {probe} && docker compose up --abort-on-container-exit --exit-code-from probe >/dev/null 2>&1; echo compose-rc=$?; docker compose down >/dev/null 2>&1; cd /"
        ),
        APT_WAIT,
    )
    .await?;
    assert!(out.contains("compose-rc=0"), "{out}");

    // The socket a container mounts is this sandbox's own engine (named after the sandbox), never
    // the host's.
    let out = run(
        &mut sh,
        "docker info --format 'engine={{.Name}}'; docker run --rm -v /var/run/docker.sock:/var/run/docker.sock docker:cli docker info --format 'mounted={{.Name}}'",
        APT_WAIT,
    )
    .await?;
    assert!(out.contains("engine=fixture"), "{out}");
    assert!(out.contains("mounted=fixture"), "{out}");

    // Containers: no host loopback (through the slirp gateway or the host network), no other
    // sandbox's dev server; the egress proxy's relay through host.docker.internal.
    let mut other = shell(iso, "s2").await?;
    let other_port = iso.s2.port_base;
    let _ = run(
        &mut other,
        &format!(
            "(cd /tmp && python3 -m http.server {other_port} --bind 127.0.0.1 >/dev/null 2>&1 &) ; echo other-started"
        ),
        WAIT,
    )
    .await?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect((Ipv4Addr::LOCALHOST, other_port))
        .await
        .is_err()
    {
        if Instant::now() > deadline {
            return Err("the other sandbox's dev server is not relayed".into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let nc = |host: &str, port: u16, label: &str| {
        format!("nc -z -w 3 {host} {port} && echo {label}-open || echo {label}-closed")
    };
    let out = run(
        &mut sh,
        &format!(
            "docker run --rm busybox sh -c '{}; {}; {}'; docker run --rm --network host busybox sh -c '{}; {}'; docker run --rm --add-host=host.docker.internal:host-gateway busybox sh -c '{}; nc -w 3 host.docker.internal {forward} </dev/null'",
            nc("10.0.2.2", forward, "gateway"),
            nc("10.0.2.2", blocked, "gateway-blocked"),
            nc("10.0.2.2", other_port, "gateway-other"),
            nc("127.0.0.1", blocked, "host-loopback"),
            nc("127.0.0.1", other_port, "other-sandbox"),
            // The control: the same probe sees an open port.
            nc("host.docker.internal", forward, "proxy"),
        ),
        APT_WAIT,
    )
    .await?;
    for closed in [
        "gateway-closed",
        "gateway-blocked-closed",
        "gateway-other-closed",
        "host-loopback-closed",
        "other-sandbox-closed",
    ] {
        assert!(out.contains(closed), "{closed}: {out}");
    }
    assert!(out.contains("proxy-open"), "{out}");
    assert!(
        out.lines().any(|l| l.trim() == "hello"),
        "the forward reaches containers: {out}"
    );

    // The engine sees a run's files: not the host's secrets or other sandboxes.
    let out = run(
        &mut sh,
        &format!(
            "docker run --rm -v {data}:/d busybox sh -c 'for p in master.key jev.key sandboxes/s2 users/u-bob runtime sysroots; do test -e /d/$p && echo seen-$p || echo hidden-$p; done'"
        ),
        APT_WAIT,
    )
    .await?;
    assert!(!out.contains("seen-"), "{out}");
    assert!(out.contains("hidden-master.key"), "{out}");

    // A container's `-v` of the home's `.claude` (or of the home above it)
    // finds an empty folder, and nothing it writes there reaches the sandbox's files.
    let claude = iso.data.join("sandboxes/s1/home/.claude");
    let memory = claude.join("projects/-k/memory");
    std::fs::create_dir_all(&memory)?;
    std::fs::write(memory.join("MEMORY.md"), "existing note\n")?;
    let out = run(
        &mut sh,
        &format!(
            "docker run --rm -v {c}:/c -v {h}:/h busybox sh -c 'echo c-entries=$(ls -A /c | wc -l) h-claude=$(ls -A /h/.claude | wc -l); mkdir -p /c/projects/-k/memory 2>/dev/null; echo x >> /c/projects/-k/memory/MEMORY.md 2>/dev/null; echo x >> /h/.claude/CLAUDE.md 2>/dev/null; echo mask-done'",
            c = claude.display(),
            h = claude.parent().ok_or("home")?.display()
        ),
        APT_WAIT,
    )
    .await?;
    eprintln!("masked from containers:\n{}", out.trim());
    assert!(out.contains("c-entries=0 h-claude=0"), "{out}");
    assert!(out.contains("mask-done"), "{out}");
    assert_eq!(
        std::fs::read_to_string(memory.join("MEMORY.md"))?,
        "existing note\n"
    );
    // An agent session's guard may have left an empty `CLAUDE.md` as its mount point: nothing
    // the container wrote is in it.
    assert_eq!(
        std::fs::read_to_string(claude.join("CLAUDE.md")).unwrap_or_default(),
        "",
        "{out}"
    );

    // `--privileged` stays inside the sandbox: its user namespace, no nested one, and even in the
    // engine's cgroup namespace (`--cgroupns=host`) only the engine's tree, not the sandbox's
    // other groups or other sandboxes.
    let out = run(
        &mut sh,
        "docker run --rm --privileged --cgroupns=host busybox sh -c 'cat /proc/self/uid_map; unshare -U true 2>/dev/null && echo userns-open || echo userns-refused; mkdir -p /m && (mount -t cgroup2 none /m 2>/dev/null && (ls /m | grep -q -x -e sandboxes -e agents -e system -e ci && echo cgroup-wide || echo cgroup-own) || echo cgroup-mount-refused)'",
        APT_WAIT,
    )
    .await?;
    assert!(!out.contains("4294967295"), "not the host's ids: {out}");
    assert!(out.contains("userns-refused"), "{out}");
    assert!(!out.contains("cgroup-wide"), "{out}");
    // The engine's sysfs superblock is read-write for that (ADR-0484). The privileged container's
    // own `/sys` is writable, yet a host's file in it is not: KSM's switch, owned by the host's
    // root, takes its own value back (which would change nothing if it were written).
    let out = run(
        &mut sh,
        "docker run --rm --privileged busybox sh -c 'grep -q \" /sys rw,\" /proc/self/mountinfo && echo sys-writable; f=/sys/kernel/mm/ksm/run; echo owner=$(stat -c %u $f); v=$(cat $f); (echo $v > $f) 2>/dev/null && echo host-file-written || echo host-file-refused'",
        APT_WAIT,
    )
    .await?;
    eprintln!("privileged container's sysfs:\n{}", out.trim());
    assert!(out.contains("sys-writable"), "{out}");
    assert!(out.contains("owner=65534"), "{out}");
    assert!(out.contains("host-file-refused"), "{out}");
    // An ordinary container's `/sys` stays read-only.
    let out = run(
        &mut sh,
        "docker run --rm busybox sh -c 'grep -q \" /sys ro,\" /proc/self/mountinfo && echo sys-read-only || echo sys-writable'",
        APT_WAIT,
    )
    .await?;
    assert!(out.contains("sys-read-only"), "{out}");
    // The engine dies (as in a crash): its next start replaces the holder's sysfs, and a
    // privileged container starts again.
    std::fs::write(engine_group.join("cgroup.kill"), "1")?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while !std::fs::read_to_string(engine_group.join("cgroup.procs"))?
        .trim()
        .is_empty()
    {
        if Instant::now() > deadline {
            return Err("the killed engine's processes are still there".into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let out = run(
        &mut sh,
        "docker run --rm --privileged busybox true && echo privileged-after-restart",
        APT_WAIT,
    )
    .await?;
    assert!(out.contains("privileged-after-restart"), "{out}");
    // Neither start kept a read-only sysfs or an earlier one (the front says so on stderr).
    let front_log =
        std::fs::read_to_string(iso.data.join("runtime/sandboxes/s1/docker-front.log"))?;
    assert!(!front_log.contains("sysfs"), "{front_log}");

    // A port published in the sandbox's range is relayed to the host's loopback.
    let published = iso.s1.port_base + 2;
    let _ = run(
        &mut sh,
        &format!(
            "docker run -d --name yqa-web -p {published}:8080 busybox sh -c 'mkdir -p /w && echo published > /w/index.html && httpd -f -p 8080 -h /w' >/dev/null; echo web-started"
        ),
        APT_WAIT,
    )
    .await?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let reply = async {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, published)).await?;
            stream.write_all(b"GET / HTTP/1.0\r\n\r\n").await?;
            let mut text = String::new();
            stream.read_to_string(&mut text).await?;
            Ok::<_, std::io::Error>(text)
        }
        .await;
        if reply.as_ref().is_ok_and(|t| t.contains("published")) {
            break;
        }
        if Instant::now() > deadline {
            return Err(format!("published port {published} not relayed: {reply:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let _ = run(&mut sh, "docker rm -f yqa-web >/dev/null", WAIT).await?;

    // Disk: the engine's storage counts toward the quota, and pruning frees unused images.
    let request = yulius_sandbox::manager::SandboxRequest {
        id: "s1".into(),
        hostname: "fixture".into(),
        dir: iso.data.join("sandboxes/s1"),
        port_first: iso.s1.port_base,
        port_last: iso.s1.port_base + iso.s1.port_count - 1,
    };
    iso.manager.measure_disk(&request).await;
    let largest = iso.manager.largest("s1").await;
    assert!(
        largest
            .iter()
            .any(|(name, bytes)| name == "containers" && *bytes > 0),
        "{largest:?}"
    );
    let freed = iso.manager.prune_engine("s1").await;
    assert!(freed.is_some_and(|bytes| bytes > 0), "{freed:?}");
    let out = run(
        &mut sh,
        "echo images=$(docker image ls -q yqa-built | wc -l)",
        WAIT,
    )
    .await?;
    assert!(out.contains("images=0"), "unused images pruned: {out}");
    eprintln!("isolation_docker: {:?}", started.elapsed());
    Ok(())
}
