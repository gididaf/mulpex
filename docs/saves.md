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
- **Instant, no confirm, the claude keeps running.** The copy is cut back to its last complete line
  (the claude may be mid-write; a half line would break `--resume`) and lands by temp + rename.
- **A second ⌘S overwrites the same files** — they are named by the conversation id.
- **Named after the row's sidebar name** at that moment (`claude#N` if unnamed).
- **Claudes only.** A codex keeps its rollouts elsewhere; ⌘S on one says it isn't supported yet.
  A terminal has no conversation.
- **Never committed:** the folder holds its own `.gitignore` (`*`), so git never lists it and the
  repo's `.gitignore` is untouched. A transcript holds everything the claude read or was told —
  secrets included — and can be tens of MB. So a save exists only on the machine that made it.

## The ⌘L list

- Every `<uuid>.jsonl` in `mulpex/sessions/`, newest save first. A copy without its `.json` still
  lists, described from the copy itself.
- **Each row:** the name; under it **the first prompt the user typed** (what the session was
  started for); then date · size · git branch. A name of 3–4 words said too little once there were
  many saves — the first prompt is the best free clue.
- **The pane beside the list** shows where the selected session stopped: the last typed prompt and
  the start of the claude's reply after it (Markdown, `renderMarkdownAuto`).
- "Typed" means `type: "user"` with `origin.kind: "human"` (measured, claude 2.1.332), not
  `isMeta`, not a sidechain, not a tool result, not text opening with `<` (task notifications,
  slash-command expansions). Older transcripts have no `origin`; then a plain string counts. The
  preview is computed at save time and stored in the `.json`.
- Search filters on name, prompts and branch. 🗑 deletes the copy, its folder and its `.json` after
  a confirm; Claude Code's own copy is not touched.
- Texts mix Hebrew and English, so each takes its own direction (`dir="auto"`); the chrome is LTR.
- **The preview pane needs `white-space: normal`** on the reply: without it the reply did not wrap
  (measured in the Linux webview; the cause upstream was not found).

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
