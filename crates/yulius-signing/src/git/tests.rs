//! Reading releases from real Git repositories.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::*;
use crate::check::{Half, State};
use crate::digest::content_sha256;
use crate::keys::SigningKey;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const T: Duration = Duration::from_secs(60);

fn git_in(dir: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()?;
    if !output.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

struct Repo {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl Repo {
    /// `README.md`, an executable `bin/run`, a nested file and a submodule entry.
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().to_path_buf();
        git_in(&path, &["init", "--quiet", "-b", "main"])?;
        std::fs::write(path.join("README.md"), "hello\n")?;
        std::fs::create_dir_all(path.join("bin"))?;
        std::fs::write(path.join("bin/run"), "#!/bin/sh\n")?;
        std::fs::set_permissions(path.join("bin/run"), std::fs::Permissions::from_mode(0o755))?;
        std::fs::create_dir_all(path.join("a/b"))?;
        std::fs::write(path.join("a/b/c.txt"), vec![0u8, 1, 2, 255])?;
        git_in(&path, &["add", "-A"])?;
        git_in(
            &path,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{},vendor/lib", "e".repeat(40)),
            ],
        )?;
        git_in(&path, &["commit", "--quiet", "-m", "first"])?;
        Ok(Self { _dir: dir, path })
    }

    fn make(&self) -> impl Fn() -> Command + '_ {
        move || {
            let mut c = Command::new("git");
            c.arg("-C")
                .arg(&self.path)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1");
            c
        }
    }

    fn head(&self) -> Result<String, Box<dyn std::error::Error>> {
        git_in(&self.path, &["rev-parse", "HEAD"])
    }

    fn commit_file(&self, name: &str, content: &str) -> Result<String, Box<dyn std::error::Error>> {
        std::fs::write(self.path.join(name), content)?;
        git_in(&self.path, &["add", name])?;
        git_in(&self.path, &["commit", "--quiet", "-m", name])?;
        self.head()
    }

    /// Tags `commit` as `yulius-signature/<commit>` with `message`, as CD does.
    fn tag(&self, commit: &str, message: &str) -> Result<String, Box<dyn std::error::Error>> {
        let file = self.path.join(".git/sig-message");
        std::fs::write(&file, message)?;
        let name = crate::tag_name(commit);
        git_in(
            &self.path,
            &[
                "tag",
                "--force",
                "--annotate",
                "--cleanup=verbatim",
                "--file",
                &file.to_string_lossy(),
                &name,
                commit,
            ],
        )?;
        Ok(format!("refs/tags/{name}"))
    }
}

#[test]
fn the_content_digest_is_the_definition_over_the_tree() -> TestResult {
    let repo = Repo::new()?;
    let head = repo.head()?;
    let mut expected = crate::digest::ContentDigest::new();
    // `git ls-tree -r` order: by path bytes.
    for (mode, kind, path, hash) in [
        ("100644", "blob", "README.md", content_sha256(b"hello\n")),
        (
            "100644",
            "blob",
            "a/b/c.txt",
            content_sha256(&[0, 1, 2, 255]),
        ),
        ("100755", "blob", "bin/run", content_sha256(b"#!/bin/sh\n")),
        (
            "160000",
            "commit",
            "vendor/lib",
            content_sha256("e".repeat(40).as_bytes()),
        ),
    ] {
        expected.add(mode.as_bytes(), kind.as_bytes(), path.as_bytes(), &hash);
    }
    assert_eq!(content_digest(&repo.make(), &head, T)?, expected.finish());
    assert_eq!(
        tree_of(&repo.make(), &head, T)?,
        git_in(&repo.path, &["rev-parse", "HEAD^{tree}"])?
    );
    Ok(())
}

#[test]
fn a_changed_byte_or_mode_changes_the_digest() -> TestResult {
    let repo = Repo::new()?;
    let first = content_digest(&repo.make(), &repo.head()?, T)?;
    let edited = repo.commit_file("README.md", "hellO\n")?;
    let second = content_digest(&repo.make(), &edited, T)?;
    assert_ne!(first, second);
    std::fs::set_permissions(
        repo.path.join("README.md"),
        std::fs::Permissions::from_mode(0o755),
    )?;
    git_in(&repo.path, &["add", "README.md"])?;
    git_in(&repo.path, &["commit", "--quiet", "-m", "mode"])?;
    assert_ne!(content_digest(&repo.make(), &repo.head()?, T)?, second);
    Ok(())
}

#[test]
fn an_unknown_commit_is_an_error() -> TestResult {
    let repo = Repo::new()?;
    assert!(content_digest(&repo.make(), &"0".repeat(40), T).is_err());
    assert!(tree_of(&repo.make(), &"0".repeat(40), T).is_err());
    assert!(content_digest(&repo.make(), "HEAD", T).is_err());
    Ok(())
}

#[test]
fn a_signed_and_tagged_commit_verifies() -> TestResult {
    let repo = Repo::new()?;
    let head = repo.head()?;
    let (key, _) = SigningKey::generate()?;
    let release = sign_release(&repo.make(), &head, &key, T)?;
    let refname = repo.tag(&head, &release.to_message())?;
    let trusted = [key.public().clone()];
    let v = check_release(&repo.make(), &head, &refname, &trusted, T);
    assert_eq!(v.state, State::Verified, "{}", v.reason);
    // A later commit is not covered by it.
    let next = repo.commit_file("NEW", "x")?;
    let v = check_release(&repo.make(), &next, &refname, &trusted, T);
    assert_eq!(v.state, State::Invalid, "{}", v.reason);
    Ok(())
}

#[test]
fn a_signature_of_the_tree_s_old_content_is_invalid() -> TestResult {
    // The manifest of the parent, tagged onto the child: another commit, tree and content.
    let repo = Repo::new()?;
    let parent = repo.head()?;
    let (key, _) = SigningKey::generate()?;
    let old = sign_release(&repo.make(), &parent, &key, T)?;
    let child = repo.commit_file("README.md", "changed\n")?;
    let mut moved = old.clone();
    moved.manifest.commit = child.clone();
    moved.manifest.tree = tree_of(&repo.make(), &child, T)?;
    let sig = key.sign(&moved.manifest.signed_bytes())?;
    let relabelled = crate::manifest::SignedRelease::new(moved.manifest.clone(), sig);
    // Signed by the key, but the content digest is the parent's.
    let refname = repo.tag(&child, &relabelled.to_message())?;
    let v = check_release(&repo.make(), &child, &refname, &[key.public().clone()], T);
    assert_eq!(v.state, State::Invalid);
    assert!(v.reason.contains("content differs"), "{}", v.reason);
    Ok(())
}

#[test]
fn missing_lightweight_and_foreign_tags_are_told_apart() -> TestResult {
    let repo = Repo::new()?;
    let first = repo.head()?;
    let second = repo.commit_file("NEW", "x")?;
    let (key, _) = SigningKey::generate()?;
    let trusted = [key.public().clone()];
    let refname = format!("refs/tags/{}", crate::tag_name(&second));
    assert_eq!(
        signature_tag(&repo.make(), &refname, &second, T)?,
        TagRead::Missing
    );
    let v = check_release(&repo.make(), &second, &refname, &trusted, T);
    assert_eq!((v.state, v.ml_dsa_65), (State::Unsigned, Half::Missing));
    git_in(&repo.path, &["tag", &crate::tag_name(&second), &second])?;
    assert!(matches!(
        signature_tag(&repo.make(), &refname, &second, T)?,
        TagRead::Malformed(_)
    ));
    assert_eq!(
        check_release(&repo.make(), &second, &refname, &trusted, T).state,
        State::Invalid
    );
    // An annotated tag of the first commit under the second's name.
    let signed_first = sign_release(&repo.make(), &first, &key, T)?;
    let file = repo.path.join(".git/m");
    std::fs::write(&file, signed_first.to_message())?;
    git_in(
        &repo.path,
        &[
            "tag",
            "-f",
            "-a",
            "--cleanup=verbatim",
            "-F",
            &file.to_string_lossy(),
            &crate::tag_name(&second),
            &first,
        ],
    )?;
    assert!(matches!(
        signature_tag(&repo.make(), &refname, &second, T)?,
        TagRead::Malformed(_)
    ));
    Ok(())
}

/// Review round 1 of SPEC-700: a ref name is never read as one of Git's options.
#[test]
fn a_ref_name_must_be_a_full_ref() -> TestResult {
    let repo = Repo::new()?;
    let head = repo.head()?;
    for bad in ["--all", "-q", "HEAD", "yulius-signature/x"] {
        assert!(signature_tag(&repo.make(), bad, &head, T).is_err(), "{bad}");
    }
    Ok(())
}

/// Review round 1 of SPEC-700: only the tag's own header (its first two lines) names its object;
/// a later `object` line written into a hand-made tag object does not.
#[test]
fn a_later_object_line_does_not_name_the_tag_s_object() -> TestResult {
    let repo = Repo::new()?;
    let first = repo.head()?;
    let second = repo.commit_file("NEW", "x")?;
    let raw = format!(
        "object {first}\ntype commit\ntag {}\ntagger t <t@example.com> 1 +0000\nobject {second}\ntype commit\n\nmessage\n",
        crate::tag_name(&second)
    );
    let file = repo.path.join(".git/raw-tag");
    std::fs::write(&file, raw)?;
    let id = git_in(
        &repo.path,
        &[
            "hash-object",
            "-t",
            "tag",
            "-w",
            "--literally",
            &file.to_string_lossy(),
        ],
    )?;
    let refname = format!("refs/tags/{}", crate::tag_name(&second));
    git_in(&repo.path, &["update-ref", &refname, &id])?;
    assert!(matches!(
        signature_tag(&repo.make(), &refname, &second, T)?,
        TagRead::Malformed(_)
    ));
    Ok(())
}

#[test]
fn a_tag_without_the_ml_dsa_half_is_unsigned_and_a_forged_one_invalid() -> TestResult {
    let repo = Repo::new()?;
    let head = repo.head()?;
    let (key, _) = SigningKey::generate()?;
    let trusted = [key.public().clone()];
    let release = sign_release(&repo.make(), &head, &key, T)?;
    let classical = crate::manifest::SignedRelease {
        ml_dsa_65: None,
        ..release.clone()
    };
    let refname = repo.tag(&head, &classical.to_message())?;
    let v = check_release(&repo.make(), &head, &refname, &trusted, T);
    assert_eq!(
        (v.state, v.ed25519, v.ml_dsa_65),
        (State::Unsigned, Half::Valid, Half::Missing)
    );
    let mut forged = release;
    if let Some(sig) = forged.ml_dsa_65.as_mut() {
        sig[3000] ^= 0x01;
    }
    let refname = repo.tag(&head, &forged.to_message())?;
    let v = check_release(&repo.make(), &head, &refname, &trusted, T);
    assert_eq!(
        (v.state, v.ed25519, v.ml_dsa_65),
        (State::Invalid, Half::Valid, Half::Invalid)
    );
    Ok(())
}

#[test]
fn a_git_that_cannot_run_leaves_the_release_unchecked() {
    let make = || Command::new("/nonexistent/git");
    let v = check_release(&make, &"a".repeat(40), "refs/tags/x", &[], T);
    assert_eq!(v.state, State::Unchecked);
}

#[test]
fn output_past_the_limit_is_refused_and_at_it_kept() -> TestResult {
    let sh = |n: usize| {
        let mut c = Command::new("sh");
        c.args(["-c", &format!("head -c {n} /dev/zero")])
            .stdout(std::process::Stdio::piped());
        c
    };
    let (code, out) = run(sh(100), 100, T)?;
    assert_eq!((code, out.len()), (Some(0), 100));
    assert!(run(sh(101), 100, T).is_err());
    Ok(())
}

#[test]
fn a_command_past_its_deadline_is_killed() {
    let mut c = Command::new("sh");
    c.args(["-c", "sleep 30"])
        .stdout(std::process::Stdio::piped());
    let started = std::time::Instant::now();
    let ended = run(c, 100, Duration::from_millis(300));
    assert!(ended.is_err());
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn listing_entries_are_read_strictly() {
    let oid = "a".repeat(40);
    let good = format!("100644 blob {oid}\tpath");
    let entry = parse_entry(good.as_bytes());
    assert_eq!(
        entry.map(|e| (e.mode, e.kind, e.path)),
        Some((b"100644".as_slice(), b"blob".as_slice(), b"path".as_slice()))
    );
    for bad in [
        format!("100644 blob {oid}\t"),
        format!("100644 blob {}\tpath", "a".repeat(39)),
        format!("100644 blob {oid} extra\tpath"),
        format!("100644 blob {oid} path"),
        format!("100644 {oid}\tpath"),
    ] {
        assert!(parse_entry(bad.as_bytes()).is_none(), "{bad}");
    }
}

#[test]
fn cat_file_output_must_answer_each_object_in_order() {
    let a = "a".repeat(40).into_bytes();
    let b = "b".repeat(40).into_bytes();
    let answer = |oid: &[u8], kind: &str, body: &[u8]| {
        let mut out = oid.to_vec();
        out.extend(format!(" {kind} {}\n", body.len()).bytes());
        out.extend(body);
        out.push(b'\n');
        out
    };
    let both = [answer(&a, "blob", b"x"), answer(&b, "blob", b"yz")].concat();
    let hashes = read_batch(both.as_slice(), &[a.clone(), b.clone()]);
    assert_eq!(
        hashes,
        Ok(vec![content_sha256(b"x"), content_sha256(b"yz")])
    );
    for (bad, why) in [
        (
            [answer(&b, "blob", b"x"), answer(&a, "blob", b"yz")].concat(),
            "order",
        ),
        (
            [answer(&a, "tree", b"x"), answer(&b, "blob", b"yz")].concat(),
            "type",
        ),
        (answer(&a, "blob", b"x"), "ends early"),
        (
            [answer(&a, "blob", b"x")[..44].to_vec()].concat(),
            "short body",
        ),
        ([b"x\n".to_vec()].concat(), "garbage"),
    ] {
        assert!(
            read_batch(bad.as_slice(), &[a.clone(), b.clone()]).is_err(),
            "{why}"
        );
    }
    let mut no_newline = answer(&a, "blob", b"x");
    if let Some(last) = no_newline.last_mut() {
        *last = b'!';
    }
    assert!(read_batch(no_newline.as_slice(), std::slice::from_ref(&a)).is_err());
}

/// An origin with a signed commit, and an empty checkout that fetches from it.
fn origin_and_checkout() -> Result<(Repo, Repo, String, String), Box<dyn std::error::Error>> {
    let origin = Repo::new()?;
    let commit = origin.head()?;
    let (key, _) = SigningKey::generate()?;
    let release = sign_release(&origin.make(), &commit, &key, T)?;
    let refname = origin.tag(&commit, &release.to_message())?;
    let tag = git_in(&origin.path, &["rev-parse", &refname])?;
    let checkout = Repo::new()?;
    Ok((origin, checkout, commit, tag))
}

/// Review round 2 of SPEC-700: the listing names the tag object; other refs whose names end the
/// same way are ignored.
#[test]
fn the_remote_s_listing_names_the_commit_s_tag_exactly() -> TestResult {
    let (origin, checkout, commit, tag) = origin_and_checkout()?;
    let remote = origin.path.to_string_lossy().into_owned();
    git_in(
        &origin.path,
        &[
            "branch",
            &format!("x/refs/tags/{}", crate::tag_name(&commit)),
            &commit,
        ],
    )?;
    assert_eq!(
        remote_tag(&checkout.make(), &remote, &commit, T)?,
        RemoteTag::Tag(tag.clone())
    );
    // Another commit has no tag.
    let other = origin.commit_file("OTHER", "y")?;
    assert_eq!(
        remote_tag(&checkout.make(), &remote, &other, T)?,
        RemoteTag::Absent
    );
    // A lightweight tag, and a tag of another commit, are named, not fetched.
    git_in(&origin.path, &["tag", &crate::tag_name(&other), &other])?;
    assert!(matches!(
        remote_tag(&checkout.make(), &remote, &other, T)?,
        RemoteTag::NotOfCommit(why) if why.contains("not an annotated tag")
    ));
    git_in(
        &origin.path,
        &[
            "update-ref",
            &format!("refs/tags/{}", crate::tag_name(&other)),
            &tag,
        ],
    )?;
    assert!(matches!(
        remote_tag(&checkout.make(), &remote, &other, T)?,
        RemoteTag::NotOfCommit(why) if why.contains("another object")
    ));
    Ok(())
}

/// A stand-in for `git` that prints `script`'s output whatever it is asked.
fn printing(script: &str) -> impl Fn() -> Command + '_ {
    move || {
        let mut c = Command::new("sh");
        c.args(["-c", script, "sh"]);
        c
    }
}

#[test]
fn the_listing_is_read_as_bytes_bounded_and_failures_are_errors() -> TestResult {
    let commit = "c".repeat(40);
    let tag = "a".repeat(40);
    let name = format!("refs/tags/{}", crate::tag_name(&commit));
    // Another ref's non-UTF-8 name does not hide the tag.
    let script = format!(
        "printf '%s\\tx/\\377/{name}\\n%s\\t{name}\\n%s\\t{name}^{{}}\\n' {tag} {tag} {commit}"
    );
    assert_eq!(
        remote_tag(&printing(&script), "origin", &commit, T)?,
        RemoteTag::Tag(tag.clone())
    );
    // A listing past its bound is an error, not "no tag".
    let flood = format!("yes '{tag}\tx/{name}' | head -c 200000");
    assert!(remote_tag(&printing(&flood), "origin", &commit, T).is_err());
    // A malformed id is an error.
    let bad = format!("printf 'zz\\t{name}\\n'");
    assert!(remote_tag(&printing(&bad), "origin", &commit, T).is_err());
    // A failed listing says git's last words, without control characters.
    let failed = "printf 'fatal: \\033[31munable to access\\342\\200\\256x\\n' >&2; exit 128";
    let err = remote_tag(&printing(failed), "origin", &commit, T)
        .err()
        .ok_or("no error")?;
    assert!(err.contains("unable to access"), "{err}");
    assert!(
        !err.chars().any(|c| c.is_control() || c == '\u{202e}'),
        "{err:?}"
    );
    Ok(())
}

#[test]
fn the_tag_object_is_fetched_by_its_id_into_one_ref() -> TestResult {
    let (origin, checkout, commit, tag) = origin_and_checkout()?;
    let remote = origin.path.to_string_lossy().into_owned();
    let local = format!("refs/yulius-signature/{commit}");
    fetch_object(&checkout.make(), &remote, &tag, &local, T)?;
    assert_eq!(git_in(&checkout.path, &["rev-parse", &local])?, tag);
    delete_ref(&checkout.make(), &local, T)?;
    assert!(
        git_in(
            &checkout.path,
            &["rev-parse", "--verify", "--quiet", &local]
        )
        .is_err()
    );
    // Neither an option nor a name is taken as the object or the ref.
    assert!(fetch_object(&checkout.make(), &remote, "--all", &local, T).is_err());
    assert!(fetch_object(&checkout.make(), &remote, &tag, "--all", T).is_err());
    assert!(delete_ref(&checkout.make(), "HEAD", T).is_err());
    Ok(())
}
