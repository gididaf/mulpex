# Local Coder — Claude Code on the self-hosted model

A **local coder** is a sidebar row written `local#N`: the same `claude` binary, hooks, MCP server,
rules and plugin monitor as a claude, whose API is the user's own model server instead of
Anthropic. It exists to save Anthropic tokens. File ▸ New Local Coder (**⌘⌥L**) starts one;
`hub_spawn` takes `agent: "local"`.

## The server (built 2026-11-30, outside this repo)

- `https://llm.dreamvps.com` — Qwen3.8-27B on vLLM behind a gateway that speaks the Anthropic
  Messages API (and OpenAI's). It rewrites any `model` to the real one and injects a default effort.
  Claude Code's effort maps: low→low, medium→medium, high→medium, xhigh/max→xhigh.
- Auth: per-user keys `lc_…` (`x-api-key` or `Authorization: Bearer`).
- `GET /health` → `{ok, model, upstream}`, 503 while the model is down. `GET /whoami` (key) →
  `{ok, id, model}` or 401.
- Admin (Bearer admin key): `POST /admin/keys {label}` → `{id, label, key, url, model}`;
  `GET /admin/keys` → `{keys:[{id,label,prefix,created_at,last_used_at,revoked_at,requests,
  input_tokens,output_tokens}]}`; `DELETE /admin/keys/{id}`.
- Limits: 262K context, ~50 tok/s per request, **text only** (a screenshot fails the request).
- Lives on gpunode01 (`/srv/llm`, README there). Access: `ssh ilnode26` → `ssh gpunode01` →
  `ssh root@192.168.51.240`.

## Where things are

| Piece | Where |
| --- | --- |
| `Agent::Local` (`word` `local`, `cli()` = Claude, `other()` = Claude) | `crates/mulpex-core/src/agent.rs` |
| Config, invite codes, server calls, spawn env, admin, remote-host setup | `src-tauri/src/local_coder.rs` |
| Spawn: env + `--model sonnet`, no Live Token, no `--replace` | `pty.rs` Claude arm (`agent @ (Claude \| Local)`) |
| Hidden runs (⌘S, ⌘⌥S, ⌘⇧E) on a local row | `headless.rs::command` (`Agent::Local` → `local_coder::apply_to_command`) |
| Menus: File ▸ New Local Coder ⌘⌥L; Local Coder ▸ Connect… / Invite… / Manage Keys… | `menu.rs`, `lib.rs::is_forwarded`, Linux: `linuxKeys.ts`, `MenuBar.svelte` |
| Dialog (one component, three modes) | `src/lib/components/LocalCoderDialog.svelte` |
| Sidebar mark (purple ⌂) | `InstanceList.svelte` |

## Rules

- **Only the CLI asks `cli()`.** Everything about Claude Code itself (transcript path, chat parser,
  prompt box, dialogs, compact, the listener, the deaf check) treats `Local` as `Claude`. Only the
  spawn env, the address word, labels and hub_spawn's default see `Local`.
- **The helper never sees `Local`.** A local coder gets no `MULPEX_AGENT`, so `Agent::from_env()` is
  Claude and every hook runs the Claude dialect. Its address comes from `agents/<id>` = `local`
  (`mulpex_core::addr`). hub_spawn's default is the spawner's **row** kind (`agent_of(state_dir,
  instance)`), not the helper's dialect — otherwise a local coder would fan out claudes.
- **No Anthropic credential reaches the server.** `local_coder::STRIP_ENV` removes
  `ANTHROPIC_API_KEY`, `CLAUDE_CODE_OAUTH_TOKEN`, any `ANTHROPIC_BASE_URL` (the user's or Live
  Token's proxy), custom headers, model overrides and the Bedrock/Vertex switches; then sets the
  server's. Live Token is bypassed entirely for a local row. Asserted on a live child's env in
  `state.rs::local_live`.
- **The env, as verified on Claude Code 2.1.332 by the server's builder**: `ANTHROPIC_BASE_URL`
  (no `/v1`), `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_DEFAULT_{OPUS,SONNET,HAIKU}_MODEL` and
  `CLAUDE_CODE_SUBAGENT_MODEL` = the model, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`,
  `CLAUDE_CODE_AUTO_COMPACT_WINDOW=200000`, launched with `--model sonnet`. A raw custom id in
  `--model` can trip Claude Code's model validation, so the alias is mapped instead. Claude Code
  assumes a **1M** window for a model it does not know (it prints "isn't recognized · context
  assumed to be 1m"), hence the compact window. **A real auto-compact on a local coder has not been
  observed yet**, and the sidebar's context % is Claude Code's own (against 1M).
- **ToolSearch is off** (`ENABLE_TOOL_SEARCH=false`). The server rejects ToolSearch's
  `tool_reference` result blocks with `500 Unexpected item type in content` (measured 2026-11-30:
  a hub_spawn'd local coder on a VM died on its first deferred hub tool; a direct `curl` with one
  `tool_reference` block reproduces it). Off, every tool loads upfront. The Mac test missed it
  because an isolated config defers no tools — forcing `ENABLE_TOOL_SEARCH=true` reproduces it.
- **Rules text**: hub_spawn's `agent` description says to spawn `local` *only when the user
  explicitly asks* — never on the model's own judgment.

## Config and invites

- `<mulpex home>/local-coder.json` (0600, `secrets::write_private`): `{url, key, label, id, model}`.
  One per Mulpex, so **per host**: the commands are host-scoped (`local_coder_get/connect/
  disconnect/verify/ready` are in `remote/rpc.rs` `ALLOWED`), and Connect… on a remote host's tab
  connects that host. The frontend only ever sees `keyHint` (`lc_abc…wxyz`).
- **Invite code** (stable; shared with the server's tooling): `"mpxlc1." +
  base64url-no-padding(JSON {"u": url, "k": key, "l": label})`. Pasting tolerates whitespace and
  padding. Connect validates with `/whoami` before saving.
- **Admin** = `~/.config/llm-dreamvps/admin.key` exists (only the user's Mac). Then the menu shows
  Invite… (mint a key → code + Copy + "Paste in Mulpex ▸ Local Coder ▸ Connect…") and Manage Keys…
  (table + Revoke with confirm). The menu is built once at startup, so a key file added later
  needs a relaunch. `local_coder_invite/keys/revoke` are **DENIED** from a remote desktop.

## Starting one

- **⌘⌥L** calls `local_coder_ready` first (async, on the tab's host). Not connected: on the
  **admin Mac** it mints a key named after the machine (`Status.machine`, `gethostname`) or the
  host, connects with it and starts the coder — no dialog; anywhere else it opens Connect… and
  starts the coder once Connect succeeds. Connect… on the admin Mac also offers "Create a key for
  <machine> and connect" and "Invite someone…" above the paste box; `/health` failing → a notice with the
  reason. Nothing broken is started.
- **hub_spawn** runs in the 200 ms poll loop, which must never wait on the network, so it uses
  `local_coder::spawn_check`: not connected, or a server seen down in the last 30 s, refuses; an
  unknown health starts it and refreshes the cache in the background. A refused child's reason now
  reaches the caller: the app writes `errors` into `spawn/<token>.done`, and `hub_spawn` returns
  "no instance was started: …" (or a warning when only some started) — before this, a failed
  spawn was silently dropped.
- **Restore** (`--resume` on launch) does not check health: a down server shows its error on the
  first turn, as Anthropic being down does for a claude.

## Remote hosts (the user's Linux VMs)

When a host connects (`remote/client.rs`, `welcome`), an admin Mac runs
`local_coder::provision_host` on a thread: `local_coder_get` on the host; if not connected — or
`local_coder_verify` says the server refused its key — it mints a key labelled with the host's name
and sends `local_coder_connect` with the invite. Quiet on any failure (an old host without the
command, server down). Non-admin Macs never do this. Covered by `LOCALCODER=1 bash
scripts/test-remote-hosts.sh`, which also checks that ⌘⌥L on the host's tab starts the coder on
the host, and revokes the key it made.

## Also

- ⌘⌥S on a local row = Continue in **Claude** (`Agent::other`); on a claude it is still Codex.
  There is no "continue in local".
- Ask All (⌘⇧B), auto-compact, ⌘⇧K, the deaf check: a local row is a claude.
- The phone labels it `local#N` (`remote/src/App.svelte`), chat as a claude's.
- An older Mulpex reading a store line whose agent column is `local` restores it as a claude
  (on Anthropic) — only after a downgrade.

## Verified (2026-11-30)

- `state.rs::local_live` (ignored; needs the server + `dev.key`): not connected → refused with the
  Connect text; connect writes a 0600 config; a hub_spawn-style child gets its task verified by
  the hook and Qwen answers it; the child's env has the server URL + `lc_` key and **no**
  `CLAUDE_CODE_OAUTH_TOKEN` / `ANTHROPIC_API_KEY` / `MULPEX_AGENT`; the store records `local`; a
  hidden headless fork answers from the conversation; hub_spawn from it defaults to local; ⌘⇧R
  resumes it alive; disconnected → hub_spawn refused. Run it under a clean env (`env -i HOME …`)
  from inside a claude: an inherited `CLAUDECODE`/`CLAUDE_CODE_SESSION_ID` changes the child.
- `local_coder::tests::local_coder_admin_live` (ignored): invite → connect → listed → revoke →
  `verify()` false and connect refused, against the real server.
- Not verified by me: how the dialogs look, the native menu on a real screen, a real VM.
