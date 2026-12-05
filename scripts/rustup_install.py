"""Bootstrap's rustup (SPEC-701 RUP-001, cryptography.md gap 2): the `rustup-init` of a pinned
version, downloaded from rustup's versioned archive and checked against the SHA-256 pinned for the
host's target in `.config/tools.toml` `[rustup]` before it runs. `https://sh.rustup.rs` is not used:
that script fetches the latest `rustup-init` itself, unpinned."""
from pathlib import Path
import hashlib
import shutil
import subprocess
import tempfile

ARCHIVE = "https://static.rust-lang.org/rustup/archive"
MACHINES = {"amd64": "x86_64", "x86_64": "x86_64", "arm64": "aarch64", "aarch64": "aarch64"}


def target(system, machine, libc):
    """rustup's target triple for this host (`platform.system()`, `platform.machine()`,
    `platform.libc_ver()[0]`), or None where rustup publishes no installer Yulius pins."""
    arch = MACHINES.get(machine.lower())
    if arch is None:
        return None
    if system == "Linux":
        return f"{arch}-unknown-linux-{'gnu' if libc == 'glibc' else 'musl'}"
    if system == "Darwin":
        return f"{arch}-apple-darwin"
    return None


def install(pins, host, opener, run=subprocess.run):
    """Downloads `rustup-init` for the `host` target, checks its SHA-256 against `pins` and runs
    it: no toolchain yet, no shell profile edits. Raises SystemExit with what to do when the host
    has no pin or the download does not match: nothing is run then."""
    version = pins["version"]
    if host is None or host not in pins:
        raise SystemExit(f"No pinned rustup-init {version} for this host ({host or 'unknown target'}) in "
                         ".config/tools.toml [rustup]: install rustup from https://rustup.rs yourself, or pin "
                         f"its SHA-256 from {ARCHIVE}/{version}/<target>/rustup-init.sha256 in a pull request")
    url = f"{ARCHIVE}/{version}/{host}/rustup-init"
    with tempfile.TemporaryDirectory() as scratch:
        installer = Path(scratch) / "rustup-init"
        with opener(url, timeout=300) as response, open(installer, "wb") as out:
            shutil.copyfileobj(response, out)
        found = hashlib.sha256(installer.read_bytes()).hexdigest()
        if found != pins[host]:
            raise SystemExit(f"{url}: SHA-256 {found}, expected {pins[host]} (.config/tools.toml [rustup]); "
                             "nothing was installed")
        installer.chmod(0o700)
        # The arguments sh.rustup.rs passed on before: no toolchain yet, no shell profile edits.
        run([str(installer), "-y", "--default-toolchain", "none", "--no-modify-path"], check=True)
    return f"rustup {version} installed from {url} (SHA-256 checked)"
