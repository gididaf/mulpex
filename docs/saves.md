# Save / Load sessions

**⌘S copies a claude's conversation into the repo; ⌘L continues it.** Nothing is summarized,
nothing stops, nothing is committed. Code: `src-tauri/src/saves.rs`, `LoadDialog.svelte`.

## Why (2026-11-30)

Claude Code deletes old conversations (`cleanupPeriodDays`), and its own `/resume` list is per
machine and easy to lose things in. The user wanted a session they can come back to, as it was.

Until then ⌘S was something else: three hidden Opus runs (write / memoryless check / fix) turned
the conversation into a Hebrew handoff doc in `mulpex/saves/`, the claude was stopped and its row
locked, and ⌘L started a fresh claude from the doc (~2.5 min, $2–4 a save). ⌘L also had a
**Guides** tab (pointers to recurring-incident runbooks, `mulpex/guides/`) and File ▸ **Import
Docs** sorted a repo's `.md` files into saves and guides. The user found it heavy and asked for the
plain version; Guides and Import Docs were deleted with it. The doc writer survives only for ⌘⌥S
Continue in Codex / Claude (`handoff_doc.rs`, [codex.md](codex.md)), and so do the row hold
(`Core::begin_save`), `SaveOverlay` and `save-links.tsv`. Old `mulpex/saves/*.md` files stay in
repos untouched; ⌘L no longer lists them.

## Save (⌘S, right-click ▸ Save, the palette)

- **Copies** `<uuid>.jsonl` and its sidecar folder `<uuid>/` (subagent transcripts, large tool
  results) from Claude Code's project folder (`agent_transcript::claude_path`) to
  `<git top-level>/mulpex/sessions/`, plus `<uuid>.json` with what ⌘L shows.
- **A popup first** (`SaveDialog.svelte`, since 2026-12-22): as it opens, Sonnet reads the
  conversation and answers with a **name**, a 1–2 sentence **Hebrew description**, whether the session
  is **IN PROGRESS**, and if so one Hebrew line on **what it waits for / what comes next**
  (`saves::describe`). The user edits nothing: Enter saves, Esc cancels. The name **renames the row
  too** (user-owned, like ⌘R), even one the user named. (From 2026-12-03 until then: a name box with
  an optional ✨ Suggest.)
- **Closing the popup while it thinks kills the child** (`cancel_describe` with the popup's `reqId`
  → an `AtomicBool` that `headless::run_child_cancellable` checks every 250 ms). Enter does nothing
  until the answer is there.
- **It failed** (offline, usage limit, 90 s timeout — kept under a remote host's 120 s RPC limit):
  the reason, with Retry, or **Save anyway** under the row's current name. A conversation saved
  before then **keeps its earlier description and status**, so a network error can't drop an IN
  PROGRESS mark.
- **IN PROGRESS** = work was started and clearly has to be resumed: blocked, waiting for a person or
  an outside event, planned but not built, unchecked by the user, or stopped in the middle. Finished
  work with optional ideas at the end is not; unsure = not. Another ⌘S changes it,
  or D in the ⌘T offer (below).
- **Saving again** shows Sonnet the current name (the row's, else the earlier save's) and asks it to
  keep it while it fits. Description and status are written anew.
- **What Sonnet reads** is a digest, not a fork (the user's choice: cheap and fast): every typed
  prompt (≤2 000 chars) and every reply's text (≤1 200), no tool calls or results; the **last reply
  keeps its final 6 000**, because its end is where "waiting for your OK" is; a long conversation
  keeps its first 20 k and last 60 k characters (`saves::digest`). `claude -p --model sonnet --tools
  ""`, no session saved. Always Sonnet, a local coder's conversation too (user's choice). 3–4 s.
- **The name follows the language the user typed**, and the prompt says so against the description's
  Hebrew: without that, one run named an English session "Another World port לדפדפן".
- **The copy itself is instant and the claude keeps running.** It is cut back to its last complete
  line (the claude may be mid-write; a half line would break `--resume`) and lands by temp + rename.
- **A second ⌘S overwrites the same files** — they are named by the conversation id.
- **Named after the row's sidebar name** at that moment — which the popup just set.
- **Claudes only.** A codex keeps its rollouts elsewhere; ⌘S on one says it isn't supported yet.
  A terminal has no conversation.
- **Never committed:** the folder holds its own `.gitignore` (`*`), so git never lists it and the
  repo's `.gitignore` is untouched. A transcript holds everything the claude read or was told —
  secrets included — and can be tens of MB. So a save exists only on the machine that made it.

## The ⌘L list

- Every `<uuid>.jsonl` in `mulpex/sessions/`: **IN PROGRESS first, under its own header, then
  "Other"**, newest save first in each. "Other", not "Done": a save from before 2026-12-22 has no
  known status. With nothing in progress there are no headers. A copy without its `.json` still
  lists, described from the copy itself.
- **Each row:** the name and its IN PROGRESS badge; under it the **Hebrew description** (an old save:
  the first prompt the user typed); then date · size · git branch.
- **The pane beside the list:** the whole description, what it waits for, the first prompt, and where
  it stopped — the last typed prompt and the start of the reply after it (Markdown,
  `renderMarkdownAuto`).
- "Typed" means `type: "user"` with `origin.kind: "human"` (measured, claude 2.1.332), not
  `isMeta`, not a sidechain, not a tool result, not text opening with `<` (task notifications,
  slash-command expansions). Older transcripts have no `origin`; then a plain string counts. The
  preview is computed at save time and stored in the `.json`.
- Search filters on name, description, waiting line, prompts and branch. 🗑 deletes the copy, its folder and its `.json` after
  a confirm; Claude Code's own copy is not touched.
- Texts mix Hebrew and English, so each takes its own direction (`dir="auto"`); the chrome is LTR. The
  description and waiting line are always Hebrew, so they are `dir="rtl"` — and must not be
  `unicode-bidi: plaintext`, which flips one that opens with an English word.
- **The preview pane needs `white-space: normal`** on the reply: without it the reply did not wrap
  (measured in the Linux webview; the cause upstream was not found).

## ⌘T offers unfinished work (since 2026-12-22)

- Any **new claude the user asks for** (⌘T, the menu, the sidebar's right-click, the palette) first
  checks the project's saves (`App.svelte::newClaude`). If one is IN PROGRESS **and not open in a
  row**, `NewClaudeDialog.svelte` opens; otherwise the claude starts at once, as before. A codex, a
  local coder, a terminal, `hub_spawn` and the phone never ask.
- **Keyboard only by design:** "New claude" is selected first, so ⌘T Enter (or ⌘T ⌘T) is a new
  claude; ↑↓/Tab + Enter or 1–9 continue a session; Esc does nothing at all. Pointer hover counts
  only when the mouse really moved, or the popup opening under it would change what Enter does.
- **D marks the selected session done** (`set_save_in_progress`), D again undoes it while the popup is
  open. Without it, work finished after its last ⌘S would be offered on every ⌘T. It stays in ⌘L under
  "Other". Read by `e.code`, so it works on the Hebrew layout.
- The saves can't be read, or a remote host doesn't answer within 2 s → a new claude, no popup.

## The disk icon on a row (since 2026-12-23)

- A claude or local coder whose conversation has a save shows a **disk** in the sidebar: gray while the
  save is up to date, **amber with a dot** once the conversation moved on, so you know to ⌘S again. A
  click opens the ⌘S popup; hover says when it was saved. Any save counts (IN PROGRESS or done); no
  save, or one deleted in ⌘L, no icon. A muted row's is dimmed with the row. Not on the phone.
- **Changed = a new turn after the saved bytes** (`saves::mark`): a typed prompt, or any reply or tool
  call of the model — so hub mail and background work count, and so does the end of an answer that was
  still being written when it was saved.
- **Not file growth:** resuming and closing append bookkeeping lines (measured: `cost-state`,
  `last-prompt`, `queue-operation`), which would turn every loaded session amber at once. Subagent
  lines, `<synthetic>` replies, a compact's summary and slash commands don't count either.
- The copy is a prefix of the transcript, so the check starts at the save's `size` and reads only what
  was added since the last look; it stops at the first turn. It runs on its own thread
  (`saves::watch_marks`, 1 s), with no file read under the workspace lock — the first look can be
  tens of MB. Nothing is stored, so it is right again after any restart.

## Load (Enter)

- **Already open in a row** (`session_id` matches) → that row comes to the front; two claudes on
  one transcript would corrupt it. The list marks it "open as claude#N".
- Otherwise `saves::restore` puts the copy back where Claude Code looks — **only when this machine's
  copy is missing or shorter** (a transcript only grows, so a conversation that moved on since its
  save is never rolled back) — and `Core::spawn_instance_resuming` opens a new row with
  `--resume <uuid>`, named after the save (user-owned, like a ⌘R name), marked `worked` +
  `restored` like a startup restore.
- Measured end to end (2026-11-30, a real claude in a hidden dev app): saved, closed, Claude
  Code's `.jsonl` deleted by hand, ⌘L ▸ Enter → the conversation came back and answered a question
  only it knew; a second Enter focused the open row.
- Ids come from the webview, so `saves.rs` accepts only the 36-char uuid shape before using one in
  a path.
