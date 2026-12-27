# ⌘⇧E Explain

The user works in Hebrew and is not always following the technical detail. **⌘⇧E opens the side
panel's Explain tab: a chat about the focused claude's conversation**, like `/btw`, always answered
in simple Hebrew. Ask anything; the context is the whole conversation, and follow-ups continue the
thread.

## History: why the last three designs went

- **Explain Selection** (2026-10-08 → 2026-11-30): select the part you don't understand, press ⌘⇧E,
  and the fork explained that selection; follow-ups came after. The user asked to drop the
  selection step: they wanted to just ask whatever they like, with follow-ups, like `/btw` in
  Hebrew. Everything below the prompt (the fork, streaming, follow-ups resuming the fork, deleting
  it) is unchanged; only the first prompt (`explain_prompt.md`) carries a question instead of a
  selection, and the `explain_start` command's argument is `question` (a new wire fingerprint, so
  remote hosts update first).
- **The Explainer** (until 2026-09-28): a third column that summarized every turn through a
  headless Sonnet side conversation fed by the hooks. Gone; [verification-log.md](verification-log.md)
  keeps what was measured about it.
- **`/explain`** (2026-09-28 → 2026-10-08): a plugin skill, typed by ⌘⇧E, that made the claude explain
  "my last response" in four fixed one-line parts. It did not help. "Last response" was often a
  monitor tick or a hub wake rather than the long answer the user meant, and four one-liners were too thin
  for a dense reply. The user asked for something they could *aim*. The skill is deleted, and
  `state_dir::write_state_dir` removes `plugin/skills/explain/` from scratch dirs older builds wrote, or a
  claude would keep offering `/explain`. `promptbox.ts` stayed: ⌘K and Remote Control still read the
  input box with it.

## How it works

⌘⇧E → `App.svelte::showExplain` (shows the tab, focuses its box via `explainFocus`) → the user's
first question (plus any quotes) → `lib/explain.ts::askExplain` → `explain_start` → `src-tauri/src/explain.rs`. Until a
turn has finished (`state: done`), the next question forks again rather than following up: the
fork's uuid is only known once its child reports it.

- **A hidden fork, not a typed command.** `claude -p --model sonnet --resume <uuid> --fork-session
  --tools "" --setting-sources "" --strict-mcp-config`, in the project dir, with the env scrubbed the
  way ⌘⌥S does it ([codex.md](codex.md)). The question goes in the prompt (`explain_prompt.md`).
  Nothing is typed into the claude, so it works mid-turn and over an open question, and the
  conversation stays clean.
- **Streams.** `--output-format stream-json --verbose --include-partial-messages`; each `text_delta`
  becomes an `explain-progress {handle, id, reqId, kind: delta|done|error, text}` event. The
  frontend's `reqId` drops late events from a replaced request. **A resumed fork prints a stale
  `result` line first** (the old conversation's, `num_turns: 0`), so only the last one counts.
- **A child that never started is retried** (3 times, 3 s apart): an error exit with no JSON line
  at all. Measured 2026-12-08: old claudes on a VM kept re-running Claude Code's self-update, and
  while `claude.exe` was being replaced the user's Python launcher died with `PermissionError`. A
  CLI that did start always prints JSON first, even on failure (measured: an unknown `--resume`
  id prints a `result` line), so a real error is never asked twice. A kill (cancel, watchdog) is
  never retried. `handoff_doc::failure_reason` reports a Python traceback's last line, not its
  `Traceback (most recent call last):` header.
- **Gated on the transcript file**, not `worked`: `Core::explain_target` checks
  `saves::transcript_path(dir, session_id).is_file()`. A conversation opened with an in-TUI
  `/resume` has its whole history on disk before anyone prompts it, while `worked` only turns on at
  the first prompt. Gating on `worked` was the first build's bug: "Nothing to explain yet" over a
  full resumed conversation.
- **Claudes and codexes only.** On a terminal the tab says so; no question box.

## Follow-ups resume the fork; they do not re-fork

Measured on a 233 k-token conversation (2026-10-08):

| | cache read | cache written | cost | time |
| --- | --- | --- | --- | --- |
| first ⌘⇧E | 0 | 233 k | $0.92–0.95 | 12–22 s |
| follow-up as a **re-fork**, exchange carried in a longer prompt | 8 k | 226 k | $0.91 | 15 s |
| follow-up as **`--resume <fork>`** | 467 k | 1.5 k | $0.12 | 7 s |

The prompt cache is consulted at the end of the previous request, and a re-fork's last message is
never that, so it pays the whole conversation again. So the first ask **keeps** its fork's
transcript (no `--no-session-persistence`), its uuid is taken from the child's `system/init` line
(`init_session`; it equals the `.jsonl` name, measured), and a follow-up runs `--resume <fork>`
with only the question in its prompt.

**Mulpex deletes that fork itself** (`explain::discard`). Without that, every chat would leave a
conversation in the project's `claude --resume` list. Deleted on: Clear, a re-fork on the same
instance (a question asked before any turn finished), instance exit, project close (`dropExplains` → `explain_close`), and app teardown
(`discard_all`, in `lib.rs::teardown`). The fork slot carries the request id that created it, so a
replaced request's late `init` line is deleted instead of recorded (`note_fork`). A crash can leave
one stray fork. That is the known residue.

## Quotes (2026-12-22)

⌘⇧E with text selected quotes it in the next question, so the user can point at the part they mean.
Unlike Explain Selection (above), the selection is optional and nothing is asked until they send.

- **From the claude's pane or from the chat itself** (answers, sent questions, a card's prompt).
  `App.svelte::showExplain` takes both selections before the tab or the focus moves. The chat's
  wins; the pane's is cleared either way, or a stale one would be quoted by the next press.
- **Quotes stack**, per instance (`explainQuotes`, memory only), each with a ✕, shown as 3 lines
  that a click expands. Clear keeps them, like the draft. Sent quotes stay on the turn.
- **Quotes alone can be sent**: that asks to explain them.
- **Composed in the frontend** (`lib/explainQuote.ts`, tested) into the one `question` string, as
  `<quote from="…">` blocks, so no command changed and remote hosts need no update.
  `cleanQuote` takes off claude's 2-column margin.
- **No `-webkit-line-clamp`**: in WebKit a clamped element's `scrollHeight` equals its
  `clientHeight` (measured), so "is it cut off?" always said no. A `max-height` works.

## Send to claude (2026-12-03)

The chat can hand a prompt to the real claude. The user asked for it after Explain told them "I
can't make changes here, go type 'yes, add it' in the main conversation".

- **Explain drafts it, the user sends it.** When the user's message is a decision or a request
  ("כן תוסיף"), the prompt (`explain_prompt.md`, and the follow-up wrapper) has the fork end its
  Hebrew answer with one ` ```for-claude ` block: an English, first-person, self-contained prompt.
  Plain questions get none (measured on Sonnet with both kinds of message). `lib/explainSplit.ts`
  cuts the block off the answer (hidden while it streams in, half-typed fences included) and the
  panel shows it as a card: editable, with a **שלח ל־claude#N** button. Nothing is sent without
  that click.
- **Typed like a phone message.** `App.svelte::promptBlocked` + `typePrompt` are the checks and
  the one-write bracketed paste + Enter Remote Control uses (`remoteType` now calls them): refused,
  with the reason on the card, onto a draft, into an open dialog, or with no prompt on screen. A
  **busy** claude is fine — Claude Code queues what is typed while it works.
- **Over 900 bytes it goes through a file**: `explain_prompt_line` writes it to
  `<mulpex home>/explain/<uuid>.md` (0600) and the typed line names it, as Remote Control does —
  typing truncated at ~1 KB once (root CLAUDE.md). Checked before the file is written and again
  right before typing.
- **After Send** the card reads ✓ נשלח and is read-only; focus stays in the panel. Editing a
  refused card clears its reason. Claudes and codexes alike.
- The address in Hebrew text is wrapped in `<bdi>`: without it "ל-claude#7" renders as
  "claude#7-ל" (seen in headless Chrome).

## The panel (`ExplainTab.svelte`)

- **A tab of the side panel** ([frontend.md](frontend.md)), since 2026-10-13. It was an overlay so
  that opening it would never resize a PTY; the side panel is one global column now, so that reason
  is gone. ⌘⇧E shows this tab and focuses the question box; a click on the tab does not move focus.
- **Per instance, memory only.** Kept while you switch tabs or instances (unsent drafts too, per
  instance); gone on quit, instance or project close. **Clear** discards the thread and deletes the
  fork.
- **Esc inside the tab hands focus back to the terminal** and discards nothing. In the terminal,
  Esc belongs to claude.
- **Markdown via `marked`, sanitized with `dompurify`** (`lib/markdown.ts`). The answer can quote
  anything the conversation held, and this webview can invoke Tauri commands. Links and images are
  dropped and their text kept: a link click would navigate the app's only window away.
- **Hard `dir="rtl"` on the body**, not `auto`. A line that opens with an English term
  (`**CRDT**: …`) must still read right-to-left. Inline `code` is `unicode-bidi: isolate` so an
  English snippet doesn't reorder the Hebrew around it. Unlike the terminal, the prompt *allows* a
  key English term with a short explanation, which the user asked for. The panel is HTML, so the
  terminal's first-strong-character row rule ([rendering.md](rendering.md)) does not apply.

**Codex rows:** the fork is `codex exec fork <id> --json` (kept, so follow-ups `codex exec resume <fork>`), removed with `codex delete --force <fork>`. Codex emits no text deltas, so the panel gets the answer in one piece. → [codex.md](codex.md)
