//! `yulius-release-signature` end to end: a key pair whose private half is never printed, a
//! signed tag that verifies, and the exit codes CD's scripts rely on.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TOOL: &str = env!("CARGO_BIN_EXE_yulius-release-signature");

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

fn tool(args: &[&str], key: Option<&str>) -> Result<Output, Box<dyn std::error::Error>> {
    let mut command = Command::new(TOOL);
    command.args(args).env_remove("YULIUS_RELEASE_SIGNING_KEY");
    if let Some(key) = key {
        command.env("YULIUS_RELEASE_SIGNING_KEY", key);
    }
    Ok(command.output()?)
}

#[test]
fn keygen_sign_and_verify_through_the_tool() -> TestResult {
    let dir = tempfile::tempdir()?;
    let secret = dir.path().join("secret");
    let public = dir.path().join("key.pub");
    let made = tool(
        &[
            "keygen",
            "--secret-out",
            &secret.to_string_lossy(),
            "--public-out",
            &public.to_string_lossy(),
        ],
        None,
    )?;
    assert!(made.status.success(), "{made:?}");
    let id = String::from_utf8(made.stdout)?.trim().to_owned();
    assert_eq!(id.len(), 16, "only the id is printed: {id}");
    let line = std::fs::read_to_string(&secret)?;
    assert_eq!(
        std::fs::metadata(&secret)?.permissions().mode() & 0o777,
        0o600
    );
    assert!(!String::from_utf8_lossy(&made.stderr).contains(line.trim()));
    // keygen never overwrites.
    let again = tool(
        &[
            "keygen",
            "--secret-out",
            &secret.to_string_lossy(),
            "--public-out",
            &dir.path().join("x").to_string_lossy(),
        ],
        None,
    )?;
    assert_eq!(again.status.code(), Some(2));
    assert_eq!(std::fs::read_to_string(&secret)?, line);

    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo)?;
    git_in(&repo, &["init", "--quiet", "-b", "main"])?;
    std::fs::write(repo.join("file"), "content\n")?;
    git_in(&repo, &["add", "file"])?;
    git_in(&repo, &["commit", "--quiet", "-m", "one"])?;
    let head = git_in(&repo, &["rev-parse", "HEAD"])?;
    let repo_arg = repo.to_string_lossy().into_owned();

    let unsigned = tool(
        &[
            "verify",
            "--repo",
            &repo_arg,
            "--commit",
            &head,
            "--public-key",
            &public.to_string_lossy(),
        ],
        None,
    )?;
    assert_eq!(unsigned.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&unsigned.stdout).starts_with("unsigned: "),
        "{unsigned:?}"
    );

    let no_key = tool(&["sign", "--repo", &repo_arg, "--commit", &head], None)?;
    assert_eq!(no_key.status.code(), Some(2));
    let signed = tool(
        &["sign", "--repo", &repo_arg, "--commit", &head],
        Some(line.trim()),
    )?;
    assert!(signed.status.success(), "{signed:?}");
    let message = String::from_utf8(signed.stdout)?;
    assert!(
        message.starts_with("yulius-release-signature-v1\n"),
        "{message}"
    );
    assert!(
        !message.contains(line.trim())
            && !String::from_utf8_lossy(&signed.stderr).contains(line.trim())
    );
    // A test key is not pinned: the tool says so and signs anyway.
    assert!(String::from_utf8_lossy(&signed.stderr).contains("not pinned"));
    let file = dir.path().join("message");
    std::fs::write(&file, &message)?;
    git_in(
        &repo,
        &[
            "tag",
            "-a",
            "--cleanup=verbatim",
            "-F",
            &file.to_string_lossy(),
            &format!("yulius-signature/{head}"),
            &head,
        ],
    )?;
    let verified = tool(
        &[
            "verify",
            "--repo",
            &repo_arg,
            "--commit",
            &head,
            "--public-key",
            &public.to_string_lossy(),
        ],
        None,
    )?;
    assert!(verified.status.success(), "{verified:?}");
    assert!(String::from_utf8_lossy(&verified.stdout).starts_with("verified: "));
    // The pinned keys do not include the test key.
    let pinned = tool(&["verify", "--repo", &repo_arg, "--commit", &head], None)?;
    assert_eq!(pinned.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&pinned.stdout).starts_with("invalid: "),
        "{pinned:?}"
    );
    Ok(())
}
