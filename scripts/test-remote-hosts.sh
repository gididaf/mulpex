#!/usr/bin/env bash
# Remote Hosts, end to end and headless (docs/remote-hosts.md): two real Mulpex
# apps with their windows hidden — A the host, B driving it — and a local relay.
# Pre-paired, so nothing needs a click. Each scenario prints IDENTICAL when B's
# mirror of a pane is A's pane, line for line (both dump their buffers to disk
# with MULPEX_DEBUG_DUMP).
#
#   bash scripts/test-remote-hosts.sh            # build, run, clean up
#   KEEP=1 bash scripts/test-remote-hosts.sh     # leave everything running
#
# Needs: python3 with `cryptography`; with CLAUDE=1 also a logged-in `claude`
# (token in ~/.claude-token-manager/token) for the real-TUI scenario.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/mulpex-rh-XXXXXX")"
PORT="${PORT:-18799}"
RELAY_URL="http://127.0.0.1:$PORT"
BIN="$ROOT/target/headless/debug/mulpex"

# A run left behind (KEEP=1, a crash) still holds the port, and every check
# would then fail for a reason that has nothing to do with the code.
if lsof -nP -iTCP:"$PORT" -sTCP:LISTEN >/dev/null 2>&1; then
  echo "port $PORT is in use — a previous run still going? (PORT=… to pick another)" >&2
  exit 1
fi

echo "› building (frontend, relay, hidden-window app)"
npm run build >/dev/null
cargo build -q -p mulpex-relay
bash scripts/bundle-helper.sh >/dev/null
# The window config is baked in at build time: hidden, and never throttled.
(cd src-tauri && CARGO_TARGET_DIR=../target/headless \
  TAURI_CONFIG='{"app":{"windows":[{"title":"Mulpex","width":1280,"height":820,"visible":false,"backgroundThrottling":"disabled"}]}}' \
  cargo build -q --features tauri/custom-protocol)

mkdir -p "$WORK"/{A/remote,B/remote,proj,relay}
WORK="$WORK" RELAY_URL="$RELAY_URL" python3 - <<'EOF'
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
json.dump({"host_id": "rh-test", "relay_url": relay, "host_secret": hs, "relay_token": b64(os.urandom(32)),
           "vapid_secret": "", "enabled": True}, open(f"{w}/A/remote/config.json", "w"))
json.dump([{"id": "macB", "name": "TestMac", "public": dp, "added": now, "push": None, "kind": "desktop"}],
          open(f"{w}/A/remote/devices.json", "w"))
json.dump([{"slot": 1, "name": "vm", "renamed": True, "relay_url": relay, "host_id": "rh-test", "host_pub": hp,
            "device": "macB", "device_secret": ds, "added": now, "enabled": True}], open(f"{w}/B/remote/hosts.json", "w"))
open(f"{w}/A/open.txt", "w").write(f"{w}/proj\n")
EOF

PIDS=()
# Each app's sessions live in its PTY daemon (docs/ptyd.md), which outlives
# the app by design — so a run ends them by ending the daemons too.
daemons() { cat "$WORK"/A/ptyd/ptyd.pid "$WORK"/B/ptyd/ptyd.pid 2>/dev/null || true; }
cleanup() {
  [ -n "${KEEP:-}" ] && { echo "kept running: ${PIDS[*]} $(daemons) (work dir $WORK)"; return; }
  # Revoke the key this run gave the host (at the end: revoked mid-run, the
  # next reconnect would mint it another one — by design, docs/local-coder.md).
  if [ -n "${LOCALCODER:-}" ] && [ -f "$WORK/A/local-coder.json" ]; then
    LC_ID=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' "$WORK/A/local-coder.json")
    curl -s -m 10 -X DELETE "https://llm.dreamvps.com/admin/keys/$LC_ID" \
      -H "Authorization: Bearer $(tr -d '\n' <"$HOME/.config/llm-dreamvps/admin.key")" >/dev/null || true
  fi
  kill "${PIDS[@]}" $(daemons) 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

relay() { target/debug/mulpex-relay --listen "127.0.0.1:$PORT" --static remote/dist --data "$WORK/relay" >"$WORK/relay.log" 2>&1 & RELAY=$!; PIDS+=($RELAY); }
# The project's scratch dir: under A's daemon's root, named for the project.
KEY="$(printf %s "$(cd "$WORK/proj" && pwd -P)" | shasum -a 256 | cut -c1-16)"
SD() { ls -d "${TMPDIR%/}"/mulpex-*/"$KEY" 2>/dev/null | head -1; }
start_a() { MULPEX_DEBUG_DUMP=1 MULPEX_DEBUG_REMOTE=1 MULPEX_HOME="$WORK/A" MULPEX_DEBUG_TAIL_BYTES=8192 "$BIN" >>"$WORK/A.log" 2>&1 & A=$!; PIDS+=($A); sleep 5; mkdir -p "$(SD)/termreq"; }
start_b() { MULPEX_DEBUG_DUMP=1 MULPEX_HOME="$WORK/B" "$BIN" >"$WORK/B.log" 2>&1 & B=$!; PIDS+=($B); }
N=0
req() { N=$((N + 1)); printf '%s' "$1" >"$(SD)/termreq/$(printf %016d $N)-t.json"; }
# Mirrors stream only once shown (terminals.ts LIVE_MIRRORS): open the row on
# this Mac first, as a person would, then compare.
show() { mkdir -p "$WORK/B/drive"; printf '{"click":".row .body","text":"term #%s"}' "$1" >"$WORK/B/drive/$(date +%s%N).json"; sleep 3; }
check() { # $1 scenario, then the terminal ids
  local name=$1; shift
  for id in "$@"; do
    show "$id"
    if diff <(tail -n +2 "$WORK/A/dump/1-$id.txt") <(tail -n +2 "$WORK/B/dump/4294967297-$id.txt") >/dev/null 2>&1; then
      echo "  ✓ $name: term#$id IDENTICAL"
    else
      echo "  ✗ $name: term#$id DIFFERS"; FAIL=1
    fi
  done
}
FAIL=0

relay; start_a
req '{"op":"open","label":"big","seed":"seq 1 3000 | tr \"\\n\" \" \"; echo; printf \"\\033[1;33mYELLOW\\033[0m שלום עולם\\n\""}'
sleep 3; start_b; sleep 10
check "snapshot from the host's screen" 1

req '{"op":"send","id":1,"data":"for i in 1 2 3; do printf \"\\033[3${i}mline $i עברית\\033[0m\\n\"; done\r"}'
req '{"op":"open","label":"small","seed":"echo replayed from spawn"}'
sleep 4
check "live output, and replay from spawn" 1 2

if [ -n "${CLAUDE:-}" ]; then
  req '{"op":"open","label":"tui","seed":"clear; CLAUDE_CODE_OAUTH_TOKEN=$(cat $HOME/.claude-token-manager/token) claude"}'
  sleep 14
  check "a real claude TUI" 3
fi

# A role nobody is on (docs/roles.md): the host's row shows on this Mac with
# Start and no terminal behind it, and Start puts a claude on it ON the host.
# It ran there once before, or Start would ask about "another computer".
if command -v claude >/dev/null; then
  mkdir -p "$WORK/proj/mulpex/roles/deployer" "$WORK/A/drive"
  echo "# Deployer" >"$WORK/proj/mulpex/roles/deployer/ROLE.md"
  echo '{"v":1,"name":"Deployer","desc":"Deploys","agent":"claude"}' >"$WORK/proj/mulpex/roles/deployer/role.json"
  sleep 4
  on_a() { printf '%s' "$1" >"$WORK/A/drive/$(date +%s%N).json"; sleep 4; }
  on_a '{"invoke":"role_start","args":{"projectHandle":1,"slug":"deployer","anyway":true}}'
  ROLE_ID=$(python3 -c 'import json,glob,sys; print([s["id"] for s in json.load(open(glob.glob(sys.argv[1]+"/A/roles/*.json")[0]))["seats"]][0])' "$WORK")
  on_a "{\"invoke\":\"close_session\",\"args\":{\"projectHandle\":1,\"id\":$ROLE_ID}}"
  row() { python3 -c 'import json,sys; print(next((r for r in json.load(open(sys.argv[1]))["rows"] if "Deployer" in r), "none"))' "$WORK/B/dump/ui.txt"; }
  mkdir -p "$WORK/B/drive"
  case "$(row)" in *Start*) echo "  ✓ the host's empty role shows on this Mac: $(row)" ;; *) echo "  ✗ no empty role on this Mac: $(row)"; FAIL=1 ;; esac
  printf '{"click":".row .body","text":"Deployer"}' >"$WORK/B/drive/$(date +%s%N).json"; sleep 2
  grep -q 'Nobody is on this role now' "$WORK/B/dump/ui.txt" && echo "  ✓ …and its card instead of a terminal" || { echo "  ✗ no card for the empty role"; FAIL=1; }
  printf '{"click":"main .card button.main"}' >"$WORK/B/drive/$(date +%s%N).json"; sleep 8
  if [ -s "$(SD)/pids/$ROLE_ID" ] || [ -s "$WORK/B/dump/4294967297-$ROLE_ID.txt" ]; then
    case "$(row)" in *Start*) echo "  ✗ still empty after Start"; FAIL=1 ;; *) echo "  ✓ Start from this Mac put a claude on it, on the host" ;; esac
  else
    echo "  ✗ Start from this Mac started nothing"; FAIL=1
  fi
fi

# The Mac's own UI, driven like a user (MULPEX_DEBUG_DUMP's `drive/` queue):
# host button, ⌘O, Open this folder — the project must open ON THE HOST (it
# once opened on the Mac: the picker closed before the host was read).
drive() { printf '%s' "$1" >"$WORK/B/drive/$(date +%s%N).json"; sleep 2; }
mkdir -p "$WORK/B/drive"
drive '{"click":".hosts .host","text":"◆"}'
drive '{"menu":"open_project"}'
drive '{"click":"button.primary","text":"Open this folder"}'
sleep 3
if grep -qx "$HOME" "$WORK/A/open.txt" && ! grep -qx "$HOME" "$WORK/B/open.txt" 2>/dev/null; then
  echo "  ✓ ⌘O on the host opened the folder on the host"
else
  echo "  ✗ ⌘O on the host opened it somewhere else"; FAIL=1
fi
# Typing in that project's new terminal, through the Mac's xterm.
drive '{"menu":"new_terminal"}'; sleep 3
drive '{"termInput":"echo typed-on-the-mac שלום\r"}'; sleep 3
if grep -q "^typed-on-the-mac" "$WORK"/A/dump/2-*.txt; then echo "  ✓ typing reached the host"; else echo "  ✗ typing never arrived"; FAIL=1; fi

# Local Coder (docs/local-coder.md), with LOCALCODER=1: this Mac holds the admin
# key, so connecting gave the host a key of its own, named after it; and ⌘⌥L on
# the host's tab starts the local coder ON the host. The key is revoked after.
if [ -n "${LOCALCODER:-}" ]; then
  if [ -f "$WORK/A/local-coder.json" ] && [ "$(stat -f %Lp "$WORK/A/local-coder.json")" = 600 ] \
    && python3 -c 'import json,sys; c=json.load(open(sys.argv[1])); assert c["label"]=="vm" and c["key"].startswith("lc_")' "$WORK/A/local-coder.json"; then
    echo "  ✓ the host was given a Local Coder key on connect"
  else
    echo "  ✗ the host has no Local Coder key"; FAIL=1
  fi
  drive '{"menu":"new_local_coder"}'; sleep 8
  # The project that tab shows is the one ⌘O just opened on the host — any of
  # the host daemon's projects will do.
  LC_FILE=$(grep -lx local "${TMPDIR%/}/mulpex-$(cat "$WORK/A/ptyd/ptyd.pid")"/*/agents/* 2>/dev/null | head -1)
  if [ -n "$LC_FILE" ]; then
    echo "  ✓ ⌘⌥L on the host's tab started a local coder on the host"
    # Its pane on this Mac must be the host's pane, like any claude's.
    LC_ROW=$(basename "$LC_FILE"); sleep 12
    if diff <(tail -n +2 "$WORK"/A/dump/2-"$LC_ROW".txt) <(tail -n +2 "$WORK"/B/dump/4294967298-"$LC_ROW".txt) >/dev/null 2>&1 \
      && grep -q '[^[:space:]]' "$WORK"/B/dump/4294967298-"$LC_ROW".txt; then
      echo "  ✓ the local coder's pane is mirrored: local#$LC_ROW IDENTICAL"
    else
      echo "  ✗ the local coder's pane differs on this Mac (local#$LC_ROW)"; FAIL=1
      echo "    host:"; tail -n 8 "$WORK"/A/dump/2-"$LC_ROW".txt 2>&1 | sed 's/^/      /'
      echo "    mac:";  tail -n 8 "$WORK"/B/dump/4294967298-"$LC_ROW".txt 2>&1 | sed 's/^/      /'
      ls "$WORK"/A/dump "$WORK"/B/dump | sed 's/^/      /'
    fi
  else
    echo "  ✗ ⌘⌥L on the host's tab started no local coder there"; FAIL=1
  fi
fi

# Right-click the connected host › Reconnect now: a new link, same panes.
links() { grep -c "reconnect host=1" "$WORK/B/remote/mirror.log" 2>/dev/null || true; }
before=$(links)
drive '{"click":".hosts .host","text":"◆","context":true}'
drive '{"click":".menu .item","text":"Reconnect now"}'
sleep 6
if [ "$(links)" = "$((${before:-0} + 1))" ] && python3 -c 'import json,sys; assert json.load(open(sys.argv[1]))["hosts"][0]["state"]=="connected"' "$WORK/B/dump/ui.txt"; then
  echo "  ✓ Reconnect now on a connected host dialed again"
else
  echo "  ✗ Reconnect now did not reconnect"; FAIL=1
fi
req '{"op":"send","id":1,"data":"echo after-reconnect-now\r"}'
sleep 3
check "after Reconnect now" 1 2

kill "$RELAY"; sleep 2
req '{"op":"send","id":1,"data":"echo while-the-relay-was-down\r"}'
sleep 1; relay; sleep 14
check "relay dropped and back" 1 2

kill "$B"; sleep 2; start_b; sleep 10
check "this Mac restarted" 1 2

# A second launch on the host's home (2026-11-03: a claude ran the app binary
# with `--version`, which opened a whole second Mulpex on the same daemon and
# relay identity). It must hand over and exit at once, touching nothing.
"$BIN" --version | grep -q "^Mulpex " && echo "  ✓ --version prints and exits" || { echo "  ✗ --version"; FAIL=1; }
t0=$(date +%s)
MULPEX_HOME="$WORK/A" "$BIN" >"$WORK/A2.log" 2>&1 & A2=$!
for _ in $(seq 1 50); do kill -0 "$A2" 2>/dev/null || break; sleep 0.1; done
if kill -0 "$A2" 2>/dev/null; then
  echo "  ✗ a second launch on the host's home kept running"; kill -9 "$A2"; FAIL=1
else
  echo "  ✓ a second launch exited in $(( $(date +%s) - t0 )) s: $(head -c 60 "$WORK/A2.log")…"
fi
kill -0 "$A" 2>/dev/null && echo "  ✓ the first app is untouched" || { echo "  ✗ the first app died"; FAIL=1; }
req '{"op":"send","id":1,"data":"echo after-the-second-launch\r"}'
sleep 4
check "after a second launch" 1 2

kill "$A"; sleep 3; rm -rf "$WORK/A/dump" "$WORK/B/dump"; start_a
req '{"op":"open","label":"after","seed":"echo new run"}'
sleep 14
check "the host restarted" 1

# "New folder" in that same dialog: made on the host, stepped into, and opened.
# Last, because it leaves the Mac on another project. Esc closes only the name
# box, and a name already taken is an error that changes nothing.
UI="$WORK/B/dump/ui.txt"
drive '{"click":".hosts .host","text":"◆"}'
drive '{"menu":"open_project"}'
drive "{\"focus\":\".sheet input\",\"type\":\"$WORK/proj\",\"key\":{\"key\":\"Enter\"}}"
drive '{"click":"button.new"}'
drive '{"type":"nope","key":{"key":"Escape"}}'
grep -q '"pickerHost": 1' "$UI" && [ ! -e "$WORK/proj/nope" ] && echo "  ✓ Esc closed only the name box" || { echo "  ✗ Esc in the name box"; FAIL=1; }
mkdir "$WORK/proj/taken"
drive '{"click":"button.new"}'
drive '{"type":"taken"}'
drive '{"key":{"key":"Enter"}}'
grep -q 'already exists here' "$UI" && echo "  ✓ a taken name is refused" || { echo "  ✗ a taken name was not refused"; FAIL=1; }
drive '{"type":"חדש new"}'
drive '{"key":{"key":"Enter"}}'
[ -d "$WORK/proj/חדש new" ] && echo "  ✓ New folder made it on the host" || { echo "  ✗ New folder made nothing"; FAIL=1; }
drive '{"click":"button.primary","text":"Open this folder"}'; sleep 3
grep -q "/proj/חדש new$" "$WORK/A/open.txt" && echo "  ✓ …and it opened there" || { echo "  ✗ the new folder did not open on the host"; FAIL=1; }

[ "$FAIL" = 0 ] && echo "all IDENTICAL" || { echo "FAILED — logs in $WORK (KEEP=1 keeps them)"; exit 1; }
