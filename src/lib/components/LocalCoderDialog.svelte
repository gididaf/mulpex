<script lang="ts">
  // Local Coder ▸ Connect… / Invite… / Manage Keys… (docs/local-coder.md).
  // Connect is host-scoped: a remote host's tab connects THAT host. Invite and
  // Manage Keys need the admin key, which only the admin Mac has, so they always
  // talk to this Mac's backend.
  import { onMount } from "svelte";
  import {
    localCoderConnect,
    localCoderDisconnect,
    localCoderGet,
    localCoderInvite,
    localCoderKeys,
    localCoderRevoke,
    localCoderSelfConnect,
    type LocalCoderInvite,
    type LocalCoderKey,
    type LocalCoderStatus,
  } from "../ipc";
  import { IS_LINUX } from "../platform";

  let {
    mode,
    host,
    hostLabel,
    onclose,
    onconnected,
  }: {
    mode: "connect" | "invite" | "keys";
    host: number;
    hostLabel: string | null;
    onclose: () => void;
    /** Connect succeeded (e.g. to retry the ⌘⌥L that opened this). */
    onconnected?: () => void;
  } = $props();

  let st: LocalCoderStatus | null = $state(null);
  /** THIS Mac's status (the admin key lives here even on a host's tab). */
  let me = $state<LocalCoderStatus | null>(null);
  /** Which page shows; Connect can switch to Invite. Starts at `mode`, which
   *  never changes for one open dialog. */
  // svelte-ignore state_referenced_locally
  let view = $state(mode);
  let busy = $state(false);
  let error = $state("");
  let code = $state("");
  let label = $state("");
  let invite: LocalCoderInvite | null = $state(null);
  let copied = $state(false);
  let keys: LocalCoderKey[] | null = $state(null);
  let confirmRevoke: string | null = $state(null);
  let input: HTMLTextAreaElement | HTMLInputElement | undefined = $state();

  const title = $derived(
    view === "connect" ? "Local Coder — Connect" : view === "invite" ? "Local Coder — Invite" : "Local Coder — Keys",
  );
  /** Who a key made from Connect is for: the host on a host's tab, else this Mac. */
  const target = $derived(host > 0 ? (hostLabel ?? "this host") : (me?.machine ?? "this Mac"));

  onMount(() => {
    if (mode === "connect") void refresh();
    if (mode === "keys") void loadKeys();
  });

  $effect(() => {
    input?.focus();
  });

  async function refresh() {
    try {
      st = await localCoderGet(host);
      me = host > 0 ? await localCoderGet(0).catch(() => null) : st;
    } catch (e) {
      error = String(e);
    }
  }

  async function run(f: () => Promise<void>) {
    if (busy) return;
    busy = true;
    error = "";
    try {
      await f();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  const connect = () =>
    run(async () => {
      if (!code.trim()) return;
      st = await localCoderConnect(host, code.trim());
      code = "";
      onconnected?.();
    });

  const selfConnect = () =>
    run(async () => {
      st = await localCoderSelfConnect(host, target);
      onconnected?.();
    });

  const disconnect = () => run(async () => void (st = await localCoderDisconnect(host)));

  const makeInvite = () =>
    run(async () => {
      if (!label.trim()) return;
      invite = await localCoderInvite(label.trim());
    });

  async function copy() {
    if (!invite) return;
    try {
      if (IS_LINUX) {
        const { writeText } = await import("@tauri-apps/plugin-clipboard-manager");
        await writeText(invite.code);
      } else {
        await navigator.clipboard.writeText(invite.code);
      }
      copied = true;
      setTimeout(() => (copied = false), 2000);
    } catch (e) {
      error = `Couldn't copy: ${e}`;
    }
  }

  const loadKeys = () =>
    run(async () => {
      const r = await localCoderKeys();
      keys = (r?.keys ?? []).slice().sort((a, b) => (b.created_at ?? 0) - (a.created_at ?? 0));
    });

  const revoke = (id: string) =>
    run(async () => {
      await localCoderRevoke(id);
      confirmRevoke = null;
      const r = await localCoderKeys();
      keys = (r?.keys ?? []).slice().sort((a, b) => (b.created_at ?? 0) - (a.created_at ?? 0));
    });

  const when = (secs: number | null) => (secs ? new Date(secs * 1000).toLocaleString() : "—");
  const num = (n: number | null) => (n == null ? "—" : n.toLocaleString());

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      if (confirmRevoke) confirmRevoke = null;
      else onclose();
    } else if (e.key === "Enter" && !e.shiftKey && (e.target as HTMLElement).tagName !== "BUTTON") {
      e.preventDefault();
      if (view === "connect") void connect();
      else if (view === "invite" && !invite) void makeInvite();
    }
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="backdrop" onclick={onclose}>
  <div
    class="sheet"
    class:wide={view === "keys"}
    role="dialog"
    tabindex="-1"
    aria-label={title}
    onclick={(e) => e.stopPropagation()}
    onkeydown={onKey}
  >
    <div class="label">{title}{hostLabel ? ` · ${hostLabel}` : ""}</div>

    {#if view === "connect"}
      <p class="lead">
        A local coder is Claude Code running on your own model server instead of Anthropic. It saves Anthropic
        tokens. Start one with File ▸ New Local Coder (⌘⌥L).
      </p>
      {#if st?.connected}
        <div class="card">
          <div><span class="k">Connected as</span> <b>{st.label || "—"}</b></div>
          <div><span class="k">Server</span> {st.url}</div>
          <div><span class="k">Model</span> {st.model}</div>
          <div><span class="k">Key</span> <code>{st.keyHint}</code></div>
        </div>
        <div class="row">
          <span class="muted">{busy ? "…" : ""}</span>
          <button onclick={disconnect} disabled={busy}>Disconnect</button>
          <button class="primary" onclick={onclose}>Done</button>
        </div>
      {:else}
        {#if me?.admin}
          <div class="admin">
            <button class="primary" disabled={busy} onclick={selfConnect}>Create a key for {target} and connect</button>
            <button disabled={busy} onclick={() => (view = "invite")}>Invite someone…</button>
          </div>
          <p class="hint or">Or paste an invite code:</p>
        {:else}
          <ol class="steps">
            <li>Ask for an invite code (it starts with <code>mpxlc1.</code>).</li>
            <li>Paste it here and press Connect.</li>
          </ol>
        {/if}
        <textarea
          bind:this={input}
          bind:value={code}
          rows="3"
          spellcheck="false"
          placeholder="mpxlc1.…"
          disabled={busy || st == null}
        ></textarea>
        <div class="row">
          <span class="muted">{busy ? "Connecting…" : ""}</span>
          <button onclick={onclose}>Cancel</button>
          <button class="primary" disabled={busy || !code.trim()} onclick={connect}>Connect</button>
        </div>
      {/if}
    {:else if view === "invite"}
      {#if !invite}
        <p class="lead">Make a key for someone (or a machine). They paste the code in Mulpex to connect.</p>
        <input
          bind:this={input}
          bind:value={label}
          type="text"
          spellcheck="false"
          placeholder="Who is it for? (e.g. Afaf)"
          disabled={busy}
        />
        <div class="row">
          <span class="muted">{busy ? "Creating key…" : ""}</span>
          <button onclick={onclose}>Cancel</button>
          <button class="primary" disabled={busy || !label.trim()} onclick={makeInvite}>Create invite</button>
        </div>
      {:else}
        <p class="lead">Invite code for <b>{invite.label}</b>:</p>
        <textarea class="code" rows="4" readonly value={invite.code}></textarea>
        <p class="hint">Paste in Mulpex ▸ Local Coder ▸ Connect…</p>
        <div class="row">
          <span class="muted">{copied ? "Copied" : ""}</span>
          <button onclick={copy}>Copy</button>
          <button class="primary" onclick={onclose}>Done</button>
        </div>
      {/if}
    {:else}
      {#if keys == null}
        <p class="lead">{busy ? "Loading keys…" : ""}</p>
      {:else if keys.length === 0}
        <p class="lead">No keys yet. Make one with Local Coder ▸ Invite….</p>
      {:else}
        <div class="table">
          <table>
            <thead>
              <tr>
                <th>Label</th>
                <th>Key</th>
                <th>Created</th>
                <th>Last used</th>
                <th class="n">Requests</th>
                <th class="n">In tokens</th>
                <th class="n">Out tokens</th>
                <th>Status</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              {#each keys as k (String(k.id))}
                <tr class:revoked={k.revoked_at != null}>
                  <td>{k.label}</td>
                  <td><code>{k.prefix}…</code></td>
                  <td>{when(k.created_at)}</td>
                  <td>{when(k.last_used_at)}</td>
                  <td class="n">{num(k.requests)}</td>
                  <td class="n">{num(k.input_tokens)}</td>
                  <td class="n">{num(k.output_tokens)}</td>
                  <td>{k.revoked_at != null ? "revoked" : "active"}</td>
                  <td>
                    {#if k.revoked_at == null}
                      {#if confirmRevoke === String(k.id)}
                        <button class="danger" disabled={busy} onclick={() => revoke(String(k.id))}>Revoke {k.label}?</button>
                        <button disabled={busy} onclick={() => (confirmRevoke = null)}>No</button>
                      {:else}
                        <button disabled={busy} onclick={() => (confirmRevoke = String(k.id))}>Revoke</button>
                      {/if}
                    {/if}
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}
      <div class="row">
        <span class="muted">{busy && keys != null ? "…" : ""}</span>
        <button disabled={busy} onclick={loadKeys}>Refresh</button>
        <button class="primary" onclick={onclose}>Done</button>
      </div>
    {/if}
    {#if error}<div class="error">{error}</div>{/if}
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.5);
    display: grid;
    place-items: center;
    z-index: 50;
  }
  .sheet {
    width: min(32rem, 92vw);
    max-height: 86vh;
    overflow: auto;
    padding: 1rem;
    background: var(--bg-elev);
    border: 1px solid var(--border-focus);
    border-radius: 8px;
  }
  .sheet.wide {
    width: min(64rem, 96vw);
  }
  .label {
    color: var(--label);
    font-size: 0.78rem;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    margin-bottom: 0.6rem;
  }
  .lead,
  .steps {
    color: var(--text-dim);
    font-size: 0.88rem;
    line-height: 1.5;
    margin: 0 0 0.75rem;
  }
  .steps {
    padding-left: 1.2rem;
  }
  .hint {
    color: var(--text-dim);
    font-size: 0.85rem;
    margin: 0.5rem 0 0;
  }
  .admin {
    display: flex;
    gap: 0.5rem;
    flex-wrap: wrap;
  }
  .or {
    margin: 0.75rem 0 0.4rem;
  }
  .card {
    display: grid;
    gap: 0.25rem;
    font-size: 0.88rem;
    padding: 0.6rem 0.7rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg);
    word-break: break-all;
  }
  .k {
    color: var(--text-faint);
    display: inline-block;
    min-width: 6.5rem;
  }
  textarea,
  input {
    width: 100%;
    box-sizing: border-box;
    padding: 0.45rem 0.5rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: inherit;
    font-size: 0.88rem;
  }
  textarea {
    font-family: ui-monospace, monospace;
    font-size: 0.8rem;
    resize: none;
    word-break: break-all;
  }
  textarea:focus,
  input:focus {
    outline: none;
    border-color: var(--border-focus);
  }
  code {
    font-family: ui-monospace, monospace;
    font-size: 0.8rem;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    margin-top: 0.75rem;
  }
  .muted {
    flex: 1;
    color: var(--label);
    font-size: 0.85rem;
  }
  button {
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: inherit;
    font-size: 0.85rem;
    padding: 0.3rem 0.7rem;
    cursor: pointer;
    white-space: nowrap;
  }
  button.primary {
    border-color: var(--border-focus);
  }
  button.danger {
    border-color: var(--dot-needs);
    color: var(--dot-needs);
  }
  button:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .table {
    overflow-x: auto;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 0.82rem;
  }
  th,
  td {
    text-align: left;
    padding: 0.3rem 0.45rem;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }
  th {
    color: var(--text-faint);
    font-weight: 500;
  }
  .n {
    text-align: right;
  }
  tr.revoked td {
    color: var(--text-faint);
  }
  .error {
    color: #f85149;
    font-size: 0.85rem;
    margin-top: 0.5rem;
    word-break: break-word;
  }
</style>
