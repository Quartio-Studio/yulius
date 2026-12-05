#!/bin/sh
# Production CD's release signature (SPEC-700, ADR-0488): scripts/cd/release_signature.sh sign
#
# [cd.prod]'s verify, after the promotion: signs $YULIUS_CD_SHA (main's new head), pushes the tag
# yulius-signature/<commit> to GitHub and reads it back. A tag that already verifies is kept; any
# other tag of that name is replaced, only over what was listed (--force-with-lease).
#
# Best effort: signing never fails a run. Whatever stops it (secrets not given, the signer not
# building or failing, GitHub unreachable, a refused push, a tag that does not verify, the time
# bound) ends in a WARNING that the release has no confirmed signature, and the script exits 0:
# the promotion stands and instances install the release with their own "unsigned" warning. Only
# a usage error exits 2.
#
# What Yulius gives the run: YULIUS_CD_SHA (the promoted commit, whose files run here),
# YULIUS_CD_CACHE, and, once production runs get them, the production secrets
#   RELEASE_SIGNING_KEY     the hybrid release key (one line; never printed, given to the signer only)
#   RELEASE_TAG_DEPLOY_KEY  an SSH key that may push to Quartio-Studio/yulius (loaded into an agent)
# GitHub's host keys are pinned in scripts/cd/github_known_hosts. The signer,
# yulius-release-signature, is built from these files (deploy/build/Dockerfile) once per commit
# and kept in the CD cache: its pinned keys are the ones this release trusts.
#
# Bounds: the whole signing RELEASE_SIGNATURE_TIMEOUT (default 1200 s, of the run's 30 minutes),
# killed RELEASE_SIGNATURE_KILL_AFTER s later (30) with every process of its group; each
# connection to GitHub RELEASE_SIGNATURE_STEP_TIMEOUT (300). Tests shorten them; production names
# no variable.
set -eu
. "$(dirname "$0")/lib.sh"

usage() {
  echo "usage: $0 sign" >&2
  exit 2
}

if [ "${1:-}" != --inner ]; then
  [ $# -eq 1 ] && [ "$1" = sign ] || usage
  limit="${RELEASE_SIGNATURE_TIMEOUT:-1200}"
  kill_after="${RELEASE_SIGNATURE_KILL_AFTER:-30}"
  rc=0
  # timeout runs the signing in a process group of its own and signals the whole group: every
  # git, ssh, agent and docker client below stays in it.
  if command -v timeout >/dev/null 2>&1; then
    timeout -k "$kill_after" "$limit" sh "$0" --inner || rc=$?
  else
    sh "$0" --inner || rc=$?
  fi
  [ "$rc" -ne 0 ] || exit 0
  case "$rc" in
    124 | 137) why="it took longer than $limit s" ;;
    *) why="see the line above" ;;
  esac
  rest="The run goes on: instances install it with an \"unsigned\" warning"
  rest="$rest; docs/operations.md, \"Release signatures\""
  echo "cd: WARNING: release ${YULIUS_CD_SHA:-?} has no confirmed signature (signing did not complete: $why). $rest" >&2
  exit 0
fi

remote_url="git@github.com:Quartio-Studio/yulius.git"
host_alias="github.com"
known_hosts="$cd_dir/github_known_hosts"
bin="yulius-release-signature"
step_limit="${RELEASE_SIGNATURE_STEP_TIMEOUT:-300}"

# The secrets, out of the environment of everything this script starts.
deploy_key="${RELEASE_TAG_DEPLOY_KEY:-}"
signing_key="${RELEASE_SIGNING_KEY:-}"
unset RELEASE_TAG_DEPLOY_KEY RELEASE_SIGNING_KEY

commit="${YULIUS_CD_SHA:-}"
valid_release "$commit" && [ "${#commit}" -eq 40 ] || die "not a full commit id: '$commit'"
cache="${YULIUS_CD_CACHE:-}"
[ -n "$cache" ] || die "YULIUS_CD_CACHE is not set: this script is run by Yulius's production CD"
case "$known_hosts" in *"'"*) die "the scripts' path holds a quote" ;; esac
case "$step_limit" in
  '' | *[!0-9]*) die "RELEASE_SIGNATURE_STEP_TIMEOUT is not a number of seconds" ;;
esac
missing=""
[ -n "$signing_key" ] || missing="RELEASE_SIGNING_KEY"
[ -n "$deploy_key" ] || missing="$missing RELEASE_TAG_DEPLOY_KEY"
[ -z "$missing" ] ||
  die "not signed: this run was not given $(echo $missing) (docs/operations.md, \"Release signatures\")"

need git ssh ssh-agent ssh-add awk timeout
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0
tag="yulius-signature/$commit"
mkdir -p "$cache/signer"
# One run at a time per environment: what an earlier, killed run left is stale.
for stale in "$cache"/run.*; do
  [ ! -e "$stale" ] || rm -rf "$stale"
done
work="$(mktemp -d "$cache/run.XXXXXX")"
agent_pid=""
agent_dir=""

cleanup() {
  if [ -n "$agent_pid" ]; then
    kill "$agent_pid" 2>/dev/null || true
    wait "$agent_pid" 2>/dev/null || true
  fi
  rm -rf "$work" "${agent_dir:-/nonexistent}"
}
trap cleanup EXIT
trap 'exit 130' HUP INT TERM

# A repository of this run's own: nothing a killed run left (a lock, a half-written object) can
# stop the next one.
git_dir="$work/repo.git"
git init -q --bare "$git_dir" || die "cannot make $git_dir"
g() { git --git-dir="$git_dir" "$@"; }

# The signer built from these files, kept per commit; older ones are removed.
dir="$cache/signer/$commit"
signer_bin="$dir/$bin"
if [ ! -x "$signer_bin" ]; then
  need docker
  toolchain="$(sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' "$repo/rust-toolchain.toml")"
  [ -n "$toolchain" ] || die "no channel in rust-toolchain.toml"
  out="$work/signer"
  say "building $bin at $commit with Rust $toolchain (deploy/build/Dockerfile)"
  DOCKER_BUILDKIT=1 docker build --progress=plain -f "$repo/deploy/build/Dockerfile" \
    --build-arg "RUST_TOOLCHAIN=$toolchain" --build-arg "YULIUS_BUILD_COMMIT=$commit" \
    --build-arg "YULIUS_PACKAGE=yulius-signing" --build-arg "YULIUS_BIN=$bin" \
    --output "type=local,dest=$out" "$repo" || die "the signer does not build"
  "$out/$bin" --help >/dev/null 2>&1 || die "the signer built does not run here"
  rm -rf "$dir"
  mv "$out" "$dir"
fi
for old in "$cache/signer"/* "$cache/signer"/.[!.]*; do
  [ ! -e "$old" ] || [ "$old" = "$dir" ] || rm -rf "$old"
done

# The deploy key in an agent of this run's own, in the foreground: a member of the group the bound
# kills, never left holding the key. A short path: a socket's may not exceed about 100 bytes.
agent_dir="$(mktemp -d "${TMPDIR:-/tmp}/yulius-cd.XXXXXX")"
ssh-agent -D -a "$agent_dir/agent" >/dev/null 2>&1 &
agent_pid=$!
export SSH_AUTH_SOCK="$agent_dir/agent"
tries=0
while [ ! -S "$SSH_AUTH_SOCK" ]; do
  kill -0 "$agent_pid" 2>/dev/null || die "ssh-agent does not start"
  tries=$((tries + 1))
  [ "$tries" -le 100 ] || die "ssh-agent does not start"
  sleep 0.1
done
printf '%s\n' "$deploy_key" | awk '{ gsub(/\\n/, "\n"); print }' | ssh-add -q -t 3600 - 2>/dev/null ||
  die "RELEASE_TAG_DEPLOY_KEY is not a private key ssh-add loads"
deploy_key=""
kex="$(kex_list)"
ssh_cmd="timeout --foreground -k 5 $step_limit"
ssh_cmd="$ssh_cmd ssh -F /dev/null -o BatchMode=yes -o StrictHostKeyChecking=yes"
ssh_cmd="$ssh_cmd -o UserKnownHostsFile='$known_hosts' -o GlobalKnownHostsFile=/dev/null"
ssh_cmd="$ssh_cmd -o ConnectTimeout=20 -o ServerAliveInterval=15 -o ServerAliveCountMax=8 -o LogLevel=ERROR"
[ -z "$kex" ] || ssh_cmd="$ssh_cmd -o KexAlgorithms=$kex"
# Each connection within the step's bound, the ssh itself (it may not end when git does); in the
# foreground, so it stays in the group the whole signing's bound kills.
export GIT_SSH_COMMAND="$ssh_cmd" GIT_SSH_VARIANT=ssh
if [ -n "$kex" ]; then first="${kex%%,*} first"; else first="the local ssh's defaults"; fi
say "GitHub's host keys pinned (scripts/cd/github_known_hosts); key exchange: $first"

# listing: the remote's tag ($listed, empty when absent) and the commit it peels to ($peeled).
listing() {
  out="$(g ls-remote "$remote_url" "refs/tags/$tag" "refs/tags/$tag^{}")" ||
    die "cannot list $tag on GitHub: see the lines above"
  listed="$(printf '%s\n' "$out" | awk -v n="refs/tags/$tag" '$2 == n { print $1 }')"
  peeled="$(printf '%s\n' "$out" | awk -v n="refs/tags/$tag^{}" '$2 == n { print $1 }')"
}

# check: the local tag verifies with the pinned keys (the tool's verdict in $verdict).
check() {
  verdict="$("$signer_bin" verify --repo "$git_dir" --commit "$commit" 2>&1)" && return 0
  return 1
}

# remote_verdict: 0 when the tag GitHub serves now verifies; $why says what it is otherwise.
remote_verdict() {
  g update-ref -d "refs/tags/$tag" 2>/dev/null || true
  listing
  if [ -z "$listed" ]; then
    why="no signature tag on GitHub"
    return 1
  fi
  if [ "$peeled" != "$commit" ]; then
    why="the tag is not an annotated tag of $commit"
    return 1
  fi
  g fetch -q --no-tags --depth=1 "$remote_url" "+$listed:refs/tags/$tag" ||
    die "cannot fetch $tag ($listed) from GitHub"
  if check; then return 0; fi
  why="$(printf '%s' "$verdict" | tr -d '\000-\037' | cut -c1-300)"
  return 1
}

g fetch -q --no-tags --depth=1 "$remote_url" "$commit" || die "GitHub does not serve commit $commit"
g cat-file -e "$commit^{commit}" 2>/dev/null || die "commit $commit did not arrive"

if remote_verdict; then
  say "already signed: $tag verifies (${verdict:-verified}); kept"
  exit 0
fi
old="$listed"
[ -z "$old" ] || say "replacing $tag on GitHub: $why"

RELEASE_SIGNING_KEY="$signing_key" "$signer_bin" sign --repo "$git_dir" --commit "$commit" >"$work/message" ||
  die "the signer did not sign $commit"
signing_key=""
g -c user.name="Yulius production CD" -c user.email="release-signing@yulius.invalid" \
  tag -f -a --cleanup=verbatim -F "$work/message" "$tag" "$commit" >/dev/null || die "cannot make the tag"
check || die "the new signature does not verify with the keys this release pins ($verdict): RELEASE_SIGNING_KEY must be the key of crates/yulius-signing/release-keys; nothing was pushed"
# Only over what was listed: a tag changed since is not overwritten.
g push -q "$remote_url" "--force-with-lease=refs/tags/$tag:$old" "refs/tags/$tag:refs/tags/$tag" ||
  die "cannot push $tag to GitHub: does RELEASE_TAG_DEPLOY_KEY have write access, and did the tag change meanwhile?"
remote_verdict || die "pushed, but the tag GitHub serves does not verify: $why"
say "signed: $tag pushed and verified on GitHub"
