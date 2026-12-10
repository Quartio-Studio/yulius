"""SPEC-693 spanning fixture: per phase and sandbox, each client's successes and failures and
the leaves it was served. Usage: python3 -I span-summary.py <work dir of span.sh>"""
import collections, re, sys

w = sys.argv[1]
# A switch window: from a proxy's stop to the next one serving, and the 2 s before (a client
# line's time is when its round of requests began). Only a refused connection is excused there:
# a TLS or certificate error counts wherever it happens.
phases, windows, stopping = [], [], None
for line in open(f"{w}/phases.log"):
    t, text = line.split(" ", 1)
    if text.startswith("phase "):
        phases.append((float(t), text.split(":")[0]))
    elif text.startswith("stopping"):
        stopping = float(t)
    elif text.startswith("serving") and stopping is not None:
        windows.append((stopping - 2, float(t)))
        stopping = None
outside = 0

def phase_of(t):
    name = "before"
    for start, label in phases:
        if t >= start:
            name = label
    return name

for box in "AB":
    seen = collections.OrderedDict()
    def note(t, client, ok, detail):
        entry = seen.setdefault((phase_of(t), client), [0, collections.Counter()])
        entry[0] += ok
        if not ok:
            global outside
            refused = re.search(r"refused|ECONNREFUSED|Couldn't connect|Failed to connect|errno=111", detail)
            inside = refused and any(a <= t <= b for a, b in windows)
            outside += not inside
            entry[1][("" if inside else "OUTSIDE A SWITCH: ") + detail] += 1
    for line in open(f"{w}/{box}/log/clients.log"):
        t = float(line.split(" ", 1)[0])
        fields = dict(re.findall(r"(\w+)=\[(.*?)\](?= \w+=\[|$)", line.strip()))
        for client in ("curl", "python", "git"):
            value = fields.get(client, "")
            ok = value.startswith("auth=Bearer") if client != "git" else value == "ok"
            note(t, client, ok, value[:90])
        leaf = fields.get("leaf", "")
        ok = leaf.endswith("Verify return code: 0")
        issuer = re.sub(r" [0-9a-f]{8}, O = Yulius", "", leaf.split(" Verify")[0]).strip()
        note(t, "leaf " + issuer if ok else "leaf", ok, leaf[:90])
    for line in open(f"{w}/{box}/log/node.log"):
        t, rest = line.split(" ", 1)
        note(float(t), "node (one process)", rest.startswith("node=[auth=Bearer"), rest.strip()[:90])
    print(f"sandbox {box}")
    for (phase, client), (ok, fails) in seen.items():
        failed = "; ".join(f"{n}x {d}" for d, n in fails.items())
        print(f"  {phase:8} {client:52} ok {ok:3}" + (f"  failed: {failed}" if failed else ""))
print(f"failures outside a switch window: {outside}")
