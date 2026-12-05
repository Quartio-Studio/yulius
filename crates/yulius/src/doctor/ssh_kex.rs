//! Which key exchanges the host's sshd offers (SPEC-701 DOC-001/002, cryptography.md gap 7).
//!
//! An SSH server names the key exchanges it accepts in its KEXINIT, in the clear, right after
//! the version lines (RFC 4253 §7.1). The probe connects to 127.0.0.1:22, sends its own version
//! line, reads the server's KEXINIT and closes: no key is made, nothing is authenticated and
//! nothing but the version line is sent. It reports, never fails.

use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use super::{Check, Level, check};
use crate::instance::migrate::remote::PQ_KEX;

/// Where the host's sshd listens: the port the gap names. A non-default port reads as nothing
/// answering.
pub const SSHD: ([u8; 4], u16) = ([127, 0, 0, 1], 22);
/// How long the whole probe may take: the connection, the version lines and the KEXINIT.
const WAIT: Duration = Duration::from_secs(5);
/// What is read at most, in all: RFC 4253 §6.1 lets a packet be 35 000 bytes, a KEXINIT is far
/// smaller, and the lines before the version line count too.
pub const MAX_READ: usize = 35_000;
/// The version line the probe sends (RFC 4253 §4.2).
const VERSION: &[u8] = b"SSH-2.0-yulius-doctor\r\n";
/// SSH_MSG_KEXINIT.
const KEXINIT: u8 = 20;
/// Names in a KEXINIT that are no key exchange: extension and strict-kex markers.
const MARKERS: [&str; 4] = [
    "ext-info-s",
    "ext-info-c",
    "kex-strict-s-v00@openssh.com",
    "kex-strict-c-v00@openssh.com",
];

/// What the bytes read so far hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    /// Not all of the KEXINIT yet.
    More,
    /// The server's kex algorithms, in its order.
    Kex(Vec<String>),
    /// Not an SSH server's start, or a malformed KEXINIT.
    Bad(String),
}

/// Parses an SSH server's first bytes: lines before the version line, the version line, then
/// the first binary packet, which must be a KEXINIT (RFC 4253 §4.2, §6, §7.1).
#[must_use]
pub fn parse(bytes: &[u8]) -> Parsed {
    let mut rest = bytes;
    loop {
        let Some(end) = rest.iter().position(|b| *b == b'\n') else {
            return if rest.len() > 255 {
                Parsed::Bad("a line longer than 255 bytes before the version".into())
            } else {
                Parsed::More
            };
        };
        let line = &rest[..end];
        rest = &rest[end + 1..];
        if line.starts_with(b"SSH-") {
            if !line.starts_with(b"SSH-2.0-") && !line.starts_with(b"SSH-1.99-") {
                return Parsed::Bad("not SSH 2".into());
            }
            break;
        }
    }
    let Some(head) = rest.get(..5) else {
        return Parsed::More;
    };
    let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if !(5..=MAX_READ).contains(&length) {
        return Parsed::Bad(format!("a first packet of {length} bytes"));
    }
    let Some(packet) = rest.get(4..4 + length) else {
        return Parsed::More;
    };
    let padding = usize::from(packet[0]);
    let Some(payload) = packet.get(1..length.saturating_sub(padding)) else {
        return Parsed::Bad("padding longer than the packet".into());
    };
    if payload.first() != Some(&KEXINIT) {
        return Parsed::Bad("the first packet is no KEXINIT".into());
    }
    // The message number and the 16-byte cookie, then the kex name-list.
    let Some(list) = payload.get(17..21) else {
        return Parsed::Bad("a KEXINIT without its kex list".into());
    };
    let size = u32::from_be_bytes([list[0], list[1], list[2], list[3]]) as usize;
    let Some(names) = 21_usize
        .checked_add(size)
        .and_then(|end| payload.get(21..end))
    else {
        return Parsed::Bad("a kex list longer than its KEXINIT".into());
    };
    if names.is_empty() {
        return Parsed::Kex(Vec::new());
    }
    // RFC 4251 §6: each name is 1 to 64 printable US-ASCII characters, none of them a comma.
    let mut out = Vec::new();
    for name in names.split(|b| *b == b',') {
        if name.is_empty() || name.len() > 64 || !name.iter().all(|b| (0x21..=0x7e).contains(b)) {
            return Parsed::Bad("a kex name that is not 1 to 64 printable ASCII characters".into());
        }
        out.push(String::from_utf8_lossy(name).into_owned());
    }
    Parsed::Kex(out)
}

/// The first line a server sent before its version line, cleaned for a terminal: printable
/// ASCII only, at most 80 characters (sshd's "Not allowed at this time", "Exceeded MaxStartups").
fn first_words(bytes: &[u8]) -> Option<String> {
    let line = bytes.split(|b| *b == b'\n').next()?;
    if line.starts_with(b"SSH-") {
        return None;
    }
    let clean: String = line
        .iter()
        .filter(|b| (0x20..=0x7e).contains(*b))
        .take(80)
        .map(|b| char::from(*b))
        .collect();
    (!clean.trim().is_empty()).then(|| clean.trim().to_owned())
}

/// `why`, with what the server said before closing when it said something.
fn with_words(why: &str, bytes: &[u8]) -> String {
    match first_words(bytes) {
        Some(words) => format!("{why} (it said \"{words}\")"),
        None => why.to_owned(),
    }
}

/// `wait` as people read it: "5 s", "0.3 s".
fn seconds(wait: Duration) -> String {
    if wait.subsec_millis() == 0 {
        format!("{} s", wait.as_secs())
    } else {
        format!("{:.1} s", wait.as_secs_f64())
    }
}

/// What asking the sshd gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// Nothing listens there.
    Nothing,
    /// Its kex algorithms.
    Kex(Vec<String>),
    /// It answered, but not with what was expected, or too late.
    Failed(String),
}

/// Asks `addr` for its KEXINIT within `wait`.
#[must_use]
pub fn ask(addr: SocketAddr, wait: Duration) -> Asked {
    let deadline = Instant::now() + wait;
    let mut stream = match TcpStream::connect_timeout(&addr, wait) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => return Asked::Nothing,
        Err(e) if e.kind() == ErrorKind::TimedOut => {
            return Asked::Failed(format!("no answer within {}", seconds(wait)));
        }
        Err(e) => return Asked::Failed(e.to_string()),
    };
    if let Err(e) = stream.write_all(VERSION) {
        return Asked::Failed(e.to_string());
    }
    let late = || Asked::Failed(format!("no KEXINIT within {}", seconds(wait)));
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        // One deadline for the whole probe: each read waits only for what is left of it.
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return late();
        }
        if let Err(e) = stream.set_read_timeout(Some(left)) {
            return Asked::Failed(e.to_string());
        }
        // Never more than MAX_READ bytes in all.
        let room = chunk.len().min(MAX_READ - bytes.len());
        match stream.read(&mut chunk[..room]) {
            Ok(0) => {
                return Asked::Failed(with_words(
                    "it closed the connection before its KEXINIT",
                    &bytes,
                ));
            }
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return late();
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Asked::Failed(with_words(&e.to_string(), &bytes)),
        }
        match parse(&bytes) {
            Parsed::Kex(names) => return Asked::Kex(names),
            Parsed::Bad(why) => return Asked::Failed(why),
            Parsed::More if bytes.len() >= MAX_READ => {
                return Asked::Failed(format!("no KEXINIT in its first {} bytes", bytes.len()));
            }
            Parsed::More => {}
        }
    }
}

/// At most 12 of `names`, then how many more.
fn listed(names: &[&str]) -> String {
    const SHOWN: usize = 12;
    let head = names[..names.len().min(SHOWN)].join(", ");
    match names.len().saturating_sub(SHOWN) {
        0 => head,
        more => format!("{head}, … and {more} more"),
    }
}

/// `yulius doctor`'s line for the host's sshd (127.0.0.1:22).
#[must_use]
pub fn host_sshd_check() -> Check {
    let (ip, port) = SSHD;
    verdict(&ask(SocketAddr::from((ip, port)), WAIT))
}

/// The line for what the sshd answered: `ok` with the hybrids it offers, `warn` when it offers
/// none of them (or only hybrids, which refuses older clients), an `ok` note when nothing
/// listens. Never a failure: the host's `sshd_config` is the operator's.
#[must_use]
pub fn verdict(asked: &Asked) -> Check {
    const NAME: &str = "sshd key exchange";
    const HOW: &str = "docs/operations.md, \"Post-quantum TLS and SSH\"";
    let names = match asked {
        Asked::Nothing => {
            return check(
                NAME,
                Level::Ok,
                "nothing listens on 127.0.0.1:22: not checked",
            );
        }
        Asked::Failed(why) => {
            return check(
                NAME,
                Level::Warn,
                format!("could not read the key exchange of 127.0.0.1:22: {why}"),
            );
        }
        Asked::Kex(names) => names,
    };
    let hybrid: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|n| PQ_KEX.contains(n))
        .collect();
    // Every other name: classical ones, or hybrids Yulius does not list in PQ_KEX.
    let others: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|n| !PQ_KEX.contains(n) && !MARKERS.contains(n))
        .collect();
    match (hybrid.is_empty(), others.is_empty()) {
        (false, false) => check(
            NAME,
            Level::Ok,
            format!(
                "sshd offers {} (hybrid post-quantum) and {} others (for older clients)",
                listed(&hybrid),
                others.len()
            ),
        ),
        (true, false) => check(
            NAME,
            Level::Warn,
            format!(
                "sshd offers none of the hybrid key exchanges Yulius knows, only {}: OpenSSH \
                 8.9+ offers sntrup761x25519-sha512@openssh.com, 9.9+ mlkem768x25519-sha256; \
                 see {HOW}",
                listed(&others)
            ),
        ),
        (false, true) => check(
            NAME,
            Level::Warn,
            format!(
                "sshd offers only {}: clients without a hybrid kex are refused; put the \
                 classical ones back ({HOW})",
                listed(&hybrid)
            ),
        ),
        (true, true) => check(NAME, Level::Warn, "sshd offers no key exchange at all"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::process::{Command, Stdio};

    /// A server's start: `before` lines, its version line, then a KEXINIT naming `kex`.
    fn server_start(before: &str, kex: &str) -> Vec<u8> {
        let mut payload = vec![KEXINIT];
        payload.extend([7_u8; 16]);
        for list in [
            kex,
            "ssh-ed25519",
            "aes256-gcm@openssh.com",
            "aes256-gcm@openssh.com",
        ] {
            payload.extend(u32::try_from(list.len()).unwrap_or(0).to_be_bytes());
            payload.extend(list.as_bytes());
        }
        payload.extend([0_u8; 5]);
        let padding = 8 - (payload.len() + 5) % 8 + 4;
        let mut packet = Vec::new();
        packet.extend(
            u32::try_from(1 + payload.len() + padding)
                .unwrap_or(0)
                .to_be_bytes(),
        );
        packet.push(u8::try_from(padding).unwrap_or(0));
        packet.extend(&payload);
        packet.extend(vec![0_u8; padding]);
        let mut out = before.as_bytes().to_vec();
        out.extend(b"SSH-2.0-OpenSSH_10.2p1 Ubuntu-2ubuntu3.8\r\n");
        out.extend(packet);
        out
    }

    const OPENSSH_10_2: &str = "mlkem768x25519-sha256,sntrup761x25519-sha512,\
        sntrup761x25519-sha512@openssh.com,curve25519-sha256,curve25519-sha256@libssh.org,\
        ecdh-sha2-nistp256,ecdh-sha2-nistp384,ecdh-sha2-nistp521,\
        diffie-hellman-group-exchange-sha256,diffie-hellman-group16-sha512,\
        diffie-hellman-group18-sha512,diffie-hellman-group14-sha256,ext-info-s,\
        kex-strict-s-v00@openssh.com";

    fn names(list: &str) -> Vec<String> {
        list.split(',').map(str::to_owned).collect()
    }

    #[test]
    fn a_kexinit_names_the_servers_kex_in_its_order() {
        let bytes = server_start("", OPENSSH_10_2);
        assert_eq!(parse(&bytes), Parsed::Kex(names(OPENSSH_10_2)));
        // Lines before the version line are allowed (RFC 4253 §4.2).
        let banner = server_start("Authorised use only\r\nsecond line\n", "curve25519-sha256");
        assert_eq!(parse(&banner), Parsed::Kex(names("curve25519-sha256")));
        // Every prefix is "more", never a wrong answer.
        for cut in 0..bytes.len() {
            assert_eq!(parse(&bytes[..cut]), Parsed::More, "cut at {cut}");
        }
    }

    #[test]
    fn what_is_no_kexinit_is_refused_with_why() {
        assert!(matches!(parse(b"SSH-1.5-old\r\n"), Parsed::Bad(_)));
        assert!(matches!(parse(&[b'x'; 300]), Parsed::Bad(_)));
        let mut huge = b"SSH-2.0-x\r\n".to_vec();
        huge.extend(u32::MAX.to_be_bytes());
        huge.push(4);
        assert_eq!(
            parse(&huge),
            Parsed::Bad(format!("a first packet of {} bytes", u32::MAX))
        );
        // The packet starts after the version line: its length (4), padding length (1), then
        // the message number and the 16-byte cookie before the kex list's length.
        let start = server_start("", "curve25519-sha256");
        let packet = start
            .windows(2)
            .position(|w| w == b"\r\n")
            .map_or(0, |at| at + 2);
        let mut not_kexinit = start.clone();
        not_kexinit[packet + 5] = 21;
        assert_eq!(
            parse(&not_kexinit),
            Parsed::Bad("the first packet is no KEXINIT".into())
        );
        let mut long_list = start;
        long_list[packet + 5 + 17 + 2] = 1;
        assert_eq!(
            parse(&long_list),
            Parsed::Bad("a kex list longer than its KEXINIT".into())
        );
    }

    #[test]
    fn the_verdict_says_hybrid_classical_or_nothing_and_never_fails() {
        let both = verdict(&Asked::Kex(names(OPENSSH_10_2)));
        assert_eq!(both.level, Level::Ok, "{}", both.detail);
        assert!(
            both.detail
                .contains("mlkem768x25519-sha256, sntrup761x25519-sha512")
        );
        assert!(both.detail.contains("and 9 others"), "{}", both.detail);
        let classical = verdict(&Asked::Kex(names("curve25519-sha256,ext-info-s")));
        assert_eq!(classical.level, Level::Warn);
        assert!(
            classical
                .detail
                .contains("none of the hybrid key exchanges Yulius knows, only curve25519-sha256:"),
            "{}",
            classical.detail
        );
        let only = verdict(&Asked::Kex(names(
            "mlkem768x25519-sha256,kex-strict-s-v00@openssh.com",
        )));
        assert_eq!(only.level, Level::Warn);
        assert!(
            only.detail.contains("put the classical ones back"),
            "{}",
            only.detail
        );
        assert_eq!(verdict(&Asked::Nothing).level, Level::Ok);
        assert_eq!(verdict(&Asked::Failed("x".into())).level, Level::Warn);
        for asked in [
            Asked::Nothing,
            Asked::Failed("x".into()),
            Asked::Kex(vec![]),
        ] {
            assert_ne!(verdict(&asked).level, Level::Fail);
        }
    }

    /// RFC 4251 §6: names are 1 to 64 printable US-ASCII characters; anything else (a terminal
    /// escape, a line break, a long string) is refused, never printed.
    #[test]
    fn kex_names_that_are_no_names_are_refused() {
        for bad in [
            "curve25519-sha256,\u{1b}[2K",
            "curve25519-sha256\nok    forged line",
            "curve25519-sha256,,ecdh-sha2-nistp256",
            "kex-é",
        ] {
            assert!(
                matches!(parse(&server_start("", bad)), Parsed::Bad(_)),
                "{bad:?}"
            );
        }
        let long = "a".repeat(65);
        assert!(matches!(parse(&server_start("", &long)), Parsed::Bad(_)));
        assert_eq!(
            parse(&server_start("", &"a".repeat(64))),
            Parsed::Kex(vec!["a".repeat(64)])
        );
    }

    #[test]
    fn every_malformed_kexinit_is_named() {
        let start = server_start("", "curve25519-sha256");
        let packet = start
            .windows(2)
            .position(|w| w == b"\r\n")
            .map_or(0, |at| at + 2);
        let mut padding = start.clone();
        padding[packet + 4] = 255;
        assert_eq!(
            parse(&padding),
            Parsed::Bad("padding longer than the packet".into())
        );
        // A KEXINIT that ends inside its cookie.
        let mut short = b"SSH-2.0-x\r\n".to_vec();
        short.extend(12_u32.to_be_bytes());
        short.extend([4, KEXINIT, 1, 2, 3, 4, 5, 6, 0, 0, 0, 0]);
        assert_eq!(
            parse(&short),
            Parsed::Bad("a KEXINIT without its kex list".into())
        );
    }

    #[test]
    fn a_long_list_or_unknown_hybrids_are_named_as_they_are() {
        // Names Yulius does not know as hybrids are not called classical.
        let other = verdict(&Asked::Kex(names("mlkem1024nistp384-sha384")));
        assert_eq!(other.level, Level::Warn);
        assert!(
            other
                .detail
                .contains("none of the hybrid key exchanges Yulius knows"),
            "{}",
            other.detail
        );
        assert!(!other.detail.contains("classical"), "{}", other.detail);
        // At most 12 names are printed.
        let many: Vec<String> = (0..40).map(|i| format!("kex-{i}")).collect();
        let line = verdict(&Asked::Kex(many));
        assert!(
            line.detail.contains("kex-11, … and 28 more"),
            "{}",
            line.detail
        );
        assert!(!line.detail.contains("kex-12"), "{}", line.detail);
    }

    /// What a fake server does after it accepted the probe.
    enum Peer {
        /// Sends `bytes`, then reads until the probe closes and returns what it got.
        Says(Vec<u8>),
        /// Sends `bytes`, then holds the connection open until the test lets go.
        Holds(Vec<u8>, std::sync::mpsc::Receiver<()>),
        /// Sends `bytes` and closes, as sshd does when it refuses.
        Closes(Vec<u8>),
        /// Sends `block` again and again, until the probe goes away.
        Floods(Vec<u8>),
        /// Sends `head`, then `byte` every `every`, until the probe goes away.
        Trickles(Vec<u8>, u8, Duration),
    }

    type Served = std::thread::JoinHandle<std::io::Result<Vec<u8>>>;

    fn serve(peer: Peer) -> std::io::Result<(SocketAddr, Served)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let handle = std::thread::spawn(move || {
            let (mut s, _) = listener.accept()?;
            let mut got = Vec::new();
            match peer {
                Peer::Says(bytes) => {
                    s.write_all(&bytes)?;
                    // Everything the probe sends, until it closes.
                    let _ = s.read_to_end(&mut got);
                }
                Peer::Holds(bytes, release) => {
                    s.write_all(&bytes)?;
                    let _ = release.recv();
                }
                Peer::Closes(bytes) => s.write_all(&bytes)?,
                Peer::Floods(block) => while s.write_all(&block).is_ok() {},
                Peer::Trickles(head, byte, every) => {
                    s.write_all(&head)?;
                    while s.write_all(&[byte]).is_ok() {
                        std::thread::sleep(every);
                    }
                }
            }
            Ok(got)
        });
        Ok((addr, handle))
    }

    fn joined(server: Served) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        Ok(server.join().map_err(|_| "the fake server panicked")??)
    }

    #[test]
    fn the_probe_sends_only_its_version_line_and_reads_the_kexinit()
    -> Result<(), Box<dyn std::error::Error>> {
        let (addr, server) = serve(Peer::Says(server_start("", OPENSSH_10_2)))?;
        assert_eq!(ask(addr, WAIT), Asked::Kex(names(OPENSSH_10_2)));
        // All it sent, until it closed: its version line and nothing else.
        assert_eq!(joined(server)?, VERSION);
        // Nothing listening.
        let free = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        assert_eq!(ask(free, WAIT), Asked::Nothing);
        Ok(())
    }

    /// DOC-002: one deadline for the whole probe, also against a peer that keeps every read
    /// short of the wait, and a bound on what is read.
    #[test]
    fn a_slow_trickling_or_endless_peer_is_given_up_on() -> Result<(), Box<dyn std::error::Error>> {
        // A version line, then nothing.
        let (release, held) = std::sync::mpsc::channel();
        let (addr, server) = serve(Peer::Holds(b"SSH-2.0-slow\r\n".to_vec(), held))?;
        let start = Instant::now();
        let asked = ask(addr, Duration::from_millis(300));
        assert!(start.elapsed() < Duration::from_millis(2500));
        assert_eq!(asked, Asked::Failed("no KEXINIT within 0.3 s".into()));
        release.send(())?;
        joined(server)?;
        // A byte every 50 ms: no single read waits long, the deadline still ends it.
        let (addr, server) = serve(Peer::Trickles(
            // A line that never ends: every read gets a byte, the parser always wants more.
            Vec::new(),
            b'x',
            Duration::from_millis(50),
        ))?;
        let start = Instant::now();
        let asked = ask(addr, Duration::from_millis(300));
        assert!(
            start.elapsed() < Duration::from_millis(2500),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(asked, Asked::Failed("no KEXINIT within 0.3 s".into()));
        joined(server)?;
        // Short lines without end: at most MAX_READ bytes are read.
        // In 8 KiB blocks, so a read past the cap would show in the count.
        let (addr, server) = serve(Peer::Floods(b"x\n".repeat(4096)))?;
        assert_eq!(
            ask(addr, WAIT),
            Asked::Failed(format!("no KEXINIT in its first {MAX_READ} bytes"))
        );
        joined(server)?;
        Ok(())
    }

    /// sshd's refusal before its version line (OpenSSH 9.8+ penalties, MaxStartups) is named,
    /// cleaned of control characters.
    #[test]
    fn a_refusal_before_the_version_line_is_named() -> Result<(), Box<dyn std::error::Error>> {
        let (addr, server) = serve(Peer::Closes(
            b"Not allowed at this time\x1b[2K\r\n".to_vec(),
        ))?;
        let asked = ask(addr, WAIT);
        joined(server)?;
        let Asked::Failed(why) = asked else {
            return Err(format!("{asked:?}").into());
        };
        assert!(
            why.ends_with("(it said \"Not allowed at this time[2K\")"),
            "{why}"
        );
        Ok(())
    }

    /// A real sshd, kept until dropped.
    struct Sshd(std::process::Child);
    impl Drop for Sshd {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// `sshd -D` on a free loopback port with `kex`; `None` when this host has no sshd.
    fn sshd(dir: &std::path::Path, kex: &str) -> Option<(Sshd, u16)> {
        let program = ["/usr/sbin/sshd", "/usr/local/sbin/sshd"]
            .into_iter()
            .find(|p| std::path::Path::new(p).exists())?;
        let key = dir.join("host");
        if !key.exists() {
            let made = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(&key)
                .status()
                .ok()?;
            assert!(made.success());
        }
        if is_root() {
            // sshd started as root wants its privilege-separation directory.
            std::fs::create_dir_all("/run/sshd").ok()?;
        }
        for _ in 0..8 {
            let port = TcpListener::bind("127.0.0.1:0")
                .and_then(|l| l.local_addr())
                .ok()?
                .port();
            let config = dir.join("sshd_config");
            std::fs::write(
                &config,
                format!(
                    "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nPidFile {}\nUsePAM no\n\
                     PasswordAuthentication no\nKexAlgorithms {kex}\n",
                    key.display(),
                    dir.join("pid").display()
                ),
            )
            .ok()?;
            let mut child = Command::new(program)
                .args(["-D", "-e", "-f"])
                .arg(&config)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                    return Some((Sshd(child), port));
                }
                if child.try_wait().ok().flatten().is_some() {
                    break; // the port was taken in between: the next one
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        panic!("sshd did not listen on any of 8 ports");
    }

    fn is_root() -> bool {
        Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|o| o.stdout.trim_ascii() == b"0")
    }

    /// DOC-001 against a real OpenSSH sshd: hybrid, classical-only and hybrid-only servers told
    /// apart. Skipped with the reason where no sshd is installed, as the TLS test does without
    /// OpenSSL 3.5.
    #[test]
    fn a_real_sshd_is_told_apart_by_the_kex_it_offers() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        for (kex, level, says) in [
            (
                "mlkem768x25519-sha256,sntrup761x25519-sha512,curve25519-sha256",
                Level::Ok,
                "offers mlkem768x25519-sha256, sntrup761x25519-sha512 (hybrid post-quantum)",
            ),
            (
                "curve25519-sha256,ecdh-sha2-nistp384",
                Level::Warn,
                "Yulius knows, only curve25519-sha256, ecdh-sha2-nistp384",
            ),
            (
                "sntrup761x25519-sha512@openssh.com",
                Level::Warn,
                "put the classical ones back",
            ),
        ] {
            let Some((_server, port)) = sshd(dir.path(), kex) else {
                eprintln!("skipped: no sshd on this host");
                return Ok(());
            };
            let line = verdict(&ask(SocketAddr::from(([127, 0, 0, 1], port)), WAIT));
            assert_eq!(line.level, level, "{kex}: {}", line.detail);
            assert!(line.detail.contains(says), "{kex}: {}", line.detail);
        }
        Ok(())
    }
}
