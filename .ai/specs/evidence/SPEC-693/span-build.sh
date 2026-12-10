#!/bin/bash
# Builds span_proxy.rs for two releases (SPEC-693 spanning fixture), each against its own
# yulius-egress and Cargo.lock: $1 = a checkout of the release before the change (1d8eb8c),
# $2 = one of the release with it (625179d). Writes <checkout>/target/debug/examples/span_proxy.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
for pair in "OLD:$1" "NEW:$2"; do
  variant=${pair%%:*}; tree=${pair#*:}
  mkdir -p "$tree/crates/yulius-egress/examples"
  python3 - "$variant" "$here/span_proxy.rs" "$tree/crates/yulius-egress/examples/span_proxy.rs" <<'EOF'
import re, sys
variant, source, target = sys.argv[1:]
out = []
for line in open(source).read().splitlines():
    m = re.match(r'(\s*)// (OLD|NEW): (.*)', line)
    if m:
        if m.group(2) == variant:
            out.append(m.group(1) + m.group(3))
        continue
    out.append(line)
open(target, 'w').write("\n".join(out) + "\n")
EOF
  (cd "$tree" && cargo build -q --locked -p yulius-egress --example span_proxy)
done
