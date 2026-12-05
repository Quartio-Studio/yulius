"""The staging CD's SSH against a real sshd (SPEC-701 KEX-003).

scripts/test_cd.py checks the KexAlgorithms the CD names against a stub `ssh`; this file runs the
CD's own `ssh_start` and `ssh_vm` (scripts/cd/lib.sh, unchanged) with the local OpenSSH against a
real, throwaway `sshd` on a loopback port, and reads from the server's log which key exchange the
two agreed on. A classical-only sshd must still accept the CD (continuity, ADR-0485); a hybrid one
must agree on the hybrid.
"""

from __future__ import annotations

import os
import random
import re
import shutil
import socket
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CD = REPO / "scripts" / "cd"
SSHD = shutil.which("sshd") or ("/usr/sbin/sshd" if Path("/usr/sbin/sshd").exists() else None)
AGREED = re.compile(r"kex: algorithm: (\S+)")
IN_USE = "Address already in use"


def candidate_ports() -> list[int]:
    """The sandbox's own dev-server block where Yulius names it, else ephemeral ports: sshd binds
    the port itself, so a port another run takes in between is retried with the next one."""
    base, count = os.environ.get("YULIUS_PORT_BASE"), os.environ.get("YULIUS_PORT_COUNT")
    if base and count and base.isdigit() and count.isdigit():
        ports = list(range(int(base), int(base) + int(count)))
        random.shuffle(ports)
        return ports
    found = []
    for _ in range(8):
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            found.append(s.getsockname()[1])
    return found


def known(tool: str) -> str:
    return subprocess.run(["ssh", "-Q", tool], capture_output=True, text=True, check=True).stdout


class CdKexAgainstSshdTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        missing = [t for t in ("ssh", "ssh-agent", "ssh-add", "ssh-keygen") if shutil.which(t) is None]
        if SSHD is None:
            missing.append("sshd")
        if missing:
            if os.environ.get("YULIUS_CI"):
                raise RuntimeError(f"scripts/test_cd_kex.py needs {', '.join(missing)}")
            raise unittest.SkipTest(f"needs {', '.join(missing)}")

    def setUp(self) -> None:
        # A short path: the CD's agent socket lives under /tmp anyway, sshd's files here.
        self.tmp = Path(tempfile.mkdtemp(prefix="ycdk-", dir="/tmp"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.repo = self.tmp / "repo"
        shutil.copytree(CD, self.repo / "scripts" / "cd")
        keygen = ["ssh-keygen", "-q", "-N", "", "-C", "test"]
        subprocess.run([*keygen, "-t", "ed25519", "-f", str(self.tmp / "host")], check=True)
        subprocess.run([*keygen, "-t", "ed25519", "-f", str(self.tmp / "client")], check=True)
        host_pub = (self.tmp / "host.pub").read_text().split()
        (self.repo / "scripts" / "cd" / "known_hosts").write_text(f"yulius-staging {host_pub[0]} {host_pub[1]}\n")
        (self.tmp / "authorized_keys").write_text((self.tmp / "client.pub").read_text())
        (self.tmp / "authorized_keys").chmod(0o600)
        # The probe: the CD's own connection (lib.sh), running one command on the "VM".
        (self.repo / "scripts" / "cd" / "probe.sh").write_text(
            '. "$(dirname "$0")/lib.sh"\ncd_env dev\nssh_start\nssh_vm echo connected\n'
        )
        self.user = subprocess.run(["id", "-un"], capture_output=True, text=True, check=True).stdout.strip()
        if os.geteuid() == 0:
            # sshd started as root wants its privilege-separation directory.
            Path("/run/sshd").mkdir(mode=0o755, parents=True, exist_ok=True)

    def sshd(self, kex: str) -> tuple[int, Path]:
        for port in candidate_ports():
            started = self.start_sshd(kex, port)
            if started is not None:
                return port, started
        self.fail("no free port for the throwaway sshd")

    def start_sshd(self, kex: str, port: int) -> Path | None:
        """sshd on `port` with `kex`, listening, and its log; None when the port was taken."""
        log = self.tmp / f"sshd-{port}.log"
        config = self.tmp / "sshd_config"
        config.write_text(
            f"Port {port}\nListenAddress 127.0.0.1\nHostKey {self.tmp / 'host'}\n"
            f"AuthorizedKeysFile {self.tmp / 'authorized_keys'}\nPidFile {self.tmp / 'sshd.pid'}\n"
            "UsePAM no\nStrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n"
            "PermitRootLogin prohibit-password\nLogLevel DEBUG1\n"
            f"KexAlgorithms {kex}\n"
        )
        test = subprocess.run([SSHD, "-t", "-f", str(config)], capture_output=True, text=True)
        self.assertEqual(test.returncode, 0, test.stderr)
        with log.open("w") as err:
            server = subprocess.Popen(
                [SSHD, "-D", "-e", "-f", str(config)],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=err,
            )
        self.addCleanup(server.wait, 10)
        self.addCleanup(server.terminate)
        deadline = time.monotonic() + 10
        while "Server listening" not in log.read_text():
            if server.poll() is not None:
                if IN_USE in log.read_text():
                    return None
                self.fail(log.read_text())
            self.assertLess(time.monotonic(), deadline, "sshd did not listen within 10 s")
            time.sleep(0.05)
        return log

    def connect(self, port: int, log: Path) -> tuple[subprocess.CompletedProcess[str], str | None]:
        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": str(self.tmp),
            "STAGING_VM_HOST": f"{self.user}@127.0.0.1:{port}",
            "STAGING_VM_SSH_KEY": (self.tmp / "client").read_text(),
        }
        run = subprocess.run(
            ["sh", str(self.repo / "scripts" / "cd" / "probe.sh")],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        agreed = AGREED.findall(log.read_text())
        return run, agreed[-1] if agreed else None

    def test_a_classical_only_sshd_still_accepts_the_cd(self) -> None:
        # An sshd that knows no hybrid (or has them switched off) agrees on curve25519.
        for kex in ("curve25519-sha256", "ecdh-sha2-nistp384,diffie-hellman-group14-sha256"):
            with self.subTest(sshd=kex):
                port, log = self.sshd(kex)
                run, agreed = self.connect(port, log)
                self.assertEqual(run.returncode, 0, run.stdout + run.stderr + log.read_text())
                self.assertIn("connected", run.stdout)
                self.assertEqual(agreed, kex.split(",")[0])

    def test_a_hybrid_sshd_agrees_on_the_hybrid(self) -> None:
        # The staging VM's OpenSSH 10.2 offers ML-KEM; an OpenSSH 9.0-9.8 sshd only sntrup761.
        if "mlkem768x25519-sha256" not in known("kex").split():
            # The CI's and the staging VM's OpenSSH is 10.2: an older one here cannot show ML-KEM.
            self.skipTest("the local OpenSSH predates mlkem768x25519-sha256 (9.9)")
        for kex, want in (
            ("mlkem768x25519-sha256,sntrup761x25519-sha512,curve25519-sha256", "mlkem768x25519-sha256"),
            ("curve25519-sha256,sntrup761x25519-sha512@openssh.com", "sntrup761x25519-sha512@openssh.com"),
        ):
            with self.subTest(sshd=kex):
                port, log = self.sshd(kex)
                run, agreed = self.connect(port, log)
                self.assertEqual(run.returncode, 0, run.stdout + run.stderr + log.read_text())
                self.assertIn("key exchange: mlkem768x25519-sha256 first", run.stdout)
                self.assertEqual(agreed, want)


if __name__ == "__main__":
    unittest.main()
