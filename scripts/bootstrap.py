#!/usr/bin/env python3
"""Install the repository compiler and exact tooling without changing global defaults."""
from pathlib import Path
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parent))
from home_lock import exclusive

root = Path(__file__).resolve().parent.parent
cargo_bin = Path.home() / ".cargo/bin"
cache = Path(os.environ.get("YULIUS_TOOLS_CACHE") or (Path.home() / ".cache/yulius-tools"))
# Two runs sharing a home (Yulius CI's lanes) must not install into ~/.rustup at once: the second found
# a half-installed toolchain and failed (run ee7c4491, 2026-11-07). One waits, then finds it installed.
# The lock follows the home rustup installs into, not a moved tools cache.
with exclusive(Path.home() / ".cache/yulius-tools/.rustup.lock"):
    rustup = shutil.which("rustup") or shutil.which("rustup", path=str(cargo_bin))
    unattended = bool(os.environ.get("CI")) or not sys.stdin.isatty()
    if not rustup and ("--install-rustup" in sys.argv[1:] or unattended):
        # Clean machines (CI, which takes this script's command from the integration branch): rustup's
        # installer pinned by version and SHA-256 (.config/tools.toml [rustup], SPEC-701), no toolchain yet and
        # no shell profile edits. An interactive terminal keeps the message.
        import platform
        from rustup_install import install as install_rustup, target as rustup_target
        pins = tomllib.loads((root / ".config/tools.toml").read_text())["rustup"]
        host = rustup_target(platform.system(), platform.machine(), platform.libc_ver()[0])
        print(install_rustup(pins, host, urllib.request.urlopen), flush=True)
        rustup = shutil.which("rustup", path=str(cargo_bin))
    if not rustup:
        sys.exit("Install rustup from https://rustup.rs first (or pass --install-rustup; unattended runs install it). "
                 "Python 3.11+ and a C linker are required.")
    config = tomllib.loads((root / "rust-toolchain.toml").read_text())["toolchain"]
    channel = config["channel"]
    command = [rustup, "toolchain", "install", channel, "--profile", config["profile"]]
    for component in config["components"]:
        command += ["--component", component]
    for target in config.get("targets", []):
        command += ["--target", target]
    subprocess.run(command, cwd=root, check=True)
compiler = subprocess.check_output([rustup, "which", "--toolchain", channel, "rustc"], text=True).strip()
toolchain_bin = Path(compiler).parent
install_env = dict(os.environ, RUSTC=compiler, RUSTDOC=str(toolchain_bin / "rustdoc"))
install_env["PATH"] = str(toolchain_bin) + os.pathsep + os.environ.get("PATH", "")
pinned = tomllib.loads((root / ".config/tools.toml").read_text())
tools = pinned["tools"]
# Each pinned tool is built once per home (shared by every worktree and CI run of a sandbox) and
# linked into this worktree's .tools/bin: compiling them per worktree cost every new task 10-40
# minutes (F 2026-10-12).
bin_dir = root / ".tools/bin"
bin_dir.mkdir(parents=True, exist_ok=True)
for name, version in tools.items():
    exe_name = name + (".exe" if os.name == "nt" else "")
    executable = bin_dir / exe_name
    if executable.exists():
        found = subprocess.run([str(executable), "--version"], capture_output=True, text=True)
        if found.returncode != 0:
            # A tool that runs only as a cargo subcommand (cargo-mutants).
            found = subprocess.run([str(executable), name.removeprefix("cargo-"), "--version"],
                                   capture_output=True, text=True)
        if found.returncode == 0 and version in found.stdout.split():
            print(f"{name} {version} already installed", flush=True)
            continue
    shared_root = cache / f"{name}-{version}"
    shared = shared_root / "bin" / exe_name
    with exclusive(cache / f".{name}-{version}.lock"):  # parallel tasks wait for one build
        if not shared.exists():
            with tempfile.TemporaryDirectory(dir=os.environ.get("YULIUS_BUILD_SCRATCH") or cache) as target:
                subprocess.run([rustup, "run", channel, "cargo", "install", "--locked", "--version", version,
                                "--root", str(shared_root), "--target-dir", target, name],
                               cwd=root, env=install_env, check=True)
    if executable.exists() or executable.is_symlink():
        executable.unlink()
    try:
        executable.symlink_to(shared)
    except OSError:
        shutil.copy2(shared, executable)
    print(f"{name} {version} linked from {shared_root}", flush=True)

if sys.platform == "linux":
    from http.client import HTTPException
    import platform
    sys.path.insert(0, str(root / "scripts"))
    from compile_cache import install as install_compile_cache, sandbox_for
    import tarfile
    if os.environ.get("YULIUS_SANDBOX") and sandbox_for(root, Path.home().resolve()):
        try:
            print(install_compile_cache(pinned["mbx"], cache, bin_dir, platform.machine(),
                                        urllib.request.urlopen), flush=True)
        except (OSError, EOFError, HTTPException, ValueError, KeyError, tarfile.TarError) as error:
            print(f"Rust compile cache unavailable ({error}); builds use Cargo", flush=True)
    from zig_install import install
    print(install(pinned["zig"], cache, bin_dir, root, platform.machine(), urllib.request.urlopen), flush=True)
print("Ready. Run scripts/dev doctor, then scripts/dev ci.", flush=True)
