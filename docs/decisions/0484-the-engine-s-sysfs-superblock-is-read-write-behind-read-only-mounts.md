# 0484. The engine's sysfs superblock is read-write, behind read-only mounts

## Status

Accepted for [SPEC-683](../../.ai/specs/SPEC-683-a-privileged-container-mounts-sysfs-in-a-sandbox-s.md)
(issue #1765). Amends [0151](0151-a-sandbox-runs-its-own-docker-engine-under-an-engine-seccomp-profile.md):
its "fresh read-only sysfs" becomes a read-only mount of a sysfs whose superblock is read-write.

## Context

`runc` mounts a new sysfs for every container. In a user namespace the kernel allows this only
where a sysfs is already fully visible and no less permissive (`mount_too_revealing`,
`mnt_already_visible`). It counts a read-only *superblock* as locked read-only.

The holder mounted the engine's sysfs with `MS_RDONLY`. That was the first mount of the sandbox
network's sysfs, so its superblock was read-only. Ordinary containers ask for a read-only sysfs and
started. A `--privileged` container asks for a read-write one (Docker clears `ro` on `/sys`) and
failed with `error mounting "sysfs" to rootfs at "/sys": … operation not permitted`. It failed in
every sandbox, on the production host and on a fresh Ubuntu 26.04 host alike.

A sysfs superblock belongs to the initial user namespace (`fc->global`), so nothing in the sandbox
can remount it read-write afterwards: the choice is made at the first mount.

## Decision

Before each engine start, the Docker front (in the holder's namespaces) unmounts an earlier
sysfs at `<state>/sys` (`MNT_DETACH`). It mounts a new sysfs of the sandbox's network
**read-write**, with `nosuid,nodev,noexec`, then makes that mount point read-only with a bind
remount. The engine still sees it read-only through `--ro-bind`, and ordinary containers still get
a read-only `/sys`. Only the superblock is read-write, so `runc` may mount a privileged container's
own sysfs read-write.

If the kernel refuses a read-write sysfs (a holder that sees only a locked read-only sysfs, as in a
server run inside a container), the front mounts the read-only one as before. `docker-front.log`
then says that privileged containers cannot mount sysfs. If the earlier mount cannot be unmounted,
it is kept, and the log says so.

## Alternatives

- **Record privileged containers as a limit of sandboxes.** Rejected: Docker-in-Docker, kind,
  systemd in a container and `--privileged` CI jobs need them, and the cost of allowing them is
  bounded (below).
- **Give the engine the host's `/sys`.** Rejected, as in ADR-0151: it carries the host's cgroup
  tree, whose sandbox groups the service user owns.
- **Bind the engine's `/sys` read-write.** Rejected as needless: the kernel checks only the
  superblock and locked flags, so read-only mount points cost nothing and keep ADR-0151's view.

## Consequences

- A privileged container's `/sys` is read-write, as on any Docker host. It is the sysfs of the
  container's own network, still inside the sandbox's user namespace. Files owned by the host's
  root show as uid 65534 there and refuse writes (`isolation_docker` writes KSM's switch back with
  its own value and is refused). Writable are only files the sandbox's root owns, the attributes of
  its own network's devices, which it already controls with `CAP_NET_ADMIN`. With
  `--network host` the container gets the sandbox network's sysfs read-write, with the same bound.
- Each engine start replaces the holder's sysfs. A holder that an earlier version prepared gets
  the read-write superblock once its outdated front has been replaced and the engine starts again.
  No holder restart is needed.
- `isolation_docker` checks the privileged container's writable `/sys`, a host file in it that
  stays unwritable, an ordinary container's read-only `/sys`, a privileged container after an
  engine restart, and that `docker-front.log` carries no sysfs warning.
