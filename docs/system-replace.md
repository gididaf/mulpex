# System Text Replacements

Mulpex ▸ System Text Replacements… (`src-tauri/src/system_replace.rs`,
`SystemReplaceDialog.svelte`) replaces OLD with NEW in the `system` text of every model request
an **interactive** `claude` Mulpex starts sends. The daemon's HTTP proxy does it
(`crates/mulpex-ptyd/src/daemon/replace.rs`, inside the Live Token proxy).

## How it works (since 2026-12-12)

- At spawn, the app sends the ticked rules to the daemon (`system_replace` op). The daemon keeps
  the set under a content-hash id for its whole life and starts its proxy if Live Token has not.
- The claude gets `ANTHROPIC_BASE_URL=http://127.0.0.1:<port>/<secret>/r/<set>` (after Live
  Token's env, so it wins) and `ENABLE_TOOL_SEARCH=true` unless the user set it.
- The proxy strips `/<secret>/r/<set>`, and for a POST to a model endpoint (`/v1/messages`,
  `count_tokens`, Bedrock/Vertex shapes) applies the rules in order, literally, to `system` (a
  string, or every `type: text` block). Nothing matched → the exact bytes go out. A body that is
  not JSON, or is compressed, or names an unknown set → 502, **never sent as is**.
- Auth is the claude's own (or Live Token's). The upstream is the user's own
  `ANTHROPIC_BASE_URL`, else api.anthropic.com (`live_token::upstream_base`).
- Per rule, the daemon counts how many requests it changed (`system_replace_stats`). The dialog
  shows that under each rule instead of the old **Test** button.
- **Off = nothing changes**: no daemon call, no env. `off_adds_nothing` guards it.
- A nested `claude` started from an instance's Bash tool inherits the base URL, so it gets the
  same rules (the Bun hook used to exclude it by PID).
- **Old daemon.** The op is additive (no `PROTO` bump). A daemon from before 0.65.2 answers
  "unknown op", and the launch fails with `system_replace::OLD_DAEMON` ("quit Mulpex fully once").
  The daemon survives app updates, so a host needs one real quit after updating.

### Why not the Bun hook any more

0.65.1 bundled a Python launcher that preloaded a Bun hook via `BUN_OPTIONS`. Claude Code
**2.1.346 is compiled without `BUN_OPTIONS` support** (measured 2026-12-12: `BUN_BE_BUN=1` prints
"this executable doesn't include support for --compile-exec-argv and BUN_OPTIONS"; a
`--preload=/nonexistent.cjs` is silently ignored, where 2.1.337 errors). The hook never loaded,
the launcher's capture check exited 1 instead of 86, and every claude with rules failed to start.
A proxy does not care how the CLI is built. The adapter, its compatibility checks and
`scripts/test-system-replace.py` were deleted.

## Behaviour

- **Settings.** One global list, saved as `<mulpex home>/system-replace.json`:
  `{enabled, rules: [{old, new, enabled}]}`.
  - Rules run in order and are literal; an empty NEW deletes.
  - An empty OLD is refused on save.
  - The settings are host-scoped like Live Token: on a remote host's tab, the dialog reads and
    writes that host's file.
- **Which launches.** Only the Claude arm of `pty.rs::Session::spawn`, so: ⌘T, restore
  (`--resume`), `hub_spawn` children, ⌘⇧R and ⌘L.
  - Each claude's rules are frozen at spawn (its `/r/<set>`).
  - Headless `-p` runs (explain, ⌘⇧D summary, handoff) never get them.
  - Codex never gets them.
- **When it takes effect.** On the next launch. A running claude keeps the rules it started with,
  and nothing marks it ↻ outdated.
- **Failure.** Asked of the daemon before the claude starts; a refusal (old daemon, daemon down)
  is the row's "failed to start" message. A claude never starts without its rules.

## Measured: editing the built-in prompt can 400 (2026-11-17, Claude Code 2.1.326)

This was measured with the old launcher and real claudes. Every claude with rules now goes
through a base URL (the proxy), so the right-hand column is what applies. Two things decide whether a rule works:
where OLD sits, and how claude reaches the API.

| OLD is in | Direct to api.anthropic.com | Through a base URL (`ANTHROPIC_BASE_URL`, e.g. Live Token) |
| --- | --- | --- |
| Mulpex's `--append-system-prompt` (HUB_RULES) | works (witness answered) | works |
| Claude Code's built-in identity line (`You are Claude Code, …`) | **API Error 400** `cache_control.scope: "global"` … | works |

The 400 is not caused by Mulpex. A plain `claude --replace …` in tmux, with no Mulpex flags,
returns the same 400 once `ANTHROPIC_BASE_URL` is unset.

- **Why direct differs.** Talking to the API directly, Claude Code sends the built-in prompt with
  the static part as a separate block marked `cache_control.scope: "global"`. The identity block
  in front of it carries no `cache_control` at all.
- **The guess (not measured).** The server appears to accept that only while the earlier blocks
  are the canonical text, so editing them is rejected.
- **Through a base URL.** No block is global-scoped, so the edit goes through.

Since the proxy, a rule on the built-in prompt works without Live Token too.

## Verification

- `cargo test -p mulpex-ptyd replace`: the rewrite (ordered, literal, text blocks only, messages
  untouched, unreadable body refused) and set ids.
- `cargo test -p mulpex-ptyd --test replace -- --include-ignored`: a real daemon and client and
  a fake upstream: system text rewritten, auth and path kept, content-length right, stats
  counted, unknown set/non-JSON refused, non-model paths untouched; and the installed **real
  `claude` 2.1.346** sending the replaced witness (passed on macOS, 2026-12-12).
- `cargo test -p mulpex --lib system_replace`: off adds nothing, order, the base URL.
