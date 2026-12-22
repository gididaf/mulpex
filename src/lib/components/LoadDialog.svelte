<script lang="ts">
  import { onMount } from "svelte";
  import { confirm } from "@tauri-apps/plugin-dialog";
  import { listSaves, deleteSave, loadSave } from "../ipc";
  import type { LoadResult, ProjectHandle, SavedSession } from "../ipc";
  import { rowLabel } from "../agents";
  import { projects } from "../stores";
  import { renderMarkdownAuto } from "../markdown";
  import { savedWhen } from "../saveTime";

  // ⌘L: the repo's saved sessions (`saves.rs`, `mulpex/sessions/`) — whole
  // conversations ⌘S copied there. Enter continues one: a new row resumes it,
  // or the row already running it comes to the front.
  //
  // Unfinished sessions come first, under their own header. Each row shows the
  // Hebrew description Sonnet wrote at ⌘S (an older save: its first typed
  // prompt), and the pane beside the list shows it whole, what the session waits
  // for, and where it stopped. Texts mix Hebrew and English, so each one takes
  // its own direction (`dir="auto"`); the description and waiting line are
  // always Hebrew, so they are RTL even when they open with an English word.

  let {
    handle,
    onclose,
    onloaded,
  }: {
    handle: ProjectHandle;
    onclose: () => void;
    /** A claude was started (or, `existing`, found already open); the caller
     *  adds the row if new and focuses it. */
    onloaded: (r: LoadResult) => void;
  } = $props();

  let saves = $state<SavedSession[] | null>(null);
  let error = $state<string | null>(null);
  let query = $state("");
  let sel = $state(0);
  let busy = $state(false);
  let inputEl: HTMLInputElement | undefined = $state();
  let listEl: HTMLDivElement | undefined = $state();

  const rows = $derived.by((): SavedSession[] => {
    // In progress first, newest first inside each group (the backend's order).
    const all = [...(saves ?? [])].sort((a, b) => Number(b.in_progress) - Number(a.in_progress));
    const q = query.trim().toLowerCase();
    if (!q) return all;
    return all.filter((s) =>
      [s.title, s.description, s.waiting_for, s.first_prompt, s.last_prompt, s.branch].some((f) => f.toLowerCase().includes(q)),
    );
  });
  const unfinished = $derived(rows.filter((s) => s.in_progress).length);
  const cur = $derived(rows[sel]);

  $effect(() => {
    // Keep the selection on a real row as the filter narrows.
    if (sel >= rows.length) sel = Math.max(0, rows.length - 1);
  });

  async function refresh() {
    try {
      saves = await listSaves(handle);
      error = null;
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    inputEl?.focus();
    void refresh();
  });

  async function choose(s: SavedSession | undefined) {
    if (!s || busy) return;
    busy = true;
    try {
      onloaded(await loadSave(handle, s.id));
    } catch (err) {
      error = String(err);
      busy = false;
      inputEl?.focus();
    }
  }

  async function remove(s: SavedSession) {
    const ok = await confirm(`Delete the saved session "${s.title}"?\n\nThe conversation on this machine, if any, is not touched.`, {
      title: "Delete Saved Session",
      kind: "warning",
      okLabel: "Delete",
      cancelLabel: "Cancel",
    });
    inputEl?.focus();
    if (!ok) return;
    try {
      await deleteSave(handle, s.id);
    } catch (err) {
      error = String(err);
    }
    await refresh();
  }

  function select(i: number) {
    sel = i;
    listEl?.querySelectorAll(".item")[i]?.scrollIntoView({ block: "nearest" });
  }

  /** Real movement only: a list scrolling under a resting pointer must not move
   *  the selection. */
  function hover(e: MouseEvent, i: number) {
    if (e.movementX || e.movementY) sel = i;
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      onclose();
    } else if (e.key === "Enter") {
      e.preventDefault();
      void choose(cur);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      if (rows.length) select((sel + 1) % rows.length);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (rows.length) select((sel - 1 + rows.length) % rows.length);
    }
  }

  function size(n: number): string {
    if (n >= 1_048_576) return `${(n / 1_048_576).toFixed(1)} MB`;
    return `${Math.max(1, Math.round(n / 1024))} KB`;
  }

  function openLabel(id: number): string {
    return rowLabel($projects.get(handle)?.sessions.find((s) => s.id === id)?.kind, id);
  }
</script>

<div class="backdrop" role="button" tabindex="-1" onclick={onclose} onkeydown={() => {}}>
  <div
    class="sheet"
    role="dialog"
    tabindex="-1"
    aria-label="Load session"
    onclick={(e) => e.stopPropagation()}
    onkeydown={() => {}}
  >
    <div class="head">
      <span class="label">Saved sessions{saves ? ` (${saves.length})` : ""}</span>
      <input bind:this={inputEl} bind:value={query} onkeydown={onKey} dir="auto" placeholder="Search…" />
    </div>
    {#if error}
      <div class="error" dir="auto">{error}</div>
    {/if}
    <div class="body">
      <div class="list" bind:this={listEl}>
        {#if saves == null}
          <div class="empty">…</div>
        {:else if saves.length === 0}
          <div class="empty">No saved sessions yet. Press ⌘S on a claude to save its conversation here.</div>
        {:else if rows.length === 0}
          <div class="empty">No match.</div>
        {:else}
          {#each rows as s, i (s.id)}
            {#if i === 0 || s.in_progress !== rows[i - 1].in_progress}
              <!-- "Other", not "Done": an old save has no known status. No header
                   over a plain list with nothing unfinished in it. -->
              {#if s.in_progress}
                <div class="group">In progress ({unfinished})</div>
              {:else if unfinished}
                <div class="group">Other ({rows.length - unfinished})</div>
              {/if}
            {/if}
            <div class="item" class:sel={i === sel} data-id={s.id}>
              <button class="main" onmousemove={(e) => hover(e, i)} onclick={() => void choose(s)} disabled={busy}>
                <div class="title" dir="auto">
                  {s.title}
                  {#if s.in_progress}<span class="badge">IN PROGRESS</span>{/if}
                  {#if s.open_as != null}<span class="open">open as {openLabel(s.open_as)}</span>{/if}
                </div>
                {#if s.description}
                  <div class="first" dir="rtl">{s.description}</div>
                {:else if s.first_prompt}
                  <div class="first" dir="auto">{s.first_prompt}</div>
                {/if}
                <div class="meta">
                  {savedWhen(s.saved_at)} · {size(s.size)}{#if s.branch} · <span class="branch">{s.branch}</span>{/if}
                </div>
              </button>
              <button class="trash" title="Delete" onclick={() => void remove(s)}>🗑</button>
            </div>
          {/each}
        {/if}
      </div>
      <aside class="preview" aria-label="About this session">
        {#if cur}
          {#if cur.description}
            <div class="plabel">About</div>
            <div class="about" dir="rtl">{cur.description}</div>
          {/if}
          {#if cur.in_progress && cur.waiting_for}
            <div class="plabel">Waiting for / next</div>
            <div class="waiting" dir="rtl">{cur.waiting_for}</div>
          {/if}
          {#if cur.first_prompt && cur.first_prompt !== cur.last_prompt}
            <div class="plabel">First message</div>
            <div class="you" dir="auto">{cur.first_prompt}</div>
          {/if}
          {#if cur.last_prompt}
            <div class="plabel">Last message</div>
            <div class="you" dir="auto">{cur.last_prompt}</div>
          {/if}
          {#if cur.last_reply}
            <div class="plabel">Claude replied</div>
            <!-- Sanitized in renderMarkdownAuto. -->
            <div class="reply">{@html renderMarkdownAuto(cur.last_reply)}</div>
          {/if}
          {#if !cur.description && !cur.last_prompt && !cur.last_reply}
            <div class="empty">Nothing to preview.</div>
          {/if}
        {/if}
      </aside>
    </div>
    <div class="hint">
      Enter to continue{cur?.open_as != null ? ` (goes to ${openLabel(cur.open_as)})` : ""} · ↑↓ to choose · Esc to close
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
    width: min(60rem, 94vw);
    height: min(40rem, 84vh);
    display: flex;
    flex-direction: column;
    padding: 1rem;
    background: var(--bg-elev);
    border: 1px solid var(--border-focus);
    border-radius: 8px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 0.75rem;
  }
  .label {
    flex: none;
    color: var(--label);
    font-size: 0.78rem;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  input {
    flex: 1;
    min-width: 0;
    padding: 0.45rem 0.5rem;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 6px;
    font: inherit;
  }
  input:focus {
    outline: none;
    border-color: var(--border-focus);
  }
  .error {
    margin-top: 0.5rem;
    color: var(--warn, #e0a34a);
    font-size: 0.78rem;
  }
  .body {
    flex: 1;
    min-height: 0;
    margin-top: 0.6rem;
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    gap: 0.75rem;
  }
  .list,
  .preview {
    min-height: 0;
    overflow-y: auto;
  }
  .preview {
    padding: 0.4rem 0.75rem;
    border-left: 1px solid var(--border);
    font-size: 0.85rem;
    line-height: 1.5;
  }
  .empty {
    padding: 1rem 0.25rem;
    color: var(--text-faint);
    font-size: 0.85rem;
  }
  .item {
    display: flex;
    align-items: flex-start;
    gap: 0.25rem;
    border-radius: 6px;
    border: 1px solid transparent;
  }
  .item.sel {
    background: var(--bg);
    border-color: var(--border-focus);
  }
  .main {
    flex: 1;
    min-width: 0;
    text-align: start;
    background: none;
    border: none;
    padding: 0.5rem 0.6rem;
    color: var(--text);
    cursor: pointer;
  }
  .title {
    font-weight: 600;
    font-size: 0.95rem;
    unicode-bidi: plaintext;
  }
  .group {
    margin: 0.7rem 0.6rem 0.3rem;
    color: var(--label);
    font-size: 0.7rem;
    text-transform: uppercase;
    letter-spacing: 0.05em;
  }
  .group:first-child {
    margin-top: 0.2rem;
  }
  .badge {
    display: inline-block;
    margin-inline-start: 0.4rem;
    padding: 0 0.35rem;
    border: 1px solid var(--warn, #e0a34a);
    border-radius: 999px;
    color: var(--warn, #e0a34a);
    font-size: 0.62rem;
    font-weight: 600;
    letter-spacing: 0.04em;
    vertical-align: middle;
    unicode-bidi: isolate;
  }
  .about,
  .waiting {
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .waiting {
    color: var(--warn, #e0a34a);
  }
  .open {
    margin-inline-start: 0.4rem;
    font-weight: 400;
    font-size: 0.72rem;
    color: var(--accent);
  }
  .first {
    margin-top: 2px;
    color: var(--text-dim);
    font-size: 0.82rem;
    unicode-bidi: plaintext;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  /* The Hebrew description: `plaintext` would take its direction from its first
     letter, so one opening with an English word came out left to right. */
  .first[dir="rtl"] {
    unicode-bidi: isolate;
  }
  .meta {
    margin-top: 3px;
    color: var(--text-faint);
    font-size: 0.74rem;
  }
  .branch {
    font-family: ui-monospace, monospace;
  }
  .plabel {
    margin: 0.4rem 0 0.2rem;
    color: var(--label);
    font-size: 0.7rem;
    text-transform: uppercase;
    letter-spacing: 0.05em;
  }
  .you {
    padding: 0.35rem 0.5rem;
    border-radius: 6px;
    background: var(--bg);
    color: var(--accent);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
  }
  .reply {
    min-width: 0;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .reply :global(p) {
    margin: 0 0 0.5rem;
    unicode-bidi: plaintext;
  }
  .reply :global(ul),
  .reply :global(ol) {
    margin: 0 0 0.5rem;
    padding-inline-start: 1.2rem;
  }
  .reply :global(code) {
    unicode-bidi: isolate;
    padding: 0.05rem 0.3rem;
    border-radius: 3px;
    background: var(--bg);
    font-size: 0.84em;
  }
  .reply :global(pre) {
    direction: ltr;
    overflow-x: auto;
    padding: 0.4rem 0.5rem;
    border-radius: 4px;
    background: var(--bg);
  }
  .trash {
    flex: none;
    margin: 0.45rem 0.35rem 0 0;
    background: none;
    border: none;
    border-radius: 4px;
    padding: 0.15rem 0.25rem;
    font-size: 0.8rem;
    opacity: 0;
    cursor: pointer;
  }
  .item:hover .trash,
  .item.sel .trash {
    opacity: 0.7;
  }
  .trash:hover {
    opacity: 1;
    background: var(--border);
  }
  .hint {
    margin-top: 0.5rem;
    color: var(--text-faint);
    font-size: 0.74rem;
  }
</style>
