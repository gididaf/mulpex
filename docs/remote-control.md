# Remote Control (⌘⇧O)

Drive the whole of Mulpex from a phone: every project, every claude's conversation, typing,
answering questions and plans, terminals, starting and closing instances, and push notifications
when a claude needs you. Built 2026-10-07/08 in nine QA'd phases.

## The pieces

```
Mac (src-tauri/src/remote/)  ──wss out──►  relay (crates/mulpex-relay)  ◄──wss──  phone (remote/, a PWA)
                                           mulpex.dreamvps.com, Caddy TLS
```

- **`src-tauri/src/remote/`** — the Mac side. `mod.rs`: state, the connection thread, the
  protocol. `crypto.rs`: pairing + per-connection handshake + sealed frames. `chat.rs`: transcript
  → chat items (`chat_codex.rs`: the same from a codex rollout). `dialog.rs`: AskUserQuestion /
  plan → buttons → keystrokes. `push.rs`: Web Push. `files.rs`: files attached from the phone chat.
- **`crates/mulpex-relay`** — a dumb router (axum). One room per Mac (`host_id`); it also serves
  the phone app. It never looks inside `data`, and must not start to.
- **`remote/`** — the phone app (Svelte, built with `vite build --config remote/vite.config.ts`
  into `remote/dist`, served by the relay). Shares the repo's `node_modules`; its own `tsconfig.json`
  and `svelte.config.js` so `svelte-check --tsconfig ./remote/tsconfig.json` covers it.
- **Desktop UI** — `RemoteDialog.svelte` (on/off, QR, relay address with a Reset back to `DEFAULT_RELAY` shown only when it differs, paired phones + Remove), the
  `Remote · N phones` chip in `TopBar.svelte`, and the `remote-*` event handlers in `App.svelte`.

## Security model

Claudes run with `--dangerously-skip-permissions`, so this is full control of the Mac. Therefore:

- **End-to-end encrypted; the relay reads nothing.** The QR carries the Mac's X25519 public key and
  a one-time pairing secret **in the URL fragment** (never sent to a server). The phone makes its
  own key and proves the QR with `HMAC(secret, device id ‖ device key)`. Every connection then runs a
  Noise-KK-style handshake (three DHs, HKDF-SHA256) and every frame is ChaCha20-Poly1305 with a
  counter nonce. The phone side is `@noble` (WebCrypto only exists on https pages, and the app is also
  served over LAN http while developing); `crypto.rs::tests::matches_the_phone` pins the two
  implementations together with vectors **produced by the phone's code**.
- **A QR works once, for 10 minutes.** Paired phones live in `<mulpex home>/remote/devices.json`
  (0600, public keys only) and can be removed from the dialog; a removed phone's live session is cut
  on the next pass.
- **The relay authenticates the Mac**: the first token to claim a `host_id` owns it; the relay
  keeps only SHA-256 hashes (`/var/lib/mulpex-relay/hosts.json`).
- **On/off survives a restart** (`config.json` `enabled`) — the user asked for it. The top-bar chip
  is what keeps an open door visible.
- Keys: `<mulpex home>/remote/config.json` (host id, relay URL, host key, relay token, VAPID key,
  on/off), all 0600.

## What crosses, and how

- **View** — every project's sidebar rows with status, task, ctx %, and the open dialog. Built in
  `hub.rs`'s loop (only while on), sent when it changes. Each claude row also carries
  `board_open`/`board_unread`/`board_urgent` (its Board badge) and each project a `board_rev`
  and a `docs_rev`.
  The view's `host` is the computer's name (`desktop::hostname`). The phone keeps it with its
  pairing and says it instead of "Mac" ("gidi-dev-mulpex is offline"); an older host sends
  none, and the phone says "the computer".
- **Board** — `board-get {handle}` → `{t:"board", handle, board}`; `board-edit {rid, handle, edit}`,
  `board-on {rid, handle, on}`, `board-image-get {rid, handle, id, offset}` and `board-image-put
  {rid, handle, data, upload, done}` answer as `typed` with a `value`. Images go in chunks (a whole
  one would not fit a relay frame once sealed). Same `Core` methods as the desktop's commands.
  `Board.svelte` (columns as swipeable pages, a card screen, comments, images, attach via the file
  input) re-fetches whenever `board_rev` changes; it opens from a row's `▦ n` badge or the chat
  header's "Board". No column editing on the phone.
- **Docs** — `docs-get {handle}` → `{t:"docs", handle, docs:{pages}}`, without removed pages.
  `Docs.svelte` lists them and re-fetches when `docs_rev` changes; a tap opens the page in the
  phone's browser. The "Docs" button shows only when the host sends `docs_rev`. Read-only.
  → [docs-sheets.md](docs-sheets.md)
- **Chat** — from the transcript `.jsonl` (`handoff_doc.rs::transcript_path`, re-resolved every 2 s since
  an in-TUI `/resume` moves it). Shown: human prompts (`origin.kind == "human"`), assistant text,
  tool calls collapsed with their results joined by id; task-notification wakes and interrupts as
  system lines. Hidden: thinking, `isMeta`, sidechain, all bookkeeping entry types. First load reads
  the last 4 MB / 400 items.
- **Queued messages** — a message typed while the claude is busy goes into Claude Code's queue,
  which the transcript records as `queue-operation` entries: `enqueue` (+content), `dequeue` (oldest
  taken at turn end → later a `user` entry), `remove` (+content; `absorbed_mid_turn` → it exists
  only as a `queued_command` attachment, which is now shown as a user bubble), `popAll` (pulled back
  to edit). `chat.rs::Queue` replays them — notifications too, since a `dequeue` names nothing — and
  sends the human ones as a `queue` item whenever they change; the phone shows them as faded
  "queued" bubbles, hidden while the claude is `waiting` (a killed turn can leave a stale one).
  Replayed against 4,788 real transcripts (41,148 operations): 2 messages left queued.
- **Typing into a claude goes through the desktop**, never straight to the PTY: only the frontend
  can read the input box (`promptbox.ts`), so it refuses onto a draft, into an open dialog, or with no
  prompt on screen, and the reason goes back to the phone. One bracketed paste + `\r` in one write
  (measured exact on claude 2.1.292, multi-line Hebrew included). **Over 900 bytes the message is
  written to `<mulpex home>/remote/inbox/<uuid>.md` and only a one-line pointer is typed** — the root
  rule about >1 KB through a TUI. Control characters are stripped so a message can't end the paste.
  **A "No prompt to type into" refusal carries the reader's reason** (`no › row on screen`, `❯ row 5
  has no rule above it` …) and writes what THIS window's xterm held — every row with its first cells'
  attributes, viewport, cursor — to `<mulpex home>/diag/promptbox/<ms>.txt` (newest 20; ⌘K's refusal
  too). Added 2026-11-02 because a codex refusal could not be reproduced: real codex 0.164 bytes read
  correctly in every state tried, and the phone checks the HOST's xterm, which a remote desktop's
  mirror (the screenshot you'd send) is not. Read the file before changing `promptbox.ts`.
  **The box is read from the live screen (`baseY`), never from what is scrolled into view
  (`viewportY`)** — until v0.58.3 a pane left scrolled up in the host's window hid its box, and the
  phone was refused by an idle claude (viva-la-rts#4114, 2026-11-04; inferred from the code, the
  live app predated the dump).
- **Attaching files** — the chat's 📎 picks any files (25 MB together). On Send each goes up in
  2 MB chunks as `file-put {rid, name, data, upload, done}` (standard base64, like the Board's
  images) and lands in `<mulpex home>/remote/phone-files/<uuid>/<name>` (0700 dir, 0600 file,
  pruned after a week — `remote/files.rs`); the phone then appends `Attached from my phone:` and
  the paths to the message, so the claude reads them itself. A failed send keeps the uploaded
  paths and doesn't upload again. The view's `files: true` says the host takes `file-put`; an
  older host gets "Update Mulpex on the Mac" instead of a request nobody answers.
- **Dialogs** — the `askq`/`plan` hooks save the tool input to `dialog/<id>.json`
  (`mulpex_core::DIALOG_DIR`); the view carries it while the status is `needs`. The answer is turned
  into keys **on the Mac against the file as it is now** (`dialog.rs`, every sequence measured on a
  real claude — see its module doc), and the desktop plays them 250 ms apart after re-checking `needs`.
  **Esc on a dialog fires no hook at all** (measured on claude 2.1.296, both dialogs), so nothing
  cleared `needs`. The phone kept the card up and refused every message ("Answer the open question
  first"), a deadlock, and the desktop row stayed red. `Core::clear_escaped_dialogs` (in the poll
  loop) now reads the transcript of a `needs` claude that has a dialog on file. An `is_error` result
  for the dialog call followed by `[Request interrupted…` sets `waiting`. The same result followed
  by more assistant output (a plan rejected with feedback) sets `working`. A dismissal older than
  the dialog on file (the transcript hasn't caught up yet) doesn't count — see
  [sessions.md](sessions.md) "status words".
  **A question whose options carry a `preview` is drawn side by side** (measured on claude 2.1.296):
  a digit only moves the cursor, Enter picks, and there is no "Type something" row. So the answer is
  digit + Enter, and the phone offers no typed answer for such a question.
- **Terminals** — shells only keep a 256 KB output tail plus taps (`pty.rs::OutputSink::tap`); the
  phone gets the tail, then every byte. The phone feeds them to a **hidden xterm at the desktop's one
  geometry** (the emulator — never resized from the phone) and shows its buffer as **readable 13 px
  text**: wrapped rows joined, re-wrapped to the phone, colors kept, a BiDi paragraph per line.
  Full-screen programs don't survive the re-wrap; that was the user's choice over a tiny exact screen.
  Phone input reaches shells directly (`write_terminal`) — never a claude.
- **Tabs and rows** — the phone shows the desktop's two tab badges (green idle, red needs you,
  muted excluded) and its sidebar order (`ordered()` mirrors `stores.ts::displayOrder`). Long-press
  (0.4 s) + drag reorders (`remote/src/order.ts::dragSort`, touch events — a non-passive
  `touchmove` is what stops the page scrolling under the drag); rows only among siblings, the
  desktop's rule. A drop is sent as `reorder` → `remote-reorder` → `applyProjectOrder` /
  `applySessionOrder`, i.e. committed like a desktop drag, and comes back in the next view. There is
  no phone-local order (a phone-only one shipped for a day; its `mulpex.order` key is deleted).
  **Swipe** left/right on the main screen switches project (`remote/src/swipe.ts`): the page follows
  the finger, a quarter width or a flick commits, the ends stretch and spring back. Vertical
  scrolls, long-press drags and touches at the screen edge (Android's back gesture) are left alone.
  A **header pill** counts unmuted `needs` claudes in *other* projects; a tap jumps to the next one
  in tab order. The chat header shows the claude's **context-window %**, colored like the desktop
  (gray, yellow ≥ 50 %, red ≥ 75 %, muted stays gray).
- **Start / close** — forwarded to the desktop (`remote-action`), the same calls as ⌘T / ⌘⇧T / ⌘W,
  aimed at the phone's project, never moving the Mac's focus. The phone confirms a close. (The message
  is `close-instance`; plain `close` means "leave the chat view".)
- **Compact** — the chat header's Compact / Cancel compact button sends `compact-request`, forwarded
  as `remote-action {action: "compact"}` to the desktop's ⌘⇧K (`lib/compact.ts`); the row's `compact`
  field (the phase) drives the button label and the line under the header. → [sessions.md](sessions.md)
- **Push** — the **Mac** sends Web Push itself (VAPID + RFC 8291 `aes128gcm`, `push.rs`), so neither
  the relay nor the push service can read it. It is **one summary notification, edited in place**
  (`remote/mod.rs::summary_for`): `2 need you · 3 done`, then a line per claude (needs first, "+N
  more" past a cap). **needs you** = every counted claude on `needs` now; **done** = went `working` →
  `waiting` and not yet seen — opening the app sees them (`seen_done`), typing to one removes it.
  Counted: only claudes the user started (no `parent`), never muted ones; nothing on the first view.
  Every notification is **silent** (`silent: true` in `sw.js`, since 2026-10-11); `alert` now only
  re-pops the banner when something is new on either list, and a smaller number is a quiet edit.
  iOS ignores `silent` — there the sound is off only via Settings → Notifications → Mulpex. At
  zero nothing is sent (every push must show a notification, or Android shows its own). Tapping it
  opens the main screen. The service worker still renders an older Mac's per-claude pushes.
  **Nothing in the bar while the app is open**: the Mac skips a phone with a chat open in front (the
  phone reports `visible` on every change, since a minimized Android app stays connected a while),
  the service worker skips any push while an app window is visible, and the app clears its
  notifications on open and on every return. A 404/410 drops the subscription. Encryption was checked against `http_ece` (the library
  `web-push` uses). iOS needs the app on the Home Screen.
- **Keep awake** — `caffeinate -i -w <mulpex pid>` while on: the Mac doesn't idle-sleep, the
  display still does, and a closed lid still sleeps.

## Several hosts on one phone (2026-12-03)

The phone pairs with **each** computer on its own — the Mac, a Linux VM, … — and keeps a
connection to all of them at once. There is no forwarding through the Mac: a VM stays reachable
while the Mac sleeps. Before this the phone kept one pairing (`mulpex.pairing`), and scanning a
second QR replaced the first; that key is now deleted on load (the user chose to re-pair).

- **Storage** — `remote/src/hosts.ts`: `mulpex.hosts` is a list of pairings (host id = the relay
  room, the host's public key, this phone's key for it, `name` from the view, `label` = the
  user's rename). `mulpex.activeHost` remembers the one in front.
- **One `Link` per host** (`link.ts`). A `denied` forgets only that host. Screens (list, chat,
  terminal, Board) always show the **active** host; chat/terminal/Board frames from any other
  host are dropped, `typed` replies match by request id. `visible` goes to every host.
- **Host chips** (`HostChips.svelte`) under the header: one per host with its badges (red needs
  you, green idle) and a connection dot. Tap switches (each host remembers its last project
  tab); long press / right-click → Rename (phone-only label) / Remove (sends `unpair`, which the
  host handles like its dialog's Remove, best effort). `+` takes a **pasted pairing link** (the
  host dialog's Copy link): an installed iOS app never sees a QR code's link, the camera opens
  it in Safari. A link for another relay is refused — the app only talks to its own origin.
- **The "needs you" pill** counts and cycles through every online host's projects, switching
  host when the next one is elsewhere. Swipe stays within the host.
- **Push** — a browser subscription takes exactly ONE VAPID key and every host had its own. Now
  the **phone** makes the key (`hosts.ts::vapidKey`, P-256 via `@noble/curves`) and subscribes
  with it once; each host gets `push-sub {sub, vapid}` (sealed) when its view says
  `push_vapid: true`, stores the scalar on the device (`Device::vapid`) and signs that phone's
  pushes with it (`push::vapid_key_from`; pinned by a vector from the phone's code). A host
  without `push_vapid` is named in an "Update Mulpex on …" note and sent nothing — a
  subscription signed with its own key would only be refused. A subscription made with an older
  host's key is replaced when notifications are turned on. The summary payload carries `host`
  (name) and `host_id`; `sw.js` keeps **one summary per host** (`mulpex-summary-<host_id>`),
  titled `<host> · 2 need you`, and a tap opens that host.

## Async questions on the phone (2026-12-03)

Each claude row in the view carries `questions: [{qid, rev, questions}]`
(`mulpex_core::questions::list`, oldest first) and the view says `questions: true`. The phone shows
them in three places, all one component (`AskList.svelte`, built on the Board's `QForm`): a red
`? N` pill on the row, a foldable list above that claude's chat composer, and a strip on top of
the Board screen (one card expanded at a time, like the desktop). Submit/Dismiss send
`question-answer {rid, handle, id, qid, rev, answers}` / `question-dismiss {rid, handle, id, qid}`
→ `Core::question_answer` / `question_dismiss`, the desktop card's own calls (an edit meanwhile
refuses the answer; the reason shows on the card). An open question counts as **needs you**
everywhere: row word, tab and chip badges, and the push summary (`summary_for` treats a row with
questions as `needs`).

## Roles on the phone (2026-12-24)

Role rows come first; one with nobody on it shows its waiting mail and **Start** (`role-start`, with
the second-computer question). See and start only → [roles.md](roles.md).

## A claude that does not react (2026-12-29)

A row carries `stuck` (rendering.md, "Typing that gets no reaction"); its chat then shows "isn't
reacting to typing" with **Restart** (`restart-instance`, the desktop's own ⌘⇧R path, not asked
twice). Older phone pages ignore the field.

## Another Mulpex as the client

A second Mulpex can pair the same way (the dialog's **Copy link**) and drive this one as a remote
desktop — real terminal mirrors and the whole command surface instead of a phone's view. Shown in
the device list with 💻; same on/off switch. → [remote-hosts.md](remote-hosts.md)

## The relay VM

`mulpex.dreamvps.com`: Caddy (auto TLS) → `mulpex-relay` on `127.0.0.1:8787`, systemd unit
`mulpex-relay`, its own user, `ProtectSystem=strict`. Deploy with
`MULPEX_RELAY_SSH=root@185.145.254.21 scripts/deploy-relay.sh` (key
`~/.ssh/mulpex_relay_ed25519`; by IP because only the IP is in `known_hosts`); it builds the phone app here and the relay **on the VM** with this
repo's `Cargo.lock`. `--setup` (`scripts/relay-setup.sh`) only for a fresh box. A deploy that touches only `remote/`
needs no Mulpex release — the Mac reconnects to the restarted relay on its own.

**Caching.** The relay sends `Cache-Control: no-cache` on everything but the content-hashed
`/assets/` (immutable). Before that it sent none, the browser guessed a lifetime from
`Last-Modified`, and a phone kept opening a two-day-old app for hours after a deploy. `sw.js` also
fetches navigations with `cache: "no-store"`, and on activation reloads open windows once — a
changed `sw.js` is the one file a browser re-fetches past its HTTP cache, which is what un-stuck
phones that had cached the page before the header existed (measured in headless Chrome against a
server caching everything for an hour). Locally:
`target/debug/mulpex-relay --listen 0.0.0.0:8787 --static remote/dist --data <dir>` and set the
dialog's relay address to `http://<lan ip>:8787`.

## Testing it

- `cargo test -p mulpex --lib remote` (protocol, crypto vectors, transcript parser, dialog keys,
  push), `cargo test -p mulpex-relay`.
- **`live_host`** (ignored): a real Mac-side connection serving a fake workspace, transcript
  (`MULPEX_TEST_TRANSCRIPT`), terminal and desktop, against any relay
  (`MULPEX_TEST_RELAY=https://mulpex.dreamvps.com`). Drive the real phone page against it in headless
  Chrome over CDP — that is how every phase was checked before QA, and how two real bugs were found
  that no unit test saw (a constructor-time callback before `conn` existed; a 0×0 geometry).
- Dialog key sequences and typing were measured on a real `claude` on a PTY with an isolated
  `CLAUDE_CONFIG_DIR` and the token resolved through zsh — see
  [verification-log.md](verification-log.md) habits; read answers from the transcript's
  `tool_result`, never the screen.

**Codex rows on the phone:** the wire keeps `kind:"claude"` for every agent row (an old cached PWA opens anything else as a terminal) and adds `agent`. Chat for a codex comes from its rollout through `remote/chat_codex.rs`; there are no dialog buttons for codex (it has no AskUserQuestion). The PWA labels `codex#N` and has a "+ Codex" button. → [codex.md](codex.md)
