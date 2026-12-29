# Frontend (Svelte + xterm.js)

Root rules: [../CLAUDE.md](../CLAUDE.md). Two things here are permanent-damage classes, so read the
doc *before* the code:

- **Never reintroduce the WebGL renderer**, and don't touch either RTL rule in `styles.css` —
  `display: inline !important` on `.xterm-rows span` (words) or `unicode-bidi: plaintext` on
  `.xterm-rows > div` (sentences). Any of the three silently breaks Hebrew, and they fix *different*
  layers, so the pane can look half-right. The `plaintext` rule must stay on the row divs; on
  `.xterm-rows` it does nothing. → [../docs/rendering.md](../docs/rendering.md)
- **An xterm must never be built at a size that disagrees with its PTY.** `terminals.setGeometry()`
  runs before any `TerminalView` mounts, and resize is workspace-wide. Debris from a mismatch is
  permanent. → [../docs/rendering.md](../docs/rendering.md)

Everything else about this directory — dropped paths (bracketed paste, and why the trailing space is
*inside* the markers), the sidebar's claudes-then-terminals split and its right-click menu, mute
ordering, drag-to-reorder clamping, the tab badges (two counts, plus ▤ for pending Board column proposals), the dock badge and notifications, and why
the hub panel is Messages-only, and the always-shown side panel (Board ⌘⇧B with the questions strip, ⌘⇧A · Docs ⌘⇧F · Roles ⌘⇧L · Pins ⌘⇧P · Explain ⌘⇧E) — is in
[../docs/frontend.md](../docs/frontend.md).

**An empty role is a sidebar row with no process** (`SessionInfo.role.held === false`): never attach,
send to, resize or count it as running. → [../docs/roles.md](../docs/roles.md)

**`DocsTab.svelte` must stay mounted, its iframes never reordered**: a moved or remounted iframe
reloads and loses an unsaved edit. → [../docs/docs-sheets.md](../docs/docs-sheets.md)

**A local pane's channel carries control frames too** (`terminals.ts::stream`): a message
starting with `{` is `snap`/`r`/… from `pty.rs::compose`, rebuilding a pane from its kept
screen and the ring. `StreamCut` must stay at the stream offset. → [../docs/ptyd.md](../docs/ptyd.md)

**Linux** has no native menu: `components/MenuBar.svelte` draws one in the window and
`lib/linuxKeys.ts` maps Super chords to the menu ids, so a new menu item goes in both (`platform.ts`
says which OS). → [../docs/linux.md](../docs/linux.md)

**Remote Hosts** (driving another Mulpex): a remote project's handle is `slot · 2^32 + its handle`
(`hosts.ts`), so every store keyed by handle works unchanged; `ipc.ts::call` is the one router that
sends a remote project's command to its host; `remoteHosts.ts` keeps the host's tabs in step. A
mirror's xterm is sized only by its host's stream, never by `refit`.
→ [../docs/remote-hosts.md](../docs/remote-hosts.md)

Several behaviors here were removed *deliberately* and are documented as such: the
drag-a-folder-to-open-a-project gesture, and the hub panel's Waiting/Locks sections. Don't restore
them without asking.

**Never append a row to a project's `sessions` yourself** — `stores.ts::putSession`. A repeated id
throws mid-render and freezes parts of the page for good; uncaught errors are in
`<mulpex home>/diag/ui-errors.log`. → [../docs/frontend.md](../docs/frontend.md)

**Most rows have no xterm** ("light panes", `terminals.ts`): only the last 8 shown. Reading a row's
screen is async; type only through `typing.ts::sendBytes`, inside `inOrder` when you read the prompt
first. Hidden ones are moved off the page (`.away`), **never** `display: none`.
→ [../docs/rendering.md](../docs/rendering.md)

Anything Mulpex *types* into a claude (⌘K's key tag, Remote Control's messages) first has
`promptbox.ts` read its input box off the xterm buffer — a guess at someone else's TUI, measured on
claude 2.1.283 (U+00A0 after `❯`; dim = claude's own text; a `/rename`d claude draws its name into
the rule above the box, 2.1.296) — see `promptbox.ts`'s header and the
2026-09-28 entry in [../docs/verification-log.md](../docs/verification-log.md).
Keep it refusing (with a toast) on anything it does not recognize; typing onto a draft or into an
open dialog is the failure.

⌘⇧E's tab (`ExplainTab.svelte`) renders model output through `{@html}` — only ever via
`lib/markdown.ts`'s sanitizer, since this webview can invoke Tauri commands.
→ [../docs/explain.md](../docs/explain.md)

**Codex rows** (a second agent kind beside claude): anything that takes an `Agent` — read
[../docs/codex.md](../docs/codex.md) first; the Claude path must stay byte-identical.
