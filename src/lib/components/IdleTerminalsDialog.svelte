<script lang="ts">
  import { onMount } from "svelte";
  import { closeIdleTerminals, idleTerminals } from "../ipc";
  import type { IdleTerminal } from "../ipc";
  import { hostName } from "../hosts";

  // Session ▸ Close Idle Terminals…: every terminal with nothing running in it,
  // on the machine in view, by project (`idle.rs`). The ones quiet for over a day
  // start ticked — never one with background jobs, which closing would kill.

  let { host, onclose }: { host: number; onclose: () => void } = $props();

  const DAY = 24 * 3600;
  const keyOf = (t: { handle: number; id: number }) => `${t.handle}:${t.id}`;

  let rows = $state<IdleTerminal[] | null>(null);
  let picked = $state(new Set<string>());
  /** Asked to close, but left open: why, by row. */
  let skipped = $state(new Map<string, string>());
  let error = $state<string | null>(null);
  let done = $state<string | null>(null);
  let busy = $state(false);
  let sheet: HTMLDivElement | undefined = $state();

  const groups = $derived.by(() => {
    const by = new Map<number, { name: string; rows: IdleTerminal[] }>();
    for (const t of rows ?? []) {
      const g = by.get(t.handle) ?? { name: t.project, rows: [] };
      g.rows.push(t);
      by.set(t.handle, g);
    }
    // The longest quiet first.
    for (const g of by.values()) g.rows.sort((a, b) => (b.quiet_secs ?? -1) - (a.quiet_secs ?? -1));
    return [...by.entries()];
  });

  async function load(tick: boolean) {
    try {
      const got = await idleTerminals(host);
      rows = got;
      const here = new Set(got.map(keyOf));
      picked = tick
        ? new Set(got.filter((t) => !t.jobs && (t.quiet_secs ?? 0) > DAY).map(keyOf))
        : new Set([...picked].filter((k) => here.has(k)));
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    sheet?.focus();
    void load(true);
  });

  function set(keys: string[], on: boolean) {
    const next = new Set(picked);
    for (const k of keys) {
      if (on) next.add(k);
      else next.delete(k);
    }
    picked = next;
  }

  async function closePicked() {
    if (busy || !rows || !picked.size) return;
    busy = true;
    error = null;
    done = null;
    const targets = rows.filter((t) => picked.has(keyOf(t))).map((t) => ({ handle: t.handle, id: t.id }));
    try {
      const left = await closeIdleTerminals(host, targets);
      if (!left.length) return onclose();
      const names = new Map(rows.map((t) => [keyOf(t), `${t.project} term#${t.id}`]));
      skipped = new Map(left.map((s) => [keyOf(s), `${names.get(keyOf(s)) ?? `term#${s.id}`}: ${s.why}`]));
      done = `Closed ${targets.length - left.length}. Left open:`;
      picked = new Set();
      await load(false);
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  function quiet(s: number | null): string {
    if (s == null) return "not known";
    if (s < 3600) return `${Math.max(1, Math.round(s / 60))} min`;
    if (s < 2 * DAY) return `${Math.round(s / 3600)} h`;
    return `${Math.round(s / DAY)} days`;
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      onclose();
    } else if (e.key === "Enter" && !(e.target instanceof HTMLButtonElement)) {
      e.preventDefault();
      void closePicked();
    }
  }
</script>

<div class="backdrop" role="button" tabindex="-1" onclick={onclose} onkeydown={() => {}}>
  <div
    class="sheet"
    role="dialog"
    tabindex="-1"
    aria-label="Close idle terminals"
    bind:this={sheet}
    onclick={(e) => e.stopPropagation()}
    onkeydown={onKey}
  >
    <div class="head">
      <span class="label">Idle terminals{host ? ` on ◆ ${hostName(host)}` : ""}{rows ? ` (${rows.length})` : ""}</span>
      <button class="link" disabled={!rows?.length} onclick={() => set((rows ?? []).map(keyOf), true)}>Select all</button>
      <button class="link" disabled={!picked.size} onclick={() => (picked = new Set())}>Select none</button>
    </div>
    <div class="sub">Nothing is running in these. Quiet for over a day are ticked.</div>
    {#if error}<div class="error" dir="auto">{error}</div>{/if}
    {#if done}
      <div class="error" role="status">
        {done}
        {#each [...skipped] as [k, why] (k)}<div>{why}</div>{/each}
      </div>
    {/if}
    <div class="list">
      {#if rows == null}
        <div class="empty">{error ? "" : "…"}</div>
      {:else if !rows.length}
        <div class="empty">No idle terminals.</div>
      {:else}
        {#each groups as [handle, g] (handle)}
          {@const keys = g.rows.map(keyOf)}
          {@const n = keys.filter((k) => picked.has(k)).length}
          <label class="group">
            <input
              type="checkbox"
              checked={n === keys.length}
              indeterminate={n > 0 && n < keys.length}
              onchange={(e) => set(keys, e.currentTarget.checked)}
            />
            <span dir="auto">{g.name}</span> <span class="count">{n}/{keys.length}</span>
          </label>
          {#each g.rows as t (t.id)}
            {@const k = keyOf(t)}
            <label class="item">
              <input type="checkbox" checked={picked.has(k)} onchange={(e) => set([k], e.currentTarget.checked)} />
              <span class="id">term#{t.id}</span>
              <span class="name" dir="auto">{t.name ?? ""}</span>
              {#if t.jobs}<span class="jobs">{t.jobs} background job{t.jobs === 1 ? "" : "s"}</span>{/if}
              <span class="cwd" title={t.cwd}>{t.cwd ?? ""}</span>
              <span class="quiet">{quiet(t.quiet_secs)}</span>
            </label>
          {/each}
        {/each}
      {/if}
    </div>
    <div class="foot">
      <button onclick={onclose}>Cancel</button>
      <button class="go" disabled={busy || !picked.size} onclick={() => void closePicked()}>
        {busy ? "Closing…" : `Close ${picked.size}`}
      </button>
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
    width: min(50rem, 94vw);
    max-height: min(40rem, 84vh);
    display: flex;
    flex-direction: column;
    padding: 1rem;
    background: var(--bg-elev);
    border: 1px solid var(--border-focus);
    border-radius: 8px;
    outline: none;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 0.75rem;
  }
  .label {
    flex: 1;
    color: var(--label);
    font-size: 0.78rem;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .link {
    border: none;
    background: none;
    padding: 0;
    color: var(--accent);
    font: inherit;
    font-size: 0.8rem;
    cursor: pointer;
  }
  .sub,
  .error {
    margin-top: 0.4rem;
    color: var(--text-dim);
    font-size: 0.78rem;
  }
  .error {
    color: var(--warn, #e0a34a);
  }
  .list {
    flex: 1;
    min-height: 0;
    margin-top: 0.6rem;
    overflow-y: auto;
  }
  .empty {
    padding: 1rem 0.25rem;
    color: var(--text-faint);
    font-size: 0.85rem;
  }
  .group,
  .item {
    display: flex;
    align-items: center;
    gap: 0.6rem;
    padding: 0.25rem 0.4rem;
    cursor: pointer;
  }
  .group {
    margin-top: 0.5rem;
    font-weight: 600;
    font-size: 0.88rem;
  }
  .count {
    color: var(--text-faint);
    font-weight: 400;
    font-size: 0.75rem;
  }
  .item {
    padding-left: 1.6rem;
    border-radius: 5px;
    font-size: 0.82rem;
  }
  .item:hover {
    background: var(--bg);
  }
  .id,
  .jobs,
  .quiet {
    flex: none;
  }
  .name {
    flex: none;
    max-width: 14rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .jobs {
    color: var(--warn, #e0a34a);
    font-size: 0.74rem;
  }
  .cwd {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-faint);
    font-family: ui-monospace, monospace;
    font-size: 0.74rem;
  }
  .quiet {
    width: 5rem;
    text-align: right;
    color: var(--text-dim);
  }
  .foot {
    display: flex;
    justify-content: flex-end;
    gap: 0.6rem;
    margin-top: 0.8rem;
  }
  .foot button {
    padding: 0.35rem 0.9rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: inherit;
    font-size: 0.85rem;
    cursor: pointer;
  }
  .foot .go {
    border-color: var(--border-focus);
  }
  .foot button:disabled {
    opacity: 0.5;
    cursor: default;
  }
</style>
