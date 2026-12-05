#!/bin/sh
# Production CD's release signature (SPEC-700, ADR-0488): scripts/cd/release_signature.sh <action>
#
#   sign      [cd.prod] deploy, after the promotion: signs $YULIUS_CD_SHA (main's new head) and
#             pushes the tag yulius-signature/<commit>; a tag that already verifies is kept, any
#             other is replaced.
#   rollback  [cd.prod] rollback: the same for $YULIUS_CD_RELEASE_SHA. A rollback does not move
#             main (instances keep what they run), so the one thing to make true is that the
#             release returned to is signed too.
#   verify    after either: whether the tag GitHub serves now verifies with the keys this release
#             pins.
#
# Best effort: signing never fails a run. Whatever stops it (secrets not given, the signer not
# building or failing, GitHub unreachable, a refused push, a tag that does not verify, the time
# bound) ends in a WARNING that the release is unsigned, and the script exits 0: the promotion
# stands and instances install the release with their own "unsigned" warning. Only a usage error
# (the table naming no action) exits 2.
#
# What Yulius gives the run: YULIUS_CD_SHA (the commit whose files run here), YULIUS_CD_CACHE,
# YULIUS_CD_ROLLBACK and YULIUS_CD_RELEASE_SHA (rollbacks), and, once the owner allows them for
# production deploys, the production secrets
#   RELEASE_SIGNING_KEY     the hybrid release key (one line; never printed, given to the signer only)
#   RELEASE_TAG_DEPLOY_KEY  an SSH key that may push to Quartio-Studio/yulius (loaded into an agent)
# GitHub's host keys are pinned in scripts/cd/github_known_hosts. The signer,
# yulius-release-signature, is built from these files (deploy/build/Dockerfile) once per commit
# and kept in the CD cache: its pinned keys are the ones this release trusts.
set -eu
. "$(dirname "$0")/lib.sh"

usage() {
  echo "usage: $0 sign|verify|rollback" >&2
  exit 2
}

# The commit an action is about.
commit_of() {
  case "$1" in
    sign) echo "${YULIUS_CD_SHA:-}" ;;
    rollback) echo "${YULIUS_CD_RELEASE_SHA:-}" ;;
    verify)
      if [ "${YULIUS_CD_ROLLBACK:-}" = 1 ]; then echo "${YULIUS_CD_RELEASE_SHA:-}"; else echo "${YULIUS_CD_SHA:-}"; fi
      ;;
  esac
}

if [ "${1:-}" != --inner ]; then
  [ $# -eq 1 ] || usage
  case "$1" in sign | verify | rollback) ;; *) usage ;; esac
  # Signing, then verifying, each within its bound: the run's own limit is 30 minutes, and a
  # first build of the signer takes a few.
  if [ "$1" = verify ]; then limit=300; else limit=1200; fi
  limit="${RELEASE_SIGNATURE_TIMEOUT:-$limit}"
  rc=0
  if command -v timeout >/dev/null 2>&1; then
    timeout -k 30 "$limit" sh "$0" --inner "$1" || rc=$?
  else
    sh "$0" --inner "$1" || rc=$?
  fi
  [ "$rc" -ne 0 ] || exit 0
  commit="$(commit_of "$1")"
  if [ "$rc" -eq 124 ] || [ "$rc" -eq 137 ]; then why="it took longer than $limit s"; else why="see the line above"; fi
  echo "cd: WARNING: release ${commit:-?} is unsigned ($1 did not complete: $why). The run goes on: instances install it with an \"unsigned\" warning; docs/operations.md, \"Release signatures\"" >&2
  exit 0
fi
shift
action="$1"
commit="$(commit_of "$action")"

remote_url="git@github.com:Quartio-Studio/yulius.git"
host_alias="github.com"
known_hosts="$cd_dir/github_known_hosts"
bin="yulius-release-signature"

if [ "$action" = rollback ] || [ "${YULIUS_CD_ROLLBACK:-}" = 1 ]; then
  [ -n "$commit" ] || die "YULIUS_CD_RELEASE_SHA is not set: Yulius names the release a rollback returns to"
fi
scripts="${YULIUS_CD_SHA:-}"
for id in "$commit" "$scripts"; do
  valid_release "$id" && [ "${#id}" -eq 40 ] || die "not a full commit id: '$id'"
done
cache="${YULIUS_CD_CACHE:-}"
[ -n "$cache" ] || die "YULIUS_CD_CACHE is not set: this script is run by Yulius's production CD"
case "$known_hosts" in *"'"*) die "the scripts' path holds a quote" ;; esac

# The secrets: the deploy key always, the signing key to sign.
deploy_key="${RELEASE_TAG_DEPLOY_KEY:-}"
signing_key="${RELEASE_SIGNING_KEY:-}"
unset RELEASE_TAG_DEPLOY_KEY RELEASE_SIGNING_KEY
missing=""
[ -n "$deploy_key" ] || missing="RELEASE_TAG_DEPLOY_KEY"
if [ "$action" != verify ] && [ -z "$signing_key" ]; then missing="RELEASE_SIGNING_KEY $missing"; fi
[ -z "$missing" ] ||
  die "not signed: this run was not given $(echo $missing): the owner allows them for production deploys on the Secrets page and [cd.prod] names them (docs/operations.md, \"Release signatures\")"

need git ssh ssh-agent ssh-add awk timeout
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0
tag="yulius-signature/$commit"
mkdir -p "$cache"
git_dir="$cache/release.git"
[ -f "$git_dir/HEAD" ] || git init -q --bare "$git_dir" || die "cannot make $git_dir"
work="$(mktemp -d "$cache/run.XXXXXX")"

cleanup() {
  ssh_stop
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' HUP INT TERM

# The deploy key in an agent of this run's own (lib.sh's ssh_stop stops it).
unset SSH_AGENT_PID SSH_AUTH_SOCK
agent_dir="$(mktemp -d /tmp/yulius-cd.XXXXXX)"
ssh-agent -a "$agent_dir/agent" -s >"$agent_dir/env" || die "ssh-agent does not start"
. "$agent_dir/env" >/dev/null
printf '%s\n' "$deploy_key" | awk '{ gsub(/\\n/, "\n"); print }' | ssh-add -q -t 7200 - 2>/dev/null ||
  die "RELEASE_TAG_DEPLOY_KEY is not a private key ssh-add loads"
deploy_key=""
kex="$(kex_list)"
ssh_cmd="ssh -F /dev/null -o BatchMode=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile='$known_hosts' -o GlobalKnownHostsFile=/dev/null -o ConnectTimeout=20 -o ServerAliveInterval=15 -o ServerAliveCountMax=8 -o LogLevel=ERROR"
[ -z "$kex" ] || ssh_cmd="$ssh_cmd -o KexAlgorithms=$kex"
export GIT_SSH_COMMAND="$ssh_cmd"
if [ -n "$kex" ]; then first="${kex%%,*} first"; else first="the local ssh's defaults"; fi
say "GitHub's host keys pinned (scripts/cd/github_known_hosts); key exchange: $first"

g() { git --git-dir="$git_dir" "$@"; }
# Network steps end within 5 minutes.
gn() { timeout 300 git --git-dir="$git_dir" "$@"; }

# signer: the tool built from these files, kept per commit; older ones are removed.
signer() {
  dir="$cache/signer/$scripts"
  signer_bin="$dir/$bin"
  if [ ! -x "$signer_bin" ]; then
    need docker
    toolchain="$(sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' "$repo/rust-toolchain.toml")"
    [ -n "$toolchain" ] || die "no channel in rust-toolchain.toml"
    mkdir -p "$cache/signer"
    out="$cache/signer/.build-$scripts"
    rm -rf "$out"
    say "building $bin at $scripts with Rust $toolchain (deploy/build/Dockerfile)"
    DOCKER_BUILDKIT=1 docker build --progress=plain -f "$repo/deploy/build/Dockerfile" \
      --build-arg "RUST_TOOLCHAIN=$toolchain" --build-arg "YULIUS_BUILD_COMMIT=$scripts" \
      --build-arg "YULIUS_PACKAGE=yulius-signing" --build-arg "YULIUS_BIN=$bin" \
      --output "type=local,dest=$out" "$repo" || die "the signer does not build"
    "$out/$bin" --help >/dev/null 2>&1 || die "the signer built does not run here"
    rm -rf "$dir"
    mv "$out" "$dir"
  fi
  for old in "$cache/signer"/*; do
    [ "$old" = "$dir" ] || rm -rf "$old"
  done
}

# listing: the remote's tag ($listed, empty when absent) and the commit it peels to ($peeled).
listing() {
  out="$(gn ls-remote "$remote_url" "refs/tags/$tag" "refs/tags/$tag^{}")" ||
    die "cannot list $tag on GitHub: see the lines above"
  listed="$(printf '%s\n' "$out" | awk -v n="refs/tags/$tag" '$2 == n { print $1 }')"
  peeled="$(printf '%s\n' "$out" | awk -v n="refs/tags/$tag^{}" '$2 == n { print $1 }')"
}

# fetch_tag: the listed tag object, by its id, as the local tag.
fetch_tag() {
  gn fetch -q --no-tags --depth=1 "$remote_url" "+$listed:refs/tags/$tag" ||
    die "cannot fetch $tag ($listed) from GitHub"
}

# check: the local tag verifies with the pinned keys (the tool's verdict on standard output).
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
  fetch_tag
  if check; then return 0; fi
  why="$(printf '%s' "$verdict" | tr -d '\000-\037' | cut -c1-300)"
  return 1
}

signer
gn fetch -q --no-tags --depth=1 "$remote_url" "$commit" || die "GitHub does not serve commit $commit"
g cat-file -e "$commit^{commit}" 2>/dev/null || die "commit $commit did not arrive"

if [ "$action" = verify ]; then
  remote_verdict || die "the signature of $commit does not verify: $why"
  say "verified: the signature tag of $commit on GitHub (${verdict:-verified})"
  exit 0
fi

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
gn push -q "$remote_url" "--force-with-lease=refs/tags/$tag:$old" "refs/tags/$tag:refs/tags/$tag" ||
  die "cannot push $tag to GitHub: does RELEASE_TAG_DEPLOY_KEY have write access?"
remote_verdict || die "pushed, but the tag GitHub serves does not verify: $why"
say "signed: $tag pushed and verified on GitHub"
