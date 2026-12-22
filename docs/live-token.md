# Live Token — switch accounts without restarting claudes

Mulpex ▸ Live Token… (`src-tauri/src/live_token.rs`, `LiveTokenDialog.svelte`) — the account every claude on this machine uses, from the user's Claude Token Manager.

## The problem

A `claude` reads `CLAUDE_CODE_OAUTH_TOKEN` once, when it starts. The user switches Claude accounts
with their Claude Token Manager (tokens.dreamvps.com), which rewrites
`~/.claude-token-manager/token`; `.zshrc`/`.bashrc` export it. Without Live Token every claude
had to be ⌘⇧R'd afterwards. The fix must not depend on Claude Code internals, because Claude Code
updates constantly.

## How it works (since 2026-11-30: Token Manager, one account per machine)

- **On wherever Token Manager is installed.** A machine its installer provisioned has
  `~/.claude-token-manager/curlcfg` (the machine's secret as a curl `header = "Authorization:
  Bearer …"` line) and `~/.claude-token-manager/token`. With `curlcfg` there the feature is on —
  there is no switch; without it nothing about a spawn changes and the dialog says how to
  provision the machine.
- **The dialog (Mulpex ▸ Live Token…) lists this machine's Token Manager accounts** (`GET
  /machine/accounts`, Bearer = the machine secret) and marks the one in use. A click runs `POST
  /machine/account {id}`: Token Manager moves this machine to that account (as its dashboard
  does), Mulpex fetches the token at once, and every claude uses it from its next request. New
  terminals get it too, since the token file is what shells export. The row in use shows the
  5h / 7d limits from the proxy's last reply for **that** token (the daemon's `fp` must match the
  file's token, so stale bars never show after a switch).
- **The bottom bar shows the account in use** after "N running": name, 5h / 7d bars, when the
  7d window resets and the weekly pace; email and the 5h reset on hover, a click opens the dialog.
  **Pace** is Token Manager's own figure, computed here from the 7d limit: allowance left ÷ share of
  the week still to go (1.0× = on pace; below 1 = tight, amber). The dialog shows it too. It follows the machine in front (a remote host's tab
  shows that host's), whichever row is focused, and is hidden unless the state is `ready` and the
  proxy is listening. `src/lib/liveToken.ts` holds the status per machine, shared with the dialog
  so a switch shows at once; it asks again every 60 s and on a host change. A failed ask keeps the
  last account, and an answer asked for before a switch is dropped.
- **Token Manager answers those two only for machines the user allowed** (`maySwitchAccounts`, a
  checkbox in its dashboard, off by default): a machine secret could otherwise reach every
  account's token. The dialog shows `not-allowed` / `suspended` / errors as Token Manager returns
  them. The server origin comes from `~/.claude-token-manager/server` (written by installers since
  2026-11-30; `https://`, or `http://` on loopback for a local test instance), else the URL in the
  installer's `refresh.sh`, else `https://tokens.dreamvps.com`.
- **Measured 2026-11-30** against Token Manager's branch on a fixture instance (fake accounts and
  secrets, a throwaway HOME): the list, a switch (the token file became the new account's token,
  and the daemon's refresh then kept fetching it), `not-allowed`, `suspended` and no-`curlcfg` all
  render as intended. Against the real server (gidi-dev-mulpex, once allowed): the list came back (6
  accounts, the current one marked) and a switch to the current account answered 200 without moving
  anything; a real claude answered through the proxy. A switch to ANOTHER account on the real
  server was not measured (it would have moved the user's live claudes).
- **The proxy runs in the PTY daemon** (`crates/mulpex-ptyd/src/daemon/live_token.rs`), since
  2026-10-19: claudes outlive an app restart (docs/ptyd.md), and the port they call has to be
  served while the app is down. The app pushes the config (`live_token::push`: the token file, the
  refresh command, the upstream base URL and the login environment) on every connect; the reply
  says where the proxy listens. The daemon's own behaviour did not change for Token Manager.
- **Every claude Mulpex spawns** (interactive, and the hidden `-p` runs: ⌘⌥S, ⌘⇧E, Ask All) gets
  - `ANTHROPIC_BASE_URL=http://127.0.0.1:<port>/<secret>`;
  - `ENABLE_TOOL_SEARCH=true`, unless the user's own env already sets it;
  - `CLAUDE_CODE_OAUTH_TOKEN` read from the token file at that moment (since 2026-12-03), when
    it holds one `sk-ant-…` token; otherwise the login env's copy stays. The login env is
    re-probed only every 10 minutes, and on afaf-dev-mulpex a probe taken while Token Manager's
    installer rewrote `.bashrc` cached an env with no token: every new claude opened on
    "Not logged in · Please run /login" until the next probe. The proxy alone can't cover that,
    since bootstrap and `/api/oauth/*` use the env token directly.
- **On each request**, the proxy reads the token file again, but only when its mtime or size has
  changed. It replaces `Authorization: Bearer …` with that token and forwards the request to the real
  API: the user's own `ANTHROPIC_BASE_URL` if they set one, else `api.anthropic.com`. The response
  streams back unchanged. The proxy never decompresses, so `content-length` and `content-encoding`
  stay correct.
  - A request with no `Authorization` header (an API-key user) passes through untouched.
  - A file that is missing, empty or not `sk-ant-…` keeps the last good token.
- **Refresh: Mulpex's own command, not the installer's `refresh.sh`** (`live_token::REFRESH`, run by
  the daemon via `/bin/sh -c` with the login env every 60 s and at once on a 401/429, 15 s timeout;
  a 401/429 is retried **once** with a token that changed). It curls `GET /machine/token` with
  `curlcfg` into `token.mulpex.<pid>` and renames it over `token`.
  **Why not `refresh.sh`:** killed mid-fetch by the timeout, it skips its final `rm -f "$TMP"`. Over
  three weeks of running every minute that left **12,619 `token.tmp.<pid>` files, each a whole
  token**, in one machine's `~/.claude-token-manager/` (2026-11-30). `REFRESH` traps its own temp
  file and sweeps `token.mulpex.*` strays older than a minute (a SIGKILL skips the trap).
- **The `<secret>` path prefix.** Requests without it get a 403. This keeps any other local process
  from using the proxy to borrow the account. Claude Code keeps a base URL's path on every request
  (measured).
- **The proxy binds before any project restores** (`lib.rs` `setup` → `live_token::init`), so
  restored claudes already point at it. Once started it stays up for the life of the PTY daemon.
- **Remote Hosts.** `live_token_get` and `live_token_switch` are host-scoped (`remote/rpc.rs`
  `ALLOWED`, `ipc.ts` passes `host`): the dialog on a remote host's tab shows and switches **that**
  machine's account. Each Mulpex runs its own proxy for its own claudes.

## Removed on 2026-11-30: settings, pasted tokens, per-claude pins

The dialog used to take a token-file path and a refresh command (`live-token.json`, empty = off),
named pasted tokens (`live-tokens.json`, checked with a free `count_tokens`), and pins of single
claudes to a pasted token (`live-token-claudes.json`, a claude naming itself through
`…/<secret>/c/<route>`, a row's **Token ›** submenu). The user dropped all of it for one account per
machine, chosen in the popup. Those files are no longer read. The daemon still accepts
`/c/<route>` (a claude spawned back then sends it) and `tokens` / `assign` in its config (now
always empty), so an older daemon and an older claude keep working; per-route stats remain in the
daemon, unread.

## Why it's built this way (measured on claude 2.1.301, 2026-10-16)

- **`ANTHROPIC_UNIX_SOCKET` was tried first and fails.** It is the path `claude ssh` uses, with an
  `ssh-placeholder` token. Over that socket, `/v1/messages` is **TLS to `api.anthropic.com`** — raw
  ClientHello bytes were captured. So a proxy on the socket can only tunnel; it can never change a
  header. Only `policy_limits` went over it in plain HTTP.
- **`ANTHROPIC_BASE_URL` works.** `/v1/messages?beta=true` arrives as plain HTTP, with
  `Authorization: Bearer <env token>` and `anthropic-beta: oauth-2025-04-20,…`. With the token swapped
  in the file between two turns of one interactive session, the next turn used the new token: a bad
  token gave a 401 on that turn, and the restored good token answered on the following one.
- **The env token stays the real one, not a placeholder.** `/api/oauth/*`, bootstrap and telemetry
  ignore the base URL and always go straight to `api.anthropic.com` with the env token. A placeholder
  401s them, and the claude logs "OAuth 401: keeping the user-supplied CLAUDE_CODE_OAUTH_TOKEN". With
  the real spawn-time token those calls behave exactly as before. The catch: anything they report
  (such as account details) describes the spawn-time account until a restart. **Inference, and the
  rate-limit footer, which comes from inference response headers, follow the live token.**
- **ToolSearch.** A base URL that isn't first-party switches its optimistic mode off: "is not a
  first-party Anthropic host. Set ENABLE_TOOL_SEARCH=true". Hence the env var.
- **`/usage` was the same** with the proxy as without it.

## The proxy is never its own upstream (2026-11-03)

The app tells the daemon which API the claudes "would have used": the login environment's
`ANTHROPIC_BASE_URL`, else `api.anthropic.com`. A second app started from inside a claude's shell
inherited that claude's base URL — the proxy itself — and pushed it. Every request then called the
proxy again; each hop held two loopback sockets that never closed, the daemon hit its 1024
descriptor limit (`live token refresh: spawn: Too many open files` in `ptyd.log`, 426 self-loops
in `ss`), and every claude got `502 live token proxy: error sending request`. Raising the limit
only let it grow (38 k descriptors in two minutes).

Guards, either one enough on its own:
- the daemon ignores an upstream on loopback at its own port (`is_self`);
- the app ignores an `ANTHROPIC_BASE_URL` shaped like a proxy URL
  (`instance::is_live_token_url`) and strips it from its own environment at start.

A user's own loopback gateway (`http://127.0.0.1:4000`) is still honoured. And a second app can no
longer start at all (docs/sessions.md, "One Mulpex per home").

## Limits

- A claude started on a machine without Token Manager (or before this feature) has no proxy env.
  Restart it once with ⌘⇧R. The dialog says so.
- 401 and 429 trigger the retry; any other status is passed through untouched.
- Only one account was available to test the proxy with in 2026-10: swaps were measured as good →
  invalid → good, not account A → account B.
