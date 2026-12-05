"""Tests of production CD's release signature, scripts/cd/release_signature.sh (SPEC-700, ADR-0488).

Signing is best effort: whatever stops it ends in a warning that the release is unsigned, and the
run still passes. The script runs unchanged against a fake GitHub: `ssh` is a stub that checks the options the script
must pass (GitHub's pinned host keys, batch mode, strict checking) and that the deploy key is held
by the agent the script started, then runs git's command locally in a directory that holds
`Quartio-Studio/yulius.git`. The signer is a fake with the real tool's command line, placed in the
CD cache where the script keeps the one it builds (or, for the build test, made by a fake `docker`).
Set YULIUS_RELEASE_SIGNATURE_BIN to a built `yulius-release-signature` to run the same tests with
the real tool (verify then trusts the test key with `--public-key`).
"""

from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
import textwrap
import tomllib
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CD = REPO / "scripts" / "cd"
SCRIPT = CD / "release_signature.sh"
KNOWN_HOSTS = CD / "github_known_hosts"
REMOTE_PATH = "Quartio-Studio/yulius.git"
# GitHub's published SSH host key fingerprints (docs.github.com, "GitHub's SSH key fingerprints").
GITHUB_FINGERPRINTS = {
    "ED25519": "SHA256:+DiY3wvvV6TuJJhbpZisF/zLDA0zPMSvHdkr4UvCOqU",
    "ECDSA": "SHA256:p2QAMXNIC1TJYWeIOttrVc98/R1BUFWu3/LiyKgUfQM",
    "RSA": "SHA256:uNiVztksCsDhcc0u9e8BujQXVUpKZIDTMczCvj3tD2s",
}
REAL_TOOL = os.environ.get("YULIUS_RELEASE_SIGNATURE_BIN", "")
GIT_ENV = {
    "GIT_CONFIG_GLOBAL": "/dev/null",
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_AUTHOR_NAME": "t",
    "GIT_AUTHOR_EMAIL": "t@example.com",
    "GIT_COMMITTER_NAME": "t",
    "GIT_COMMITTER_EMAIL": "t@example.com",
}

FAKE_TOOL = r'''#!/usr/bin/env python3
"""A fake yulius-release-signature: sign prints a message bound to the commit and a digest of
RELEASE_SIGNING_KEY; verify accepts only a tag of the commit whose message names TRUSTED."""
import hashlib, os, subprocess, sys
TRUSTED = "@TRUSTED@"
LOG = "@LOG@"
if sys.argv[1:] == ["--help"]:
    print("usage: yulius-release-signature keygen|sign|verify"); sys.exit(0)
cmd, args = sys.argv[1], dict(zip(sys.argv[2::2], sys.argv[3::2]))
repo, commit = args["--repo"], args["--commit"]
ref = args.get("--ref", f"refs/tags/yulius-signature/{commit}")
with open(LOG, "a") as f:
    f.write(f"{cmd} {commit} {ref}\n")
def git(*a):
    return subprocess.run(["git", "-C", repo, *a], capture_output=True, text=True)
if git("cat-file", "-e", f"{commit}^{{tree}}").returncode:
    print("error: the commit is not in the repository", file=sys.stderr); sys.exit(2)
if cmd == "sign":
    key = os.environ.get("RELEASE_SIGNING_KEY", "")
    if not key:
        print("error: RELEASE_SIGNING_KEY is not set", file=sys.stderr); sys.exit(2)
    print(f"fake-signature-v1\ncommit {commit}\nkey {hashlib.sha256(key.encode()).hexdigest()[:16]}")
    sys.exit(0)
tag = git("cat-file", "tag", ref)
if tag.returncode:
    print("unsigned: no signature tag"); sys.exit(1)
head, _, message = tag.stdout.partition("\n\n")
if f"object {commit}" not in head.splitlines():
    print("invalid: the tag is of another object"); sys.exit(1)
if message != f"fake-signature-v1\ncommit {commit}\nkey {TRUSTED}\n":
    print("invalid: the signature does not verify"); sys.exit(1)
print("verified"); sys.exit(0)
'''

# Runs the real tool; verify trusts the test key besides the pinned ones' replacement.
REAL_WRAPPER = """#!/bin/sh
echo "$1 $5" >> "@LOG@"
case "$1" in
  verify) exec "@TOOL@" "$@" --public-key "@PUBLIC@" ;;
  *) exec "@TOOL@" "$@" ;;
esac
"""

FAKE_SSH = """#!/bin/sh
# ssh as git runs it for GitHub; kex_list's own questions go to the real ssh.
case " $* " in *" -Q "* | *" -G "*) exec "@REAL_SSH@" "$@" ;; esac
printf '%s\\n' "$*" >> "@LOG@"
for want in "BatchMode=yes" "StrictHostKeyChecking=yes" "UserKnownHostsFile=@KNOWN@" \\
  "GlobalKnownHostsFile=/dev/null"; do
  case " $* " in *" $want "*) ;; *) echo "fake ssh: missing -o $want" >&2; exit 255 ;; esac
done
case " $* " in *" git@github.com "*) ;; *) echo "fake ssh: not git@github.com" >&2; exit 255 ;; esac
ssh-add -l 2>/dev/null | grep -qF "@FINGERPRINT@" || { echo "fake ssh: deploy key not in the agent" >&2; exit 255; }
for last; do :; done
cd "@GITHUB@" && exec sh -c "$last"
"""

FAKE_DOCKER = """#!/bin/sh
printf '%s\\n' "$*" >> "@LOG@"
dest=""
for a; do case "$a" in type=local,dest=*) dest="${a#type=local,dest=}" ;; esac; done
[ -n "$dest" ] || exit 1
mkdir -p "$dest" && cp "@TOOL@" "$dest/yulius-release-signature"
"""


def write_exe(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(0o755)


def run(cmd, cwd=None, env=None, check=True) -> subprocess.CompletedProcess:
    p = subprocess.run(
        [str(c) for c in cmd], cwd=cwd, env=env, capture_output=True, text=True, timeout=120
    )
    if check and p.returncode:
        raise AssertionError(f"{cmd} failed ({p.returncode}): {p.stdout}{p.stderr}")
    return p


class Files(unittest.TestCase):
    def test_github_host_keys_are_pinned(self) -> None:
        out = run(["ssh-keygen", "-l", "-f", KNOWN_HOSTS]).stdout
        seen = {line.split()[-1].strip("()"): line.split()[1] for line in out.splitlines()}
        self.assertEqual(seen, GITHUB_FINGERPRINTS)
        for line in KNOWN_HOSTS.read_text().splitlines():
            self.assertTrue(line.startswith("github.com "), line)

    def test_production_table_signs_with_its_own_secrets(self) -> None:
        config = tomllib.loads((REPO / "yulius.toml").read_text())["cd"]["prod"]
        self.assertTrue(config["promote"])
        for step in ("deploy", "verify", "rollback"):
            self.assertEqual(config[step], f"scripts/cd/release_signature.sh {'sign' if step == 'deploy' else step}")
        # A named secret that is not allowed would refuse the whole deploy before it promotes:
        # production names none until a CD table can name a secret it does without.
        self.assertNotIn("secrets", config)
        self.assertTrue(config["migrations"].strip())

    def test_the_release_build_defaults_to_the_server(self) -> None:
        text = (REPO / "deploy" / "build" / "Dockerfile").read_text()
        self.assertIn("ARG YULIUS_PACKAGE=yulius\n", text)
        self.assertIn("ARG YULIUS_BIN=yulius\n", text)

    def test_the_script_parses(self) -> None:
        run(["sh", "-n", SCRIPT])


class ReleaseSignature(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="relsig-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        t = self.tmp
        self.bin, self.github, self.cache = t / "bin", t / "github", t / "cache"
        self.ssh_log, self.tool_log, self.docker_log = t / "ssh.log", t / "tool.log", t / "docker.log"
        self.env = dict(os.environ, **GIT_ENV)
        for name in ("SSH_AUTH_SOCK", "SSH_AGENT_PID", "YULIUS_CD_ROLLBACK", "YULIUS_CD_RELEASE_SHA"):
            self.env.pop(name, None)

        # The deploy key and its fingerprint as the agent lists it.
        run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "deploy", "-f", t / "deploy"])
        self.deploy_key = (t / "deploy").read_text()
        fp = run(["ssh-keygen", "-l", "-f", t / "deploy.pub"]).stdout.split()[1]
        self.signing_key = "test-signing-key-" + "5" * 40
        self.wrong_key = "another-signing-key-" + "6" * 40

        write_exe(
            self.bin / "ssh",
            FAKE_SSH.replace("@REAL_SSH@", shutil.which("ssh") or "/usr/bin/ssh")
            .replace("@LOG@", str(self.ssh_log))
            .replace("@KNOWN@", str(KNOWN_HOSTS))
            .replace("@FINGERPRINT@", fp)
            .replace("@GITHUB@", str(self.github)),
        )
        self.env["PATH"] = f"{self.bin}:{self.env['PATH']}"

        # GitHub: main C1 -> C2 (C2 the promoted head).
        work = t / "work"
        run(["git", "init", "-q", "-b", "main", work], env=self.env)
        (work / "a").write_text("one\n")
        run(["git", "add", "a"], cwd=work, env=self.env)
        run(["git", "commit", "-q", "-m", "one"], cwd=work, env=self.env)
        self.c1 = run(["git", "rev-parse", "HEAD"], cwd=work, env=self.env).stdout.strip()
        (work / "a").write_text("two\n")
        run(["git", "commit", "-q", "-am", "two"], cwd=work, env=self.env)
        self.c2 = run(["git", "rev-parse", "HEAD"], cwd=work, env=self.env).stdout.strip()
        self.work = work
        self.remote = self.github / REMOTE_PATH
        run(["git", "init", "-q", "--bare", self.remote], env=self.env)
        run(["git", "-C", self.remote, "config", "uploadpack.allowAnySHA1InWant", "true"], env=self.env)
        run(["git", "push", "-q", self.remote, "main"], cwd=work, env=self.env)

        self.tool = self.make_tool(t / "tool")

    def make_tool(self, path: Path) -> Path:
        if REAL_TOOL:
            keys = self.tmp / "keys"
            keys.mkdir(exist_ok=True)
            run([REAL_TOOL, "keygen", "--secret-out", keys / "secret", "--public-out", keys / "public"])
            run([REAL_TOOL, "keygen", "--secret-out", keys / "wrong", "--public-out", keys / "wrong.pub"])
            self.signing_key = (keys / "secret").read_text().strip()
            self.wrong_key = (keys / "wrong").read_text().strip()
            text = (
                REAL_WRAPPER.replace("@TOOL@", REAL_TOOL)
                .replace("@PUBLIC@", str(keys / "public"))
                .replace("@LOG@", str(self.tool_log))
            )
        else:
            import hashlib

            trusted = hashlib.sha256(self.signing_key.encode()).hexdigest()[:16]
            text = FAKE_TOOL.replace("@TRUSTED@", trusted).replace("@LOG@", str(self.tool_log))
        write_exe(path, text)
        return path

    def cache_tool(self, scripts_commit: str) -> None:
        dest = self.cache / "signer" / scripts_commit / "yulius-release-signature"
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(self.tool, dest)

    def script(self, action: str, sha: str | None = None, **extra: str) -> subprocess.CompletedProcess:
        sha = sha or self.c2
        env = dict(
            self.env,
            YULIUS_CD="1",
            YULIUS_CD_STAGE="prod",
            YULIUS_CD_SHA=sha,
            YULIUS_CD_CACHE=str(self.cache),
            RELEASE_SIGNING_KEY=self.signing_key,
            RELEASE_TAG_DEPLOY_KEY=self.deploy_key,
        )
        for key, value in extra.items():
            if value is None:
                env.pop(key, None)
            else:
                env[key] = value
        p = run(["sh", SCRIPT, action], env=env, check=False)
        for secret in (self.signing_key, self.wrong_key, *self.deploy_key.strip().splitlines()[1:-1]):
            self.assertNotIn(secret, p.stdout + p.stderr, "a secret was printed")
        return p

    def assert_unsigned(self, p: subprocess.CompletedProcess, *why: str) -> None:
        """The run went on (exit 0) with the warning, and the reasons."""
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("WARNING: release", p.stderr)
        self.assertIn("is unsigned", p.stderr)
        for text in why:
            self.assertIn(text, p.stderr)
        self.assertNotIn("signed:", p.stdout)
        self.assertNotIn("verified:", p.stdout)

    def remote_tag(self, commit: str) -> str | None:
        out = run(
            ["git", "-C", self.remote, "for-each-ref", "--format=%(objectname) %(objecttype) %(*objectname)",
             f"refs/tags/yulius-signature/{commit}"],
            env=self.env,
        ).stdout.strip()
        return out or None

    def verifies(self, commit: str) -> bool:
        clone = self.tmp / f"check-{commit[:7]}"
        if not clone.exists():
            run(["git", "clone", "-q", "--bare", self.remote, clone], env=self.env)
        run(["git", "-C", clone, "fetch", "-q", "--force", "origin", "+refs/tags/*:refs/tags/*"], env=self.env)
        return run([self.tool, "verify", "--repo", clone, "--commit", commit], check=False).returncode == 0

    def push_tag(self, target: str, message: str | None = None) -> None:
        """Puts a tag yulius-signature/<C2> of `target` on GitHub: annotated with `message`, else
        lightweight."""
        name = f"yulius-signature/{self.c2}"
        annotate = ["-a", "-m", message] if message else []
        run(["git", "tag", "-f", *annotate, name, target], cwd=self.work, env=self.env)
        run(["git", "push", "-q", "--force", self.remote, f"refs/tags/{name}"], cwd=self.work, env=self.env)

    # --- sign ---

    def test_sign_pushes_a_tag_that_verifies(self) -> None:
        self.cache_tool(self.c2)
        p = self.script("sign")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        tag = self.remote_tag(self.c2)
        self.assertIsNotNone(tag)
        _, kind, peeled = tag.split()
        self.assertEqual((kind, peeled), ("tag", self.c2))
        self.assertTrue(self.verifies(self.c2))
        self.assertIn("signed", p.stdout)
        # Every connection went to GitHub through the pinned keys.
        self.assertTrue(self.ssh_log.read_text().strip())
        # Only the promoted commit's tag: no other ref changed.
        refs = run(["git", "-C", self.remote, "for-each-ref", "--format=%(refname)"], env=self.env).stdout.split()
        self.assertEqual(sorted(refs), sorted(["refs/heads/main", f"refs/tags/yulius-signature/{self.c2}"]))

    def test_a_second_run_keeps_the_valid_tag(self) -> None:
        self.cache_tool(self.c2)
        self.assertEqual(self.script("sign").returncode, 0)
        first = self.remote_tag(self.c2)
        p = self.script("sign", RELEASE_SIGNING_KEY=self.wrong_key)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("already signed", p.stdout)
        self.assertEqual(self.remote_tag(self.c2), first)

    def test_an_invalid_tag_is_replaced(self) -> None:
        self.cache_tool(self.c2)
        self.push_tag(self.c2, "not a signature")
        p = self.script("sign")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("replac", p.stdout)
        self.assertTrue(self.verifies(self.c2))

    def test_a_lightweight_tag_or_a_tag_of_another_commit_is_replaced(self) -> None:
        self.cache_tool(self.c2)
        for target, message in ((self.c1, "elsewhere"), (self.c2, None)):
            with self.subTest(target=target, message=message):
                self.push_tag(target, message)
                p = self.script("sign")
                self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
                _, kind, peeled = self.remote_tag(self.c2).split()
                self.assertEqual((kind, peeled), ("tag", self.c2))
                self.assertTrue(self.verifies(self.c2))

    def test_a_key_the_release_does_not_trust_pushes_nothing(self) -> None:
        self.cache_tool(self.c2)
        p = self.script("sign", RELEASE_SIGNING_KEY=self.wrong_key)
        self.assert_unsigned(p, "does not verify", "nothing was pushed")
        self.assertIsNone(self.remote_tag(self.c2))

    def test_without_the_secrets_the_deploy_goes_on_unsigned(self) -> None:
        self.cache_tool(self.c2)
        for action in ("sign", "rollback", "verify"):
            with self.subTest(action=action):
                p = self.script(action, RELEASE_SIGNING_KEY="", RELEASE_TAG_DEPLOY_KEY=None,
                                YULIUS_CD_RELEASE_SHA=self.c1)
                self.assert_unsigned(p, "RELEASE_TAG_DEPLOY_KEY")
                if action != "verify":
                    self.assertIn("RELEASE_SIGNING_KEY", p.stderr)
        self.assertIsNone(self.remote_tag(self.c2))
        self.assertFalse(self.ssh_log.exists(), "nothing connects without the keys")

    def test_a_failing_signer_leaves_the_release_unsigned(self) -> None:
        write_exe(
            self.cache / "signer" / self.c2 / "yulius-release-signature",
            "#!/bin/sh\ncase \"$1\" in verify) echo unsigned; exit 1 ;; esac\necho 'error: signer broke' >&2\nexit 2\n",
        )
        p = self.script("sign")
        self.assert_unsigned(p, "signer broke", "did not sign")
        self.assertIsNone(self.remote_tag(self.c2))

    def test_a_refused_push_leaves_the_release_unsigned(self) -> None:
        self.cache_tool(self.c2)
        write_exe(self.remote / "hooks" / "pre-receive", "#!/bin/sh\necho 'protected tag' >&2\nexit 1\n")
        p = self.script("sign")
        self.assert_unsigned(p, "cannot push")
        self.assertIsNone(self.remote_tag(self.c2))

    def test_a_signer_that_does_not_build_leaves_the_release_unsigned(self) -> None:
        write_exe(self.bin / "docker", "#!/bin/sh\necho 'no space left on device' >&2\nexit 1\n")
        p = self.script("sign")
        self.assert_unsigned(p, "the signer does not build")
        self.assertIsNone(self.remote_tag(self.c2))

    def test_a_hanging_step_is_bounded(self) -> None:
        write_exe(
            self.cache / "signer" / self.c2 / "yulius-release-signature",
            "#!/bin/sh\ncase \"$1\" in verify) echo unsigned; exit 1 ;; esac\nexec sleep 60\n",
        )
        p = self.script("sign", RELEASE_SIGNATURE_TIMEOUT="3")
        self.assert_unsigned(p, "longer than 3 s")

    def test_a_deploy_key_on_one_line_is_loaded(self) -> None:
        self.cache_tool(self.c2)
        one_line = "\\n".join(self.deploy_key.strip().splitlines())
        p = self.script("sign", RELEASE_TAG_DEPLOY_KEY=one_line)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)

    def test_a_commit_github_does_not_have_is_refused(self) -> None:
        self.cache_tool("f" * 40)
        p = self.script("sign", "f" * 40)
        self.assert_unsigned(p, "does not serve commit")
        self.assertIsNone(self.remote_tag("f" * 40))

    def test_usage_and_ids_are_checked(self) -> None:
        self.assertEqual(self.script("publish").returncode, 2)
        self.assertEqual(self.script("").returncode, 2)
        self.assert_unsigned(self.script("sign", "abc1234"), "not a full commit id")
        self.assert_unsigned(self.script("sign", YULIUS_CD_CACHE=""), "YULIUS_CD_CACHE")

    def test_the_signer_is_built_once_per_commit_and_kept(self) -> None:
        write_exe(
            self.bin / "docker",
            FAKE_DOCKER.replace("@LOG@", str(self.docker_log)).replace("@TOOL@", str(self.tool)),
        )
        old = self.cache / "signer" / ("0" * 40)
        old.mkdir(parents=True)
        p = self.script("sign")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        build = self.docker_log.read_text()
        for arg in ("YULIUS_PACKAGE=yulius-signing", "YULIUS_BIN=yulius-release-signature",
                    f"YULIUS_BUILD_COMMIT={self.c2}", "deploy/build/Dockerfile"):
            self.assertIn(arg, build)
        self.assertTrue((self.cache / "signer" / self.c2 / "yulius-release-signature").exists())
        self.assertFalse(old.exists(), "older signers are removed")
        self.assertEqual(self.script("verify").returncode, 0)
        self.assertEqual(len(self.docker_log.read_text().splitlines()), 1, "built once")

    # --- verify ---

    def test_verify_fails_without_a_valid_tag(self) -> None:
        self.cache_tool(self.c2)
        self.assert_unsigned(self.script("verify"), "no signature tag")
        self.push_tag(self.c2, "not a signature")
        self.assert_unsigned(self.script("verify"), "does not verify")
        self.assertEqual(self.script("sign").returncode, 0)
        p = self.script("verify")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("verified", p.stdout)

    def test_verify_does_not_trust_a_tag_left_in_the_cache(self) -> None:
        self.cache_tool(self.c2)
        self.assertEqual(self.script("sign").returncode, 0)
        run(["git", "-C", self.remote, "tag", "-d", f"yulius-signature/{self.c2}"], env=self.env)
        self.assert_unsigned(self.script("verify"), "no signature tag")

    # --- rollback ---

    def test_rollback_signs_the_release_it_returns_to_and_verify_checks_it(self) -> None:
        self.cache_tool(self.c2)
        extra = {"YULIUS_CD_ROLLBACK": "1", "YULIUS_CD_RELEASE_SHA": self.c1}
        p = self.script("rollback", **extra)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertTrue(self.verifies(self.c1))
        self.assertIsNone(self.remote_tag(self.c2), "the scripts' commit is not signed by a rollback")
        p = self.script("verify", **extra)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn(self.c1[:12], p.stdout)

    def test_rollback_needs_the_release(self) -> None:
        self.cache_tool(self.c2)
        self.assert_unsigned(self.script("rollback", YULIUS_CD_ROLLBACK="1"), "YULIUS_CD_RELEASE_SHA")


if __name__ == "__main__":
    unittest.main()
