//! The "release signature" line (SPEC-700 SIG-007, ADR-0488): the verdict the update helper
//! recorded when it built the release this binary is (`installed-signature.json` in its state
//! directory). `ok` when Ed25519 and ML-DSA-65 both verified, `warn` otherwise: an unsigned or
//! badly signed release is still installed while the switch is off, so this is never a failure.

use std::path::Path;

use yulius_contracts::update::{
    INSTALLED_SIGNATURE_FILE, MAX_STATUS_BYTES, ReleaseSignature, SignatureState,
};
use yulius_domain::update::short;

use super::{Check, Level, check};

const NAME: &str = "release signature";

/// What the helper left in its state directory.
#[derive(Debug)]
pub(super) enum Record {
    /// No update helper on this host (its state directory is missing): no line.
    NoHelper,
    /// The helper never recorded a verdict for an installed release.
    None,
    /// The file is there but cannot be read as a verdict.
    Unreadable(String),
    Found(ReleaseSignature),
}

pub(super) fn read(state_dir: &Path) -> Record {
    if !state_dir.is_dir() {
        return Record::NoHelper;
    }
    let path = state_dir.join(INSTALLED_SIGNATURE_FILE);
    match crate::wiring::update_files::read_bounded(&path, MAX_STATUS_BYTES) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Record::None,
        Err(err) => Record::Unreadable(err.to_string()),
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_or_else(|err| Record::Unreadable(err.to_string()), Record::Found),
    }
}

fn switch(required: bool) -> &'static str {
    if required {
        "The switch YULIUS_UPDATE_REQUIRE_SIGNATURE was on."
    } else {
        "Installed anyway: YULIUS_UPDATE_REQUIRE_SIGNATURE was off."
    }
}

/// The line for the release built from `running` (`None`: built outside Git).
pub(super) fn line(running: Option<&str>, record: Record) -> Option<Check> {
    let signature = match record {
        Record::NoHelper => return None,
        Record::None => {
            return Some(check(
                NAME,
                Level::Warn,
                "no verdict recorded: this release was not installed by the update helper of a \
                 release that checks signatures",
            ));
        }
        Record::Unreadable(err) => {
            return Some(check(
                NAME,
                Level::Warn,
                format!("cannot read {INSTALLED_SIGNATURE_FILE}: {err}"),
            ));
        }
        Record::Found(signature) => signature,
    };
    if running != Some(signature.commit.as_str()) {
        return Some(check(
            NAME,
            Level::Warn,
            format!(
                "the recorded verdict is of {}, not of this release ({}): installed another way",
                short(&signature.commit),
                running.map_or("unknown", short)
            ),
        ));
    }
    Some(match signature.state {
        SignatureState::Verified => check(
            NAME,
            Level::Ok,
            format!(
                "{} YULIUS_UPDATE_REQUIRE_SIGNATURE was {} at its build.",
                signature.reason,
                if signature.required { "on" } else { "off" }
            ),
        ),
        SignatureState::Unsigned | SignatureState::Invalid | SignatureState::Unchecked => check(
            NAME,
            Level::Warn,
            format!("{} {}", signature.reason, switch(signature.required)),
        ),
    })
}

/// The line for this binary and the helper's state directory.
pub(super) fn release_signature_check(state_dir: &Path) -> Option<Check> {
    line(crate::serve::build_commit().as_deref(), read(state_dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use yulius_contracts::update::SignatureHalf;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn found(commit: &str, state: SignatureState, reason: &str) -> Record {
        Record::Found(ReleaseSignature {
            id: "r-build".into(),
            commit: commit.into(),
            state,
            ed25519: SignatureHalf::Valid,
            ml_dsa_65: SignatureHalf::Missing,
            key: None,
            reason: reason.into(),
            required: false,
            checked_at: 1,
        })
    }

    fn level_and_detail(c: Option<Check>) -> (Level, String) {
        let Some(c) = c else {
            panic!("no line");
        };
        assert_eq!(c.name, NAME);
        (c.level, c.detail)
    }

    #[test]
    fn a_verified_release_is_ok() {
        let (level, detail) = level_and_detail(line(
            Some(A),
            found(
                A,
                SignatureState::Verified,
                "Signed with key k: both verify.",
            ),
        ));
        assert_eq!(level, Level::Ok);
        assert_eq!(
            detail,
            "Signed with key k: both verify. YULIUS_UPDATE_REQUIRE_SIGNATURE was off at its build."
        );
    }

    #[test]
    fn a_verified_release_built_with_the_switch_on_says_so() {
        let Record::Found(mut signature) = found(A, SignatureState::Verified, "Verified.") else {
            unreachable!()
        };
        signature.required = true;
        let (level, detail) = level_and_detail(line(Some(A), Record::Found(signature)));
        assert_eq!(level, Level::Ok);
        assert_eq!(
            detail,
            "Verified. YULIUS_UPDATE_REQUIRE_SIGNATURE was on at its build."
        );
    }

    #[test]
    fn anything_else_warns_and_never_fails() {
        for state in [
            SignatureState::Unsigned,
            SignatureState::Invalid,
            SignatureState::Unchecked,
        ] {
            let (level, detail) = level_and_detail(line(
                Some(A),
                found(
                    A,
                    state,
                    "Not hybrid-signed: the ML-DSA-65 half is missing.",
                ),
            ));
            assert_eq!(level, Level::Warn, "{state:?}");
            assert_eq!(
                detail,
                "Not hybrid-signed: the ML-DSA-65 half is missing. Installed anyway: \
                 YULIUS_UPDATE_REQUIRE_SIGNATURE was off."
            );
        }
    }

    #[test]
    fn the_line_says_when_the_switch_was_on() {
        let Record::Found(mut signature) = found(A, SignatureState::Unchecked, "Not fetched.")
        else {
            unreachable!()
        };
        signature.required = true;
        let (_, detail) = level_and_detail(line(Some(A), Record::Found(signature)));
        assert!(
            detail.ends_with("The switch YULIUS_UPDATE_REQUIRE_SIGNATURE was on."),
            "{detail}"
        );
    }

    #[test]
    fn a_verdict_of_another_release_is_not_this_one_s() {
        for running in [Some(B), None] {
            let (level, detail) = level_and_detail(line(
                running,
                found(A, SignatureState::Verified, "verified"),
            ));
            assert_eq!(level, Level::Warn);
            assert!(
                detail.starts_with("the recorded verdict is of aaaaaaa"),
                "{detail}"
            );
        }
    }

    #[test]
    fn no_helper_no_line_and_no_record_warns() {
        assert!(line(Some(A), Record::NoHelper).is_none());
        assert_eq!(level_and_detail(line(Some(A), Record::None)).0, Level::Warn);
        assert_eq!(
            level_and_detail(line(Some(A), Record::Unreadable("bad".into()))).0,
            Level::Warn
        );
    }

    #[test]
    fn the_record_is_read_from_the_state_directory() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        assert!(matches!(
            read(&dir.path().join("missing")),
            Record::NoHelper
        ));
        assert!(matches!(read(dir.path()), Record::None));
        let path = dir.path().join(INSTALLED_SIGNATURE_FILE);
        std::fs::write(&path, b"{")?;
        assert!(matches!(read(dir.path()), Record::Unreadable(_)));
        let Record::Found(signature) = found(A, SignatureState::Verified, "ok") else {
            unreachable!()
        };
        std::fs::write(&path, serde_json::to_vec(&signature)?)?;
        assert!(matches!(read(dir.path()), Record::Found(s) if s.commit == A));
        // Any error but "not found" is unreadable, never "no verdict".
        std::fs::remove_file(&path)?;
        std::fs::create_dir(&path)?;
        assert!(matches!(read(dir.path()), Record::Unreadable(_)));
        Ok(())
    }

    #[test]
    fn the_doctor_s_line_reads_the_helper_s_state_directory()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        assert!(release_signature_check(&dir.path().join("missing")).is_none());
        let (level, detail) = level_and_detail(release_signature_check(dir.path()));
        assert_eq!(level, Level::Warn);
        assert!(detail.starts_with("no verdict recorded"), "{detail}");
        Ok(())
    }
}
