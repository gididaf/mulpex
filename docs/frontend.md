# Frontend behavior (Svelte UI)

Sidebar order, tabs, badges, drops, mute, drag-reorder, context menu, attention. Read this before changing anything in
`src/lib/components/`, `stores.ts`, `attention.ts`, or `App.svelte`.

Rendering invariants (geometry, RTL) live in [rendering.md](rendering.md).

Back to [CLAUDE.md](../CLAUDE.md).

## Dropped paths

Dropping a file or folder on the window puts its absolute path **at the focused session's prompt**
(`App.svelte::dropPaths`) — space-separated for a multi-drop, nothing submitted. It no longer opens
the drop as a project; that's ⌘O / the `+` tab / ⌘P. The one fallback is "nowhere to type": with no
active session (the picker, or a project at zero sessions) a drop still goes to
`openOrFocusProject`, and the backend rejects non-directories.

**The paths go over as one bracketed paste (`ESC[200~ … ESC[201~`), not as typed keystrokes** —
this is load-bearing, not incidental framing. Paste is the channel Claude Code inspects for
attachments: a **pasted** image path becomes an `[Image #N]` attachment the instance can actually
*see*, while the identical path *typed* stays inert text. That one byte-level difference is the
whole reason dropping a screenshot used to yield nothing but a string. One paste holding every
dropped path is the correct shape — Claude extracts each image and leaves non-images as text.

**Files and folders behave identically, deliberately** — this matches **Claude Code's own
drag-and-drop**, where dragging either into the terminal adds its path. The v0.4.0
drag-a-folder-to-open-a-project gesture was a Mulpex-only invention that shadowed the standard
behavior; a directory is a normal argument to hand Claude, and project-opening already has three
dedicated entry points. Don't "restore" the old gesture without asking — matching stock
Claude Code is the intent, not an oversight.

Two non-obvious constraints, both of which this had to be built around:

- **Tauri owns the drop.** `dragDropEnabled` defaults to **true**, so the webview converts the
  native OS drop into an `onDragDropEvent` and the DOM never fires `drop` — xterm cannot see it,
  so that handler is the only place a drop can be honoured. (xterm.js has no built-in
  path-insertion either; dragging a file to get its path is *emulator* behavior from
  Terminal.app/iTerm, so it had to be written by hand regardless of which layer got the event.)
  The event is also **window-wide**, not per-element: a drop on the sidebar or tab bar is
  indistinguishable from one on the terminal.
- **`escapePath` backslash-escapes; it does not quote.** Anything a shell would act on gets a
  `\`, which is what Terminal.app/iTerm insert on a drag — so the prompt reads
  `/Users/me/My\ File.csv`, matching stock Claude Code, rather than a quote-wrapped path.
  Characters ≥ U+0080 stay **bare**: real terminals don't escape unicode. The one exception is
  ANSI-C `$'…'` for control characters, which is a *PTY* concern rather than a shell one — a
  literal `\n` in a filename (legal on macOS) would submit the message halfway through the path,
  and `$'…'` keeps the wire bytes CR/LF-free while round-tripping to the real name.
- **The trailing space belongs INSIDE the paste markers.** It looks misplaced and isn't: a space
  written *after* `ESC[201~` **wipes the prompt** for any non-image path — the path renders and
  Claude then erases the line, presumably the keystroke racing its async paste handling. Images
  are unaffected by it, so testing only an image drop passes this bug straight through. Measured;
  don't "tidy" the space back outside.

The old behavior was a **silent** failure worth remembering as a pattern: the handler passed every
dropped path to `openOrFocusProject`, a file hit `state.rs`'s `bail!("not a directory")`, and that
message landed in `openError` — which renders *only inside the picker*, off-screen whenever a
project is open. Same shape as the Finder-launch `claude`-not-found bug: a real error with nowhere
to appear.

## Sidebar order: claudes above terminals

**Roles come first of all** (their own group, empty ones too, workers nested) → [roles.md](roles.md).

The sidebar is **two blocks with a rule between them** — every claude, then every terminal — rather
than one list in creation order. Before this, a ⌘⇧T shell landed wherever it happened to be
created, so the two kinds interleaved and the list had to be *read* to find anything.

- **Kind is the outer grouping, mute the inner one.** `stores.ts::groupOf` gives three ranks:
  unmuted claude (0), muted claude (1), terminal (2), and `displayOrder` is a stable sort on that
  one key. So a muted claude still sits **above** the terminals — it is a claude that has been
  quietened, not a lesser kind of row — and each block keeps its base order (creation order, or
  whatever a drag arranged). Mute only ranks claudes: `groupOf` ignores a shell's own `muted` flag,
  because the backend refuses to record one and a shell that somehow carried it must not fall out
  of the terminal block.
- **The rule is drawn from the first terminal row** (`InstanceList.svelte`, `.split`), not emitted
  once after the loop — so it lands correctly whatever the list contains, and never appears when a
  project has only claudes or only terminals. The margin around it carries as much of the split as
  the 1 px line does.
- **Everything downstream of the order followed for free**, because the order is one function:
  drops clamp to the new blocks (see **Sessions drag to reorder**) and ⌘[ / ⌘] cycle the same
  visible list. Nothing about hub state, ids or persistence changed — this is a sort, and
  `p.sessions` (the persisted base order) is untouched by it.

## Muted sessions (⌘M)

A muted instance **keeps running and keeps coordinating** — same PTY, same inbox, same peer list,
same `hub_instances` entry. Mute is purely a statement about how loudly the *sidebar* may talk
about it, and it's deliberately not a hub concept: nothing in `mulpex-core` knows the flag exists.
Concretely it: dims the row, **sinks it below the unmuted claudes** (but still above the terminal
block — see **Sidebar order** above), drops its status dot, its status word and its ⏳, removes it
from **every attention count** — the tab's green `ready` and red `needs` badges, and the
hub-panel/status-strip unread readouts — and takes it out of the ⌘[ / ⌘] rotation.

- **Ordering is one function**, `stores.ts::displayOrder` — a stable sort on `groupOf`, so each
  block keeps its base order (creation order, or whatever a drag arranged — see **Sessions drag to
  reorder**) and unmuting drops a session straight back where it came from. It feeds both the
  sidebar and ⌘[ / ⌘], so what you see is what you cycle. `TerminalPane` is unaffected
  (absolute stacking; order is meaningless there).
- **⌘[ / ⌘] skip muted rows.** Muting says "stop putting this in front of me", and a row you have
  to tab past is still in front of you. A muted row stays clickable and keeps focus if it has it;
  `App.svelte::cycle` then walks outward from it to the **nearest unmuted row in the direction of
  travel** rather than jumping to an end of the list, so ⌘] out of a muted row lands where the eye
  expects. With nothing focused the walk starts *before* the head, so a first ⌘] selects the top
  row and a first ⌘[ the bottom one. Everything muted → the keystroke does nothing, rather than
  reselecting a silenced row.
- **The unread badge needed a backend change.** `pending_messages` is one project-wide total, and
  "how much of this is mail for a muted instance" isn't answerable from a total — so the poll loop
  now also emits a per-recipient `pending: Vec<PendingEntry>` breakdown, and `unreadCount`
  subtracts the muted share. The **message log itself is untouched**: mute silences the count that
  pulls your eye, not the record of what happened.
- **Persisted per project**, alongside the custom name and the instance number, as the third
  tab-separated field in `~/.mulpex/sessions/<key>.txt`
  (`<uuid>[\t<name>[\tmuted[\t<id>]]]` — see the store's positional columns in
  [sessions.md](sessions.md)).
  Every older format still loads — a bare uuid, a `<uuid>\t<name>` line, and a three-column
  pre-id line — and because the columns are positional a muted-but-unnamed instance writes the
  name column empty so the flag stays in field three. Covered by five `persist.rs` tests.
- **Muting never moves focus**, and the muted terminal stays visible and typeable. Mute means "stop
  shouting at me", not "I'm done with this one".
- **Sending the instance a prompt unmutes it.** Mute says "stop putting this in front of me";
  talking to the row *is* the user putting it in front of themselves, so leaving it dimmed and sunk
  would hide the one instance they are actively working with. There is no ⌘M to undo — it undoes
  itself.

  **Only a genuine user prompt counts, and the hook is the only side that can tell.** A
  `<task-notification>` — a hub wake, a finished background job — fires `UserPromptSubmit` exactly
  like a prompt (the general rule in the root file's invariants), so unmuting on one would undo a
  ⌘M the moment a peer sent mail, which is precisely what mute exists to prevent. So the signal is
  a mark rather than a keystroke: `hook.rs::userpromptsubmit` writes `userprompt/<id>` in the one
  branch that already knows the turn is the user's (`!system_turn`, not `MULPEX_SENTINEL`), and the
  200 ms poll consumes it in `Core::process_user_prompts`, unmutes and persists. Both hosts do it —
  `mpx` clears the window's `@mpx_muted` from `core::process_user_prompts`. Cost is one empty dir
  read per project per tick.

  The frontend needed no change: the poll loop's session diff republishes the row, and
  `App.svelte::syncMuteMenu` already re-runs on every hub update, so the Session ▸ Mute tick
  follows. The mark is written for *every* instance, not only muted ones — the hook cannot see the
  mute flag, which lives in `Core` — so the reader's job is mostly to delete a file and report no
  change. It is consumed even for an unknown id, or a stale one would be re-read every tick.

  Typing into the terminal is deliberately **not** the trigger, though it was the cheaper option:
  a keystroke unmutes on an Esc or an arrow key, and an Enter is as often a y/n confirm or an
  AskUserQuestion pick as it is a prompt. `userprompt/<id>` lands ~200 ms later and means the thing
  it says.
- **The 🔇 is not decoration.** A dimmed, dot-less, status-less row would otherwise read as *dead*
  rather than *silenced* — same failure the empty hub-panel sections had, an ambiguous readout that
  teaches the eye wrong. It's also the click target for muting a session **without focusing it**
  (unmuted rows show a 🔊 only on hover, so it stays reachable without adding noise).

**A new menu item is not wired until `lib.rs::is_forwarded` lists its id.** That function is an
*allowlist* — `on_menu_event` drops anything not in it — so a new item builds, appears in the menu,
shows its accelerator, and (for a `CheckMenuItem`) even ticks itself on click, while the frontend
never hears a thing. Nothing fails: no error, no log line, no compiler complaint. Both `mute` and
`minimize` shipped in that state and were caught only by driving the real app. This is the same
shape as the other silent failures in these notes — a real event with nowhere to arrive (see
**How this codebase fails** in [../CLAUDE.md](../CLAUDE.md)).

## The sidebar context menu (right-click)

Right-clicking a row opens a small in-app menu; right-clicking the gap below the rows opens a
two-item **New Session / New Terminal** menu. `ContextMenu.svelte` is deliberately not a general
widget — one level of submenu at most, no icons — and `App.svelte::openRowMenu` builds the item list per row.

- **In-app, not `Menu::popup`.** A native item is only wired once `lib.rs::is_forwarded` lists its
  id, and one that isn't listed still builds, still draws and still ticks itself while the frontend
  hears nothing (see **How this codebase fails** in [../CLAUDE.md](../CLAUDE.md)). A menu whose
  items change per row would pay that trap on every entry. Plain DOM means what it renders is what
  it runs.
- **It acts on the row you clicked, which is not the focused row.** Right-click does *not* select —
  renaming or closing a background instance must not yank the center pane away from what you were
  reading. That is also why **⌘R / ⌘⇧R / ⌘M / ⌘W hints are printed only when the clicked row is the
  focused one**: those keys act on the focused row, so printing them beside an item aimed at a
  different instance would advertise a key that does something else. An absent hint means "no hint
  here", never "no shortcut exists".
- **Items:** Rename… (opens the same `RenameDialog`, which already takes an explicit `(handle, id)`
  and works for terminals), Mute/Unmute, Copy address, a separator, Restart…, Close. **Mute and
  Restart are absent on a terminal row** rather than greyed out — the backend drops the mute flag
  for a shell, and a shell has no conversation to resume, so both would be dead weight. Close does
  not confirm, matching ⌘W; **Restart does**, because it kills a process that may be mid-turn and
  sits one shift away from Rename (see [sessions.md](sessions.md#restarting-an-instance-in-place-r)).
- **Auto-compact (self + claudes, not codex) ›** (agent rows; a codex row's label is "claudes only —
  codex compacts itself") — a submenu of Off / 50% / 60% / 70% / 80%, ✓
  on the current one, which also shows as the item's hint. Five flat items read as noise (the user
  rejected them), so `ContextMenu` gained **one level** of submenu (`CtxItem.sub`): hover, → or
  Enter opens it, ← / Esc steps back out, and it flips left/up at the window edge. The row then shows a `⟳ 70%` badge after its
  status word. A new claude / local row starts at 70% (codex: Off). This menu is the **only** way
  the rule is changed; no model can turn it on. See
  [sessions.md](sessions.md#auto-compact-an-orchestrators-claudes).
- **Copy address copies the hub's own written form** — `claude#3` / `term#5` — so it pastes straight
  into a `hub_send` or a prompt. There is no clipboard plugin (and adding one means another
  capability entry, the same allowlist shape as above), so it is `navigator.clipboard.writeText`
  with a hidden-textarea `execCommand` fallback.
- **It qualifies the address once another open project has a claude in it**
  (`stores.ts::claudeInAnotherProject`, `App.svelte::instanceAddress`): `mulpex#1` for a claude,
  `term#4 (in mulpex)` for a terminal. The bare `claude#1` is the *unsafe* string here, not the
  safe one — it is a valid **local** address in every project, so a claude reading it elsewhere
  sends to its own instance 1 and the message is silently delivered to the wrong instance.
  `<project>#<n>` cannot do that, and it is **not cross-project-only**: `mcp.rs::send_foreign`
  resolves a qualifier naming the sender's own project back to a local send, so the one string is
  exact from everywhere and is what `hub_instances` itself reports. Terminals invert the argument —
  they have no cross-project address at all and `registry::parse_address` refuses every `term#…`
  outright, so nothing there can mis-deliver and the project is free to be readable prose. Only
  claudes elsewhere arm the qualifier; a project holding nothing but terminals adds nobody you
  could address.
- **`focus()` is ignored on a `visibility: hidden` element.** The menu is hidden until it has been
  measured and flipped away from the window edge, and focusing it in that same effect run silently
  did nothing — no error, nothing visible, it just meant every keystroke went on reaching the
  terminal underneath. The fix is to focus after `ready` lands in the DOM (`tick().then(...)`).
  Measured in headless Chrome: `document.activeElement` stayed `BODY`. Keys are handled on the
  **window**, not the menu element, so Escape/arrows still work if focus is lost — but the element
  focus is the part that keeps keystrokes out of the terminal, so it is not optional.
- Row right-clicks `stopPropagation()`, which is what keeps the container's empty-space menu from
  firing as well.

## Spawned claudes nest under their spawner

A claude started by `hub_spawn` is drawn **indented under the claude that spawned it** (`└`, any
depth), keeping its real number — `claude #7` stays `claude#7` everywhere, because the number is a
hub address. `hub_spawn` makes a child, and so does a drag (below); a ⌘T claude starts top-level
and terminals are never nested.

- **Drag-to-nest.** Dropping a row on the **middle half** of a claude row (the whole row lights
  up) makes it — family and all — that claude's **last child**; the top and bottom quarters stay
  reorder slots. Any claude may be moved, ⌘T ones included; mute is left alone; a folded target
  unfolds. `Core::reparent` sets the link and commits the order in one call and refuses a terminal
  on either end or a parent from inside the row's own family — a cycle would hang `treeDepths`, so
  the backend refuses it even though `stores.ts::canNest` already hides such targets. The frontend
  applies the move only after the backend accepts, because a refusal changes nothing there and so
  would echo nothing back to undo an optimistic repaint. `nestOrder` emits an order `displayOrder`
  leaves unchanged, like `dragOrder`.
- **Un-nesting** a nested row goes straight to the top level, family and all, from two spots:
  the **top quarter of a top-level claude** (lands above it) or **anywhere below the last row**
  (lands after the last claude, above the terminals) — `InstanceList::unnestTargetAt`,
  `stores.ts::unnestOrder`, the same `Core::reparent` with `parent: None`. The bottom edge of a
  child row deliberately stays a reorder within its family: with one top-level claude there is no
  gap *between* top-level rows at all, and claiming that edge too would make "move below my last
  sibling" impossible.

- **The link is backend state.** `Core::parents` (child → spawner) is recorded in
  `spawn_instance_with_task_as`, but only when the spawner is a live claude here — a terminal or an
  unknown id makes a root. It reaches the frontend as `SessionInfo.parent`, and is saved as the
  store's 5th column (see `docs/sessions.md`); on restore a parent that did not come back is dropped.
  When a parent closes, `reap_dead` hands its children up one level (grandparent, or top), so a
  link never names a row that is gone.
- **The tree is drawn, not stored in order.** `displayOrder` lists each top-level row followed by
  its family depth first, and sorts **every set of siblings** the way the top level is sorted — so
  a muted child sinks to the bottom of its own siblings, taking its family along, and never leaves
  its parent's family. A muted top-level row sinks its whole family.
- **Mute follows the family.** `Core::set_muted` (and `setSessionMutedLocal`) mute/unmute a row and
  every row under it; a child can still be flipped alone afterwards; a child born to a muted parent
  starts muted.
- **Folding** (▾/▸ on a row with children, `Core::collapsed`, saved as the store's 6th column) hides
  the family. A folded parent shows `+N`, red when a hidden unmuted row `needs` you; ⌘[ / ⌘] skip
  hidden rows (`stores.ts::hiddenIds`); folding away the focused row moves focus to the parent, and
  focusing a hidden row any other way (a notification, the palette) unfolds what hides it
  (`App.svelte::selectSession`).

## Sessions drag to reorder

Sidebar rows drag vertically exactly as project tabs drag horizontally — same mechanism
(**pointer events, not HTML5 drag-and-drop**, because Tauri's webview drag-drop is enabled for
dropped paths and intercepts DOM drags; pointer capture also gives the 4 px threshold that keeps a
click from registering as a drag), same `suppressClick` so a drag never also selects the row, same
visuals (dragged row fades, target slot gets an accent edge — on the *top* edge here, since the
list runs vertically). Terminals drag like instances: one list, one behavior.

- **Manual order and the display grouping are composed, not alternatives.** `p.sessions` is the
  *base* order a drag rewrites; the sidebar renders `displayOrder(p.sessions)` on top of it, so the
  blocks still form. That means a drop **across a block boundary could never stick** — the row
  would visibly snap back on release. So drops are **clamped to the dragged row's own block**
  (`stores.ts::clampToGroup`, which scans for that block's first and last index rather than
  assuming two groups): dragging a muted row to the top lands it at the top of the *muted* block,
  and a terminal can never be dropped above the rule. Clamping keeps the drop indicator honest and keeps the emitted order already-grouped,
  which is the invariant that makes `displayOrder` of it the identity — i.e. the frontend's
  optimistic repaint is exactly what the backend echoes back. The math lives in `stores.ts` next to
  `displayOrder` (`clampToGroup` / `dragOrder`) rather than in the component, because it is a
  consequence of that sort and the two rules have to stay in one file.
- **Persisted, via the backend.** `reorder_sessions(handle, ids)` → `Core::reorder_sessions`
  rearranges the `sessions` vec, which *is* the persisted order (`persist_sessions` walks it), so a
  drag survives relaunch like a tab drag does. Terminals have no position after a restart because
  terminals themselves aren't persisted.
- **`Core.active` is an index into that vec**, so it must be re-derived from the focused session's
  *id* after a reorder — carrying the index across would silently focus whichever session slid into
  that slot. Guarded by `reordering_sessions_keeps_focus_and_never_drops_one`, which also pins the
  never-drop contract (ids the caller omitted are appended, unknown ids ignored) shared with
  `Workspace::reorder_projects`.
- Sidebar order is what ⌘[ / ⌘] cycle, so a drag remaps those too — the same "what you see is what
  you cycle" rule the kind split and the muted sort already follow.
- **⌘⇧↑ / ⌘⇧↓ is the keyboard form of that drag** (`App.svelte::moveInstance`, Session menu): the
  *focused* row moves one slot and commits through `applySessionOrder`, so there is no second
  implementation of the reorder. It reuses `clampToGroup` + `dragOrder` for exactly the reason the
  drag does, and a clamped `to` that equals `from` is dropped rather than round-tripping an order
  that changes nothing — so the ends of a block are a silent no-op, matching ⌘⇧← / ⌘⇧→ on tabs.
  It steps with `stepSlot`, one *sibling* at a time (see below).
- **A row moves with its family, among its siblings only.** Since `hub_spawn` nesting, the unit a
  drag or ⌘⇧↑/↓ moves is the row plus every row under it, and the slots it may land in are its
  siblings' subtrees — same parent (or none) and same block (`stores.ts::siblingRanges`). A drop
  anywhere else clamps to the nearest sibling slot: a child dropped into another family, or a
  parent dropped between its own children, would snap back the moment `displayOrder` re-applied
  the tree. Siblings are always one contiguous run of subtrees in display order, which is what lets
  `dragOrder` reorder whole ranges and still emit an order `displayOrder` leaves unchanged.
  Like those, the keys are declared in the menu *and* claimed in `onGlobalKey`, because with the
  terminal focused ⌘⇧↑/↓ is AppKit's `moveUp/DownAndModifySelection:` on xterm's helper textarea
  and never reaches the menu (see **Keyboard** in `../CLAUDE.md`).

## What a project tab shows

Name + **two count badges in the sidebar's own dot colors**, so a tab reads the way a row does:
**green = claudes done and idle** (`readyCount`, status `waiting`) and **red = claudes waiting on
you** (`needsCount`: status `needs`, an open async question, a **deaf** claude — its hub listener is
down, so peer mail won't reach it; the row shows a red `deaf` tag, claudes only, hidden when muted
or failed — or a codex whose mail could not be delivered). An instance holding only a **watcher** — an agentalk
pairing, its hub listener — is counted green, deliberately: it is waiting for a peer, which is
idleness. (The updater's guard reads a separate flag for those; see
[sessions.md](sessions.md).) Both hide at zero, and **both exclude muted
sessions** (see above). `working` is deliberately unbadged — the tab says what is *finished* and
what is *blocked on you*, not what is busy — so a project with everything running shows no pill at
all. Terminals are excluded for free (a terminal has no status entry). The pills are dark text on
a saturated background; white on either of those colors fails contrast.

The needs count is the gap this closes — a background project blocked on a question used to look
identical to an idle one, findable only by switching tabs, even though `ProjectState.statuses` had
the answer all along. ⌘1–9 selects a tab (see **Keyboard** in [../CLAUDE.md](../CLAUDE.md)).

**Two things the tab used to show and no longer does.** The always-on **session count** said
what's *here* rather than what wants you, which is the opposite of a badge's job; and the **amber
unread-mail pill** duplicated readouts the hub panel and the bottom bar already carry, while
competing for the eye with the two statuses that actually stop work. `unreadCount` is still
exported and still subtracts the muted share — it simply has no tab pill any more.

**Tabs drag to reorder.** `ProjectTabBar` uses **pointer events, not HTML5 drag-and-drop** —
Tauri's webview drag-drop is enabled (App.svelte needs it to drop folders onto the window) and
intercepts drags before the DOM sees them; pointer capture also gives us the 4 px threshold that
keeps a click from registering as a drag. Dropping calls `reorderProjects` in `stores.ts` (rebuilds
the `Map`, since insertion order *is* tab order) and the `reorder_projects` command, which reorders
`Workspace::projects` and re-runs `persist_open()` — so the arrangement survives relaunch. Tab
order is also what ⌘1–9 index into, so a drag remaps them by design. Handles missing from the
submitted order are appended rather than dropped, so a stale caller can't make a project vanish.

**With a remote host paired, the tab bar shows only the host in front's projects** (`stores.ts::
hostProjects`), behind the host switcher at its left; ⌘1–9, ⌘⇧[ / ⌘⇧] and ⌘⇧← / ⌘⇧→ all act within
that host. → [remote-hosts.md](remote-hosts.md)

**⌘⇧← / ⌘⇧→ are the keyboard route to the same thing** (File ▸ Move Project Left/Right, and the
palette). `App.svelte::moveProject` splices the active handle one slot and commits through
`applyProjectOrder` — the identical path a drop takes — so persistence and the ⌘1–9 remap come for
free. **Clamped, not wrapped:** the edges are a no-op, unlike ⌘⇧[ / ⌘⇧] cycling, because a tab
teleporting from one end of the strip to the other reads as a mistake. The keys are claimed in the
webview rather than left to the menu accelerator; see **Keyboard** in [../CLAUDE.md](../CLAUDE.md)
for why a menu accelerator loses to xterm's textarea.

### Closing a project always asks

Since 2026-12-22 every way to close a project (tab ✕, ⌘⇧W, right-click, menu, ⌘P) goes through
`App.svelte::closeProjectHandle`, which shows a native confirm first, for an empty project too. The
✕ sits inside the tab you click to switch, so a slip stopped every claude in it. The dialog says how
many agents and terminals stop. If it can't be shown, nothing closes.

## Attention: dock badge + notifications

`attention.ts` surfaces blocked claudes when you're *not* looking at Mulpex, both keyed off
`needs` (the status the `AskUserQuestion` / idle-prompt hooks write — see `config.rs`):

- **Dock badge** — `blockedTotal` (`stores.ts`) sums `needsCount` across *all* open projects and
  drives `setBadgeCount`. Zero must be passed as `undefined`, or the dock shows a literal "0".
- **Notification** — one silent banner per claude at the moment it becomes blocked, only when the
  window is unfocused. Clicking one raises the window and routes through the same select path as
  clicking a sidebar row, landing you on the pane with the question (the project handle + session
  id ride along in the notification's `extra`).

Three deliberate choices. It tracks `needs` and **not** `waiting`: `waiting` only means a turn
ended, which happens constantly and asks nothing of you — badging it would leave the dock lit
permanently and stop meaning "there is something to do". Muted sessions are excluded, matching the
tab badges. And the first sweep only *records* state (`primed`), because restored sessions can
already be in `needs` at launch and a burst of stale banners would bury the live one.

> `needs` fires less often than you'd guess: sessions run with `--dangerously-skip-permissions`, so
> the `permission_prompt` matcher is effectively dead and `needs` means AskUserQuestion, or idle
> **with nothing of its own still running** — see **`needs` must mean "needs YOU"** in
> [sessions.md](sessions.md).

## The side panel: Board ⌘⇧B (+ questions, ⌘⇧A) · Docs ⌘⇧F · Roles ⌘⇧L · Pins ⌘⇧P · Explain ⌘⇧E

One column right of the terminal with **five fixed tabs**, in that order. **It is always shown**:
nothing closes, and each tab has its own key (claimed in `App.svelte::onGlobalKey` as well as the
menu, menu ids `show_board` / `show_docs` / `pin_selection` / `explain`). ⌘⇧A (`show_questions`, "Show First
Question") shows the Board tab with the first open question expanded in its strip. Questions had a
tab of their own until 2026-11-30; the user kept switching between it and the Board. Pressing the key of
the tab already showing does nothing. Each tab's label shows its key, e.g. "Board (⌘⇧B)".
**Not ⌘⇧Q:** Questions shipped on it in v0.59.1, and on macOS it opened the system's "log out
now?" dialog. Log Out lives in the Apple menu, which AppKit searches for key equivalents before
the app's own menus and before the webview gets a keydown, so neither layer can claim it. The
same day Board took ⌘⇧B from Ask All Claudes (rarely used), which moved to ⌘⇧D. Until 2026-11-30 ⌘⇧L (and a ✕ in the header) showed and hid
the whole panel; the user asked for one key per tab instead, to swap between them quickly. Each tab
shows the focused instance's content, except the Board and Docs, which are the project's. Shell:
`RightPanel.svelte`; state: `lib/rightPanel.ts` (`frac`, `tabs`, in localStorage as
`mulpex.rightPanel`; the width is migrated once from the old `mulpex.pinsPanel`; a saved
`open: false` or global `tab` from before is ignored).
**Each project remembers its own tab** (since 2026-12-29; the Board until one is picked), across
restarts, keyed by host slot + folder (`lib/panelTabs.ts`). So a project switch can unmount a tab:
text the user is typing there must live outside the component (Explain's drafts do). ⌘⇧P with a selection pins and opens the Pins tab; with none it shows Pins.
⌘⇧F shows the project's Docs & Sheets; an open page there is a live iframe that must never be
unmounted or moved ([docs-sheets.md](docs-sheets.md)).
⌘⇧E shows the Explain chat with its question box focused, quoting any selected text ([explain.md](explain.md)).

- **One switch for the whole app, not per instance.** The panel is a real column (the terminal
  narrows instead of being covered), and every PTY shares one geometry (docs/rendering.md) — a
  column that came and went with the focused instance would resize every claude on each switch.
  So it stays open across instances and each tab says "nothing for claude#N" on one without any.
- **Dragging its left edge moves a ghost line; the width commits on release**, so the PTYs resize
  once, not on every pointer move. Clamped to 15–60% (`clampFrac`), min 16rem.
- **The default width is exactly the five tabs on one line** (since 2026-12-24; it was 30%),
  measured once at mount without the counters (`tabsWidth`, at most 40% of the row) and used while
  `frac` is null. Double-clicking the edge returns to it. It must not follow the counters: each
  change would resize every PTY.
- **The tabs' keys are never hidden** (`fitTabs`, measured): beside the names; tighter and without
  parentheses when counters take the room; under the names when one line still doesn't fit.
- **Explain used to be an overlay** so it would never resize a PTY. The column is global now, so
  that reason is gone, and it became a tab (the user's ask: one right panel, not several).

### Board (`hub_board`)

**One board per project**, Trello-like (2026-10-20; replaced the per-claude To Do list, whose
items + comment threads + drafts-until-UPDATE made a QA back-and-forth hard): columns the USER
defines, cards with an assignee, detail, questions (AskUserQuestion's own dialog), comments and images. Backend
`src-tauri/src/board.rs` (model, outbox, store; [hub.md](hub.md)), mirror `lib/board.ts`, UI
`BoardTab.svelte` (columns) + `CardOverlay.svelte` (one card) + `ImageStrip.svelte`/`Lightbox.svelte`.

- **No switch: a board is in use while it has columns** (since 2026-11-30; it was an On/Off in the
  tab's right-click menu and a "Turn on" button). A new project's board starts with **no columns**
  and claudes leave it alone; the empty Board tab says so and offers "+ Add a column". While it
  has columns, every turn of every claude carries `BOARD_RULE` plus the columns (no message is
  sent when the first column appears — the next turn carries it). Deleting the last column takes
  the board out of use again (its cards are archived; a restore needs a column and lands in the
  first). Per project, not per row, because the board is shared; a coworker's projects stay quiet
  until someone adds columns there.
- **Columns are generic: only the user changes them** — except that on an EMPTY board a claude the
  user asked to set it up creates its first columns directly; every later change is a proposal.
  Old boards keep the To Do / Doing / Done they started with. The **description is the rule claudes follow** — "Waiting for QA:
  move here when you need me to test, with QA steps" is the user's workflow, not Mulpex's; the
  hook carries name + description every turn (`board_on` file), so a renamed column reaches every
  claude on its next turn. Click a name to rename; `⋯` = description, move left/right, archive all,
  delete; `+` at the end adds one; headers drag. Deleting one with cards asks where they go
  (another column, or archive). A claude can only PROPOSE a column change: it shows above the
  columns with Approve / Reject…, counted on the Board tab and as a ▤ badge on the project tab
  ([hub.md](hub.md#the-board-hub_board)).
- **👁 N on a column header** = N claudes watch it (`hub_board` watch; a whole-board watcher counts
  on every column); the tooltip names them. Read only, by the user's choice (2026-12-27): the
  user cannot add or remove a watch, and the phone shows none.
- **Side by side in the panel**, each column `flex: 1 0 9.5rem`, the row scrolling sideways when
  they don't fit. All / claude#N filter (claude#N = the focused claude's cards + unassigned),
  per viewer in localStorage. A card shows title, #n, assignee chip, URGENT, ◆ (questions; ◆✓ answered), 💬, 🖼,
  and an unread dot (a claude changed it since the user opened it).
- **Drag uses pointer events, captured only once the drag is live** (4 px). HTML5 DnD is gone
  under Tauri (same as the sidebar), and capturing on press retargets the click — the column name's
  rename button never got it (found in QA). A drop sends one `move {n, col, before}`.
- **Order is storage order** — per column, urgent first (`Board::normalize`), so a position the
  panel draws is a position it can send back. The user's new card goes to the end of its column; a
  card a claude adds or moves lands on top (below urgent ones).
- **Live board, told by itself.** Every edit is applied at once (no drafts), and reaches the card's
  assignee by itself ~2 s after the user's last edit (`board::SETTLE`; one message per claude —
  [hub.md](hub.md#the-board-hub_board)). **The UPDATE button is gone** (2026-12-02, the user: "it's
  annoying. I want immediate update"); it replaced a 5 s timer on 2026-10-20. The footer only says
  "sending to claude#N…" / "up to date". A change to an unassigned card tells nobody. The
  composer's button is "Comment" (⌘↩); unsent composer text and images stay per card for the app
  run. A posted comment is final — no Edit/Delete (it was only editable while UPDATE held it).
- **Questions on a card** are the real AskUserQuestion dialog — `QuestionForm.svelte`, the same
  component the async-question strip uses (`QuestionCard.svelte` wraps it with the qid), so both
  read and behave alike: radio/checkboxes, "Type something.", preview, notes, Submit/Dismiss.
  Drafts are kept per card and version (`questions.ts`, key `board:<handle>:<n>`). Submit/Dismiss
  goes to the claude at once (not with the edits' pause); after that the card shows the answers
  read-only, or "You dismissed these questions". Not in the questions strip — they live on their
  card. The phone app has its own `remote/src/QForm.svelte` with the same rules.
- **No text selection on the board**: `.cols` is `user-select: none` (inputs excepted), and while
  a drag is live `body.no-select` stops it everywhere — a drag painted a selection across every
  column it passed. The card overlay stays selectable (QA steps get copied).
- **Card overlay** covers the tab (← / Esc; Esc in a field leaves the field first): title, column
  ▾, assignee ▾ (a closed claude shows "claude#7 (closed)"), detail (Markdown, Edit), card images +
  📎, questions, comments, composer. Opening it sends `seen`. Archive / Restore / Delete (confirm).
- **Archive, not auto-removal.** Archived cards leave the board view (Archived lists them, Restore)
  and never reach a claude's context; only the user deletes for good.
- **The archive is paged, not shipped.** `board_get` / `board_view` leave archived cards out and
  send `archived_count`. A long-lived board had 725 of them, 2.3 MB of JSON, riding every edit and
  every `board-changed`. The Archived view fetches `board_archived(offset, limit)` 25 at a time,
  newest archived first: by `archived_at`, then by card number for cards archived before that
  field existed. It re-reads the loaded range on every board change while it, or an archived card,
  is open. **Clear archive** (`clear_archive`, confirm first) deletes every archived card for good,
  with its comments' and its own images. The phone gets the same trimmed board and has no archive
  list.
- **Images are attachments, never Markdown `<img>`** — the sanitizer stays strict
  (`renderMarkdownAuto` still forbids `img`/`a`). PNG/JPG/GIF/WebP checked by magic bytes, ≤10 MB,
  ≤10 per comment or card. Paste (⌘V in the composer, `ClipboardEvent.files`), drop (the window's
  one `onDragDropEvent` hands the paths to the open card when the drop lands on the panel —
  `board.ts::takeDrop`; physical → CSS px), or 📎 (plugin-dialog). Shown as thumbnails from blob
  URLs (`imageUrl`, one fetch per id), click → lightbox (←/→, Esc).
- **Chunked both ways** (`board_image_put` 2 MB parts with an upload token, `board_image_get` 3 MB
  parts): a whole 10 MB image, base64'd and sealed, would not fit one 16 MB relay frame from a
  remote desktop or the phone. On a remote host's tab, picked/dropped files go through
  `hostUpload` first and are imported by their path THERE.
- **Badges, quiet as before**: the tab counts unread cards; a claude row shows `▦ n` (its active
  cards outside the last column), a dot when one is unread, red when one is urgent. No dock badge,
  no attention, nothing auto-opens.
- **The board never replaces `AskUserQuestion`** — said in `BOARD_RULE`, as it was for the list.

### Pins

Select text in a claude's pane and ⌘⇧P adds it to the Pins tab, so a QA list or a command stays in
view while the conversation scrolls. Many pins per instance, oldest on top; each has copy / collapse
/ ✕, and the tab has **Clear all**. Claudes only — a shell's row is never restored, so its pin
could not outlive the app (the tab says so on a shell).

- **Pins never wrap; each pin scrolls sideways** (`pre`, `overflow-x: auto` on the pin's body;
  collapsed ones clip to one line). They come off a terminal much wider than the column, and
  wrapping scattered every table's borders (changed 2026-12-03, was `pre-wrap`).
- **Captured cell by cell** off the xterm buffer (`pins.ts::captureSelection`), not
  `getSelection()`, so claude's colors survive. Colors resolve to CSS at capture time (bold 0–7 →
  bright, like xterm), so a pin is self-contained. `getSelectionPosition()` is **0-based with
  `end.x` exclusive** in xterm 5.5, whatever its typings say — measured against `@xterm/headless`.
- **Rendered** by `PinsTab.svelte`, beside `.pane-inner` (never inside an xterm), with the
  terminal's own font/size/theme and the same two RTL rules as `.xterm-rows`.
- **Saved** to `<mulpex home>/pins/<session-store key>.json`, keyed by instance number
  (`src-tauri/src/pins.rs`, which stores each instance's value as opaque JSON — the whole list;
  `loadPins` still reads the single-object value written before the panel). A pin lives exactly as long as its row in the session store:
  `persist_sessions` prunes the file to the ids it saved. So ⌘W loses the pin, a quit keeps it, and
  a later claude given the same number can't inherit one. The frontend's `dropPins` on
  `session-exited` is memory-only for that reason — teardown exits sessions too.
- **Every claude is spawned with `CLAUDE_CODE_NO_FLICKER=0`** (`pty.rs`, and the remote launch in
  `remote.rs`). Claude Code's "fullscreen" renderer turns on mouse tracking (`?1000h ?1002h ?1003h
  ?1006h`) plus the alt screen, so xterm hands every drag to claude and never holds a selection —
  ⌘⇧P then *always* says "Select some text first", while claude paints a highlight that looks
  exactly like one. It arrived on its own, after pins shipped, through the `tengu_pewter_brook`
  rollout gate or the `/tui fullscreen` trial upsell — no claude or Mulpex update involved. Measured
  on 2.1.292 (2026-10-07): the env var is checked before the `tui` setting and the gate, and with it
  claude emits none of those modes. Don't drop it to "let the user choose"; that brings back a pin
  key that can never work, and leaves `promptbox.ts` reading a screen it was never measured on.

## Ask All Claudes popup (⌘⇧D; ⌘⇧B until 2026-11-30)

`BroadcastDialog.svelte` is a modal with two views.

- **Compose:** a question box (⌘↩ sends) and every live claude across projects, all ticked and
  grouped by project.
- **Progress:** a row per claude, showing its state. Rows with an answer expand to show it, and
  ↗ opens that claude. Below the rows is the streamed summary.

The round lives in `lib/broadcast.ts`, not in the popup:

- Closing the popup keeps the round polling. A summary that comes due while the popup is closed
  still runs, and ⌘⇧D reopens onto it.
- A summary written early is redone once every row is in.
- "New question" cancels the round on the backend.

**Text direction:**
- The answers use `renderMarkdownAuto`.
- The summary takes one direction from the question's first letter. Its bullets open with an
  English `project · claude#N`, so a per-block `dir="auto"` would read a Hebrew summary as LTR.

**Shortcut:** ⌘⇧D is declared in the menu and claimed in `onGlobalKey`, like ⌘⇧K. The backend is
in [hub.md](hub.md).

## The questions strip (async AskUserQuestion), on top of the Board tab

`QuestionsStrip.svelte` (+ `QuestionCard.svelte`, `lib/questions.ts`) sits above the columns of the
Board tab, only while the project has open async questions — the Board tab's label then also shows
`?N`. One line per question (qid, claude, header — first line), every claude's, the focused
claude's first (`ordered`). A click expands that line into the full card in place; **one at a
time** (`expandedQuestion`). The strip is capped at 45vh and scrolls, so the columns stay visible;
▾ folds it to its header (remembered per viewer). `showQuestion` (⌘⇧A, a new card from the focused
claude, a row's `? N` pill) shows the Board tab with that card expanded. The Board's own
"claude#N / All" filter went at the same time (never used): it always shows every card.
A card is the real dialog drawn in HTML: radio / checkboxes, an inline "Type something." row (typing selects it; single-answer: it and an option exclude each other; multi: both count), a preview pane beside the
options when any option has a `preview`, per-question notes, one Submit (enabled once every
question has an answer) and Dismiss. Each question picks its own direction (Hebrew → RTL). Unsent
picks are kept in memory per card (`draftFor`) and survive switching; when claude edits the card
(`rev`), picks whose label still exists stay.

**Readable question text (2026-11-30).** The user found long cards hard to read: the question was
one block of small bold plain text. Now it is Markdown (`renderMarkdownAuto`, sanitized), normal
weight, 0.9rem, line-height 1.55. The other half is content, so `PLANNING_RULES` ("ASYNC QUESTIONS")
asks claudes for 1–2 short plain sentences of context, then one short question, short option
descriptions, and a card that stands alone without the thread.

**Lists in `renderMarkdownAuto` take their direction from their own text** (`listDirs`). A
`dir="auto"` on `<ul>` never sees the text, because it all sits in `<li dir="auto">` and `dir=auto`
skips descendants with a `dir`. Every list therefore fell back to LTR: a Hebrew list got
left-aligned text with its bullets on the far right edge. This affected Board cards and Ask All
answers too.

Attention: `ProjectState.qopen` (id → open cards) is filled by `loadQuestions`; a row with any
counts in `needsCount` (red tab badge, dock badge) and in its parent's family dot, and the row shows
a red `? N` pill that opens its first question in the strip. The project tab shows `?N`. A new
card from the claude you are looking at opens in the strip. Backend: docs/hub.md "Async questions".

## Banners on the pane

`TerminalPane.svelte`, at the top so they never cover an input box: the closing countdown, and typing
that did not arrive or got no reaction, with **Restart** (no confirmation: the row is already dead to
the user). While a remote desktop drives this Mulpex, a card covers the whole pane instead.
→ [rendering.md](rendering.md)

## Hub panel is Messages only

`HubPanel.svelte` renders **Messages** and nothing else. It used to show **Waiting** and **Locks**
above it, anomaly-only (rendered only when non-empty — no header, no `none` placeholder), and both
were removed at the user's request: neither is something you steer with. Locks release at *turn*
boundaries (`hook.rs::release_my_locks` on Stop), not per tool call, so with a single session in a
project the lock list was always that session's own files — which is why it was already suppressed
at `sessions.length <= 1`, and why it was never worth the panel row. Don't "restore" either
section without asking.

**It is one line** (2026-11-20, at the user's request): `MESSAGES` and a red unread-count pill,
hidden at 0. Tapping it opens the message reader (⌘⇧M). The 8-message feed that used to fill the
panel is gone. The count leaves out muted recipients; the reader does not.

Contention is still visible, in the place you're already looking: the ⏳ on the blocked session's
row in `InstanceList`, which reads `$hub.waiting` directly. So the **backend snapshot still carries
`locks` and `waiting`** (`ipc.ts::HubSnapshot`, `snapshot.rs`) — this was a UI-only removal, and
stripping the fields would break that ⏳.

The sidebar is **`1fr auto`**: the session list gets everything above the one-line hub panel
(was 72/28, and 45/55 before that). The list scrolls only because of `min-height: 0` on the grid
items (`.sidebar > :global(*)` in `App.svelte`): without it a grid item's *auto* minimum lets it
grow past its track and its `overflow-y: auto` never engages.


## ↻ Outdated claudes

A claude started on a build whose hub rules/tools/listener differ from this one (it survived an
update, docs/ptyd.md) shows a small **↻** in its status line (`SessionInfo.outdated`). Hover says
why; a click opens the ⌘⇧R confirm (its own click — it does not also select the row). The confirm
says "start it again fresh" when the claude has never had a prompt (`SessionInfo.worked`). Per row
only, never automatic: restarting loses whatever the claude is doing.

## Context window % in the sidebar

Each claude row shows how full its context window is, under the status word: gray, **yellow from
50 %**, **red from 75 %** (`InstanceList.svelte::ctxLevel`). A muted row stays gray, since mute
drops every attention signal. Shells and failed rows show nothing.

The number is Claude Code's own `context_window.used_percentage`, which it publishes **only** to
a statusline command. So `settings.json` sets `statusLine` to `<helper> statusline`
(`mulpex-core/src/statusline.rs`), which writes it to `ctx/<id>`, and the poll loop carries it in
the snapshot. Counting tokens off the transcript instead would mean guessing the window size
(200 k vs 1 M is not recorded there).

**The catch:** `--settings` outranks the person's own settings, so ours replaces their statusline.
To leave their pane looking the same, the helper finds their own `statusLine.command` (project
`settings.local.json`, then project `settings.json`, then user `settings.json`) and runs it with
the same stdin, printing what it prints (5 s timeout, and an env guard against running itself).

## Codex rows

A row is `claude`, `codex` or `shell` (`SessionInfo.kind`); every label and address goes through `lib/agents.ts` (`rowLabel` → `codex #2`, `addr` → `codex#2`), and codexes share the claude block in the sidebar order. A codex row carries a small `>_` glyph. **⌘⌥T** opens a codex (after `agentStatus` confirms one is installed, else a notice); **⌘⌥S** "Continue in Codex / Continue in Claude" hands the row's work to the other agent in the same row (confirm first). The wake mark comes from `StatusEntry.wake`: 🔔 rang/delivered (fades in 30 s), amber ⚠ unanswered/refused (stays, counts toward the red badges). `promptbox.ts::readPromptBox(…, agent)` has a codex reader keyed on the composer's bold `›`. → [codex.md](codex.md)

## One bad render freezes the page (2026-12-28)

An error thrown in the middle of a Svelte update (`each_key_duplicate`, thrown in production too)
drops the rest of that update. What it had not reached can stay frozen until a reload, however good
the next data is: the sidebar right, the bottom bar on an old row, and **every new claude or
terminal black**, local and remote. The process is fine and even streams; its xterm was built off the
page or not at all.

The way in was ⌘T: `sessions-changed` can arrive before `create_session`'s own answer, and the row was
then added twice. So:
- a row a command returns goes in through `stores.ts::putSession`, never by appending;
- `patchProject`/`addProject` drop repeated ids anyway (`rows.ts`).

`uiErrors.ts` writes every uncaught error to `<mulpex home>/diag/ui-errors.log`, and on a Svelte one
shows a bar with **Reload** (plain DOM: Svelte may be what stopped). Look there first when a pane is
black or part of the window is stale.
