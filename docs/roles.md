# Roles (⌘⇧L)

A **role** is a saved long-lived job of one project (a Deployer, a bug autopilot): a fixed row at the
top of the sidebar, a folder in the repo, and at most one claude or codex on it. It
outlives whoever holds it. Shipped 2026-12-24. Before it, such a job was a sidebar name + a skill +
scripts + memory notes, glued by hand, and closing the claude lost the row, its mail and its workers.

## Files

```
mulpex/roles/<slug>/     in the repo, travels with git
  ROLE.md                the job
  NOTES.md               its current state and lessons
  scripts/               optional
  role.json              { v, name, desc, agent, model, worker_agent, auto_compact } — written only by the app
<mulpex home>/roles/<key>.json    this computer's side: the seat of each role, drafts, parked mail,
                                  the copies the user last saw
$MULPEX_STATE_DIR/roles.json      what the helper knows (`mulpex_core::roles`), rewritten every tick
```

- **No `role.json` = a draft.** The slug is fixed at creation; a rename changes `name` only. A role
  folder that is a link is refused (`RoleStore::dir_of`).
- Claudes write the text, on the user's instruction, never unasked. The holder commits its folder
  and never pushes just for that. `role.json` changes are its to commit too (the turn line says so:
  a holder once left one uncommitted because it "had not touched it").

## The seat: one number forever

`Seat { id, … }` in `src-tauri/src/roles.rs`. **A role keeps its instance number**; Start reuses it
(`spawn_with_parent(Some(id), …)`) and `next_id` stays above every seat. Mail, nested workers, board
cards and written `claude#7`s therefore need no re-mapping.

- **`Core::sessions` stays real processes only.** An empty role is a row only in what the frontend is
  sent (`state/role_ops.rs::with_role_rows`, `SessionInfo.role.held == false`), so statuses, the dock
  badge, the updater's guard and the checkpoint never see one. The frontend must never attach, send
  to or resize it: `TerminalPane` filters it and shows `RoleCard`; `handleMenu` stops the ids in
  `NEEDS_PROCESS`; `focusPane` focuses no terminal.
- **`reap_dead` leaves a seat's children, cards and mail alone.** Mail is then *parked* in the store
  (`park_mail`; the scratch dir dies on a real quit) and put back before the next Start spawns.
- **A role that came with git gets a seat with `known: false`**, and Start asks "may already run on
  another computer" (`role_start` refuses without `anyway`).
- A folder that is missing (another branch): an empty role is hidden, a held one says so on its row.

## Creating one

"Make this a role…" on a row, "New role", or asking a claude in chat: all three end in the same draft
and the same **Create / Ask for changes / Discard**. The texts claudes get are functions at the bottom
of `src-tauri/src/roles.rs`.

- **Converting is two steps on purpose.** The draft step only copies; the old skill, scripts and memory
  notes are touched only after Create, which sends the finish list (fix every reference, re-arm
  watches, delete the old, test, commit those files). So Discard costs nothing.
- A claude holds one role at most. One that already holds a role can still write a draft for another;
  the user then starts it. A claude spawned before the update has no `hub_role`, so the dialog asks for
  a restart first (`outdated`).

## Holding, starting, handing over

- **Hook** (`mulpex_core::roles::holder_line`): one line every turn, and after a compact "read ROLE.md
  and NOTES.md again" (`reread_line`). It is read from `roles.json` live, so a claude becomes a holder
  without a restart.
- **Start / hand over put a short prompt on argv** that points at the files. Short because every word
  there is a `pkill -f` target.
- **Hand over**: `asked` → the holder updates its notes and calls `hub_role handover_ready` → `ready` →
  swapped once its turn ends (`advance_handover`, `replace_with_agent`). "Swap now" skips the wait.
  **An unread hand over request is taken back on a swap, a cancel and a Start** (`drop_handover_mail`):
  left in the inbox, the *fresh* claude read it and tried to hand over the job it had just been given.
- Settings: agent, model (`--model` / `-m`, every launch of the row), worker agent (the default for its
  `hub_spawn`), auto-compact (the row's menu writes it to the role). A new agent or model counts from
  the next start.
- The row's name is locked to the role's; role rows are always top level.

## Changes and Undo

The store keeps the text the user last saw. The Roles tab shows the difference with **OK** (seen) and
**Undo** (per file; the holder is told to re-read). `NOTES.md` changes all the time, so it is in the
diff but does not light the dot. Text files under the caps in `roles.rs` only; others say "changed".

## Hub

- `hub_role` (`list`, `submit`, `handover_ready`) only forwards; the app decides.
- `hub_send` to an empty role, by number or name, is kept and the reply says it waits for the user.
  Nothing starts by itself. `to: "all"` skips empty roles.
- ⌘⇧D Ask All Claudes has **⚑ Only roles**: picks exactly the holders.

## Frontend

`lib/roles.ts` mirrors the backend on `roles-changed`. That event also fires when who holds a role or
its waiting mail changed (`RoleStore::note_marks`), not only when a file did; without it the tab kept
saying "claude #1 is on it" after a close. In `RolesTab.svelte` the effect that reads a role runs `read`
under `untrack`: it looks at `detail` and then sets it, and tracked it re-read the role forever.

The phone shows roles on top with Start and the same second-computer question
([remote-control.md](remote-control.md)); on a remote host's tab everything works
([remote-hosts.md](remote-hosts.md)).
