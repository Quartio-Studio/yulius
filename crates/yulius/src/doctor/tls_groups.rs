//! Which TLS 1.3 key-exchange groups the instance's reverse proxy takes (SPEC-692 PQI-004).
//!
//! The probe sends a ClientHello that offers one group and no key share. A server that takes
//! the group answers with a HelloRetryRequest naming it; one that does not, with an alert. No
//! key is made, no handshake completes and nothing but the host name is sent. A server that
//! answers with a full ServerHello for the group (ignoring the empty list) takes it too.

use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{TcpStream, ToSocketAddrs as _};
use std::time::{Duration, Instant};

use super::{Check, Level, check};

/// X25519MLKEM768, the hybrid post-quantum group (IANA 0x11EC).
pub const X25519MLKEM768: u16 = 0x11ec;
/// X25519, the classical group every TLS 1.3 client offers.
pub const X25519: u16 = 0x001d;
/// How long one ask may take in all: the connection, the hello and the answer.
const WAIT: Duration = Duration::from_secs(5);
/// What a server's first answer may be at most: a ServerHello or an alert is far smaller.
const MAX_RECORD: usize = 16 * 1024 + 256;

/// What a server answered a ClientHello that offers one group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// It would use the group.
    Takes,
    /// It refused the hello: the alert's description.
    Refuses(u8),
}

/// A TLS 1.3 ClientHello for `server_name` (none for an IP address) that offers `group` alone
/// and no key share. `random` fills the random and the legacy session id.
#[must_use]
pub fn client_hello(server_name: Option<&str>, group: u16, random: [u8; 64]) -> Vec<u8> {
    fn ext(out: &mut Vec<u8>, kind: u16, data: &[u8]) {
        out.extend(kind.to_be_bytes());
        out.extend(len16(data.len()));
        out.extend(data);
    }
    let mut extensions = Vec::new();
    if let Some(name) = server_name {
        let mut entry = vec![0];
        entry.extend(len16(name.len()));
        entry.extend(name.as_bytes());
        let mut list = len16(entry.len()).to_vec();
        list.extend(entry);
        ext(&mut extensions, 0x0000, &list);
    }
    let mut groups = len16(2).to_vec();
    groups.extend(group.to_be_bytes());
    ext(&mut extensions, 0x000a, &groups);
    // ECDSA, RSA-PSS and RSA with SHA-256/384/512, and Ed25519: whatever certificate it has.
    let schemes: [u16; 9] = [
        0x0403, 0x0503, 0x0603, 0x0804, 0x0805, 0x0806, 0x0401, 0x0501, 0x0807,
    ];
    let mut signatures = len16(schemes.len() * 2).to_vec();
    signatures.extend(schemes.iter().flat_map(|s| s.to_be_bytes()));
    ext(&mut extensions, 0x000d, &signatures);
    ext(&mut extensions, 0x002b, &[2, 3, 4]);
    // An empty list of key shares: the server names the group it would use.
    ext(&mut extensions, 0x0033, &[0, 0]);

    let mut body = vec![3, 3];
    body.extend(&random[..32]);
    body.push(32);
    body.extend(&random[32..]);
    // TLS_AES_128_GCM_SHA256, TLS_AES_256_GCM_SHA384, TLS_CHACHA20_POLY1305_SHA256.
    body.extend([0, 6, 0x13, 0x01, 0x13, 0x02, 0x13, 0x03]);
    body.extend([1, 0]);
    body.extend(len16(extensions.len()));
    body.extend(extensions);

    let mut handshake = vec![1];
    handshake.extend(&u32::try_from(body.len()).unwrap_or(0).to_be_bytes()[1..]);
    handshake.extend(body);
    let mut record = vec![22, 3, 1];
    record.extend(len16(handshake.len()));
    record.extend(handshake);
    record
}

/// A length that fits two bytes, as they are sent; the hello's parts are far shorter.
fn len16(len: usize) -> [u8; 2] {
    u16::try_from(len).unwrap_or(u16::MAX).to_be_bytes()
}

/// Takes `n` bytes off the front of `rest`.
fn take<'a>(rest: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
    if rest.len() < n {
        return Err("the answer ends early".into());
    }
    let (head, tail) = rest.split_at(n);
    *rest = tail;
    Ok(head)
}

fn take16(rest: &mut &[u8]) -> Result<usize, String> {
    let b = take(rest, 2)?;
    Ok(usize::from(u16::from_be_bytes([b[0], b[1]])))
}

/// Reads a server's first record (`bytes`, as received).
///
/// # Errors
/// What it was instead of an alert, a HelloRetryRequest or a ServerHello for a group.
pub fn read_answer(bytes: &[u8], group: u16) -> Result<Answer, String> {
    let mut rest = bytes;
    let header = take(&mut rest, 5).map_err(|_| "no TLS answer".to_owned())?;
    let len = usize::from(u16::from_be_bytes([header[3], header[4]]));
    let mut record = take(&mut rest, len)?;
    match header[0] {
        21 => {
            let alert = take(&mut record, 2)?;
            return Ok(Answer::Refuses(alert[1]));
        }
        22 => {}
        other => return Err(format!("not a TLS answer (record type {other})")),
    }
    let kind = take(&mut record, 4)?;
    if kind[0] != 2 {
        return Err(format!("not a ServerHello (handshake type {})", kind[0]));
    }
    let body_len =
        (usize::from(kind[1]) << 16) | (usize::from(kind[2]) << 8) | usize::from(kind[3]);
    let mut body = take(&mut record, body_len)?;
    take(&mut body, 2)?;
    // A HelloRetryRequest differs by its random alone; either names the group it chose.
    take(&mut body, 32)?;
    let session = usize::from(take(&mut body, 1)?[0]);
    take(&mut body, session + 2 + 1)?;
    let ext_len = take16(&mut body)?;
    let mut extensions = take(&mut body, ext_len)?;
    while !extensions.is_empty() {
        let kind = take16(&mut extensions)?;
        let len = take16(&mut extensions)?;
        let mut data = take(&mut extensions, len)?;
        if kind == 0x0033 {
            let chosen = u16::try_from(take16(&mut data)?).unwrap_or(0);
            return if chosen == group {
                Ok(Answer::Takes)
            } else {
                Err(format!(
                    "it chose group {chosen:#06x}, which was not offered"
                ))
            };
        }
    }
    Err("its answer names no group (TLS 1.2?)".into())
}

/// Asks `host:port` whether it takes `group`, within 5 s in all.
///
/// # Errors
/// It could not be reached or answered something else.
pub fn ask(host: &str, port: u16, group: u16) -> Result<Answer, String> {
    ask_within(host, port, group, WAIT)
}

/// The time left before `deadline`; an error once it passed.
fn left(deadline: Instant) -> Result<Duration, String> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err("no answer in time".into())
    } else {
        Ok(left)
    }
}

/// Fills `buf` from `stream` before `deadline`, however the peer spreads its bytes.
fn read_before(stream: &mut TcpStream, buf: &mut [u8], deadline: Instant) -> Result<(), String> {
    let mut filled = 0;
    while filled < buf.len() {
        stream
            .set_read_timeout(Some(left(deadline)?))
            .map_err(|e| e.to_string())?;
        match stream.read(&mut buf[filled..]) {
            Ok(0) => return Err("the connection ended".into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err("no answer in time".into());
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

/// [`ask`] with all of it done within `wait`.
fn ask_within(host: &str, port: u16, group: u16, wait: Duration) -> Result<Answer, String> {
    let deadline = Instant::now() + wait;
    let name = host.trim_start_matches('[').trim_end_matches(']');
    let addresses: Vec<_> = (name, port)
        .to_socket_addrs()
        .map_err(|e| format!("{host} does not resolve: {e}"))?
        .collect();
    let mut last = format!("{host} has no address");
    let mut stream = None;
    for address in addresses {
        let Ok(time) = left(deadline) else { break };
        match TcpStream::connect_timeout(&address, time) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last = format!("{address}: {e}"),
        }
    }
    let mut stream = stream.ok_or(last)?;
    stream
        .set_write_timeout(Some(left(deadline)?))
        .map_err(|e| e.to_string())?;
    let server_name = name.parse::<std::net::IpAddr>().is_err().then_some(name);
    stream
        .write_all(&client_hello(server_name, group, fresh_random()))
        .map_err(|e| format!("sending the hello: {e}"))?;
    // One record: its header says how long it is.
    let mut answer = vec![0; 5];
    read_before(&mut stream, &mut answer, deadline).map_err(|e| format!("no TLS answer: {e}"))?;
    let len = usize::from(u16::from_be_bytes([answer[3], answer[4]]));
    if len > MAX_RECORD {
        return Err(format!("not a TLS answer ({len} bytes)"));
    }
    answer.resize(5 + len, 0);
    read_before(&mut stream, &mut answer[5..], deadline)
        .map_err(|e| format!("the answer ends early: {e}"))?;
    read_answer(&answer, group)
}

/// Bytes that differ from hello to hello. Nothing secret depends on them: no key is made.
fn fresh_random() -> [u8; 64] {
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut out = [0; 64];
    for chunk in out.chunks_mut(8) {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        chunk.copy_from_slice(&hasher.finish().to_be_bytes());
    }
    out
}

/// The host and port of an `https` URL.
fn https_authority(url: &str) -> Option<(String, u16)> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (inner, after) = v6.split_once(']')?;
        (format!("[{inner}]"), after.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_owned(), Some(p)),
            None => (authority.to_owned(), None),
        }
    };
    let port = match port {
        Some(p) => p.parse().ok()?,
        None => 443,
    };
    (!host.is_empty() && host != "[]").then_some((host, port))
}

/// The `public TLS` line for `url`; none for an URL that is not `https`. At most two asks of
/// 5 s each; a proxy the first could not ask is not asked again.
#[must_use]
pub fn public_tls_check(url: &str) -> Option<Check> {
    check_within(url, WAIT)
}

fn check_within(url: &str, wait: Duration) -> Option<Check> {
    let (host, port) = https_authority(url.trim())?;
    let name = if port == 443 {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    let hybrid = ask_within(&host, port, X25519MLKEM768, wait);
    let classical = match &hybrid {
        Ok(_) => ask_within(&host, port, X25519, wait),
        Err(why) => Err(why.clone()),
    };
    Some(verdict(&name, &hybrid, &classical))
}

/// The line for what the proxy answered, each group's answer or why it could not be asked.
#[must_use]
pub fn verdict(
    name: &str,
    hybrid: &Result<Answer, String>,
    classical: &Result<Answer, String>,
) -> Check {
    const HOW: &str = "docs/operations.md, \"Post-quantum TLS and SSH\"";
    let line = |level, detail: String| check("public TLS", level, detail);
    match (hybrid, classical) {
        (Ok(Answer::Takes), Ok(Answer::Takes)) => line(
            Level::Ok,
            format!(
                "{name} takes X25519MLKEM768 (hybrid post-quantum) and X25519 (classical, for \
                 clients without it)"
            ),
        ),
        (Ok(Answer::Refuses(_)), Ok(Answer::Takes)) => line(
            Level::Warn,
            format!(
                "{name} takes classical key exchange only (X25519), not X25519MLKEM768: Caddy \
                 2.10+ offers it by itself, nginx with OpenSSL 3.5+; see {HOW}"
            ),
        ),
        (Ok(Answer::Takes), Ok(Answer::Refuses(_))) => line(
            Level::Warn,
            format!(
                "{name} takes X25519MLKEM768 but refused X25519: browsers and clients without \
                 the hybrid are refused; put the classical groups back ({HOW})"
            ),
        ),
        (Ok(Answer::Refuses(a)), Ok(Answer::Refuses(b))) => line(
            Level::Warn,
            format!(
                "{name} refused TLS 1.3 with X25519MLKEM768 (alert {a}) and with X25519 \
                 (alert {b})"
            ),
        ),
        (Err(why), _) | (_, Err(why)) => line(
            Level::Warn,
            format!("could not ask {name} which key exchange it takes: {why}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `random` of a HelloRetryRequest (RFC 8446 §4.1.3): SHA-256 of "HelloRetryRequest".
    const RETRY_RANDOM: [u8; 32] = [
        0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8,
        0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8,
        0x33, 0x9c,
    ];

    /// The extensions of a hello, as (type, data).
    fn extensions(hello: &[u8]) -> Vec<(u16, Vec<u8>)> {
        // record header 5, handshake header 4, version 2, random 32
        let mut at = 5 + 4 + 2 + 32;
        at += 1 + usize::from(hello[at]);
        let suites = usize::from(u16::from_be_bytes([hello[at], hello[at + 1]]));
        at += 2 + suites;
        at += 1 + usize::from(hello[at]);
        let end = at + 2 + usize::from(u16::from_be_bytes([hello[at], hello[at + 1]]));
        at += 2;
        let mut out = Vec::new();
        while at < end {
            let kind = u16::from_be_bytes([hello[at], hello[at + 1]]);
            let len = usize::from(u16::from_be_bytes([hello[at + 2], hello[at + 3]]));
            out.push((kind, hello[at + 4..at + 4 + len].to_vec()));
            at += 4 + len;
        }
        assert_eq!(at, end, "extensions end where their length says");
        assert_eq!(end, hello.len(), "nothing after the extensions");
        out
    }

    #[test]
    fn the_hello_offers_one_group_no_key_share_and_only_tls_1_3() {
        let hello = client_hello(Some("yulius.example.com"), X25519MLKEM768, [7; 64]);
        assert!(hello.len() > 9, "{hello:?}");
        assert_eq!(hello[0], 22, "a handshake record");
        let record = usize::from(u16::from_be_bytes([hello[3], hello[4]]));
        assert_eq!(record, hello.len() - 5);
        assert_eq!(hello[5], 1, "a ClientHello");
        let body =
            (usize::from(hello[6]) << 16) | (usize::from(hello[7]) << 8) | usize::from(hello[8]);
        assert_eq!(body, hello.len() - 9);
        assert_eq!(hello[9..11], [3, 3], "legacy version TLS 1.2");
        let ext = extensions(&hello);
        let find = |kind: u16| {
            ext.iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, d)| d.clone())
                .unwrap_or_default()
        };
        assert_eq!(
            find(0x000a),
            [0, 2, 0x11, 0xec],
            "supported_groups: the one group"
        );
        assert_eq!(find(0x0033), [0, 0], "key_share: none");
        assert_eq!(find(0x002b), [2, 3, 4], "supported_versions: TLS 1.3 only");
        let sni = find(0x0000);
        assert!(sni.ends_with(b"yulius.example.com"), "{sni:?}");
        assert!(!find(0x000d).is_empty(), "signature_algorithms");
        // An address has no server name (RFC 6066).
        let by_address = client_hello(None, X25519, [7; 64]);
        let ext = extensions(&by_address);
        assert!(ext.iter().all(|(k, _)| *k != 0));
        assert!(
            ext.iter()
                .any(|(k, d)| *k == 0x000a && d[..] == [0, 2, 0, 0x1d])
        );
    }

    /// A ServerHello-shaped record with `random` and a key_share extension of `share`.
    fn server_hello(random: [u8; 32], share: &[u8]) -> Vec<u8> {
        let mut body = vec![3, 3];
        body.extend(random);
        body.push(32);
        body.extend([9; 32]);
        body.extend([0x13, 0x01, 0]);
        let mut ext = vec![0, 0x2b, 0, 2, 3, 4, 0, 0x33];
        ext.extend(u16::try_from(share.len()).unwrap_or(0).to_be_bytes());
        ext.extend(share);
        body.extend(u16::try_from(ext.len()).unwrap_or(0).to_be_bytes());
        body.extend(ext);
        let mut handshake = vec![2];
        handshake.extend(&u32::try_from(body.len()).unwrap_or(0).to_be_bytes()[1..]);
        handshake.extend(body);
        let mut record = vec![22, 3, 3];
        record.extend(u16::try_from(handshake.len()).unwrap_or(0).to_be_bytes());
        record.extend(handshake);
        record
    }

    #[test]
    fn a_retry_naming_the_group_takes_it_and_an_alert_refuses() {
        let retry = server_hello(RETRY_RANDOM, &[0x11, 0xec]);
        assert_eq!(read_answer(&retry, X25519MLKEM768), Ok(Answer::Takes));
        // A retry for another group than the one offered is no answer to trust.
        assert!(read_answer(&retry, X25519).is_err());
        // A full ServerHello (a server that ignores the empty share list) names it too.
        let mut share = vec![0, 0x1d, 0, 32];
        share.extend([1; 32]);
        assert_eq!(
            read_answer(&server_hello([5; 32], &share), X25519),
            Ok(Answer::Takes)
        );
        // handshake_failure: the group is not configured.
        assert_eq!(
            read_answer(&[21, 3, 3, 0, 2, 2, 40], X25519MLKEM768),
            Ok(Answer::Refuses(40))
        );
        // protocol_version: no TLS 1.3 there.
        assert_eq!(
            read_answer(&[21, 3, 1, 0, 2, 2, 70], X25519),
            Ok(Answer::Refuses(70))
        );
        for junk in [
            &b"HTTP/1.1 400 Bad Request\r\n\r\n"[..],
            &[22, 3, 3, 0, 4, 2, 0, 0, 9][..],
            &[22, 3, 3][..],
            &[][..],
            &retry[..retry.len() - 1],
        ] {
            assert!(read_answer(junk, X25519).is_err(), "{junk:?}");
        }
    }

    #[test]
    fn the_line_says_hybrid_and_classical_and_warns_otherwise() {
        let both = verdict("y.example.com", &Ok(Answer::Takes), &Ok(Answer::Takes));
        assert_eq!(both.level, Level::Ok, "{}", both.detail);
        assert!(both.detail.contains("X25519MLKEM768") && both.detail.contains("X25519"));
        let classical = verdict(
            "y.example.com",
            &Ok(Answer::Refuses(40)),
            &Ok(Answer::Takes),
        );
        assert_eq!(classical.level, Level::Warn);
        for needed in ["Caddy 2.10", "OpenSSL 3.5", "Post-quantum TLS and SSH"] {
            assert!(
                classical.detail.contains(needed),
                "{needed}: {}",
                classical.detail
            );
        }
        let only_pq = verdict(
            "y.example.com",
            &Ok(Answer::Takes),
            &Ok(Answer::Refuses(40)),
        );
        assert_eq!(only_pq.level, Level::Warn);
        assert!(only_pq.detail.contains("refused"), "{}", only_pq.detail);
        let unreachable = verdict(
            "y.example.com",
            &Err("connection refused".into()),
            &Err("connection refused".into()),
        );
        assert_eq!(unreachable.level, Level::Warn);
        assert!(
            unreachable.detail.contains("connection refused"),
            "{}",
            unreachable.detail
        );
        // Never a failure: the doctor's exit code does not depend on the proxy's groups.
        for c in [both, classical, only_pq, unreachable] {
            assert_ne!(c.level, Level::Fail);
            assert_eq!(c.name, "public TLS");
        }
    }

    /// A listener on loopback that sends `first` to each connection, then a byte every
    /// `trickle` until the peer goes; the number of connections it took.
    fn listener(
        first: Vec<u8>,
        trickle: Duration,
    ) -> Result<(u16, std::sync::Arc<std::sync::atomic::AtomicUsize>), std::io::Error> {
        let socket = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = socket.local_addr()?.port();
        let taken = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = taken.clone();
        std::thread::spawn(move || {
            for stream in socket.incoming().map_while(Result::ok) {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let first = first.clone();
                std::thread::spawn(move || {
                    let mut stream = stream;
                    if stream.write_all(&first).is_err() {
                        return;
                    }
                    loop {
                        std::thread::sleep(trickle);
                        if stream.write_all(&[0]).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Ok((port, taken))
    }

    /// Review round 1 of SPEC-692: one deadline holds for the whole ask, also against a peer
    /// that sends a byte just before each read would time out.
    #[test]
    fn a_peer_that_trickles_bytes_is_given_up_on_at_the_deadline() -> Result<(), std::io::Error> {
        let (port, _) = listener(vec![22, 3, 3, 0x3e, 0x80], Duration::from_millis(100))?;
        let started = std::time::Instant::now();
        let answer = ask_within(
            "127.0.0.1",
            port,
            X25519MLKEM768,
            Duration::from_millis(500),
        );
        assert!(answer.is_err(), "{answer:?}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        Ok(())
    }

    /// Review round 1 of SPEC-692: a proxy that does not answer the first ask is not asked a
    /// second time; the line says why.
    #[test]
    fn a_proxy_that_does_not_answer_is_asked_once() -> Result<(), std::io::Error> {
        let (port, taken) = listener(Vec::new(), Duration::from_secs(3600))?;
        let started = std::time::Instant::now();
        let line = check_within(
            &format!("https://127.0.0.1:{port}"),
            Duration::from_millis(500),
        );
        let line = line.map(|c| (c.level, c.detail));
        assert!(
            matches!(&line, Some((Level::Warn, d)) if d.contains("could not ask") && d.contains("no answer in time")),
            "{line:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(taken.load(std::sync::atomic::Ordering::SeqCst), 1);
        Ok(())
    }

    #[test]
    fn only_an_https_url_is_asked() {
        assert_eq!(public_tls_check("http://yulius.localhost:8080"), None);
        assert_eq!(public_tls_check("not a url"), None);
        assert_eq!(public_tls_check(""), None);
        // Nothing listens on the discard port of loopback: asked, and a warning says why not.
        let line = public_tls_check("https://127.0.0.1:9/").map(|c| (c.level, c.detail));
        assert!(
            matches!(&line, Some((Level::Warn, d)) if d.contains("127.0.0.1:9")),
            "{line:?}"
        );
    }
}

/// SPEC-692 PQI-004 against a real TLS server: OpenSSL 3.5's `s_server` with the groups a
/// proxy may be configured with.
#[cfg(all(test, target_os = "linux"))]
mod real_server {
    use super::*;
    use std::io::BufRead as _;
    use std::process::{Child, Command, Stdio};

    struct Server(Child);

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn serve(
        dir: &std::path::Path,
        groups: &str,
    ) -> Result<(Server, u16), Box<dyn std::error::Error>> {
        let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
        if !cert.exists() {
            let made = Command::new("openssl")
                .args([
                    "req",
                    "-x509",
                    "-newkey",
                    "ec",
                    "-pkeyopt",
                    "ec_paramgen_curve:P-256",
                ])
                .args(["-nodes", "-days", "1", "-subj", "/CN=localhost", "-keyout"])
                .arg(&key)
                .arg("-out")
                .arg(&cert)
                .stderr(Stdio::null())
                .status()?;
            assert!(made.success(), "openssl req: {made}");
        }
        let port = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port();
        let mut child = Command::new("openssl")
            .args(["s_server", "-accept"])
            .arg(format!("127.0.0.1:{port}"))
            .arg("-cert")
            .arg(&cert)
            .arg("-key")
            .arg(&key)
            .args(["-groups", groups, "-www"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let out = child.stdout.take().ok_or("no stdout")?;
        let server = Server(child);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
        loop {
            match rx.recv_timeout(Duration::from_secs(20)) {
                Ok(line) if line.starts_with("ACCEPT") => return Ok((server, port)),
                Ok(_) => {}
                Err(e) => {
                    return Err(format!("openssl s_server {groups} did not listen: {e}").into());
                }
            }
        }
    }

    #[test]
    fn a_real_server_is_told_apart_by_the_groups_it_takes() -> Result<(), Box<dyn std::error::Error>>
    {
        // The hybrid needs OpenSSL 3.5's command line (the CI image has it); an older one is
        // skipped with the reason, as the archive tests do without `tar`.
        let groups = Command::new("openssl")
            .args(["list", "-tls-groups"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        if !groups.contains("X25519MLKEM768") {
            eprintln!("skipped: no openssl that knows X25519MLKEM768 (OpenSSL 3.5+)");
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        for (groups, level, says) in [
            (
                "X25519MLKEM768:X25519:P-256:P-384",
                Level::Ok,
                "takes X25519MLKEM768",
            ),
            (
                "X25519:P-256:P-384",
                Level::Warn,
                "classical key exchange only",
            ),
            ("X25519MLKEM768", Level::Warn, "refused X25519"),
        ] {
            let (_server, port) = serve(dir.path(), groups)?;
            let line = public_tls_check(&format!("https://127.0.0.1:{port}/"))
                .ok_or("an https URL is asked")?;
            assert_eq!(line.level, level, "{groups}: {}", line.detail);
            assert!(line.detail.contains(says), "{groups}: {}", line.detail);
        }
        Ok(())
    }
}
