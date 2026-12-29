#!/usr/bin/env bash
# Remote Hosts restart cost (docs/remote-hosts.md): a host with N busy panes,
# then this Mac starts and mirrors it. Prints the bytes this Mac received, how
# long until every pane caught up, and how long a typed line took to come back.
#
#   N=24 MB=1.5 bash scripts/bench-remote-restart.sh
#
# Same setup as scripts/test-remote-hosts.sh (two hidden apps + a local relay).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
N="${N:-24}"; MB="${MB:-1.5}"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/mulpex-bench-XXXXXX")"
PORT="${PORT:-18797}"
RELAY_URL="http://127.0.0.1:$PORT"
BIN="${BIN:-$ROOT/target/headless/debug/mulpex}"
if [ -z "${NOBUILD:-}" ]; then
  echo "› building"
  npm run build >/dev/null
  cargo build -q -p mulpex-relay
  bash scripts/bundle-helper.sh >/dev/null
  (cd src-tauri && CARGO_TARGET_DIR=../target/headless \
    TAURI_CONFIG='{"app":{"windows":[{"title":"Mulpex","width":1280,"height":820,"visible":false,"backgroundThrottling":"disabled"}]}}' \
    cargo build -q --features tauri/custom-protocol)
fi
mkdir -p "$WORK"/{A/remote,B/remote,proj,relay}
WORK="$WORK" RELAY_URL="$RELAY_URL" python3 - <<'PY'
import json, base64, os, time
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
from cryptography.hazmat.primitives import serialization as s
b64 = lambda b: base64.urlsafe_b64encode(b).rstrip(b"=").decode()
def pair():
    k = X25519PrivateKey.generate()
    return (b64(k.private_bytes(s.Encoding.Raw, s.PrivateFormat.Raw, s.NoEncryption())),
            b64(k.public_key().public_bytes(s.Encoding.Raw, s.PublicFormat.Raw)))
w, relay = os.environ["WORK"], os.environ["RELAY_URL"]
hs, hp = pair(); ds, dp = pair(); now = int(time.time())
json.dump({"host_id": "rh-bench", "relay_url": relay, "host_secret": hs, "relay_token": b64(os.urandom(32)),
           "vapid_secret": "", "enabled": True}, open(f"{w}/A/remote/config.json", "w"))
json.dump([{"id": "macB", "name": "TestMac", "public": dp, "added": now, "push": None, "kind": "desktop"}],
          open(f"{w}/A/remote/devices.json", "w"))
json.dump([{"slot": 1, "name": "vm", "renamed": True, "relay_url": relay, "host_id": "rh-bench", "host_pub": hp,
            "device": "macB", "device_secret": ds, "added": now, "enabled": True}], open(f"{w}/B/remote/hosts.json", "w"))
open(f"{w}/A/open.txt", "w").write(f"{w}/proj\n")
PY
PIDS=()
daemons() { cat "$WORK"/A/ptyd/ptyd.pid "$WORK"/B/ptyd/ptyd.pid 2>/dev/null || true; }
cleanup() { kill "${PIDS[@]}" $(daemons) 2>/dev/null || true; [ -n "${KEEP:-}" ] || rm -rf "$WORK"; }
trap cleanup EXIT
target/debug/mulpex-relay --listen "127.0.0.1:$PORT" --static remote/dist --data "$WORK/relay" >"$WORK/relay.log" 2>&1 & PIDS+=($!)
KEY="$(printf %s "$(cd "$WORK/proj" && pwd -P)" | shasum -a 256 | cut -c1-16)"
SD() { ls -d "${TMPDIR%/}"/mulpex-*/"$KEY" 2>/dev/null | head -1; }
MULPEX_DEBUG_TAIL_BYTES=${TAIL:-2097152} MULPEX_DEBUG_REMOTE=1 MULPEX_DEBUG_DUMP=1 MULPEX_HOME="$WORK/A" "$BIN" >"$WORK/A.log" 2>&1 & PIDS+=($!); sleep 5; mkdir -p "$(SD)/termreq"
BYTES=$(python3 -c "print(int($MB*1024*1024))")
for i in $(seq 1 "$N"); do
  printf '{"op":"open","label":"t%s","seed":"yes \\"pane %s: the quick brown fox jumps over the lazy dog\\" | head -c %s; echo; echo DONE-%s"}' "$i" "$i" "$BYTES" "$i" \
    >"$(SD)/termreq/$(printf %016d "$i")-t.json"
  sleep 0.3
done
echo "› host: $N panes × ${MB} MB each"; sleep 15
MULPEX_DEBUG_DUMP=1 MULPEX_HOME="$WORK/B" "$BIN" >"$WORK/B.log" 2>&1 & PIDS+=($!)
T0=$(python3 -c 'import time;print(time.time())')
mkdir -p "$WORK/B/drive"
until [ -s "$WORK/B/dump/ui.txt" ] && grep -q '"state": "connected"' "$WORK/B/dump/ui.txt"; do sleep 0.2; done
printf '{"click":".hosts .host","text":"◆"}' >"$WORK/B/drive/1.json"; sleep 2
MARK="MARK$RANDOM$RANDOM"
TM=$(python3 -c 'import time;print(time.time())')
printf '{"termInput":"echo %s\\r"}' "$MARK" >"$WORK/B/drive/2.json"
python3 - "$WORK" "$MARK" "$T0" "$TM" "$N" <<'PY'
import glob, os, re, sys, time
w, mark, t0, tm, n = sys.argv[1], sys.argv[2], float(sys.argv[3]), float(sys.argv[4]), int(sys.argv[5])
def done():
    k = 0
    for f in glob.glob(f"{w}/B/dump/4294967297-*.txt"):
        t = open(f, errors="replace").read()
        if re.search(r"^DONE-\d+", t, re.M): k += 1
    return k
def subs_and_sent():
    sent = 0; subs = 0
    for line in open(f"{w}/A.log", errors="replace"):
        m = re.search(r"mirror h=\d+ id=\d+ ring=(\d+)\.\.(\d+) screen=(.*)", line)
        if not m: continue
        subs += 1
        a, b, scr = int(m.group(1)), int(m.group(2)), m.group(3)
        sm = re.match(r"Some\(\(Some\((\d+)\), (\d+),", scr)
        sent += (int(sm.group(1)) + max(0, b - int(sm.group(2)))) if sm else (b - a)
    return subs, sent
mark_at = None; t_settle = None
while time.time() - t0 < 300:
    if mark_at is None and any(mark in open(f, errors="replace").read() for f in glob.glob(f"{w}/B/dump/4294967297-*.txt")):
        mark_at = time.time()
    subs, _ = subs_and_sent()
    if t_settle is None and subs > 0 and time.time() - t0 > 4 and done() >= subs: t_settle = time.time()
    if t_settle and mark_at: break
    time.sleep(0.25)
# Open a pane not shown yet: how long until its screen is there.
k = n // 2
f5 = f"{w}/B/dump/4294967297-{k}.txt"
open(f"{w}/B/drive/9.json", "w").write('{"click":".row .body","text":"term #%d"}' % k)
ts = time.time(); t_open = None
while time.time() - ts < 60:
    if os.path.exists(f5) and re.search(r"^DONE-\d+", open(f5, errors="replace").read(), re.M): t_open = time.time() - ts; break
    time.sleep(0.2)
subs, sent = subs_and_sent()
# The opened pane must be the host's pane, line for line (after the header).
time.sleep(3)
fa = f"{w}/A/dump/1-{k}.txt"
# The screen (last `rows` lines); a snapshot carries less scrollback by design.
rows = int(re.search(r"rows=(\d+)", open(f5).readline()).group(1))
same = os.path.exists(fa) and open(fa, errors="replace").read().splitlines()[-rows:] == open(f5, errors="replace").read().splitlines()[-rows:]
snap = any(re.search(rf"mirror h=1 id={k} ring=0\.\.\d+ screen=Some\(\(Some\(", l) for l in open(f"{w}/A.log", errors="replace"))
print(f"OPENED pane {k}: screen_identical_to_host={same} started_from_screen_snapshot={snap}")
panes = done()
print(f"RESULT panes_done={panes} subscriptions={subs} host_sent~{sent/1e6:.1f}MB settle={t_settle - t0 if t_settle else -1:.1f}s typed_echo={mark_at - tm if mark_at else -1:.1f}s open_unloaded_pane={t_open if t_open else -1:.1f}s")
PY
