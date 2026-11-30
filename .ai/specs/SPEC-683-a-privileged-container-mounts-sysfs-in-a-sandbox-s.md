---
yulius-task: 2152bdf7-471b-4e4f-b3da-982d7e19d584
status: done
---

# SPEC-683: A privileged container mounts sysfs in a sandbox's engine (#1765)

## Goal

`docker run --privileged` works in every isolated sandbox. Its container starts inside the
sandbox's user namespace, and the opt-in `isolation::isolation_docker` test passes on Ubuntu 26.04.
Today runc fails there with `error mounting "sysfs" to rootfs at "/sys": … operation not
permitted`. This fixes GitHub issue #1765.

## Context

- **Symptom.** On a fresh Ubuntu 26.04.1 guest (kernel 7.0.0-43, bubblewrap 0.11.1, Docker 29.10.1
  from `yulius host setup`), `isolation_docker` passes every step up to the `--privileged` one
  (`crates/yulius/tests/isolation.rs`, "`--privileged` stays inside the sandbox"). That step fails
  with `mount src=sysfs, dst=/sys, … flags=MS_NOSUID|MS_NODEV|MS_NOEXEC: operation not permitted`.
  It fails the same way inside every sandbox on the production host: `docker run --rm --privileged
  busybox true` in task #667's own sandbox (Docker 29.10.0, runc 1.5.3). The step was never seen
  passing. SPEC-187 could not run it on a host, and SPEC-203 already noted "`--privileged` cannot
  mount sysfs in the sandbox's user namespace".
- **Root cause.** The holder mounts the engine's sysfs (`<state>/sys`, the engine's `/sys` through
  `--ro-bind`) with `MS_RDONLY` (`docker_front.rs`, `prepare_engine`). It is the first mount of the
  sandbox network's sysfs, so its **superblock** is read-only. A new sysfs in a user namespace needs
  an existing sysfs that is fully visible and no less permissive (`mount_too_revealing` →
  `mnt_already_visible`). The kernel counts a read-only superblock as `MNT_LOCK_READONLY` ("Don't
  miss readonly hidden in the superblock flags"), so only read-only sysfs mounts pass. An ordinary
  container asks for `ro` and starts. A privileged one asks for read-write (Docker clears `ro` on
  `/sys`) and gets `EPERM`.
- **Probes (task #667, in a container with `CAP_SYS_ADMIN` in a fresh network namespace, with a
  read-only-superblock sysfs as the only one visible).** A read-only sysfs mounts and a read-write
  one is refused. A sysfs mounted that way also inherits the lock, so `remount,rw` is refused too.
- **A sysfs superblock cannot be remounted read-write from the sandbox.** A plain `MS_REMOUNT` of
  even a fresh read-write sysfs gets `EPERM` in the guest. sysfs is a "global" file system
  (`fc->global`), so its superblock belongs to the initial user namespace. An earlier read-only
  mount must therefore be replaced, not remounted (probe: the guest, as the service user).
- **Not the cause.** runc has no EPERM fallback for sysfs in any version from 1.1.15 to 1.5.3
  (only cgroup2 falls back), so no fallback went missing. The engine's `--ro-bind` is not it
  either: a mount-level read-only flag that bwrap sets in the sandbox's own user namespace is not
  locked, and the kernel checks only locked flags and the superblock.
- **Why the tests missed it.** The only test that starts a privileged container is the opt-in
  host-level `isolation_docker`. Yulius CI and task sandboxes cannot run it, because their seccomp
  filter refuses the holder's namespaces. It was first run on a real host by task #636 (issue
  #1765).
- **What else the cause breaks.** Every container that needs a read-write sysfs: `--privileged`
  (Docker-in-Docker, kind, systemd in a container, `--privileged` CI jobs).

## Requirements

- PSY-001: A `--privileged` container in a sandbox's engine starts. The engine's sysfs has a
  read-write superblock, so runc may mount a read-write sysfs for it.
- PSY-002: The engine's sysfs stays read-only at every place it is mounted. The holder's mount
  point is made read-only with a bind remount, and the engine sees it through `--ro-bind`. An
  ordinary container still gets a read-only `/sys`.
- PSY-003: Each engine start replaces the holder's sysfs (unmount with `MNT_DETACH`, then mount
  fresh). A holder whose sysfs an earlier version mounted with a read-only superblock gets a
  read-write one at its next engine start, with no holder restart.
- PSY-004: If the kernel refuses a read-write sysfs, the engine still starts with the read-only
  sysfs as before. If an earlier sysfs cannot be unmounted, it is kept. Either way the front's log
  (`docker-front.log`) says that privileged containers cannot (or may not) mount sysfs, and why.
- PSY-005: `isolation_docker` passes on Ubuntu 26.04. It also checks the privileged container's
  writable `/sys`, a host-root-owned file in it that stays unwritable, an ordinary container's
  read-only `/sys`, a privileged container after an engine restart, and no sysfs warning in
  `docker-front.log`.

## Plan

- [x] Root cause reproduced on an Ubuntu 26.04 guest and in a production sandbox
- [x] Unit test of the engine's sysfs mounts, failing first
- [x] The holder mounts the engine's sysfs read-write behind a read-only mount point
- [x] isolation_docker passes on the Ubuntu 26.04 guest, with an upgraded holder too
- [x] ADR-0484, ADR-0151 and changes say why the superblock is read-write
- [x] Independent review approved

## Acceptance criteria

- On an Ubuntu 26.04 guest prepared by `yulius host setup`, `isolation::isolation_docker` passes
  as the service user in a delegated transient unit, with `TMPDIR` = `YULIUS_TEST_TMP`. With dev's
  code it fails at the `--privileged` step (recorded in Evidence).
- In the privileged container: no host ids, `userns-refused`, not `cgroup-wide`, `/sys` read-write,
  and the host's KSM switch (owner 65534) refuses a write. An ordinary container's `/sys` is `ro`.
- After the engine is killed, its next start replaces the sysfs with no warning, and a privileged
  container starts again. With a read-only-superblock sysfs in place (an earlier version), the
  replacement gives a read-write superblock (kernel probe as the service user).
- Unit tests in `yulius-sandbox` cover the calls: a fresh mount, the replacement of an earlier
  one, the fallback when the kernel refuses read-write or the unmount, and the failures that stop
  the start.

## Test plan

- Unit (`crates/yulius-sandbox/src/docker_front.rs`, `sysfs_tests`): `engine_sysfs` runs on
  recorded calls. A fresh sysfs is mounted read-write, then its mount point made read-only. An
  earlier one is detached first. An `EPERM` on the read-write mount falls back to a read-only one,
  and a refused unmount keeps the earlier mount; both return the warning. No sysfs at all, or no
  read-only mount point, stops the start. The tests fail before the fix, which mounts `MS_RDONLY`
  and never replaces a mount.
- Host-level (opt-in, Linux): `isolation::isolation_docker` on an Ubuntu 26.04 QEMU guest, before
  and after the fix, with the checks of PSY-005 added. Mutation: an unmount that always fails must
  fail the front-log check.
- Upgrade: a kernel probe on the guest as the service user mirrors the holder and the engine (own
  user and network namespace, then a bwrap root whose only sysfs is the holder's). It covers the
  old read-only superblock, a fresh mount, and a replaced old mount.
- Whole test binary of `yulius-sandbox`; `isolation::` compiles in the `yulius` main binary.

## Decisions

- **Superblock read-write, mount points read-only** ([ADR-0484](../../docs/decisions/0484-the-engine-s-sysfs-superblock-is-read-write-behind-read-only-mounts.md)).
  A privileged container then gets a read-write sysfs of its own network, as on any Docker host,
  still inside the sandbox's user namespace. Files owned by the host's root show as uid 65534 and
  refuse writes (checked on the guest, in the test). Writable are only the files the sandbox's root
  owns, its own network's device attributes, which it already controls with `CAP_NET_ADMIN`. The
  first version of this spec also argued that the sandbox's root could remount the superblock
  anyway. The guest disproved that (see Context), so the argument rests on file ownership alone.
- **Replace, not remount.** Each engine start detaches the earlier sysfs and mounts a fresh one,
  because the superblock cannot be remounted read-write from the sandbox. An outdated front is
  replaced once quiet (`replace_outdated_front`), so running sandboxes get it after an update.
- Rejected: recording privileged containers as a limit (Docker-in-Docker, kind and systemd need
  them), and giving the engine the host's `/sys` (it carries the host's cgroup tree; ADR-0151).
- The fallback (PSY-004) keeps the engine working on a host whose own sysfs is read-only, such as a
  server in a container. Without it, such a host would lose Docker entirely, not just privileged
  containers.

## Evidence

- **Reproduction on dev `e61c2eb7e`.** A fresh Ubuntu 26.04.1 QEMU guest (kernel 7.0.0-43,
  bubblewrap 0.11.1, Docker 29.10.1) was prepared by `yulius host setup --data-dir /srv/yd
  --no-smoke`. `isolation::isolation_docker` ran as `yulius` in `systemd-run -p Delegate=yes -p
  DelegateSubgroup=server`, with `TMPDIR` = `YULIUS_TEST_TMP`. It fails at the `--privileged`
  step: `mount src=sysfs, dst=/sys, … flags=MS_NOSUID|MS_NODEV|MS_NOEXEC: operation not
  permitted`. The same error comes from `docker run --rm --privileged busybox true` in task #667's
  own sandbox on the production host (Docker 29.10.0, runc 1.5.3).
- **Unit tests first.** `docker_front::sysfs_tests` (4 tests) failed on the old sequence (commit
  `7adc91394`: `left: [Mount(MS_RDONLY | …)]`) and pass after the fix. `scripts/cargo nextest run -p
  yulius-sandbox`: 302 passed, 2 skipped. Clippy `-p yulius-sandbox -p yulius --all-targets -D
  warnings`, `cargo doc -p yulius-sandbox` and `scripts/dev quick` are clean.
- **The fix on the guest.** `isolation::isolation_docker` passed: 1 passed in 96.6 s. Its output:
  `sys-writable`, `owner=65534`, `host-file-refused`; an ordinary container shows `sys-read-only`;
  after `cgroup.kill` of the engine a privileged container started again, and `docker-front.log`
  has no sysfs warning.
- **Mutation.** An unmount that always fails fails the test at the front-log assertion (line
  1263), and `docker-front.log` holds the warning "the engine keeps an earlier sysfs, so privileged
  containers may not mount sysfs".
- **Kernel probe as the service user** (`target/evidence-667/sysfs-probe2.sh`). The holder-like
  user and network namespace, then a bwrap root whose only sysfs is the holder's:

  | Holder's sysfs | Read-write sysfs in a fresh network | Host KSM switch |
  | --- | --- | --- |
  | old read-only superblock | refused | n/a |
  | fresh | mounted | refused, owner 65534 |
  | old one detached, then fresh | mounted | refused, owner 65534 |

  A plain `MS_REMOUNT` of a sysfs superblock gets `EPERM`.
- **Review.** `yulius-reviewer` (Fable 5.2) approved `7d498f19a` with no blocker, major or minor
  finding, and four nits, answered on PR #1864:
  - a reused live superblock after a successful read-write mount goes unreported (no realistic
    trigger: the engine's PID namespace dies with its front's child before the next start);
  - the detach comes before the new mount;
  - the test matches the per-mount flag;
  - two doc wordings, fixed.
- **Yulius CI** at `7d498f19a`: quality, lint, macos, docs, deps and file-contracts passed.
  Security is skipped, because Vidoc is turned off for this project (not run, not passed).
- **Not tested:**
  - Yulius CI and task sandboxes cannot run the host-level test, so it ran on the guest only.
  - The upgrade from a running older holder was proven at kernel level and through the engine
    restart, not with an earlier build's front.
  - `isolation::isolation_docker_live` fails on a stale `checks.len() == 8` (the smoke has 17
    checks, all pass). That predates this change (#602) and is reported on #1765.
