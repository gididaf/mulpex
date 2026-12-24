<script lang="ts">
  // The main pane of a role nobody is on (docs/roles.md): no process, so no
  // terminal. No button takes the focus: a stray Enter must not start a claude.
  import type { SessionInfo } from "../ipc";
  import { rowLabel } from "../agents";
  import { showRole, startRole } from "../roles";
  import { activeProject } from "../stores";

  let { handle, row }: { handle: number; row: SessionInfo } = $props();

  const mark = $derived(row.role!);
  const workers = $derived(($activeProject?.sessions ?? []).filter((s) => s.parent === row.id));
  let starting = $state(false);

  async function start() {
    starting = true;
    await startRole(handle, mark.slug);
    starting = false;
  }
</script>

<div class="wrap">
  <div class="card">
    <h2 dir="auto">⚑ {row.name}</h2>
    {#if mark.desc}<p dir="auto">{mark.desc}</p>{/if}
    <div class="line">Nobody is on this role now.</div>
    {#if mark.mail}
      <div class="line">✉ {mark.mail} message{mark.mail === 1 ? "" : "s"} waiting for whoever starts next</div>
    {/if}
    {#if workers.length}
      <div class="line">
        Its workers:
        {#each workers as w, i (w.id)}{i ? ", " : ""}<span dir="auto">{rowLabel(w.kind, w.id)}{w.name ? ` (${w.name})` : ""}</span>{/each}
      </div>
    {/if}
    <div class="buttons">
      <button class="main" disabled={starting} onclick={start}>{starting ? "Starting…" : "▶ Start"}</button>
      <button onclick={() => showRole(handle, mark.slug)}>Open the role</button>
    </div>
  </div>
</div>

<style>
  .wrap {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    overflow: auto;
    padding: 1rem;
  }
  .card {
    max-width: 34rem;
    padding: 1.4rem 1.6rem;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg-elev);
  }
  h2 {
    margin: 0 0 0.4rem;
    font-size: 1.15rem;
  }
  p {
    margin: 0 0 0.9rem;
    color: var(--text-dim);
    line-height: 1.45;
  }
  .line {
    margin-bottom: 0.35rem;
    color: var(--text-dim);
    font-size: 0.86rem;
  }
  .buttons {
    display: flex;
    gap: 0.6rem;
    margin-top: 1.1rem;
  }
  button {
    padding: 0.4rem 1rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  button.main {
    border-color: var(--border-focus);
  }
  button:hover {
    border-color: var(--border-focus);
  }
  button:disabled {
    opacity: 0.5;
  }
</style>
