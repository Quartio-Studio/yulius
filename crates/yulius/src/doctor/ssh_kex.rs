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
/// What is read at most: RFC 4253 §6.1 lets a packet be 35 000 bytes, a KEXINIT is far smaller.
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
    let Some(names) = payload.get(21..21 + size) else {
        return Parsed::Bad("a kex list longer than its KEXINIT".into());
    };
    let Ok(names) = std::str::from_utf8(names) else {
        return Parsed::Bad("a kex list that is not text".into());
    };
    Parsed::Kex(
        names
            .split(',')
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect(),
    )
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
            return Asked::Failed(format!("no answer within {} s", wait.as_secs()));
        }
        Err(e) => return Asked::Failed(e.to_string()),
    };
    if let Err(e) = stream.write_all(VERSION) {
        return Asked::Failed(e.to_string());
    }
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Asked::Failed(format!("no KEXINIT within {} s", wait.as_secs()));
        }
        if let Err(e) = stream.set_read_timeout(Some(left)) {
            return Asked::Failed(e.to_string());
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Asked::Failed("it closed the connection before its KEXINIT".into()),
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Asked::Failed(format!("no KEXINIT within {} s", wait.as_secs()));
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Asked::Failed(e.to_string()),
        }
        match parse(&bytes) {
            Parsed::Kex(names) => return Asked::Kex(names),
            Parsed::Bad(why) => return Asked::Failed(why),
            Parsed::More if bytes.len() > MAX_READ + 300 => {
                return Asked::Failed(format!("no KEXINIT in its first {} bytes", bytes.len()));
            }
            Parsed::More => {}
        }
    }
}

/// `yulius doctor`'s line for the host's sshd (127.0.0.1:22).
#[must_use]
pub fn host_sshd_check() -> Check {
    let (ip, port) = SSHD;
    verdict(&ask(SocketAddr::from((ip, port)), WAIT))
}

/// The line for what the sshd answered: `ok` with the hybrids it offers, `warn` when it offers
/// classical ones only (or only hybrids, which refuses older clients), an `ok` note when nothing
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
    let classical: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|n| !PQ_KEX.contains(n) && !MARKERS.contains(n))
        .collect();
    match (hybrid.is_empty(), classical.is_empty()) {
        (false, false) => check(
            NAME,
            Level::Ok,
            format!(
                "sshd offers {} (hybrid post-quantum) and {} classical ones (for older clients)",
                hybrid.join(", "),
                classical.len()
            ),
        ),
        (true, false) => check(
            NAME,
            Level::Warn,
            format!(
                "sshd offers classical key exchange only ({}): OpenSSH 8.9+ offers \
                 sntrup761x25519-sha512@openssh.com, 9.9+ mlkem768x25519-sha256; see {HOW}",
                classical.join(", ")
            ),
        ),
        (false, true) => check(
            NAME,
            Level::Warn,
            format!(
                "sshd offers only {}: clients without a hybrid kex are refused; put the \
                 classical ones back ({HOW})",
                hybrid.join(", ")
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
        assert!(
            both.detail.contains("and 9 classical ones"),
            "{}",
            both.detail
        );
        let classical = verdict(&Asked::Kex(names("curve25519-sha256,ext-info-s")));
        assert_eq!(classical.level, Level::Warn);
        assert!(
            classical
                .detail
                .contains("classical key exchange only (curve25519-sha256)")
        );
        let only = verdict(&Asked::Kex(names(
            "mlkem768x25519-sha256,kex-strict-s-v00@openssh.com",
        )));
        assert_eq!(only.level, Level::Warn);
        assert!(only.detail.contains("put the classical ones back"));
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

    /// A fake server on loopback: what it sends, and the version line it got.
    type Served = std::thread::JoinHandle<std::io::Result<Vec<u8>>>;

    fn serve(reply: Vec<u8>, hold: bool) -> std::io::Result<(SocketAddr, Served)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let handle = std::thread::spawn(move || {
            let (mut s, _) = listener.accept()?;
            s.write_all(&reply)?;
            let mut got = vec![0_u8; VERSION.len()];
            let _ = s.read_exact(&mut got);
            if hold {
                std::thread::sleep(Duration::from_millis(900));
            }
            Ok(got)
        });
        Ok((addr, handle))
    }

    #[test]
    fn the_probe_sends_only_its_version_line_and_reads_the_kexinit()
    -> Result<(), Box<dyn std::error::Error>> {
        let (addr, server) = serve(server_start("", OPENSSH_10_2), false)?;
        assert_eq!(ask(addr, WAIT), Asked::Kex(names(OPENSSH_10_2)));
        let got = server.join().map_err(|_| "the fake server panicked")??;
        assert_eq!(got, VERSION);
        // A server that sends its version line and then nothing: bounded by the wait.
        let (addr, server) = serve(b"SSH-2.0-slow\r\n".to_vec(), true)?;
        let start = Instant::now();
        assert!(matches!(
            ask(addr, Duration::from_millis(300)),
            Asked::Failed(_)
        ));
        assert!(start.elapsed() < Duration::from_millis(850));
        let _ = server.join();
        // Nothing listening.
        let free = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        assert_eq!(ask(free, WAIT), Asked::Nothing);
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
                "classical key exchange only (curve25519-sha256, ecdh-sha2-nistp384)",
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
