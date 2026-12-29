#!/usr/bin/env bash
# Typing that gets no reaction, a driven host's window, and Close Idle Terminals,
# end to end and headless (docs/rendering.md "Typing that gets no reaction"):
# a real claude is frozen, the host app is frozen, the daemon is killed — and
# each time the window must say so, or repair itself.
#
#   bash scripts/test-typing.sh       # after scripts/test-remote-hosts.sh built the
#                                     # hidden-window app; BIN=… for another copy
#
# Needs: python3 with `cryptography`, a logged-in `claude` (the token in
# ~/.claude-token-manager/token). It types one word and never sends it.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
WORK="$(cd "$(mktemp -d "${TMPDIR:-/tmp}/mulpex-ty-XXXXXX")" && pwd -P)"
PORT="${PORT:-18795}"
RELAY_URL="http://127.0.0.1:$PORT"
BIN="${BIN:-$ROOT/target/headless/debug/mulpex}"
unset CLAUDE_CODE_CHILD_SESSION CLAUDE_CODE_SESSION_ID CLAUDE_PID CLAUDE_CODE_MESSAGING_SOCKET \
  CLAUDE_CODE_MESSAGING_TOKEN MULPEX_INSTANCE_ID MULPEX_STATE_DIR MULPEX_PROJECT_DIR
CLAUDE_CODE_OAUTH_TOKEN="$(tr -d '\n' <"$HOME/.claude-token-manager/token")"; export CLAUDE_CODE_OAUTH_TOKEN

mkdir -p "$WORK"/{A/remote,A/drive,B/remote,B/drive,proj,relay}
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
json.dump({"host_id": "rh-ty", "relay_url": relay, "host_secret": hs, "relay_token": b64(os.urandom(32)),
           "vapid_secret": "", "enabled": True}, open(f"{w}/A/remote/config.json", "w"))
json.dump([{"id": "macB", "name": "TestMac", "public": dp, "added": now, "push": None, "kind": "desktop"}],
          open(f"{w}/A/remote/devices.json", "w"))
json.dump([{"slot": 1, "name": "vm", "renamed": True, "relay_url": relay, "host_id": "rh-ty", "host_pub": hp,
            "device": "macB", "device_secret": ds, "added": now, "enabled": True}], open(f"{w}/B/remote/hosts.json", "w"))
open(f"{w}/A/open.txt", "w").write(f"{w}/proj\n")
PY
PIDS=()
daemons() { cat "$WORK"/A/ptyd/ptyd.pid "$WORK"/B/ptyd/ptyd.pid 2>/dev/null || true; }
cleanup() {
  kill -CONT "${PIDS[@]}" ${C:-} 2>/dev/null || true
  kill "${PIDS[@]}" $(daemons) 2>/dev/null || true
  [ -n "${KEEP:-}" ] && { echo "kept: $WORK"; return; }
  rm -rf "$WORK"
}
trap cleanup EXIT
FAIL=0
ok() { echo "  ✓ $*"; }
bad() { echo "  ✗ $*"; FAIL=1; }
N=0
drive() { N=$((N + 1)); printf '%s' "$2" >"$WORK/$1/drive/$(printf %09d $N).json"; sleep "${3:-1.5}"; }
ui() { cat "$WORK/$1/dump/ui.txt" 2>/dev/null; }
# $1 app, $2 text its window must show, $3 seconds, $4 what for
says() {
  local i t0; t0=$(date +%s)
  for i in $(seq 1 $(($3 * 4))); do ui "$1" | grep -qF "$2" && { ok "$4 ($(($(date +%s) - t0)) s)"; return; }; sleep 0.25; done
  bad "$4: \"$2\" never showed: $(ui "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin)["text"])')"
}
unsays() {
  local i; for i in $(seq 1 $(($3 * 4))); do ui "$1" | grep -qF "$2" || { ok "$4"; return; }; sleep 0.25; done
  bad "$4: \"$2\" is still there"
}
# $1 file, $2 text in it, $3 seconds
has() { local i; for i in $(seq 1 $(($3 * 4))); do grep -qF "$2" "$1" 2>/dev/null && return 0; sleep 0.25; done; return 1; }

target/debug/mulpex-relay --listen "127.0.0.1:$PORT" --static remote/dist --data "$WORK/relay" >"$WORK/relay.log" 2>&1 & PIDS+=($!)
app() { MULPEX_DEBUG_DUMP=1 MULPEX_HOME="$WORK/$1" "$BIN" >"$WORK/$1.log" 2>&1 & LAST=$!; PIDS+=($LAST); }
app A; A=$LAST; sleep 4
KEY="$(printf %s "$WORK/proj" | shasum -a 256 | cut -c1-16)"
SD="$(ls -d "${TMPDIR%/}/mulpex-$(cat "$WORK/A/ptyd/ptyd.pid")/$KEY")"
cpid() { cat "$SD/pids/1"; }

echo "› this window's own claude"
drive A '{"menu":"new_session"}' 9
drive A '{"termInput":"\u001b[B"}'; drive A '{"termInput":"\r"}' 6 # the trust question
C="$(cpid)"
kill -STOP "$C"
drive A '{"termInput":"hello"}' 0
says A "claude#1 isn't reacting: it prints nothing" 20 "a frozen claude is reported"
ls "$WORK"/A/diag/input/* >/dev/null 2>&1 && ok "a report was saved" || bad "no report in diag/input"
grep -rqF hello "$WORK"/A/diag/input && bad "the report holds the typed text" || ok "…without what was typed"
kill -CONT "$C"
unsays A "isn't reacting" 8 "it takes the warning back when the claude moves again"
has "$WORK/A/dump/1-1.txt" hello 5 && ok "…and the text arrived" || bad "the text never arrived"
kill -STOP "$C"
drive A '{"termInput":"x"}' 0
says A "isn't reacting" 20 "frozen again"
drive A '{"click":".banner.warn button","text":"Restart"}' 8
C2="$(cpid)"
[ "$C2" != "$C" ] && ok "Restart put a new process on the row" || bad "Restart did nothing"
C="$C2"
unsays A "isn't reacting" 3 "the warning is gone"
drive A '{"termInput":"afterwards"}' 0
has "$WORK/A/dump/1-1.txt" afterwards 5 && ok "typing works after it" || bad "typing does not work after Restart"

echo "› from another Mulpex"
app B; sleep 7
drive B '{"click":".hosts .host","text":"◆"}'
drive B '{"click":".row .body","text":"claude #1"}' 2
says A "is using this Mulpex" 5 "the host's window says who drives it"
drive B '{"termInput":"-remote"}' 0
has "$WORK/B/dump/4294967297-1.txt" "afterwards-remote" 6 && ok "typing from there arrives" || bad "typing from there does not arrive"
grep -q "opened=true" "$WORK"/A/dump/1-1.txt && bad "the driven host still has a pane on its page" || ok "the driven host has no pane on its page"
kill -STOP "$C"
drive B '{"termInput":"y"}' 0
says B "claude#1 isn't reacting" 20 "a frozen claude is reported there too"
kill -CONT "$C"
unsays B "isn't reacting" 8 "…and taken back"
kill -STOP "$A"
drive B '{"termInput":"z"}' 0
says B "reconnecting" 12 "a host that does not answer is reported"
kill -CONT "$A"
unsays B "reconnecting" 40 "…until it is back"
sleep 2
if has "$WORK/B/dump/4294967297-1.txt" "afterwards-remoteyz" 3; then ok "…and what was typed meanwhile arrived"
else says B "may not have arrived" 1 "…and what was typed meanwhile is said to be in doubt"; fi
for t in 1 2 3 4 5; do drive B "{\"termInput\":\"k$t\"}" 3; has "$WORK/B/dump/4294967297-1.txt" "k$t" 1 && break; done
has "$WORK/B/dump/4294967297-1.txt" "k$t" 1 && ok "typing works again" || bad "typing never came back"

echo "› take back"
drive A '{"click":".driven button","text":"Take back"}' 3
ui A | grep -q "is using this Mulpex" && bad "the card is still there" || ok "the card is gone"
grep -q "opened=true" "$WORK/A/dump/1-1.txt" && ok "the pane is rebuilt" || bad "no pane after Take back"
diff <(tail -n +2 "$WORK/A/dump/1-1.txt" | tail -20) <(tail -n +2 "$WORK/B/dump/4294967297-1.txt" | tail -20) >/dev/null && ok "both windows show the same" || bad "the two windows differ"

echo "› close idle terminals"
for i in 1 2 3; do drive A '{"menu":"new_terminal"}' 1.5; done
drive A '{"termInput":"sleep 500\r"}'
drive A '{"menu":"close_idle_terminals"}' 2
says A "Idle terminals (2)" 3 "the two idle ones are listed, the busy one is not"
says A "Close 0" 1 "fresh ones are not ticked"
drive A '{"click":"[role=dialog] button","text":"Select all"}'
drive A '{"click":"[role=dialog] button.go"}' 3
R="$(ui A | python3 -c 'import json,sys; print(json.load(sys.stdin)["projects"][0]["sessions"])')"
[ "$R" = "[1, 4]" ] && ok "only those were closed" || bad "rows left: $R"

echo "› the daemon dies"
kill -9 "$(cat "$WORK/A/ptyd/ptyd.pid")"
drive A '{"termInput":"q"}' 1
says A "daemon" 10 "the window says so"

[ "$FAIL" = 0 ] && echo "all passed" || { echo "FAILED (KEEP=1 keeps $WORK)"; exit 1; }
