//! The helper's release signature check (SPEC-700): real Git repositories with signature tags
//! made by the same code production CD runs, fake cargo, systemctl and health. Each verdict is
//! kept; unsigned and badly signed commits are built while the switch is off and refused before
//! cargo runs once it is on; updates that skip releases, and rollbacks, keep working.

use yulius_contracts::update::{
    INSTALLED_SIGNATURE_FILE, ReleaseSignature, SIGNATURE_FILE, SignatureHalf, SignatureState,
};
use yulius_signing::keys::SigningKey;
use yulius_signing::manifest::SignedRelease;

use super::*;

const T: Duration = Duration::from_secs(60);

impl Env {
    fn work(&self) -> Result<PathBuf, Box<dyn std::error::Error>> {
        Ok(self.dir.path().canonicalize()?.join("work"))
    }

    /// Signs `commit` with `key` as CD does, lets `change` alter the tag, and pushes the tag.
    fn sign_with(
        &self,
        commit: &str,
        key: &SigningKey,
        change: impl FnOnce(&mut SignedRelease),
    ) -> TestResult {
        let work = self.work()?;
        let make = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&work).env("GIT_CONFIG_GLOBAL", "/dev/null");
            c
        };
        let mut release = yulius_signing::git::sign_release(&make, commit, key, T)?;
        change(&mut release);
        let message = work.join(".git").join("signature-message");
        std::fs::write(&message, release.to_message())?;
        let tag = yulius_signing::tag_name(commit);
        git_in(
            &work,
            &[
                "tag",
                "--force",
                "--annotate",
                "--cleanup=verbatim",
                "--file",
                &message.to_string_lossy(),
                &tag,
                commit,
            ],
        )?;
        git_in(
            &work,
            &[
                "push",
                "--quiet",
                "--force",
                &self.args.repo,
                &format!("refs/tags/{tag}"),
            ],
        )?;
        Ok(())
    }

    fn sign(&self, commit: &str, key: &SigningKey) -> TestResult {
        self.sign_with(commit, key, |_| {})
    }

    fn trust(&mut self, key: &SigningKey) {
        self.args.trusted_keys = Some(vec![key.public().clone()]);
    }

    fn verdict(&self, name: &str) -> Result<ReleaseSignature, Box<dyn std::error::Error>> {
        Ok(serde_json::from_slice(&std::fs::read(
            self.args.state_dir.join(name),
        )?)?)
    }

    fn cargo_ran(&self) -> bool {
        self.bin("cargo.log").exists()
    }

    fn build(&self, id: &str, commit: &str) -> Result<HelperStatus, Box<dyn std::error::Error>> {
        self.request(id, HelperAction::Build, commit)?;
        self.run()
    }

    fn install(&self, id: &str, commit: &str) -> Result<HelperStatus, Box<dyn std::error::Error>> {
        self.request(id, HelperAction::Install, commit)?;
        self.run()
    }
}

#[test]
fn a_verified_commit_is_built_and_its_verdict_follows_it_to_the_install() -> TestResult {
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    env.sign(&env.c, &key)?;
    env.health(None)?;
    let built = env.build("sig-0001-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done, "{built:?}");
    let verdict = env.verdict(SIGNATURE_FILE)?;
    assert_eq!(verdict.state, SignatureState::Verified, "{verdict:?}");
    assert_eq!(
        (verdict.ed25519, verdict.ml_dsa_65),
        (SignatureHalf::Valid, SignatureHalf::Valid)
    );
    assert_eq!(verdict.key.as_deref(), Some(key.public().id()));
    assert_eq!(
        (verdict.id.as_str(), verdict.commit.as_str()),
        ("sig-0001-build", env.c.as_str())
    );
    assert!(!verdict.required);
    assert!(!env.args.state_dir.join(INSTALLED_SIGNATURE_FILE).exists());
    let installed = env.install("sig-0001-install", &env.c)?;
    assert_eq!(installed.state, HelperState::Done, "{installed:?}");
    assert_eq!(env.verdict(INSTALLED_SIGNATURE_FILE)?, verdict);
    // The service user reads both.
    for name in [SIGNATURE_FILE, INSTALLED_SIGNATURE_FILE] {
        let mode = std::fs::metadata(env.args.state_dir.join(name))?
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644, "{name}");
    }
    Ok(())
}

#[test]
fn an_unsigned_commit_is_built_with_a_warning_and_refused_when_required() -> TestResult {
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    let built = env.build("sig-0002-build", &env.c)?;
    assert_eq!(
        built.state,
        HelperState::Done,
        "the switch is off: {built:?}"
    );
    let verdict = env.verdict(SIGNATURE_FILE)?;
    assert_eq!(verdict.state, SignatureState::Unsigned);
    assert!(
        verdict.reason.contains("no tag yulius-signature/"),
        "{verdict:?}"
    );

    let mut env = Env::new()?;
    env.trust(&key);
    env.args.require_signature = true;
    let refused = env.build("sig-0003-build", &env.c)?;
    assert_eq!(refused.state, HelperState::Failed, "{refused:?}");
    let error = refused.error.unwrap_or_default();
    assert!(error.starts_with("Refused: Not signed"), "{error}");
    assert!(error.contains("YULIUS_UPDATE_REQUIRE_SIGNATURE"), "{error}");
    assert!(!env.cargo_ran(), "refused before cargo ran");
    assert!(!env.args.state_dir.join("staged").join("commit").exists());
    let verdict = env.verdict(SIGNATURE_FILE)?;
    assert_eq!(verdict.state, SignatureState::Unsigned);
    assert!(verdict.required);
    Ok(())
}

/// A tag whose ML-DSA-65 half is removed, or has one byte changed.
fn ml_dsa_changed(env: &mut Env, forged: bool) -> Result<SigningKey, Box<dyn std::error::Error>> {
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    env.sign_with(&env.c, &key, |release| {
        if forged {
            if let Some(sig) = release.ml_dsa_65.as_mut() {
                sig[1234] ^= 0x10;
            }
        } else {
            release.ml_dsa_65 = None;
        }
    })?;
    Ok(key)
}

#[test]
fn a_missing_ml_dsa_half_is_reported_and_refused_when_required() -> TestResult {
    let mut env = Env::new()?;
    ml_dsa_changed(&mut env, false)?;
    let built = env.build("sig-0004-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done);
    let verdict = env.verdict(SIGNATURE_FILE)?;
    assert_eq!(
        (verdict.state, verdict.ed25519, verdict.ml_dsa_65),
        (
            SignatureState::Unsigned,
            SignatureHalf::Valid,
            SignatureHalf::Missing
        )
    );
    assert!(
        verdict.reason.contains("ML-DSA-65 half is missing"),
        "{verdict:?}"
    );

    let mut env = Env::new()?;
    ml_dsa_changed(&mut env, false)?;
    env.args.require_signature = true;
    let refused = env.build("sig-0005-build", &env.c)?;
    assert_eq!(refused.state, HelperState::Failed);
    assert!(
        refused
            .error
            .unwrap_or_default()
            .contains("ML-DSA-65 half is missing")
    );
    assert!(!env.cargo_ran());
    Ok(())
}

#[test]
fn a_forged_ml_dsa_half_is_reported_and_refused_when_required() -> TestResult {
    let mut env = Env::new()?;
    ml_dsa_changed(&mut env, true)?;
    let built = env.build("sig-0006-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done);
    let verdict = env.verdict(SIGNATURE_FILE)?;
    assert_eq!(
        (verdict.state, verdict.ed25519, verdict.ml_dsa_65),
        (
            SignatureState::Invalid,
            SignatureHalf::Valid,
            SignatureHalf::Invalid
        )
    );

    let mut env = Env::new()?;
    ml_dsa_changed(&mut env, true)?;
    env.args.require_signature = true;
    let refused = env.build("sig-0007-build", &env.c)?;
    assert_eq!(refused.state, HelperState::Failed);
    assert!(
        refused
            .error
            .unwrap_or_default()
            .contains("ML-DSA-65 half of the signature does not verify")
    );
    assert!(!env.cargo_ran());
    Ok(())
}

#[test]
fn a_signature_by_a_key_the_binary_does_not_pin_is_invalid() -> TestResult {
    // No test key trusted: the binary's own pinned keys decide.
    let env = Env::new()?;
    let (stranger, _) = SigningKey::generate()?;
    env.sign(&env.c, &stranger)?;
    let built = env.build("sig-0008-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done);
    let verdict = env.verdict(SIGNATURE_FILE)?;
    assert_eq!(verdict.state, SignatureState::Invalid);
    assert!(verdict.reason.contains("does not trust"), "{verdict:?}");
    Ok(())
}

#[test]
fn a_signature_moved_onto_another_commit_is_invalid() -> TestResult {
    // b's valid signature, retagged as c's (an attacker's replay).
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    let work = env.work()?;
    let make = || {
        let mut c = Command::new("git");
        c.arg("-C").arg(&work).env("GIT_CONFIG_GLOBAL", "/dev/null");
        c
    };
    let of_b = yulius_signing::git::sign_release(&make, &env.b, &key, T)?;
    env.sign_with(&env.c, &key, |release| *release = of_b)?;
    env.args.require_signature = true;
    let refused = env.build("sig-0009-build", &env.c)?;
    assert_eq!(refused.state, HelperState::Failed);
    assert_eq!(env.verdict(SIGNATURE_FILE)?.state, SignatureState::Invalid);
    assert!(!env.cargo_ran());
    Ok(())
}

#[test]
fn signatures_that_cannot_be_fetched_leave_the_commit_unchecked() -> TestResult {
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    env.sign(&env.c, &key)?;
    // A Git whose fetch of the signature tags fails (as an outage between two fetches would).
    let git = env.bin("git");
    script(
        &git,
        r#"case "$*" in *fetch*refs/yulius-signature/*) echo "fatal: unable to access" >&2; exit 128 ;; esac
exec git "$@""#,
    )?;
    env.args.git = git;
    let built = env.build("sig-0010-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done, "{built:?}");
    let verdict = env.verdict(SIGNATURE_FILE)?;
    assert_eq!(verdict.state, SignatureState::Unchecked);
    assert!(
        verdict.reason.contains("could not be fetched"),
        "{verdict:?}"
    );

    let mut env2 = Env::new()?;
    env2.trust(&key);
    env2.args.git = env.args.git.clone();
    env2.args.require_signature = true;
    let refused = env2.build("sig-0011-build", &env2.c)?;
    assert_eq!(refused.state, HelperState::Failed);
    assert!(!env2.cargo_ran());
    Ok(())
}

#[test]
fn an_instance_that_skipped_releases_installs_the_newest_signed_head() -> TestResult {
    // Installed at a; b and c were released (signed) meanwhile; the instance goes to c at once.
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    env.args.require_signature = true;
    std::fs::create_dir_all(&env.args.state_dir)?;
    std::fs::write(env.args.state_dir.join("installed-commit"), &env.a)?;
    env.sign(&env.b, &key)?;
    env.sign(&env.c, &key)?;
    env.health(None)?;
    let built = env.build("sig-0012-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done, "{built:?}");
    let installed = env.install("sig-0012-install", &env.c)?;
    assert_eq!(installed.state, HelperState::Done, "{installed:?}");
    assert_eq!(std::fs::read_to_string(&env.args.binary)?, env.c);
    assert_eq!(env.verdict(INSTALLED_SIGNATURE_FILE)?.commit, env.c);
    Ok(())
}

#[test]
fn a_failed_install_rolls_back_and_keeps_the_previous_release_s_verdict() -> TestResult {
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    env.sign(&env.b, &key)?;
    env.sign(&env.c, &key)?;
    env.health(Some(env.c.clone()))?;
    assert_eq!(
        env.build("sig-0013-build", &env.b)?.state,
        HelperState::Done
    );
    assert_eq!(
        env.install("sig-0013-install", &env.b)?.state,
        HelperState::Done
    );
    let before = env.verdict(INSTALLED_SIGNATURE_FILE)?;
    assert_eq!(before.commit, env.b);
    assert_eq!(
        env.build("sig-0014-build", &env.c)?.state,
        HelperState::Done
    );
    let rolled = env.install("sig-0014-install", &env.c)?;
    assert_eq!(rolled.state, HelperState::RolledBack, "{rolled:?}");
    assert_eq!(std::fs::read_to_string(&env.args.binary)?, env.b);
    assert_eq!(env.verdict(INSTALLED_SIGNATURE_FILE)?, before);
    Ok(())
}

#[test]
fn an_unsigned_revert_after_a_signed_release_installs_while_the_switch_is_off() -> TestResult {
    // A release with the check is installed (b, signed); production reverts it and promotes
    // again: c, whose tree is a's and which nobody signed. The instance goes back to that code.
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    env.sign(&env.b, &key)?;
    env.health(None)?;
    assert_eq!(
        env.build("sig-0015-build", &env.b)?.state,
        HelperState::Done
    );
    assert_eq!(
        env.install("sig-0015-install", &env.b)?.state,
        HelperState::Done
    );
    let built = env.build("sig-0016-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done, "{built:?}");
    assert_eq!(
        env.install("sig-0016-install", &env.c)?.state,
        HelperState::Done
    );
    let installed = env.verdict(INSTALLED_SIGNATURE_FILE)?;
    assert_eq!(
        (installed.commit.as_str(), installed.state),
        (env.c.as_str(), SignatureState::Unsigned)
    );
    Ok(())
}

#[test]
fn a_build_staged_without_a_verdict_leaves_no_installed_verdict_of_another_release() -> TestResult {
    // A staged build from a helper before SPEC-700 has no verdict beside it.
    let mut env = Env::new()?;
    std::fs::create_dir_all(&env.args.state_dir)?;
    std::fs::write(
        env.args.state_dir.join(INSTALLED_SIGNATURE_FILE),
        serde_json::to_vec(&ReleaseSignature {
            id: "old-0000-build".into(),
            commit: env.b.clone(),
            state: SignatureState::Verified,
            ed25519: SignatureHalf::Valid,
            ml_dsa_65: SignatureHalf::Valid,
            key: None,
            reason: "x".into(),
            required: false,
            checked_at: 1,
        })?,
    )?;
    env.health(None)?;
    env.stage(&env.c)?;
    assert_eq!(
        env.install("sig-0017-install", &env.c)?.state,
        HelperState::Done
    );
    assert!(!env.args.state_dir.join(INSTALLED_SIGNATURE_FILE).exists());
    Ok(())
}

#[test]
fn the_switch_is_off_unless_the_unit_turns_it_on() {
    use clap::CommandFactory as _;
    #[derive(clap::Parser)]
    struct Cli {
        #[command(flatten)]
        args: HelperArgs,
    }
    // Read from the definition, not by parsing: parsing would read this process's environment.
    let command = Cli::command();
    let switch = command
        .get_arguments()
        .find(|a| a.get_id() == "require_signature");
    assert_eq!(
        switch.and_then(|a| a.get_env()).and_then(|e| e.to_str()),
        Some("YULIUS_UPDATE_REQUIRE_SIGNATURE")
    );
    let default: Vec<String> = switch
        .map(|a| {
            a.get_default_values()
                .iter()
                .map(|v| v.to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(default, ["false"]);
    const { assert!(!yulius_signing::REQUIRE_BY_DEFAULT) };
    // `trusted_keys` has no flag and no variable.
    assert!(
        command
            .get_arguments()
            .all(|a| a.get_id() != "trusted_keys")
    );
}

/// Continuity (SPEC-700 AC-1): the server and helper of the release before talk to this helper
/// through `request.json` and `status.json`, which the check left as they were. The request as
/// that server writes it still parses, and the status carries no new key (the release before
/// reads it into the same struct); the verdict travels only in files of its own.
#[test]
fn the_release_before_reads_the_same_request_and_status() -> TestResult {
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    env.sign(&env.c, &key)?;
    env.health(None)?;
    let request = format!(
        r#"{{"version":1,"id":"sig-0009-build","action":"build","commit":"{}","token":null,"requested_at":1}}"#,
        env.c
    );
    let parsed: HelperRequest = serde_json::from_str(&request)?;
    assert_eq!(parsed.commit, env.c);
    // And what this server writes has exactly the keys the release before's strict parser takes.
    let written = serde_json::to_value(&parsed)?;
    let mut request_keys: Vec<&String> =
        written.as_object().ok_or("not an object")?.keys().collect();
    request_keys.sort();
    assert_eq!(
        request_keys,
        ["action", "commit", "id", "requested_at", "token", "version"]
    );
    let keys = |path: &Path| -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let value: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
        let mut keys: Vec<String> = value
            .as_object()
            .ok_or("not an object")?
            .keys()
            .cloned()
            .collect();
        keys.sort();
        Ok(keys)
    };
    let before = [
        "action",
        "commit",
        "error",
        "host_check",
        "id",
        "log_tail",
        "previous",
        "progress",
        "state",
        "step",
        "updated_at",
        "version",
    ];
    assert_eq!(
        env.build("sig-0009-build", &env.c)?.state,
        HelperState::Done
    );
    assert_eq!(keys(&env.args.state_dir.join("status.json"))?, before);
    assert_eq!(
        env.install("sig-0009-install", &env.c)?.state,
        HelperState::Done
    );
    assert_eq!(keys(&env.args.state_dir.join("status.json"))?, before);
    Ok(())
}

impl Env {
    /// Whether the helper's checkout holds `object`.
    fn checkout_has(&self, object: &str) -> bool {
        Command::new("git")
            .arg("-C")
            .arg(self.args.state_dir.join("src"))
            .args(["cat-file", "-e", object])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .is_ok_and(|s| s.success())
    }

    fn push_tag_ref(&self, args: &[&str]) -> TestResult {
        let work = self.work()?;
        git_in(&work, args)?;
        Ok(())
    }
}

/// Review round 1 of SPEC-700: anyone who may push tags can put anything behind
/// `yulius-signature/*`. The helper fetches only the tag of the commit it builds, so nothing else
/// in that namespace reaches the root-owned checkout, however large.
#[test]
fn only_the_built_commit_s_tag_is_fetched() -> TestResult {
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    env.sign(&env.c, &key)?;
    let work = env.work()?;
    let junk = work.join("junk.bin");
    let mut bytes = Vec::with_capacity(1 << 20);
    let mut x: u32 = 0x9e37_79b9;
    while bytes.len() < 1 << 20 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    std::fs::write(&junk, &bytes)?;
    let blob = git_in(&work, &["hash-object", "-w", &junk.to_string_lossy()])?;
    env.push_tag_ref(&["tag", "yulius-signature/junk-1", &blob])?;
    env.push_tag_ref(&[
        "push",
        "--quiet",
        &env.args.repo,
        "refs/tags/yulius-signature/junk-1",
    ])?;
    let built = env.build("sig-0020-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done, "{built:?}");
    assert_eq!(env.verdict(SIGNATURE_FILE)?.state, SignatureState::Verified);
    assert!(!env.checkout_has(&blob), "the junk tag's blob was fetched");
    Ok(())
}

/// A tag named for the commit that points at another one is refused as invalid from the remote's
/// own answer, before anything is fetched.
#[test]
fn a_tag_named_for_the_commit_but_of_another_is_invalid_unfetched() -> TestResult {
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    // b's genuine signature tag, published under c's name.
    env.sign(&env.b, &key)?;
    let work = env.work()?;
    let tag_of_b = git_in(
        &work,
        &[
            "rev-parse",
            &format!("refs/tags/yulius-signature/{}", env.b),
        ],
    )?;
    env.push_tag_ref(&[
        "push",
        "--quiet",
        &env.args.repo,
        &format!("{tag_of_b}:refs/tags/yulius-signature/{}", env.c),
    ])?;
    let built = env.build("sig-0021-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done, "{built:?}");
    let verdict = env.verdict(SIGNATURE_FILE)?;
    assert_eq!(verdict.state, SignatureState::Invalid, "{verdict:?}");
    assert!(verdict.reason.contains("another object"), "{verdict:?}");
    assert!(!env.checkout_has(&tag_of_b), "the tag was fetched");
    Ok(())
}

/// A tag deleted on the remote after an earlier build reads as unsigned, not as the tag the
/// checkout kept.
#[test]
fn a_tag_removed_since_the_last_build_reads_unsigned() -> TestResult {
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    env.sign(&env.c, &key)?;
    assert_eq!(
        env.build("sig-0022-build", &env.c)?.state,
        HelperState::Done
    );
    assert_eq!(env.verdict(SIGNATURE_FILE)?.state, SignatureState::Verified);
    env.push_tag_ref(&[
        "push",
        "--quiet",
        &env.args.repo,
        &format!(":refs/tags/yulius-signature/{}", env.c),
    ])?;
    assert_eq!(
        env.build("sig-0023-build", &env.c)?.state,
        HelperState::Done
    );
    assert_eq!(env.verdict(SIGNATURE_FILE)?.state, SignatureState::Unsigned);
    Ok(())
}

/// The remote that cannot be asked which tag it holds leaves the commit unchecked, and the build
/// goes on while the switch is off.
#[test]
fn a_remote_that_cannot_list_the_tag_leaves_the_commit_unchecked() -> TestResult {
    let mut env = Env::new()?;
    let git = env.bin("git");
    script(
        &git,
        r#"case "$1 $2 $3 $4" in *ls-remote*) printf '\033[31mfatal: unable to access\033[0m\n' >&2; exit 128 ;; esac
exec git "$@""#,
    )?;
    env.args.git = git;
    let built = env.build("sig-0024-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done, "{built:?}");
    let verdict = env.verdict(SIGNATURE_FILE)?;
    assert_eq!(verdict.state, SignatureState::Unchecked);
    // Git's words reach a terminal through `yulius doctor`: no control characters.
    assert!(
        verdict.reason.contains("fatal: unable to access"),
        "{verdict:?}"
    );
    assert!(!verdict.reason.chars().any(char::is_control), "{verdict:?}");
    Ok(())
}

/// Review round 1: with the switch on, a build staged without a verified signature (before the
/// switch was turned on) is not installed either.
#[test]
fn with_the_switch_on_an_unverified_staged_build_is_not_installed() -> TestResult {
    let mut env = Env::new()?;
    env.health(None)?;
    assert_eq!(
        env.build("sig-0025-build", &env.c)?.state,
        HelperState::Done
    );
    assert_eq!(env.verdict(SIGNATURE_FILE)?.state, SignatureState::Unsigned);
    env.args.require_signature = true;
    let refused = env.install("sig-0025-install", &env.c)?;
    assert_eq!(refused.state, HelperState::Failed, "{refused:?}");
    assert!(
        refused
            .error
            .as_deref()
            .unwrap_or_default()
            .starts_with("Refused: "),
        "{refused:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&env.args.binary)?,
        OLD,
        "nothing installed"
    );
    assert!(
        !env.bin("systemctl.log").exists(),
        "the service was not stopped"
    );
    Ok(())
}

/// Review round 2 of SPEC-700: the tag is fetched by the id the listing named, so one replaced
/// on the remote between the listing and the fetch is never fetched in its place.
#[test]
fn a_tag_replaced_after_the_listing_is_not_fetched() -> TestResult {
    let mut env = Env::new()?;
    let (key, _) = SigningKey::generate()?;
    env.trust(&key);
    env.sign(&env.c, &key)?;
    let work = env.work()?;
    let junk = work.join("junk.bin");
    std::fs::write(
        &junk,
        "junk that must not reach the checkout\n".repeat(4096),
    )?;
    let blob = git_in(&work, &["hash-object", "-w", &junk.to_string_lossy()])?;
    let tag = format!("refs/tags/yulius-signature/{}", env.c);
    // A Git that, at the tag's fetch, first lets "someone" swap the remote's tag for a blob.
    let git = env.bin("git");
    script(
        &git,
        &format!(
            r#"case "$*" in *fetch*refs/yulius-signature/*)
  GIT_CONFIG_GLOBAL=/dev/null git -C '{work}' push --quiet --force '{repo}' '{blob}:{tag}' ;;
esac
exec git "$@""#,
            work = work.display(),
            repo = env.args.repo,
        ),
    )?;
    env.args.git = git;
    let built = env.build("sig-0026-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done, "{built:?}");
    let listed = git_in(&work, &["ls-remote", &env.args.repo, &tag])?;
    assert!(
        listed.starts_with(&blob),
        "the swap did not happen: {listed}"
    );
    assert!(!env.checkout_has(&blob), "the swapped-in blob was fetched");
    let verdict = env.verdict(SIGNATURE_FILE)?;
    // The original tag is no longer at a tip: fetched (protocol v2) or refused (unchecked).
    assert!(
        matches!(
            verdict.state,
            SignatureState::Verified | SignatureState::Unchecked
        ),
        "{verdict:?}"
    );
    Ok(())
}

/// A lightweight tag named for the commit (here of a blob) is invalid and never fetched.
#[test]
fn a_lightweight_tag_named_for_the_commit_is_invalid_unfetched() -> TestResult {
    let env = Env::new()?;
    let work = env.work()?;
    let junk = work.join("junk.bin");
    std::fs::write(&junk, "a blob behind a lightweight tag\n".repeat(4096))?;
    let blob = git_in(&work, &["hash-object", "-w", &junk.to_string_lossy()])?;
    env.push_tag_ref(&[
        "push",
        "--quiet",
        &env.args.repo,
        &format!("{blob}:refs/tags/yulius-signature/{}", env.c),
    ])?;
    let built = env.build("sig-0027-build", &env.c)?;
    assert_eq!(built.state, HelperState::Done, "{built:?}");
    let verdict = env.verdict(SIGNATURE_FILE)?;
    assert_eq!(verdict.state, SignatureState::Invalid, "{verdict:?}");
    assert!(
        verdict.reason.contains("not an annotated tag"),
        "{verdict:?}"
    );
    assert!(!env.checkout_has(&blob));
    Ok(())
}

/// Only this request's verdict is staged with its build: an older verdict of the same commit is
/// not.
#[test]
fn an_older_verdict_of_the_same_commit_is_not_staged() -> TestResult {
    let env = Env::new()?;
    let helper = Helper::new(env.args.clone());
    let staged = env.args.state_dir.join("staged");
    std::fs::create_dir_all(&staged)?;
    let older = super::super::signature::report(
        "sig-0001-build",
        &env.c,
        &yulius_signing::check::unchecked("old"),
        false,
    );
    std::fs::write(
        env.args.state_dir.join(SIGNATURE_FILE),
        serde_json::to_vec(&older)?,
    )?;
    helper.stage_signature("sig-0002-build", &env.c, &staged);
    assert!(!staged.join(SIGNATURE_FILE).exists());
    helper.stage_signature("sig-0001-build", &env.c, &staged);
    assert!(staged.join(SIGNATURE_FILE).exists());
    Ok(())
}
