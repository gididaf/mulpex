<script lang="ts">
  import { onMount } from "svelte";
  import { liveTokenGet, liveTokenSwitch, type LiveTokenStatus } from "../ipc";

  // Mulpex ▸ Live Token… (`live_token.rs`): which Claude account this machine
  // (`host`: 0 = this one, else a remote host) uses, from the user's Claude
  // Token Manager. A click switches: Token Manager moves this machine to that
  // account, and every claude uses it from its next request — no restart.
  // One account per machine; the popup is the source of truth.
  let {
    host,
    hostLabel,
    onclose,
  }: {
    host: number;
    hostLabel: string | null;
    onclose: () => void;
  } = $props();

  let status = $state<LiveTokenStatus | null>(null);
  let error = $state("");
  let busy = $state<string | null>(null);
  let sheet: HTMLDivElement | undefined = $state();

  async function load() {
    try {
      status = await liveTokenGet(host);
      error = "";
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    sheet?.focus();
    void load();
    // The limits fill in as the claudes make requests.
    const t = setInterval(() => void load(), 15_000);
    return () => clearInterval(t);
  });

  async function pick(id: string) {
    if (busy || id === status?.current) return;
    busy = id;
    error = "";
    try {
      status = await liveTokenSwitch(host, id);
    } catch (e) {
      error = String(e);
    }
    busy = null;
  }

  function onkey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      onclose();
    }
  }

  const pct = (f: number | null) => (f == null ? null : Math.round(f * 100));
  function resetIn(secs: number | null): string {
    if (!secs) return "";
    const m = Math.max(0, Math.round((secs * 1000 - Date.now()) / 60_000));
    if (m < 60) return `resets in ${m}m`;
    if (m < 48 * 60) return `resets in ${Math.round(m / 60)}h`;
    return `resets in ${Math.round(m / 1440)}d`;
  }
  function expires(ms: number | null): string {
    if (!ms) return "";
    const d = Math.round((ms - Date.now()) / 86_400_000);
    return d < 0 ? "expired" : d < 60 ? `expires in ${d}d` : "";
  }
</script>

<!-- Esc closes from anywhere: focus is often still on the menu that opened it. -->
<svelte:window onkeydown={onkey} />
<div class="backdrop" role="button" tabindex="-1" onclick={onclose} onkeydown={() => {}}>
  <div
    class="sheet"
    bind:this={sheet}
    role="dialog"
    tabindex="-1"
    aria-label="Live Token"
    onclick={(e) => e.stopPropagation()}
    onkeydown={() => {}}
  >
    <div class="label">Live Token{hostLabel ? ` · ${hostLabel}` : ""}</div>
    <p class="about">
      The Claude account every claude on this machine uses. Switching takes effect on each claude's next request — no
      restart.
    </p>

    {#if error}<div class="error" dir="auto">{error}</div>{/if}

    {#if status == null && !error}
      <div class="empty">Asking Token Manager…</div>
    {:else if status && status.state !== "ready"}
      <div class="notice" class:warn={status.state !== "not-installed"}>
        {status.message}
        {#if status.state === "not-installed" || status.state === "not-allowed"}
          <div class="link">{status.server}</div>
        {/if}
      </div>
    {:else if status}
      {#if status.accounts.length === 0}
        <div class="empty">Token Manager lists no Claude accounts.</div>
      {/if}
      <div class="list">
        {#each status.accounts as a (a.id)}
          {@const on = a.id === status.current}
          <button class="acct" class:on onclick={() => void pick(a.id)} disabled={busy != null}>
            <span class="radio" class:on></span>
            <span class="who">
              <span class="name" dir="auto">{a.label || a.email || a.id}</span>
              {#if a.email && a.label && a.email !== a.label}<span class="email">{a.email}</span>{/if}
              {#if a.status === "dead"}<span class="bad">not working</span>{/if}
              {#if expires(a.expiresAt)}<span class="email">{expires(a.expiresAt)}</span>{/if}
            </span>
            {#if busy === a.id}<span class="busy">switching…</span>{/if}
            {#if on && status.usage}
              <span class="bars">
                {#each [["5h", status.usage.five_hour, status.usage.five_hour_reset], ["7d", status.usage.seven_day, status.usage.seven_day_reset]] as [k, f, r] (k)}
                  {#if f != null}
                    <span class="bar" title={resetIn(r as number | null)}>
                      <span class="k">{k}</span>
                      <span class="track"><span class="fill" style="width:{pct(f as number)}%" class:hot={(f as number) > 0.85}></span></span>
                      <span class="v">{pct(f as number)}%</span>
                    </span>
                  {/if}
                {/each}
              </span>
            {/if}
          </button>
        {/each}
      </div>
      <p class="foot">
        Claudes started before Live Token was on keep the token they started with until a restart (⌘⇧R).
      </p>
    {/if}

    <div class="actions">
      <button class="btn" onclick={onclose}>Close</button>
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.5);
    display: grid;
    place-items: center;
  }
  .sheet {
    width: min(34rem, 94vw);
    max-height: 88vh;
    overflow-y: auto;
    padding: 1rem;
    background: var(--bg-elev);
    border: 1px solid var(--border-focus);
    border-radius: 8px;
    outline: none;
  }
  .label {
    color: var(--label);
    font-size: 0.78rem;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    margin-bottom: 0.5rem;
  }
  .about,
  .foot {
    margin: 0 0 0.6rem;
    color: var(--text-faint);
    font-size: 0.82rem;
    line-height: 1.4;
  }
  .foot {
    margin: 0.6rem 0 0;
    font-size: 0.76rem;
  }
  .error {
    margin-bottom: 0.5rem;
    color: var(--warn, #e0a34a);
    font-size: 0.8rem;
  }
  .empty {
    padding: 0.6rem 0;
    color: var(--text-faint);
    font-size: 0.85rem;
  }
  .notice {
    padding: 0.6rem 0.7rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    font-size: 0.85rem;
    line-height: 1.4;
    color: var(--text-dim);
  }
  .notice.warn {
    border-color: var(--warn, #e0a34a);
  }
  .link {
    margin-top: 0.3rem;
    font-family: ui-monospace, monospace;
    font-size: 0.78rem;
    color: var(--text-faint);
  }
  .list {
    display: flex;
    flex-direction: column;
    gap: 0.25rem;
  }
  .acct {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 0.5rem;
    padding: 0.5rem 0.6rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg);
    color: var(--text);
    text-align: start;
    cursor: pointer;
    font: inherit;
  }
  .acct:hover:not(:disabled) {
    border-color: var(--border-focus);
  }
  .acct.on {
    border-color: var(--accent);
  }
  .acct:disabled {
    cursor: default;
  }
  .radio {
    flex: none;
    width: 0.8rem;
    height: 0.8rem;
    border-radius: 50%;
    border: 2px solid var(--text-faint);
  }
  .radio.on {
    border-color: var(--accent);
    background: var(--accent);
    box-shadow: inset 0 0 0 2px var(--bg);
  }
  .who {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0.4rem;
  }
  .name {
    font-weight: 600;
    font-size: 0.9rem;
  }
  .email {
    font-size: 0.76rem;
    color: var(--text-faint);
  }
  .bad {
    font-size: 0.74rem;
    color: var(--dot-needs, #e5534b);
  }
  .busy {
    font-size: 0.76rem;
    color: var(--text-dim);
  }
  .bars {
    flex-basis: 100%;
    display: flex;
    gap: 1rem;
    padding-left: 1.3rem;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 0.35rem;
    font-size: 0.74rem;
    color: var(--text-dim);
  }
  .track {
    width: 6rem;
    height: 0.35rem;
    border-radius: 3px;
    background: var(--border);
    overflow: hidden;
  }
  .fill {
    display: block;
    height: 100%;
    background: var(--accent);
  }
  .fill.hot {
    background: var(--dot-needs, #e5534b);
  }
  .actions {
    display: flex;
    justify-content: flex-end;
    margin-top: 0.9rem;
  }
  .btn {
    padding: 0.35rem 0.9rem;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: none;
    color: var(--text);
    font: inherit;
    font-size: 0.85rem;
    cursor: pointer;
  }
</style>
