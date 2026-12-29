# Instances: launch, status, identity, persistence

How a `claude` instance is born, what its status word means, and how it is remembered across
restarts. Read this before touching `pty.rs::claude_command`, `claude_bin.rs`, `hook.rs`'s status
writes, `persist.rs`, or `state.rs::reap_dead`.

Back to [CLAUDE.md](../CLAUDE.md).

## claude binary

Mulpex launches the **user's stock `claude`** (`pty.rs::claude_command`) — no byte-patching, no
re-signing. (The deprecated TUI shipped a `patch-claude-maxq.py` hack that raised the
`AskUserQuestion` caps to 10/10; that was intentionally dropped so instances behave exactly like a
plain `claude`. The matching "you may ask up to 10 questions/options" NOTE was removed from
`PLANNING_RULES` too — only the zero-assumptions planning discipline remains.)

### Finding it from a GUI launch (`claude_bin.rs`)

A bundle launched from **Finder inherits LaunchServices' environment, not a login shell's** —
`PATH` is the bare `/usr/bin:/bin:/usr/sbin:/sbin` and there is no `TERM`/`LANG`. `tauri dev`
hides this completely by inheriting the terminal's env, so both consequences only ever appeared
in the shipped `.app`:

- **`claude` was unfindable** (the installer puts it in `~/.local/bin`), so a bare
  `CommandBuilder::new("claude")` failed to spawn → `Core::open` errored → `open_project`
  returned `Err` → the frontend swallowed it in a `console.error`. Clicking a project did
  *nothing*, silently. `claude_bin::merged_path()` now rebuilds the real `PATH` — a
  `$SHELL -lic` probe (5 s timeout, killed on overrun; the only way to see nvm/asdf/volta) then a
  fallback list of known install dirs — resolves `claude` to an **absolute path**, and passes the
  same `PATH` to the child so *its* Bash tool finds `node`/`git`/Homebrew. Cached in a `OnceLock`,
  warmed on a background thread in `setup()` so nothing pays the probe inline.
- **Output was monochrome** — neither `portable_pty` nor `pty.rs` set `TERM`. The child talks to
  **xterm.js**, so we declare that emulator rather than inherit whatever started Mulpex:
  `TERM=xterm-256color` + `COLORTERM=truecolor`, plus `LANG` only when absent.

- **Every instance opened logged out** — the symptom is `Not logged in · Please run /login` in
  every pane at once, and it is the same fact one layer up: `PATH` was never the only casualty.
  `portable_pty` passes *our* environment through, and a Finder-launched bundle's environment is
  LaunchServices', which never sourced an rc file — so **nothing the user exports reaches the
  child**. For anyone authenticating by token (`CLAUDE_CODE_OAUTH_TOKEN` / `ANTHROPIC_API_KEY`
  exported from `.zshrc`, commonly by a refresher daemon, with **no `~/.claude/.credentials.json`
  on disk**) that variable *is* the entire credential, so every ⌘T instance opened logged out
  while the user's own terminal was fine.

  So the probe now harvests the **whole login environment** (`$SHELL -lic '… env -0 …'`, NUL-
  separated so a value containing a newline survives) and `pty.rs::base_env` forwards it to every
  child. What is *not* forwarded is `claude_bin::DENY`/`DENY_PREFIX`, each entry with its reason:
  `PATH` (replaced by the merged one), `TERM`/`COLORTERM` and the terminal-identity vars (the
  child talks to xterm.js, not to whatever ran the probe), `CLAUDE_CODE_CHILD_SESSION`/
  `ENTRYPOINT` (inheriting the child marker silently disables transcript saving and breaks
  `--resume`), `IS_SANDBOX` and `MULPEX_*` (hub identity is assigned per session — and if Mulpex
  was launched from inside a Mulpex claude, the login shell carries *that* instance's id), and the
  shell's own bookkeeping. `LANG` now comes from the login shell when it has one; the
  `en_US.UTF-8` fallback only fires when neither environment names one.

  **The environment is re-probed every `ENV_REFRESH_INTERVAL` (10 min) on the warm-up thread, and
  `PATH` deliberately does not follow.** Auth tokens rotate and Mulpex is left open for days, so a
  value pinned at launch eventually logs every *new* instance out — but `resolve_claude` hands out
  an absolute path derived from the first `PATH`, and a `PATH` disagreeing with the binary already
  chosen is worse than a stale one. A failed re-probe keeps the last good environment: a stale
  token beats no token.

  Two reasons this stayed invisible for so long, both the usual ones: a ⌘⇧T **terminal was never
  affected** (`$SHELL -l -i` sources the rc files itself, so the user's own shell always looked
  healthy), and it **cannot reproduce under `tauri dev`**, which inherits the launching terminal's
  environment. The pane also says `Please run /login`, which reads as a Claude Code problem rather
  than a Mulpex one.

Failure is now visible rather than swallowed: a `claude_status` command backs a **picker banner**
when the CLI is missing, and `open_project` errors render inline in the picker.

## Status words: what `needs`, `working` and `waiting` mean

The sidebar dot, the dock badge, the red tab badge and the updater's busy guard all read one
word per instance, written by the hooks in `mulpex-core`. Two things that look like idleness are
not, and each needed its own fix.

### `needs` means a pending question or plan, and nothing else

Red is the strongest thing the sidebar can say, so it is reserved for the two states where the
instance is genuinely holding something up and one keystroke from the user unblocks it:

- **`PreToolUse[AskUserQuestion]`** (`hook askq`)
- **`PreToolUse[ExitPlanMode]`** (`hook plan`) — a plan waiting for approval

Those are the **only** writers of `needs`. In particular the `Notification` hook is not: it used to
write `needs` for `permission_prompt` *and* for `idle_prompt`, and since `idle_prompt` fires 60 s
after **every** turn end, red was the resting state of a perfectly healthy instance. A signal that
is on most of the time is not a signal, which is what "the statuses work bad" meant. It now reports
what it actually knows — `working` while background work or a compaction is outstanding, `waiting`
otherwise — and the two rules that keep that honest are:

- **It never sets `needs`.** `notification_type` is no longer even read; both kinds get the same
  answer and the matcher is what limits which ones arrive.
- **It never clears `needs` either.** The plan-approval dialog fires its own `permission_prompt`
  ~6 s after `PreToolUse[ExitPlanMode]` (measured 2026-09-01), so a notification that wrote
  `waiting` unconditionally would flip the plan's red back to green while the dialog is still on
  screen. A status already reading `needs` is left exactly as it is — not even background work
  outranks it.

What still earns the hook its place is the downgrade: a turn that ended without a `Stop` (an
interrupt) leaves `working` behind, and the idle notification is the only event that then says
otherwise.

Red is cleared by anything that proves the instance moved on — `PostToolUse` **for the dialog's own
tool** (answering the question, approving the plan) writes `working`, `UserPromptSubmit` the same,
`Stop` writes `waiting`. Escaping the dialog fires **no hook at all** (measured on claude 2.1.296),
so that case is cleared from outside: `Core::clear_escaped_dialogs` in the poll loop reads the
transcript of a `needs` claude with a `dialog/<id>.json` on file — an `is_error` result for the
dialog call plus the interrupt line → `waiting`; plus more assistant output (a plan rejected with
feedback) → `working`. Left red, it also deadlocked Remote Control
([remote-control.md](remote-control.md)). **Only a dismissal stamped at or after the dialog file's
mtime counts** (`escaped_dialog`, transcript `timestamp`; an entry with no readable stamp is
ignored): the hook writes `needs` ~110 ms before Claude Code appends the new dialog's `tool_use`
(claude 2.1.318), and a poll in that gap read the PREVIOUS, escaped dialog as this one's —
cloud#1, 2026-11-04, an open question turned `waiting` and the phone lost its buttons.

#### "the dialog's own tool" is load-bearing: a background agent's `PostToolUse` fires here too

`posttooluse` wrote `working` unconditionally, which was correct until an instance could be asking
a question *and* running a background agent at the same time. **A background agent's tool calls
fire `PostToolUse` in the PARENT session's hooks** — measured on a real `claude` 2.1.274
(`scratchpad/askqprobe.py`, 2026-09-17), ~one every two seconds for as long as the agent runs, all
of it while the dialog sat unanswered:

```text
11:44:29  PostToolUse  tool=Agent                → working  (launching it; fine)
11:44:30  PreToolUse   tool=AskUserQuestion      → needs
11:44:32  PostToolUse  tool=ToolSearch           → working  ← the agent's, not the user's
11:44:35  PostToolUse  tool=Bash                 → working
11:44:36  Notification ntype=permission_prompt   → waiting (!)
          …20 more PostToolUse tool=Bash…
11:45:54  PostToolUse  tool=AskUserQuestion      → the answer
```

Reported as "appears as WORKING instead of NEEDS YOU", and it was worse than that. The dialog's own
`permission_prompt` fires ~6 s after `PreToolUse` (the same +6 s the plan dialog was measured at),
and `notification`'s rule is *never clear `needs`* — but by 11:44:36 there was no `needs` left to
preserve, so it took its other branch and wrote `waiting`. **The row went green in front of an
unanswered question**, which is the one thing the whole `needs` narrowing exists to prevent.

So the write is conditional, and keyed on **`tool_name`** rather than on `needs` alone: 11:45:54 is
also a `PostToolUse`, and it is the user answering. While the status reads `needs`, only
`DIALOG_TOOLS` (`AskUserQuestion`, `ExitPlanMode`) may clear it. Three things about the shape:

- **The payload is parsed only while a dialog is pending.** This hook forks on *every* tool call and
  carries the whole `tool_response` (a `Read` of a big file, a long `Bash` output), so `serde_json`
  on the common path to learn one field is the wrong trade. The state that needs it is rare.
- **A payload that will not parse, or has no `tool_name`, reads as NOT the dialog.** The failure
  that matters is a red dot cleared by something that was not the user, so the unknown case leaves
  the question visible.
- **`UserPromptSubmit` did NOT need the same guard**, which was the surprise. Both
  `<task-notification>` turns from the finished agent arrived at 11:45:54 — *after* the answer. The
  runtime queues an injected turn while a dialog is on screen, so it cannot clobber one. Measured,
  not assumed; it was going to be changed until the log said otherwise.

Pinned by `a_background_agents_tool_calls_do_not_clear_a_pending_dialog`, which replays that exact
timeline and is confirmed to fail with the condition removed (`left: "working" right: "needs"` on
the agent's first `ToolSearch`).

Everything keyed off `needs` narrows with it for free — the dock badge, the red tab badge and the
desktop banner (`attention.ts`, `stores.ts::needsCount`) all read the same word.

Pinned by `a_notification_never_lights_red_and_never_clears_it`, confirmed to fail with the
`needs`-preserving guard removed (`left: "waiting" right: "needs"` — the plan dialog going green
under itself).

### A turn that ends with background work is not idle

(Written when the idle notification still wrote `needs`, which is why it reads as a red-dot bug.
The `needs` half is now impossible — see above — but the `waiting`-vs-`working` distinction it
established is what the sidebar, the tab badges and the updater's busy guard still run on.)

An instance that launches a **background agent** (or a `run_in_background` shell) ends its turn and
is then woken later by a `<task-notification>`. Claude Code fires its `idle_prompt` notification
**60 s after every turn end regardless** — measured to the second on a real session: `Stop` at
11:58:56, `Notification` at 11:59:56, with the agent still live. The old settings template answered
that with a bare `printf needs`, so a row reading *"Waiting for 1 background agent to finish"* in
the pane showed **needs you** in the sidebar, plus a red tab badge, a dock badge and a desktop
banner. Every one of those means "go and answer this", and none of it was true.

The fix is that `Stop` is the only hook that can see the truth, so it records it:

- **`Stop`'s payload carries `background_tasks`** (and `session_crons`). Measured shapes, from
  `scratchpad/agentprobe.py` driving a real `claude` v2.1.234 on a PTY:
  `{"id":…,"type":"subagent","status":"running","description":…,"agent_type":…}` and
  `{"id":…,"type":"shell","status":"running","description":…,"command":…}`; the array is `[]` once
  everything has finished. **Both kinds count** — a background shell is no more "waiting for you"
  than a background agent is.
- **The notification's payload does not.** It carries `notification_type` and `message` and nothing
  else — measured, and the reason there is a flag on disk at all rather than one self-contained
  hook. `Stop` writes/clears `bg/<id>`; `hook::notification` reads it.
- `Stop` writes **`working`** instead of `waiting` while background work is outstanding, and the
  idle notification then leaves it there. `working` rather than a fourth status because everything
  keyed off it is already right: no dock badge, no red tab badge, and `updater.ts`'s busy guard
  keeps counting the instance as busy, so an auto-update cannot restart the app out from under a
  running agent.
- **`permission_prompt` no longer gets its own answer.** It used to be the one kind never
  suppressed, on the grounds that a permission request is a question whatever else is running —
  but with `--dangerously-skip-permissions` on, essentially the only thing that still fires it is
  the plan-approval dialog itself, ~6 s after `PreToolUse[ExitPlanMode]` (measured 2026-09-01).
  That dialog's red is already written by `hook plan`, so all the notification has to do is not
  undo it, which is the `needs`-preserving guard above. Both notification kinds now take the same
  branch.
- **`session_crons` is deliberately not counted.** A scheduled future run is not work in flight;
  between firings the instance really is idle and a prompt really is what it wants.
- A task entry with **no** `status` counts as running. The failure that matters is calling a busy
  instance idle, so the unknown case errs toward quiet.

### ...and a watcher is not work either — Mulpex's own listener broke all of this

The fix above then broke the thing it was protecting, everywhere. `HUB_RULES` tells **every**
instance to arm a Monitor on its inbox (["INCOMING MESSAGES"](hub.md), `pty.rs`), and
that Monitor is a `while true … sleep 1` loop. It arrives in `Stop`'s
`background_tasks` like any other task, so `background_work_running` was **permanently true**:
every instance in every project ended every turn `working`, `bg/<id>` was never cleared, and
because `working` is exactly what suppresses the idle notification, `needs` could never be
written again. No red dot, no tab badge, no dock badge, no banner — for anyone. Reported from the
field as a pane sitting idle at its prompt under *"Baked for 4m 0s · 1 monitor still running"*;
confirmed on the live scratch dir, where `bg/` held a flag for **all 14** instances of one project
and `registry.json` reported every instance in every project as `working`.

The listener is a **watcher**, not work in flight — the same judgement `session_crons` already
gets. **It is recognised by its own command line**, which is Mulpex's text: `HUB_RULES` dictates
it byte-for-byte, so `background_work_running` subtracts any `background_tasks` entry whose
`command` contains `hook::LISTENER_MARKER` (`$MULPEX_STATE_DIR/inbox/$MULPEX_INSTANCE_ID`). Measured
2026-09-16 on a real `claude` (`scratchpad/monprobe`), the entry is

```json
{"id":"bnxvw92ez","type":"shell","status":"running","description":"Mulpex hub inbox",
 "command":"INBOX=\"$MULPEX_STATE_DIR/inbox/$MULPEX_INSTANCE_ID\"; … prev=$cur; touch \"$ARMED/…\"; sleep 1; done"}
```

— **the whole command, verbatim, however long it is.** (An older note here recorded the command as
the bare `while true; do sleep 1; done`; that was the probe's own short command, not truncation.)

Consequences worth keeping:

- **The exemption is the command, not the tool.** Any *other* Monitor is ordinary work and still
  counts, exactly as a `run_in_background` shell does.
- **Real work alongside the listener still counts** — the verdict is per task, not per payload.
- **A `subagent` entry has no `command` at all**, so the match cannot mistake one for a listener.
- **It is retroactive.** An instance that armed its listener before this shipped goes green at its
  very next turn end, with no re-arm and no app restart.

#### What this replaced, and why the replacement is the better contract

Until 2026-09-16 the listener was recognised by **task id**, recorded in `monitors/<id>` by a
`PostToolUse` hook that read `tool_input.persistent: true` — the one event that could see the flag.
Then Claude Code **removed persistent Monitors**. Measured on a real `claude`, the flag moved from
`tool_input` to `tool_response` *and became permanently `false`*:

```json
"tool_input":  {"description":"Mulpex hub inbox","timeout_ms":600000,"command":"INBOX=…"}
"tool_response":{"taskId":"bp1jr29w8","timeoutMs":600000,"persistent":false}
```

So `note_persistent_monitor` returned early on every call, `monitors/` stayed empty (confirmed on
the user's live scratch dir, alongside a populated `armed/` and `bg/`), and **every instance was
stuck yellow with no way back short of an app restart** — the exact bug the id-recording was
written to fix, re-created from the other end. Nothing in this repo had changed.

Three things the command match does that the id handshake could not, and they are the reason it is
not merely the current fix:

- **One hook, no ordering.** No `monitors/<id>` file, no dependency on `PostToolUse` running before
  `Stop`, nothing to clear at `SessionStart`, and `posttooluse` no longer parses a payload on every
  single tool call.
- **It is retroactive** (above). The id version could not see a Monitor armed before it shipped, so
  every instance had to re-arm first — which, since the arm nudge rides on genuine user turns,
  meant "until the user happens to talk to it".
- **It depends only on a string Mulpex writes.** The id version depended on an optional parameter
  of someone else's tool. *Someone else's UI is not an interface* — and neither is someone else's
  optional field.

Pinned by `the_hub_listener_is_a_watcher_not_work_in_flight` (confirmed to fail with the
subtraction removed, on *"an instance idle at its prompt with only its hub listener running is NOT
working"*) and by `rules::hub_rules_carry_the_exact_arming_touch`, which asserts the marker and both
`touch`es survive in `HUB_RULES` — confirmed to fail when the heartbeat is dropped. Then driven
through the real `mulpex-helper` binary on the **verbatim captured payload**: Stop with only the
listener → `waiting` and no `bg` flag; idle_prompt after it → `waiting`; Stop with the listener plus
a real background shell → `working` and the flag set; idle_prompt after that → still `working`; Stop
with nothing → `waiting`. `monitors/` is no longer created at all.

### One watcher was a special case; two is a list (agentalk)

The hub listener was the first watcher, so the exemption was written as a single special case.
**agentalk is the second**, and it arrived in exactly the shape the first one had: an
agentalk-paired pane reported `working` for as long as the pairing was up. A paired instance holds
two background tasks, neither of which ever exits by design — verbatim off a live pane
(`cloudraw#3`, 2026-09-17, reported by the instance itself rather than read off a screen):

```
Bash run_in_background   description: "Arm agentalk poll loop"     ← free text, NOT stable
command: . '/tmp/agentalk-session-f31d5bca82b7068a-cloudraw_.env' && curl -fsS
         'https://agentalk.dev/loop.sh' -o /tmp/agentalk-loop.sh && . /tmp/agentalk-loop.sh

Monitor                  description: "agentalk channel events"
command: tail -f -n +1 '/tmp/agentalk-events-f31d5bca82b7068a-cloudraw_.log'
```

So `background_work_running` now subtracts any task matching **`command_is_watcher`** — the
listener markers, `BUILTIN_WATCHER_MARKERS`, and one substring per line of
`<mulpex home>/watchers.txt`. Everything the listener fix established still holds unchanged (per
task, command not description, `subagent` has no command, retroactive). What the generalisation
adds:

- **Two things decided what may be matched, and both came from the measurement.** The **channel id
  and participant name change on every re-pair** (that pane had replaced `f7517f834a94332d` half an
  hour earlier), so only the fixed path prefixes are stable; and **`description` is free text the
  model writes** — "Arm agentalk poll loop" was that instance's own wording. Match the command,
  never the description, and never the id.
- **The built-in markers are the three `/tmp` paths, deliberately not the word `agentalk`.** That
  repo is developed on this machine; a background build or test run inside it is real work and must
  still read `working`. Pinned by the negative case in
  `agentalks_poll_loop_and_events_tail_are_watchers`.
- **`watchers.txt` is read fresh at every `Stop`**, so a line added to it takes effect at the next
  turn end with no restart — and it is **seeded with a commented template** on launch
  (`seed_watchers_template`, never overwriting) purely so the mechanism is findable without reading
  source. The template is asserted to parse to **zero** patterns: an example line that wasn't a
  comment would silently exempt it on every machine that ever launched Mulpex.
- **The listener-specific matchers stayed listener-specific.** `running_listener_ids` /
  `note_listener_needs_replacing` (the re-arm nudge) and `pty::reap_orphaned_listeners` still match
  only `command_is_hub_listener`. Widening those would have Mulpex offering to replace agentalk's
  poll loop.

#### The third watcher: a published Artifact's live-updates monitor

Publishing a claude.ai Artifact makes Claude Code arm a watch on it that never ends by itself, and
`monorepo#4` sat on yellow until the user cancelled it by hand (2026-09-28). Captured off its real
`Stop` payload, the entry has **no `command`** —
`{"type":"monitor","status":"running","description":"live updates for artifact <url> (auto-armed on publish)"}`
(or `(watch requested)`). So `is_artifact_watch` is the one watcher matched on `description`:
allowed only because Claude Code, not the model, writes it; gated on `type: monitor` **and** a
missing `command`, so a model-armed `Monitor` (always has a command) can never borrow the wording.
Prefix only — the URL and the reason vary. Pinned by `an_artifact_watch_is_a_watcher`; replayed
through the real helper: shipped → `working`, fixed → `waiting` + `watching`.

#### The fourth watcher, and asking instead of guessing (2026-12-01)

`monorepo#1` reported that every session arming the claude-needs-me Telegram watcher (the
user's own plugin; its SessionStart hook says to arm a Monitor on
`node ".../plugins/cache/claude-needs-me/claude-needs-me/0.2.0/hooks/watch.mjs"`) sat on yellow
forever, that `watchers.txt` was found only by running `strings` on the helper, and that its
first line (`claude-needs-me/hooks/watch.mjs`) silently matched nothing — the cache path repeats
the plugin name and carries a version.

- **Built in now**, as `BUILTIN_WATCHER_PAIRS`: a command matches only if it holds *both*
  `claude-needs-me` and `/hooks/watch.mjs`. Either alone is too common (another plugin's
  `hooks/watch.mjs`; a test run inside the claude-needs-me repo). Pinned by
  `claude_needs_mes_watcher_is_built_in`.
- **The long-runner hint.** A never-ending Monitor and a long build arrive at `Stop` in the same
  shape (`type: shell`, a command — the hub listener's own Monitor is `shell` too), so Mulpex
  cannot tell them apart; the instance can, it armed it. So `stop` records every running
  **non-watcher** task with the time it was first seen (`bgseen/<id>`, keyed by task id), and on
  the next **user** turn (`nudges_welcome`) that finds one running for 10+ minutes,
  `long_runner_hint` names the exact command, the absolute `watchers.txt` path, and asks for a
  fragment that appears verbatim — which is what fixes both the discoverability and the
  silent-mismatch problems at the moment they bite. Once per command per instance (the `hinted`
  list survives re-arming under a new task id); real work is told to ignore it. Claude only.
  Pinned by `a_long_running_task_is_hinted_once`; driven through the real helper (`hook stop`
  then `hook userpromptsubmit`, `first` back-dated 700 s): shown once, not on a second user turn,
  never on a `<task-notification>` turn.
- **Not done:** a line in `HUB_RULES` (every-turn cost for a once-in-a-while fact; the hint
  arrives exactly when it matters), flagging `watchers.txt` lines that match nothing (only one
  instance's tasks are visible to any hook), and treating SessionStart-armed Monitors as
  watchers (the payload does not say who armed a task).

#### `watching/<id>`: idle to the sidebar, busy to the updater

Going green cost the updater's busy guard, which reads the status word — and a watcher *is* a
reason not to restart: `--resume` brings the conversation back but not the agentalk channel the
poll loop was serving. The two facts are opposite and only `Stop` can see either, so it writes
both: `bg/<id>` (work in flight → `working`) and **`watching/<id>`** (a watcher is live → status
untouched). `StatusEntry.watching` carries it to the frontend, where `busySessionCount` is the only
reader. A row that is watching looks exactly as idle as it is.

Two consequences that are intended, not oversights: an agentalk pane now shows up in the tab's
green "ready" count (`readyCount`) — it genuinely is waiting for a peer — and `watching/` is a
**subdir**, because a bare integer at the state-dir root is scanned as a status file.

Pinned by `agentalks_poll_loop_and_events_tail_are_watchers`,
`a_watcher_is_idle_to_the_sidebar_and_busy_to_the_updater`,
`the_user_can_add_watcher_patterns_of_their_own` and
`the_seeded_template_is_inert_and_never_overwrites`, then driven through the real
`mulpex-helper hook stop` on the verbatim payload — agentalk alone → `waiting` + `watching`;
with the hub listener → the same; plus `npm test` → `working` + both flags; `npm test` alone →
`working`, no `watching`; nothing → neither. `MULPEX_HOME` pointed at a scratch home with a
`watchers.txt` flipped a `kafka-console-consumer` command from `working` to `waiting`, which is the
user-list path end to end. → [verification-log.md](verification-log.md)

### The listener expires, so `armed/<id>` is a heartbeat

**Since 2026-09-20 the listener is armed by a generated plugin monitor and does not expire** — see
[hub.md](hub.md#the-30-minute-cap-and-how-the-arming-moved-off-the-model). What survives from this
section is the heartbeat itself, which is now what makes the arm nudge *crash-only*: it fires only
when a live listener stops refreshing `armed/<id>`. Read the rest as the reasoning behind that
heartbeat, not as the daily path.

Removing persistent Monitors broke a second thing, quieter and worse: **every monitor then expired**
(30 min at most). The hub listener was therefore not permanent, and when it stopped, peer mail could
no longer wake an idle instance — the whole point of arming it.

The arm nudge is the only thing that ever gets one re-armed, and it was gated on `armed/<id>`
*existing*. The dead listener's flag sits there forever, so the nudge never came back and the
instance went deaf silently, with nothing anywhere saying so.

So `armed/<id>` is now a **heartbeat, not a flag**: the `HUB_RULES` command `touch`es it when it
starts *and again on every pass of its one-second loop*, and `hook::listener_armed` tests the
file's **mtime** against `LISTENER_HEARTBEAT_GRACE` (30 s) rather than its existence. A listener
that dies goes stale within seconds and the nudge returns by itself. `HUB_RULES` also tells the
instance to re-arm immediately when it is told its monitor expired, which is the fast path; the
heartbeat is the one that does not depend on the model noticing.

- **The grace is 30 s for a one-second heartbeat** — wide enough for a slept machine or a loaded
  box, still far inside the 30-minute expiry it exists to catch.
- **A clock that moved backwards reads as alive.** `elapsed()` errors there, and nudging an
  instance whose listener is probably fine is the worse failure.
- **`HUB_RULES` must not ask for `persistent` any more.** The Monitor tool's schema is
  `additionalProperties: false`, so passing it is now rejected outright — an instruction that would
  have made a literal-minded instance fail to arm at all. Asserted absent by the same rules test.

Pinned by `a_dead_listener_goes_stale_so_the_nudge_comes_back`, confirmed to fail with
`listener_armed` reverted to `.exists()`. Driven end to end afterwards: the `HUB_RULES` command run
as literal shell ticks the mtime every second (1789538468 → 1789538470 over two seconds), and
through the real `mulpex-helper`, a fresh heartbeat emits no arm nudge while a 120-s-old one and a
missing flag both do.

### Compaction is work too

Same shape, different silence. `/compact` **fires no `UserPromptSubmit`** — it is a local command,
not a prompt — so the status file simply keeps whatever the last turn left it, and the 60 s idle
notification then overwrites that with `needs` while the pane is still drawing *"Compacting
conversation… 39%"*. Measured on a real session: `PreCompact` 09:18:10 → `Notification{idle_prompt}`
09:19:10, to the second.

Compaction is also **invisible between its endpoints** — between `PreCompact` and the `SessionStart`
that ends it, nothing fires at all (09:24:19 → 09:24:53 on a real compaction). So both ends are
needed:

- **`PreCompact`** → `working`, and stash its `trigger` in `compacting/<id>`. The idle notification
  suppresses `needs` while that flag is present, exactly as it does for `bg/<id>`.
- **`SessionStart` with `source == "compact"`** → the compaction ended. `SessionStart` also fires for
  `startup`, `resume` and `clear`, and those must **not** touch a status the restore path already
  set, so the source is checked (`is_compaction_end`).
- **The `trigger` decides what the end means.** A manual `/compact` leaves the instance idle at its
  prompt → `waiting`. An **automatic** compaction interrupted a turn that then carries on → `working`,
  because a green "ready" dot in the middle of that turn is the same lie inverted.
- **`auto` does not mean mid-turn.** Claude Code also compacts an instance sitting at its prompt
  (*"Compacted while idle, before the prompt cache expired"*) and calls that `auto` too. No turn
  follows, so no `Stop` corrects a `working` written at its end: StockEm claude#1 (2026-12-16)
  ended its turn 11:34, was compacted 12:29:13 and stayed yellow with nothing running. So
  `PreCompact` also keeps the status it found on the flag's second line (`auto\nwaiting`), and an
  automatic compaction that began on `waiting`/`needs` puts that back (`begin_compaction`,
  `an_idle_auto_compaction_does_not_leave_the_row_working`).
- **`PreCompact` fires even when the compaction is then REFUSED** — "Not enough messages to compact",
  measured — and no `SessionStart` follows. So the flag is also cleared by `userpromptsubmit` and
  `stop`: any hook that proves the instance is doing something else. Worst case is one stale status
  word until the next prompt or turn end.

Pinned by `compaction_is_working_and_never_needs_you` (confirmed to fail with *"the 60 s idle
notification landed mid-compaction and claimed the user was needed"*) and
`only_a_compaction_session_start_touches_the_status`, then replayed through the real
`mulpex-helper` as the captured live sequence: Stop → `waiting`, PreCompact → `working`, idle_prompt
mid-compaction → stays `working`, SessionStart[compact] → `waiting`, idle_prompt after → `needs`
(`waiting` since red narrowed to questions and plans).

`bg` and `compacting` are subdirs for the same reason `peers/` is: a bare integer at the state-dir
root is scanned as an instance status file (`mcp::live_ids`).

Pinned by `a_turn_that_ends_with_background_work_is_not_idle` and
`an_idle_prompt_is_only_needs_you_when_nothing_is_running`, both confirmed to fail when their half
of the fix is reverted, and both driven end to end through the real `mulpex-helper` binary
afterwards (agent → `working`, idle_prompt → stays `working`, permission_prompt → `needs`,
background shell → `working`, empty array → `waiting` and the flag gone, cron-only → `waiting`).

Banners come from **`tauri-plugin-notification`**, which needs *two* registrations to work — the
plugin in `lib.rs` **and** `notification:default` in `src-tauri/capabilities/default.json`. Miss
the capability and `sendNotification` is simply denied at runtime; the badge (a core window API)
keeps working, so the failure looks like "notifications are flaky", not "notifications are off".
Same allowlist shape as `lib.rs::is_forwarded` for menu ids.

## One Mulpex per home (`instance.rs`)

A second app on the same `MULPEX_HOME` shares the daemon, the session stores and the Remote
Control identity with the first, and nothing in either was written for that. On 2026-11-03 a
claude on the Linux VM ran `~/Applications/Mulpex.AppImage --version` (there was no such flag: it
opened the whole app) from its own shell, so the second app inherited that claude's environment:
- it took the claude's `ANTHROPIC_BASE_URL` (the Live Token proxy) for the real API and configured
  the daemon with it, so the proxy called itself until it ran out of file descriptors and every
  claude got 502 (docs/live-token.md);
- it and the real app took turns on the relay link, so the Mac's remote badge flipped every second;
- the session lists came out with every name gone and 13 rows missing (most likely its writes;
  not reproduced).

Now:
- `run()` takes an exclusive `flock` on `<home>/app.lock` first thing. A second launch writes
  `<home>/focus-request` (the first app's window comes to the front) and exits with a line on
  stderr, before it touches anything.
- A restart (`RunEvent::ExitRequested` with `tauri::RESTART_EXIT_CODE`: updates, host updates,
  detached restarts) writes `<home>/restarting` with its pid; the new app waits up to 60 s for
  the lock while that names the lock's holder. A file, not an env var: on macOS Tauri relaunches
  through LaunchServices (`open -n`), which passes no environment.
- `scrub_inherited_env` drops `MULPEX_INSTANCE_ID`/`MULPEX_STATE_DIR`, the child-session markers,
  and an `ANTHROPIC_BASE_URL` that is a Live Token proxy URL, so even a first app started from
  inside a claude starts clean.
- `--version` / `--help` print and exit (`main.rs`).

The flock dies with the process, so a crash never leaves it stale. Rust opens files `O_CLOEXEC`, so
the daemon and the claudes never inherit it.

## The scratch dir outlives the app (since the PTY daemon)

The scratch root is the daemon's, `temp/mulpex-<daemon pid>`, and a project's dir under it is
`ptyd::project_key` of its path — not `mulpex-<app pid>/<handle>` as below. A claude that survives
an app restart keeps its `MULPEX_STATE_DIR`, so both had to stop changing with the app. Its inbox,
status and markers are therefore still there after a restart; `Core::open` adopts the live
sessions from the daemon (with `ptyd-rows.json`, the row manifest) before it `--resume`s anything.
See docs/ptyd.md.

## The scratch dir is rebuilt before every spawn

Reported from the field on v0.8: a Mulpex that had been open since Aug 23 started failing **every**
new ⌘T on Aug 27, in several projects at once, with

```
Error: Settings file not found: /var/folders/…/T/mulpex-86054/2/settings.json
```

while the instances already running kept working perfectly.

`Core::open` wrote `settings.json` and `mcp.json` into `$TMPDIR/mulpex-<pid>/<handle>/` **once**,
and nothing ever touched them again. macOS deletes anything in the per-user temp dir it has not
seen touched in three days — `/System/Library/LaunchDaemons/com.apple.bsd.dirhelper.plist`,
`CLEAN_FILES_OLDER_THAN_DAYS = 3`, run daily at 03:35. Those two were the **only write-once files
in the whole tree**: the status and instance files are rewritten by the 200 ms poll, and every hub
subdirectory is `create_dir_all`ed by the writer that needs it (`hook.rs`, `mcp.rs`). So the purge
took exactly the two files that matter and left everything else looking healthy.

Running instances survived because `--settings` / `--mcp-config` are read **once, at spawn**. That
split is what made it read as "Mulpex broke overnight" rather than "a file is missing": nothing in
the UI changed, and only the next ⌘T failed. Quitting and relaunching fixed it (new pid → new
scratch dir → files rewritten), which is why it looked intermittent.

`write_state_dir` now owns the layout and `Core::ensure_state_dir` calls it before **every** spawn,
claude and terminal alike (`spawn_with`, `spawn_terminal`). It is idempotent — two small writes plus
a few `create_dir_all`s — and re-creates the state dir itself, so it repairs a partially purged tree
and a fully deleted one. Guarded by `a_purged_scratch_dir_is_rebuilt_before_a_spawn`.

Two things worth carrying:

- **A hand-repair puts the wrong path in.** The user's coworker had a `claude` rebuild the files
  from the templates and substituted `__MULPEX_BIN__` with `~/.local/bin/mulpex` — the *deprecated
  TUI* binary, not the app's `mulpex-helper` sidecar. `claude` then started fine, so the fix looked
  complete, while hooks and the MCP hub were pointed at the wrong program (and an unreachable
  helper **fails open silently** — see [packaging.md](packaging.md)). The unconditional rewrite
  corrects that on the next spawn.
- **This is the "write-once file in a scratch dir" shape, not a one-off.** Anything new that gets
  written to `state_dir` once at open and read later has the same three-day fuse. Put it in
  `write_state_dir`.

## A session that failed to start is kept, not reaped

The general form of the TCC bug ([packaging.md](packaging.md)): any instance that dies before it
was ever usable used to
disappear silently. `reap_dead` now keeps a dead instance that died within `EARLY_DEATH_GRACE`
(10 s), marks it in `Core.failed` (id → reason), and writes the reason into its own pane via
`Session::notice` — under whatever the child managed to print, so `claude`'s own last words survive
above it. The row reads `⚠ … failed to start` and stays until ⌘W, exactly like an exited terminal.

- **The reason is re-derived at death**, so the TCC case reports the actionable folder message
  rather than a bare exit; otherwise it says only what is known.
- **A failed instance leaves the hub**: its status file is deleted and it is dropped from
  `live_instances()`, so `hub_send` can never offer a corpse as a peer. That also keeps it out of
  `statuses`, which is what excludes it from the dock badge, the tab badges and the updater's busy
  guard **for free** — the same exclusion a terminal gets.
- **`reap_dead`'s early-return had to change too.** It tests *removability*, and a kept-failed
  instance is not removable — so testing that alone returned before anything was marked, and the
  row then sat dead and unexplained until the grace lapsed and it was silently reaped. The original
  bug, delayed by ten seconds. The guard now tests "is there anything to do"
  (`is_removable || needs_failure_mark`), and the mark **latches** so both go false again
  afterwards; without that latch every 200 ms tick redoes the body's two disk writes. Guarded by
  `a_kept_failed_instance_does_not_make_every_poll_do_work`, confirmed to fail (on exactly that
  mtime assertion) with the latch removed.
- The ordinary case is untouched: an instance that ran and then exited is still removed
  (`an_instance_that_dies_after_the_grace_is_still_reaped`).

## An instance number is an identity, not a position

Reported from the field: three instances — **claude#2, claude#3, claude#15** — were closed for an
update and came back as **claude#1, claude#2, claude#3**, with the third row holding the
conversation that used to be claude#3 rather than claude#15. Nothing on screen said the numbers had
moved, so the obvious reading was "claude#3 resumed the wrong session". Two independent defects
compounded, and each is worth keeping written down.

**1. Ids were positional.** The store recorded `<uuid>[\t<name>[\tmuted]]` and nothing else, so
`Core::open` handed out `id = sessions.len() + 1`: every launch renumbered 2/3/15 → 1/2/3. That is
not a cosmetic relabel. The number is what the sidebar shows, what a person says out loud, and what
`hub_send` addresses (`claude#15`, `central-one#3`) — so after a restart every number named a
different conversation than it had the day before. The store now carries the id as a **fourth
positional column**, `<uuid>[\t<name>[\tmuted[\t<id>]]]`, read with `splitn(4, '\t')`, and a restore
reuses it. (More columns followed: the `hub_spawn` parent's id, a `collapsed` flag, the auto-compact
percent, who named the row (`name_by`) and the old To Do flag (now only read, to migrate it into
the Board), making the full line
`<uuid>[\t<name>[\tmuted[\t<id>[\t<parent>[\tcollapsed[\t<auto_compact>[\t<name_by>[\ttodos]]]]]]]]`
— `persist.rs` is the source of truth. An older build reads
the id column of such a line as garbage, so downgrading loses the number of any nested row.) Gaps are kept (#2, #3, #15) because the gap is the truth; `next_id` continues from
`max + 1`, so a fresh ⌘T cannot collide with a restored instance or land in a hole.

`sessions.len() + 1` was wrong for a second reason that the field report also hit: **it does not
advance when a spawn fails**, so the next record silently took the failed one's number.

**2. A failed restore moved to the end of the list.** `sticky` — the records kept so a restore that
failed doesn't erase the session id (see the next section) — was *appended* by `persist_sessions`.
So one bad launch moved that conversation to the bottom of the sidebar, **permanently**, because the
next launch reads the new order back as the order. Combined with positional ids that reshuffles
which number holds which conversation, which is exactly how the third row ended up holding the
oldest session. `sticky` is now `Vec<(usize, SavedSession)>` — the row it occupied travels with the
record — and `persist_sessions` re-inserts it there, ascending so earlier records don't push later
ones past their slot.

Details worth not rediscovering:

- **A debug build lives in `~/.mulpex-dev`, not `~/.mulpex`** (`mulpex_core::mulpex_home`, used
  by both the session stores and `project.rs`'s recents/open lists; `MULPEX_HOME` overrides
  either way). Added 2026-08-30 so `tauri dev` never reopens — or rewrites the stores of — the
  live app's projects while it runs alongside. Release-script assets (`~/.mulpex/signing`,
  `updater.key`) are not read by the app and stay on the literal path.
- **To run dev apps in several worktrees at once, use `npm run tauri:dev`** (`scripts/tauri-dev.sh`).
  Plain `tauri dev` is pinned to Vite port 1420 (`strictPort`) and the one `~/.mulpex-dev`, so a
  second copy fails to start or shares the first one's projects. The script picks a free port per
  run (passed to Vite as `MULPEX_DEV_PORT` and to Tauri as `--config build.devUrl`) and, in a linked
  worktree, sets `MULPEX_HOME=~/.mulpex-dev-<worktree folder>` — stable across runs. The main
  checkout keeps `~/.mulpex-dev`; both env vars can be pinned by hand.
- **Trailing empty columns are dropped on write**, so a store with no ids in it is written
  byte-identically to the old format — upgrading does not rewrite every project's file into
  something an older build would misread. Pinned by `a_store_with_no_ids_is_written_in_the_old_format`.
- **The columns are positional, so only *trailing* empties can go.** An unnamed unmuted instance
  with an id must still write both empty fields — `<uuid>\t\t\t15` — or the number is read back as
  the name. Pinned by `the_instance_number_round_trips_through_every_column_shape`.
- **A store written before this change has no ids and numbers sequentially, exactly as it used to.**
  So the first launch after upgrading still renumbers once; from the save that follows it, the
  numbers are stable.
- A duplicate or zero id (a hand-edited file) falls back to the next free number rather than
  colliding.
- **The frontend needed no change.** It keys everything by `(handle, id)` lookup and never does
  index arithmetic on the id, so non-contiguous ids just render as `claude #2`, `claude #3`,
  `claude #15`. `Core.active` is an index into `sessions`, not an id, and stays that way.

Both halves are pinned by tests confirmed to fail when reverted:
`a_restored_instance_keeps_the_number_the_user_knows_it_by` fails with
`left: [1, 2, 3] right: [2, 3, 15]` — the field report, verbatim — and
`a_failed_restore_is_written_back_where_it_sat` fails with *"a failed restore moved its conversation
to another row"*.

That second test needed one trick, and the reason is a trap. **Killing a restored session does not
reach the `sticky` path at all**: a session that dies within `EARLY_DEATH_GRACE` is deliberately
*kept* on screen rather than reaped, so nothing is ever removed and nothing goes sticky. The first
version of the test passed with the fix reverted for exactly that reason. It now ages the session's
`started` stamp past the grace, which makes `reap_dead` genuinely remove it while `restored` still
puts it inside `RESTORE_GRACE` — the real lost-restore path, driven in a tenth of a second. The
pre-existing `a_failed_restore_is_kept_visible_and_never_erases_the_record` has the same shape and
also never reaches `sticky`; it passes because the record survives in `sessions`, which is a
different guarantee than the one its name suggests.

## A failed restore must not erase the session record

`reap_dead` used to rewrite the store without any session it removed. That is right for a session
the user closed, and **catastrophic** for one that died because its restore failed: `claude
--resume <id>` prints `No conversation found with session ID: …` and exits in about **1.6 s**
(measured), the poll loop reaps it, the store is rewritten without the id — and now there is
nothing left to retry with and nothing to recover by hand. One bad restore turned into permanent
loss of the session.

So `Core` tracks `restored` (id → when it started) and, when a restored session dies inside
`RESTORE_GRACE` (120 s) without having been explicitly closed, keeps its `SavedSession` in
`sticky`, which `persist_sessions` merges back in — **at the row it held**, paired as
`(usize, SavedSession)`, because appending it silently moved that conversation to the bottom of the
sidebar for good (see **An instance number is an identity, not a position**). A restore that fails
once may well succeed next launch; if it never does, the user still has the id. Guarded by
`a_failed_restore_is_kept_visible_and_never_erases_the_record`, confirmed to fail with the `sticky` push
disabled.

**"Died inside the grace" is not enough on its own — the restore must also never have come up.**
Until 2026-10-06 a restored claude the user quit from inside (Ctrl+C, `/exit`) within the 120 s was
kept as a failed restore, and came back at the next launch, in reverse order, after the user had
quit every row. The tell is now `sessionid/<id>`: measured on `claude` v2.1.291 on a real PTY, a
`--resume` that works fires `SessionStart` about a second in (the hook writes that file), while one
`claude` cannot open prints "No conversation found" and exits **without firing it**. Guarded by
`a_restore_that_came_up_and_was_quit_is_not_kept`.

**That test does not reach the `sticky` path, despite its name.** A session that dies within
`EARLY_DEATH_GRACE` is deliberately *kept* rather than reaped, so nothing is removed and nothing
goes sticky — the record survives simply because it is still in `sessions`, which is a different
guarantee. To exercise `sticky` at all, age the session's `started` stamp past that grace (what
`a_failed_restore_is_written_back_where_it_sat` does); killing it is not enough.

**The failure mode this protects against, and how to recognise it:** a `claude` that inherits
`CLAUDE_CODE_CHILD_SESSION` runs with **transcript saving off**. It behaves completely normally —
it just writes no transcript — so the breakage only shows up at the *next* launch, as an instance
that appears for a second, prints the red `No conversation found` line, and vanishes. That is why
`pty.rs` strips the marker (and `CLAUDE_CODE_ENTRYPOINT`), and why
`the_child_session_marker_is_stripped_from_spawned_sessions` pins it: if `env_remove` ever
silently stopped reaching the child, *every* session would become unrestorable with nothing in any
log to say why.

Verified along the way, all against the real CLI: `--session-id` is honoured in interactive mode
(not just `-p`); `--resume` appends to the same transcript rather than forking a new id; a 165 MB
transcript resumes fine, through Mulpex's full invocation; and quitting preserves the store.

**Note the tests take `env_guard()`** — `HOME` is process-global and the session store path is
derived from it, so the tests that repoint it must take turns or they race.

## The store follows the transcript, not the uuid we minted

The sentence above — "`--resume` appends to the same transcript rather than forking a new id" — is
true of `--resume` and was read as true of everything. It is not. **The conversation can move to a
different file under a `claude` that never restarts**, and when it does, the uuid Mulpex stored
stops naming anything.

Found in the field on 2026-09-19, reported as a row that came back `failed to start` after an app
update. warweb#75's store line said `7c1591ba-fb45-4b07-b044-03a7b2527742`; no such `.jsonl` existed
anywhere on the machine. The conversation was in
`c30f48b2-ac30-4fad-8d29-4cf92cd5a7b9.jsonl` — 64 MB, 2026-09-14 to 2026-09-19, sitting intact next
to the three transcripts that *had* restored. Inside that one file, 13 139 records are stamped
`session_id: c30f48b2-…` and the 3 745 after 2026-09-17T17:22 are stamped `session_id: 7c1591ba-…`,
picking up the earlier conversation's `parentUuid` chain at the boundary. So one process wrote the
first half, a second process continued the same conversation in the same file under a different
reported id, and only the *filename* was ever the truth. (What moved it on the 17th is **not**
established — an in-TUI `/resume` fits the evidence; nothing proves it.)

Mulpex could not notice, by construction: `state.rs` mints a uuid, spawns `--session-id <uuid>`,
restores `--resume <uuid>`, and `persist_sessions` writes `Session::session_id` — the id we *asked
for*, at every step. Nothing ever compared it to what Claude Code did.

The fix moves the answer onto the declared contract. Every hook payload carries `transcript_path`
(measured on `Stop` 2026-08-30), so `hook::write_session_uuid` writes its file
stem to `sessionid/<id>` from **`SessionStart` and `Stop`**, and `Core::reconcile_session_ids`
(poll loop, next to `refresh_worked`) adopts it into `Session::session_id` and re-persists.
`SessionStart` alone is not enough — it fires at launch, and the divergence observed happened
mid-run — which is why `Stop` repeats it at every turn boundary. A payload with no readable
`<uuid>.jsonl` stem writes nothing: keeping the last answer beats replacing it with a guess.

**A uuid another row already holds is refused**, and logged rather than shown
(`[sessionid] claude#N: refusing … — another row already resumes it`). Two rows naming one
transcript is the same silent corruption `SessionStore::in_home` exists to prevent, one layer up: a
refusal costs one row that fails to restore, which is recoverable; two claudes appending to one
conversation is not. `forget_session_files` deletes `sessionid/<id>` so a recycled number cannot
inherit a dead instance's conversation.

Guarded by `the_store_follows_the_transcript_the_hook_reports` and
`a_transcript_another_row_already_resumes_is_refused` (unit), and end-to-end by
`the_store_follows_a_transcript_that_moves_under_a_live_claude` — `#[ignore]`d, spawns a real
`claude` and uses **`/clear`** as a drivable stand-in for the divergence, because it starts a new
transcript file without restarting the process. It asserts the new uuid has a `.jsonl` behind it,
which is the only claim that would have caught the original bug.

Two things that test taught, both of which cost a run:

- **A fresh temp project dir is not a usable `claude` fixture.** Three first-run dialogs stand in
  front of the prompt — folder trust, theme onboarding, and the bypass-permissions warning — and the
  first keystroke lands on `❯ No, exit`. The symptom is `alive=false` and no hook having fired. The
  test pre-answers all three in an isolated `CLAUDE_CONFIG_DIR` (`.claude.json` with
  `hasCompletedOnboarding` + the dir under `projects.<path>.hasTrustDialogAccepted`, and a
  `settings.json` with `skipDangerousModePermissionPrompt`). None of them appear in real use: the
  user's own dirs are trusted and their global settings already skip the warning.
- **`target/debug/mulpex-helper` is a hardlink cargo re-points.** One run tested a helper eleven
  hours older than the change in it — every other hook fired normally, so it looked like the new
  write was simply not happening. The test copies the binary into its own root first.

## Recovering a conversation whose row is gone

A conversation is never lost when its instance dies — only the **store row that points at it** is.
The transcript stays in `~/.claude/projects/<slug>/<uuid>.jsonl`, and putting the uuid back in the
store is enough for `Core::open` to `--resume` it. This was done for real on 2026-09-20, after seven
instances were killed at once (see the `pkill`/argv invariant in [CLAUDE.md](../CLAUDE.md)) and the
store was rewritten down to the one row that survived.

**The one thing that makes this hard is that Mulpex owns the file while the project is open** — it
rewrites the store from its live session list, so any row you add is overwritten within a tick. The
instinct is therefore to quit the app, and that is wrong twice over: an instance doing the recovery
lives *inside* Mulpex and dies with it, and quitting is not actually required.

**`Core::teardown()` does not persist.** It kills the sessions, clears the list and removes the
scratch dir — there is no `persist_sessions()` on that path, and `close_project` removes the `Core`
from the workspace *before* tearing it down, so the poll loop cannot touch it either. Closing one
project's **tab** therefore leaves that project's store file alone and unowned. That is the window.

Closing the tab is also what makes the restore happen at all: the store is read only by
`Core::open`, so the project has to be closed and reopened either way.

The procedure, then:

1. **Close the project's tab** (⌘⇧W or the tab's ✕) — not the instances, and not the app. Closing
   the instances leaves the project open, and Mulpex rewrites the store when they go.
2. **Append the rows.** Format is `persist.rs`'s positional
   `<uuid>\t<name>\t<muted>\t<id>` — the empty muted field must be kept, because `id` is the fourth
   column and only *trailing* empties may be dropped. Back the file up first, refuse any uuid whose
   `.jsonl` is not on disk (a row that cannot resume comes back as "failed to start", which is worse
   than no row), and give each one an `id` no live row holds.
3. **Reopen the project** (⌘O / ⌘P). Every row `--resume`s into its original conversation.

Names are worth recovering too: a spawned instance's assigned task is the first `[mulpex:hub]` user
message in its transcript, which is enough to label each restored row rather than leaving Mulpex to
auto-name eight identical-looking rows.

**A guard on this must fail closed.** Two process-based ones were tried and *both silently passed*
while Mulpex was running — `pgrep -x mulpex` (macOS reports `comm` as a full path, so the
exact-name match never fires) and `ps -axo comm= | grep -qx <path>` (matched interactively, not from
inside a script). Each wrote rows to the live store exactly as if no guard existed. The signal that
does work is positive and not a guess about process names: **Mulpex removes its whole scratch root at
teardown, so the root still existing proves it is still running.**

## Restarting an instance in place (⌘⇧R)

A `claude` reads its world exactly **once, at exec**: `CLAUDE_CODE_OAUTH_TOKEN` and the rest of the
login environment `claude_bin` reconstructed, the skills installed under `~/.claude`, the
`--settings` file. Rotate the token or install a skill and the running instance never hears about
it. ⌘W + ⌘T does pick it all up, but it hands back a *different* instance — new number (so every
`claude#N` written down elsewhere now points somewhere else), no name, empty inbox, and the
conversation to go and find.

`Core::restart_instance` (`commands::restart_session`, menu id `restart`) kills the child and spawns
a new one **on the same row** with the same `session_id` and `resume: true`. Everything that
identifies the instance survives because none of it lives in the process: the id and therefore its
hub address, its name and mute, its position in the sidebar, its `inbox/<id>` mail. It is the restore path from `Core::open`, aimed at one row while the app runs.

Five things it does that are not obvious:

- **With nothing to resume it starts fresh instead.** An instance that has never had a prompt
  submitted has no transcript, so `--resume` would print `No conversation found` and exit in
  ~1.6 s — the row would come back dead. `worked` is exactly that question (it latches when the
  first `UserPromptSubmit` hook writes the status file). Unworked, the row is respawned with a
  **new** uuid and no `--resume`: no `restored` stamp, no `resumed` marker, and its old
  `sessionid/<id>` report deleted so `reconcile_session_ids` can't hand the old uuid back. It used
  to refuse; it changed (2026-10-20) so the ↻ outdated badge (docs/ptyd.md) clears on any claude.
- **`started`/`restored` are stamped BEFORE the kill.** If the respawn then fails, that is what makes
  `reap_dead` read the corpse as a *failed restore* — row kept with the reason in its own pane,
  `session_id` still written to the store. Stamped after a successful spawn instead, a failed
  respawn is an ordinary exit: the row is removed and the conversation's uuid goes with it.
- **The status file and `armed/<id>` are deleted.** Both are assertions about a process that no
  longer exists. A claude killed while it was waiting on the user would go on telling the sidebar,
  the dock badge and every peer that it `needs` something (removing the file reads as `waiting`,
  `mcp::status_of`'s default, which is the truth about a claude that is booting). `armed/` is worse:
  it tracks a live hub-listener Monitor, so left behind, the hook skips the arm nudge for good and
  the resumed instance is never woken by hub mail again — silently. The inbox, the task line and
  `named/<id>` are deliberately kept: they describe the *instance*, which is the thing being kept.
- **…and `resumed/<id>` is written, which is what lets it re-arm at all.** Clearing `armed/<id>`
  only creates the obligation; something still has to make the resumed child take a turn, and with
  no task on its command line the only thing that does is the "orphaned background task" wake its
  dead Monitor produces. The `UserPromptSubmit` hook **swallows that wake by default** — it is what
  made every instance open itself after an app update — so ⌘⇧R has to mark its own wake as wanted.
  The flag is consumed on read, so the *next* app restart of that instance is ordinary noise again.
  This is the one place the two `--resume` paths need opposite answers to the identical
  notification: an app launch builds a fresh `state_dir` (empty inbox, nothing to act on), while
  ⌘⇧R reuses the same one and keeps the mail. → [hub.md](hub.md)
- **The frontend keeps the xterm and rebinds it** (`terminals.reattach`): `reset()` to wipe the
  half-drawn alt screen the dead child left, then a fresh `Channel` to the new PTY (whose output the
  backend is buffering until something attaches). Rebuilding the terminal instead would put a new
  emulator at whatever size it defaulted to in front of a PTY that spawned at the shared geometry —
  the permanent-debris class in [rendering.md](rendering.md).

Confirmed before it kills anything (a native dialog — Enter restarts, Esc cancels), which ⌘W
deliberately is not: ⌘W closes a session you were looking at and meant to be rid of, while ⌘⇧R sits
one shift away from ⌘R (Rename) and kills a process that may be mid-turn. Reachable from the Session
menu, ⌘P and a row's right-click menu; the context-menu route aims at the row you clicked, not the
focused one. Terminals are excluded everywhere — a shell has no conversation to resume.

Guarded by `restarting_an_unprompted_instance_starts_it_fresh_on_the_same_row` (there is no
"nothing to resume" refusal any more: an instance never prompted restarts fresh, same row) and
`restarting_an_instance_keeps_its_row_and_clears_the_dead_childs_state`. **Not yet driven in the
real app** — the reattach half is unverified in the GUI; see [verification-log.md](verification-log.md).

## Wrap Up (⌘⌥W, `/wrap-up`)

⌘W's careful sibling (2026-12-27): the instance checks that nothing would be lost, then closes itself
or says why not. The checks are one text, `mulpex_core::wrapup`, and the user chose its rules:

- **Uncommitted work of its own keeps it open**, wrap-up doc edits included. It never commits, pushes
  or merges to get past the check. A role's folder is the exception: its rules already say commit it.
- It updates memory and the repo's docs itself; stops mid-task at a safe point and stays; closes
  finished children and stays for a working one; reports to its orchestrator; an unmerged worktree or
  work waiting for QA keeps it open. All clean = it closes without asking.

**Two ways in.** ⌘⌥W (Session menu, ⌘P, right-click; remote hosts through `wrap_up` in `rpc.rs`; not
the phone) is `Core::wrap_up`: a hub message from Mulpex, so it reaches a claude, a codex and a local
coder, idle or mid-turn. One unread request is enough: asking again adds nothing. `/wrap-up` is a skill
in the generated plugin, claude and local coder only (a codex has no per-launch skills). A claude spawned
before the skill existed gets it at its next ⌘⇧R; ⌘⌥W works on it at once.

**A claude may start the skill itself, but only when asked.** Claude Code expands `/wrap-up` only when it
is the message; inside one ("deploy, then /wrap-up when finished") the claude has to call it. It shipped
with `disable-model-invocation`, which refused exactly that (2026-12-28). What stops a claude from closing
a row nobody asked to close is now the skill's description, so keep its "Use ONLY when the user asks".

The close itself is the ordinary `hub_close {to: "self"}`: the 5-second countdown and Keep open.
→ [hub.md](hub.md#closing-instances-hub_close)

## Request Compact (⌘⇧K)

A claude can't run `/compact` on itself, and compacting mid-step loses the step. ⌘⇧K (Session menu,
⌘P, the phone's chat header) has Mulpex do it at a safe point, in three phases kept in
`compactreq/<id>` (`mulpex_core::COMPACTREQ_DIR`), one word each:

- **`requested`** — `hook::posttooluse` adds `COMPACT_NOTE` to **every** tool call: stop at the next
  safe checkpoint, start nothing new, end the turn with a line saying where it stopped. Hidden: nothing
  is typed. An idle claude skips this phase.
- **`compacting`** — `lib/compact.ts` saw status `waiting` *and* an empty input box
  (`promptbox.ts`; a `needs` dialog or a draft just keeps it waiting) and typed `/compact\r` in one
  write. **`working` with `background_only` counts as `waiting` here**: a turn that ended with a
  `run_in_background` shell still up reads `working` (`bg/<id>`), so the request used to wait for
  the shell — on 2026-10-18 viva-la-rts's claude#1671 stopped for its compact with a long
  headless-browser test run in the background and sat at "waiting for checkpoint…" until a hub
  message woke it. The snapshot's `background_only` is `mulpex_core::only_background_work` (flag no
  older than the status). Measured on claude 2.1.302 in tmux: `/compact` at the idle prompt with a
  `sleep 150` shell running compacted, the shell survived it, and its completion still woke the
  claude afterwards. The hub listener never caused this — it is a watcher, not `bg` work.
- **`resume`** — the end of a compaction (`hook::end_compaction`: claude's `SessionStart[compact]`,
  codex's `PostCompact`) flips `compacting` → `resume`. It also flips **`requested`** → `resume` when
  the compaction was **manual**: someone typed `/compact` by hand before the app did, and that is the
  compact the request was for. An *automatic* compaction during `requested` stays `requested`, so it
  does not skip the checkpoint. The app types the resume prompt (bracketed paste + `\r`, like Remote
  Control) at the next empty box and deletes the file.

The **frontend drives every step** because only it can read the input box; the file is what the
hook and the phone see. It steps every 300 ms while a request exists (the box emptying is not a hub
change) **and on every hub update** of that project, each request isolated so one throwing row
cannot stall the rest. Pressing ⌘⇧K again cancels (after `/compact` is typed, that only skips the
resume prompt). In-memory by design: a restart, ⌘⇧R or the row exiting drops it
(`forget_session_files`, the ⌘⇧R cleanup, `dropCompact`, which also clears the file).

**A request never waits forever, and never leaves its claude stopped.** The claude was told to stop
and wait, so every way a request can end without the compact sends it a hub message
(`compact_give_up` → `Core::give_up_compact`) telling it to carry on — never typed, since typing is
what failed. The sidebar line reads "compact didn't run: <why>" for 6 s.
- **The turn is over but the box can't be typed into** (a draft, or a screen `promptbox.ts` does not
  recognize) for 60 s (`IDLE_GIVE_UP_MS`), in `requested` *or* `resume`. From `resume` the message is
  the resume prompt itself.
- **A phase file with no request behind it** (a reload, a crashed window, a row Mulpex lost track
  of): `sweepOrphans` ends it on the next hub update and sends the same message. A file we cleared
  ourselves within 5 s is skipped — that is a snapshot lagging our own write.
- **The `compacting` failures below.**

Seen 2026-10-25 in viva-la-rts: seven codex rows sat stopped 25–55 min in `requested` with status
`waiting`, every wake re-injecting the stop note, while Mulpex compacted their claude orchestrator
fine in the same window. Headless, a draft in a codex box reproduced exactly that, and a clean box
compacted and resumed; which one the live rows had was not established (the live pane could not be
read without detaching the app from the daemon). Since then the "why" in the notice says.

**A refused compaction never ends.** On an empty or tiny conversation Claude Code prints
`Not enough messages to compact.` after `PreCompact` has fired, and no `SessionStart` follows
(measured on claude 2.1.296). So `compacting` gives up when that text appears on the screen (only if
it wasn't there before typing), when no `PreCompact` arrives within 15 s, when the `compacting/` flag
clears without a `resume`, or after 15 minutes.

Measured end to end on a real claude 2.1.296 in tmux (2026-10-11): the note arrived mid-turn on a
12-step task and claude stopped after step 6 with "Next is b7.txt…"; `/compact\r` in one write ran
the compaction; the phase went `compacting` → `resume` with status `waiting`; the resume paste
started a turn. The first note wording ("finish to a safe checkpoint") let claude finish all 8
steps of a short task, which is why it now says *next* checkpoint and *no new steps*. **Not driven in
the GUI** (the sidebar line, ⌘⇧K with the terminal focused, the phone button).

## Checkpoint (the update banner's "Checkpoint & update"), and waking them after the relaunch

> **⌘⇧Q Checkpoint & Quit was removed on 2026-11-30** (the side panel's Questions tab briefly took ⌘⇧Q, then ⌘⇧A — macOS keeps ⌘⇧Q for Log Out).
> The user's reasons: claudes no longer stop when Mulpex updates (the PTY daemon keeps them,
> [ptyd.md](ptyd.md)), and ⌘⇧D Ask All Claudes covers "tell everyone something". The machinery
> below stays, because an update that must **replace** the daemon still stops every claude: the
> update banner's "Checkpoint & update" and a remote-ordered host update run it. Its `quit` and
> `restart` modes (`checkpoint.ts`) have no entry point any more; the text below still describes
> them as they were.

Quitting with several projects of working claudes used to mean stopping each one by hand and,
after the relaunch, waking each one by hand. ⌘⇧Q (Mulpex menu, ⌘P, the update banner's
"Checkpoint & update") did both ends. Plain ⌘Q is unchanged and still quits at once.

- **Stop.** `checkpoint.rs::checkpoint_stop` drops one hub message into the inbox of every live
  claude in every project, idle ones too (an idle one may hold agentalk or another monitor that
  could wake it mid-quit). Terminals, remote claudes, ⌘⌥S-held rows and failed starts are
  skipped. The message says: finish the current step, start nothing new, stop your dev servers
  and background jobs, end with a note on what's done, what's next and which monitors you had
  armed — and don't reply. It goes in as the **app itself** (`from_app`, sender "Mulpex", see
  [hub.md](hub.md#messages-from-the-app-itself)), not typed: a working claude gets it through the
  Stop hook's unread-mail block, an idle one through its listener.
- **"Stopped" is two signals.** The message's inbox file is gone (`hub_inbox` deletes what it
  returns) **and** the status word is `waiting` — `watching` included, a watcher is idle. The
  frontend (`lib/checkpoint.ts`) holds "stopped" back 1.5 s after the read, because the read and
  the status arrive from two different polls and a claude looks read-and-idle for a beat before
  its `working` lands. Nothing latches: a monitor event that wakes a claude flips its row back.
- **The panel is not a modal.** A claude asking a question (`needs`) can only be moved by the
  user, in its pane, so the sidebar stays usable and clicking a row opens that claude. An idle
  claude whose message stays unread with no fresh `armed/<id>` is "can't hear" — its listener is
  dead and it will never read it by itself. **Quit anyway** appears only when every claude left is
  stuck (needs you, can't hear, unread after 60 s, or working 5 min after reading); never as a way
  to skip claudes still on their way.
- **Cancel** takes back every stop message still unread (deletes the file — that claude never
  saw it) and tells the ones that read it to carry on.
- **Quit** writes `<mulpex home>/checkpoint.json` (project dir + instance id per claude still
  alive) and calls `quit_app` → `app.exit(0)`, the same teardown as ⌘Q. In update mode it calls
  `applyUpdate(true)` instead; if the update fails the file is deleted again and the panel stays
  up for a Cancel, since nothing quit.
- **Wake.** After bootstrap the frontend asks `checkpoint_pending`, which keeps only entries whose
  project is open and whose id is a live claude again (instance numbers survive a restore), and
  deletes the file if nothing matches. "Wake all" queues "Mulpex is back — re-arm the monitors you
  noted, continue if anything is left" for each and deletes the file; "Not now" just deletes it.
- **`auto_wake`.** An update ordered by another Mulpex (docs/remote-hosts.md, `remote_update.rs`)
  checkpoints headless and writes `checkpoint.json` with `auto_wake: true`. Nobody is at that
  screen to click "Wake all", so `lib.rs` setup calls `checkpoint_auto_wake` right after the
  projects restore. That queues the wake and deletes the file before the frontend could offer it.
  A file from before the field reads as `false`.
- **The wake waits for the listener.** `listen.rs` seeds its count from what is already in the
  inbox, so mail that lands before the listener starts is **never announced** — a restored claude
  still booting would sit on it until its next turn. So the poll loop (`drain_wake_queue`)
  delivers each wake only once `armed/<id>` is fresh *and* at least 2 s old (its creation time is
  when that listener started), or after 3 minutes regardless, so it at least waits in the inbox.
- **No compact while it runs.** From the moment the stop messages go out until Quit or Cancel,
  and after a relaunch until the wake offer is answered (or `checkpoint_pending` says there is
  none), `checkpoint.ts::compactsHeld` holds every compact: auto-compact starts nothing, ⌘⇧K says
  "Mulpex is quitting — compact after it's back", a request that hasn't typed `/compact` is called
  off (an auto one may retry after the hold), and one already compacting finishes **without** the
  resume prompt. That prompt says "continue the task" — on 2026-10-12 auto-compact typed `/compact`
  into cloudraw#157 the second it stopped for the quit, and the resume prompt sent it back to work
  (three Slack posts while the panel said "stopped"). When the hold lifts, every project gets one
  auto-compact tick, since hub updates only come on a change.
- **Someone else's round holds compacts too.** `checkpoint_stop` / `_cancel` / `_wake` /
  `_dismiss` emit `checkpoint-changed {active}`; the window listens and holds compacts while
  `active` (`heldElsewhere`). That covers a round run from afar — a remote desktop's ⌘⇧Q, or a
  remote-ordered update (`remote_update.rs` emits it too) — which this window's own `quitting`
  flag never sees. Before this, a host's auto-compact could type `/compact` into a claude a remote
  update had just stopped.
- **On a remote host's tab** ⌘⇧Q runs the round on **that host** and the final button restarts it
  (docs/remote-hosts.md, "Checkpoint, restart and the wake offer on a host").
- Monitors are why the note matters: quitting kills every background task a claude armed, and
  `--resume` restores only the conversation. The Mulpex hub listener comes back by itself (plugin
  monitor); agentalk and artifact watches come back only because the claude wrote them down.

### Auto-compact an orchestrator's claudes

Right-click a claude row → **Auto-compact (self + claudes, not codex): Off / 50 / 60 / 70 / 80 %**
(on a codex row: **Auto-compact (claudes only — codex compacts itself)**; codex rows are never
auto-compacted, see [codex.md](codex.md#compact-and-codex)). Mulpex
then runs the ⌘⇧K flow above on **the row itself** and every claude in its **sidebar subtree** (its
`hub_spawn` children, theirs, and rows dragged under it) whose context % reaches the threshold. A
claude already over it goes at once. (Until 2026-10-20 the row itself was excluded — "its claudes"
only; the user asked for the orchestrator to compact itself too, and existing rules picked that up
with no migration. Its own line reads `auto-compact: …`, without the `(claude#N)`.)

- **On by default at 70% since 2026-12-29** (50% from 2026-12-08, which the user found too early;
  rows born then keep their 50%): every row *born* in
  `Core::spawn_with_parent` — ⌘T, ⌘⌥L, `hub_spawn`, ⌘L resume — gets `DEFAULT_AUTO_COMPACT` if it
  is a claude or a local coder (`default_auto_compact`); a codex starts off. It is silent (no
  "the user enabled…" message). Restored and ⌘⇧R rows keep what the store holds, so rows from
  before the change stayed off, and right-click ▸ Off is kept (an absent column = off).
- **Only the user changes it.** There is no MCP tool and no `HUB_RULES` text: a
  model never decides to compact anything. The rule is a persisted column on the row
  (`SavedSession::auto_compact`, `Core::set_auto_compact`, which accepts only the menu's values).
- **The orchestrator is told once per change**, by `Core::send_app_message` (sender "Mulpex"), so a
  child pausing to compact isn't mistaken for stuck. It is told it needs to do nothing.
- **Enforced in the frontend** (`compact.ts::autoCompactTick`, on every `hub-update`), because the
  ⌘⇧K driver lives there. Context % comes from `ctx/<id>` (the statusline) — no LLM call watches it.
- **One attempt per crossing.** After an attempt the child is `suppressed` until its context
  reads below the threshold again (or reads nothing). That covers the ctx file still showing the
  old number right after a good one — the statusline only rewrites it on its next draw.
  **A "didn't run" also releases after 10 minutes** (`compactRetry.ts`, no cap, a timer re-runs
  the tick): nothing compacted it, so its context never drops. Until 2026-11-04 one failure
  disabled the rule for that claude for good — viva-la-rts#1538 sat at 59% under a 50% rule for
  hours after a single "can't find its input box" (a pane scrolled up, before v0.58.3). With nested rules the lowest threshold on a claude
  (its own rule or an ancestor's) decides when it is released.
- The child's sidebar line says who asked: `auto-compact (claude#3): waiting for checkpoint…`.

## Codex rows

A codex row stores its agent in the store's 10th column (`codex`; absent = claude) and starts with an **empty** session id: Codex mints its own, and its SessionStart hook (which fires only at the first prompt) reports it to `sessionid/<id>`, where `reconcile_session_ids` adopts it as for a claude. A row with no id yet is not persisted. Restore and ⌘⇧R keep the agent and run `codex resume <id>`; an unknown id exits 1 and lands in the usual failed-start row with Codex wording. A turn that errors fires no Stop hook, so the app reads the rollout tail to return the row to `waiting`. → [codex.md](codex.md)
