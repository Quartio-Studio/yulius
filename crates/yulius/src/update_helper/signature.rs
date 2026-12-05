//! A build's release signature check (SPEC-700, ADR-0488): before compiling, the helper reads
//! the commit's tag `yulius-signature/<commit>` and checks it with the keys pinned in its own
//! binary (`yulius_signing::pinned`). The verdict goes to `<state>/signature.json` (the update
//! view), stays with the staged build, and becomes `<state>/installed-signature.json` after a
//! healthy install (`yulius doctor`). With `require_signature` off, every verdict lets the build
//! go on; with it on, anything but `verified` refuses it before cargo runs.

use std::path::Path;

use yulius_contracts::update::{
    INSTALLED_SIGNATURE_FILE, MAX_STATUS_BYTES, ReleaseSignature, SIGNATURE_FILE, SignatureHalf,
    SignatureState,
};
use yulius_domain::update::short;
use yulius_signing::check::{Half, State, Verdict};

use std::time::Duration;

use super::{Helper, Output, last_line, now_ms, run_bounded};
use crate::wiring::update_files::{read_bounded, write_atomic};
use yulius_contracts::update::HelperRequest;

/// Where a fetched signature tag is kept in the checkout.
const SIGNATURE_REFS: &str = "refs/yulius-signature/";

/// Each signature step's bound: a listing, a fetch of one tag object, the check over the tree.
/// Short, so a stalled remote adds minutes, not quarter hours, to a build.
const SIGNATURE_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// The verdict in the contract's terms.
pub(super) fn report(
    id: &str,
    commit: &str,
    verdict: &Verdict,
    required: bool,
) -> ReleaseSignature {
    let half = |h: Half| match h {
        Half::Valid => SignatureHalf::Valid,
        Half::Missing => SignatureHalf::Missing,
        Half::Invalid => SignatureHalf::Invalid,
    };
    ReleaseSignature {
        id: id.to_owned(),
        commit: commit.to_owned(),
        state: match verdict.state {
            State::Verified => SignatureState::Verified,
            State::Unsigned => SignatureState::Unsigned,
            State::Invalid => SignatureState::Invalid,
            State::Unchecked => SignatureState::Unchecked,
        },
        ed25519: half(verdict.ed25519),
        ml_dsa_65: half(verdict.ml_dsa_65),
        key: verdict.key.clone(),
        reason: verdict.reason.clone(),
        required,
        checked_at: now_ms(),
    }
}

fn write_json(path: &Path, signature: &ReleaseSignature, mode: u32) {
    match serde_json::to_vec_pretty(signature) {
        Ok(bytes) => {
            if let Err(err) = write_atomic(path, &bytes, mode) {
                eprintln!("yulius update-helper: cannot keep the signature verdict: {err}");
            }
        }
        Err(err) => eprintln!("yulius update-helper: {err}"),
    }
}

/// Reads a kept verdict of `commit`.
pub(super) fn read_verdict(path: &Path, commit: &str) -> Option<ReleaseSignature> {
    let bytes = read_bounded(path, MAX_STATUS_BYTES).ok()?;
    serde_json::from_slice::<ReleaseSignature>(&bytes)
        .ok()
        .filter(|s| s.commit == commit)
}

/// Git's words with control characters replaced (they reach a terminal through `yulius doctor`).
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// What the remote holds at a commit's signature tag.
pub(super) enum Remote {
    /// No tag: unsigned.
    Absent,
    /// A tag of something else (another commit, a blob, a lightweight tag): why. Not fetched.
    Elsewhere(String),
    /// The annotated tag of the commit, now in the checkout.
    Fetched,
}

impl Helper {
    /// Git in the checkout, bounded by [`SIGNATURE_TIMEOUT`].
    fn signature_git(&self, args: &[&str], token: Option<&str>) -> Result<Output, String> {
        let mut command = self.git_command(token);
        command.args(args);
        run_bounded(&mut command, SIGNATURE_TIMEOUT, "git")
    }

    /// Fetches the signature tag of `commit` alone, and only once the remote's own answer says it
    /// is an annotated tag of that commit: nothing else under `yulius-signature/` reaches the
    /// checkout, whatever anyone pushed there. An error is the verdict "unchecked", never a
    /// failed build.
    pub(super) fn fetch_signature(
        &self,
        commit: &str,
        token: Option<&str>,
    ) -> Result<Remote, String> {
        let remote = format!("refs/tags/{}", yulius_signing::tag_name(commit));
        let local = format!("{SIGNATURE_REFS}{commit}");
        // Forget an earlier build's copy: a tag deleted since reads as unsigned.
        let forgot = self.signature_git(&["update-ref", "-d", &local], None)?;
        if !forgot.status.success() {
            return Err(clean(&last_line(&forgot.stderr)));
        }
        // The peeled line (`^{}`) is listed only when it is asked for by name.
        let peeled_name = format!("{remote}^{{}}");
        let listed = self.signature_git(&["ls-remote", "origin", &remote, &peeled_name], token)?;
        if !listed.status.success() {
            return Err(clean(&last_line(&listed.stderr)));
        }
        let (mut direct, mut peeled) = (None, None);
        for line in listed.stdout.lines() {
            match line.split_once('\t') {
                Some((id, name)) if name == remote => direct = Some(id.to_owned()),
                Some((id, name)) if name == peeled_name => peeled = Some(id.to_owned()),
                _ => {}
            }
        }
        match (direct, peeled) {
            (None, _) => Ok(Remote::Absent),
            (Some(_), None) => Ok(Remote::Elsewhere(
                "it is not an annotated tag of a commit".into(),
            )),
            (Some(_), Some(target)) if target != commit => Ok(Remote::Elsewhere(format!(
                "it is a tag of another commit, {}",
                short(&clean(&target))
            ))),
            (Some(_), Some(_)) => {
                let refspec = format!("+{remote}:{local}");
                let fetched = self.signature_git(
                    &["fetch", "--quiet", "--no-tags", "origin", &refspec],
                    token,
                )?;
                if fetched.status.success() {
                    Ok(Remote::Fetched)
                } else {
                    Err(clean(&last_line(&fetched.stderr)))
                }
            }
        }
    }

    /// Checks the commit's signature, keeps the verdict, and refuses the build when the
    /// signature is required and not verified.
    pub(super) fn check_signature(
        &self,
        request: &HelperRequest,
        fetched: Result<Remote, String>,
    ) -> Result<(), String> {
        let commit = request.commit.as_str();
        let verdict = match fetched {
            Err(err) => yulius_signing::check::unchecked(format!(
                "The signatures could not be fetched: {err}."
            )),
            Ok(Remote::Elsewhere(why)) => yulius_signing::check::malformed(&why),
            Ok(Remote::Absent | Remote::Fetched) => {
                let trusted = self
                    .args
                    .trusted_keys
                    .clone()
                    .unwrap_or_else(yulius_signing::pinned::keys);
                let make = || self.git_command(None);
                yulius_signing::git::check_release(
                    &make,
                    commit,
                    &format!("{SIGNATURE_REFS}{commit}"),
                    &trusted,
                    SIGNATURE_TIMEOUT,
                )
            }
        };
        let required = self.args.require_signature;
        let signature = report(&request.id, commit, &verdict, required);
        write_json(&self.state(SIGNATURE_FILE), &signature, 0o644);
        eprintln!(
            "yulius update-helper: signature of {}: {} ({})",
            short(commit),
            verdict.state.as_str(),
            verdict.reason
        );
        if required && verdict.state != State::Verified {
            return Err(format!(
                "Refused: {} This instance requires a verified release signature \
                 (YULIUS_UPDATE_REQUIRE_SIGNATURE); nothing was built.",
                verdict.reason
            ));
        }
        Ok(())
    }

    /// Keeps this build's verdict (request `id`) beside the staged binary.
    pub(super) fn stage_signature(&self, id: &str, commit: &str, staged: &Path) {
        let kept = staged.join(SIGNATURE_FILE);
        let _ = std::fs::remove_file(&kept);
        if let Some(signature) =
            read_verdict(&self.state(SIGNATURE_FILE), commit).filter(|s| s.id == id)
        {
            write_json(&kept, &signature, 0o600);
        }
    }

    /// With the switch on, a staged build is installed only with a verified verdict: one staged
    /// before the switch was turned on, or by a helper without the check, is refused.
    pub(super) fn install_allowed(&self, commit: &str, staged: &Path) -> Result<(), String> {
        if !self.args.require_signature {
            return Ok(());
        }
        let verified = read_verdict(&staged.join(SIGNATURE_FILE), commit)
            .is_some_and(|s| s.state == SignatureState::Verified);
        if verified {
            Ok(())
        } else {
            Err(format!(
                "Refused: the build of {} was staged without a verified release signature. This \
                 instance requires one (YULIUS_UPDATE_REQUIRE_SIGNATURE); nothing was installed. \
                 Build it again.",
                short(commit)
            ))
        }
    }

    /// After a healthy install: the staged build's verdict becomes the installed release's (or
    /// none, so that no verdict of another release stays).
    pub(super) fn record_installed_signature(&self, commit: &str, staged: &Path) {
        let installed = self.state(INSTALLED_SIGNATURE_FILE);
        match read_verdict(&staged.join(SIGNATURE_FILE), commit) {
            Some(signature) => write_json(&installed, &signature, 0o644),
            None => {
                let _ = std::fs::remove_file(&installed);
            }
        }
    }
}
