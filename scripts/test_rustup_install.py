"""bootstrap.py installs rustup from a pinned `rustup-init` checked by SHA-256 (SPEC-701 RUP-001)."""
import hashlib
import http.server
import os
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
        return urllib.request.urlopen(self.base + url.removeprefix(rustup_install.ARCHIVE), timeout=timeout)

    def close(self):
        self.server.shutdown()
        self.server.server_close()


class RustupInstall(unittest.TestCase):
    def setUp(self):
        self.archive = Archive()
        self.addCleanup(self.archive.close)
        self.tmp = Path(tempfile.mkdtemp())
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
                 ("Linux", "riscv64", "glibc"): None,
                 ("Windows", "AMD64", ""): None}
        for args, want in cases.items():
            with self.subTest(args=args):
                self.assertEqual(rustup_install.target(*args), want)

    def test_every_target_bootstrap_meets_is_pinned_with_a_sha256(self):
        pins = tomllib.loads((ROOT / ".config/tools.toml").read_text())["rustup"]
        self.assertRegex(pins["version"], r"^\d+\.\d+\.\d+$")
        for target in TARGETS:
            with self.subTest(target=target):
                self.assertRegex(pins.get(target, ""), r"^[0-9a-f]{64}$")

    def test_bootstrap_no_longer_runs_the_unpinned_script(self):
        text = (ROOT / "scripts/bootstrap.py").read_text()
        self.assertNotIn("sh.rustup.rs", text)
        self.assertIn("rustup_install", text)


if __name__ == "__main__":
    unittest.main()
