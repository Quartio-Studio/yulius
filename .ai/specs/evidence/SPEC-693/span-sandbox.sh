#!/bin/bash
# SPEC-693 spanning fixture: the clients of one disposable sandbox, started once with the
# environment its launch gave it (egress_env: proxy variables, CA bundle in /run/yulius) and kept
# running across proxy restarts. A Node process started once (it never rereads its CA file)
# and, each second, curl, Python, git (GnuTLS) and openssl (the leaf's issuer, key and
# signature algorithm, or its connection error).
URL=https://api.span.example/v1/me
hp=${HTTPS_PROXY##*@}; creds=${HTTPS_PROXY#http://}; creds=${creds%@*}
node /span/span-node.mjs "$URL" > /log/node.log 2>&1 &
while true; do
  t=$(date +%s.%N | cut -c1-14)
  out=$(curl -sS --max-time 5 "$URL" 2>&1)
  c=$(grep -m1 "^curl: (" <<<"$out" || tail -1 <<<"$out")
  p=$(python3 -I -c "import urllib.request;print(urllib.request.urlopen('$URL',timeout=5).read().decode())" 2>&1 | tail -1)
  g=$(timeout 10 git ls-remote https://api.span.example/repo.git >/dev/null 2>/tmp/g && echo ok || tail -1 /tmp/g)
  timeout 5 openssl s_client -proxy "$hp" -proxy_user "${creds%%:*}" -proxy_pass "pass:${creds#*:}" \
    -connect api.span.example:443 -servername api.span.example -CAfile "$SSL_CERT_FILE" \
    -verify_return_error </dev/null >/tmp/s 2>&1
  issuer=$(openssl x509 -noout -issuer </tmp/s 2>/dev/null | sed 's/.*CN *= *//')
  key=$(grep -o 'Server public key is [0-9]* bit' /tmp/s)
  sig=$(openssl x509 -noout -text </tmp/s 2>/dev/null | grep -m1 'Signature Algorithm' | sed 's/.*: //')
  err=$(grep -m1 -oE 'errno=[0-9]+|Connection refused|s_client: [^ ]+.*' /tmp/s)
  l="$issuer $key $sig $err $(grep -o 'Verify return code: [0-9]*' /tmp/s)"
  echo "$t curl=[$c] python=[$p] git=[$g] leaf=[$l]"
  sleep 1
done > /log/clients.log 2>&1
