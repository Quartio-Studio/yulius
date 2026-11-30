---
yulius-task: 2152bdf7-471b-4e4f-b3da-982d7e19d584
status: in-progress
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
- PSY-003: A holder whose sysfs an earlier version mounted with a read-only superblock gets a
  read-write superblock at its next engine start, with no holder restart.
- PSY-004: If the kernel refuses a read-write sysfs or remount, the engine still starts with the
  read-only sysfs as before. The front's log (`docker-front.log`) then says that privileged
  containers cannot mount sysfs, and why.
- PSY-005: `isolation_docker` passes on Ubuntu 26.04. It also checks that an ordinary container's
  `/sys` is read-only.

## Plan

- [x] Root cause reproduced on an Ubuntu 26.04 guest and in a production sandbox
- [ ] Unit test of the engine's sysfs mounts, failing first
- [ ] The holder mounts the engine's sysfs read-write behind a read-only mount point
- [ ] isolation_docker passes on the Ubuntu 26.04 guest, with an upgraded holder too
- [ ] ADR-0484, ADR-0151 and changes say why the superblock is read-write
- [ ] Independent review approved

## Acceptance criteria

- On an Ubuntu 26.04 guest prepared by `yulius host setup`, `isolation::isolation_docker` passes
  as the service user in a delegated transient unit, with `TMPDIR` = `YULIUS_TEST_TMP`. With dev's
  code it fails at the `--privileged` step (recorded in Evidence).
- In the privileged container: no host ids, `userns-refused`, not `cgroup-wide`. An ordinary
  container's `/sys` is mounted `ro`.
- A holder that already holds a read-only-superblock sysfs serves a privileged container after the
  engine restarts.
- Unit tests in `yulius-sandbox` cover the mount sequence: a fresh mount, an earlier holder's
  mount, and the fallback when the kernel refuses read-write.

## Test plan

- Unit (`crates/yulius-sandbox/src/docker_front.rs`): `engine_sysfs` runs on a recorded mount
  function. A fresh mount is read-write, then the mount point is made read-only. An existing mount
  is remounted read-write, then made read-only. An `EPERM` on the read-write step falls back to
  today's read-only mount (fresh) or leaves the existing one alone, and returns the warning. It
  fails before the fix, which mounts `MS_RDONLY` first.
- Host-level (opt-in, Linux): `isolation::isolation_docker` on an Ubuntu 26.04 QEMU guest, before
  and after the fix. The ordinary-container `ro` check is added to it.
- Upgrade: on the guest, a holder of dev's build serves a sandbox, then the new build's front
  restarts its engine and a privileged container starts.
- Whole test binary of `yulius-sandbox`; `isolation::` compiles in the `yulius` main binary.

## Decisions

- **Superblock read-write, mount points read-only** ([ADR-0484](../../docs/decisions/0484-the-engine-s-sysfs-superblock-is-read-write-behind-read-only-mounts.md)).
  The sandbox's root owns the superblock: a network namespace's sysfs belongs to that network's
  user namespace. Root of the sandbox could therefore already remount it read-write from the
  engine, whose binds are unlocked (ADR-0151). So the change gives no new power. Host-root-owned
  sysfs files stay unwritable, and the net-device files the sandbox's root owns describe its own
  network, which it already controls with `CAP_NET_ADMIN`.
- Rejected: recording privileged containers as a limit (Docker-in-Docker, kind and systemd need
  them), and giving the engine the host's `/sys` (it carries the host's cgroup tree; ADR-0151).
- The fallback (PSY-004) keeps the engine working on a host whose own sysfs is read-only, such as a
  server in a container. Without it, such a host would lose Docker entirely, not just privileged
  containers.
