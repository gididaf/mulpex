# The coordination hub

How instances find each other, wake each other, name themselves, message across projects, and spawn
siblings. Split across `crates/mulpex-core/src/{hook,mcp,registry,config}.rs` (what a child process
can do) and `src-tauri/src/{hub,state}.rs` (the 200 ms poll loop that fulfils file handshakes).

Shell terminals are in [shell-terminals.md](shell-terminals.md); remote peers in
[remote-peers.md](remote-peers.md).

Back to [CLAUDE.md](../CLAUDE.md).

## Hub listener — idle wake (A2)

By default a `claude` instance only reads its inbox when it takes a turn, so a message from a
peer sits unread while the instance is idle between the user's prompts. To make an idle instance
react on its own **without host-side stdin polling**, each instance runs the agentalk pattern
against the *local* hub:

- **Watcher:** a `Monitor` runs **`"<helper>" listen`** (`mulpex-core`'s
  `listen.rs`, reached through `mulpex-helper`), a ~1 s poll of its own inbox dir
  (`$MULPEX_STATE_DIR/inbox/$MULPEX_INSTANCE_ID/`), emitting a `mulpex: N new hub message(s)`
  line only when new message files appear (seeded to the current count, so only post-arm
  arrivals fire). Each such line is a wake event the Claude Code runtime injects as a new turn —
  even while the instance is idle waiting for the user. It was a shell one-liner until 2026-09-16;
  see [the command is a binary now](#the-command-is-a-binary-now-and-the-old-one-is-why) for why
  that had to stop.
- **Arming (a plugin monitor — the host does it, not the model):** every `claude` is spawned with
  `--plugin-dir <state_dir>/plugin`, a plugin (named `mulpex`) Mulpex *generates* beside `settings.json`
  and `mcp.json` (`config::PLUGIN_MANIFEST_JSON` + `PLUGIN_MONITORS_JSON`, written by
  `state_dir::write_state_dir`). Its `monitors/monitors.json` declares the listener, and **Claude
  Code arms it itself at session start** — including on `--resume`. No turn is spent arming it,
  nothing expires, and `HUB_RULES` now tells the instance the opposite of what it used to: do
  *not* arm one, because a second listener delivers every message twice. See
  [the 30-minute cap, and how the arming moved off the model](#the-30-minute-cap-and-how-the-arming-moved-off-the-model).
  The `UserPromptSubmit` arm nudge survives as the **crash-only fallback**: it still fires only
  while `listener_armed(ctx)` is false (i.e. `state_dir/armed/<id>`'s mtime is stale), which the
  living listener refreshes every second (and not in a claude's first 30 s: one started with a
  task on argv prompts before Claude Code has started the monitor, and armed a second listener —
  `hook::just_started`) — so it is silent in normal operation and comes back on
  its own if the monitor dies or a Claude Code version drops the feature. One more trigger since
  the deaf-instance fix: the turn on which Claude Code reports a Monitor ending, when no listener
  process holds `listeners/<id>` (see "A Monitor ending is a turn that may re-arm" below). *(`hub_spawn` children
  still get an injected PTY prompt — their assigned task — via `rules.rs::spawn_prompt`; nothing
  about arming rides on it.)*
- **On wake (auto-act):** the instance calls `mcp__mulpex__hub_inbox`, acts on the message(s)
  autonomously, replies to the sender only when it adds value (no bare acks), and prefixes the
  self-triggered turn with a `⟳ hub message from <sender> →` marker so the human can tell it
  wasn't their prompt. This coexists with the `userpromptsubmit` hook's unread-count nudge, which
  still covers the "notice on your next prompt" path.

### The 30-minute cap, and how the arming moved off the model

Claude Code removed persistent Monitors and capped every one at 30 minutes (server-side flag
`tengu_breezy_crescent`, live for binary 2.1.270 on 2026-09-14; the schema advertises
`maximum: 3600000` and clamps to `1800000`). `anthropics/claude-code#94553` and `#94393` are both
open, with no Anthropic reply and no setting or env var that opts out. A listener that has stopped
cannot wake an idle instance, which is the only reason it exists — so for six days every instance
re-armed twice an hour, and the user's three panes filled with `Monitor started` / `Listener
re-armed` and nothing else.

**The fix is a plugin monitor**, and it is not a workaround so much as the interface Anthropic
documents for exactly this: a plugin may declare `monitors/monitors.json`, and *Claude Code* arms
each entry at session start as a persistent task on a different code path from the `Monitor` tool.
Mulpex generates such a plugin into the scratch dir (`config::PLUGIN_MANIFEST_JSON` +
`PLUGIN_MONITORS_JSON`, written by `state_dir::write_state_dir`, rewritten before every spawn for
the same three-day-fuse reason as `settings.json`) and spawns with `--plugin-dir`. Nothing is
installed, downloaded or registered; the plugin runs our own `mulpex-helper`.

Measured on a real `claude` 2.1.278 PTY, 2026-09-20 (see
[verification-log.md](verification-log.md)):

| | tool-armed `Monitor` | plugin monitor |
| --- | --- | --- |
| lifetime | dies at exactly 30:00 | 36/36 once-a-minute ticks over 35 min, 0 expiry notices, same pid |
| arming | a model turn, every 30 min | none — the host arms it, pane stays empty |
| `--resume` | model must re-arm | arms itself |
| env | — | inherits `MULPEX_STATE_DIR` / `MULPEX_INSTANCE_ID`; `${VAR}` substitutes in the command |
| event shape | `<task-notification>`, `promptSource: system` | **identical**, so every hook is unaffected |
| `Stop`'s `background_tasks` | listed | **listed, same shape** — so `command_is_watcher`, `running_listener_ids` and the duplicate/stale detection all keep working untouched |

Both halves of the old machinery survive, and deliberately:

- **`armed/<id>` is still a heartbeat.** The listener rewrites it on every pass of its one-second
  loop and `hook::listener_armed` tests its **mtime** (grace: 30 s), not its existence. That is now
  what makes the arm nudge *crash-only*: silent while the monitor lives, back within seconds if it
  dies or a Claude Code version drops the feature.
- **`HUB_RULES` says the opposite of what it used to.** It no longer carries the command at all —
  it tells the instance the listener is already running and not to arm one, because two listeners
  deliver every message twice. `rules::listener_command` is the single spelling shared by the
  generated `monitors.json`, the nudge and `hook::command_is_hub_listener`;
  `rules::tests::hub_rules_leave_the_arming_to_mulpex` asserts the rules do *not* contain it, which
  is the guard against someone helpfully putting it back.

Two teeth worth remembering: monitors are an **experimental** plugin component, so the schema may
move; and a dead monitor is **never restarted** by Claude Code. Neither is a reason to delete the
fallback. What the 30-minute cap did to the sidebar's yellow dot is in
[sessions.md](sessions.md#the-listener-expires-so-armedid-is-a-heartbeat).

### When the plugin monitor dies anyway: deaf instances (2026-11-04)

"Crash-only fallback" turned out to mean "deaf for hours". On 2026-11-03 18:11Z the scratch root
was removed and rebuilt within half a second while every `claude` kept running (a second Mulpex on
the same home — the incident behind `app.lock`). Each listener that ticked inside the gap saw
`!state_dir.is_dir()` and exited 0 — the transcript says `Monitor "Mulpex hub inbox listener" ended
without producing output (exit 0)` — and Claude Code never restarts a plugin monitor. The fallback
then had three holes in a row:

1. the arm nudge fires only on a **user** turn, so an idle claude stayed deaf until someone typed;
2. the nudge makes the model arm a tool `Monitor`, which dies at 30:00;
3. that expiry arrives as a `<task-notification>`, where every nudge is gated off — so nothing
   re-armed it. monorepo#3/#4 went deaf at 08:20 the next morning with mail arriving at 08:36,
   08:51 and 09:22, and nothing anywhere said so. (cloudraw#9 survived only because its model
   chose to re-arm on every expiry notice, ~3 Monitors per half hour.)

Three fixes, each closing one hole:

- **The listener survives a blip.** `listen.rs` exits only once the scratch dir has been gone for
  `STATE_DIR_GONE_GRACE` (10 s) straight, and on its return re-takes `listeners/<id>` and
  re-creates `armed/`. Measured with the real binaries: a 1.5 s removal killed the shipped helper
  and not the new one.
- **A Monitor ending is a turn that may re-arm.** `hook::monitor_expiry_turn` recognises Claude
  Code's ending notices (`[Monitor expired after …]`, `… ended without producing output`,
  `… script failed (exit N)`, `… stream ended`, `… stopped`), and on such a turn the arm nudge is
  allowed iff **no listener process holds `listeners/<id>`** (`listener_survives_expiry`, which
  always waits 3 s first, so the ended one is gone and a queued one has taken over). The heartbeat cannot answer here — the dead
  listener touched `armed/<id>` a second ago. The lock is the judge, not the Monitor's description,
  so a CI watcher ending beside a live listener nudges nothing. This does not reopen the
  restart-wake loop below: that wake (`stopped` + no completion record) is swallowed before this
  check. Driven end to end in a dev app: a plugin listener killed → nudged on its death notice →
  re-armed 5 s later; a 60 s tool Monitor expired → nudged → re-armed at the 30-minute maximum. The
  cost is one quiet turn per half hour for a claude on the fallback.
- **Deaf is visible.** The poll loop (`Core::refresh_deaf`) marks a claude whose heartbeat has been
  stale for `DEAF_AFTER_SECS` (60 s; so ~90 s after death, with the heartbeat's 30 s grace): a red
  `DEAF` tag on its row, counted in the tab's red badge, and `deaf/<id>` for the helper. `hub_send`
  then answers `not_woken: [...]` with a note, and `hub_instances` shows `listener: "down"` (only
  when known — absent is not "up"), so an orchestrator stops waiting on a reply that is not coming.
  The app does this rather than a hook because an idle claude runs no hook, and idle is exactly
  when it is deaf. Codex rows are excluded: the app rings those itself.

### Killed wrapper, living listener (2026-12-22, StockEm#1 and #3)

A claude ran `pkill -f "sleep.*" -P <pid>`. macOS `pkill` stops parsing options at the first
pattern, so `-P` became a second *pattern*, and every Claude Code background command ends in
`pwd -P`: both plugin listeners died in the same millisecond (`script failed (exit 144)`). (Options
go before the pattern: `pkill -P <pid> -f …`.) Two holes then kept them deaf:

- **The orphaned helper looked healthy.** The pattern matches the zsh wrapper, not the helper's
  argv, so the helper can live on, reparented, printing to nobody while it holds the lock and
  touches the heartbeat. `listen.rs` now pins its parent pid at start and exits when it changes
  (`reader_is_gone`).
- **The expiry check asked too early.** The hook runs ~10 ms after the notice, while the ended
  listener is still dying, and `listener_survives_expiry` returned on the first live answer. It
  now waits its full 3 s and only then looks.

A claude on the fallback Monitor stays on it until it is restarted (⌘⇧R), which brings the
uncapped plugin monitor back.

### A re-arm is not news: `quietturn/<id>`

**Mostly history since the plugin monitor landed** — a routine re-arm no longer happens at all, so
this machinery now only covers the crash-only fallback. It is kept because the fallback is real,
and because what it protects (a dot flip for a turn that said nothing) comes
straight back the moment any wake becomes routine again. Read the rest as the reasoning behind a
guard, not as the daily path.

The expiry was not ours to fix. What *was* ours is what it cost to watch.

Read off the live tool schema, 2026-09-19: `timeout_ms` declares `maximum: 3600000` and the
description says *"Deadlines above 1800000ms are capped to 1800000ms"* — ask for the advertised
maximum and the tool answers `expires in 30m`. There is no parameter that opts out; `persistent` is
gone from the schema entirely. So every instance was woken twice an hour by an event it could
only answer by doing the same thing again.

Each of those wakes used to cost two visible things, neither of them Anthropic's doing:

- the sidebar dot flipped to `working` and back, because `userpromptsubmit` writes `working` before
  it knows what kind of turn this is;
- `Stop` handed the turn to the Explainer (removed 2026-09-28, replaced by `/explain` —
  [explain.md](explain.md)), which spent a Sonnet call writing a Hebrew paragraph explaining that
  a watchdog had been restarted.

At five instances that is ~480 model calls a day, none of which say anything. `quietturn/<id>` is
the fix, and its whole design is about *earning* the right to hide a turn:

| hook | what it does |
| --- | --- |
| `userpromptsubmit` | on a `<task-notification>`, restore the status it just overwrote and mark the turn a candidate |
| `posttooluse` | `is_listener_rearm` → return, touching nothing. Anything else → clear the mark, write `working`, carry on |
| `write_needs` (`askq`/`plan`) | clear the mark — an **escaped** dialog fires no `PostToolUse`, so this is the only place that catches it |
| `stop` | mark still there → skip `write_explain_request`. Either way, clear it |

**Surviving to `Stop` is evidence, not a guess** — the mark is cleared by the *first* call that is
not the re-arm, so a wake that reads its inbox and acts on mail is explained exactly as before. And
`is_listener_rearm` matches on the **command** via `command_is_hub_listener`, not on the tool name:
a `Monitor` watching a deploy log is real work and stays visible.

Both defaults point the same way, deliberately. An unparseable payload reads as *not* the re-arm,
and a turn that is not clearly a system turn is never a candidate. Being wrong in that direction
costs one explanation nobody needed; being wrong in the other hides a turn that did something, and
the symptom — an explanation that never appears — is indistinguishable from a quiet instance.

### The command is a binary now, and the old one is why

Adding that in-loop `touch` is what exposed the real problem: **the listener command was
transcribed by the model, and a model copies whichever version is nearest in its context — which is
its own previous `Monitor` call, not the system prompt.**

Measured on live instances, 2026-09-16, from their own transcripts:

- `warweb#65` armed the listener **72 times** across two days. Arms #1–#71 all carried the
  pre-in-loop-`touch` command. It went straight through the app update that changed the text, and
  only picked up the current version at arm #72 — immediately after a `/compact` dropped the old
  call from its context. Its sibling `warweb#74` never recovered at all.
- `cloudraw#3` is the control: it compacted earlier in the day and has armed the current command
  ever since.

The consequence is a feedback loop, not just a stale string. No in-loop `touch` ⇒ `armed/<id>` never
refreshes ⇒ `listener_armed` is false every turn ⇒ the arm nudge fires every turn ⇒ **another
Monitor stacks on each one**. `warweb#65` was seen running three at once; one hub message woke it
three times, which is how the whole thing was noticed.

So the command stopped being prose to retype and became **`"<helper>" listen`** — one line naming a
binary:

- The loop's behaviour ships with the app. Changing it never asks a model to retype anything, and a
  session running last week's binary gets this week's logic at its next re-arm.
- The helper lives inside the `.app`, so the **three-day `$TMPDIR` fuse** cannot reach it. A script
  in the scratch dir would have been unrunnable for an instance open over a long weekend — at
  exactly the moment it needed to re-arm.
- `hook::command_is_hub_listener` is one matcher used by everything that has to recognise a
  listener (the `Stop` hook's working/idle count, and the orphan reaper). Two spellings is how one
  of them silently stops recognising the other.

**Recognising the old form is permanent, not transitional.** A session that was already running
keeps re-emitting the shell one-liner out of its history for as long as it lives, so
`command_is_hub_listener` matches both forms. For those sessions there is a repair path: only the
`Stop` payload carries `background_tasks` (see below), so `Stop` writes `relisten/<id>` when it sees
a listener that is running yet not refreshing the heartbeat — or more than one — and the next arm
nudge names those task ids and tells the instance to `TaskStop` them and arm one current listener.

**`background_tasks` is a `Stop`-only field.** Measured against a real `claude` v2.1.273 with
dumping hooks: it is present on `Stop`, and absent from `UserPromptSubmit` (even on a prompt taken
24 s after a Monitor was armed), from `PostToolUse`, and from the idle notification. That is the
whole reason the repair is a two-hook file handshake instead of a check inside `listener_armed`.

### A listener outlives everything that is supposed to kill it

A kill (`Session::kill`, done by the daemon's `DSession::kill` since 2026-10-19) `killpg`s the
child's process group and sweeps its controlling terminal (`kill_tty_session`, both in
`crates/mulpex-ptyd/src/procs.rs`). **A hub listener escapes both.** Claude Code runs each background command in
its own process group with no controlling terminal — measured on live listeners: `PGID == pid`,
`SESS 0`, state `Ss` (no `+`). So it survives ⌘W, a crash and app teardown alike, and launchd
adopts it still spinning `sleep 1`. Six were found alive on one machine at once, the oldest from
the previous morning, belonging to a Mulpex that had already exited. `mulpex-cli/src/sweep.rs`
named this hole; nothing acted on it.

Two halves close it, and both are needed:

- **`listen.rs` exits by itself** when `$MULPEX_STATE_DIR` disappears (app quit removes the whole
  scratch root; project close removes the project's) or when the `claude` in `pids/<id>` — written
  by `pty.rs` right after spawn — is gone. The owner pid is **pinned at start**, and `pids/<id>`
  naming a *different* `claude` also counts as gone: re-reading the file each tick let an old
  listener adopt a restarted instance's new pid as its own (monorepo#4, 2026-10-05). It also takes a
  `listeners/<id>` pid lock; a second listener **waits silently** behind it and takes over within a
  second when it dies. It used to print `standing down` and exit, which for the plugin monitor is
  permanent (Claude Code never restarts one) — so when the incumbent later died (reaped orphan, or a
  30-minute model-armed Monitor expiring) the instance went deaf with nothing to say so.
- **`pty::reap_orphaned_listeners`** SIGKILLs the ones that predate that, at launch (next to
  `sweep_stale_state_roots`) and at teardown. It keys on **`ppid == 1` plus the listener mark**,
  *not* on a dead scratch root: a legacy listener's argv spells its state dir as the literal
  `$MULPEX_STATE_DIR`, and `KERN_PROCARGS2` does not return the environment that would expand it
  (measured — a real orphan's blob came back 756 bytes, argv only, no `MULPEX_*` anywhere). A
  listener serving a live instance is a child of that `claude` and is therefore never matched.

One more trap found while writing that: asking `KERN_PROCARGS2` for its buffer size with a null
`oldp` answers **32 bytes** — enough for `sleep 60` and nothing else. The buffer has to be
`KERN_ARGMAX`, or every command line comes back truncated and the sweep matches nothing while
looking like it works.

### The nudge that fed itself: why instances opened by themselves after an update

The arming nudge is self-healing by design, and for a while it healed a wound it was itself
inflicting. Every Mulpex update made idle instances — including ones in *other* projects the user
wasn't looking at — wake up and take a turn nobody asked for.

The loop, traced end-to-end in a live transcript (`bvpgm5lxl` → `bjwjmo0kw`, 2026-09-03) rather
than reasoned about:

1. Teardown `killpg`s each `claude`, so the listener's **Monitor dies with no completion record**.
   (The `claude` dies; the listener *process* does not — see
   [A listener outlives everything that is supposed to kill it](#a-listener-outlives-everything-that-is-supposed-to-kill-it).
   From Claude Code's point of view the task is gone either way, which is what produces the wake.)
2. On the next launch the resumed session is handed a synthetic
   `<task-notification><status>stopped</status>… No completion record was found …` prompt. **That
   is a real turn** — not a notice. It is what "the session opened by itself" actually was.
3. `UserPromptSubmit` fires on it (measured: the injected turn carries `origin.kind:
   "task-notification"`, `promptSource: "system"`, and a `hook_additional_context` attachment), so
   `ARM_LISTENER_NUDGE` rides in.
4. The instance dutifully arms a fresh Monitor — **the orphan that repeats this at the
   next update.**

The nudge manufactured the artifact that caused the next nudge, so it never settled. Note where the
miss was: `userpromptsubmit` *already* recognised `<task-notification>` (to keep event turns from
overwriting the sidebar task); the nudges below it just weren't gated on the same fact. A
discriminator that exists but is only half-applied is the cheapest kind of bug to keep.

Two halves fix it, and both matter:

- **The nudges are asked of the user's turns only** (`nudges_welcome`), with one later exception:
  the arm nudge on a Monitor-ending notice when no listener holds `listeners/<id>` — that turn
  cannot recreate its own trigger, because it fires only when nothing is listening. The **peer
  snapshot is deliberately not gated** — a hub wake *is* a `<task-notification>`, and it is the very turn that
  most needs the unread-mail count. Verified: mail planted in `inbox/<id>/` still arrives on a
  Monitor-event wake with the arm nudge suppressed.
- **The orphan wake is blocked outright** (`orphaned_task_wake` → `{"decision":"block"}`), so no
  turn happens at all. Measured on a real PTY session: `num_turns: 0`, zero output tokens, no
  assistant row, `preventContinuation: true`.

The match is narrow on purpose: `stopped` **and** the "No completion record was found" wording.
That shape is *provably* stale — it describes a task belonging to a process this app already killed
— so it can never be actionable. A completion, a failure, a Monitor the user stopped, and a hub
wake all pass through, and `the_restart_wake_is_swallowed_but_every_other_notification_is_not`
asserts each one still does. Blocking is also why the hook now **restores the prior status**: a
blocked turn never runs, so no `Stop` hook follows to clear the `working` it just wrote.

**⌘⇧R is the exception, and inverting it would have been a silent regression.** Restart-in-place
reuses the *same* `state_dir`, deliberately keeps the inbox and clears `armed/<id>`
(`Core::restart_instance`) — so there, that same wake is the **only** path back to an armed
listener and a drained inbox. It is exempted by a one-shot `resumed/<id>` flag
(`resumed_in_place_path`), consumed on read so the *next* app restart is ordinary noise again. The
exemption must also re-open the nudge gate, not just let the turn through: gating on `system_turn`
alone bought a turn that still never re-armed — the exact failure the exemption exists to prevent,
and invisible except by reading the hook's stdout. That is what `nudges_welcome` is a named
function for.

**What is deliberately not fixed.** Claude Code renders a blocked prompt as a warning block that
also dumps the original prompt; `suppressOutput` and an empty `reason` were both measured not to
remove it (an empty reason just becomes "Blocked by hook"), so `ORPHAN_WAKE_BLOCK_REASON` is
written to explain the notice the user will see anyway. The only way to remove it entirely would be
to forge a completion record in Claude Code's private task dir — an undeclared interface, which is
the dependency this repo has already been burned by twice.

Also settled while diagnosing this, against two plausible-sounding suggestions:

- **`sweep_stale_state_roots` already works.** Of 59 `mulpex-*` dirs in `$TMPDIR`, 58 were our own
  **test fixtures** (`mulpex-oldfmt-*`, `mulpex-argvspawn-*`, `mulpex-vtgrid-test-*`…), which it
  skips by design because they don't parse as a pid; the single real dir was the *live* app's.
- **Making `armed/<id>` survive restarts would be a bug, not a fix.** The Monitor genuinely is dead
  after a restart. A surviving flag means the instance believes it is armed when it isn't, and it
  is never woken by hub mail again — with nothing anywhere to say so.

## The per-turn context fits in 9,500 characters (2026-10-20)

Everything `userpromptsubmit` returns as `additionalContext` shares one budget,
`hook::CONTEXT_LIMIT = 9_500`. Past 10,000 characters Claude Code saves the context to a file and
shows the model a **2 KB preview** instead (measured: the largest shown whole was exactly 10,000;
10,019 was cut). An orchestrator with a dozen workers wrote 14 KB, so the model saw the start of
the peer list and never the Board rule after it. The margin is because Claude Code counts UTF-16
units and the hook counts chars.

So the parts go in a fixed order, the fixed-size ones first: the Board rule and columns, the
secrets note (docs/secrets.md), the names of the project's Docs & Sheets
([docs-sheets.md](docs-sheets.md), at most ~900 characters), the arm nudge, the name nudge — and **the peer list last, in
whatever room is left** (`mcp::peers_context_within(ctx, budget)`). Each peer's task is collapsed
to one line of at most `PEER_TASK_CHARS = 150` characters plus "…", and a list that still doesn't
fit stops with "…and N more — call mcp__mulpex__hub_instances". Anything new added to this hook
spends from the same budget; put it before the peer list, never after.

## Naming a row (`hub_set_name`), and the two backstops behind it

An instance labels its own sidebar row with `hub_set_name`, which is a **fire-and-forget file
handshake** (`mcp.rs` writes `namereq/<id>`, the poll loop's `Core::process_name_requests` turns it
into a real, persisted rename — exactly as if the user had pressed ⌘R). It is asked for by the
`UserPromptSubmit` hook's `AUTO_NAME_NUDGE`, the same self-healing shape as the listener-arming
nudge: injected as hidden `additionalContext` while `named/<id>` is absent, and the flag is written
by **`hub_set_name` itself** rather than when the rename lands, so a *refused* request (the user
already named the row) also stops the asking. ⌘R sets `manual_names`, and the user's label always
wins — `name_verdict` is the one place that rule lives.

**A nudge is a request, and a model can drop it.** Measured on a live instance, 2026-08-10:
claude#6 opened its turn with *"I'll start by arming the hub listener and naming this instance"*,
armed the Monitor (`armed/6` written — proof the nudge landed), then worked for three minutes and
never called `hub_set_name`. `named/6` was absent and `namereq/` empty afterwards, so nothing was
refused and nothing was lost in transit; the instruction was simply displaced by the actual task.
The row meanwhile showed the user's raw prompt — a wall of pasted JSX — and **nothing would ask
again until the user's next prompt**, which for a long turn is a long time. Diagnosis came from the
live scratch dir (`armed/` present, `named/` absent, `namereq/` empty), which distinguishes
"never called" from "called and refused" in one listing; the tool itself was confirmed present in
the *installed* helper's `tools/list` before blaming the model.

So naming now has the same two-layer treatment hub mail has:

- **A mid-turn nudge** (`hook.rs::name_nudge_due`, fired from `posttooluse` alongside the mail and
  departed-peer notes). At `NAME_NUDGE_AFTER_TOOLS` (3) tool calls into a turn, an unnamed instance
  is reminded again — late enough that it knows what the session is about, early enough that the
  row is labelled while the work is still running. Deduped per **turn** via a `namenudge/<id>`
  count that `userpromptsubmit` clears, so it arrives once, not on every tool call. The counter is
  a subdir for the same reason `peers/` is: bare-integer filenames at the state-dir root are
  scanned as instance status files (`mcp::live_ids` falls back to exactly that).
- **A provisional label** (`state.rs::apply_fallback_names`, called from the poll loop). An
  instance that reaches a turn boundary (`waiting`/`needs`) still unnamed gets `name_from_task` of
  its own captured task — the same label a `hub_spawn` child is auto-named with. Only at a turn
  boundary (mid-turn the task is whatever was typed first), only into an empty label, and only
  once.

**The provisional label lives in its own map, `Core.fallback_names`, and that is the load-bearing
part.** Putting it in `names` would look identical on screen and be wrong twice over: `names` is
what `persist_sessions` writes, and a name coming back from the store is treated as the **user's**
(`manual_names` is seeded from the restored names on `Core::open`, since a persisted name can't be
told from a hand-typed one) — so a machine-made guess would harden into a user label on the next
launch and `name_verdict` would then refuse the instance's own `hub_set_name` **forever**. It also
must not count as `current` for `name_verdict`. So it is a display-only overlay: `display_name`
prefers the real name, `process_name_requests` and `rename` drop the guess, and `named/<id>` is
*not* written — the instance keeps being nudged and can still replace it. Pinned by
`an_unnamed_instance_gets_a_provisional_name_that_never_persists`, whose store assertion goes
through a real `persist_sessions()` (asserting only "we didn't persist right now" passes even with
the bug) and was confirmed to fail when the label is inserted into `names`.

`.name` in `InstanceList.svelte` is line-clamped to 2 like `.task`, because a name is no longer
always 2-5 words.

### Names are visible to peers (2026-10-11)

Requested by warweb#792 after a real incident: the user made "only the row named *Deployer*
deploys" a rule, another instance called `hub_instances`, saw no name on any row, concluded no
Deployer existed, and shipped to production itself. Names were in the registry all along (for
`other_projects`), just never in the local rows.

- **`hub_instances`** rows carry `name` (null if unnamed) and `name_set_by`: `user` (⌘R, or a ⌘L
  saved session's name), `instance` (`hub_set_name`), `spawn` (a `hub_spawn` child's task label), `auto`
  (the provisional fallback). `other_projects` rows carry both too. The helper
  reads them from `registry.json`; the app fills `InstanceEntry::name_by` from `Core::name_source`.
- **The source is persisted** as an 8th store column (`persist::NameSource`), written only beside
  a name. A name without it — any store from before this — reports as `user`, matching how
  `manual_names` used to treat every restored name.
- **Only a `user` name is locked on restore** (2026-10-15). Until then `Core::open` seeded
  `manual_names` from *every* restored name, so after any relaunch or update an instance that had
  named itself could never rename again — and `hub_set_name` still replied "renamed", so the
  instance never knew. Now the seed is names whose source is `User` or missing; `instance`,
  `spawn` and `auto` stay renameable. `hub_set_name` also reads `name_by` from `registry.json` and
  replies `ok: false, refused: true` for a `user` row (still writing `named/<id>`). Pinned by
  `a_restore_locks_only_the_names_the_user_set` and
  `naming_a_row_the_user_named_is_reported_as_refused`.
- **`hub_send` accepts a sidebar name** (`parse_target`): exact, trimmed, case-insensitive, this
  project only, alone or in a list. The address grammar is tried first, so a name can never
  shadow `all`, `3` or `claude#3`. Two rows with one name → refused with both addresses; your own
  name → refused.
- **The per-turn peer block shows the name** (`claude#1 "Deployer" [working]`) but not its source:
  that block is paid for on every prompt, the source is one `hub_instances` call away.

## Sending to a list (`to: ["3", "5"]`)

Added 2026-10-11 because instances used `to: "all"` whenever more than one peer cared, and every
broadcast is mandatory reading for everyone. `hub_send`'s `to` now also takes an array
(`mcp.rs::send_many`); `HUB_RULES` tells instances "all" is only for what concerns every one.

- **Mixed lists work** — local numbers, `claude#N` and `<project>#<n>` in one call. Duplicates
  collapse; your own number is skipped.
- **A closed recipient doesn't sink the send.** The rest get it; the reply's `skipped` says who
  didn't and why. A malformed entry, `"all"` inside a list, or an empty list aborts with nothing
  written — those are mistakes, not news.
- **Each inbox file carries `cc`** (the other recipients, addressed *from that recipient's side*:
  `claude#3` to a neighbour, `proj-a#3` across projects). `take_inbox` prefixes the body with
  `[also sent to: …]`; `body` itself stays raw.
- **One `messages.log` line per project**, `to` = `claude#1, claude#3, proj-b#1`. The app's
  `state.rs::mark_unread` treats a comma in `to` like `"all"` — one line, a file per recipient —
  which is why `body` must stay raw (it matches on body).

## Cross-project messaging (`<project>#<n>`)

`hub_send` / `hub_inbox` / `hub_instances` reach **every project open in this Mulpex window**.
Everything else stays strictly per-project: locks, `hub_spawn`, terminals, mute, the badges.

Before this, isolation was not a check — it was **unreachability**. An instance is handed exactly
one `MULPEX_STATE_DIR` (`pty.rs`), every hub path is `state_dir.join(…)`, so another project's hub
had no name a child process could utter. The feature is therefore mostly about *naming*.

- **The registry** (`mulpex-core/src/registry.rs`, published at the state ROOT as
  `temp/mulpex-<daemon pid>/registry.json`) is the one file that says what the other projects are, where
  each one's state dir is, and who is live in it. The **poll loop writes it** (`hub.rs`) because it
  is the only context holding every `Core` under one lock; `Core::registry_entry` builds an entry
  from the snapshot it already computed, so it costs no extra disk reads and inherits `statuses`'
  membership rule — shells and failed-to-start instances are absent, exactly as they are locally.
  Written only when the bytes change, temp+rename.
  - The root is per **PTY daemon** (`mulpex-<daemon pid>`, docs/ptyd.md — it outlives an app
    restart), so "reachable" means precisely "open in this Mulpex" — a second Mulpex with its own
    home is a separate universe, with no code to make it so.
  - A child knows its own `MULPEX_STATE_DIR = <root>/<project_key>`, so it finds the registry with
    `parent()`. **No new env var was needed**, which is why nothing in `pty.rs` changed.
  - Staleness is ≤200 ms — the same guarantee the per-project `instances` file already gives, so
    validating a foreign recipient is no more of a race than validating a local one.
- **Sending is a direct write into the target's own `inbox/<id>/`** (`mcp.rs::send_foreign`), not a
  brokered handshake like `hub_spawn`'s. That is the whole reason the feature is small: **nothing
  downstream changed.** Their 1 Hz listener Monitor wakes them, the `PostToolUse` nudge and the
  blocking `Stop` hook count it, `hub_snapshot`'s `pending` counts it, their amber tab badge lights
  — every one of those paths already existed, because the message lands where a local one would.
  The `<token>.done` handshake was rejected on latency: `hub_send` must feel instant.
- **Provenance rides on extra keys**, `from_project` / `from_project_dir`, the same way the
  remote-claude wake already rides on `from_terminal`. `take_inbox` reads only `ts`/`body` plus
  whatever `sender_label` decides, so the reader needed no change.
- **`sender_label` returns an address you can reply to** — `claude#2`, `cloud#2`,
  `term#4 (remote claude)`. The reply address is never assembled or guessed.
- **Both sides' `messages.log` get the line.** Logging only where `hub_send` ran would leave the
  recipient's unread badge climbing with nothing in its reader to explain it. `MsgEntry.from` is
  therefore a `String` address, not a `usize` — there was nowhere to put the project. The log lives
  in a per-pid scratch dir, so the format change costs no compatibility.

### The `#` collision — the trap, and why the parser is ordered

`claude#3` separates *kind* from *number*; `central-one#3` separates *project* from *number*. One
character, two jobs. That is a trap rather than a wart: `claude#3` is how an instance is written
everywhere else, so a model will eventually put it in `to` meaning the local instance 3. So
`registry::parse_address` resolves the kind words **before** any project lookup — `claude#<n>` is
the local instance, `term#<n>` is refused naming `hub_terminal_send` (promoting a rule `HUB_RULES`
only stated into one that is enforced), everything else is a project qualifier. Cost, accepted:
a project literally named `claude` or `term` needs a path qualifier (`dreamvps/claude#3`); the
errors say so.

Resolution is exact-dir, then **whole trailing path components** (`cloud`, `dreamvps/cloud`) — a
substring match would let `one` hit `central-one`. An ambiguous name is an error listing the
candidates' full paths **plus a suffix that actually disambiguates**; sending to the wrong
repository is a wrong answer, not an inconvenience.

### Two things that had to change, both quiet failures

- **`bounce_dead_inbox` had to learn `from_project_dir`.** A foreign message's bare `from` is an id
  in *another* project's numbering, so bouncing on the number alone hands a stranger's undelivered
  mail to whichever local instance shares it — mis-delivery, not a dropped message. It now resolves
  the sender through the registry and bounces back across the boundary; a sender whose project has
  closed is dropped rather than guessed at. Pinned by
  `a_foreign_bounce_goes_back_across_the_boundary_not_to_the_local_same_number`, which is
  non-tautological by construction (project B has a *live* `claude#2`, exactly where the old code
  put it) and was confirmed to fail with that message.
- **"Which project am I" cannot be a string compare** (`registry::same_dir`). The app writes the dir
  it opened; the helper asks with the canonicalized one, and on macOS `/var` vs `/private/var` is
  enough to disagree — a symlinked project path disagrees everywhere. The symptom is an instance
  seeing its **own** project among the "other" ones. **Found by driving two real helper processes,
  not by a unit test**, whose hand-matched strings agreed by construction.

### What deliberately did NOT change

`to: "all"` is still project-local — a message is mandatory reading, so one project must not be
able to stall another. Cross-project mail raises the recipient project's **amber tab badge only**:
no dock badge, no notification, keeping the documented rule that the dock badge means "a claude is
blocked on YOU". `hub_spawn` still only creates instances in its own project, terminals are still
un-driveable across the boundary, and locks are meaningless between separate checkouts. `HUB_RULES`
says all of this, and says the thing that matters most for correctness: an instance over there is a
**different repository and working tree**, so anything sent to it must be self-contained.

## Spawning instances (`hub_spawn`)

An instance can create new task-seeded siblings — e.g. fetch a list of tickets and spawn one
instance per ticket. The MCP helper runs in a **separate process** from Tauri and can't create
sessions itself, so `hub_spawn` (`mcp.rs`) is a **file handshake** through the poll loop:

- **Request:** `hub_spawn({tasks: [...]})` writes `state_dir/spawn/<token>.json`
  (`{from, tasks, ts}`), capped at `MAX_SPAWN_PER_CALL` (8) so a 50-item list can't fork 50
  `claude`s at once, then **polls** for `<token>.done` (~6 s) to return the assigned ids. That
  window and `SPAWN_STAGGER` below are coupled: a full 8-task batch spends ~3.5 s in stagger
  alone, so raising the stagger (or the cap) without raising the poll window turns a big batch
  into the "spawn requested, call `hub_instances` in a moment" fallback reply — correct, but the
  ids no longer come back in-line.
- **Fulfilment:** the 200 ms poll loop calls `Core::process_spawn_requests()` (`state.rs`), which
  consumes the request file into a `pending_spawns` queue and then **drip-feeds** it — at most one
  child per tick, and no closer together than `SPAWN_STAGGER` (500 ms) — spawning each via
  `spawn_instance_with_task_as(parent_id, task, agent)`. `<token>.done` is written only once the batch's
  last child is up, so the caller still gets every id in one reply. If anything spawned it emits
  `sessions-changed` so the frontend builds the new xterms (the existing reap path already
  republishes on removal; added sessions ride the same event via `TerminalPane`'s keyed
  `{#each}`). The drip-feed **never sleeps** — this runs on the shared poll loop, so blocking
  would stall every project's UI. Staggering exists because N simultaneous `claude` cold starts
  contend hard enough that a cold start can take tens of seconds (which used to blow the
  injection deadline; it now only delays the first turn).
- **Seeding + link:** the child's first prompt (`rules.rs::spawn_prompt` in `mulpex-core`, passed as argv) is just the task:
  start it, then `hub_send` a summary back to the spawner when done (listener arming is *not* in
  this prompt — it comes from the `UserPromptSubmit` hook like every instance). Still
  `[mulpex:hub]`-sentinel-prefixed (skips the sidebar task-capture) and a single line (task
  whitespace collapsed). The child is **auto-named** `name_from_task(task)` so the sidebar labels
  it, and is **not** focused — the user stays on their pane while children appear. Recursion is
  inherent (children also have `hub_spawn`); only the per-call cap bounds a single call. The
  sidebar nests the child under its spawner (`Core::parents`, persisted) — see **Spawned claudes
  nest under their spawner** in `frontend.md`. Closing a spawner does not close its children; they
  move up one level.
- **The task goes on the child's COMMAND LINE, and must never be typed into its TUI again**
  (`pty.rs`). `claude` takes an initial prompt as a positional argv argument, so `spawn_prompt`'s
  text is handed over at `exec` time: no readiness detection, no retries, no submit key, and
  nothing that can race the TUI. Verified end-to-end against a real `claude` v2.1.252 — 3,000 and
  12,000-character prompts arrive **byte-exact**, argv coexists with `--session-id`/`--settings`/
  `--mcp-config`, the `UserPromptSubmit` hook fires with the whole text, and the child can call
  `mcp__mulpex__hub_instances` **on its first turn** (so MCP servers are up before the prompt runs
  — measured against the real `mulpex-helper mcp`, not assumed).

  **Why the typing path is gone.** It silently truncated every task over ~1 KB. Driving a real
  `claude` v2.1.252 on a PTY exactly the way `pty.rs` did — one `write_all` of the whole prompt,
  400 ms, then a separate `\r` — and reading ground truth from the child's own transcript
  `.jsonl` rather than off the screen:

  | sent | received |
  | --- | --- |
  | 1200 | 1022 |
  | 1998 | 1022 |
  | 3000 | 1022 |
  | 6000 | 1022 |

  1022 is the macOS tty input-queue size (1024) minus two. `claude` collapses a fast burst into a
  `[Pasted text #1]` placeholder and submits only the first chunk it read; the rest is dropped,
  cutting mid-word. **Neither of the two obvious suspects was at fault**, and both were ruled out
  by measurement before the TUI was: nothing in Mulpex caps the string (the chain
  `hub_spawn` → `spawn/<uuid>.json` → poll loop → spawn spec was traced and grepped), and the
  kernel loses nothing either (600–12,000-byte writes into a raw-mode PTY whose slave reads late
  all arrive in full — the master write simply blocks).

  **This contradicts the note below**, which recorded 2 k / 8 k / 9 k-char tasks landing intact on
  claude **v2.1.235**, and a 10,213-character prompt reaching a child's transcript whole. Both
  measurements stand; the difference is the `claude` version. Treat that as the lesson rather than
  as a discrepancy to resolve: **the TUI is someone else's UI, and delivering data through it is a
  contract that can be withdrawn by an upgrade you did not make.** argv is an interface; typing
  into a text box is not.

  The old machinery is deleted, not disabled: `input_box_ready` and its two chrome styles,
  `RULE_RUN`, the rolling `TAIL_CAP` output tail, `READY_FALLBACK`, the 90 s `READY_TIMEOUT`,
  `INJECT_ATTEMPTS`, `VERIFY_WINDOW` and the Ctrl-U retry loop. What survives is one **delivery
  watchdog** thread whose only job is the case the hook cannot cover: a child that never reaches a
  first turn at all. Everything else about delivery is now answered by the child itself.

### A slow spawn must not look like a lost one

Reported from the field: two consecutive `hub_spawn` calls each returned `ok: true` with a new id,
the instance appeared, and it sat there doing nothing. The spawner checked `hub_instances`, saw
`{"status":"waiting","task":""}`, concluded the seeding had silently dropped its 9,000-character
assignment, and re-sent the whole thing by hand with `hub_send`.

*(Historical — this is the v2.1.235 investigation that produced the readiness machinery. That
machinery is gone; the reasoning about what a spawner can and cannot read is why the delivery
verdicts above exist, and still applies.)*

**Nothing was ever dropped.** The child's own transcript has the injected prompt arriving intact,
all 10,213 characters of it, **91 s after the spawn** — i.e. at the `READY_TIMEOUT` ceiling, the
readiness bug above. The spawner's manual `hub_send` went out 19 s *before* the real task landed.
Length and content were ruled out by measurement first, driving a real `claude` on a PTY: 50 /
2 k / 8 k / 9 k-char tasks and an 8.5 k Hebrew one (15.5 KB of UTF-8, with backticks, `===`
headings and `--flags`) **all land on attempt 1**. The PTY itself only starts discarding above
~25 KB, and `write_all` blocks rather than truncating below that.

What made a slow spawn *unfalsifiable* is that every signal a spawner can read says exactly what a
lost task would say:

- **`status: waiting`** is `mcp::status_of`'s **default for a missing status file** — and a child
  that has not taken a turn yet has no status file. It is not reporting idleness; it is reporting
  ignorance, in the same word.
- **`task: ""`** is what a spawn child shows for its *whole life*, not just at startup: the
  prompt carries the `[mulpex:hub]` sentinel precisely so `hook::userpromptsubmit` skips capturing
  it (that same sentinel is now what routes the prompt into the delivery check). Every other row in the listing has a task, so the empty one reads as broken.
- **`ok: true`** was answered as soon as the child *process* existed. Creating a process is not
  delivering a task, and the two were minutes apart.

So the spawn path now publishes what it knows, and the API stops asserting what it doesn't:

- **`spawn_instance_with_task_as` seeds `tasks/<id>` with the assignment before the child exists**, so
  `hub_instances` shows what it was sent instead of `""`. (Removed again if the spawn itself
  fails, so a number handed to somebody else can't inherit it.)
- **Delivery publishes a verdict to `spawning/<id>`** (`mulpex_core::spawn_delivery_path`):
  `pending` written synchronously by the spawn path, then one of three outcomes. Returning
  quietly was the original defect — same shape as every other silent failure in these notes
  (**How this codebase fails** in [../CLAUDE.md](../CLAUDE.md)). A subdir for the usual reason: a
  bare integer at the state-dir root is scanned as a status file (`mcp::live_ids`).
- **The child rules on its own delivery, because it is the only one who can.** Mulpex knows what
  it sent; `claude` knows what it got; **only the `UserPromptSubmit` hook sees both**. So the
  spawn path writes the exact prompt to `spawning/<id>.expected`
  (`mulpex_core::spawn_expected_path`) and `hook::verify_spawn_delivery` compares it with the
  prompt that actually arrived: equal clears the verdict (delivered, *and verified so*), unequal
  writes **`partial`**. The watchdog in `pty.rs` never overrules a verdict the hook reached — it
  only writes `failed` for a child that never began a turn, or died before one.

  **`partial` is the state this whole mechanism exists for.** `failed` is loud by nature: the
  instance sits there doing nothing. A mangled brief is the opposite — the instance is *working*,
  looks healthy, and produces confident output about the wrong task. Under the typing path that
  case was completely invisible: a turn had genuinely started, so every signal the app could read
  said success, and the spawner was told `ok: true` while its child worked from the first
  kilobyte of a 6 KB brief. Delivery is argv now and cannot truncate; the check stays anyway,
  because it is what keeps the *next* delivery mechanism honest.
- **`hub_instances` reports `task_delivery`** (`pending`/`failed`/`partial`, absent once
  delivered and verified) with a note saying what to do about it — wait, `hub_send` it yourself,
  or (for `partial`) interrupt the instance, re-send, and report the bug. An instance nobody
  spawned carries no delivery claim at all.
- **`hub_spawn` waits for delivery** (`await_delivery`, capped at `SPAWN_DELIVERY_WAIT` = 60 s) and
  **`ok` tracks the task, not the process**: `tasks_delivered` / `tasks_not_delivered_yet` /
  `tasks_never_delivered` / `tasks_delivered_mangled`, with `ok` true only when every task landed
  intact. `partial` is a **terminal** verdict, deliberately not folded into `pending` — rolling
  the worst outcome into the most benign one is the exact error this section is about. An
  unresolved wait is still reported as `pending` rather than rounded up to success; the
  no-response fallback reply is `ok: false` too. The tool description says all of this, including
  that a brand-new instance showing `status: waiting` is *normal* while delivery is pending.

Pinned by `hub_instances_says_whether_a_spawned_task_actually_arrived` (three instances, none with
a status file, so they are indistinguishable without the marker),
`hub_spawn_never_claims_ok_for_a_task_that_did_not_arrive` (all four verdicts, including a
`partial` that must not read as pending), `hook::a_mangled_spawn_task_is_caught_by_the_child_itself`
(the 1022-character cut, checked by the real comparison the child runs) and
`pty::a_long_task_reaches_the_child_whole`.

The one that actually guards the mechanism is
`state::a_spawned_child_receives_its_whole_task_on_its_command_line`: it runs the real production
path (`spawn_instance_with_task_as` → `Session::spawn` → `CommandBuilder` → `exec`) against a stub
`claude` on `PATH` that records its argv, and asserts a 6,000-character task arrives whole. A unit
test on the prompt builder cannot catch a return to typing — only reading the child's real argv
can. It is `#[ignore]`d because it must own the process (`claude_bin`'s `merged_path` and
`resolve_claude` are `OnceLock`s, so the stub has to be resolved before any other test resolves the
real binary); run it alone:

```
cargo test --lib -- --ignored --exact \
  state::tests::a_spawned_child_receives_its_whole_task_on_its_command_line
```

Confirmed non-vacuous: with the `cmd.arg(prompt)` line removed it fails, reporting the
append-system-prompt as the last argument instead of the task.


## Closing instances (`hub_close`)

The inverse of `hub_spawn`, and it exists for the same workflow: an orchestrator that fans six
workers out could create them but not clean them up, so a finished fan-out left six idle rows for
the user to close by hand. It rides the **same request channel** `hub_terminal_close` uses —
`state_dir/termreq/<token>.json` → poll loop → `<token>.done` — because the helper is a separate
process and cannot touch a PTY. (`mcp::terminal_request` is now `app_request` for that reason; the
directory keeps its old name, which is a wire format three processes agree on rather than a
description of what rides it. The `mpx` daemon reads the same dir and applies the same op in
`mulpex-cli/src/terminals.rs`.)

**Two halves of the decision, on two sides, on purpose.**

- **The helper decides caller errors**, and any one of them aborts the whole call with nothing
  queued: a malformed address, `"all"`, a `<project>#<n>` from another project, and closing
  yourself. `close_targets` is split out and pure precisely so those can be tested without a
  Mulpex on the other end — a request file written on the way to a refusal would be applied later
  by a poll loop that never sees the reasoning. `"40"` and `"claude#40"` dedup to one id, or the
  second attempt would come back as "no claude#40 is open" — a refusal reported for a close that
  worked.
- **The app decides everything about live state**, per id, and reports it: not open, is a terminal
  (pointed at `hub_terminal_close`), or busy. A partly-refused batch is still `ok: true` at the
  request layer — the refusals are a *report*. Only `hub_close` itself turns an **all**-refused
  batch into a tool error, where nothing the caller asked for happened. Five workers must still
  close when the sixth is mid-turn.

**Self-close is deferred to the end of the calling turn** (since 2026-11-20; it was refused
before). The user asks a worker to "wrap yourself up when done", and needing a second claude to do
it was the friction. Killing the caller inside the call is still wrong — the MCP call would never
return and whatever it was about to say would be lost — so naming yourself (`"self"`, `"me"`, your
number or address; alone or in a list with others) only schedules it:

- **`hub_close` (helper) writes `closeself/<id>` = `pending`** and answers at once. No app request:
  nothing about live state can refuse it (the caller is by definition mid-turn, which is exactly
  what the busy check rejects). In a mixed list it is written only after the app answered for the
  others, so a call that errors never leaves a hidden close behind.
- **`hook::stop` turns it `ready`** when that turn really ends — and skips the unread-mail block
  while a close is pending (unread mail bounces to its senders on close, the user's chosen rule).
  Not on a codex turn that ends asking the user (`needs`); that turn ends after the answer.
  Background work does not hold it open: the instance asked to go, and the close takes it along.
- **`Core::process_self_closes` (poll loop)** turns a `ready` mark into a **5-second countdown**
  (`SELF_CLOSE_GRACE`, in memory in `self_closing`), so the user can read the last reply: the
  pane shows "This claude closed itself — closing in N…" with **Keep open** (`cancel_self_close`),
  the sidebar row a `⏻ N` timer (`SessionInfo.closing_at`, epoch ms; `Countdown.svelte` ticks only
  while shown). When it runs out the row closes through `Core::close` — the ⌘W path — skipping a
  row ⌘⌥S holds; marks for rows that are not open are dropped. `hub_close`'s description and
  reply tell the claude about the countdown. Closing *another* idle instance stays instant.
- **A real user prompt cancels it** (`userpromptsubmit`, the branch that knows the turn is the
  user's): if they interrupted that turn (no `Stop`) and then talk to it, they want it alive. Peer
  mail does not cancel. A ⌘⇧R restart and `forget_*_files` clear the mark too.

**Closing a BUSY instance is scheduled the same way** (since 2026-12-21; it was refused before).
The worker pattern is "hub_send the report, then end the turn", so the report always reaches the
orchestrator *before* the worker's turn ends: an orchestrator closing on receipt raced and was
refused every time, got no event when the worker went idle later, and left the row for the user
(reported by cloud#2). Now, without `force`, a busy row is neither killed nor refused:

- **`close_instance` (app) writes `closeself/<id>` = `pending <from>`** — the same mark, plus the
  closer's number (`mulpex_core::CloseMark`; a bare `pending`/`ready` is still a self-close). It
  answers with the id in `scheduled` **and** in `refused` with a reason that says it will close
  by itself — so a helper older than `scheduled` still tells its caller the truth; the new helper
  filters those out and reports success ("its close is scheduled… nothing more to do"). An
  existing mark (it is already closing itself, or someone scheduled it) is kept.
- **`hook::stop` turns it `ready <from>`**, keeping the number; same rules as self-close (not on
  `needs`, unread mail is not held).
- **The app's fallback**: a `pending <from>` mark on a row that is `waiting` with nothing in
  flight is promoted as if `ready` — it covers the turn that ended between the busy check and the
  write, and a row whose helper predates scheduled closes. Never for a bare `pending` (a claude
  closing itself is `working` until its own `Stop`, and `needs` must wait for the answer).
- **The countdown names the closer** (`SessionInfo.closing_by`, e.g. `claude#2`): "claude#2 closed
  this claude — closing in N…", Keep open as before.
- **The user typing to the row cancels it at either stage** — the hook already drops any pending
  mark on a user prompt, and `process_user_prompts` also drops a peer-started *countdown* (a
  self-close countdown stays; Keep open stops that one).

Pinned by `state::a_scheduled_close_waits_for_the_turn_and_yields_to_the_user`,
`mcp::hub_close_reports_a_scheduled_close_as_success` and
`close_mark_round_trips_and_reads_the_old_words`; the real helper's `hook stop` was run on
`pending 2` → `ready 2`.

No sidebar indicator for the pending state — the row just goes once the turn ends. Measured: a real
`claude -p` (Haiku) calling `hub_close {to: "self"}` through the real helper left `closeself/3` =
`ready` after its turn; the app half is `state::self_close_waits_for_ready_then_closes_the_row`
(real PTY sessions); the helper half `mcp::hub_close_names_yourself_every_way` and
`mcp::hub_close_self_schedules_without_asking_the_app`.

**Busy is `mulpex_core::close_busy_reason`, shared by both frontends** — a policy about when it is
safe to kill someone's work must not exist in two copies that can drift. It checks the **delivery
mark before the status**, and that order is the whole point: a just-spawned instance whose task is
still in flight has written no status file, and a *missing* status file reads as `waiting` — the
same word an idle instance gets (the `status_of` default trap again). By status alone, the moment a
worker is least safe to close is indistinguishable from the moment it is most safe; `spawning/<id>`
is what separates them. `needs` is deliberately **not** busy: an instance blocked on the user is
going nowhere until someone answers it, which is exactly when closing it is the right call.
`force: true` skips the check.

Closing is `Core::close` — the same path ⌘W takes — so a closed instance's file locks release, its
undelivered mail bounces back to its senders, and `closing` is what makes the killed claude
*removable* by the next reap rather than kept as a failed start. Nothing prunes the store on
either frontend: both derive it from the live session list every tick.

Pinned by `mcp::hub_close_refuses_all_and_other_projects`,
`mcp::hub_close_dedups_the_same_instance_written_two_ways`,
`a_spawn_still_in_flight_is_busy_even_though_it_looks_idle` (the `waiting`-vs-in-flight case that
motivates the check order) and `state::close_instance_closes_idle_claudes_and_refuses_the_rest`,
which drives the whole handshake against real sessions: one idle claude closes, a busy one is
scheduled *and left alive*, a terminal is refused with the tool that does close it, an unknown id is
refused, and `force: true` then closes the busy one.

**Not verified: the `mpx` (tmux) side.** It compiles and mirrors the desktop arm, and it shares
`close_busy_reason`, but no test drives it — `mulpex-cli` has no tmux fixture, and this was not
run against a live daemon.

## Messages from the app itself

`Core::send_app_message` writes `{"from":0,"from_app":true,"ts","body"}` into an inbox and logs
it to `messages.log` as sent by `Mulpex` (`mcp::APP_SENDER`). `sender_label` turns `from_app` into
"Mulpex" — without it `from: 0` would read as a "claude#0" to reply to — and `HUB_RULES` says a
message from "Mulpex" is the app: do what it asks, never `hub_send` a reply. `bounce_dead_inbox`
already skips `from: 0`, so an app message to a claude that dies is dropped, not bounced. Two
senders: ⌘⇧Q Checkpoint & Quit and its wake ([sessions.md](sessions.md)), and the Board's change
messages (below). Each body also says "do not reply" itself, because a claude spawned before it shipped has
the old `HUB_RULES`.

## Messages from a script (`mulpex-helper send`)

For a plain process on the same machine — a Slack/Trello bridge under systemd, a cron job — that
must wake an instance. A Monitor a claude arms itself dies at 30 minutes; the hub listener does
not, so pushing into the inbox is the durable way to watch something.

```
~/.mulpex/bin/mulpex-helper send --project cloudraw --to 9 --from slack-bridge -m "text"
                                  (or --file msg.txt, or the body on stdin; --to cloudraw#9 alone works too)
```

- **Finding the hub without `MULPEX_STATE_DIR`:** `<mulpex home>/ptyd/ptyd.pid` → the state root
  `<temp>/mulpex-<pid>` → `registry.json` (the same file cross-project sends read). A service whose
  `TMPDIR` differs from the app's sets `MULPEX_STATE_ROOT`.
- **Refuses, never queues** (exit 1, reason on stderr): Mulpex not running, unknown project, an
  instance not in the registry. Mulpex reaps a dead instance's inbox, so held mail would rot; the
  caller retries. Exit 2 is bad usage, an empty body, or a body over 8 KB.
- **The file** is `{"from":0,"from_script":"<label>","ts","body"}`, written beside the inbox and
  renamed in. `sender_label` shows it as `<label> (script)`; `bounce_dead_inbox` skips `from: 0`
  like an app message; `parse_target` refuses a `hub_send` to a `… (script)` name with a reason.
  An MCP server spawned before this shipped shows the sender as `claude#0`.
- Code: `crates/mulpex-core/src/send.rs`.

## Ask All Claudes (⌘⇧D) — the one app message that IS answered

`broadcast.rs` sends one question to the picked claudes of every open project, through
`send_app_message` like the senders above.

- **⚑ Only roles (N)** picks exactly the claudes that hold a role ([roles.md](roles.md)); hidden when
  there are none. It is only a selection: the backend gets the same `targets`.
- **It follows the host in front.** With Local in front it asks this Mulpex's claudes; with a remote
  host in front, that host's (`broadcast_*` are allowed in `remote/rpc.rs`, and `client.rs::lower`
  translates `targets[].handle`). The round and its Sonnet summary run on that host;
  `broadcast-summary` is in `desktop.rs::EVENT_NAMES`, and `broadcast.ts` matches it by `reqId`.
- **One round per host.** `broadcast.ts` keeps a round per slot, so a local round keeps going while
  a remote host is in front. A host still keeps one round of its own: a ⌘⇧D from its own window
  replaces one started from afar, and the reverse (chosen 2026-10-19). The answer cannot come back by `hub_send`: "Mulpex"
is not an address, and `HUB_RULES` forbids trying. So there is a dedicated tool,
`hub_reply_broadcast {id, answer}`:

- **Where it writes.** `broadcast/<bid>/<my id>.json` in that project's scratch dir
  (`mulpex_core::broadcast_dir`, which also refuses any id that is not a plain token). It writes a
  temp file and renames it, and logs the answer to `messages.log` as `claude#N → Mulpex`.
- **When it refuses.** Unless `broadcast/<bid>/open` exists. The app writes that marker when it
  sends, and removes it on cancel or when a new round replaces this one. So a late or guessed
  answer is refused.
- **`HUB_RULES` is untouched.** The question's body states the exception itself ("through that
  tool only, never hub_send"), and the tool's description says to use it only when a Mulpex
  message asks.
- **Row states** come from `broadcast_progress`, which the frontend polls once a second:
  `sent` (inbox file still there), then `busy` / `read`, then one of the final states:
  - `replied`: the answer file exists.
  - `gone`: the claude closed.
  - `fallback`: the claude read the question and sat `waiting` for 1.5 s with no answer file. Its
    last assistant text from the transcript (`remote::chat::parse_line`) becomes the answer, minus
    the "⟳ hub message from …" line.
  - `noanswer`: the same, but with no text at all.
- **The summary.** When every row is final, the frontend runs the summary itself. "Summarize now"
  runs it early, over what has arrived so far. It is a headless Sonnet with no tools and no saved
  session, streamed as `broadcast-summary` events; the prompt is `broadcast_prompt.md`.
- **Measured** (`broadcast::tests::a_real_round_end_to_end`, real claudes in two projects,
  2026-10-15):
  - Asked a question, both claudes called the tool, and the round completed in about 10 s.
  - Told not to use the tool, both fell back to their transcript text.
  - Sonnet named both projects in its summary.

## The Board (`hub_board`)

Replaced the per-claude To Do list (`hub_todo`, `todos.rs`) on 2026-10-20. One board per project
([frontend.md](frontend.md) for the UI); `src-tauri/src/board.rs` is model, outbox and store.

- **In use while it has columns (`Board::active`), per project.** The On/Off switch went on
  2026-11-30 at the user's request: the board is always there, but a claude must not use or offer
  it before it is prepared. While it has columns the app keeps `<state_dir>/board_on` holding them
  (`Core::sync_board_flag`, rewritten after every user edit, decision and claude call) and
  `hook::userpromptsubmit` carries `rules::BOARD_RULE` + those columns on every turn of every
  claude — no message when the first column appears. `HUB_RULES` says the board exists, that an
  empty one is never used, offered or mentioned unasked, and that a claude the user asked to set it
  up proposes columns (MCP tools load lazily — without that line "add it to the list" sent a claude
  searching for a file). On an empty board every call but `columns` is refused with
  `board::EMPTY_BOARD`; a `columns` call there applies at once (a proposal decided on the spot, on
  a copy, refused if it leaves no column). A new board has no columns; `Board::starter()` (To Do /
  Doing / Done) is only for the To Do migration and tests. `Board.on` is still in the file, unread;
  the view sends `on = active()` for an old phone app, whose "board-on" request now just answers
  that.
- **The app is the only writer.** The tool rides `app_request`'s `termreq/` as `op: "board"` with
  `from` stamped from the env identity. An old helper's `op: "todos"` and an old tool list's
  `hub_todo` both answer "use hub_board".
- **What a claude gets back is small on purpose (context rot).** Its own active cards only:
  title, column, a 300-char detail preview, the last comment; cards in the LAST column title only;
  archived never. `id` reads one card (any) in full with image paths; `scope: "all"` lists every
  active card, slim (an orchestrator). Since 2026-12-27 (a viva-la-rts claude measured it: 54
  comments on one card, ~3 KB back per comment posted) `id` shows the **10 newest comments**
  (`board::CommentPage`; `comments: N | "all"`, `comments_after: n`; each comment has its place in
  the thread as `n`, stable because comments are never deleted; `comments_hidden` says what is
  missing), and **every action but `list` answers only `{done}`**, never the card list. A
  "state so far" field was considered and refused: that is the card's `detail` (`BOARD_RULE`
  says so). The board can hold hundreds; a claude's context must not.
- **Claude powers**: add / update / move / comment / archive — on any card, so an orchestrator can
  create or assign its workers' cards (that tells them). No delete (only the user).
- **Columns: a claude only PROPOSES** (`action: "columns"`, `changes` + `why`; added 2026-10-20 at
  the user's request — "he must ask my permission"). `Board::propose` validates the whole set by
  applying it to a copy (names resolve as the changes go, so a later change may name a column an
  earlier one adds) and stores it in `Board.proposals`, columns as `ColRef::Id` (survives the user
  renaming it meanwhile) or `ColRef::New` (added by the same proposal). The panel shows each with
  Approve / Reject… (optional reason); the Board tab's count and a ▤ badge on the project tab count
  them. `Board::decide` applies all or nothing through the user's own column edits — an approval
  that no longer fits (a column it names is gone) is refused and the proposal stays, to reject —
  and the answer goes to the proposer at once as a Mulpex message; cards a delete moved are told
  like the user's own delete (after the pause). Every claude sees the new columns via `board_on`.
  `images: [absolute paths]` are validated by content and copied into the store.
- **Cards are numbered per project, monotonically, never reused.**
- **Delivery: `board::Outbox`, drained by `Core::drain_board_outbox` on the poll loop.** Every
  change makes `Event`s for the card's assignee (unless the assignee did it; reassigning tells both
  sides). **There is no UPDATE (removed 2026-12-02 — "it's annoying, I want immediate update").**
  The USER's events go out once the user has made no edit for `board::SETTLE` (2 s, per claude:
  every user edit restarts that claude's clock, so dragging three cards or posting two comments
  is one message); a claude's change for another claude goes at once. Queued events fold per card
  (latest state wins — a card moved twice is "now in C"; archive then restore says nothing) into
  one message, through the usual gates: listener ready, or `working`, or `TODOS_WAIT` (180 s). A
  row gone for good (⌘W) takes its queue with it. **Only a real change counts**: each event
  carries the card's `Snap` from before its edit, the first per card is the baseline, and the
  message compares the card now against it — a move there and back, a hand-off and back, an edit
  undone, or a card made and deleted within one pause is no change and sends nothing. Comments
  always count, and are final once posted (no edit/delete — they are sent within seconds). The
  outbox is **saved in the board file**, so a quit keeps what was not sent; a file from an older
  Mulpex with changes held for UPDATE (`waiting`) has them sent on the next launch.
  History: a 5 s timer shipped first (2026-10-20) and was replaced the same day by the UPDATE
  button; the user removed the button six weeks later.
- **Question cards (2026-12-02, replacing plain-string `choices`).** A card may carry
  AskUserQuestion's own `questions` array (`add`/`update` `questions`; validated by
  `questions::validate` plus unique non-empty labels, ≤ 8 options, ≤ 40 000 chars of JSON; `[]`
  removes them; `choices` is refused with the way forward). The panel and the phone draw the real
  dialog (`QuestionForm.svelte`, shared with the async-question cards; the phone's `QForm.svelte`).
  **Submit / Dismiss is not queued**: `BoardEdit::Answer {n, qrev, answers}` / `Dismiss {n, qrev}`
  → `Board::answer` records it on the card (`answer`, locked from then on) and `Core::board_edit`
  sends `[board #N] Your questions on Board card #N "…" have been answered: "q"="a" (user notes:
  …). You can now continue…` — `questions::answers_text`, the async card's wording — to the
  assignee, or the claude that made the card when it has none. `qrev` bumps whenever a claude
  sets different questions (which also drops an earlier answer), so an answer to a version the
  user never saw is refused. A claude reads where it stands as `user_answer` (`list`: `asks` =
  the question texts only; `id`: the full `questions`). Old cards' `choices`/`chosen` become one
  question (the title asks, a pick already made is the answer) on load (`Card::upgrade`).
- **Watching (2026-12-27, asked by a "Needs Gidi Helper" role in another project).** Delivery above
  reaches only a card's assignee; a claude whose job is to follow OTHER claudes' cards calls
  `hub_board` `watch` with `column` (or `scope: "all"`), and `unwatch` the same way (`scope: "all"`
  ends every watch of its own). `Board.watches` = `{by, col: Option}` in the board file, **by
  instance number**: a role's seat keeps its number, so a new holder inherits the watch, and
  `drain_board_outbox` drops the watches of a row gone for good (like its queue). `list` answers
  `watching`. **How a watcher hears it:** every `apply_claude` / `apply_user` / approved `decide`
  diffs the board against `Board::before()` (each card's `Snap`, now with `urgent`, and comment
  count) in `watch_events` — so every kind of edit reaches watchers alike, with no per-edit list of
  who to tell. A card counts for a column it was in or is in now (archived = in none); the watcher
  is skipped when it made the change or owns the card before or after (its owner message covers
  it). The events ride the same outbox (`Event.watch`), same settle and gates; `Outbox::take`
  renders them as a second part, "Changes in what you WATCH…" (`watch_lines`: moved from/into,
  urgent, edited, handed over, archived, deleted, new; comments verbatim; detail + images when the
  card enters or is edited), against each card's first baseline, so a round trip says nothing. A
  watched column that is deleted ends that watch, and the watcher is told once by name. Not covered:
  a card's questions being answered (`Board::answer`) tells only the asker.
- **The message is self-contained**: per card what changed, comments verbatim, `[image: <abs
  path>]` lines the claude Reads, and — for a card new to it (added, or handed over) — its detail
  and images, so it can act without a tool call (measured: without that, claude#2 had to call
  `list` to find the image). Then "Act on this now … Do NOT hub_send a reply".
- **Store**: `<home>/boards/<key>.json` (`{dir, board}`, atomic tmp+rename) and images in
  `<home>/boards/<key>/img/<uuid>.<ext>` — ids are validated as `<hex-uuid>.<ext>`, so one can never
  name a path. Per project: NOT pruned by ⌘W. A deleted card's images go with it; unreferenced
  images older than a day are swept on load (an upload never sent).
- **Migration**: with no board file, the old `todos/<key>.json` (or `asks/`) becomes the first
  cards — each open item a card in the first column, assigned to its claude, comments / choices
  (as a question) / urgent kept, a `for:` worker noted in the title — and the board is on if any row had its list on
  (the sessions file's `todos` column is still READ for this; it is now always written empty). The
  old file is renamed `.migrated`.
- **Every change marks the store dirty**; the poll loop emits `board-changed {handle}` (forwarded
  to remote desktops) and bumps `board_rev` in the phone's view.

## Async questions (AskUserQuestion with `metadata.source: "async"`)

The real AskUserQuestion blocks claude until the user answers. A claude that has other work not
depending on the answer calls it **exactly as usual** plus `metadata: {"source": "async"}` (an
existing optional field of the tool's schema). Using the real tool rather than a new MCP one is
the point: the model is trained on its 1–4 questions / 2–4 options shape and fills it well.

- **The hook** (`hook.rs::askq` → `queue_async_question`): flagged → card file
  `questions/<id>/<qid>.json` (`mulpex_core::questions`, qids `q1, q2…` unique per project via
  `create_new` on `questions/ids/<qid>`), **no** `dialog/` file, **no** `needs`, and
  `permissionDecision: "deny"` with `questions::queued_reason`. Claude Code shows it as
  `PreToolUse:AskUserQuestion hook error: Queued as async question qN…`, which is why the reason
  (and `PLANNING_RULES`) say twice that it is not an error or a refusal. Unflagged, or a payload that
  fails `questions::validate` → the old path, the real dialog opens.
- **The rule** lives in `PLANNING_RULES` (`ASYNC QUESTIONS —`), not `HUB_RULES`: codex has its own
  planning rules and must never read "AskUserQuestion".
- **Edit / cancel**: `hub_question_edit(id, questions)` and `hub_question_cancel(id)` are done by the
  helper on the file directly (no `app_request`); only the owner instance can touch its card. Edit
  bumps `rev`.
- **The app**: the poll loop compares `questions::signature` (instance, qid, rev) per project and
  emits `questions-changed {handle}` (forwarded to remote desktops). `question_answer` checks the
  `rev` the user saw (an edit meanwhile refuses the answer), sends **one** Mulpex message per card in
  AskUserQuestion's own result wording prefixed `[async qN]`
  (`questions::answer_message`), then deletes the card. `question_dismiss` sends
  `questions::dismissed_message` ("use your best judgment, and say what you chose").
  Cards die with the instance (`forget_session_files`).
- The answer reaches an idle claude through the normal listener wake. Measured end to end on
  2026-11-26 (verification-log).
- **The phone** shows and answers them too (row pill, chat, Board strip; counted in its push
  summary) → [remote-control.md](remote-control.md) "Async questions on the phone".

## Codex instances

A codex is a full hub peer: same MCP server (tool names are `mcp__mulpex__hub_*` there too, but the server gets its `MULPEX_*` through an explicit `env` table — it does not inherit), hooks passed per launch, `codex#N` addresses in the shared number space (`parse_address` accepts it; `hub_instances` reports `agent` and `address`, read from `agents/<id>`). `hub_spawn` takes `agent` (default: the spawner's), `hub_remote_open` takes `agent` (default claude). Codex has no monitors, so the **app** wakes it: `wake.rs` runs `codex queue` and counts a ring only when the codex's UserPromptSubmit hook acks it (`wake/<id>.ack`), shown on the row either way. → [codex.md](codex.md)
