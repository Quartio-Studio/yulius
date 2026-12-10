"""bootstrap.py installs rustup from a pinned `rustup-init` checked by SHA-256 (SPEC-701 RUP-001)."""
import hashlib
import http.server
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import tomllib
import unittest
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rustup_install  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
TARGETS = ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-musl",
           "aarch64-unknown-linux-musl", "x86_64-apple-darwin", "aarch64-apple-darwin")
# A stand-in rustup-init: records its arguments.
STAND_IN = b"#!/bin/sh\necho \"$@\" > \"$RECORD\"\n"


class Archive:
    """rustup's archive on loopback: serves STAND_IN at every path and records the paths."""

    def __init__(self):
        self.real = urllib.request.urlopen  # kept: tests patch urllib.request.urlopen with opener
        paths = self.paths = []

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):  # noqa: N802
                paths.append(self.path)
                self.send_response(200)
                self.send_header("Content-Length", str(len(STAND_IN)))
                self.end_headers()
                self.wfile.write(STAND_IN)

            def log_message(self, *args):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.base = f"http://127.0.0.1:{self.server.server_port}"

    def opener(self, url, timeout):
        # The archive's URL is rustup's; the bytes come from here.
        self.asked = url
        return self.real(self.base + url.removeprefix(rustup_install.ARCHIVE), timeout=timeout)

    def close(self):
        self.server.shutdown()
        self.server.server_close()


class RustupInstall(unittest.TestCase):
    def setUp(self):
        self.archive = Archive()
        self.addCleanup(self.archive.close)
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.tmp = Path(scratch.name)
        self.record = self.tmp / "record"
        os.environ["RECORD"] = str(self.record)
        self.addCleanup(os.environ.pop, "RECORD", None)
        self.good = hashlib.sha256(STAND_IN).hexdigest()

    def test_the_pinned_installer_runs_without_a_toolchain_or_profile_edits(self):
        pins = {"version": "1.29.3", "x86_64-unknown-linux-gnu": self.good}
        said = rustup_install.install(pins, "x86_64-unknown-linux-gnu", self.archive.opener)
        self.assertEqual(self.archive.asked,
                         "https://static.rust-lang.org/rustup/archive/1.29.3/x86_64-unknown-linux-gnu/rustup-init")
        self.assertEqual(self.record.read_text(), "-y --default-toolchain none --no-modify-path\n")
        self.assertIn("SHA-256 checked", said)

    def test_a_download_with_another_digest_runs_nothing(self):
        pins = {"version": "1.29.3", "x86_64-unknown-linux-gnu": "0" * 64}
        with self.assertRaises(SystemExit) as stop:
            rustup_install.install(pins, "x86_64-unknown-linux-gnu", self.archive.opener)
        self.assertIn(f"SHA-256 {self.good}, expected {'0' * 64}", str(stop.exception.code))
        self.assertFalse(self.record.exists())

    def test_a_host_without_a_pin_downloads_nothing_and_says_what_to_do(self):
        pins = {"version": "1.29.3", "x86_64-unknown-linux-gnu": self.good}
        for host in (None, "riscv64gc-unknown-linux-gnu"):
            with self.subTest(host=host), self.assertRaises(SystemExit) as stop:
                rustup_install.install(pins, host, self.archive.opener)
            self.assertIn("https://rustup.rs", str(stop.exception.code))
        self.assertEqual(self.archive.paths, [])

    def test_targets_follow_rustups_triples(self):
        cases = {("Linux", "x86_64", "glibc"): "x86_64-unknown-linux-gnu",
                 ("Linux", "aarch64", "glibc"): "aarch64-unknown-linux-gnu",
                 ("Linux", "x86_64", ""): "x86_64-unknown-linux-musl",
                 ("Darwin", "arm64", ""): "aarch64-apple-darwin",
                 ("Darwin", "x86_64", ""): "x86_64-apple-darwin",
                 ("Linux", "aarch64", ""): "aarch64-unknown-linux-musl",
                 ("Linux", "x86_64", "musl"): "x86_64-unknown-linux-musl",
                 ("Linux", "riscv64", "glibc"): None,
                 ("Windows", "AMD64", ""): None}
        for args, want in cases.items():
            with self.subTest(args=args):
                self.assertEqual(rustup_install.target(*args), want)

    def test_the_host_is_read_from_the_platform_and_rosetta_gets_the_arm_installer(self):
        from unittest.mock import patch
        sysctl = subprocess.CompletedProcess([], 0, stdout="1\n")
        with (patch("platform.system", return_value="Linux"), patch("platform.machine", return_value="x86_64"),
              patch("platform.libc_ver", return_value=("glibc", "2.43"))):
            self.assertEqual(rustup_install.host(), "x86_64-unknown-linux-gnu")
        # An x86_64 Python under Rosetta on Apple Silicon: sh.rustup.rs chose aarch64 there too.
        with (patch("platform.system", return_value="Darwin"), patch("platform.machine", return_value="x86_64"),
              patch("subprocess.run", return_value=sysctl)):
            self.assertEqual(rustup_install.host(), "aarch64-apple-darwin")
        with (patch("platform.system", return_value="Darwin"), patch("platform.machine", return_value="x86_64"),
              patch("subprocess.run", side_effect=OSError)):
            self.assertEqual(rustup_install.host(), "x86_64-apple-darwin")
        with (patch("platform.system", return_value="Linux"), patch("platform.machine", return_value="riscv64"),
              patch("platform.libc_ver", return_value=("glibc", "2.43"))):
            self.assertIsNone(rustup_install.host())

    def test_the_release_builds_rustup_pin_agrees(self):
        # deploy/build/Dockerfile installs the same rustup-init for its x86_64 Linux build.
        pins = tomllib.loads((ROOT / ".config/tools.toml").read_text())["rustup"]
        docker = (ROOT / "deploy/build/Dockerfile").read_text()
        self.assertIn(f"ARG RUSTUP_VERSION={pins['version']}\n", docker)
        self.assertIn(f"ARG RUSTUP_SHA256={pins['x86_64-unknown-linux-gnu']}\n", docker)

    def test_every_target_bootstrap_meets_is_pinned_with_a_sha256(self):
        pins = tomllib.loads((ROOT / ".config/tools.toml").read_text())["rustup"]
        self.assertRegex(pins["version"], r"^\d+\.\d+\.\d+$")
        for target in TARGETS:
            with self.subTest(target=target):
                self.assertRegex(pins.get(target, ""), r"^[0-9a-f]{64}$")

    def bootstrap(self, digest):
        """scripts/bootstrap.py --install-rustup on a glibc x86_64 host without rustup, its archive
        on loopback; returns how it stopped."""
        import runpy
        from unittest.mock import patch
        tree = self.tmp / "tree"
        (tree / "scripts").mkdir(parents=True)
        for name in ("bootstrap.py", "rustup_install.py", "home_lock.py"):
            shutil.copyfile(ROOT / "scripts" / name, tree / "scripts" / name)
        (tree / ".config").mkdir()
        (tree / ".config/tools.toml").write_text(
            f'[tools]\n[rustup]\nversion = "1.29.3"\nx86_64-unknown-linux-gnu = "{digest}"\n')
        (tree / "rust-toolchain.toml").write_text('[toolchain]\nchannel="1.0.0"\nprofile="minimal"\ncomponents=[]\n')
        with (patch.dict(os.environ, HOME=str(tree)), patch.object(sys, "argv", ["bootstrap.py", "--install-rustup"]),
              patch.object(sys, "path", list(sys.path)), patch("shutil.which", return_value=None),
              patch("platform.system", return_value="Linux"), patch("platform.machine", return_value="x86_64"),
              patch("platform.libc_ver", return_value=("glibc", "2.43")),
              patch("urllib.request.urlopen", self.archive.opener)):
            with self.assertRaises(SystemExit) as stop:
                runpy.run_path(str(tree / "scripts/bootstrap.py"))
        return str(stop.exception.code)

    def test_bootstrap_runs_the_pinned_installer_of_this_host(self):
        # The stand-in installs no rustup, so bootstrap stops after it, saying so.
        said = self.bootstrap(self.good)
        self.assertEqual(self.archive.asked,
                         "https://static.rust-lang.org/rustup/archive/1.29.3/x86_64-unknown-linux-gnu/rustup-init")
        self.assertEqual(self.record.read_text(), "-y --default-toolchain none --no-modify-path\n")
        self.assertIn("Install rustup", said)

    def test_bootstrap_with_a_wrong_pin_runs_nothing(self):
        said = self.bootstrap("0" * 64)
        self.assertIn("nothing was installed", said)
        self.assertFalse(self.record.exists())
        self.assertNotIn("sh.rustup.rs", (ROOT / "scripts/bootstrap.py").read_text())


if __name__ == "__main__":
    unittest.main()
