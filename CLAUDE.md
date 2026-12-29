# Mulpex (desktop app) — design notes

Native macOS Tauri app hosting multiple coordinated Claude Code sessions. Successor to the
terminal-UI mulpex (`../mulpex-deprecated`). This doc covers what's specific to the desktop
rewrite; the coordination-hub semantics are unchanged from the deprecated project's `CLAUDE.md`
(the hook/mcp/persist modules were copied verbatim).

**This file is the always-loaded part: orientation, vocabulary, and the rules you can break from
anywhere.** Everything else — each subsystem's full story, and the evidence behind it — lives in
`docs/`, indexed below. The `docs/` files are not optional reading; they are *deferred* reading.
Open the one that covers what you are about to change, and note that `src/`, `src-tauri/` and
`crates/mulpex-core/` each carry a small `CLAUDE.md` router that points at the right ones.

**New notes go in the `docs/` page that owns the subsystem, not here.** This file earns its
length back only by staying short; it grew to 2000 lines once already. Something belongs in this
file only if it is orientation you need before you can navigate at all, or a rule you could
break from a file that doesn't mention it — and even then, as a short form linking to the full
reasoning in `docs/`.

## Where things are documented

| File | Covers | Read it before touching |
| --- | --- | --- |
| [docs/ptyd.md](docs/ptyd.md) | `mulpex-ptyd`, the daemon that owns every PTY so claudes and terminals outlive an app restart: who owns what, the stable scratch root, quit vs detach vs crash, adoption (`ptyd-rows.json`), repainting an adopted pane (snapshot / ring from spawn / redraw), `PROTO` and why an update never replaces a running daemon, `latest.json`'s `ptyd`/`ptyd_min`, the TCC measurement | `crates/mulpex-ptyd/*`, `pty.rs` `Session`/`OutputSink`, `ptyd.rs`, `Core::open`, `lib.rs` `teardown`, `updater.ts`, `remote_update.rs`, anything about restarting |
| [docs/rendering.md](docs/rendering.md) | One geometry; RTL/BiDi; light panes (only the last 8 shown have an xterm, the rest are rebuilt exactly); typing that gets no reaction (verdicts, reports, Restart) | `terminals.ts`, `paneSnapshot.ts`, `typing.ts`, `typing.rs`, `OutputSink`, `TerminalView/Pane.svelte`, `styles.css`, any spawn/resize path |
| [docs/frontend.md](docs/frontend.md) | Sidebar order (claudes above terminals), context menu, dropped paths, mute, drag-reorder, tab badges, attention/dock, hub panel, the always-shown side panel (⌘⇧B Board with the open questions in a strip on top, ⌘⇧A opens one · ⌘⇧F Docs · ⌘⇧P Pins · ⌘⇧E Explain) — Board (`hub_board`: one per project, the user's columns + descriptions claudes follow, edits told by themselves ~2 s after the user pauses (real changes only; no UPDATE button since 2026-12-02), question cards = AskUserQuestion's dialog, answered at once, images; in use only while it has columns — no on/off switch, and claudes leave an empty board alone) · Pins · Explain tabs (one global column — every PTY shares one geometry) | `src/lib/components/*`, `stores.ts`, `attention.ts`, `App.svelte` |
| [docs/sessions.md](docs/sessions.md) | One Mulpex per home (`app.lock`; a second launch focuses the first and exits; a restart waits); finding the `claude` binary + login env; status words (`needs`/`working`); watchers vs work in flight (`watchers.txt`, agentalk); failed starts; stable instance numbers; failed restores; ⌘⇧R restart-in-place; ⌘⌥W Wrap Up (`/wrap-up`: check nothing is lost, then close itself or say why not); ⌘⇧K Request Compact (checkpoint note → `/compact` → resume prompt) and the right-click auto-compact rule for an orchestrator and its claudes; the update checkpoint (every claude stops via an app-sent hub message, `checkpoint.json`, wake after relaunch once each listener is up; ⌘⇧Q Checkpoint & Quit removed 2026-11-30) | `instance.rs`, `main.rs`, `claude_bin.rs`, `pty.rs` spawn, `hook.rs` status writes, `persist.rs`, `reap_dead` |
| [docs/hub.md](docs/hub.md) | Idle-wake listener, ⌘⇧D Ask All Claudes (`hub_reply_broadcast`), `hub_set_name`, cross-project `<project>#<n>`, `hub_spawn` + argv task delivery and its hook-side verification, `hub_close`, `hub_send` to a list (`cc`, skipped recipients) or to a sidebar name (`hub_instances` shows names), the Board (`hub_board`: what a claude sees, the outbox, the store, migration from To Do), async questions (AskUserQuestion + `metadata.source: "async"` → hook deny → the Board tab's questions strip → `[async qN]` mail) | `mcp.rs`, `hook.rs`, `registry.rs`, `state.rs` poll-loop handshakes |
| [docs/roles.md](docs/roles.md) | ⌘⇧L Roles: a saved long-lived job of a project — a folder in the repo (`mulpex/roles/<slug>/`), a fixed sidebar row and number that outlive its claude; drafts, converting a claude, Start, hand over, diff + Undo, mail that waits; empty roles are rows without a process | `roles.rs` (both crates), `state/role_ops.rs`, `RolesTab/RoleDialog/RoleCard.svelte`, `lib/roles.ts`, `hub_role`, `reap_dead`, `next_id` |
| [docs/shell-terminals.md](docs/shell-terminals.md) | ⌘⇧T shells, `vtgrid` transcript + screen frames, `hub_terminal_*`, is-a-command-running, killing jobs | `vtgrid.rs`, `termlog.rs`, `SessionKind`, the daemon's `DSession::kill` + `procs.rs` (tty sweep, kill sequence), terminal MCP tools |
| [docs/remote-peers.md](docs/remote-peers.md) | `hub_remote_open`, base64-argv task delivery + its 32 k cap, the `<<<MPX …>>>` marker, screen-only reads | `remote.rs`, the remote watcher in `state.rs` |
| [docs/explain.md](docs/explain.md) | ⌘⇧E Explain: the side panel's Explain tab is a `/btw`-style chat about a claude's conversation, answered in simple Hebrew; a hidden Sonnet `--fork-session` of the conversation writes it (streamed, markdown sanitized, hard RTL); follow-ups `--resume` that fork (cache: $0.12 vs $0.91 for a re-fork), which Mulpex deletes on close; gated on the transcript file, not `worked`. Replaced Explain Selection (2026-11-30), `/explain` (2026-10-08) and the Explainer panel before it | `explain.rs`, `explain_prompt.md`, `lib/explain.ts`, `ExplainTab.svelte`, `lib/markdown.ts`, `Core::explain_target` |
| [docs/saves.md](docs/saves.md) | ⌘S Save Session copies the claude's conversation (`.jsonl` + sidecar folder) into the repo's `mulpex/sessions/` (self-ignoring `.gitignore`, never committed) after a read-only popup where Sonnet names it, describes it in Hebrew and says whether it is IN PROGRESS + waiting for what (Esc kills it; Save anyway on failure), the claude keeps running; ⌘T offers the unfinished ones not open in a row before starting a new claude (keyboard-driven, D = done); ⌘L lists them (IN PROGRESS first; description, waiting line, prompts + last reply) and resumes one (copy put back only if longer than this machine's). A disk icon on a saved row turns amber once there is a turn to re-save. Replaced the Opus handoff-doc pipeline, Guides and Import Docs (2026-11-30) | `saves.rs`, `SaveDialog.svelte`, `LoadDialog.svelte`, `NewClaudeDialog.svelte`, `App.svelte::newClaude`, `Core::spawn_instance_resuming` |
| [docs/docs-sheets.md](docs/docs-sheets.md) | ⌘⇧F Docs: each project's list of Docs/Sheets pages (`docs.dreamvps.com`, `sheets.dreamvps.com`), opened live in the side panel; `hub_docs` list/create/add, preferred over Artifacts; links caught by the hook; remove = hide, only by the user; the store is 0600 because a link is the credential; macOS page dialogs | `docs.rs`, `doclink.rs`, `webdialogs.rs`, `DocsTab.svelte`, `lib/docs.ts`, `hub_docs`, `lib.rs::build_window` |
| [docs/secrets.md](docs/secrets.md) | ⌘K Secrets: KEY=VALUE rows → a 0600 `.env`; only `🔑 KEY` is typed, and the path + rules ride every turn as hidden hook context; one-off (scratch dir, gone when the claude closes) vs saved (`<mulpex home>/secrets/`, global or project-only, refs); the shared file format | `secrets.rs` (both crates), `SecretsDialog.svelte`, `commands.rs` `secrets_*`, the `userpromptsubmit` note |
| [docs/live-token.md](docs/live-token.md) | Mulpex ▸ Live Token…: a proxy in the PTY daemon (`ANTHROPIC_BASE_URL=http://127.0.0.1:<port>/<secret>`) puts the machine's token on every claude's API requests, so an account switch needs no restart. The account comes from the user's Claude Token Manager (`~/.claude-token-manager/curlcfg` = on; the popup lists its accounts and switches the machine, `GET/POST /machine/account(s)`, opt-in per machine there); Mulpex's own refresh (not `refresh.sh`, which leaked 12 k temp tokens); one account per machine, no pins (removed 2026-11-30); host-scoped. Why not `ANTHROPIC_UNIX_SOCKET` (TLS over the socket), why the env token stays real | `live_token.rs`, `LiveTokenDialog.svelte`, `live_token::spawn_env` in `pty.rs`/`headless.rs`, the daemon's `daemon/live_token.rs` |
| [docs/system-replace.md](docs/system-replace.md) | Mulpex ▸ System Text Replacements…: OLD→NEW rules on the system text, applied by the daemon's proxy (`/r/<set>` in the claude's base URL; the Bun-preload adapter died with Claude 2.1.346); each rule ticked per agent — a codex goes through `openai_base_url=…/codex` (HTTP **and** its WebSocket, never Live Token) and `mulpex-ptyd codex --replace OLD NEW` does it in any terminal; off by default and then zero changes; global + host-scoped; next launch only; never headless runs; per-rule match counts + "Last sent" (each row's system text as it went out); **View system prompt** (a hidden claude/codex caught by an in-app proxy, no tokens, rules or not); an old daemon refuses the launch (quit once) | `system_replace.rs`, `system_view.rs`, `crates/mulpex-ptyd/src/daemon/replace.rs` + `view.rs` + `codex_proxy.rs` + `codex_cli.rs`, `mulpex-core`'s `codex_replace.rs`, `SystemReplaceDialog.svelte`, the Claude arm of `pty.rs::Session::spawn` and `codex_command` |
| [docs/remote-control.md](docs/remote-control.md) | ⌘⇧O Remote Control: a phone PWA drives every project through a relay (`mulpex.dreamvps.com`); QR pairing + end-to-end encryption (the relay reads nothing); chat from transcripts; typing via the desktop's prompt check (>900 B → a file); dialogs as buttons → measured keys; terminals as readable text over a hidden same-geometry xterm; start/close; Web Push sent by the Mac; keep-awake; on/off persists | `src-tauri/src/remote/*`, `crates/mulpex-relay`, `remote/`, `RemoteDialog.svelte`, the `remote-*` handlers in `App.svelte`, `OutputSink::tap`, the `dialog/` hook file, `scripts/deploy-relay.sh` |
| [docs/remote-hosts.md](docs/remote-hosts.md) | Mulpex ▸ Connect to Remote Mulpex…: this Mulpex drives another (a Linux VM) over the Remote Control relay — host switcher, handles `slot·2^32+h`, real terminal mirrors (ring + resize markers, xterm-serialized snapshot at an exact stream offset), the geometry lease, the command allowlist, uploads, headless two-app test; hosts update before the Mac, and only when the link's wire fingerprint changed | `remote/client.rs`, `remote_update.rs`, `wire.rs`, `remote/desktop.rs`, `remote/rpc.rs` (classify every new command!), `hosts.ts`, `remoteHosts.ts`, `HostSwitcher.svelte`, `OutputSink` taps, `scripts/test-remote-hosts.sh` |
| [docs/packaging.md](docs/packaging.md) | Helper sidecar bundling, TCC + signing identity, the DMG Finder race (`CI=true`), auto-update, teardown | `tauri.conf.json`, `scripts/release.sh`, `lib.rs` `RunEvent`, anything about shipping |
| [docs/linux.md](docs/linux.md) | The Linux port: Super = ⌘, no native menu (the webview claims every shortcut via `lib/linuxKeys.ts` and draws a menu bar, `components/MenuBar.svelte`), Super+C/V clipboard, `/proc` process sweeps, title-bar badge, AppImage + deb signed on the Mac; the page crashing (WebKit's memory killer off, reload, panes rebuilt from the ring, `crashed.html` after 3 in 5 min) | `menu.rs` (every new shortcut also goes in `linuxKeys.ts`, every new item in `MenuBar.svelte`), the daemon's `procs.rs` process sweeps, `platform.ts`, `tauri.linux.conf.json`, `scripts/release-linux.sh`, `webcrash.rs` |
| [docs/codex.md](docs/codex.md) | Codex as a second agent kind: the `Agent` abstraction (one function per concern, Claude golden-tested), the measured Codex 0.149.1 facts (per-launch `-c hooks.*`, MCP `env` table, `developer_instructions`, the trust-table and update-check flags, `Bash`/`apply_patch` tool names), the scratch-dir files codex hooks write, waking via `codex queue` + the ack, ⌘⌥T new codex, ⌘⌥S Continue in Codex/Claude (handoff), the documented gaps | `agent.rs`, `codex.rs`, any `Agent`-taking function, `wake.rs`, `handoff.rs`, `headless.rs`, `agent_transcript.rs`, `chat_codex.rs`, `promptbox.ts` |
| [docs/local-coder.md](docs/local-coder.md) | ⌘⌥L Local Coder (`local#N`): Claude Code on the self-hosted model (`llm.dreamvps.com`) — `Agent::Local` whose `cli()` is Claude, the spawn env that strips every Anthropic credential and bypasses Live Token, `--model sonnet`; Local Coder ▸ Connect… (invite code `mpxlc1.…`, per host) / Invite… / Manage Keys… (admin Mac only); hub_spawn `agent:"local"` (only when the user asks) and its error reporting; an admin Mac auto-keys connected remote hosts | `local_coder.rs`, `LocalCoderDialog.svelte`, `agent.rs`, the Local arm in `pty.rs`/`headless.rs`, `provision_host` in `remote/client.rs` |
| [docs/verification-log.md](docs/verification-log.md) | What was actually measured/driven, and what was NOT | Before claiming something is verified, or re-testing something |

## The key idea

**xterm.js is the terminal emulator.** The old TUI needed `vt100` + `tui-term` only to composite
Claude's ANSI output into a ratatui sub-rect; in the browser xterm.js does that. So the backend
is a **raw byte pipe** (PTY bytes → `term.write`; xterm `onData` → PTY writer). That deleted
`ratatui`/`crossterm`/`tui-term`/`vt100`, all key-encoding (`keymap.rs`), mouse-selection,
manual scrollback, and the Kitty/Ctrl keybinding workarounds. Everything that makes mulpex
*mulpex* — the hook coordinator, MCP hub, persistence, file IPC — is UI-independent and was
reused unchanged.

## Layout (Cargo workspace + Svelte frontend)

```
crates/mulpex-core/   headless lib: hook, mcp, persist, config (copied verbatim from the TUI)
                      + termlog (the terminal-transcript header, written by the app and
                        parsed by the helper — the one format both processes must agree on)
                      + rules (HUB_RULES/PLANNING_RULES/spawn_prompt) and state_dir
                        (the scratch-dir layout) — the two things a second host would
                        otherwise copy, so they live here and must stay byte-identical
                      + listen (the hub listener's 1 Hz inbox watch — the loop HUB_RULES
                        used to spell out for the model to retype)
                      + statusline (saves claude's context-window % to `ctx/<id>` for the
                        sidebar, then runs the person's own statusline)
                      + secrets (the ⌘K `secrets/<id>/` layout the app writes and the
                        hook announces — docs/secrets.md)
                      + agent + codex (the `Agent` type and every Codex launch fact —
                        docs/codex.md)
                      + roles (`roles.json`: what hooks and hub tools know about
                        the project's roles — docs/roles.md)
                      + send (`mulpex-helper send`: a script outside any claude
                        drops mail and wakes an instance — docs/hub.md)
                      + wrapup (the Wrap Up text: ⌘⌥W mail and the `/wrap-up` skill — docs/sessions.md)
                      + questions (async AskUserQuestion cards: the hook saves them,
                        hub_question_edit/cancel change them, the app answers — docs/hub.md)
crates/mulpex-helper/ bin: `hook <event>` / `mcp` / `listen` / `statusline` / `send` dispatch → mulpex-core
                      (there was a `crates/mulpex-cli/` here — `mpx`, a second host over
                       tmux — deleted 2026-09-17; see the note under this block)
crates/mulpex-ptyd/   lib + bin: the PTY daemon — owns every PTY, child, output ring, shell
                      recorder (`vtgrid`, moved here) and the Live Token proxy, so they
                      outlive the app; `procs` (process table + kill sequence), `proto`,
                      `client` (the app's side) — docs/ptyd.md
crates/mulpex-relay/  bin: the Remote Control relay (runs on the VM; routes sealed frames,
                      serves the phone app) — docs/remote-control.md
src-tauri/            the Tauri app (Rust backend)
  src/main.rs, instance.rs  `--version`/`--help`; one Mulpex per home (`app.lock`, a second
                      launch focuses the first and exits) — docs/sessions.md
  src/pty.rs          Session = one claude, codex OR shell (SessionKind) on a PTY the
                      DAEMON owns; builds argv/env, mirrors the output ring, streams
                      to a frontend Channel, rebuilds an adopted pane (`compose`)
  src/ptyd.rs         the daemon connection, starting it, exit modes (quit / detach),
                      pane snapshots, `update_survives` — docs/ptyd.md
  (vtgrid.rs moved to crates/mulpex-ptyd: the daemon records shell transcripts now)
  src/state.rs        Workspace = N open projects (Vec<Core> + active handle + the ONE
                      geometry every PTY spawns at); each Core = one project + sessions
                      + its OWN scratch dir; reap/persist/hub-read
  src/commands.rs     #[tauri::command] surface (session cmds carry a projectHandle)
  src/hub.rs          200ms poll over ALL projects → emits handle-scoped hub-update /
                      session-exited / sessions-changed (+ projects-changed)
  src/saves.rs        ⌘S Save / ⌘L Load: copies a conversation into the repo's
                      `mulpex/sessions/` and resumes it — docs/saves.md
  src/handoff_doc.rs  the ⌘⌥S handoff doc writer + links file, and shared headless
                      helpers (`failure_reason`, `transcript_path`, `repo_root`)
  src/explain.rs      ⌘⇧E Explain: a Sonnet fork answers questions about the conversation in
                      Hebrew, follow-ups resume it, the fork is deleted on close — docs/explain.md
  src/secrets.rs      ⌘K Secrets: writes the 0600 `.env` files — docs/secrets.md
  src/system_replace.rs  System Text Replacements: OLD→NEW rules on interactive claudes' and
                      codexes' system text, applied by the daemon's proxy — docs/system-replace.md
  src/system_view.rs  "View system prompt": catches a hidden agent's prompt — docs/system-replace.md
  src/local_coder.rs  ⌘⌥L Local Coder: config, invites, server + admin calls, the spawn env,
                      remote-host setup — docs/local-coder.md
  src/live_token.rs   Live Token: the machine's Token Manager account, switched from the
                      popup, pushed to the daemon's proxy — docs/live-token.md
  src/remote_update.rs  an update orders connected hosts to update first; wire.rs is the
                      fingerprint that says whether they must — docs/remote-hosts.md
  src/pins.rs         ⌘⇧P pins, one per instance, saved per project — docs/frontend.md
  src/board.rs        the Board (hub_board): one per project — columns, cards, comments,
                      images, question cards, the outbox, store, To Do migration —
                      docs/hub.md + docs/frontend.md
  src/roles.rs, state/role_ops.rs  ⌘⇧L Roles: the store, the folders, the texts claudes get;
                      who holds one, Start, hand over — docs/roles.md
  src/docs.rs         ⌘⇧F Docs & Sheets: each project's list of pages; webdialogs.rs gives
                      pages alert/confirm/prompt on macOS — docs/docs-sheets.md
  src/remote/         ⌘⇧O Remote Control, the Mac side: connection, crypto, chat, dialogs,
                      push — docs/remote-control.md; and Remote Hosts (client.rs drives
                      another Mulpex, desktop.rs + rpc.rs serve one) — docs/remote-hosts.md
  src/checkpoint.rs   the update checkpoint + the wake after relaunch — docs/sessions.md
  src/wake.rs, handoff.rs, headless.rs, agent_transcript.rs  Codex: ringing a codex,
                      ⌘⌥S hand-off, headless runs per agent, reading either transcript
                      — docs/codex.md
  src/spawnprint.rs   what marks a running claude ↻ outdated (rules/tools changed since
                      its spawn) — docs/frontend.md
  src/typing.rs       does an agent react to typing: the verdict + its report — docs/rendering.md
  src/idle.rs         Close Idle Terminals… — docs/shell-terminals.md
  src/webcrash.rs     a crashed page reloads itself; Linux memory killer off — docs/linux.md
  src/broadcast.rs    ⌘⇧D Ask All Claudes: one question to every claude, answers via
                      `hub_reply_broadcast`, a Sonnet summary — docs/hub.md
  src/menu.rs         native ⌘ menu; ids forwarded to the frontend as a `menu` event
  src/project.rs      recents + open-project set (~/.mulpex/recents.txt, open.txt)
  src/snapshot.rs     serde types shared w/ frontend (adds ProjectHandle, WorkspaceInfo)
src/                  Svelte/Vite frontend
  lib/terminals.ts    TerminalManager: a container per session keyed by (project,id), an
                      xterm for the last 8 shown (light panes), central resize
  lib/paneSnapshot.ts a pane serialized at an exact stream offset, and back — docs/rendering.md
  lib/typing.ts, typingWatch.ts  the one way into a PTY; says when typing did not arrive
  lib/ipc.ts          typed command/event/channel wrappers
  lib/stores.ts       per-project state map + derived active-project projections (PTY bytes bypass)
  lib/updater.ts      update check/download/apply + the cross-project busy-session count
  lib/pins.ts         ⌘⇧P: reads an xterm selection with its colours (also ⌘⇧E's reader)
  lib/rightPanel.ts   the always-shown side panel: width/tab (Board + questions · Docs · Roles · Pins · Explain)
  lib/board.ts        Board mirror of the backend; edits, chunked images, drops
  lib/questions.ts    async questions per project; the Board tab's strip (`QuestionsStrip.svelte`)
  lib/liveToken.ts    Live Token status per machine, for the bottom bar + the popup
  lib/roles.ts        ⌘⇧L Roles mirror of the backend
  lib/docs.ts         ⌘⇧F Docs mirror of the backend
  lib/explain.ts      ⌘⇧E panel state; lib/markdown.ts sanitizes what the panel renders
  lib/components/*     ProjectTabBar, CommandPalette, TopBar, InstanceList, HubPanel,
                      TerminalPane/View, MessageReader, Rename, RightPanel (BoardTab + CardOverlay, DocsTab, PinsTab, ExplainTab),
                      SaveOverlay, SecretsDialog, ContextMenu, UpdateBanner…
scripts/release.sh    signed build → draft release → Linux build adds itself → publish (docs/packaging.md)
scripts/release-auto.sh  the same, unattended from the VM: bump + push + the Mac's GitLab runner
                      runs release.sh (ci/mac-release.gitlab-ci.yml; docs/packaging.md)
scripts/tauri-dev.sh  `npm run tauri:dev`: free Vite port + a home per worktree (`~/.mulpex-dev-<folder>`)
scripts/deploy-relay.sh  Remote Control relay + phone app → the VM (docs/remote-control.md)
remote/               the phone web app (PWA) for Remote Control
docs/                 the deferred half of these notes — see the table above
```

`src/`, `src-tauri/` and `crates/mulpex-core/` each hold a short `CLAUDE.md` router listing the
`docs/` pages and the directory-local traps that apply when you're editing there.

**There was a second host, `mpx` (`crates/mulpex-cli/`) — Mulpex over tmux, for working via ssh.
It was deleted on 2026-09-17** because having two things called Mulpex confused every conversation
about either. `mulpex-core` still exists for the reason that outlived it: the app and the **helper**
are different processes sharing state only through files, so anything both must agree on
(`HUB_RULES`, the scratch-dir layout, `termlog`'s header) has exactly one copy. `SessionStore::in_home`
is kept deliberately even though its second caller is gone (see the invariants below), and the
`docs/verification-log.md` entries measuring `mpx` are history, not current behavior.

## Why the hub listener is a plugin monitor, and not the model's job

`hub_send` writes `inbox/<id>/<uuid>.json` and nothing else, so something has to be *watching* that
directory on the instance's behalf. That something is `mulpex-helper listen` — and since
2026-09-20 **Claude Code arms it, not the model**. Every `claude` is spawned with
`--plugin-dir <state_dir>/plugin`, a plugin named `mulpex` that Mulpex *generates* beside
`settings.json` and `mcp.json`, whose `monitors/monitors.json` declares the listener. It starts at session start
and on `--resume`, costs no turn, and does not expire.

**What it replaced.** A model-armed `Monitor` is capped at 30 minutes and has no `persistent`
option (server-side flag `tengu_breezy_crescent`, live 2026-09-14; `anthropics/claude-code#94553`
and #94393, both open with no Anthropic reply). Every instance therefore woke twice an hour purely
to re-arm — a turn, a tool call and a line of pane noise each time — and the user watched three
panes fill with `Monitor started` / `Listener re-armed` and nothing else. Measured on a real
`claude` 2.1.278 PTY on 2026-09-20: a plugin monitor ticking once a minute delivered **36/36 ticks
over 35 minutes, zero expiry notices, same pid**, while the session's own tool-armed listener died
at exactly 30:00 in the same half hour. The monitor process inherits the spawn env
(`MULPEX_STATE_DIR`, `MULPEX_INSTANCE_ID`) and `${VAR}` substitution works in its command, which is
what lets one generated file serve every instance like the other two.

**Nothing is installed.** "Plugin" here is a folder shape Claude Code reads, not someone's
software: two JSON files in the scratch dir, running our own helper. It ships with the app.

**The teeth.** Plugin monitors are an *experimental* component, and a dead one is never restarted —
so the arm nudge stays as the **crash-only fallback**, still gated on `armed/<id>`'s heartbeat and
therefore silent unless the monitor is genuinely gone — plus the turn on which Claude Code reports a
Monitor ending, judged by whether any listener process still holds `listeners/<id>` (the dead
listener touched the heartbeat a second ago; `hook::listener_survives_expiry`). `HUB_RULES` now tells instances *not* to arm
one (two listeners deliver every message twice), and `quietturn/<id>` still exists to keep the rare
fallback re-arm from spending a Sonnet call on nothing. → [docs/hub.md](docs/hub.md)

**A host-typed "doorbell" replaced this between 2026-09-17 and 2026-09-19 and was reverted.** It
had the poll loop type `<<<MPX>>> 1 new hub message(s)` into an idle pane instead of arming
anything, behind three gates (`waiting` only, empty input box, once per batch). It measured 12–82 ms
end to end and deleted the whole re-arm burn — and then **mail stopped arriving**, which is the one
thing the mechanism exists to do, and which a gate that silently declines to ring looks exactly
like. Reverted on the user's instruction. The measurements are kept in
[docs/verification-log.md](docs/verification-log.md); do not read them as current behavior, and do
not reintroduce the doorbell without first solving *delivery you can see* — a ring that does not
happen has to be as visible as one that does.

## The helper (why it's a separate binary)

Child `claude` processes invoke `<helper> hook <event>` and `<helper> statusline` (from
`settings.json`) and `<helper> mcp` (from `mcp.json`) **by absolute path** — `claude`, not Tauri, spawns them. A `PreToolUse` hook
forks on every Read/Write/Edit/Bash and the MCP server is long-lived per instance, so the helper
must be tiny and fast to exec. It links only `mulpex-core` (~1.8 MB vs the ~29 MB app).

**Path resolution** (`lib.rs::resolve_helper_path`): `current_exe().parent().join("mulpex-helper")`
— works in `tauri dev` (`target/<profile>/`) and in the bundled `.app` (`Contents/MacOS/`).
Claudes don't run that one: `ptyd::stable_helper` copies it to `<mulpex home>/bin/` on every launch,
because a claude outlives the app bundle now (docs/ptyd.md). The absolute path is substituted for `__MULPEX_BIN__` in the config templates **before every spawn**,
not just when a project opens (`mulpex-core`'s `state_dir.rs::write_state_dir`) — the scratch dir
lives in `$TMPDIR` and macOS purges it out from under a long-running Mulpex. See
[docs/sessions.md](docs/sessions.md#the-scratch-dir-is-rebuilt-before-every-spawn).

Bundling it as a **signed sidecar** is what keeps hooks working in the shipped `.app` — an unsigned
helper is SIGKILLed by Gatekeeper and **every hook then fails open silently**. Details in
[docs/packaging.md](docs/packaging.md).

## Data flow

- **PTY → frontend:** per-session `tauri::ipc::Channel<String>` carrying **base64** chunks
  (`pty.rs::OutputSink`, decoded in `terminals.ts`), plus `{`-prefixed `snap`/`r` control frames
  that rebuild a pane the daemon kept (docs/ptyd.md). Before the frontend attaches (restored
  sessions paint immediately on `--resume`), output is **buffered** and flushed on
  `attach_session` — race-free under the sink mutex.
- **frontend → PTY:** `send_bytes(id, data)` from xterm `onData` (UTF-8 encoded). The one manual
  key carve-out is **Shift+Enter / Option+Enter → `\x1b\r`** (`attachCustomKeyEventHandler`) —
  meta-Return, the sequence `/terminal-setup` installs for VS Code (`sendSequence "\x1b\r"`) and
  Terminal.app ("Use Option as Meta"). Claude accepts a bare `\n` too; ESC+CR is preferred only
  because it's the documented one. Both bytes must reach the PTY in **one write** (`send_bytes`
  → `write_all`): split across reads, Claude consumes the lone ESC and the CR then submits.
  `macOptionIsMeta` covers Option word-motions.

  **The handler must call `e.preventDefault()`** — this is the whole fix, not the byte choice.
  Returning `false` makes xterm bail out of `_keyDown` *before* setting `_keyDownHandled`, and it
  does not cancel the event on that path. The browser therefore still fires `keypress`, and
  xterm's `_keyPress` (which short-circuits only on `_keyDownHandled`) turns charCode 13 into a
  `\r`. So the PTY got our newline **and then a submit** — the newline was inserted and the
  message sent in the same keystroke, which is what "Shift+Enter sends the message" was. The
  `keypress` arm of the handler is a second line of defence. Option+Enter accidentally worked
  throughout, because `_keyPress` already ignores keys with `altKey` set.
- **hub state:** the 200 ms poll walks **every open project**, reads each one's scratch-dir files
  into a `HubSnapshot`, and emits a **handle-scoped** `hub-update {handle, snapshot}` on change;
  the frontend keys it into that project's slice, and the sidebar/hub panel are a reactive
  projection of the *active* project. Reaping (with `bounce_dead_inbox`, peer-list rewrite,
  persistence) is **single-sourced in the poll loop** — an explicit ⌘W close just `kill()`s and
  lets the next reap emit `session-exited {handle, id}`, identical to a self-exit.

## Multiple projects (Workspace)

Mulpex hosts **several projects at once in one window** and switches between them instantly. The
single `Core` is now one of N owned by a `Workspace` (`state.rs`: `Mutex<Workspace>` replacing
`Mutex<Option<Core>>`), each with a **monotonic `ProjectHandle`** (never reused after close, so a
stale reference resolves to a no-op) and its **own scratch dir** `temp/mulpex-<daemon pid>/<project_key>/` (docs/ptyd.md).

- **Hub isolation is free:** the hub is scoped entirely by `MULPEX_STATE_DIR`, passed per session
  in `pty.rs::Session::spawn`, so a per-project `state_dir` isolates each project's hub with no
  other change — instances only coordinate with peers in the *same* project. Instance ids stay
  per-project (each numbers 1,2,3…), so every session command carries a `projectHandle` and every
  hub event is handle-scoped; `(handle, id)` disambiguates.
- **Commands:** `bootstrap()` (replaces `current_project`) returns a `WorkspaceInfo { projects,
  active }`; `open_project` dedups canonically (re-activates if already open) and emits
  `projects-changed`; `close_project` tears the project down + re-picks the active neighbor;
  `switch_project` sets the active handle. Session cmds (`attach/create/close/rename/send_bytes/
  resize/focus_session`, `get_hub_snapshot`) all take `projectHandle`.
- **Frontend:** `stores.ts` holds a `Map<handle, ProjectState>` + `activeProjectHandle`; the
  classic `sessions/statuses/tasks/hub/activeId/project` stores are **derived read-only
  projections of the active project**, so the sidebar/hub components are unchanged. Navigation is a
  persistent **`ProjectTabBar`** (click / `+` open / ✕ close) plus a **`⌘P`
  `CommandPalette`** fuzzy switcher (drag-and-drop no longer opens projects — see
  [docs/frontend.md](docs/frontend.md)). `TerminalManager` keys xterms by `(handle,id)` and keeps
  an xterm only for the last few shown, across all projects; exactly one is visible globally.
- **Persistence:** the open-project set is saved to `~/.mulpex/open.txt` (distinct from
  `recents.txt`) on open/close; on launch every project reopens (`--resume`).

## Keyboard

Native macOS menu accelerators (⌘T/**⌘⇧T**/⌘W/⌘R/**⌘⇧R** restart instance/**⌘S** save session/**⌘L** load session/**⌘⇧E** explain/**⌘K** secrets/**⌘⇧P** pin selection/**⌘⇧B** board/**⌘⇧F** docs/**⌘⇧L** roles/**⌘⇧A** questions/**⌘⇧K** request compact/**⌘⌥W** wrap up/**⌘⇧D** ask all claudes/**⌘⇧O** remote control/⌘M/⌘⇧M/⌘[ ⌘]/⌘O/⌘Q, plus **⌘⇧W** close project,
**⌘⌥T** new codex, **⌘⌥L** new local coder, **⌘⌥S** continue in the other agent (both also claimed in the webview by `e.code`), **⌘⇧] / ⌘⇧[** next/prev project, **⌘⇧← / ⌘⇧→** move the active project's tab and
**⌘⇧↑ / ⌘⇧↓** move the focused instance's sidebar row, **⌘⌥[ / ⌘⌥]** previous/next remote host —
claimed in the webview by `e.code` too, since Option changes the bracket's character) are intercepted
by the menu before xterm; Claude never uses ⌘, so there's zero collision. **⌘P** (the project
quick-switcher) is *not* a menu accelerator — it's handled in the webview (`svelte:window` keydown,
`preventDefault` stops the print dialog). That arm excludes Shift, since ⌘⇧P is Pin Selection
(declared in the menu and also claimed in `onGlobalKey`, like ⌘⇧[ / ⌘⇧]).

**A menu accelerator is not reached while the terminal has focus.** Observed: ⌘⇧← / ⌘⇧→ move the
project tab with the sidebar focused and do nothing with the terminal focused. Keys then land on
xterm's hidden textarea, where ⌘⇧←/→ is a standard AppKit text-selection command
(`moveToLeftEndOfLineAndModifySelection:`) — WebKit performs it and reports the event handled, so
AppKit never falls through to the main menu. Since focus is almost always in the terminal, an
accelerator that competes with a text-editing binding is effectively dead.

So **⌘⇧] / ⌘⇧[, ⌘⇧← / ⌘⇧→ and ⌘⇧↑ / ⌘⇧↓ are declared in the menu but claimed in the webview**
(as are ⌘⇧P / ⌘⇧B / ⌘⇧F / ⌘⇧L / ⌘⇧A / ⌘⇧E / ⌘⇧K / ⌘⇧D)
(`App.svelte::onGlobalKey`), where a DOM keydown runs *before* that default action. Matched on
`e.code` — `e.key` is `}`/`{` for the brackets and layout-dependent. Why the brackets failed is
*not* established (they are not a text-editing binding; AppKit matching a shifted-punctuation key
equivalent against the shifted character `}` is only a hypothesis). Declaring both is deliberate
and cannot double-fire: whichever layer claims the key consumes it. The arrows guard
`inTextField` so the rename box and the palette query keep the real selection gesture — xterm's
helper textarea is excluded from that check, since its selection is never rendered.

**Move Project Left/Right use arrows, not another bracket pair** — an arrow key equivalent is a
function key with no shifted variant, so it sidesteps the (suspected) bracket problem entirely.

Moving is **clamped, not wrapped** (the edges are a no-op), unlike ⌘⇧[ / ⌘⇧] cycling: a tab
teleporting from one end of the strip to the other reads as a mistake. It commits through
`applyProjectOrder`, the same path a tab drag uses, so it persists to `open.txt` and remaps ⌘1–⌘9.

**⌘⇧↑ / ⌘⇧↓ (Move Instance Up/Down) is the same thing one axis over**: the focused sidebar row
slides one slot, clamped, committing through `applySessionOrder` — the path a row drag uses — so it
persists and ⌘[ / ⌘] cycle the new order. The clamp is `stores.ts::stepSlot`/`clampToGroup`, not
just the list ends: a row moves only among its **siblings** — inside its own block (unmuted claudes /
muted claudes / terminals) and, for a nested claude, under its own spawner — carrying its whole
family with it and stepping over a sibling's family, never into it. `displayOrder` re-applies on
top of any committed order, so a cross-boundary move would snap back on the next poll.

**⌘M is Mute Session; the message reader moved to ⌘⇧M.** ⌘M has a *third* claimant nobody
declares: muda hard-binds `PredefinedMenuItem::minimize` to ⌘M and exposes no accelerator setter.
Two items on one key means the earlier menu silently wins (the app already ships that collision —
File ▸ Close Session and Window ▸ Close Window both claim ⌘W), which would leave the Window menu
advertising a ⌘M that mutes. So **Minimize is a custom item with no accelerator**, handled in
`App.svelte` via `getCurrentWindow().minimize()`. Don't "restore" the predefined one.

Mute is a **`CheckMenuItem`**, and muda flips a check item's own state *before* dispatching the
event — so the tick has to be pushed back from the frontend (`set_mute_menu_checked` →
`menu::set_mute_checked`, which walks one level into the Session submenu because `Menu::get` only
searches direct children). `App.svelte::syncMuteMenu` dedups that IPC call, since its trigger
re-runs on every 200 ms hub poll; the one `force` case is a ⌘M with no session focused, where muda
has ticked an item we never wrote and the dedup would otherwise never clear it.

**⌘1–⌘9 select the Nth open *project*, not the Nth session** (menu ids `project_<n>`, File menu).
Projects are the top-level thing you switch between — sessions have ⌘[ / ⌘] and the sidebar — and
⌘N-selects-a-tab is the browser/terminal convention the tab bar already implies. The index is the
`projects` Map's insertion order, which is exactly what `ProjectTabBar` renders, so ⌘3 is always
the third visible tab.

**On Linux there is no native menu**: `src/lib/components/MenuBar.svelte` draws one in the
window, and `src/lib/linuxKeys.ts` maps Super chords to the same menu ids, so a command or
shortcut added to `menu.rs` must be added to both → [docs/linux.md](docs/linux.md).

Everything else (arrows, Ctrl+C, Esc, Shift+Enter) flows straight to the focused terminal.
Copy/paste/select-all are predefined Edit-menu items macOS routes to the focused xterm textarea.

## Vocabulary (fixed — use these words)

- **project** — one entry in the project tab bar, named by its folder (`cloud`, `central-one`).
- **instance** — one sidebar row: a claude, a **codex**, a **local coder** or a terminal. Written
  **`claude#1`**, **`codex#2`**, **`local#3`**, **`term#5`** (one number space — the hub accepts
  `codex#2`, `claude#2` or `2` alike),
  no space, in prose, tool descriptions, `HUB_RULES` and error strings. Not "session", not "peer
  #3".

The code used instance/session/peer/terminal-id interchangeably until this was settled; one
vocabulary is what lets an address like `central-one#3` be read without guessing. The sidebar
itself still renders `claude #1` with a space (`InstanceList.svelte`); only the written/address
form drops it.

## Lifecycle

- **Startup:** `lib.rs::setup()` reopens **every project in `open.txt`** (each builds its `Core` —
  scratch dir, config files, restore sessions — before the window paints; output buffers
  pre-attach). The frontend then calls `bootstrap()` → `WorkspaceInfo`, **adopts the geometry it
  reports** (`terminals.setGeometry`, before any `TerminalView` mounts — the buffered startup paint
  is about to be flushed and the xterm has to already be the size it was rendered for), builds one
  xterm per session of each project, `attach_session`es each, and activates `active`. Restored
  instances come back with the numbers they had, gaps included. With no open projects
  it shows the picker (recents + `@tauri-apps/plugin-dialog` folder picker); opening one goes
  through `open_project(path)`.
- **No project ever auto-starts a `claude`.** `Core::open` restores what was worked on last time
  and stops there — with nothing to restore the project opens with **zero sessions** and waits for
  ⌘T. Because startup restore and `open_project` share that one path, a freshly added project
  behaves the same as a restored one. Zero sessions was already a supported state (⌘W on the last
  session produces it): `active` stays `0` and indexes nothing, `bootstrap_info` gives the frontend
  `activeSessionId: null`, `selectProject` calls `terminals.focus(handle, -1)` so no terminal is
  visible, and `TerminalPane` shows its "press ⌘T" empty state. Guarded by
  `state.rs::tests::open_with_nothing_to_restore_spawns_no_session`.
- **Teardown:** handled in `lib.rs` via `RunEvent` (managed-state `Drop` isn't guaranteed on
  exit). Window close → `app.exit(0)` → `ExitRequested` → `Workspace::teardown_all()` kills
  **every project's** sessions (through the daemon: tty sweep, background groups, `killpg`,
  reap) **then** removes the whole scratch root and tells the daemon to `shutdown`. This is the
  "no orphaned claude" guarantee, now across all projects. `open.txt` is **not** touched on
  teardown, so the set survives to next launch.
- **Restart without stopping anything:** an update the running PTY daemon survives restarts
  **detached** (`ptyd::restart_detached`): pane snapshots, the row manifest, then teardown only
  closes the socket. A crash leaves everything running too. The next launch **adopts** the
  daemon's sessions in `Core::open` instead of `--resume`ing them. → [docs/ptyd.md](docs/ptyd.md)

## Shared-tree guardrail

(Note this is per project — an instance in *another* project has its own tree, and none of this
applies between them. See [docs/hub.md](docs/hub.md).)

All instances **of a given project** share one working directory and one git checkout (not a
worktree per instance; separate projects are separate trees), so
a tree-wide git op by one (`reset --hard`, `checkout .`/`restore .`, `clean`, `stash`, branch
switch, `rebase`/`revert`, merging a branch in) or any bulk-destructive command wipes every other instance's
uncommitted work. `HUB_RULES` (the append-system-prompt) tells each instance to treat these as
dangerous: check `hub_instances` first, coordinate via `hub_send` or ask the user if any peer is
live, and ask the user even when alone. An instance **may** make its own `git worktree` and work
there freely (the user's global rules ask for one per feature/bug, so a dev server on its own
port isn't hot-reloaded by peers' edits); only merging back into the shared checkout is
guarded again. `HUB_RULES` stays neutral about *whether* to use one — it ships to every Mulpex
user. This is **prompt-level guidance only** — no PreToolUse
hard block (that was considered; command-detection is heuristic and shell-bypassable).

## Invariants you can break from anywhere

Short forms of rules whose full reasoning lives in `docs/`. Each one has been broken at least once
and cost real time; each links to the measurement that settled it.

- **A session outlives the app; a `Session` drop is not a kill during a detach.** The daemon owns
  every PTY, so anything that assumed "the app quitting ends the claude" is now only true on a
  real quit. The scratch root is the daemon's (`mulpex-<daemon pid>`), a project's dir is named
  by `ptyd::project_key`, never by its handle, and the helper runs from `<home>/bin/` — all three
  must outlive the app for a surviving claude's hooks to keep working. Daemon code reaches users
  only after their next real quit (an update never replaces a running daemon), so keep
  `crates/mulpex-ptyd` small and bump `proto::PROTO` for any wire change the other side would
  misread (a purely additive op or reply field, detected at runtime, is not a bump — see
  `proto.rs` and docs/live-token.md). → [docs/ptyd.md](docs/ptyd.md)
- **One geometry, or the pane is corrupted forever.** An xterm must never be fed bytes rendered for
  a different size — claude repaints *differentially* and never rewrites a row it believes is
  correct, so debris is permanent. `Workspace::geometry` is the single (cols, rows) every PTY in
  every project spawns at, and the frontend adopts it *before* any `TerminalView` mounts. Resize is
  workspace-wide, never per project. → [docs/rendering.md](docs/rendering.md)
- **The WebGL renderer must not come back.** It draws one glyph quad per cell, so RTL text renders
  mirrored. Hebrew reads correctly only with all three of: the DOM renderer, `display: inline
  !important` on `.xterm-rows span` (letters → words), and `unicode-bidi: plaintext` on
  `.xterm-rows > div` (words → sentences — a per-row base direction instead of a hardcoded LTR one).
  They fix different layers, so dropping one leaves the pane half-right. The user works in Hebrew;
  none of it is negotiable for speed. → [docs/rendering.md](docs/rendering.md)
- **Never break the signing identity.** TCC folder grants are pinned to the bundle's designated
  requirement. The self-signed certificate at `~/.mulpex/signing/` (and `~/.mulpex/updater.key`) are
  as load-bearing as the source: lose either and every user's folder permissions reset, or no
  install can ever update again. → [docs/packaging.md](docs/packaging.md)
- **`--dangerously-skip-permissions` is on, and hub instances share one working tree.** See
  **Shared-tree guardrail** above; remote peers run unattended on someone else's box.
  → [docs/remote-peers.md](docs/remote-peers.md)
- **A task goes on `claude`'s COMMAND LINE, never typed into its TUI** — locally spawned children
  (`pty.rs`) and remote peers (`remote::remote_launch_command`, base64'd) alike. Typing silently
  truncated every task over ~1 KB (measured: 1022 characters received, whatever was sent) while
  every signal said success. A TUI is not an interface; argv is.
  → [docs/hub.md](docs/hub.md), [docs/remote-peers.md](docs/remote-peers.md)
- **Because the task is on argv, every word of it is a `pkill -f` target.** On 2026-09-20 a `claude`
  running in iTerm2, in a different repo, ended a command with an unanchored
  `pkill -f "vite"`. Seven instances in one Mulpex project died inside 22 ms — because their spawn
  tasks each contained `npx vitest`, and `vitest` contains `vite`. The eighth instance in that
  project, whose 61-character task named no tooling, was untouched; so were the shell terminal, the
  app, and the `claude` that fired the pkill. Seven conversations became unreachable. **This is not
  a bug in anything — it is the cost of the argv contract, and it is unfixable from inside Mulpex**
  (the killer need not be a Mulpex process at all). Know it when you write a spawn task, and
  suspect it first the next time a cohort dies together for no reason.
  → [docs/verification-log.md](docs/verification-log.md)
- **Anything an instance must get exactly right belongs in a binary, not in `HUB_RULES` — and
  better still, not asked of the instance at all.** The hub listener was a ~400-character shell
  one-liner the model retyped from prose, and a model copies its own last `Monitor` call before it
  re-reads the system prompt: one instance re-armed a *superseded* copy 71 times across two days
  and an app update, healing only when `/compact` dropped that call from its context. It became one
  line — `"<helper>" listen` — with the loop in `listen.rs`; then the 30-minute cap made even a
  correct re-arm happen twice an hour. The end of that road is that `HUB_RULES` no longer carries
  the command at all: Claude Code arms it from the generated plugin monitor, and the rules only say
  *don't arm a second one*. Same lesson as argv-vs-TUI, two layers up. → [docs/hub.md](docs/hub.md)
- **What a `claude` backgrounds is reachable only through its living `claude`.** Claude Code runs
  each background command as a direct child in its own process group, with no controlling
  terminal. So `killpg` *and* the tty sweep both miss it: the hub listener survived ⌘W, crashes and
  teardown alike, and was found six-deep on one machine, a day old, still spinning.
  - Since 2026-10-07 a kill takes those groups first (`kill_child_groups`, by parent pid) — now in
    the daemon (`DSession::kill`, `crates/mulpex-ptyd/src/procs.rs`).
  - A `claude` that dies on its own leaves them orphaned and unidentifiable. Such a process
    therefore still has to notice on its own (`pids/<id>`) and be reapable from outside
    (`ppid == 1`). `reap_orphaned_listeners`
  is that outside reaper, and it must stay **orphans-only** (`ppid == 1`): an unconditional sweep
  shipped on 2026-09-18 and killed live listeners once a minute, which is indistinguishable from
  mail never arriving. → [docs/hub.md](docs/hub.md)
- **`SessionStore::new` picks its home from the ambient `MULPEX_HOME`.** Anything that is not the
  desktop app must use `SessionStore::in_home` with an explicit home, or it writes into the app's
  own `~/.mulpex/sessions/` and two claudes get handed the same `--resume` uuid — silent
  conversation corruption, produced by *omitting* a line rather than writing a wrong one. `mpx` was
  the caller that forced this and is gone; the hazard belongs to the ambient-home design, so the
  signature stays. → [docs/sessions.md](docs/sessions.md)
- **The store follows the transcript FILENAME, never the uuid Mulpex minted.** Those two can
  diverge under a `claude` that never restarts, and then `--resume` names a file Claude Code never
  created: warweb#75 came back "failed to start" over a 64 MB conversation sitting intact on disk
  under another name. The hook reports `transcript_path`'s stem to `sessionid/<id>` and
  `reconcile_session_ids` adopts it; a uuid another row already holds is refused, because two
  claudes resuming one transcript is worse than one row that fails to restore.
  → [docs/sessions.md](docs/sessions.md)
- **A child must not inherit a hub identity or `CLAUDE_CODE_CHILD_SESSION`.** The former corrupts
  the hub; the latter silently disables transcript saving, so the breakage only appears at the
  *next* launch as an unrestorable session. → [docs/sessions.md](docs/sessions.md)
- **A terminal is never a hub peer.** Excluding shells from `statuses` is what keeps the dock badge,
  the tab badges and the updater's busy guard correct for free.
  → [docs/shell-terminals.md](docs/shell-terminals.md)
- **A runtime-injected turn is not a user turn.** A `<task-notification>` fires `UserPromptSubmit`
  exactly like a prompt, so anything the hook *asks the model to do* must be gated on
  `nudges_welcome` — the arm nudge landing there is what made every instance open itself after an
  app update. Two deliberate exceptions: the peer snapshot, because a hub wake *is* a
  task-notification, and the arm nudge on a Monitor-ending notice when no listener holds
  `listeners/<id>` (the instance is deaf otherwise). → [docs/hub.md](docs/hub.md)
- **Every command in `lib.rs`'s `generate_handler!` is classified in `remote/rpc.rs`** (allowed from a
  remote desktop, or denied with a reason) — a test fails otherwise. An unclassified command is a
  button that silently does nothing on a remote host's tab. → [docs/remote-hosts.md](docs/remote-hosts.md)
- **Agent-specific behaviour lives in one function that takes an `Agent`, never an inline `if codex`.**
  The Claude path is golden-tested (rules hash, argv), so a codex change that leaks into it fails a
  test instead of every user's claude. Codex facts are measured per CLI version and listed with
  their probe in [docs/codex.md](docs/codex.md) — re-measure after a Codex update before trusting one.
- **`to: "all"` and locks stay project-local**, and `hub_spawn`/`hub_close` only create and close
  instances in their own project. Only `hub_send`/`hub_inbox`/`hub_instances` cross the boundary.
  → [docs/hub.md](docs/hub.md)

## How this codebase fails

Every expensive bug in this project has had the same shape, and the pattern is worth carrying into
new work more than any individual fix is.

- **A real event with nowhere to arrive.** `lib.rs::is_forwarded` is an *allowlist*: a new menu item
  builds, appears, shows its accelerator and even ticks itself, while the frontend never hears a
  thing — no error, no log line, no compiler complaint. `notification:default` in
  `src-tauri/capabilities/default.json` is the same shape (miss it and `sendNotification` is denied
  at runtime, so notifications look "flaky" rather than off). So is an error rendered only inside
  the project picker, which is off-screen whenever a project is open. **When you add a case to a
  dispatcher, find its allowlist.**
- **A default that reads as an assertion.** `status: waiting` is `mcp::status_of`'s default for a
  *missing* file — it reports ignorance in the same word it reports idleness. `ok: true` used to
  mean the process existed, not that its task arrived. The (since removed) Explainer's
  `ההסבר נכשל (exit 1)` was the same shape from the other end: it read only the child's
  **stderr**, and `claude -p` prints its own failure on **stdout**, so the panel showed a code with
  the diagnosis thrown away.
  **Say what you know; don't round it up — and check which stream the reason is actually on.**
- **It reproduces only in the shipped `.app`.** `tauri dev` inherits your terminal's environment, so
  the whole `PATH` / `TERM` / login-token class is invisible there. Finder gives LaunchServices'
  bare environment; reproduce with `env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin`.
- **The one-item case passes.** Six concurrent `hub_spawn` children blew a timeout that one child
  never approached; a `hub_terminal` bug appeared only on the second command. **Test the plural.**
- **A self-healing reminder that fires on the wrong turn heals a wound it inflicts.** The arm nudge
  re-injects until the listener is armed, which is right; injected on the *restart* turn it made the
  instance arm the Monitor whose orphaned death causes the next restart turn. Nothing looked broken
  at any single step — each part did exactly its job — and it never settled. When a nudge asks for
  an action, check whether that action recreates the nudge's own trigger.
  → [docs/hub.md](docs/hub.md)
- **Someone else's UI is not an interface.** Delivering data by typing it into `claude`'s input box
  worked for months and then silently started truncating at 1022 characters, because that program
  changed how it handles a paste. Nothing in this repo moved. Prefer the contract that is declared
  (argv, a file, a flag) over the one that merely happens to work.
- **Measure; don't reason.** The list of things that were *wrong* by inspection and *right* by
  measurement is long: the Shift+Enter byte (never the problem — the stray `keypress` `\r` was), the
  `__MPX__` marker (markdown ate the underscores), the spawn-truncation bug (neither Mulpex nor the
  kernel touched the string — the TUI did, and only the child's transcript could show it), the
  earlier task-truncation report (it was a 91 s readiness stall), and reading Hebrew off a
  screenshot (transcription re-applies BiDi and hides which end is which).
  Drive a real `claude` on a PTY, replay real bytes through the real xterm build, and read the live
  scratch dir — `armed/` present with `named/` absent distinguishes "never called" from "refused" in
  one listing. → [docs/verification-log.md](docs/verification-log.md)

## Last Synced Commit

`56ecb91bb44a2de7e4711eb14b6f0ee2055759fa` — 2026-11-30
