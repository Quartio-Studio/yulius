#!/bin/bash
# SPEC-693 spanning fixture: disposable sandboxes keep their egress while the instance's proxy is
# updated from the release before the change to the release with it, rolled back and updated
# again. No staging, GitHub or credentials: a controlled endpoint (span-upstream.py), each
# release's own proxy (span-build.sh), and sandboxes as node:24-bookworm containers on the host
# network with the environment their launch gave them (span-sandbox.sh).
#   $1 old proxy binary (1d8eb8c), $2 new proxy binary (625179d), $3 a new or empty work directory.
#   PHASE seconds per phase (default 30). Writes $3/phases.log, $3/{A,B}/*.log, $3/state.
set -euo pipefail
old=$(realpath -e "$1")
new=$(realpath -e "$2")
phase=${PHASE:-30}
mkdir -p "$3"; w=$(realpath "$3")
[ -z "$(ls -A "$w")" ] || { echo "$w is not empty" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
proxy=127.0.0.1:20110 upstream=127.0.0.1:20111
# NO_PROXY_HOSTS of crates/yulius-app/src/vault/runtime.rs (the internal host is among them).
no_proxy=localhost,127.0.0.1,::1,anthropic.com,.anthropic.com,claude.ai,.claude.ai
mkdir -p "$w/state" "$w/A/run" "$w/B/run" "$w/A/log" "$w/B/log"
cd "$w"
log() { echo "$(date +%s.%N | cut -c1-14) $*" | tee -a phases.log; }

# The controlled endpoint and its own CA (the proxy's upstream trust, as a host's roots are).
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 -subj /CN=span-upstream-CA \
  -keyout up-ca.key -out up-ca.pem -addext basicConstraints=critical,CA:TRUE 2>/dev/null
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj /CN=api.span.example \
  -keyout up.key -out up.csr 2>/dev/null
openssl x509 -req -in up.csr -CA up-ca.pem -CAkey up-ca.key -CAcreateserial -days 2 -out up.pem \
  -extfile <(echo subjectAltName=DNS:api.span.example) 2>/dev/null
python3 -I "$here/span-upstream.py" 20111 up.pem up.key & up_pid=$!
pids=()
cleanup() { docker rm -f span-A span-B >/dev/null 2>&1 || true; kill ${pids[@]+"${pids[@]}"} "$up_pid" 2>/dev/null || true; }
trap cleanup EXIT

serve() { # $1 binary, $2 release name
  "$1" state "$proxy" "$upstream" up-ca.pem "$2" >> proxy.log 2>&1 & pid=$!; pids+=("$pid")
  until grep -q "$2 serving" proxy.log 2>/dev/null && [ "$(grep -c "$2 serving" proxy.log)" -ge "$3" ]; do
    kill -0 "$pid" || { log "proxy $2 did not start"; exit 1; }; sleep 0.1; done
  log "serving $2"
}
stop() { log "stopping"; kill -TERM "$pid"; wait "$pid" || true; log "stopped"; }
sandbox() { # $1 name, $2 release whose launch it is
  cp "state/launch-$2.bundle" "$1/run/egress-ca.pem"
  x="http://$(cat "state/launch-$2.user"):run-token@$proxy"
  docker run -d --rm --name "span-$1" --network host \
    -v "$here:/span:ro" -v "$w/$1/run:/run/yulius:ro" -v "$w/$1/log:/log" \
    -e HTTP_PROXY="$x" -e HTTPS_PROXY="$x" -e http_proxy="$x" -e https_proxy="$x" \
    -e NO_PROXY="$no_proxy" -e no_proxy="$no_proxy" -e NODE_USE_ENV_PROXY=1 \
    -e SSL_CERT_FILE=/run/yulius/egress-ca.pem -e REQUESTS_CA_BUNDLE=/run/yulius/egress-ca.pem \
    -e CURL_CA_BUNDLE=/run/yulius/egress-ca.pem -e GIT_SSL_CAINFO=/run/yulius/egress-ca.pem \
    -e NODE_EXTRA_CA_CERTS=/run/yulius/egress-ca.pem \
    node:24-bookworm bash /span/span-sandbox.sh >/dev/null
  log "sandbox $1 launched by $2 (user $(cat "state/launch-$2.user"), $(grep -c BEGIN "$1/run/egress-ca.pem") certificates in its bundle)"
}
ca_rows() { for f in state/egress-ca state/egress-ca-p384; do
  [ -f "$f" ] && echo "$(basename "$f") $(sha256sum "$f" | cut -c1-16)" || echo "$(basename "$f") absent"; done | tr '\n' ' '; }

log "phase 1: release before the change (1d8eb8c)"
serve "$old" old 1; log "CAs: $(ca_rows)"
sandbox A old; sleep "$phase"
log "phase 2: update to the release with the change (625179d)"
stop; serve "$new" new 1; log "CAs: $(ca_rows)"
sandbox B new; sleep "$phase"
log "phase 3: rollback to 1d8eb8c"
stop; serve "$old" old 2; log "CAs: $(ca_rows)"; sleep "$phase"
log "phase 4: update to 625179d again"
stop; serve "$new" new 2; log "CAs: $(ca_rows)"; sleep "$phase"
# The sandboxes end before the proxy does, so no client meets a stopped proxy outside a switch.
log "end"
docker rm -f span-A span-B >/dev/null
stop
