//! `yulius-release-signature`: makes a release key pair, signs a commit, verifies a signature
//! (SPEC-700, ADR-0488). Production CD runs it after each promotion (`scripts/cd/release_signature.sh`).
//!
//! - `keygen --secret-out <file> --public-out <file>`: a new hybrid key; the private half goes
//!   to a new 0600 file and is never printed; prints the key id.
//! - `sign --repo <dir> --commit <id>`: the tag message of the commit's signature, on standard
//!   output; the key is read from `YULIUS_RELEASE_SIGNING_KEY`.
//! - `verify --repo <dir> --commit <id> [--ref <ref>] [--public-key <file>]...`: checks the tag
//!   (default `refs/tags/yulius-signature/<id>`) with the pinned keys (or the given ones); exit 0
//!   only when verified.

use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

use clap::{Parser, Subcommand};
use yulius_signing::check::State;
use yulius_signing::keys::{PublicKey, SigningKey};

/// The environment variable that holds the signing key.
const KEY_ENV: &str = "YULIUS_RELEASE_SIGNING_KEY";
/// Longest reading of a repository.
const TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Parser)]
#[command(
    name = "yulius-release-signature",
    about = "Sign and verify Yulius releases (Ed25519 + ML-DSA-65)"
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Make a new release key pair.
    Keygen {
        /// The new file for the private key (one line, mode 0600; must not exist).
        #[arg(long)]
        secret_out: PathBuf,
        /// The new file for the public key.
        #[arg(long)]
        public_out: PathBuf,
    },
    /// Print the signature tag message of a commit (key in YULIUS_RELEASE_SIGNING_KEY).
    Sign {
        /// The repository.
        #[arg(long)]
        repo: PathBuf,
        /// The full commit id.
        #[arg(long)]
        commit: String,
    },
    /// Verify a commit's signature tag.
    Verify {
        /// The repository.
        #[arg(long)]
        repo: PathBuf,
        /// The full commit id.
        #[arg(long)]
        commit: String,
        /// The tag ref (default refs/tags/yulius-signature/<commit>).
        #[arg(long = "ref")]
        refname: Option<String>,
        /// Trust these public keys instead of the pinned ones.
        #[arg(long)]
        public_key: Vec<PathBuf>,
    },
}

fn git_in(repo: &Path) -> impl Fn() -> Command + '_ {
    move || {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE");
        command
    }
}

fn write_new(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        Cmd::Keygen {
            secret_out,
            public_out,
        } => {
            let (key, line) = SigningKey::generate().map_err(|e| e.to_string())?;
            write_new(&secret_out, line.as_bytes(), 0o600)?;
            write_new(&public_out, key.public().to_text().as_bytes(), 0o644)?;
            println!("{}", key.public().id());
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Sign { repo, commit } => {
            let line = zeroize::Zeroizing::new(
                std::env::var(KEY_ENV).map_err(|_| format!("{KEY_ENV} is not set"))?,
            );
            let key = SigningKey::from_line(&line).map_err(|e| format!("{KEY_ENV}: {e}"))?;
            if !yulius_signing::pinned::keys().contains(key.public()) {
                eprintln!(
                    "yulius-release-signature: warning: key {} is not pinned in this release",
                    key.public().id()
                );
            }
            let release =
                yulius_signing::git::sign_release(&git_in(&repo), &commit, &key, TIMEOUT)?;
            print!("{}", release.to_message());
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Verify {
            repo,
            commit,
            refname,
            public_key,
        } => {
            let trusted = if public_key.is_empty() {
                yulius_signing::pinned::keys()
            } else {
                public_key
                    .iter()
                    .map(|path| {
                        let text = std::fs::read_to_string(path)
                            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
                        PublicKey::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
                    })
                    .collect::<Result<Vec<_>, String>>()?
            };
            let refname = refname
                .unwrap_or_else(|| format!("refs/tags/{}", yulius_signing::tag_name(&commit)));
            let verdict = yulius_signing::git::check_release(
                &git_in(&repo),
                &commit,
                &refname,
                &trusted,
                TIMEOUT,
            );
            println!("{}: {}", verdict.state.as_str(), verdict.reason);
            Ok(if verdict.state == State::Verified {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("yulius-release-signature: {err}");
            ExitCode::from(2)
        }
    }
}
