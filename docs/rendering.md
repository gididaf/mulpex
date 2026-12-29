# Terminal rendering: geometry and RTL

Two invariants about how xterm.js is fed. Both are permanent-damage classes — get either wrong and
the pane is wrong for the rest of the session. Read this before touching `terminals.ts`,
`TerminalView.svelte`, `TerminalPane.svelte`, `styles.css`, or any spawn/resize path in
`pty.rs`/`state.rs`.

Back to [CLAUDE.md](../CLAUDE.md).

## One geometry, or the pane is corrupted forever

**An xterm must never be fed bytes that were rendered for a different size.** Not "should not" —
the damage is permanent, and it is why the last few rows of a pane could sit showing stale content
indefinitely.

Claude Code (v2.1.226+) draws on the **alternate screen** and repaints it **differentially**: a
frame is `ESC[H`, then runs of `ESC[<n>B` to *skip* rows it believes are already correct, and
writes only the rows that changed. Measured on a real capture at 204x55 — 146 `ESC[H`, 123
`ESC[48B`, and in 20 KB of repaint exactly one `ESC[2J` and thirteen `ESC[K`. It essentially never
erases. So a row the emulator holds wrong is never rewritten, because claude is not going to write
there again — and for a row it thinks is *blank* that is forever.

Mulpex had two sizes for one session. The backend spawned every PTY at `DEFAULT_COLS`x`DEFAULT_ROWS`
(120x32), while the frontend built the xterm with `new Terminal({…})` — i.e. at **xterm's own 80x24
default** — and `attach_session` then flushed everything the PTY had already printed into it.
`refit()` corrected both afterwards, which is far too late: at launch the PTYs have been running
since before the window painted, so the flush *is* claude's entire startup paint, and `refit`
early-returns (`if (!active) return`) until the first `focus()`, which `bootstrapProject` only
reaches after every `TerminalView` has mounted and attached.

**Too few rows/cols is the destructive direction**, and that is the part worth remembering: content
scrolls off the top or hard-wraps, and what scrolled away can never be repainted. Measured, real
`claude` on a PTY replayed through this exact xterm build (`scratchpad/harness2.py` + `replay2.mjs`):
a stream rendered for 120x32 fed to an **80x24** emulator and then resized keeps its debris to the
end of the session — a leftover box rule struck through `⏺─I'll─look─at─…`, `| Ctx Used: 3.0%` with
its `Model:` gone, the input box's own border missing, welcome-banner fragments stranded in rows
1-5. The **same stream** into an emulator that was 120x32 all along is byte-identical to tmux's
render of it.

The fix is therefore not "resize sooner" but **one geometry both sides always agree on**:

- `Workspace::geometry` is the single (cols, rows) every PTY in every project runs at. Every spawn
  path uses it — restore, ⌘T, `hub_spawn`, ⌘⇧T — so a session created now matches the xterm about
  to be built for it.
- `bootstrap()` reports it (`WorkspaceInfo::cols/rows`) and `App.svelte` applies it with
  `terminals.setGeometry()` **before any `TerminalView` mounts**. `create()` then builds each
  Terminal at `this.cols/this.rows`, never at the 80x24 default.
- Resize is **workspace-wide**, not per project: `resize_terminals(cols, rows)` (was
  `resize_session(handle, …)`, one call per handle). A project the frontend has no xterms for yet
  was otherwise left at the stale size and would spawn its next session there, handing the frontend
  a PTY of a shape its terminal never had.

**A resize while the two agree is fully self-healing** — claude repaints everything on SIGWINCH.
Measured by replaying with the emulator's resize deliberately skewed ±200 and +2000 bytes from the
PTY's: the final screen is identical to the unskewed one in every case. That is what makes the
small async gap inside `refit()` (xterm resizes synchronously, the PTY over IPC) harmless, and it
is why *attach time* is the only moment that has to be exact.

Pinned by `a_session_spawns_at_the_geometry_the_frontend_will_build_its_xterm_at`, which reads the
size off a live PTY (a real shell, so it cannot pass vacuously) and was confirmed to fail —
`left: (120, 32) right: (100, 40)` — with the spawn reverted to the fixed default. `TEST_GEOMETRY`
is deliberately not the DEFAULT pair, so the assertion cannot pass by reading the default back.

Diagnosis note, because every cheap step here was misleading: the same byte stream replayed through
xterm.js at the *right* size matches tmux exactly, and a plain replay of a captured session shows
nothing wrong. The bug is invisible unless the replay reproduces the *size history*, so the harness
has to record the PTY's resize offsets alongside the bytes and apply them at the identical point.

## Light panes (2026-12-29)

Until this date every row of every open project had an xterm, drawing away while hidden. A host with
~400 rows spent about six cores and 5 GB on that.

- **Every row has a container** (`TerminalPane`, stacked, keyed `(handle,id)`), but only the last
  `LIVE_PANES` (8) shown have an xterm, local and remote rows together (`terminals.ts::show`/`drop`).
- **Dropping a local pane** serializes it (`paneSnapshot.ts`) at an exact stream offset and hands that
  to the backend, which has every byte since in the ring. Showing it paints the one, then the other
  (`pty.rs::compose`). It opens at the bottom.
- **A row never shown** has no xterm at all: its sink is `Dormant` and buffers nothing.
- **The cut is safe** (`StreamCut`): an offset never falls inside an escape sequence or a UTF-8
  character; it is where the unfinished one starts.
- **`pane-refresh`**: when half a ring has gone by since a dormant pane's screen was kept, the backend
  asks for it again. The frontend catches up an xterm that is never in the page (a *warm* one),
  serializes it and lets it go. Too late → what the ring has, then a redraw.
- **Reading a row without an xterm** (is its prompt empty?) uses the same warm xterm, so `promptBox`,
  `screenText` and `appCursorKeys` are async. Check the row again after the await, and type inside
  `typing.ts::inOrder`, or two callers glue their texts together.
- **A program that asks its terminal something** (`ESC[6n`, DA, `OSC 11;?`; codex waits for these at
  start) has nobody to answer while dormant: `asks_terminal` asks for a warm pane at once. The `q`
  frame says from where in the stream an xterm may answer, so a replayed question is not answered
  twice. A remote mirror never answers; its host does.
- **While a remote desktop drives this Mulpex** no local pane has an xterm (`setLock`); the window
  shows who has it and **Take back**.

**Off screen means moved off, not only hidden** (`TerminalView.svelte` `.away`): xterm stops drawing
when an IntersectionObserver says it can't be seen, which `visibility: hidden` alone does not tell it.
Never `display: none`: it loses the size and the scroll position.

**xterm redraws every row for the selection on every scrolled line**, with nothing selected and for a
hidden pane too (`SelectionService` → `handleSelectionChanged` → `renderRows`, 5.5.0). So a hidden
pane was drawn anyway, and the shown one twice. `quietSelection` skips it when nothing is, or was,
selected. Check it again after an xterm upgrade.

**Our own serializer**, not `@xterm/addon-serialize`: that one loses bold after dim, links, the hidden
cursor, the scroll region, the saved cursor and the mouse encoding. `paneSnapshot.test.mjs` compares
drop/rebuild cycles with an always-live xterm cell by cell; `PANE_STREAM=file PANE_SIZE=120x40 npm test`
does it for a recorded stream.

**Geometry** stays central: a `ResizeObserver` on the pane fits the visible terminal, then applies the
same `cols/rows` to every live local xterm and every PTY (`resize_terminals`, workspace-wide). A pane
still catching up is sized by its own stream first (`caughtUp`).

**Links a program prints** (OSC 8) open through `linkHandler` → `openUrl`, http/https only. xterm's own
handler calls `window.confirm`, which a Tauri page does not have.

## Typing that gets no reaction (2026-12-29)

A pane could show its transcript and ignore the keyboard, with no sign of why. Now every batch of keys
has an outcome (`typing.ts::sendBytes`, the only way to send any):

| What is seen | What happens |
| --- | --- |
| Nobody received it (row gone, daemon dead) | The pane says so. |
| A remote host does not answer for 5 s | "may not have arrived", and the link is dialled again. Keys are never sent twice. |
| The host answered, but its output stays ahead of the mirror for 3 s | Frozen picture: subscribe again; still behind → reconnect (`typingWatch.ts`). |
| It arrived, and the agent prints nothing | `SessionInfo.stuck`, a banner with **Restart**, here, on a driving Mac and on the phone. |

The last one is judged where the PTY is (`src-tauri/src/typing.rs`): no output 4 s after **text** (not
Enter or arrows, which an idle prompt may rightly ignore) → make the program redraw. No output even then:
`frozen`. It redraws, and its prompt is on screen: `ignoring`. The daemon's queue for the row is full:
`not-reading`. Agents only, since a shell may hide typing on purpose. Any output takes it back. Nothing
restarts by itself.

Each verdict leaves a report in `<home>/diag/input/` (newest 20): offsets, last output, process state,
never what was typed. **The original cause is not proven**; the next report should name it.

`scripts/test-typing.sh` freezes a real claude, the host app, and kills the daemon.

## RTL (Hebrew/Arabic) — three separate fixes, all load-bearing

Terminals use xterm's **DOM renderer**. The WebGL addon was removed for this fix and **must not
come back for speed** — it draws one glyph quad per cell, so column *n* always gets character *n* and
RTL text renders mirrored (Hebrew read backwards). The DOM renderer emits each styled run as a
`<span>` of real text and the **browser's own BiDi engine** reorders it for free. Measured, same
frame through the app's xterm 5.5.0 in headless Chrome: DOM → `שלום זאת בדיקה`, WebGL →
`הקידב תאז םולש` (the reported bug, reproduced). xterm has **no BiDi of its own** (`grep -c
"bidi\|rtl"` on `lib/xterm.js` is 0), so the browser is the only implementation available, and
`direction: rtl` flips the box-drawing borders and is unusable. Dropping the addon also
deleted the GL-context juggling (attach-on-focus / dispose-on-blur, since browsers cap live
contexts) and cut ~100 kB from the JS bundle.

**That alone only fixed the letters.** Words still ran left-to-right, because xterm's DOM renderer
injects `.xterm-rows span { display: inline-block }` — and an inline-block is an **atomic** inline
box, which the BiDi algorithm treats as one opaque object. It can reorder text *inside* a span but
never *across* spans, and Claude Code colors words individually (`<span>Opus</span><span>
</span><span>5</span>…`), so a Hebrew sentence became one span per word: letters right, words
mirrored-wrong. `src/styles.css` overrides it with `display: inline !important` (`!important` is
required — the injected rule is more specific and lands in `<head>` later). Measured on a 7-span
row: `inline-block` → first word leftmost; `inline` → whole run mirrored, correct. `inline` rather
than `display: contents` on purpose — the span keeps its box, so background colors, the block
cursor and wide-char widths still paint (CJK/emoji x-positions verified byte-identical).

**And that only fixed the words.** The *sentence* was still wrong whenever Hebrew and Latin shared
a line, which for this user is most of them — every question, log line and status carries an English
identifier. A row is a block box with the default `direction: ltr`, i.e. an **LTR paragraph**, so
BiDi lays its runs out left-to-right in logical order: each Hebrew run internally perfect, the runs
themselves in the wrong half of the line. Measured on a real `AskUserQuestion` picker,
`הכרטיס של גישת התמיכה ל-VM עדיין מסומן PAUSED מ-7 בספטמבר — …?` came out as
`[הכרטיס…ל][-VM][עדיין מסומן][PAUSED][מ-7 בספטמבר][?]` left to right — read from the right edge,
the sentence runs backwards a phrase at a time, which is harder to read than mirrored letters ever
was. `src/styles.css` fixes it with **`unicode-bidi: plaintext` on `.xterm-rows > div`**, which
takes each row's base direction from its first strong character.

Two things about that rule. It must land on **the row divs, not `.xterm-rows`** — the bidi
paragraphs are the rows, so the container form is a silent no-op (this doc claimed for a while that
`plaintext` "changes nothing"; that was the container form being measured). And it is deliberately
a no-op for everything else: a Latin-first row, and a `────` rule with no strong character at all,
render byte-identically. The accepted cost is that a Hebrew-first row is a real RTL paragraph, so
its `❯ 1.` marker, `│` gutter and indentation sit on the right — correct RTL typography, but Claude
Code's mixed lists then carry markers on both sides.

**Do not "fix" this from the emitting side with bidi isolates.** `U+2068`/`U+2069` reorder
correctly but occupy **a full cell each** in xterm (`getWidth() === 1`, measured), invisible but
column-eating, so every box border on the line shifts. LRM/RLM are zero-width and cannot help —
paragraph direction comes from CSS, not from the byte stream.

How this was found, for the next RTL bug: a Python `pty.fork()` harness drove a real `claude`,
typed the sentence keystroke-by-keystroke and captured the raw bytes; those bytes were replayed
into the app's own xterm in headless Chrome, and **each character's x-position was measured** with
`Range.getBoundingClientRect` rather than eyeballed — reading Hebrew out of a screenshot is
useless here, because transcribing it silently re-applies BiDi and hides which end is which.

Residual limit: the caret is still column-based, so it can sit visually off inside an RTL run.

## One stylesheet for all terminals (2026-12-28)

xterm's DOM renderer gives every terminal two `<style>` elements, ~100 rules, identical but for a
class naming the terminal. WebKit re-reads every rule on the page each time one is added, so the cost
is the square of the number of terminals. Measured (production bundle, Playwright WebKit on the Mac, time to
the first usable frame): 300 local rows 60 s, 300 remote rows 24 s, 5 rows 0.2 s.

`xtermStyles.ts::openShared` keeps the first terminal's rules, aimed at `.xterm`, and makes every
later terminal's `<style>` with a type that is not CSS: 300 local rows open in 1.2 s. Removing the
elements right after `open` instead still cost 13 s, since each one had already been read.

It holds only while all terminals share one theme, font and cursor width, and never change them. The
rules keep their specificity and still come after `styles.css`, whose RTL rules win by `!important`
as before; screenshots of colours, dim, inverse, Hebrew, selection and cursor were pixel-identical.
