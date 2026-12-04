use std::path::Path;

use crate::instance::migrate::remote::*;
use crate::instance::migrate::target::Reply;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn a_destination_is_a_user_and_a_host_and_never_an_option() {
    for good in [
        "root@185.189.47.160",
        "new-host.example.com",
        "root@[2001:db8::1]",
        "deploy@new_host",
    ] {
        assert!(destination_ok(good), "{good}");
    }
    for bad in [
        "",
        "-oProxyCommand=sh",
        "root@-oProxyCommand=sh",
        "root@host;reboot",
        "root@host name",
        "a@b@c",
        "@host",
        "root@",
        "$(id)@host",
    ] {
        assert!(!destination_ok(bad), "{bad}");
    }
    assert_eq!(host_part("root@185.189.47.160"), "185.189.47.160");
    assert_eq!(host_part("new-host"), "new-host");
}

#[test]
fn every_remote_command_is_a_constant_and_values_stay_out_of_it() {
    let ssh = Ssh::new(
        "root@new-host",
        2222,
        Path::new("/var/lib/yulius-migrate"),
        "yulius-migrate-ab12",
    )
    .with_kex(None);
    let args = ssh.args(true, STEP);
    // The destination and the command come last, after the end of options.
    let n = args.len();
    assert_eq!(args[n - 3..], ["--", "root@new-host", STEP]);
    assert_eq!(args[..2], ["-p", "2222"]);
    for option in [
        "BatchMode=yes",
        "IdentitiesOnly=yes",
        "StrictHostKeyChecking=accept-new",
        "UserKnownHostsFile=/var/lib/yulius-migrate/known_hosts",
    ] {
        assert!(
            args.iter().any(|a| a == option),
            "{option} missing: {args:?}"
        );
    }
    // Every call is a connection of its own, whatever root's ssh configuration says: no
    // shared master outlives the key.
    for option in ["ControlMaster=no", "ControlPath=none"] {
        assert!(args.iter().any(|a| a == option), "{args:?}");
    }
    // The key lands on a line of its own, also after a file without a final newline.
    assert!(ADD_KEY.contains("{ echo; cat; } >> ~/.ssh/authorized_keys"));
    let key = args
        .iter()
        .position(|a| a == "-i")
        .map(|i| args[i + 1].as_str());
    assert_eq!(key, Some("/var/lib/yulius-migrate/key"));
    // The operator's own sign-in: no key, no batch mode, so ssh may ask.
    let own = ssh.args(false, ADD_KEY);
    assert!(
        !own.iter().any(|a| a == "-i" || a == "BatchMode=yes"),
        "{own:?}"
    );
    assert_eq!(own.last().map(String::as_str), Some(ADD_KEY));
    // Nothing a request could name is in a command.
    for command in [PUT_BUILD, STEP, RECEIVE, UNTAR, ADD_KEY, SINK, HELLO] {
        assert!(
            !command.contains("{}") && !command.contains('$') && !command.contains('%'),
            "{command}"
        );
    }
}

/// SPEC-470 MVB-004: a connection of a run that nobody signs in for offers the one-time key
/// and nothing of root's: no call without the key, no agent, no other method, and no ssh
/// configuration, which may name a key of root's for the host.
#[test]
fn a_connection_without_a_sign_in_offers_the_one_time_key_alone() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut ssh = Ssh::new("root@new-host", 22, dir.path(), "yulius-migrate-ab12")
        .without_sign_in()
        .with_kex(None);
    for args in [ssh.args(true, STEP), ssh.args(false, ADD_KEY)] {
        assert_eq!(args[..2], ["-F", "none"], "{args:?}");
        for option in [
            "IdentitiesOnly=yes",
            "BatchMode=yes",
            "IdentityAgent=none",
            "PreferredAuthentications=publickey",
        ] {
            assert!(args.iter().any(|a| a == option), "{option}: {args:?}");
        }
        let key = args
            .iter()
            .position(|a| a == "-i")
            .map(|i| args[i + 1].clone());
        assert_eq!(key, Some(dir.path().join("key").display().to_string()));
        let n = args.len();
        assert_eq!(args[n - 3..n - 1], ["--", "root@new-host"]);
    }
    // The operator's sign-in is not tried at all, whether or not a key was made.
    std::fs::write(
        dir.path().join("key.pub"),
        "ssh-ed25519 AAAA yulius-migrate-ab12\n",
    )?;
    let refused = ssh.install_key();
    assert!(
        refused
            .as_ref()
            .is_err_and(|why| why.contains("never signs in as root")),
        "{refused:?}"
    );
    // The usual connection reads root's configuration and may ask.
    let usual = Ssh::new("root@new-host", 22, dir.path(), "yulius-migrate-ab12").with_kex(None);
    assert!(!usual.args(true, STEP).iter().any(|a| a == "-F"));
    assert!(
        !usual
            .args(false, ADD_KEY)
            .iter()
            .any(|a| a == "BatchMode=yes")
    );
    Ok(())
}

#[test]
fn the_reply_is_the_last_marked_line_of_a_steps_output() {
    let output = "Reading package lists...\nYULIUS-REPLY {\"lines\":[]}\nSetting up caddy\n\
                  YULIUS-REPLY {\"lines\":[{\"name\":\"packages\",\"outcome\":\"ok\",\"detail\":\"d\"}]}\n";
    let reply = parse_reply(output).unwrap_or_default();
    assert_eq!(reply.lines.len(), 1);
    assert_eq!(reply.lines[0].name, "packages");
    assert_eq!(parse_reply("apt said things\n"), None);
    assert_eq!(parse_reply("YULIUS-REPLY not json\n"), None);
    assert_eq!(parse_reply("YULIUS-REPLY {}\n"), Some(Reply::default()));
}

#[test]
fn a_connection_without_its_key_says_so_and_a_forgotten_key_is_such_a_one() -> TestResult {
    // The wording a move's finish tells "deleted here" by (SPEC-467 LFT-004); `ssh` is not run.
    let dir = tempfile::tempdir()?;
    let mut ssh = Ssh::new("root@new-host", 22, dir.path(), "yulius-migrate-ab12");
    assert!(ssh.reachable().is_err_and(|why| why.contains(NO_KEY)));
    // What a finish leaves: no key, no public half, no known hosts.
    for name in ["key", "key.pub", "known_hosts"] {
        std::fs::write(dir.path().join(name), "x")?;
    }
    ssh.forget();
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
    assert!(ssh.reachable().is_err_and(|why| why.contains(NO_KEY)));
    assert!(!NO_KEY.contains(KEY_REFUSED));
    Ok(())
}

/// `ssh -Q kex` and `ssh -G`'s line of the OpenSSH releases a move may run on (SPEC-692).
const KNOWN_8_2: &str = "diffie-hellman-group14-sha256\ncurve25519-sha256\ncurve25519-sha256@libssh.org\n\
                         ecdh-sha2-nistp256\nsntrup4591761x25519-sha512@tinyssh.org\n";
const DEFAULT_8_2: &str = "user root\nkexalgorithms curve25519-sha256,curve25519-sha256@libssh.org,\
                           ecdh-sha2-nistp256,ecdh-sha2-nistp384,ecdh-sha2-nistp521,\
                           diffie-hellman-group-exchange-sha256,diffie-hellman-group14-sha256\nport 22\n";
/// OpenSSH 8.9p1 (Ubuntu 22.04), as it answered on 2026-12-04.
const KNOWN_8_9: &str = "diffie-hellman-group1-sha1\ndiffie-hellman-group14-sha1\n\
                         diffie-hellman-group14-sha256\ndiffie-hellman-group16-sha512\n\
                         diffie-hellman-group18-sha512\ndiffie-hellman-group-exchange-sha1\n\
                         diffie-hellman-group-exchange-sha256\necdh-sha2-nistp256\n\
                         ecdh-sha2-nistp384\necdh-sha2-nistp521\ncurve25519-sha256\n\
                         curve25519-sha256@libssh.org\nsntrup761x25519-sha512@openssh.com\n";
const DEFAULT_8_9: &str = "kexalgorithms curve25519-sha256,curve25519-sha256@libssh.org,\
                           ecdh-sha2-nistp256,ecdh-sha2-nistp384,ecdh-sha2-nistp521,\
                           sntrup761x25519-sha512@openssh.com,diffie-hellman-group-exchange-sha256,\
                           diffie-hellman-group16-sha512,diffie-hellman-group18-sha512,\
                           diffie-hellman-group14-sha256\n";
const KNOWN_10: &str = "curve25519-sha256\nsntrup761x25519-sha512\nsntrup761x25519-sha512@openssh.com\n\
                        mlkem768x25519-sha256\necdh-sha2-nistp256\n";
const DEFAULT_10: &str = "kexalgorithms mlkem768x25519-sha256,sntrup761x25519-sha512,\
                          sntrup761x25519-sha512@openssh.com,curve25519-sha256,ecdh-sha2-nistp256\n";

/// SPEC-692 PQI-001/002: the hybrid post-quantum key exchanges the local `ssh` knows go first,
/// every algorithm it would offer anyway stays, and a client that knows none, or already puts
/// them first, is left as it is.
#[test]
fn a_move_offers_the_post_quantum_kex_its_ssh_knows_first_and_keeps_the_rest() {
    // OpenSSH 8.2 knows none of them (the withdrawn tinyssh one is not offered): unchanged.
    assert_eq!(kex_preference(KNOWN_8_2, DEFAULT_8_2), None);
    // OpenSSH 8.9 knows sntrup761 under its old name and offers it after the ECDH curves; the
    // list a recorded run gave a real 8.9 client, which then agreed on sntrup761 with an
    // OpenSSH 10.0 sshd and on curve25519 with an 8.2 one (SPEC-692 Evidence).
    assert_eq!(
        kex_preference(KNOWN_8_9, DEFAULT_8_9).as_deref(),
        Some(
            "sntrup761x25519-sha512@openssh.com,curve25519-sha256,curve25519-sha256@libssh.org,\
             ecdh-sha2-nistp256,ecdh-sha2-nistp384,ecdh-sha2-nistp521,\
             diffie-hellman-group-exchange-sha256,diffie-hellman-group16-sha512,\
             diffie-hellman-group18-sha512,diffie-hellman-group14-sha256"
        )
    );
    // OpenSSH 10 already offers them first: unchanged.
    assert_eq!(kex_preference(KNOWN_10, DEFAULT_10), None);
    // Root's configuration narrowed the list: the hybrids go in front, its choice stays whole.
    let narrowed = "kexalgorithms curve25519-sha256,ecdh-sha2-nistp384\n";
    assert_eq!(
        kex_preference(KNOWN_10, narrowed).as_deref(),
        Some(
            "mlkem768x25519-sha256,sntrup761x25519-sha512,sntrup761x25519-sha512@openssh.com,\
             curve25519-sha256,ecdh-sha2-nistp384"
        )
    );
    // Only some first, or in another order: all of them, in the preferred order.
    let sntrup_first =
        "kexalgorithms sntrup761x25519-sha512,mlkem768x25519-sha256,curve25519-sha256\n";
    assert_eq!(
        kex_preference(KNOWN_10, sntrup_first).as_deref(),
        Some(
            "mlkem768x25519-sha256,sntrup761x25519-sha512,sntrup761x25519-sha512@openssh.com,\
             curve25519-sha256"
        )
    );
    // Nothing usable read: unchanged, never a list made up here.
    assert_eq!(kex_preference("", DEFAULT_10), None);
    assert_eq!(kex_preference(KNOWN_10, ""), None);
    assert_eq!(kex_preference(KNOWN_10, "user root\nport 22\n"), None);
    assert_eq!(kex_preference(KNOWN_10, "kexalgorithms \n"), None);
}

/// SPEC-692 PQI-001: the preference travels as one full `KexAlgorithms` before the
/// destination, and a connection without one passes no such option.
#[test]
fn the_kex_preference_is_one_option_before_the_destination() -> TestResult {
    let dir = tempfile::tempdir()?;
    let list = "mlkem768x25519-sha256,curve25519-sha256";
    for ssh in [
        Ssh::new("root@new-host", 22, dir.path(), "yulius-migrate-ab12"),
        Ssh::new("root@new-host", 22, dir.path(), "yulius-migrate-ab12").without_sign_in(),
    ] {
        let preferring = ssh.clone().with_kex(Some(list.into()));
        for args in [preferring.args(true, STEP), preferring.args(false, ADD_KEY)] {
            let at = args
                .iter()
                .position(|a| a.starts_with("KexAlgorithms="))
                .ok_or("no KexAlgorithms")?;
            assert_eq!(args[at - 1], "-o");
            assert_eq!(args[at], format!("KexAlgorithms={list}"));
            let dash = args.iter().position(|a| a == "--").ok_or("no --")?;
            assert!(at < dash, "{args:?}");
            assert_eq!(
                args.iter().filter(|a| a.contains("KexAlgorithms")).count(),
                1
            );
        }
        let plain = ssh.with_kex(None);
        assert!(
            !plain
                .args(true, STEP)
                .iter()
                .any(|a| a.contains("KexAlgorithms"))
        );
    }
    Ok(())
}

/// A throwaway `sshd` on loopback that offers `kex` (none: its defaults), unprivileged: as
/// root it runs as `nobody` through `setpriv`, which needs no privilege-separation directory.
/// Its account may be locked: a move's `ssh` reaches the key exchange and the host key all
/// the same, which is what a `KexAlgorithms` changes.
#[cfg(target_os = "linux")]
struct TestSshd {
    child: std::process::Child,
    port: u16,
    user: String,
}

#[cfg(target_os = "linux")]
impl TestSshd {
    /// None, with the reason printed, on a machine without OpenSSH's server (or, as root,
    /// without `setpriv`), as the archive tests do without `tar`. The CI image has both.
    fn start(dir: &Path, kex: Option<&str>) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        use std::io::BufRead as _;
        use std::os::unix::fs::PermissionsExt as _;
        use std::process::{Command, Stdio};
        let root = nix::unistd::geteuid().is_root();
        let has = |program: &str| {
            Command::new(program)
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok()
        };
        if !Path::new("/usr/sbin/sshd").exists() || (root && !has("setpriv")) {
            eprintln!("skipped: no /usr/sbin/sshd (openssh-server) or, as root, no setpriv");
            return Ok(None);
        }
        let host_key = dir.join("host_key");
        let status = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&host_key)
            .status()?;
        assert!(status.success(), "ssh-keygen: {status}");
        if root {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))?;
            std::os::unix::fs::chown(&host_key, Some(65534), Some(65534))?;
        }
        let port = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port();
        let config = dir.join("sshd_config");
        let kex = kex
            .map(|k| format!("KexAlgorithms {k}\n"))
            .unwrap_or_default();
        std::fs::write(
            &config,
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\n\
                 StrictModes no\nUsePAM no\nPidFile none\n{kex}",
                host_key.display(),
                dir.join("authorized_keys").display()
            ),
        )?;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o644))?;
        let sshd = ["/usr/sbin/sshd", "-D", "-e", "-f"];
        let mut command = if root {
            let mut c = Command::new("setpriv");
            c.args(["--reuid=65534", "--regid=65534", "--clear-groups"])
                .args(sshd);
            c
        } else {
            let mut c = Command::new(sshd[0]);
            c.args(&sshd[1..]);
            c
        };
        let mut child = command
            .arg(&config)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("/usr/sbin/sshd (openssh-server) is needed: {e}"))?;
        let stderr = child.stderr.take().ok_or("no stderr")?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
            {
                let _ = tx.send(line);
            }
        });
        let user = if root {
            "nobody".to_owned()
        } else {
            nix::unistd::User::from_uid(nix::unistd::geteuid())?
                .ok_or("this uid has no user name")?
                .name
        };
        let sshd = Self { child, port, user };
        let mut said = Vec::new();
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(20)) {
                Ok(line) if line.contains("Server listening") => return Ok(Some(sshd)),
                Ok(line) => said.push(line),
                Err(e) => {
                    return Err(format!("sshd did not listen ({e}): {}", said.join(" / ")).into());
                }
            }
        }
    }

    /// The key exchange `ssh` with `args` (a move's, plus `-v`) agreed on.
    fn kex_of(&self, ssh: &Ssh) -> Result<String, Box<dyn std::error::Error>> {
        let mut args = vec!["-v".to_owned()];
        args.extend(ssh.args(true, HELLO));
        let out = std::process::Command::new("ssh")
            .args(&args)
            .stdin(std::process::Stdio::null())
            .output()?;
        let said = String::from_utf8_lossy(&out.stderr);
        let agreed = said
            .lines()
            .find_map(|l| l.strip_prefix("debug1: kex: algorithm: "))
            .ok_or_else(|| format!("no key exchange in ssh's words: {said}"))?;
        assert!(
            said.contains("Server host key: ssh-ed25519"),
            "the host key was not reached: {said}"
        );
        Ok(agreed.trim().to_owned())
    }
}

#[cfg(target_os = "linux")]
impl Drop for TestSshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// SPEC-692 PQI-003: with the arguments a move gives the real local OpenSSH, a new host whose
/// sshd has the hybrids agrees on the first of them this OpenSSH knows, and one whose sshd
/// offers only classical kex still connects with a classical one. Both with what the local
/// `ssh` says and with a list made from a classical-only configuration.
#[cfg(target_os = "linux")]
#[test]
fn a_real_openssh_agrees_on_the_hybrid_with_a_pq_host_and_on_classical_without() -> TestResult {
    let known = String::from_utf8(
        std::process::Command::new("ssh")
            .args(["-Q", "kex"])
            .output()?
            .stdout,
    )?;
    let hybrid = PQ_KEX
        .into_iter()
        .find(|name| known.lines().any(|l| l == *name))
        .unwrap_or("curve25519-sha256");
    let narrowed = kex_preference(
        &known,
        "kexalgorithms curve25519-sha256,ecdh-sha2-nistp256\n",
    );
    for (server_kex, want) in [
        (None, hybrid),
        (
            Some("curve25519-sha256,ecdh-sha2-nistp256"),
            "curve25519-sha256",
        ),
    ] {
        let server_dir = tempfile::tempdir()?;
        let Some(sshd) = TestSshd::start(server_dir.path(), server_kex)? else {
            return Ok(());
        };
        let client_dir = tempfile::tempdir()?;
        let destination = format!("{}@127.0.0.1", sshd.user);
        let mut ssh = Ssh::new(
            &destination,
            sshd.port,
            client_dir.path(),
            "yulius-migrate-pq",
        )
        .without_sign_in();
        let public = ssh.key()?;
        std::fs::write(
            server_dir.path().join("authorized_keys"),
            format!("{public}\n"),
        )?;
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(
                server_dir.path().join("authorized_keys"),
                std::fs::Permissions::from_mode(0o644),
            )?;
        }
        assert_eq!(
            sshd.kex_of(&ssh)?,
            want,
            "local ssh's own list, sshd {server_kex:?}"
        );
        let preferring = ssh.clone().with_kex(narrowed.clone());
        assert_eq!(
            sshd.kex_of(&preferring)?,
            want,
            "{narrowed:?}, sshd {server_kex:?}"
        );
    }
    Ok(())
}

/// A stub `ssh` for the kex queries (SPEC-692 review round 1): it records each call's
/// arguments in `calls` and answers as OpenSSH 8.9 does, or as `mode` says: `root-sets` (the
/// configuration read without `-F none` sets other kex), `fail` (exits 255), `refuse-list`
/// (refuses any `-o KexAlgorithms=`), `other-list` (takes it but would offer another list),
/// `hang` (writes its pid and sleeps).
fn stub_ssh(dir: &Path, mode: &str) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt as _;
    let calls = dir.join("calls");
    let known = KNOWN_8_9.replace('\n', "\\n");
    let default = DEFAULT_8_9.trim_end();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{calls}'\nmode='{mode}'\n\
         [ \"$mode\" = fail ] && exit 255\n\
         [ \"$mode\" = hang ] && {{ echo $$ > '{dir}/pid'; exec sleep 30; }}\n\
         case \" $* \" in\n\
         *' -Q kex '*) printf '{known}' ;;\n\
         *' -o KexAlgorithms='*) [ \"$mode\" = refuse-list ] && exit 255\n\
           [ \"$mode\" = other-list ] && {{ echo 'kexalgorithms curve25519-sha256'; exit 0; }}\n\
           for a; do case \"$a\" in KexAlgorithms=*) echo \"kexalgorithms ${{a#KexAlgorithms=}}\" ;; esac; done ;;\n\
         *' -F none '*) echo '{default}' ;;\n\
         *) [ \"$mode\" = root-sets ] && echo 'kexalgorithms curve25519-sha256' || echo '{default}' ;;\n\
         esac\n",
        calls = calls.display(),
        dir = dir.display(),
    );
    let path = dir.join("ssh");
    std::fs::write(&path, script)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

fn calls(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn kex_option(args: &[String]) -> Option<String> {
    args.iter()
        .find_map(|a| a.strip_prefix("KexAlgorithms="))
        .map(str::to_owned)
}

/// The list kex_preference gives the 8.9 answers.
fn list_8_9() -> String {
    kex_preference(KNOWN_8_9, DEFAULT_8_9).unwrap_or_default()
}

/// SPEC-692 PQI-001/002 through the production path: what `Ssh` asks the local `ssh`, and
/// that a run without sign-in reads no configuration of root's on the way (SPEC-470).
#[test]
fn a_move_asks_its_own_ssh_once_and_a_run_without_sign_in_reads_no_configuration() -> TestResult {
    let wait = std::time::Duration::from_secs(10);
    let target = "-p 2222 -- root@new-host";
    let list = list_8_9();
    assert!(
        list.starts_with("sntrup761x25519-sha512@openssh.com,"),
        "{list}"
    );

    let stub_dir = tempfile::tempdir()?;
    let stub = stub_ssh(stub_dir.path(), "ok")?;
    let keys = tempfile::tempdir()?;
    let alone = Ssh::new("root@new-host", 2222, keys.path(), "yulius-migrate-ab12")
        .with_kex(Some("stale".into()))
        .without_sign_in()
        .querying(&stub, wait);
    for _ in 0..3 {
        assert_eq!(kex_option(&alone.args(true, STEP)), Some(list.clone()));
    }
    assert_eq!(
        calls(stub_dir.path()),
        [
            "-Q kex".to_owned(),
            format!("-F none -G {target}"),
            format!("-F none -o KexAlgorithms={list} -G {target}"),
        ],
        "asked once, never without -F none"
    );

    // The usual run reads root's configuration, and compares it with the defaults.
    let stub_dir = tempfile::tempdir()?;
    let stub = stub_ssh(stub_dir.path(), "ok")?;
    let usual =
        Ssh::new("root@new-host", 2222, keys.path(), "yulius-migrate-ab12").querying(&stub, wait);
    assert_eq!(kex_option(&usual.args(false, ADD_KEY)), Some(list.clone()));
    assert_eq!(
        calls(stub_dir.path()),
        [
            "-Q kex".to_owned(),
            format!("-G {target}"),
            format!("-F none -G {target}"),
            format!("-o KexAlgorithms={list} -G {target}"),
        ]
    );
    Ok(())
}

/// SPEC-692 PQI-002: whatever goes wrong with the local `ssh`, a move passes no option and runs
/// as before; a `KexAlgorithms` that root's or the system's ssh configuration sets is kept as
/// it is; a list the local `ssh` refuses is never passed.
#[test]
fn a_move_passes_no_kex_when_its_ssh_fails_refuses_or_was_configured() -> TestResult {
    let wait = std::time::Duration::from_secs(10);
    let keys = tempfile::tempdir()?;
    for (mode, sign_in, want) in [
        ("fail", true, None),
        ("fail", false, None),
        ("refuse-list", true, None),
        ("other-list", true, None),
        ("root-sets", true, None),
        // Without sign-in nothing of root's is read: its configuration does not count.
        ("root-sets", false, Some(list_8_9())),
    ] {
        let stub_dir = tempfile::tempdir()?;
        let stub = stub_ssh(stub_dir.path(), mode)?;
        let mut ssh = Ssh::new("root@new-host", 2222, keys.path(), "yulius-migrate-ab12");
        if !sign_in {
            ssh = ssh.without_sign_in();
        }
        let ssh = ssh.querying(&stub, wait);
        assert_eq!(
            kex_option(&ssh.args(true, STEP)),
            want,
            "{mode}, sign-in {sign_in}"
        );
    }
    Ok(())
}

/// SPEC-692 PQI-002: a local `ssh` that does not answer in time is killed and reaped, and the
/// move goes on without the option.
#[cfg(target_os = "linux")]
#[test]
fn a_move_does_not_wait_for_an_ssh_that_hangs() -> TestResult {
    let stub_dir = tempfile::tempdir()?;
    let stub = stub_ssh(stub_dir.path(), "hang")?;
    let keys = tempfile::tempdir()?;
    let ssh = Ssh::new("root@new-host", 2222, keys.path(), "yulius-migrate-ab12")
        .querying(&stub, std::time::Duration::from_millis(300));
    let started = std::time::Instant::now();
    assert_eq!(kex_option(&ssh.args(true, STEP)), None);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    let pid = std::fs::read_to_string(stub_dir.path().join("pid"))?;
    assert!(
        !Path::new("/proc").join(pid.trim()).exists(),
        "the hanging ssh {} was not reaped",
        pid.trim()
    );
    Ok(())
}
