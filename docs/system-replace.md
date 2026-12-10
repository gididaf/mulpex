# System Text Replacements (`--replace OLD NEW`)

Mulpex ▸ System Text Replacements… (`src-tauri/src/system_replace.rs`,
`SystemReplaceDialog.svelte`) applies `--replace OLD NEW` pairs to every **interactive** `claude`
Mulpex starts, through the private adapter in `src-tauri/src/replacement/`.

## What `--replace` is

It is **not a Claude Code flag**. Mulpex bundles the launcher and Bun hooks in its executable
(`replacement.rs` uses `include_str!`). The launcher strips the pairs from argv, preloads a hook
that rewrites the `system` text of each model request at the `fetch` boundary, and then execs
the installed native Claude binary.

- A plain `claude` rejects the flag and fails to start.
- So the feature is **off by default**, and when off it adds **zero** arguments.
  `system_replace::tests::off_adds_nothing` guards that, because other people use Mulpex with a
  plain `claude`. Disabled replacements do not install or run the adapter.

## Updates and other hosts

Update Mulpex **on each host** to get adapter fixes. No wrapper copying, shell symlink changes,
or manual recovery command is needed. On the next flagged launch (or **Test**), Mulpex installs
its embedded files into `<mulpex home>/system-replace/<content hash>/`. Missing or damaged files
are repaired from the embedded copies. Writes are atomic and parallel launches share a lock.
Older adapter directories stay available for instances that survive app updates.

This applies only to instances Mulpex launches. The user's terminal `claude`, npm entry points,
and native executable are never overwritten. Existing rules stay in `system-replace.json`.
The launcher finds native Linux/macOS installations and npm's native package executable using
the host's resolved Claude path and login PATH; no Node version or home path is hardcoded.
It can bypass the old personal Python wrapper and its outdated compatibility guard.
The managed launcher requires Python 3.8+ and a native Claude Code build supporting Bun preload.

Each new executable/hook fingerprint must pass synthetic capture, ordered replacement, and
no-match checks before it can launch. The checks use fake authentication, no user hooks/MCP,
and blocked model dispatch; successful results are cached privately beside the adapter.
Package updates may temporarily remove executable permission or replace a binary while checks
run. Transient filesystem/process failures and changing fingerprints retry up to six attempts
(five seconds of backoff). Stable incompatible builds stay blocked, with the failing stage,
exit status, timeout or errno reported. Nothing reads stdin or starts a recovery agent.

Rules are restricted to the launched process by a PID marker in the preload, so a plain Claude
started by an instance's Bash tool does not inherit replacements. Authentication, other Bun
options, task argv and the PTY are preserved.

## Behaviour

- **Settings.** One global list, saved as `<mulpex home>/system-replace.json`:
  `{enabled, rules: [{old, new, enabled}]}`.
  - Rules run in order and are literal; an empty NEW deletes.
  - An empty OLD is refused on save.
  - The settings are host-scoped like Live Token: on a remote host's tab, the dialog reads and
    writes that host's file.
- **Which launches.** Only the Claude arm of `pty.rs::Session::spawn`, so: ⌘T, restore
  (`--resume`), `hub_spawn` children, ⌘⇧R and ⌘L.
  - Enabled pairs go to the private adapter before the ordinary Claude options.
  - Headless `-p` runs (explain, ⌘⇧D summary, handoff) never get them.
  - Codex never gets them.
- **When it takes effect.** On the next launch. A running claude keeps the rules it started with,
  and nothing marks it ↻ outdated.
- **Failure.** The private launcher runs compatibility checks in the child process. If it refuses,
  the row shows "failed to start" with its diagnostic. Failed checks never approve a fingerprint.
  - The dialog's **Test** button runs the same adapter with the unsaved pairs and `plugin list`. With no ticked
    pair it uses a dummy pair.
  - It is not `--version` or `--help`. A plain `claude` answers those before parsing options, so
    it would "accept" `--replace`. `plugin list` parses first, so a plain `claude` exits 1 with
    `unknown option '--replace'`. It is read-only and takes ~2 s through the launcher. (Measured
    on 2.1.326.)
  - The Test run has no tty. Failures suggest updating Mulpex and report their cause; they never
    prompt for repair or start another agent.
- **argv.** The pairs are on argv, so they show in `ps` and every word is a `pkill -f` target.
  This is the same trade-off as spawn tasks (see the root CLAUDE.md).

## Measured: editing the built-in prompt can 400 (2026-11-17, Claude Code 2.1.326)

This was measured with the launcher and real claudes. Two things decide whether a rule works:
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

This is the launcher's limitation. Mulpex passes the pairs exactly as configured
(`/proc/<pid>/cmdline` checked: order kept, unticked rules skipped, empty NEW kept, Hebrew intact).

## Verification

`python3 -I scripts/test-system-replace.py` covers update races, cache invalidation,
concurrent checks, native discovery, legacy-wrapper bypass, whitespace in paths, fresh/cached
launches, blocked incompatible hooks, preserved stdin/auth, and nested plain launches.
Real-native cases skip when Claude is absent. `cargo test -p mulpex --lib replacement::tests`
checks the app's fresh-host installation, literal argv, disabled behavior, parallel installation,
and repair while retaining previous adapter versions. Native launch tests were run on Linux
with Claude Code 2.1.337; macOS launch QA remains required.
