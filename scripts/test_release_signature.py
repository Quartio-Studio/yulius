"""Tests of production CD's release signature, scripts/cd/release_signature.sh (SPEC-700, ADR-0488).

Signing is best effort: whatever stops it ends in a warning that the release has no confirmed
signature, and the run still passes. The script runs unchanged against a fake GitHub: `ssh` is a
stub that checks the options the script must pass (GitHub's pinned host keys, batch mode, strict
checking), that the deploy key is held by the agent the script started and that no secret is in
its environment, then runs git's command locally in a directory that holds
`Quartio-Studio/yulius.git`. The signer is a fake with the real tool's command line, placed in the
CD cache where the script keeps the one it builds (or, for the build test, made by a fake `docker`).
Set YULIUS_RELEASE_SIGNATURE_BIN to a built `yulius-release-signature` to run the same tests with
the real tool (verify then trusts the test key with `--public-key`).
"""

from __future__ import annotations

import itertools
import os
import signal
import shutil
import subprocess
import tempfile
import time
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
    if os.path.exists("@SWAP@"):
        subprocess.run(["sh", "@SWAP@"], check=True)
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
if [ "$1" = sign ] && [ -f "@SWAP@" ]; then sh "@SWAP@"; fi
case "$1" in
  verify) exec "@TOOL@" "$@" --public-key "@PUBLIC@" ;;
  *) exec "@TOOL@" "$@" ;;
esac
"""

FAKE_SSH = """#!/bin/sh
# ssh as git runs it for GitHub; kex_list's own questions go to the real ssh.
case " $* " in *" -Q "* | *" -G "*) exec "@REAL_SSH@" "$@" ;; esac
printf '%s\\n' "$*" >> "@LOG@"
if env | grep -q -e '^RELEASE_SIGNING_KEY=' -e '^RELEASE_TAG_DEPLOY_KEY='; then echo "fake ssh: a secret in my environment" >&2; exit 255; fi
for want in "BatchMode=yes" "StrictHostKeyChecking=yes" "UserKnownHostsFile=@KNOWN@" \\
  "GlobalKnownHostsFile=/dev/null"; do
  case " $* " in *" $want "*) ;; *) echo "fake ssh: missing -o $want" >&2; exit 255 ;; esac
done
case " $* " in *" git@github.com "*) ;; *) echo "fake ssh: not git@github.com" >&2; exit 255 ;; esac
ssh-add -l 2>/dev/null | grep -qF "@FINGERPRINT@" || { echo "fake ssh: deploy key not in the agent" >&2; exit 255; }
# A GitHub that never answers: one that ignores its input, or one that ends with it (as ssh does
# once git is gone).
if [ -f "@HANG@" ]; then exec sleep @SLEEP@; fi
if [ -f "@STALL@" ]; then exec cat >/dev/null; fi
for last; do :; done
cd "@GITHUB@" && exec sh -c "$last"
"""

FAKE_DOCKER = """#!/bin/sh
printf '%s\\n' "$*" >> "@LOG@"
if env | grep -q -e '^RELEASE_SIGNING_KEY=' -e '^RELEASE_TAG_DEPLOY_KEY='; then echo "fake docker: a secret in my environment" >&2; exit 1; fi
dest=""
for a; do case "$a" in type=local,dest=*) dest="${a#type=local,dest=}" ;; esac; done
[ -n "$dest" ] || exit 1
mkdir -p "$dest" && cp "@TOOL@" "$dest/yulius-release-signature"
"""

# A sleep no other process runs, one per test: what the hanging stubs exec, found again in /proc.
SLEEPS = itertools.count(1)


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


def processes_naming(text: str) -> list[tuple[int, str]]:
    """Pids and command lines of the running processes that hold `text`."""
    found = []
    for entry in Path("/proc").iterdir():
        if not entry.name.isdigit():
            continue
        try:
            line = (entry / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace")
        except OSError:
            continue
        if text in line:
            found.append((int(entry.name), line))
    return found


class Files(unittest.TestCase):
    def test_github_host_keys_are_pinned(self) -> None:
        out = run(["ssh-keygen", "-l", "-f", KNOWN_HOSTS]).stdout
        seen = {line.split()[-1].strip("()"): line.split()[1] for line in out.splitlines()}
        self.assertEqual(seen, GITHUB_FINGERPRINTS)
        for line in KNOWN_HOSTS.read_text().splitlines():
            self.assertTrue(line.startswith("github.com "), line)

    def test_production_signs_in_the_verify_of_its_promotion(self) -> None:
        config = tomllib.loads((REPO / "yulius.toml").read_text())["cd"]["prod"]
        self.assertTrue(config["promote"])
        self.assertEqual(config["verify"], "scripts/cd/release_signature.sh sign")
        # No deploy: no drill gate and no rollback command (ADR-0264). No named secret: one that is
        # not allowed would refuse the whole run before it promotes.
        for key in ("deploy", "rollback", "migrations", "secrets"):
            self.assertNotIn(key, config)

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
        self.hang, self.stall, self.swap = t / "hang", t / "stall", t / "swap.sh"
        self.agents = t / "tmp"
        self.sleep = f"6177.{next(SLEEPS):04d}"
        self.agents.mkdir()
        self.env = dict(os.environ, **GIT_ENV, TMPDIR=str(self.agents))
        for name in ("SSH_AUTH_SOCK", "SSH_AGENT_PID"):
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
            .replace("@HANG@", str(self.hang))
            .replace("@STALL@", str(self.stall))
            .replace("@SLEEP@", self.sleep)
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
        self.addCleanup(self.assert_nothing_left)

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
                .replace("@SWAP@", str(self.swap))
                .replace("@LOG@", str(self.tool_log))
            )
        else:
            import hashlib

            trusted = hashlib.sha256(self.signing_key.encode()).hexdigest()[:16]
            text = (
                FAKE_TOOL.replace("@TRUSTED@", trusted)
                .replace("@SWAP@", str(self.swap))
                .replace("@LOG@", str(self.tool_log))
            )
        write_exe(path, text)
        return path

    def cache_tool(self, commit: str | None = None) -> None:
        dest = self.cache / "signer" / (commit or self.c2) / "yulius-release-signature"
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(self.tool, dest)

    def assert_nothing_left(self) -> None:
        """After any run: no agent, no socket directory, no work directory, no hanging stub. What is
        left is stopped, so that only this test fails."""
        left = processes_naming(str(self.agents)) + processes_naming(self.sleep)
        for pid, _ in left:
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
        self.assertEqual([line for _, line in left], [], "a process of this run was left running")
        self.assertEqual(list(self.agents.iterdir()), [], "an agent's directory was left")
        if self.cache.exists():
            self.assertEqual([p.name for p in self.cache.glob("run.*")], [], "a work directory was left")

    def script(self, sha: str | None = None, *, action: str = "sign", **extra: str | None) -> subprocess.CompletedProcess:
        env = dict(
            self.env,
            YULIUS_CD="1",
            YULIUS_CD_STAGE="prod",
            YULIUS_CD_SHA=sha or self.c2,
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

    def assert_unconfirmed(self, p: subprocess.CompletedProcess, *why: str) -> None:
        """The run went on (exit 0) with the warning, and the reasons."""
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn(f"WARNING: release {self.c2} has no confirmed signature", p.stderr)
        for text in why:
            self.assertIn(text, p.stderr)
        self.assertNotIn("signed:", p.stdout)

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

    # --- signing ---

    def test_sign_pushes_a_tag_that_verifies(self) -> None:
        self.cache_tool()
        p = self.script()
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertNotIn("WARNING", p.stderr)
        # The new tag was checked before the push and the one GitHub serves after it.
        calls = [line.split()[0] for line in self.tool_log.read_text().splitlines()]
        self.assertEqual(calls[calls.index("sign"):], ["sign", "verify", "verify"])
        _, kind, peeled = self.remote_tag(self.c2).split()
        self.assertEqual((kind, peeled), ("tag", self.c2))
        self.assertTrue(self.verifies(self.c2))
        self.assertIn("signed: yulius-signature/", p.stdout)
        # Every connection went to GitHub through the pinned keys.
        self.assertTrue(self.ssh_log.read_text().strip())
        # Only the promoted commit's tag: no other ref changed.
        refs = run(["git", "-C", self.remote, "for-each-ref", "--format=%(refname)"], env=self.env).stdout.split()
        self.assertEqual(sorted(refs), sorted(["refs/heads/main", f"refs/tags/yulius-signature/{self.c2}"]))

    def test_a_second_run_keeps_the_valid_tag(self) -> None:
        self.cache_tool()
        self.assertEqual(self.script().returncode, 0)
        first = self.remote_tag(self.c2)
        p = self.script(RELEASE_SIGNING_KEY=self.wrong_key)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("already signed", p.stdout)
        self.assertEqual(self.remote_tag(self.c2), first)

    def test_a_tag_github_dropped_is_signed_again(self) -> None:
        self.cache_tool()
        self.assertEqual(self.script().returncode, 0)
        run(["git", "-C", self.remote, "tag", "-d", f"yulius-signature/{self.c2}"], env=self.env)
        p = self.script()
        self.assertIn("signed: yulius-signature/", p.stdout, p.stderr)
        self.assertTrue(self.verifies(self.c2))

    def test_an_invalid_tag_is_replaced(self) -> None:
        self.cache_tool()
        self.push_tag(self.c2, "not a signature")
        p = self.script()
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("replacing", p.stdout)
        self.assertTrue(self.verifies(self.c2))

    def test_a_lightweight_tag_or_a_tag_of_another_commit_is_replaced(self) -> None:
        self.cache_tool()
        for target, message in ((self.c1, "elsewhere"), (self.c2, None)):
            with self.subTest(target=target, message=message):
                self.push_tag(target, message)
                p = self.script()
                self.assertIn("signed: yulius-signature/", p.stdout, p.stderr)
                _, kind, peeled = self.remote_tag(self.c2).split()
                self.assertEqual((kind, peeled), ("tag", self.c2))
                self.assertTrue(self.verifies(self.c2))

    def test_a_tag_changed_after_the_listing_is_not_overwritten(self) -> None:
        self.cache_tool()
        # While the signer signs, someone puts a lightweight tag of that name on GitHub.
        self.swap.write_text(f"git -C '{self.remote}' tag -f yulius-signature/{self.c2} {self.c1}\n")
        p = self.script()
        self.assert_unconfirmed(p, "cannot push")
        self.assertEqual(self.remote_tag(self.c2).split(), [self.c1, "commit"], "the swapped tag stays")

    def test_a_tag_github_swaps_after_the_push_is_reported(self) -> None:
        self.cache_tool()
        name = f"yulius-signature/{self.c2}"
        write_exe(self.remote / "hooks" / "post-receive", f"#!/bin/sh\ngit tag -f {name} {self.c1} >/dev/null\n")
        p = self.script()
        self.assert_unconfirmed(p, "pushed, but the tag GitHub serves does not verify")
        self.assertEqual(self.remote_tag(self.c2).split(), [self.c1, "commit"])

    def test_a_tag_github_drops_after_the_push_is_reported(self) -> None:
        self.cache_tool()
        name = f"yulius-signature/{self.c2}"
        write_exe(self.remote / "hooks" / "post-receive", f"#!/bin/sh\ngit tag -d {name} >/dev/null\n")
        p = self.script()
        self.assert_unconfirmed(p, "pushed, but the tag GitHub serves does not verify", "no signature tag")
        self.assertIsNone(self.remote_tag(self.c2))

    def test_a_stale_work_directory_does_not_stop_signing(self) -> None:
        self.cache_tool()
        stale = self.cache / "run.killed" / "repo.git"
        stale.mkdir(parents=True)
        (stale / "shallow.lock").write_text("")
        (self.cache / "signer" / ".build-left").mkdir()
        p = self.script()
        self.assertIn("signed: yulius-signature/", p.stdout, p.stderr)
        self.assertFalse((self.cache / "signer" / ".build-left").exists())

    # --- best effort: never a failed run ---

    def test_a_key_the_release_does_not_trust_pushes_nothing(self) -> None:
        self.cache_tool()
        p = self.script(RELEASE_SIGNING_KEY=self.wrong_key)
        self.assert_unconfirmed(p, "does not verify", "nothing was pushed")
        self.assertIsNone(self.remote_tag(self.c2))

    def test_without_the_secrets_the_run_goes_on(self) -> None:
        self.cache_tool()
        p = self.script(RELEASE_SIGNING_KEY="", RELEASE_TAG_DEPLOY_KEY=None)
        self.assert_unconfirmed(p, "RELEASE_SIGNING_KEY RELEASE_TAG_DEPLOY_KEY")
        self.assertIsNone(self.remote_tag(self.c2))
        self.assertFalse(self.ssh_log.exists(), "nothing connects without the keys")

    def test_a_failing_signer_leaves_the_release_unsigned(self) -> None:
        write_exe(
            self.cache / "signer" / self.c2 / "yulius-release-signature",
            "#!/bin/sh\ncase \"$1\" in verify) echo unsigned; exit 1 ;; esac\necho 'error: signer broke' >&2\nexit 2\n",
        )
        p = self.script()
        self.assert_unconfirmed(p, "signer broke", "did not sign")
        self.assertIsNone(self.remote_tag(self.c2))

    def test_a_refused_push_leaves_the_release_unsigned(self) -> None:
        self.cache_tool()
        write_exe(self.remote / "hooks" / "pre-receive", "#!/bin/sh\necho 'protected tag' >&2\nexit 1\n")
        p = self.script()
        self.assert_unconfirmed(p, "cannot push")
        self.assertIsNone(self.remote_tag(self.c2))

    def test_a_signer_that_does_not_build_leaves_the_release_unsigned(self) -> None:
        write_exe(self.bin / "docker", "#!/bin/sh\necho 'no space left on device' >&2\nexit 1\n")
        p = self.script()
        self.assert_unconfirmed(p, "the signer does not build")
        self.assertFalse(self.ssh_log.exists(), "no key is loaded before the signer exists")

    def test_a_commit_github_does_not_have_is_not_signed(self) -> None:
        self.cache_tool("f" * 40)
        p = self.script("f" * 40)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn("does not serve commit", p.stderr)
        self.assertIsNone(self.remote_tag("f" * 40))

    def test_usage_and_ids_are_checked(self) -> None:
        self.assertEqual(self.script(action="rollback").returncode, 2)
        self.assertEqual(self.script(action="").returncode, 2)
        p = self.script("abc1234")
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertIn("not a full commit id", p.stderr)
        self.assert_unconfirmed(self.script(YULIUS_CD_CACHE=""), "YULIUS_CD_CACHE")
        # The connection bound goes into a shell command: only a number of seconds passes.
        self.cache_tool()
        marker = self.tmp / "injected"
        p = self.script(RELEASE_SIGNATURE_STEP_TIMEOUT=f"2 true; touch {marker};")
        self.assert_unconfirmed(p, "RELEASE_SIGNATURE_STEP_TIMEOUT is not a number of seconds")
        self.assertFalse(marker.exists())
        self.assertFalse(self.ssh_log.exists(), "nothing connects")

    def test_the_secrets_reach_only_the_signer(self) -> None:
        # The fake ssh and docker refuse to run with either secret in their environment.
        write_exe(
            self.bin / "docker",
            FAKE_DOCKER.replace("@LOG@", str(self.docker_log)).replace("@TOOL@", str(self.tool)),
        )
        p = self.script()
        self.assertIn("signed: yulius-signature/", p.stdout, p.stderr)

    def test_the_signer_is_built_once_per_commit_and_kept(self) -> None:
        write_exe(
            self.bin / "docker",
            FAKE_DOCKER.replace("@LOG@", str(self.docker_log)).replace("@TOOL@", str(self.tool)),
        )
        old = self.cache / "signer" / ("0" * 40)
        old.mkdir(parents=True)
        p = self.script()
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        build = self.docker_log.read_text()
        for arg in ("YULIUS_PACKAGE=yulius-signing", "YULIUS_BIN=yulius-release-signature",
                    f"YULIUS_BUILD_COMMIT={self.c2}", "deploy/build/Dockerfile"):
            self.assertIn(arg, build)
        self.assertTrue((self.cache / "signer" / self.c2 / "yulius-release-signature").exists())
        self.assertFalse(old.exists(), "older signers are removed")
        self.assertIn("already signed", self.script().stdout)
        self.assertEqual(len(self.docker_log.read_text().splitlines()), 1, "built once")

    # --- bounds ---

    def test_a_github_that_never_answers_is_bounded_with_everything_it_started(self) -> None:
        self.cache_tool()
        self.hang.write_text("")
        started = time.monotonic()
        p = self.script(RELEASE_SIGNATURE_TIMEOUT="3")
        elapsed = time.monotonic() - started
        self.assert_unconfirmed(p, "longer than 3 s")
        self.assertLess(elapsed, 15, "the bound reaches the network step")
        # assert_nothing_left (cleanup): no agent, no socket, no hanging ssh, no work directory.

    def test_each_network_step_has_its_own_bound(self) -> None:
        self.cache_tool()
        self.stall.write_text("")
        started = time.monotonic()
        p = self.script(RELEASE_SIGNATURE_STEP_TIMEOUT="2")
        elapsed = time.monotonic() - started
        self.assert_unconfirmed(p, "GitHub does not serve commit")
        self.assertLess(elapsed, 15)

    def test_a_step_past_its_bound_stops_its_ssh_too(self) -> None:
        # An ssh that ends neither on its input's end nor on git's: the step's bound stops it, not
        # the whole signing's (left at its default here).
        self.cache_tool()
        self.hang.write_text("")
        started = time.monotonic()
        p = self.script(RELEASE_SIGNATURE_STEP_TIMEOUT="2")
        elapsed = time.monotonic() - started
        self.assert_unconfirmed(p, "GitHub does not serve commit")
        self.assertLess(elapsed, 15)
        # assert_nothing_left: no hanging ssh.

    def test_a_signer_that_ignores_the_stop_is_killed(self) -> None:
        write_exe(
            self.cache / "signer" / self.c2 / "yulius-release-signature",
            f"#!/bin/sh\ncase \"$1\" in verify) echo unsigned; exit 1 ;; esac\ntrap '' TERM\nexec sleep {self.sleep}\n",
        )
        started = time.monotonic()
        p = self.script(RELEASE_SIGNATURE_TIMEOUT="2", RELEASE_SIGNATURE_KILL_AFTER="2")
        elapsed = time.monotonic() - started
        self.assert_unconfirmed(p, "longer than 2 s")
        self.assertLess(elapsed, 15)
        # Killed outright, its trap never runs: the agent died with the group, its work directory
        # is swept by the next run, and its socket's directory stays (empty of any key).
        for stale in [*self.cache.glob("run.*"), *self.agents.iterdir()]:
            shutil.rmtree(stale)
        self.assertIsNone(self.remote_tag(self.c2))


if __name__ == "__main__":
    unittest.main()
