# System Text Replacements

Mulpex ▸ System Text Replacements… (`src-tauri/src/system_replace.rs`,
`SystemReplaceDialog.svelte`) replaces OLD with NEW in the system text of every model request
an **interactive** `claude` or `codex` Mulpex starts sends — each rule is ticked per agent. The
daemon's HTTP proxy does it (`crates/mulpex-ptyd/src/daemon/replace.rs`, inside the Live Token
proxy; a codex's arm is `codex_proxy.rs`). For a codex in any terminal there is
`mulpex-ptyd codex --replace OLD NEW` ([Codex](#codex-since-2026-12-16) below).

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
  `{enabled, rules: [{old, new, enabled, claude, codex}]}`.
  - `claude`/`codex` say which agents a rule is for. A rule saved before they existed reads as
    Claude on, Codex off (serde defaults); so does a new rule.
  - Rules run in order and are literal; an empty NEW deletes.
  - An empty OLD is refused on save.
  - The settings are host-scoped like Live Token: on a remote host's tab, the dialog reads and
    writes that host's file.
- **Which launches.** The Claude arm of `pty.rs::Session::spawn` (⌘T, restore (`--resume`),
  `hub_spawn` children, ⌘⇧R, ⌘L) and `codex_command` (⌘⌥T, restore, `hub_spawn` codexes, ⌘⇧R,
  ⌘⌥S into Codex).
  - Each agent's rules are frozen at spawn (its `/r/<set>`).
  - Headless runs (explain, ⌘⇧D summary, handoff, `codex exec`) never get them.
  - Local coders never get them.
- **When it takes effect.** On the next launch. A running claude keeps the rules it started with,
  and nothing marks it ↻ outdated.
- **Failure.** Asked of the daemon before the agent starts; a refusal (old daemon, daemon down, a
  codex on a custom API) is the row's "failed to start" message. An agent never starts without its
  rules.
- **Last sent (the proof).** The daemon keeps the system text **as it was forwarded**, beside
  `before` (the same blocks as the agent sent them). Only the system parts, never the conversation.
  - **One per conversation** (since 0.73.0), the newest 64. `system_replace_stats` lists them without
    text (`sessions`), the app matches them to open rows by session id (`Stats::name_rows`), and
    `system_replace_sent {agent, session}` has the text. The conversation id is in the request
    itself, so no row name is needed in the base URL.
  - **Only the main chat's whole prompt** (`replace::main_prompt`). Before, any request with a
    system part overwrote the capture: the user saw `<command_sessions>running 46777</command_sessions>`
    as "the" prompt (2026-12-27). What tells them apart is [below](#which-request-is-the-main-prompt).
  - `<mulpex home>/system-replace/sent-<agent>.json` holds each agent's newest.
  - **View diff** is a side-by-side, git-style diff (`SystemReplaceDiff.svelte`,
    `src/lib/textDiff.ts`: changed lines with 3 lines of context, folded runs open on click, changed
    words marked; a region too large to align is shown as all removed / all added). One column when
    both sides are the same.
  - A daemon from before 0.73.0 sends only `last` per agent; the dialog shows that with a "quit once" note.

## View system prompt (since 0.73.0)

Two buttons, always there, rules or not: the whole system prompt a **new** claude or codex in the
active project sends, with the saved rules applied (`src-tauri/src/system_view.rs`).

- A real interactive agent starts hidden on its own PTY with a row's arguments and the prompt `hi`
  (`pty.rs::view_command`), its API at a proxy **inside the app** (`mulpex_ptyd::daemon::view`).
  The proxy keeps the first main prompt and answers every model request itself with a 400, so it
  costs no tokens. Being in the app, it works with any running daemon.
- About 3 s each. The agent is then killed and its chat deleted; nothing is left in the prompt
  history (`CLAUDE_CODE_SKIP_PROMPT_HISTORY`, `history.persistence="none"`). Its hub is a scratch dir.
- **Interactive, not `-p`:** `claude -p` sends another identity line and a shorter prompt.
- Claude runs with hooks off and without the hub plugin; the prompt is identical to one with both.
- Codex's `/models` is still forwarded: it picks the prompt from the live model list.
- No request within 45 s (not logged in, say): the error shows the agent's own screen. A "trust this
  folder?" question ends the wait at once (`asks_for_trust`): nobody is there to answer it.
- Claude Code also sends about 22 KB of environment, MCP and skill text as `role: "system"`
  **messages**. The rules do not touch those, so the view does not show them.

### Which request is the main prompt

Measured 2026-12-27 on Claude Code 2.1.358 and codex-cli 0.177.4:

| Request | Told by |
| --- | --- |
| Codex: main chat | `client_metadata["x-codex-turn-metadata"]` (JSON text): `thread_source: "user"`, `request_kind: "turn"` |
| Codex: chat title (another model, "GPT-5" prompt) | `thread_source: "thread_title"` |
| Codex: subagent | `thread_source: "subagent"`, `subagent_kind` |
| Codex: follow-up frame | `previous_response_id` and no `additional_tools` item. The first real frame after the warm-up has the id **and** the tools |
| Claude: main chat | `tools`, and `cc_entrypoint=cli` in the first system block |
| Claude: chat title | no tools |
| Claude: subagent | `cc_is_subagent=true` in the first system block |
| Claude: a nested `claude -p` | `cc_entrypoint=sdk-cli`, its own session id |

A request without these marks (another version) counts as the main chat's.

## Codex (since 2026-12-16)

Measured on codex-cli 0.177.4 (see docs/verification-log.md):

- **System text** = `instructions` plus every `role: developer`/`system` message in `input`
  (string content or `input_text`/`text` parts). 0.177 sends `instructions` empty and puts the
  whole base prompt in a developer message; Mulpex's own rules (`developer_instructions`) are
  another one. Tool specs (`additional_tools`) and user messages are never touched.
- **Routing.** The launch adds `-c openai_base_url="http://127.0.0.1:<port>/<secret>/r/<set>/codex"`
  and `-c features.enable_request_compression=false` (`mulpex_core::codex_replace::replace_args`):
  the proxy must read the body, and Codex zstd-compresses it by default. `model_providers.openai`
  cannot be overridden (a reserved id). The proxy sends a request with `chatgpt-account-id` to
  `https://chatgpt.com/backend-api/codex`, any other to `https://api.openai.com/v1`.
- **Never Live Token.** The `/codex` arm keeps the codex's own `Authorization` — Live Token would
  swap in an Anthropic token. A daemon from before this feature has no `/codex` arm and would send
  a codex's request (with its OpenAI login) to Anthropic, so the app requires `codex: true` in the
  daemon's `system_replace` reply and refuses the launch otherwise (`OLD_DAEMON`).
- **The WebSocket.** Codex opens a WebSocket on `/responses` first and falls back to HTTP only
  after ~10 s of refused upgrades. So the proxy relays it (`tokio-tungstenite`): it connects
  upstream first with the codex's headers, then accepts the codex's upgrade with the upstream
  handshake's headers; an upstream refusal is relayed as is. Each client `response.create` frame
  is rewritten like an HTTP body (top level, or under `response`); every other frame and all
  replies pass untouched. An unreadable frame closes the socket rather than go out unchanged.
- **Custom API = refused.** `OPENAI_BASE_URL`, `openai_base_url` or a non-`openai`
  `model_provider` (config.toml, profiles included, or the launch's `-c`), `--oss`: the launch
  fails with the reason (`codex_replace::custom_api`). The proxy only knows OpenAI's two endpoints.
- **`mulpex-ptyd codex --replace OLD NEW [--replace …] [--capture FILE] [--codex PATH] [--] [codex args…]`**
  (`crates/mulpex-ptyd/src/codex_cli.rs`): the same proxy in-process, for a codex in any terminal.
  Our options come first; the first unknown argument starts codex's own. Same refusals; exits with
  codex's status. `--capture FILE` writes the last sent system text there. In the shipped app the
  binary is `Mulpex.app/Contents/MacOS/mulpex-ptyd`.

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
- `cargo test -p mulpex --lib system_replace`: off adds nothing, order, the base URL, per-agent
  ticks, old rules Claude-only, a custom API refused.
- `MULPEX_TEST_HELPER=$PWD/target/debug/mulpex-helper cargo test -p mulpex --lib system_view -- --ignored`:
  View system prompt with the installed claude and codex (no tokens).
- Codex: `cargo test -p mulpex-ptyd --test replace codex` (HTTP + WebSocket through a real daemon,
  own auth kept with Live Token on, capture); `-- --ignored real_codex` runs the installed codex
  through `mulpex-ptyd codex --replace` and checks it answers a word that exists only in the
  replaced prompt.
