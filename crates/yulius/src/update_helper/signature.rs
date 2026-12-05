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

use super::{GIT_TIMEOUT, Helper, last_line, now_ms};
use crate::wiring::update_files::{read_bounded, write_atomic};
use yulius_contracts::update::HelperRequest;

/// Where fetched signature tags are kept in the checkout.
const SIGNATURE_REFS: &str = "refs/yulius-signature/";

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

impl Helper {
    /// Fetches every signature tag (`+refs/tags/yulius-signature/*`, pruned) in a fetch of its
    /// own: its failure is the verdict "unchecked", never a failed build.
    pub(super) fn fetch_signatures(&self, token: Option<&str>) -> Result<(), String> {
        let refspec = format!(
            "+refs/tags/{}*:{SIGNATURE_REFS}*",
            yulius_signing::TAG_PREFIX
        );
        let output = self.git(
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                "--prune",
                "origin",
                &refspec,
            ],
            token,
        )?;
        if output.status.success() {
            Ok(())
        } else {
            Err(last_line(&output.stderr))
        }
    }

    /// Checks the commit's signature, keeps the verdict, and refuses the build when the
    /// signature is required and not verified.
    pub(super) fn check_signature(
        &self,
        request: &HelperRequest,
        fetched: Result<(), String>,
    ) -> Result<(), String> {
        let commit = request.commit.as_str();
        let verdict = match fetched {
            Err(err) => yulius_signing::check::unchecked(format!(
                "The signatures could not be fetched: {err}."
            )),
            Ok(()) => {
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
                    GIT_TIMEOUT,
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

    /// Keeps the build's verdict beside the staged binary.
    pub(super) fn stage_signature(&self, commit: &str, staged: &Path) {
        let kept = staged.join(SIGNATURE_FILE);
        let _ = std::fs::remove_file(&kept);
        if let Some(signature) = read_verdict(&self.state(SIGNATURE_FILE), commit) {
            write_json(&kept, &signature, 0o600);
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
